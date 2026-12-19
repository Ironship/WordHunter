package com.wordhunter.app;

import android.app.NativeActivity;
import android.content.Intent;
import android.os.Bundle;
import android.speech.tts.TextToSpeech;
import android.speech.tts.UtteranceProgressListener;
import android.util.Log;
import java.util.Locale;

/**
 * WordHunter entry activity (declared in [package.metadata.android] of
 * native/Cargo.toml): the framework NativeActivity so the android-activity
 * glue and winit keep working, plus result recording for SAF file
 * pickers (OPEN_DOCUMENT and CREATE_DOCUMENT) and platform TextToSpeech.
 *
 * This class is compiled to classes.dex and injected into the APK by
 * scripts/inject-picker-dex.ps1 — without the dex the app cannot
 * start (ClassNotFoundException for this class).
 */
public class MainActivity extends NativeActivity {
    public static final int PICKER_REQUEST = 0xAC71;
    public static final int PICKER_CREATE_REQUEST = 0xAC72;
    public static volatile String pickerResultUri = null;

    private final Object ttsLock = new Object();
    private TextToSpeech tts;
    private volatile boolean ttsReady = false;
    private volatile boolean ttsSpeaking = false;
    private volatile String activeUtteranceId = null;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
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
                        }
                    }

                    @Override
                    public void onDone(String utteranceId) {
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsSpeaking = false;
                        }
                    }

                    @Override
                    @SuppressWarnings("deprecation")
                    public void onError(String utteranceId) {
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsSpeaking = false;
                        }
                    }

                    @Override
                    public void onError(String utteranceId, int errorCode) {
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsSpeaking = false;
                        }
                    }

                    @Override
                    public void onStop(String utteranceId, boolean interrupted) {
                        if (utteranceId != null && utteranceId.equals(activeUtteranceId)) {
                            ttsSpeaking = false;
                        }
                    }
                });
            }
        } catch (Throwable t) {
            ttsReady = false;
            Log.e("WHJNI", "Android TextToSpeech creation failed", t);
        }
    }

    @Override
    protected void onDestroy() {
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
