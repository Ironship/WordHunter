package com.wordhunter.app;

import android.app.NativeActivity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.pdf.PdfRenderer;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.os.Build;
import android.os.Bundle;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;
import android.speech.tts.Voice;
import android.text.InputType;
import android.util.Log;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.concurrent.ConcurrentLinkedQueue;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicReference;

/**
 * WordHunter entry activity (declared in [package.metadata.android] of
 * native/Cargo.toml): wraps NativeActivity with SAF pickers, platform TTS
 * (including word-range karaoke callbacks, ongoing Stop notification, and
 * keep-screen-on), WindowInsets (system bars + cutout + IME), system back
 * interception, pause flush signaling, AudioTrack feedback chimes, and a
 * cached PdfRenderer session.
 */
public class MainActivity extends NativeActivity {
    public static final int PICKER_REQUEST = 0xAC71;
    public static final int PICKER_CREATE_REQUEST = 0xAC72;
    public static volatile String pickerResultUri = null;

    private static final String TTS_CHANNEL_ID = "wordhunter_tts";
    private static final int TTS_NOTIFICATION_ID = 0x5748;
    private static final String ACTION_STOP_TTS = "stop_tts";
    private static final String ACTION_STOP_TTS_BROADCAST = "com.wordhunter.native.ACTION_STOP_TTS";

    private static native void nativeFlushOnPause();
    private static native void nativeRequestRepaint();
    private static native void nativeOnTrimMemory();

    private static final int REQ_POST_NOTIFICATIONS = 0xAC73;
    private volatile boolean notifPermissionAsked = false;

    private final Object ttsLock = new Object();
    private TextToSpeech tts;
    private volatile boolean ttsReady = false;
    private volatile boolean ttsSpeaking = false;
    private volatile String activeUtteranceId = null;
    // Packed atomically as ((long) start << 32) | (end & 0xffffffffL) to prevent torn reads.
    private volatile long ttsRangePacked = -1L;
    private volatile boolean ttsStopNotificationRequested = false;
    private String[] ttsQueue = null;
    private volatile int ttsQueueIndex = -1;
    private volatile int ttsQueueGen = 0;
    private BroadcastReceiver ttsStopReceiver = null;
    private final AtomicReference<String> pendingSharedText = new AtomicReference<>(null);

    private volatile int insetTop = 0;
    private volatile int insetBottom = 0;
    private volatile int insetLeft = 0;
    private volatile int insetRight = 0;
    private volatile int insetImeBottom = 0;

    private volatile boolean backRequested = false;
    private volatile boolean pauseFlushPending = false;
    private Object backCallback = null;
    private final ConcurrentLinkedQueue<String> pendingImeOps = new ConcurrentLinkedQueue<>();
    private ImeBridgeView imeBridgeView = null;
    private volatile boolean imeActive = false;
    private volatile long imeFieldId = 0L;
    private volatile int imePurpose = 0;
    private int dispatchDeadKeyAccent = 0;

    private final ExecutorService chimeExecutor = Executors.newSingleThreadExecutor();
    private final AtomicInteger chimeGen = new AtomicInteger(0);

    private final Object pdfLock = new Object();
    private String cachedPdfPath = null;
    private long cachedPdfMod = 0L;
    private long cachedPdfLen = 0L;
    private ParcelFileDescriptor cachedPdfFd = null;
    private PdfRenderer cachedPdfRenderer = null;

    private static long packRange(int start, int end) {
        return (((long) start) << 32) | (end & 0xffffffffL);
    }

    // Isolated API-level helper classes so ART on API 24-32 never soft-fails verification.
    private static final class Api26 {
        static Notification.Builder createChannelAndBuilder(MainActivity a, String id) {
            NotificationManager nm = (NotificationManager) a.getSystemService(NOTIFICATION_SERVICE);
            if (nm != null) {
                NotificationChannel ch = new NotificationChannel(id, "Read aloud", NotificationManager.IMPORTANCE_LOW);
                ch.setSound(null, null);
                ch.enableVibration(false);
                nm.createNotificationChannel(ch);
            }
            return new Notification.Builder(a, id);
        }
    }

    private static final class Api28 {
        static void applyCutout(WindowInsets insets, int[] out) {
            android.view.DisplayCutout dc = insets.getDisplayCutout();
            if (dc != null) {
                out[0] = Math.max(out[0], dc.getSafeInsetTop());
                out[1] = Math.max(out[1], dc.getSafeInsetBottom());
                out[2] = Math.max(out[2], dc.getSafeInsetLeft());
                out[3] = Math.max(out[3], dc.getSafeInsetRight());
            }
        }
    }

    private static final class Api30 {
        static void applyInsets(WindowInsets insets, int[] out) {
            android.graphics.Insets sys = insets.getInsets(
                WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout()
            );
            android.graphics.Insets ime = insets.getInsets(WindowInsets.Type.ime());
            out[0] = Math.max(0, sys.top);
            out[1] = Math.max(0, sys.bottom);
            out[2] = Math.max(0, sys.left);
            out[3] = Math.max(0, sys.right);
            out[4] = Math.max(0, ime.bottom);
        }
    }

    private static final class Api33 {
        static Object registerBack(final MainActivity a) {
            android.window.OnBackInvokedCallback cb = new android.window.OnBackInvokedCallback() {
                @Override
                public void onBackInvoked() {
                    a.backRequested = true;
                    try { nativeRequestRepaint(); } catch (UnsatisfiedLinkError ignored) {}
                }
            };
            a.getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                cb
            );
            return cb;
        }

        static void unregisterBack(MainActivity a, Object cb) {
            a.getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(
                (android.window.OnBackInvokedCallback) cb
            );
        }

        static boolean ensureNotifPermission(MainActivity a) {
            if (a.checkSelfPermission("android.permission.POST_NOTIFICATIONS") == PackageManager.PERMISSION_GRANTED) {
                return true;
            }
            if (!a.notifPermissionAsked) {
                a.notifPermissionAsked = true;
                a.runOnUiThread(new Runnable() {
                    @Override
                    public void run() {
                        try {
                            a.requestPermissions(new String[] { "android.permission.POST_NOTIFICATIONS" }, REQ_POST_NOTIFICATIONS);
                        } catch (Throwable ignored) {}
                    }
                });
            }
            return false;
        }

        static void registerReceiverNotExported(MainActivity a, BroadcastReceiver rx, IntentFilter filter) {
            a.registerReceiver(rx, filter, Context.RECEIVER_NOT_EXPORTED);
        }
    }

    private void handleTtsAbort(String utteranceId) {
        if (utteranceId == null) return;
        boolean shouldDismiss = false;
        boolean shouldRepaint = false;
        synchronized (ttsLock) {
            if (utteranceId.equals(activeUtteranceId)) {
                boolean wasQueue = ttsQueue != null;
                ttsQueue = null;
                ttsQueueIndex = -1;
                activeUtteranceId = null;
                ttsSpeaking = false;
                ttsRangePacked = -1L;
                shouldDismiss = wasQueue;
                shouldRepaint = true;
            }
        }
        if (shouldDismiss) {
            dismissTtsNotification();
        }
        if (shouldRepaint) {
            try { nativeRequestRepaint(); } catch (UnsatisfiedLinkError ignored) {}
        }
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        ensureImeBridgeView();
        installWindowInsetsListener();
        installBackCallback();
        ttsStopReceiver = new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                stopTts();
                dismissTtsNotification();
                ttsStopNotificationRequested = true;
                try { nativeRequestRepaint(); } catch (UnsatisfiedLinkError ignored) {}
            }
        };
        IntentFilter stopFilter = new IntentFilter(ACTION_STOP_TTS_BROADCAST);
        try {
            if (Build.VERSION.SDK_INT >= 33) {
                Api33.registerReceiverNotExported(this, ttsStopReceiver, stopFilter);
            } else {
                registerReceiver(ttsStopReceiver, stopFilter);
            }
        } catch (Throwable t) {
            Log.w("WHJNI", "TTS stop receiver registration failed", t);
            ttsStopReceiver = null;
        }
        handleIncomingIntent(getIntent());
        try {
            synchronized (ttsLock) {
                tts = new TextToSpeech(this, new TextToSpeech.OnInitListener() {
                    @Override
                    public void onInit(int status) {
                        ttsReady = (status == TextToSpeech.SUCCESS);
                        Log.i("WHJNI", "Android TextToSpeech init status=" + status + " ready=" + ttsReady);
                    }
                });
                tts.setOnUtteranceProgressListener(new UtteranceProgressListener() {
                    @Override
                    public void onStart(String utteranceId) {
                        if (utteranceId == null) return;
                        boolean repaint = false;
                        synchronized (ttsLock) {
                            if (utteranceId.equals(activeUtteranceId)) {
                                ttsSpeaking = true;
                                ttsRangePacked = -1L;
                                repaint = true;
                            }
                        }
                        if (repaint) {
                            try { nativeRequestRepaint(); } catch (UnsatisfiedLinkError ignored) {}
                        }
                    }

                    @Override
                    public void onRangeStart(String utteranceId, int start, int end, int frame) {
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsRangePacked = packRange(start, end);
                        }
                    }

                    @Override
                    public void onDone(String utteranceId) {
                        if (utteranceId == null) return;
                        boolean shouldDismiss = false;
                        boolean shouldRepaint = false;
                        synchronized (ttsLock) {
                            if (!utteranceId.equals(activeUtteranceId)) {
                                return;
                            }
                            if (ttsQueue != null && ttsQueueIndex >= 0
                                    && utteranceId.equals("whq-" + ttsQueueGen + "-" + ttsQueueIndex)) {
                                int nextIdx = ttsQueueIndex + 1;
                                while (nextIdx < ttsQueue.length
                                        && (ttsQueue[nextIdx] == null || ttsQueue[nextIdx].trim().isEmpty())) {
                                    nextIdx++;
                                }
                                TextToSpeech engine = tts;
                                if (nextIdx < ttsQueue.length && engine != null && ttsReady) {
                                    ttsQueueIndex = nextIdx;
                                    String nextId = "whq-" + ttsQueueGen + "-" + nextIdx;
                                    activeUtteranceId = nextId;
                                    ttsRangePacked = -1L;
                                    ttsSpeaking = true;
                                    int rc = engine.speak(
                                        ttsQueue[nextIdx],
                                        TextToSpeech.QUEUE_FLUSH,
                                        null,
                                        nextId
                                    );
                                    if (rc == TextToSpeech.SUCCESS) {
                                        shouldRepaint = true;
                                    } else {
                                        ttsQueue = null;
                                        ttsQueueIndex = -1;
                                        activeUtteranceId = null;
                                        ttsSpeaking = false;
                                        ttsRangePacked = -1L;
                                        shouldDismiss = true;
                                        shouldRepaint = true;
                                    }
                                } else {
                                    ttsQueue = null;
                                    ttsQueueIndex = -1;
                                    activeUtteranceId = null;
                                    ttsSpeaking = false;
                                    ttsRangePacked = -1L;
                                    shouldDismiss = true;
                                    shouldRepaint = true;
                                }
                            } else {
                                ttsSpeaking = false;
                                ttsRangePacked = -1L;
                                shouldRepaint = true;
                            }
                        }
                        if (shouldDismiss) {
                            dismissTtsNotification();
                        }
                        if (shouldRepaint) {
                            try { nativeRequestRepaint(); } catch (UnsatisfiedLinkError ignored) {}
                        }
                    }

                    @Override
                    @SuppressWarnings("deprecation")
                    public void onError(String utteranceId) {
                        handleTtsAbort(utteranceId);
                    }

                    @Override
                    public void onError(String utteranceId, int errorCode) {
                        handleTtsAbort(utteranceId);
                    }

                    @Override
                    public void onStop(String utteranceId, boolean interrupted) {
                        handleTtsAbort(utteranceId);
                    }
                });
            }
        } catch (Throwable t) {
            ttsReady = false;
            Log.e("WHJNI", "Android TextToSpeech creation failed", t);
        }
    }

    private void installWindowInsetsListener() {
        try {
            final View decor = getWindow().getDecorView();
            decor.setOnApplyWindowInsetsListener(new View.OnApplyWindowInsetsListener() {
                @Override
                public WindowInsets onApplyWindowInsets(View v, WindowInsets insets) {
                    updateInsets(insets);
                    return v.onApplyWindowInsets(insets);
                }
            });
            decor.post(new Runnable() {
                @Override
                public void run() {
                    try {
                        updateInsets(decor.getRootWindowInsets());
                        decor.requestApplyInsets();
                    } catch (Throwable ignored) {}
                }
            });
        } catch (Throwable t) {
            Log.w("WHJNI", "WindowInsets listener failed", t);
        }
    }

    @Override
    public void onAttachedToWindow() {
        super.onAttachedToWindow();
        try {
            View decor = getWindow().getDecorView();
            updateInsets(decor.getRootWindowInsets());
            decor.requestApplyInsets();
        } catch (Throwable ignored) {}
    }

    @SuppressWarnings("deprecation")
    private void updateInsets(WindowInsets insets) {
        if (insets == null) return;
        int[] out = new int[5];
        if (Build.VERSION.SDK_INT >= 30) {
            Api30.applyInsets(insets, out);
        } else {
            out[0] = Math.max(0, insets.getSystemWindowInsetTop());
            int b = Math.max(0, insets.getSystemWindowInsetBottom());
            out[2] = Math.max(0, insets.getSystemWindowInsetLeft());
            out[3] = Math.max(0, insets.getSystemWindowInsetRight());
            if (Build.VERSION.SDK_INT >= 28) {
                int[] cut = new int[] { out[0], b, out[2], out[3] };
                Api28.applyCutout(insets, cut);
                out[0] = cut[0];
                b = cut[1];
                out[2] = cut[2];
                out[3] = cut[3];
            }
            int imeThreshold = Math.max(120, (int) (120f * getResources().getDisplayMetrics().density));
            out[1] = Math.min(b, imeThreshold);
            out[4] = b > imeThreshold ? b : 0;
        }
        boolean changed = insetTop != out[0]
            || insetBottom != out[1]
            || insetLeft != out[2]
            || insetRight != out[3]
            || insetImeBottom != out[4];
        insetTop = out[0];
        insetBottom = out[1];
        insetLeft = out[2];
        insetRight = out[3];
        insetImeBottom = out[4];
        if (changed) {
            try { nativeRequestRepaint(); } catch (UnsatisfiedLinkError ignored) {}
        }
    }

    private void installBackCallback() {
        if (Build.VERSION.SDK_INT >= 33) {
            try {
                backCallback = Api33.registerBack(this);
            } catch (Throwable t) {
                Log.w("WHJNI", "OnBackInvokedCallback registration failed", t);
            }
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        backRequested = true;
        try { nativeRequestRepaint(); } catch (UnsatisfiedLinkError ignored) {}
    }

    @Override
    protected void onPause() {
        pauseFlushPending = true;
        if (imeBridgeView != null) {
            imeBridgeView.resetComposingState();
        }
        try { nativeFlushOnPause(); } catch (UnsatisfiedLinkError ignored) {}
        super.onPause();
    }

    @Override
    public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        if (level >= TRIM_MEMORY_UI_HIDDEN) {
            closeCachedPdf();
            try { nativeOnTrimMemory(); } catch (UnsatisfiedLinkError ignored) {}
        }
    }

    @Override
    public void onLowMemory() {
        super.onLowMemory();
        closeCachedPdf();
        try { nativeOnTrimMemory(); } catch (UnsatisfiedLinkError ignored) {}
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleIncomingIntent(intent);
    }

    private void handleIncomingIntent(Intent intent) {
        if (intent == null) return;
        String action = intent.getStringExtra("wh_action");
        if (ACTION_STOP_TTS.equals(action)) {
            stopTts();
            dismissTtsNotification();
            ttsStopNotificationRequested = true;
            intent.removeExtra("wh_action");
            try { nativeRequestRepaint(); } catch (UnsatisfiedLinkError ignored) {}
        }
        if (Intent.ACTION_SEND.equals(intent.getAction())
                && (intent.getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0) {
            String type = intent.getType();
            if (type != null && type.toLowerCase(Locale.ROOT).startsWith("text/plain")) {
                String shared = intent.getStringExtra(Intent.EXTRA_TEXT);
                if (shared == null) {
                    CharSequence cs = intent.getCharSequenceExtra(Intent.EXTRA_TEXT);
                    if (cs != null) shared = cs.toString();
                }
                intent.removeExtra(Intent.EXTRA_TEXT);
                intent.setAction(Intent.ACTION_MAIN);
                if (shared != null) {
                    String trimmed = shared.trim();
                    if (!trimmed.isEmpty()) {
                        pendingSharedText.set(trimmed);
                        try { nativeRequestRepaint(); } catch (UnsatisfiedLinkError ignored) {}
                    }
                }
            }
        }
    }

    public String consumeSharedText() {
        String s = pendingSharedText.getAndSet(null);
        return s != null ? s : "";
    }

    @Override
    protected void onDestroy() {
        if (Build.VERSION.SDK_INT >= 33 && backCallback != null) {
            try {
                Api33.unregisterBack(this, backCallback);
            } catch (Throwable ignored) {}
            backCallback = null;
        }
        if (ttsStopReceiver != null) {
            try {
                unregisterReceiver(ttsStopReceiver);
            } catch (Throwable ignored) {}
            ttsStopReceiver = null;
        }
        dismissTtsNotification();
        closeCachedPdf();
        chimeExecutor.shutdownNow();
        synchronized (ttsLock) {
            try {
                if (tts != null) {
                    tts.stop();
                    tts.shutdown();
                    tts = null;
                }
            } catch (Throwable t) {
                Log.w("WHJNI", "Android TextToSpeech shutdown warning", t);
            }
            ttsQueue = null;
            ttsQueueIndex = -1;
            activeUtteranceId = null;
            ttsReady = false;
            ttsSpeaking = false;
            ttsRangePacked = -1L;
        }
        super.onDestroy();
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == PICKER_REQUEST || requestCode == PICKER_CREATE_REQUEST) {
            String uri = "";
            if (resultCode == RESULT_OK && data != null && data.getData() != null) {
                uri = data.getData().toString();
            }
            pickerResultUri = uri;
        }
    }

    public int[] getInsets() {
        return new int[] { insetTop, insetBottom, insetLeft, insetRight, insetImeBottom };
    }

    public boolean consumeBackRequested() {
        boolean v = backRequested;
        backRequested = false;
        return v;
    }

    public void moveAppToBack() {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                moveTaskToBack(true);
            }
        });
    }

    public boolean consumePauseFlush() {
        boolean v = pauseFlushPending;
        pauseFlushPending = false;
        return v;
    }

    public int[] getTtsRange() {
        long p = ttsRangePacked;
        if (p == -1L) return new int[] { -1, -1 };
        int start = (int) (p >>> 32);
        int end = (int) (p & 0xffffffffL);
        return new int[] { start, end };
    }

    public boolean consumeTtsStopRequested() {
        boolean v = ttsStopNotificationRequested;
        ttsStopNotificationRequested = false;
        return v;
    }

    public void setKeepScreenOn(final boolean on) {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    if (on) {
                        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    } else {
                        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                    }
                } catch (Throwable t) {
                    Log.w("WHJNI", "setKeepScreenOn failed", t);
                }
            }
        });
    }

    @SuppressWarnings("deprecation")
    public void showTtsNotification(String title) {
        try {
            if (Build.VERSION.SDK_INT >= 33 && !Api33.ensureNotifPermission(this)) {
                return;
            }
            NotificationManager nm = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
            if (nm == null) return;
            Notification.Builder b = Build.VERSION.SDK_INT >= 26
                ? Api26.createChannelAndBuilder(this, TTS_CHANNEL_ID)
                : new Notification.Builder(this);
            Intent openIntent = new Intent(this, MainActivity.class);
            openIntent.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
            int flags = PendingIntent.FLAG_UPDATE_CURRENT;
            if (Build.VERSION.SDK_INT >= 23) {
                flags |= PendingIntent.FLAG_IMMUTABLE;
            }
            PendingIntent openPi = PendingIntent.getActivity(this, 1, openIntent, flags);

            Intent stopIntent = new Intent(ACTION_STOP_TTS_BROADCAST);
            stopIntent.setPackage(getPackageName());
            PendingIntent stopPi = PendingIntent.getBroadcast(this, 2, stopIntent, flags);

            String label = (title == null || title.trim().isEmpty()) ? "Word Hunter" : title.trim();
            b.setContentTitle(label)
                .setContentText("Reading aloud")
                .setSmallIcon(android.R.drawable.ic_media_play)
                .setOngoing(true)
                .setContentIntent(openPi)
                .addAction(android.R.drawable.ic_media_pause, "Stop", stopPi);
            nm.notify(TTS_NOTIFICATION_ID, b.build());
        } catch (Throwable t) {
            Log.w("WHJNI", "showTtsNotification skipped", t);
        }
    }

    public void dismissTtsNotification() {
        try {
            NotificationManager nm = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
            if (nm != null) {
                nm.cancel(TTS_NOTIFICATION_ID);
            }
        } catch (Throwable ignored) {}
    }

    public void playToneMotif(final float[] freqsHz, final int[] durationsMs, final float volume) {
        if (freqsHz == null || durationsMs == null || freqsHz.length == 0 || volume <= 0.001f) return;
        final float clampedVol = Math.max(0f, Math.min(1f, volume));
        final int n = Math.min(freqsHz.length, durationsMs.length);
        final int myGen = chimeGen.incrementAndGet();
        try {
            chimeExecutor.execute(new Runnable() {
                @Override
                public void run() {
                    if (myGen != chimeGen.get()) return;
                    final int sampleRate = 44100;
                    int totalSamples = 0;
                    for (int i = 0; i < n; i++) {
                        int d = Math.max(10, Math.min(400, durationsMs[i]));
                        totalSamples += (sampleRate * d) / 1000;
                    }
                    if (totalSamples <= 0) return;
                    int minBuf = AudioTrack.getMinBufferSize(sampleRate, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_16BIT);
                    int allocBytes = Math.max(totalSamples * 2, Math.max(0, minBuf));
                    int allocSamples = (allocBytes + 1) / 2;
                    short[] pcm = new short[allocSamples];
                    int offset = 0;
                    double gain = 0.30 * clampedVol;
                    for (int i = 0; i < n; i++) {
                        float freq = freqsHz[i];
                        int d = Math.max(10, Math.min(400, durationsMs[i]));
                        int count = (sampleRate * d) / 1000;
                        int fade = Math.min(count / 4, (sampleRate * 8) / 1000);
                        for (int s = 0; s < count && offset < totalSamples; s++, offset++) {
                            double env = 1.0;
                            if (fade > 0 && s < fade) env = (double) s / fade;
                            else if (fade > 0 && s >= count - fade) env = (double) (count - s) / fade;
                            double val = (freq > 1.0f)
                                ? Math.sin(2.0 * Math.PI * freq * s / sampleRate) * gain * env
                                : 0.0;
                            pcm[offset] = (short) (val * 32767.0);
                        }
                    }
                    AudioTrack track = null;
                    try {
                        AudioAttributes attrs = new AudioAttributes.Builder()
                            .setUsage(AudioAttributes.USAGE_ASSISTANCE_SONIFICATION)
                            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                            .build();
                        AudioFormat fmt = new AudioFormat.Builder()
                            .setSampleRate(sampleRate)
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                            .build();
                        track = new AudioTrack(
                            attrs,
                            fmt,
                            allocSamples * 2,
                            AudioTrack.MODE_STATIC,
                            android.media.AudioManager.AUDIO_SESSION_ID_GENERATE
                        );
                        if (track.getState() != AudioTrack.STATE_INITIALIZED) {
                            return;
                        }
                        track.write(pcm, 0, pcm.length);
                        if (myGen != chimeGen.get()) return;
                        track.play();
                        long waitMs = (long) ((totalSamples * 1000.0) / sampleRate) + 40L;
                        long elapsed = 0L;
                        while (elapsed < waitMs && myGen == chimeGen.get()) {
                            Thread.sleep(Math.min(20L, waitMs - elapsed));
                            elapsed += 20L;
                        }
                    } catch (Throwable t) {
                        Log.w("WHJNI", "playToneMotif failed", t);
                    } finally {
                        if (track != null) {
                            try { track.stop(); } catch (Throwable ignored) {}
                            try { track.release(); } catch (Throwable ignored) {}
                        }
                    }
                }
            });
        } catch (Throwable ignored) {}
    }

    private void closeCachedPdf() {
        synchronized (pdfLock) {
            if (cachedPdfRenderer != null) {
                try { cachedPdfRenderer.close(); } catch (Throwable ignored) {}
                cachedPdfRenderer = null;
            }
            if (cachedPdfFd != null) {
                try { cachedPdfFd.close(); } catch (Throwable ignored) {}
                cachedPdfFd = null;
            }
            cachedPdfPath = null;
        }
    }

    private PdfRenderer openCachedPdfLocked(String path) throws java.io.IOException {
        File pdfFile = new File(path);
        long mod = pdfFile.lastModified();
        long len = pdfFile.length();
        if (cachedPdfRenderer == null || !path.equals(cachedPdfPath) || mod != cachedPdfMod || len != cachedPdfLen) {
            closeCachedPdf();
            ParcelFileDescriptor fd = ParcelFileDescriptor.open(
                pdfFile,
                ParcelFileDescriptor.MODE_READ_ONLY
            );
            PdfRenderer renderer;
            try {
                renderer = new PdfRenderer(fd);
            } catch (Throwable openErr) {
                try { fd.close(); } catch (Throwable ignored) {}
                throw openErr;
            }
            cachedPdfPath = path;
            cachedPdfMod = mod;
            cachedPdfLen = len;
            cachedPdfFd = fd;
            cachedPdfRenderer = renderer;
        }
        return cachedPdfRenderer;
    }

    public int getPdfPageCount(String path) {
        if (path == null || path.isEmpty()) return -1;
        synchronized (pdfLock) {
            try {
                return openCachedPdfLocked(path).getPageCount();
            } catch (Throwable t) {
                Log.w("WHJNI", "getPdfPageCount failed for " + path, t);
                closeCachedPdf();
                return -1;
            }
        }
    }

    public byte[] renderPdfPageCached(String path, int pageIndex, int dpi) {
        if (path == null || path.isEmpty() || pageIndex < 0) return null;
        final long maxPixels = 8_000_000L;
        synchronized (pdfLock) {
            PdfRenderer.Page page = null;
            Bitmap bitmap = null;
            try {
                PdfRenderer renderer = openCachedPdfLocked(path);
                if (pageIndex >= renderer.getPageCount()) {
                    return null;
                }
                page = renderer.openPage(pageIndex);
                int srcW = Math.max(1, page.getWidth());
                int srcH = Math.max(1, page.getHeight());
                double scale = Math.max(36, Math.min(300, dpi)) / 72.0;
                double maxSide = Math.max(srcW * scale, srcH * scale);
                if (maxSide > 2400.0) {
                    scale *= 2400.0 / maxSide;
                }
                double pixels = (srcW * scale) * (srcH * scale);
                if (pixels > maxPixels) {
                    scale *= Math.sqrt(maxPixels / pixels);
                }
                int targetW = Math.max(1, (int) Math.round(srcW * scale));
                int targetH = Math.max(1, (int) Math.round(srcH * scale));
                bitmap = Bitmap.createBitmap(targetW, targetH, Bitmap.Config.ARGB_8888);
                bitmap.eraseColor(Color.WHITE);
                page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY);
                ByteArrayOutputStream baos = new ByteArrayOutputStream();
                if (!bitmap.compress(Bitmap.CompressFormat.PNG, 100, baos)) {
                    return null;
                }
                return baos.toByteArray();
            } catch (Throwable t) {
                Log.w("WHJNI", "renderPdfPageCached failed for " + path + " p" + pageIndex, t);
                closeCachedPdf();
                return null;
            } finally {
                if (bitmap != null) {
                    try { bitmap.recycle(); } catch (Throwable ignored) {}
                }
                if (page != null) {
                    try { page.close(); } catch (Throwable ignored) {}
                }
            }
        }
    }

    private static String mapTtsLanguageTag(String lang) {
        if (lang == null) return "en-US";
        String trimmed = lang.trim();
        if (trimmed.isEmpty()) return "en-US";
        String lower = trimmed.toLowerCase(Locale.ROOT);
        if (lower.equals("en")) return "en-US";
        if (lower.equals("de")) return "de-DE";
        if (lower.equals("es")) return "es-ES";
        if (lower.equals("fr")) return "fr-FR";
        if (lower.equals("it")) return "it-IT";
        if (lower.equals("pl")) return "pl-PL";
        if (lower.equals("uk")) return "uk-UA";
        if (lower.equals("ru")) return "ru-RU";
        if (lower.equals("ja")) return "ja-JP";
        if (lower.equals("zh")) return "zh-CN";
        if (lower.equals("la")) return "la";
        if (lower.equals("grc")) return "el-GR";
        if (lower.equals("pt")) return "pt-BR";
        return trimmed.replace('_', '-');
    }

    private boolean applyTtsVoiceAndRate(TextToSpeech engine, String lang, float rate, String voiceName) {
        boolean voiceSet = false;
        if (voiceName != null && !voiceName.trim().isEmpty()) {
            String wanted = voiceName.trim();
            try {
                Set<Voice> voices = engine.getVoices();
                if (voices != null) {
                    for (Voice v : voices) {
                        if (v != null && wanted.equals(v.getName())) {
                            if (engine.setVoice(v) == TextToSpeech.SUCCESS) {
                                voiceSet = true;
                            }
                            break;
                        }
                    }
                }
            } catch (Throwable t) {
                Log.w("WHJNI", "applyTtsVoiceAndRate setVoice failed", t);
            }
        }
        if (!voiceSet) {
            String tag = mapTtsLanguageTag(lang);
            Locale locale = Locale.forLanguageTag(tag);
            int langRes = engine.setLanguage(locale);
            if (langRes == TextToSpeech.LANG_MISSING_DATA || langRes == TextToSpeech.LANG_NOT_SUPPORTED) {
                Log.w("WHJNI", "applyTtsVoiceAndRate language unsupported: " + tag + " code=" + langRes);
                return false;
            }
        }
        float clamped = Math.max(0.5f, Math.min(2.0f, rate));
        engine.setSpeechRate(clamped);
        return true;
    }

    public boolean speakTts(String text, String lang, float rate) {
        return speakTtsWithVoice(text, lang, rate, "");
    }

    public boolean speakTtsWithVoice(String text, String lang, float rate, String voiceName) {
        ttsStopNotificationRequested = false;
        boolean wasQueue = false;
        boolean started = false;
        synchronized (ttsLock) {
            TextToSpeech engine = tts;
            if (engine == null || !ttsReady || text == null || text.trim().isEmpty()) {
                Log.w("WHJNI", "speakTtsWithVoice unavailable ready=" + ttsReady + " hasEngine=" + (engine != null));
                return false;
            }
            wasQueue = (ttsQueue != null);
            ttsQueue = null;
            ttsQueueIndex = -1;
            ttsQueueGen++;
            if (!applyTtsVoiceAndRate(engine, lang, rate, voiceName)) {
                activeUtteranceId = null;
                ttsSpeaking = false;
                ttsRangePacked = -1L;
            } else {
                String utteranceId = "wh-" + System.nanoTime();
                activeUtteranceId = utteranceId;
                ttsSpeaking = true;
                ttsRangePacked = -1L;
                int rc = engine.speak(
                    text,
                    TextToSpeech.QUEUE_FLUSH,
                    null,
                    utteranceId
                );
                if (rc != TextToSpeech.SUCCESS) {
                    activeUtteranceId = null;
                    ttsSpeaking = false;
                    ttsRangePacked = -1L;
                    Log.w("WHJNI", "speakTtsWithVoice failed rc=" + rc);
                } else {
                    started = true;
                }
            }
        }
        if (wasQueue) {
            dismissTtsNotification();
        }
        return started;
    }

    public boolean speakTtsQueue(String[] sentences, int startIndex, String lang, float rate, String voiceName) {
        ttsStopNotificationRequested = false;
        synchronized (ttsLock) {
            TextToSpeech engine = tts;
            if (engine == null || !ttsReady || sentences == null || sentences.length == 0
                    || startIndex < 0 || startIndex >= sentences.length) {
                Log.w("WHJNI", "speakTtsQueue unavailable/invalid ready=" + ttsReady
                        + " hasEngine=" + (engine != null));
                return false;
            }
            int idx = startIndex;
            while (idx < sentences.length && (sentences[idx] == null || sentences[idx].trim().isEmpty())) {
                idx++;
            }
            if (idx >= sentences.length) {
                return false;
            }
            if (!applyTtsVoiceAndRate(engine, lang, rate, voiceName)) {
                return false;
            }
            int gen = ttsQueueGen + 1;
            ttsQueueGen = gen;
            ttsQueue = sentences;
            ttsQueueIndex = idx;
            String utteranceId = "whq-" + gen + "-" + idx;
            activeUtteranceId = utteranceId;
            ttsSpeaking = true;
            ttsRangePacked = -1L;
            int rc = engine.speak(
                sentences[idx],
                TextToSpeech.QUEUE_FLUSH,
                null,
                utteranceId
            );
            if (rc != TextToSpeech.SUCCESS) {
                activeUtteranceId = null;
                ttsQueue = null;
                ttsQueueIndex = -1;
                ttsSpeaking = false;
                ttsRangePacked = -1L;
                Log.w("WHJNI", "speakTtsQueue failed rc=" + rc);
                return false;
            }
            return true;
        }
    }

    public int[] getTtsQueueState() {
        synchronized (ttsLock) {
            return new int[] { ttsQueueIndex, ttsQueueGen };
        }
    }

    public String getTtsVoices(String langPrefix) {
        Set<Voice> voices;
        synchronized (ttsLock) {
            TextToSpeech engine = tts;
            if (engine == null || !ttsReady) {
                return "";
            }
            try {
                voices = engine.getVoices();
            } catch (Throwable t) {
                Log.w("WHJNI", "getTtsVoices failed", t);
                return "";
            }
        }
        if (voices == null || voices.isEmpty()) {
            return "";
        }
        String mapped = mapTtsLanguageTag(langPrefix);
        String targetLang = Locale.forLanguageTag(mapped).getLanguage().toLowerCase(Locale.ROOT);
        List<Voice> matched = new ArrayList<>();
        for (Voice v : voices) {
            if (v == null) continue;
            Set<String> features = v.getFeatures();
            if (features != null && features.contains(TextToSpeech.Engine.KEY_FEATURE_NOT_INSTALLED)) {
                continue;
            }
            Locale vl = v.getLocale();
            if (vl == null) continue;
            String vLang = vl.getLanguage();
            if (vLang == null || !vLang.toLowerCase(Locale.ROOT).equals(targetLang)) {
                continue;
            }
            matched.add(v);
        }
        Collections.sort(matched, new Comparator<Voice>() {
            @Override
            public int compare(Voice a, Voice b) {
                boolean netA = a.isNetworkConnectionRequired();
                boolean netB = b.isNetworkConnectionRequired();
                if (netA != netB) return netA ? 1 : -1;
                int qCmp = Integer.compare(b.getQuality(), a.getQuality());
                if (qCmp != 0) return qCmp;
                String na = a.getName() != null ? a.getName() : "";
                String nb = b.getName() != null ? b.getName() : "";
                return na.compareToIgnoreCase(nb);
            }
        });
        StringBuilder sb = new StringBuilder();
        for (int i = 0; i < matched.size(); i++) {
            Voice v = matched.get(i);
            String name = v.getName();
            if (name == null || name.isEmpty()) continue;
            String cleanName = name.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
            String locTag = v.getLocale() != null ? v.getLocale().toLanguageTag() : mapped;
            if (sb.length() > 0) sb.append('\n');
            sb.append(cleanName)
                .append('\t')
                .append(locTag)
                .append('\t')
                .append(v.isNetworkConnectionRequired() ? '1' : '0');
        }
        return sb.toString();
    }

    public void stopTts() {
        synchronized (ttsLock) {
            ttsQueue = null;
            ttsQueueIndex = -1;
            ttsQueueGen++;
            activeUtteranceId = null;
            ttsSpeaking = false;
            ttsRangePacked = -1L;
            TextToSpeech engine = tts;
            if (engine != null) {
                engine.stop();
            }
        }
    }

    public boolean isTtsSpeaking() {
        synchronized (ttsLock) {
            TextToSpeech engine = tts;
            return ttsSpeaking || (engine != null && engine.isSpeaking());
        }
    }

    public boolean isTtsReady() {
        return ttsReady;
    }

    private static String escapeImePayload(String s) {
        if (s == null || s.isEmpty()) return "";
        StringBuilder sb = new StringBuilder(s.length() + 8);
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '\\') {
                sb.append("\\\\");
            } else if (c == '\n') {
                sb.append("\\n");
            } else if (c == '\r') {
                sb.append("\\r");
            } else if (c == '\t') {
                sb.append("\\t");
            } else {
                sb.append(c);
            }
        }
        return sb.toString();
    }

    private void enqueueImeRaw(String line) {
        if (line == null || line.isEmpty()) return;
        pendingImeOps.add(line);
        try { nativeRequestRepaint(); } catch (UnsatisfiedLinkError ignored) {}
    }

    private void enqueueImeEscaped(String tag, String payload) {
        enqueueImeRaw(tag + "\t" + escapeImePayload(payload));
    }

    public String drainPendingImeOps() {
        String first = pendingImeOps.poll();
        if (first == null) return "";
        String next = pendingImeOps.poll();
        if (next == null) return first;
        StringBuilder sb = new StringBuilder(first);
        sb.append('\n').append(next);
        while ((next = pendingImeOps.poll()) != null) {
            sb.append('\n').append(next);
        }
        return sb.toString();
    }

    private void ensureImeBridgeView() {
        if (imeBridgeView != null) return;
        try {
            ImeBridgeView view = new ImeBridgeView(this);
            view.setWillNotDraw(true);
            view.setAlpha(0f);
            view.setFocusable(false);
            view.setFocusableInTouchMode(false);
            view.setClickable(false);
            view.setLongClickable(false);
            view.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            addContentView(view, new ViewGroup.LayoutParams(1, 1));
            imeBridgeView = view;
        } catch (Throwable t) {
            Log.w("WHJNI", "ensureImeBridgeView failed", t);
        }
    }

    public void setImeFocus(final long fieldId, final boolean active, final int purpose, final boolean restart) {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    ensureImeBridgeView();
                    if (imeBridgeView == null) return;
                    InputMethodManager imm = (InputMethodManager) getSystemService(INPUT_METHOD_SERVICE);
                    if (active) {
                        boolean changed = !imeActive || imeFieldId != fieldId || imePurpose != purpose;
                        imeActive = true;
                        imeFieldId = fieldId;
                        imePurpose = purpose;
                        if (changed || restart) {
                            imeBridgeView.resetComposingState();
                        }
                        if (!imeBridgeView.isFocusable()) {
                            imeBridgeView.setFocusable(true);
                            imeBridgeView.setFocusableInTouchMode(true);
                        }
                        if (!imeBridgeView.hasFocus()) {
                            imeBridgeView.requestFocus();
                        }
                        final boolean shouldRestart = changed || restart;
                        imeBridgeView.post(new Runnable() {
                            @Override
                            public void run() {
                                if (!imeActive || imeBridgeView == null) return;
                                try {
                                    if (!imeBridgeView.hasFocus()) {
                                        imeBridgeView.requestFocus();
                                    }
                                    InputMethodManager m = (InputMethodManager) getSystemService(INPUT_METHOD_SERVICE);
                                    if (m != null) {
                                        if (shouldRestart) {
                                            m.restartInput(imeBridgeView);
                                        }
                                        m.showSoftInput(imeBridgeView, 0);
                                    }
                                } catch (Throwable t) {
                                    Log.w("WHJNI", "showSoftInput failed", t);
                                }
                            }
                        });
                    } else {
                        imeActive = false;
                        imeFieldId = 0L;
                        imeBridgeView.resetComposingState();
                        if (imm != null) {
                            View target = imeBridgeView.getWindowToken() != null
                                ? imeBridgeView
                                : getWindow().getDecorView();
                            if (target != null && target.getWindowToken() != null) {
                                imm.hideSoftInputFromWindow(target.getWindowToken(), 0);
                            }
                        }
                        imeBridgeView.clearFocus();
                        imeBridgeView.setFocusable(false);
                        imeBridgeView.setFocusableInTouchMode(false);
                    }
                } catch (Throwable t) {
                    Log.w("WHJNI", "setImeFocus failed", t);
                }
            }
        });
    }

    /**
     * Hidden 1x1 focusable View that provides a real InputConnection to Android IMEs
     * (Gboard, Samsung Keyboard, SwiftKey, etc.) so diacritics, glide typing, CJK,
     * and composing text bypass NativeActivity's ASCII-only AKeyEvent path.
     */
    private final class ImeBridgeView extends View {
        private ImeBridgeInputConnection activeConnection = null;

        ImeBridgeView(Context context) {
            super(context);
        }

        void resetComposingState() {
            ImeBridgeInputConnection ic = activeConnection;
            if (ic != null) {
                ic.resetComposingState();
            }
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            return false;
        }

        @Override
        public boolean onHoverEvent(MotionEvent event) {
            return false;
        }

        @Override
        public boolean onGenericMotionEvent(MotionEvent event) {
            return false;
        }

        @Override
        public boolean onCheckIsTextEditor() {
            return imeActive;
        }

        @Override
        public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
            if (!imeActive) {
                return null;
            }
            if (imePurpose == 1) {
                outAttrs.inputType = InputType.TYPE_CLASS_TEXT
                    | InputType.TYPE_TEXT_VARIATION_PASSWORD
                    | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
            } else {
                outAttrs.inputType = InputType.TYPE_CLASS_TEXT
                    | InputType.TYPE_TEXT_FLAG_MULTI_LINE;
            }
            outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
                | EditorInfo.IME_FLAG_NO_FULLSCREEN
                | EditorInfo.IME_ACTION_NONE;
            outAttrs.initialSelStart = -1;
            outAttrs.initialSelEnd = -1;
            ImeBridgeInputConnection ic = new ImeBridgeInputConnection(this);
            activeConnection = ic;
            return ic;
        }
    }

    private final class ImeBridgeInputConnection extends BaseInputConnection {
        private String activeComposing = "";
        private int deadKeyAccent = 0;

        ImeBridgeInputConnection(View targetView) {
            super(targetView, false);
        }

        void resetComposingState() {
            activeComposing = "";
            deadKeyAccent = 0;
        }

        private void flushComposingAsCommit() {
            if (!activeComposing.isEmpty()) {
                String toCommit = activeComposing;
                activeComposing = "";
                enqueueImeEscaped("C", toCommit);
            }
        }

        @Override
        public boolean setComposingText(CharSequence text, int newCursorPosition) {
            String s = text != null ? text.toString() : "";
            activeComposing = s;
            enqueueImeEscaped("P", s);
            return true;
        }

        @Override
        public boolean setComposingRegion(int start, int end) {
            return true;
        }

        @Override
        public boolean commitText(CharSequence text, int newCursorPosition) {
            String s = text != null ? text.toString() : "";
            activeComposing = "";
            enqueueImeEscaped("C", s);
            return true;
        }

        @Override
        public boolean finishComposingText() {
            flushComposingAsCommit();
            return true;
        }

        @Override
        public boolean deleteSurroundingText(int beforeLength, int afterLength) {
            int before = Math.max(0, beforeLength);
            int after = Math.max(0, afterLength);
            if (before == 0 && after == 0) return true;
            if (activeComposing.isEmpty() && before == 1 && after == 0) {
                enqueueImeRaw("K\tBACKSPACE");
            } else if (activeComposing.isEmpty() && before == 0 && after == 1) {
                enqueueImeRaw("K\tDELETE");
            } else {
                enqueueImeRaw("D\t" + before + "\t" + after);
            }
            return true;
        }

        @Override
        public boolean deleteSurroundingTextInCodePoints(int beforeLength, int afterLength) {
            return deleteSurroundingText(beforeLength, afterLength);
        }

        @Override
        public boolean performEditorAction(int actionCode) {
            flushComposingAsCommit();
            switch (actionCode) {
                case EditorInfo.IME_ACTION_DONE:
                case EditorInfo.IME_ACTION_GO:
                case EditorInfo.IME_ACTION_SEARCH:
                case EditorInfo.IME_ACTION_SEND:
                case EditorInfo.IME_ACTION_NEXT:
                case EditorInfo.IME_ACTION_UNSPECIFIED:
                    enqueueImeRaw("K\tENTER");
                    return true;
                default:
                    return true;
            }
        }

        @Override
        public boolean performContextMenuAction(int id) {
            if (id == android.R.id.paste || id == android.R.id.pasteAsPlainText) {
                String clip = readClipboardOnUiThread();
                if (!clip.isEmpty()) {
                    flushComposingAsCommit();
                    enqueueImeEscaped("V", clip);
                }
                return true;
            }
            if (id == android.R.id.selectAll) {
                flushComposingAsCommit();
                enqueueImeRaw("K\tSELECT_ALL");
                return true;
            }
            if (id == android.R.id.copy) {
                flushComposingAsCommit();
                enqueueImeRaw("K\tCOPY");
                return true;
            }
            if (id == android.R.id.cut) {
                flushComposingAsCommit();
                enqueueImeRaw("K\tCUT");
                return true;
            }
            return super.performContextMenuAction(id);
        }

        @Override
        @SuppressWarnings("deprecation")
        public boolean sendKeyEvent(KeyEvent event) {
            if (event == null) return false;
            int action = event.getAction();
            int keyCode = event.getKeyCode();

            if (action == KeyEvent.ACTION_MULTIPLE && keyCode == KeyEvent.KEYCODE_UNKNOWN) {
                String chars = event.getCharacters();
                if (chars != null && !chars.isEmpty()) {
                    flushComposingAsCommit();
                    enqueueImeEscaped("C", chars);
                }
                return true;
            }

            boolean isHandledNavOrEdit = keyCode == KeyEvent.KEYCODE_DEL
                || keyCode == KeyEvent.KEYCODE_FORWARD_DEL
                || keyCode == KeyEvent.KEYCODE_ENTER
                || keyCode == KeyEvent.KEYCODE_NUMPAD_ENTER
                || keyCode == KeyEvent.KEYCODE_TAB
                || keyCode == KeyEvent.KEYCODE_DPAD_LEFT
                || keyCode == KeyEvent.KEYCODE_DPAD_RIGHT
                || keyCode == KeyEvent.KEYCODE_DPAD_UP
                || keyCode == KeyEvent.KEYCODE_DPAD_DOWN
                || keyCode == KeyEvent.KEYCODE_MOVE_HOME
                || keyCode == KeyEvent.KEYCODE_MOVE_END
                || keyCode == KeyEvent.KEYCODE_PASTE;

            if (isHandledNavOrEdit) {
                if (action == KeyEvent.ACTION_DOWN) {
                    switch (keyCode) {
                        case KeyEvent.KEYCODE_DEL:
                            if (!activeComposing.isEmpty()) {
                                int cut = activeComposing.offsetByCodePoints(activeComposing.length(), -1);
                                activeComposing = activeComposing.substring(0, cut);
                                if (activeComposing.isEmpty()) {
                                    enqueueImeEscaped("C", "");
                                } else {
                                    enqueueImeEscaped("P", activeComposing);
                                }
                            } else {
                                enqueueImeRaw("K\tBACKSPACE");
                            }
                            break;
                        case KeyEvent.KEYCODE_FORWARD_DEL:
                            flushComposingAsCommit();
                            enqueueImeRaw("K\tDELETE");
                            break;
                        case KeyEvent.KEYCODE_ENTER:
                        case KeyEvent.KEYCODE_NUMPAD_ENTER:
                            flushComposingAsCommit();
                            enqueueImeRaw("K\tENTER");
                            break;
                        case KeyEvent.KEYCODE_TAB:
                            flushComposingAsCommit();
                            enqueueImeRaw("K\tTAB");
                            break;
                        case KeyEvent.KEYCODE_DPAD_LEFT:
                            flushComposingAsCommit();
                            enqueueImeRaw("K\tLEFT");
                            break;
                        case KeyEvent.KEYCODE_DPAD_RIGHT:
                            flushComposingAsCommit();
                            enqueueImeRaw("K\tRIGHT");
                            break;
                        case KeyEvent.KEYCODE_DPAD_UP:
                            flushComposingAsCommit();
                            enqueueImeRaw("K\tUP");
                            break;
                        case KeyEvent.KEYCODE_DPAD_DOWN:
                            flushComposingAsCommit();
                            enqueueImeRaw("K\tDOWN");
                            break;
                        case KeyEvent.KEYCODE_MOVE_HOME:
                            flushComposingAsCommit();
                            enqueueImeRaw("K\tHOME");
                            break;
                        case KeyEvent.KEYCODE_MOVE_END:
                            flushComposingAsCommit();
                            enqueueImeRaw("K\tEND");
                            break;
                        case KeyEvent.KEYCODE_PASTE: {
                            String clip = readClipboardOnUiThread();
                            if (!clip.isEmpty()) {
                                flushComposingAsCommit();
                                enqueueImeEscaped("V", clip);
                            }
                            break;
                        }
                        default:
                            break;
                    }
                }
                return true;
            }

            if (!event.isCtrlPressed() && !event.isMetaPressed()) {
                int uni = event.getUnicodeChar();
                if ((uni & KeyCharacterMap.COMBINING_ACCENT) != 0) {
                    if (action == KeyEvent.ACTION_DOWN) {
                        deadKeyAccent = uni & KeyCharacterMap.COMBINING_ACCENT_MASK;
                    }
                    return true;
                }
                if (uni > 0 && !Character.isISOControl(uni)) {
                    if (action == KeyEvent.ACTION_DOWN) {
                        int cp = uni;
                        if (deadKeyAccent != 0) {
                            int combined = KeyCharacterMap.getDeadChar(deadKeyAccent, uni);
                            deadKeyAccent = 0;
                            if (combined > 0) {
                                cp = combined;
                            }
                        }
                        flushComposingAsCommit();
                        enqueueImeEscaped("C", new String(Character.toChars(cp)));
                    }
                    return true;
                }
            }

            return super.sendKeyEvent(event);
        }

        @Override
        public void closeConnection() {
            resetComposingState();
            super.closeConnection();
        }
    }

    private String readClipboardOnUiThread() {
        try {
            ClipboardManager cm = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
            if (cm == null || !cm.hasPrimaryClip()) return "";
            ClipData clip = cm.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) return "";
            CharSequence seq = clip.getItemAt(0).coerceToText(this);
            return seq != null ? seq.toString() : "";
        } catch (Throwable t) {
            Log.w("WHJNI", "getClipboardText failed", t);
            return "";
        }
    }

    public String getClipboardText() {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            return readClipboardOnUiThread();
        }
        final AtomicReference<String> out = new AtomicReference<>("");
        final CountDownLatch latch = new CountDownLatch(1);
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    out.set(readClipboardOnUiThread());
                } finally {
                    latch.countDown();
                }
            }
        });
        try {
            latch.await(500, TimeUnit.MILLISECONDS);
        } catch (InterruptedException ignored) {}
        String v = out.get();
        return v != null ? v : "";
    }

    public boolean setClipboardText(final String text) {
        if (text == null) return false;
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    ClipboardManager cm = (ClipboardManager) getSystemService(CLIPBOARD_SERVICE);
                    if (cm != null) {
                        cm.setPrimaryClip(ClipData.newPlainText("Word Hunter", text));
                    }
                } catch (Throwable t) {
                    Log.w("WHJNI", "setClipboardText failed", t);
                }
            }
        });
        return true;
    }

    @Override
    @SuppressWarnings("deprecation")
    public boolean dispatchKeyEvent(KeyEvent event) {
        if (event != null) {
            int action = event.getAction();
            int keyCode = event.getKeyCode();
            if (action == KeyEvent.ACTION_MULTIPLE && keyCode == KeyEvent.KEYCODE_UNKNOWN) {
                String chars = event.getCharacters();
                if (chars != null && !chars.isEmpty()) {
                    enqueueImeEscaped("C", chars);
                    return true;
                }
            } else if (action == KeyEvent.ACTION_DOWN && keyCode == KeyEvent.KEYCODE_PASTE) {
                String clip = readClipboardOnUiThread();
                if (!clip.isEmpty()) {
                    enqueueImeEscaped("V", clip);
                }
                return true;
            } else if (action == KeyEvent.ACTION_DOWN && keyCode == KeyEvent.KEYCODE_UNKNOWN) {
                int uni = event.getUnicodeChar();
                if ((uni & KeyCharacterMap.COMBINING_ACCENT) != 0) {
                    dispatchDeadKeyAccent = uni & KeyCharacterMap.COMBINING_ACCENT_MASK;
                    return true;
                }
                if (uni > 0 && !Character.isISOControl(uni)) {
                    int cp = uni;
                    if (dispatchDeadKeyAccent != 0) {
                        int combined = KeyCharacterMap.getDeadChar(dispatchDeadKeyAccent, uni);
                        dispatchDeadKeyAccent = 0;
                        if (combined > 0) {
                            cp = combined;
                        }
                    }
                    enqueueImeEscaped("C", new String(Character.toChars(cp)));
                    return true;
                }
            }
        }
        return super.dispatchKeyEvent(event);
    }
}
