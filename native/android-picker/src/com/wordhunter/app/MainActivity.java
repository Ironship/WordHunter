package com.wordhunter.app;

import android.app.NativeActivity;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.Insets;
import android.graphics.pdf.PdfRenderer;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.os.Build;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;
import android.util.Log;
import android.view.DisplayCutout;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowManager;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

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

    private final Object ttsLock = new Object();
    private TextToSpeech tts;
    private volatile boolean ttsReady = false;
    private volatile boolean ttsSpeaking = false;
    private volatile String activeUtteranceId = null;
    private volatile int ttsRangeStart = -1;
    private volatile int ttsRangeEnd = -1;
    private volatile boolean ttsStopNotificationRequested = false;

    private volatile int insetTop = 0;
    private volatile int insetBottom = 0;
    private volatile int insetLeft = 0;
    private volatile int insetRight = 0;
    private volatile int insetImeBottom = 0;

    private volatile boolean backRequested = false;
    private volatile boolean pauseFlushPending = false;
    private Object backCallback = null;

    private final ExecutorService chimeExecutor = Executors.newSingleThreadExecutor();

    private final Object pdfLock = new Object();
    private String cachedPdfPath = null;
    private ParcelFileDescriptor cachedPdfFd = null;
    private PdfRenderer cachedPdfRenderer = null;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        installWindowInsetsListener();
        installBackCallback();
        handleNotificationIntent(getIntent());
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
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsSpeaking = true;
                            ttsRangeStart = -1;
                            ttsRangeEnd = -1;
                        }
                    }

                    @Override
                    public void onRangeStart(String utteranceId, int start, int end, int frame) {
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsRangeStart = start;
                            ttsRangeEnd = end;
                        }
                    }

                    @Override
                    public void onDone(String utteranceId) {
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsSpeaking = false;
                            ttsRangeStart = -1;
                            ttsRangeEnd = -1;
                        }
                    }

                    @Override
                    @SuppressWarnings("deprecation")
                    public void onError(String utteranceId) {
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsSpeaking = false;
                            ttsRangeStart = -1;
                            ttsRangeEnd = -1;
                        }
                    }

                    @Override
                    public void onError(String utteranceId, int errorCode) {
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsSpeaking = false;
                            ttsRangeStart = -1;
                            ttsRangeEnd = -1;
                        }
                    }

                    @Override
                    public void onStop(String utteranceId, boolean interrupted) {
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsSpeaking = false;
                            ttsRangeStart = -1;
                            ttsRangeEnd = -1;
                        }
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
            View decor = getWindow().getDecorView();
            decor.setOnApplyWindowInsetsListener(new View.OnApplyWindowInsetsListener() {
                @Override
                public WindowInsets onApplyWindowInsets(View v, WindowInsets insets) {
                    updateInsets(insets);
                    return v.onApplyWindowInsets(insets);
                }
            });
            decor.requestApplyInsets();
        } catch (Throwable t) {
            Log.w("WHJNI", "WindowInsets listener failed", t);
        }
    }

    @SuppressWarnings("deprecation")
    private void updateInsets(WindowInsets insets) {
        if (insets == null) return;
        if (Build.VERSION.SDK_INT >= 30) {
            Insets sys = insets.getInsets(
                WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout()
            );
            Insets ime = insets.getInsets(WindowInsets.Type.ime());
            insetTop = Math.max(0, sys.top);
            insetBottom = Math.max(0, sys.bottom);
            insetLeft = Math.max(0, sys.left);
            insetRight = Math.max(0, sys.right);
            insetImeBottom = Math.max(0, ime.bottom);
        } else {
            int t = Math.max(0, insets.getSystemWindowInsetTop());
            int b = Math.max(0, insets.getSystemWindowInsetBottom());
            int l = Math.max(0, insets.getSystemWindowInsetLeft());
            int r = Math.max(0, insets.getSystemWindowInsetRight());
            if (Build.VERSION.SDK_INT >= 28) {
                DisplayCutout dc = insets.getDisplayCutout();
                if (dc != null) {
                    t = Math.max(t, dc.getSafeInsetTop());
                    b = Math.max(b, dc.getSafeInsetBottom());
                    l = Math.max(l, dc.getSafeInsetLeft());
                    r = Math.max(r, dc.getSafeInsetRight());
                }
            }
            insetTop = t;
            insetBottom = Math.min(b, 200);
            insetLeft = l;
            insetRight = r;
            insetImeBottom = b > 200 ? b : 0;
        }
    }

    private void installBackCallback() {
        if (Build.VERSION.SDK_INT >= 33) {
            try {
                OnBackInvokedCallback cb = new OnBackInvokedCallback() {
                    @Override
                    public void onBackInvoked() {
                        backRequested = true;
                    }
                };
                backCallback = cb;
                getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                    cb
                );
            } catch (Throwable t) {
                Log.w("WHJNI", "OnBackInvokedCallback registration failed", t);
            }
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        backRequested = true;
    }

    @Override
    protected void onPause() {
        pauseFlushPending = true;
        super.onPause();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        handleNotificationIntent(intent);
    }

    private void handleNotificationIntent(Intent intent) {
        if (intent == null) return;
        String action = intent.getStringExtra("wh_action");
        if (ACTION_STOP_TTS.equals(action)) {
            stopTts();
            dismissTtsNotification();
            ttsStopNotificationRequested = true;
            intent.removeExtra("wh_action");
        }
    }

    @Override
    protected void onDestroy() {
        if (Build.VERSION.SDK_INT >= 33 && backCallback != null) {
            try {
                getOnBackInvokedDispatcher().unregisterOnBackInvokedCallback(
                    (OnBackInvokedCallback) backCallback
                );
            } catch (Throwable ignored) {}
            backCallback = null;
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
            activeUtteranceId = null;
            ttsReady = false;
            ttsSpeaking = false;
            ttsRangeStart = -1;
            ttsRangeEnd = -1;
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
        return new int[] { ttsRangeStart, ttsRangeEnd };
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
            NotificationManager nm = (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
            if (nm == null) return;
            if (Build.VERSION.SDK_INT >= 26) {
                NotificationChannel ch = new NotificationChannel(
                    TTS_CHANNEL_ID,
                    "Read aloud",
                    NotificationManager.IMPORTANCE_LOW
                );
                ch.setSound(null, null);
                ch.enableVibration(false);
                nm.createNotificationChannel(ch);
            }
            Intent openIntent = new Intent(this, MainActivity.class);
            openIntent.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
            int flags = PendingIntent.FLAG_UPDATE_CURRENT;
            if (Build.VERSION.SDK_INT >= 23) {
                flags |= PendingIntent.FLAG_IMMUTABLE;
            }
            PendingIntent openPi = PendingIntent.getActivity(this, 1, openIntent, flags);

            Intent stopIntent = new Intent(this, MainActivity.class);
            stopIntent.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
            stopIntent.putExtra("wh_action", ACTION_STOP_TTS);
            PendingIntent stopPi = PendingIntent.getActivity(this, 2, stopIntent, flags);

            Notification.Builder b = Build.VERSION.SDK_INT >= 26
                ? new Notification.Builder(this, TTS_CHANNEL_ID)
                : new Notification.Builder(this);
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

    public void playToneMotif(final float[] freqsHz, final int[] durationsMs) {
        if (freqsHz == null || durationsMs == null || freqsHz.length == 0) return;
        final int n = Math.min(freqsHz.length, durationsMs.length);
        try {
            chimeExecutor.execute(new Runnable() {
                @Override
                public void run() {
                    final int sampleRate = 44100;
                    int totalSamples = 0;
                    for (int i = 0; i < n; i++) {
                        int d = Math.max(10, Math.min(400, durationsMs[i]));
                        totalSamples += (sampleRate * d) / 1000;
                    }
                    if (totalSamples <= 0) return;
                    short[] pcm = new short[totalSamples];
                    int offset = 0;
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
                                ? Math.sin(2.0 * Math.PI * freq * s / sampleRate) * 0.18 * env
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
                        int bytes = pcm.length * 2;
                        track = new AudioTrack(
                            attrs,
                            fmt,
                            Math.max(bytes, AudioTrack.getMinBufferSize(sampleRate, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_16BIT)),
                            AudioTrack.MODE_STATIC,
                            android.media.AudioManager.AUDIO_SESSION_ID_GENERATE
                        );
                        track.write(pcm, 0, pcm.length);
                        track.play();
                        Thread.sleep((long) ((pcm.length * 1000.0) / sampleRate) + 40L);
                    } catch (Throwable t) {
                        Log.w("WHJNI", "playToneMotif failed", t);
                    } finally {
                        if (track != null) {
                            try {
                                track.stop();
                            } catch (Throwable ignored) {}
                            try {
                                track.release();
                            } catch (Throwable ignored) {}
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

    public byte[] renderPdfPageCached(String path, int pageIndex, int dpi) {
        if (path == null || path.isEmpty() || pageIndex < 0) return null;
        final long maxPixels = 8_000_000L;
        synchronized (pdfLock) {
            PdfRenderer.Page page = null;
            Bitmap bitmap = null;
            try {
                if (cachedPdfRenderer == null || !path.equals(cachedPdfPath)) {
                    closeCachedPdf();
                    ParcelFileDescriptor fd = ParcelFileDescriptor.open(
                        new File(path),
                        ParcelFileDescriptor.MODE_READ_ONLY
                    );
                    PdfRenderer renderer = new PdfRenderer(fd);
                    cachedPdfPath = path;
                    cachedPdfFd = fd;
                    cachedPdfRenderer = renderer;
                }
                if (pageIndex >= cachedPdfRenderer.getPageCount()) {
                    return null;
                }
                page = cachedPdfRenderer.openPage(pageIndex);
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

    public boolean speakTts(String text, String lang, float rate) {
        synchronized (ttsLock) {
            TextToSpeech engine = tts;
            if (engine == null || !ttsReady || text == null || text.trim().isEmpty()) {
                Log.w("WHJNI", "speakTts unavailable ready=" + ttsReady + " hasEngine=" + (engine != null));
                return false;
            }
            String tag = mapTtsLanguageTag(lang);
            Locale locale = Locale.forLanguageTag(tag);
            int langRes = engine.setLanguage(locale);
            if (langRes == TextToSpeech.LANG_MISSING_DATA || langRes == TextToSpeech.LANG_NOT_SUPPORTED) {
                Log.w("WHJNI", "speakTts language unsupported: " + tag + " code=" + langRes);
                return false;
            }
            float clamped = Math.max(0.5f, Math.min(2.0f, rate));
            engine.setSpeechRate(clamped);
            String utteranceId = "wh-" + System.nanoTime();
            activeUtteranceId = utteranceId;
            ttsSpeaking = true;
            ttsRangeStart = -1;
            ttsRangeEnd = -1;
            int rc = engine.speak(
                text,
                TextToSpeech.QUEUE_FLUSH,
                null,
                utteranceId
            );
            if (rc != TextToSpeech.SUCCESS) {
                if (utteranceId.equals(activeUtteranceId)) {
                    ttsSpeaking = false;
                }
                Log.w("WHJNI", "speakTts failed rc=" + rc);
                return false;
            }
            return true;
        }
    }

    public void stopTts() {
        synchronized (ttsLock) {
            activeUtteranceId = null;
            ttsSpeaking = false;
            ttsRangeStart = -1;
            ttsRangeEnd = -1;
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
}
