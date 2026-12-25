//! Text-to-speech: Microsoft Edge TTS synthesis (`edge-tts-rust`) plus
//! playback through `rodio`. Desktop only: the crates are declared under
//! `cfg(not(target_os = "android"))` in Cargo.toml, and the Android build
//! gets stubs with the same API that return an error.
//!
//! Synthesis (`synthesize`) is blocking by design — callers run it on a
//! worker thread. Playback (`TtsPlayer`) owns the rodio output stream and
//! sink and must only be touched from the UI thread.

use crate::model::{Prefs, VocabStatus};
use std::collections::BTreeMap;
use std::fmt;

pub const DESKTOP_ONLY_ERROR: &str = "Text-to-speech is desktop-only in this build.";

/// Unified TTS configuration resolved from `Prefs` across all 4 engines:
/// `"edge"` | `"system"` | `"piper"` | `"openai_compat"`.
#[derive(Debug, Clone)]
pub struct TtsConfig {
    pub engine: String,
    pub rate_preset: String,
    pub online_allowed: bool,
    pub voice_overrides: BTreeMap<String, String>,
    pub piper_path: String,
    pub piper_model_path: String,
    pub custom_endpoint: String,
    pub custom_api_key: String,
    pub custom_model: String,
    pub custom_voice: String,
}

impl TtsConfig {
    pub fn from_prefs(prefs: &Prefs) -> Self {
        let raw_engine = prefs.tts_engine.trim().to_ascii_lowercase();
        let engine = if prefs.offline_only && (raw_engine.is_empty() || raw_engine == "edge") {
            "system".to_string()
        } else if !raw_engine.is_empty() {
            if raw_engine == "edge" && !prefs.use_edge_tts {
                "system".to_string()
            } else {
                raw_engine
            }
        } else if prefs.use_edge_tts && !prefs.offline_only {
            "edge".to_string()
        } else {
            "system".to_string()
        };
        let online_allowed = prefs.online_auto_allowed();
        Self {
            engine,
            rate_preset: prefs.tts_rate.clone(),
            online_allowed,
            voice_overrides: prefs.tts_voice_overrides.clone(),
            piper_path: prefs.tts_piper_path.clone(),
            piper_model_path: prefs.tts_piper_model_path.clone(),
            custom_endpoint: prefs.tts_custom_endpoint.clone(),
            custom_api_key: prefs.tts_custom_api_key.clone(),
            custom_model: prefs.tts_custom_model.clone(),
            custom_voice: prefs.tts_custom_voice.clone(),
        }
    }

    pub fn effective_engine(&self) -> &str {
        match self.engine.as_str() {
            "edge" if !self.online_allowed => "system",
            "openai_compat" if !self.online_allowed && !is_local_tts_url(&self.custom_endpoint) => {
                "system"
            }
            "edge" | "system" | "piper" | "openai_compat" => self.engine.as_str(),
            _ => {
                if self.online_allowed {
                    "edge"
                } else {
                    "system"
                }
            }
        }
    }

    pub fn edge_voice_for(&self, lang: &str) -> String {
        let lower = lang.to_lowercase();
        let prefix = lower.split(['-', '_']).next().unwrap_or("");
        if let Some(ov) = self
            .voice_overrides
            .get(&lower)
            .or_else(|| self.voice_overrides.get(prefix))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            return ov.to_string();
        }
        voice_for(lang).to_string()
    }

    pub fn android_voice_for(&self, lang: &str) -> String {
        lookup_android_voice(&self.voice_overrides, lang)
    }
}

fn lookup_android_voice(overrides: &BTreeMap<String, String>, lang: &str) -> String {
    let lower = lang.trim().to_ascii_lowercase();
    let exact_key = format!("android:{lower}");
    if let Some(ov) = overrides
        .get(&exact_key)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return ov.to_string();
    }
    let prefix = lower.split(['-', '_']).next().unwrap_or("");
    if !prefix.is_empty() && prefix != lower {
        let prefix_key = format!("android:{prefix}");
        if let Some(ov) = overrides
            .get(&prefix_key)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            return ov.to_string();
        }
    }
    String::new()
}

/// Resolve the saved Android TTS voice override for `lang` (empty = system default).
pub fn android_voice_for_prefs(prefs: &Prefs, lang: &str) -> String {
    lookup_android_voice(&prefs.tts_voice_overrides, lang)
}

fn is_local_tts_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .unwrap_or("");
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if let Some(inner) = host_port.strip_prefix('[') {
        inner.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// One spoken word and when it occurs in the synthesized audio, as reported
/// by Edge TTS word-boundary metadata. `offset` is from the start of the
/// audio; `duration` is how long the word is spoken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordTiming {
    pub text: String,
    pub offset: std::time::Duration,
    pub duration: std::time::Duration,
}

/// Voice by language prefix. Mirrors the production voice table in
/// `src-tauri/src/tts.rs` (plus `pt`, which production falls back to English
/// for). Unknown languages use `en-US-AriaNeural`.
// Unused on Android, where `synthesize` is a stub.
#[allow(dead_code)]
pub fn voice_for(lang: &str) -> &'static str {
    let lower = lang.to_lowercase();
    let prefix = lower.split(['-', '_']).next().unwrap_or("");
    match prefix {
        "pl" => "pl-PL-MarekNeural",
        "de" => "de-DE-FlorianMultilingualNeural",
        "es" => "es-ES-AlvaroNeural",
        "fr" => "fr-FR-RemyMultilingualNeural",
        "it" => "it-IT-GiuseppeMultilingualNeural",
        "uk" => "uk-UA-OstapNeural",
        "ru" => "ru-RU-DmitryNeural",
        "ja" => "ja-JP-KeitaNeural",
        "zh" => "zh-CN-YunjianNeural",
        "el" | "grc" => "el-GR-NestorasNeural",
        "pt" => "pt-BR-ThalitaMultilingualNeural",
        _ => "en-US-AvaMultilingualNeural",
    }
}

/// Edge TTS reports boundary timings in 100ns ticks (10,000,000 per second).
#[cfg(not(target_os = "android"))]
fn ticks_to_duration(ticks: u64) -> std::time::Duration {
    std::time::Duration::new(ticks / 10_000_000, ((ticks % 10_000_000) * 100) as u32)
}

/// Production ttsRate preset → Edge percent string
/// (`src-tauri/src/tts.rs`): slow "-25%", fast "+25%", else "+0%".
pub fn tts_rate_percent(preset: &str) -> &'static str {
    match preset {
        "slow" => "-25%",
        "fast" => "+25%",
        _ => "+0%",
    }
}

/// Production ttsRate preset → numeric rate multiplier for Android
/// `TextToSpeech.setSpeechRate`.
pub fn tts_rate_factor(preset: &str) -> f32 {
    match preset {
        "slow" => 0.75,
        "fast" => 1.25,
        _ => 1.0,
    }
}

/// Blocking synthesis of `text` spoken in `lang` to MP3 bytes. Safe to call
/// from any thread (never from the UI thread in practice: it blocks on the
/// network). A shared tokio runtime and Edge TTS client are created once
/// per process and cached, with a 14s timeout like production.
#[cfg(not(target_os = "android"))]
pub fn synthesize(
    text: &str,
    lang: &str,
    rate_percent: &str,
    use_edge: bool,
) -> Result<Vec<u8>, String> {
    Ok(synthesize_full(text, lang, rate_percent, use_edge)?.0)
}

/// Like [`synthesize`], but also returns the per-word boundary timings Edge
/// TTS reports for the audio (in spoken order), for read-along highlighting.
#[cfg(not(target_os = "android"))]
pub fn synthesize_timed(
    text: &str,
    lang: &str,
    rate_percent: &str,
    use_edge: bool,
) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    synthesize_full(text, lang, rate_percent, use_edge)
}

#[cfg(not(target_os = "android"))]
mod lru_cache {
    use super::WordTiming;
    use std::collections::VecDeque;
    use std::sync::{Mutex, OnceLock};

    const MAX_ENTRIES: usize = 64;
    type Entry = (String, Vec<u8>, Vec<WordTiming>);

    fn store() -> &'static Mutex<VecDeque<Entry>> {
        static CACHE: OnceLock<Mutex<VecDeque<Entry>>> = OnceLock::new();
        CACHE.get_or_init(|| Mutex::new(VecDeque::new()))
    }

    pub fn get(key: &str) -> Option<(Vec<u8>, Vec<WordTiming>)> {
        let mut q = store().lock().unwrap_or_else(|e| e.into_inner());
        let idx = q.iter().position(|(k, _, _)| k == key)?;
        let entry = q.remove(idx)?;
        let out = (entry.1.clone(), entry.2.clone());
        q.push_back(entry);
        Some(out)
    }

    pub fn put(key: String, audio: Vec<u8>, timings: Vec<WordTiming>) {
        if audio.is_empty() || audio.len() > 2 * 1024 * 1024 {
            return;
        }
        let mut q = store().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = q.iter().position(|(k, _, _)| k == &key) {
            q.remove(idx);
        }
        while q.len() >= MAX_ENTRIES {
            q.pop_front();
        }
        q.push_back((key, audio, timings));
    }
}

/// Unified 4-tier synthesis with 64-entry LRU cache (desktop).
#[cfg(not(target_os = "android"))]
pub fn synthesize_with_config(
    text: &str,
    lang: &str,
    config: &TtsConfig,
) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Nothing to speak.".to_string());
    }
    let engine = config.effective_engine();
    let rate_pct = tts_rate_percent(&config.rate_preset);
    let voice_key = match engine {
        "edge" => config.edge_voice_for(lang),
        "openai_compat" => format!("{}:{}", config.custom_model, config.custom_voice),
        "piper" => config.piper_model_path.clone(),
        _ => lang.to_string(),
    };
    let cache_key = format!("{engine}|{lang}|{voice_key}|{rate_pct}|{text}");
    if let Some(hit) = lru_cache::get(&cache_key) {
        return Ok(hit);
    }
    let res = match engine {
        "edge" => synthesize_edge(text, lang, rate_pct, &config.edge_voice_for(lang)),
        "piper" => synthesize_piper(text, config),
        "openai_compat" => synthesize_openai_compat(text, config),
        _ => synthesize_os_native(
            text,
            lang,
            tts_rate_factor(&config.rate_preset),
            config
                .voice_overrides
                .get(&lang.to_lowercase())
                .or_else(|| {
                    lang.split(['-', '_'])
                        .next()
                        .and_then(|p| config.voice_overrides.get(&p.to_lowercase()))
                })
                .map(String::as_str),
        ),
    };
    let mut is_fallback = false;
    let (audio, timings) = match res {
        Ok(ok) => ok,
        Err(err) if engine == "edge" => {
            // Graceful offline/network fallback to local OS speech (do NOT cache under edge| key,
            // and do NOT pass Edge Neural voice IDs like "de-DE-KatjaNeural" to macOS `say`/Linux `espeak-ng`).
            is_fallback = true;
            synthesize_os_native(
                text,
                lang,
                tts_rate_factor(&config.rate_preset),
                None,
            )
            .map_err(|_| err)?
        }
        Err(err) => return Err(err),
    };
    if !is_fallback {
        lru_cache::put(cache_key, audio.clone(), timings.clone());
    }
    Ok((audio, timings))
}

#[cfg(target_os = "android")]
pub fn synthesize_with_config(
    _text: &str,
    _lang: &str,
    _config: &TtsConfig,
) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    Err(DESKTOP_ONLY_ERROR.to_string())
}

/// Prefetch a sentence into the LRU cache on a detached low-priority worker.
#[cfg(not(target_os = "android"))]
pub fn prefetch_with_config(text: String, lang: String, config: TtsConfig) {
    if text.trim().is_empty() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("wh-tts-prefetch".to_string())
        .spawn(move || {
            let _ = synthesize_with_config(&text, &lang, &config);
        });
}

#[cfg(target_os = "android")]
pub fn prefetch_with_config(_text: String, _lang: String, _config: TtsConfig) {}

#[cfg(not(target_os = "android"))]
fn synthesize_full(
    text: &str,
    lang: &str,
    rate_percent: &str,
    use_edge: bool,
) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    if !use_edge {
        let factor = if rate_percent.starts_with('-') {
            0.75
        } else if rate_percent.starts_with("+2") || rate_percent.starts_with("+3") {
            1.25
        } else {
            1.0
        };
        return synthesize_os_native(text, lang, factor, None);
    }
    let voice = voice_for(lang).to_string();
    let cache_key = format!("edge|{lang}|{voice}|{rate_percent}|{}", text.trim());
    if let Some(hit) = lru_cache::get(&cache_key) {
        return Ok(hit);
    }
    let (audio, timings) = synthesize_edge(text, lang, rate_percent, &voice)?;
    lru_cache::put(cache_key, audio.clone(), timings.clone());
    Ok((audio, timings))
}

#[cfg(not(target_os = "android"))]
fn synthesize_edge(
    text: &str,
    _lang: &str,
    rate_percent: &str,
    voice: &str,
) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    use edge_tts_rust::{Boundary, EdgeTtsClient, SpeakOptions};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    const TIMEOUT_SECONDS: u64 = 14;

    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    static CLIENT: Mutex<Option<EdgeTtsClient>> = Mutex::new(None);

    fn runtime() -> Result<&'static tokio::runtime::Runtime, String> {
        if let Some(runtime) = RUNTIME.get() {
            return Ok(runtime);
        }
        let built = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        Ok(RUNTIME.get_or_init(move || built))
    }

    fn client() -> Result<EdgeTtsClient, String> {
        if let Some(client) = CLIENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            return Ok(client.clone());
        }
        let built = EdgeTtsClient::builder()
            .ws_pool_size(0)
            .ws_warmup(false)
            .build()
            .map_err(|error| error.to_string())?;
        let mut guard = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.get_or_insert(built).clone())
    }

    let client = client()?;
    let voice = voice.to_string();
    let text = text.to_string();
    let rate = rate_percent.to_string();
    let result = runtime()?.block_on(async move {
        let options = SpeakOptions {
            voice,
            rate,
            boundary: Boundary::Word,
            output_format: edge_tts_rust::DEFAULT_OUTPUT_FORMAT_MP3.to_string(),
            ..SpeakOptions::default()
        };
        tokio::time::timeout(
            Duration::from_secs(TIMEOUT_SECONDS),
            client.synthesize(text, options),
        )
        .await
        .map_err(|_| format!("TTS request timed out after {TIMEOUT_SECONDS} seconds"))?
        .map_err(|error| error.to_string())
    })?;
    let timings = result
        .boundaries
        .into_iter()
        .filter(|boundary| boundary.kind == Boundary::Word)
        .map(|boundary| WordTiming {
            text: boundary.text,
            offset: ticks_to_duration(boundary.offset_ticks),
            duration: ticks_to_duration(boundary.duration_ticks),
        })
        .collect();
    Ok((result.audio, timings))
}

/// In-process Windows WinRT `SpeechSynthesizer` (zero `powershell.exe` spawn!).
#[cfg(windows)]
fn synthesize_os_native(
    text: &str,
    lang: &str,
    rate_factor: f32,
    voice_override: Option<&str>,
) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    use windows::core::HSTRING;
    use windows::Media::SpeechSynthesis::SpeechSynthesizer;
    use windows::Storage::Streams::DataReader;
    use windows::Win32::System::Com::CoIncrementMTAUsage;

    static MTA_COOKIE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    MTA_COOKIE.get_or_init(|| {
        unsafe {
            let _ = CoIncrementMTAUsage();
        }
    });

    let synth = SpeechSynthesizer::new().map_err(|e| format!("WinRT TTS init failed: {e}"))?;
    let target_prefix = lang
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let override_lc = voice_override.map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    if override_lc.is_some() || !target_prefix.is_empty() {
        if let Ok(voices) = SpeechSynthesizer::AllVoices() {
            let count = voices.Size().unwrap_or(0);
            let mut lang_match = None;
            for i in 0..count {
                if let Ok(v) = voices.GetAt(i) {
                    if let Some(ref ov) = override_lc {
                        let dname = v.DisplayName().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                        let vid = v.Id().map(|s| s.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                        if dname == *ov || dname.contains(ov) || vid.contains(ov) {
                            let _ = synth.SetVoice(&v);
                            lang_match = None;
                            break;
                        }
                    }
                    if lang_match.is_none() && !target_prefix.is_empty() {
                        if let Ok(vlang) = v.Language() {
                            let vl = vlang.to_string_lossy().to_ascii_lowercase();
                            if vl == lang.to_ascii_lowercase()
                                || vl.starts_with(&format!("{target_prefix}-"))
                                || vl == target_prefix
                            {
                                lang_match = Some(v);
                                if override_lc.is_none() {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            if let Some(v) = lang_match {
                let _ = synth.SetVoice(&v);
            }
        }
    }
    if let Ok(opts) = synth.Options() {
        let _ = opts.SetSpeakingRate((rate_factor as f64).clamp(0.5, 2.5));
    }
    let stream = synth
        .SynthesizeTextToStreamAsync(&HSTRING::from(text))
        .map_err(|e| {
            let _ = synth.Close();
            format!("WinRT TTS async failed: {e}")
        })?
        .join()
        .map_err(|e| {
            let _ = synth.Close();
            format!("WinRT TTS synthesis failed: {e}")
        })?;
    let size = stream
        .Size()
        .map_err(|e| format!("WinRT TTS stream size failed: {e}"))? as usize;
    if size == 0 || size > 16 * 1024 * 1024 {
        let _ = stream.Close();
        let _ = synth.Close();
        return Err("WinRT TTS returned empty or oversized audio.".to_string());
    }
    let input = stream
        .GetInputStreamAt(0)
        .map_err(|e| {
            let _ = stream.Close();
            let _ = synth.Close();
            format!("WinRT TTS stream read failed: {e}")
        })?;
    let reader = DataReader::CreateDataReader(&input).map_err(|e| {
        let _ = stream.Close();
        let _ = synth.Close();
        format!("WinRT DataReader failed: {e}")
    })?;
    let mut bytes = Vec::with_capacity(size);
    while bytes.len() < size {
        let remaining = (size - bytes.len()) as u32;
        let loaded = reader
            .LoadAsync(remaining)
            .map_err(|e| format!("WinRT DataReader load failed: {e}"))?
            .join()
            .map_err(|e| format!("WinRT DataReader load join failed: {e}"))? as usize;
        if loaded == 0 {
            break;
        }
        let mut chunk = vec![0u8; loaded];
        reader
            .ReadBytes(&mut chunk)
            .map_err(|e| format!("WinRT ReadBytes failed: {e}"))?;
        bytes.extend_from_slice(&chunk);
    }
    let _ = reader.Close();
    let _ = stream.Close();
    let _ = synth.Close();
    if bytes.is_empty() {
        return Err("WinRT TTS returned empty audio bytes.".to_string());
    }
    Ok((bytes, Vec::new()))
}

#[cfg(all(not(windows), not(target_os = "android")))]
fn synthesize_os_native(
    text: &str,
    lang: &str,
    rate_factor: f32,
    voice_override: Option<&str>,
) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    struct TmpGuard(std::path::PathBuf);
    impl Drop for TmpGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = TmpGuard(std::env::temp_dir().join(format!("wh-os-tts-{}-{seq}.wav", std::process::id())));
    let prefix = lang.split(['-', '_']).next().unwrap_or("en");
    #[cfg(target_os = "macos")]
    {
        let wpm = ((180.0 * rate_factor).round() as i32).clamp(90, 360).to_string();
        let mut cmd = std::process::Command::new("say");
        if let Some(ov) = voice_override.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.args(["-v", ov]);
        }
        let _ = prefix;
        let status = cmd
            .args(["-r", &wpm, "-o", &tmp.0.to_string_lossy(), "--data-format=LEI16@22050", "--", text])
            .status()
            .map_err(|e| format!("say failed: {e}"))?;
        if !status.success() {
            return Err("say exited with error".to_string());
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let wpm = ((165.0 * rate_factor).round() as i32).clamp(80, 360).to_string();
        let voice = voice_override.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(prefix);
        let status = std::process::Command::new("espeak-ng")
            .args(["-v", voice, "-s", &wpm, "-w", &tmp.0.to_string_lossy(), "--", text])
            .status()
            .or_else(|_| {
                std::process::Command::new("espeak")
                    .args(["-v", voice, "-s", &wpm, "-w", &tmp.0.to_string_lossy(), "--", text])
                    .status()
            })
            .map_err(|e| format!("espeak-ng failed: {e}"))?;
        if !status.success() {
            return Err("espeak exited with error".to_string());
        }
    }
    let bytes = std::fs::read(&tmp.0).map_err(|e| e.to_string())?;
    Ok((bytes, Vec::new()))
}

#[cfg(not(target_os = "android"))]
fn synthesize_piper(text: &str, config: &TtsConfig) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    use std::io::{Read, Write};
    struct TmpGuard(std::path::PathBuf);
    impl Drop for TmpGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let bin = if config.piper_path.trim().is_empty() {
        "piper"
    } else {
        config.piper_path.trim()
    };
    let model = config.piper_model_path.trim();
    if model.is_empty() {
        return Err("Configure Piper .onnx model path in Settings.".to_string());
    }
    static PIPER_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = PIPER_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = TmpGuard(std::env::temp_dir().join(format!("wh-piper-{}-{seq}.wav", std::process::id())));
    let length_scale = format!("{:.2}", (1.0 / tts_rate_factor(&config.rate_preset)).clamp(0.4, 2.5));
    let mut cmd = std::process::Command::new(bin);
    cmd.args([
        "--model",
        model,
        "--length_scale",
        &length_scale,
        "--output_file",
        &tmp.0.to_string_lossy(),
    ])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("Piper start failed: {e}"))?;
    let stderr_pipe = child.stderr.take();
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut e) = stderr_pipe {
            let _ = e.read_to_end(&mut buf);
        }
        buf
    });
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    let start = std::time::Instant::now();
    let timeout = std::time::Duration::from_secs(45);
    let status = loop {
        if let Some(st) = child.try_wait().map_err(|e| format!("Piper wait failed: {e}"))? {
            break st;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stderr_handle.join();
            return Err("Piper timed out after 45s.".to_string());
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    if !status.success() {
        return Err(format!(
            "Piper exited with {}: {}",
            status,
            String::from_utf8_lossy(&stderr_bytes).trim()
        ));
    }
    let bytes = std::fs::read(&tmp.0).map_err(|e| e.to_string())?;
    Ok((bytes, Vec::new()))
}

#[cfg(not(target_os = "android"))]
fn synthesize_openai_compat(
    text: &str,
    config: &TtsConfig,
) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    use std::io::Read;
    let raw = config.custom_endpoint.trim().trim_end_matches('/');
    if raw.is_empty() {
        return Err("Configure an OpenAI-compatible TTS endpoint in Settings.".to_string());
    }
    let url = if raw.ends_with("/audio/speech") {
        raw.to_string()
    } else if raw.ends_with("/v1") {
        format!("{raw}/audio/speech")
    } else {
        format!("{raw}/v1/audio/speech")
    };
    let model = if config.custom_model.trim().is_empty() {
        "kokoro"
    } else {
        config.custom_model.trim()
    };
    let voice = if config.custom_voice.trim().is_empty() {
        "af_heart"
    } else {
        config.custom_voice.trim()
    };
    let body = serde_json::json!({
        "model": model,
        "input": text,
        "voice": voice,
        "response_format": "mp3",
        "speed": tts_rate_factor(&config.rate_preset),
    })
    .to_string();
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(25))
        .build();
    let mut req = agent.post(&url).set("Content-Type", "application/json");
    if !config.custom_api_key.trim().is_empty() {
        req = req.set(
            "Authorization",
            &format!("Bearer {}", config.custom_api_key.trim()),
        );
    }
    let resp = req
        .send_string(&body)
        .map_err(|e| format!("Custom TTS request failed: {e}"))?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take(8 * 1024 * 1024)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.is_empty() {
        return Err("Custom TTS returned empty audio.".to_string());
    }
    Ok((buf, Vec::new()))
}

#[cfg(target_os = "android")]
pub fn synthesize(
    _text: &str,
    _lang: &str,
    _rate_percent: &str,
    _use_edge: bool,
) -> Result<Vec<u8>, String> {
    Err(DESKTOP_ONLY_ERROR.to_string())
}

#[cfg(target_os = "android")]
pub fn synthesize_timed(
    _text: &str,
    _lang: &str,
    _rate_percent: &str,
    _use_edge: bool,
) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    Err(DESKTOP_ONLY_ERROR.to_string())
}

/// MP3 player owning the rodio output stream + sink (desktop). On Android
/// this is a stub: `play` errors, `is_playing` is always false.
#[cfg(not(target_os = "android"))]
pub struct TtsPlayer {
    inner: Option<(rodio::OutputStream, rodio::OutputStreamHandle, rodio::Sink)>,
}

#[cfg(target_os = "android")]
pub struct TtsPlayer;

impl fmt::Debug for TtsPlayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TtsPlayer").finish_non_exhaustive()
    }
}

#[cfg(not(target_os = "android"))]
impl TtsPlayer {
    /// Lazy constructor — opens no audio device until the first `play` call,
    /// avoiding startup stalls and idle device holds.
    pub fn new() -> Self {
        TtsPlayer { inner: None }
    }

    fn open() -> Option<(rodio::OutputStream, rodio::OutputStreamHandle, rodio::Sink)> {
        let (stream, handle) = rodio::OutputStream::try_default().ok()?;
        let sink = rodio::Sink::try_new(&handle).ok()?;
        Some((stream, handle, sink))
    }

    /// Decode `mp3` and queue it for playback, replacing anything current.
    /// Drops the previous `Sink` and opens a fresh one (never calling `stop()`
    /// followed by `append()` on the same `rodio::Sink`, which deadlocks in
    /// rodio 0.20 if the OS audio stream disconnected!).
    pub fn play(&mut self, mp3: Vec<u8>) -> Result<f32, String> {
        use rodio::Source;

        let byte_len = mp3.len();
        let source = rodio::Decoder::new(std::io::Cursor::new(mp3))
            .map_err(|error| format!("Could not decode TTS audio: {error}"))?;
        let duration = source
            .total_duration()
            .map(|duration| duration.as_secs_f32())
            .unwrap_or_else(|| (byte_len as f32 / 6000.0).max(0.3));
        // Drop old sink non-blockingly first, then create a fresh Sink (reopen stream once on error).
        let fresh = if let Some((stream, handle, old_sink)) = self.inner.take() {
            drop(old_sink);
            match rodio::Sink::try_new(&handle) {
                Ok(new_sink) => Some((stream, handle, new_sink)),
                Err(_) => {
                    drop(stream);
                    Self::open()
                }
            }
        } else {
            Self::open()
        };
        let Some((stream, handle, sink)) = fresh else {
            return Err("No audio output device is available.".to_string());
        };
        sink.append(source);
        self.inner = Some((stream, handle, sink));
        Ok(duration)
    }

    pub fn stop(&mut self) {
        if let Some((stream, handle, old_sink)) = self.inner.take() {
            drop(old_sink);
            self.inner = rodio::Sink::try_new(&handle)
                .ok()
                .map(|s| (stream, handle, s));
        }
    }

    pub fn is_playing(&self) -> bool {
        self.inner.as_ref().map_or(false, |(_, _, sink)| !sink.empty())
    }
}

#[cfg(target_os = "android")]
pub fn speak_android(text: &str, lang: &str, rate_preset: &str) -> Result<(), String> {
    crate::android_jni::speak_tts_android(text, lang, tts_rate_factor(rate_preset))
}

#[cfg(target_os = "android")]
pub fn speak_android_with_voice(
    text: &str,
    lang: &str,
    rate_preset: &str,
    voice: &str,
) -> Result<(), String> {
    crate::android_jni::speak_tts_android_with_voice(
        text,
        lang,
        tts_rate_factor(rate_preset),
        voice,
    )
}

#[cfg(target_os = "android")]
pub fn speak_android_queue(
    sentences: &[String],
    start_index: usize,
    lang: &str,
    rate_preset: &str,
    voice: &str,
) -> Result<(), String> {
    crate::android_jni::speak_tts_queue_android(
        sentences,
        start_index,
        lang,
        tts_rate_factor(rate_preset),
        voice,
    )
}

#[cfg(target_os = "android")]
pub fn stop_android() {
    crate::android_jni::stop_tts_android();
}

#[cfg(target_os = "android")]
pub fn is_speaking_android() -> bool {
    crate::android_jni::is_tts_speaking_android()
}

#[cfg(target_os = "android")]
impl TtsPlayer {
    pub fn new() -> Self {
        TtsPlayer
    }

    pub fn play(&mut self, _mp3: Vec<u8>) -> Result<f32, String> {
        Err(DESKTOP_ONLY_ERROR.to_string())
    }

    pub fn stop(&mut self) {
        stop_android();
    }

    pub fn is_playing(&self) -> bool {
        is_speaking_android()
    }
}

impl Default for TtsPlayer {
    fn default() -> Self {
        Self::new()
    }
}

/// One oscillator blip of a feedback tone: frequency, start offset and
/// duration in seconds, and whether it is a triangle (vs sine) wave.
/// Mirrors `StatusTone` in production `src/web/js/status-sounds.ts`.
#[derive(Debug, Clone, Copy)]
struct ToneSpec {
    frequency: f32,
    #[allow(dead_code)]
    offset: f32,
    duration: f32,
    #[allow(dead_code)]
    triangle: bool,
}

/// Production `STATUS_TONES`: the motif played per word status.
fn status_tones(status: VocabStatus) -> &'static [ToneSpec] {
    match status {
        VocabStatus::New => &[ToneSpec {
            frequency: 523.25,
            offset: 0.0,
            duration: 0.11,
            triangle: false,
        }],
        VocabStatus::Learning => &[
            ToneSpec {
                frequency: 392.0,
                offset: 0.0,
                duration: 0.12,
                triangle: true,
            },
            ToneSpec {
                frequency: 493.88,
                offset: 0.09,
                duration: 0.14,
                triangle: true,
            },
        ],
        VocabStatus::Known => &[
            ToneSpec {
                frequency: 523.25,
                offset: 0.0,
                duration: 0.11,
                triangle: false,
            },
            ToneSpec {
                frequency: 659.25,
                offset: 0.075,
                duration: 0.12,
                triangle: false,
            },
            ToneSpec {
                frequency: 783.99,
                offset: 0.15,
                duration: 0.18,
                triangle: false,
            },
        ],
        VocabStatus::Ignored => &[
            ToneSpec {
                frequency: 369.99,
                offset: 0.0,
                duration: 0.13,
                triangle: true,
            },
            ToneSpec {
                frequency: 277.18,
                offset: 0.09,
                duration: 0.18,
                triangle: false,
            },
        ],
    }
}

/// Production `REVIEW_GRADE_TONES`: one rising sine blip per grade 1–5.
fn grade_tone(quality: i32) -> Option<&'static [ToneSpec]> {
    // One literal table per grade (a runtime `frequency` variable would
    // not const-promote to a `&'static` slice).
    let tones: &[ToneSpec] = match quality {
        1 => &[ToneSpec {
            frequency: 329.63,
            offset: 0.0,
            duration: 0.08,
            triangle: false,
        }],
        2 => &[ToneSpec {
            frequency: 392.0,
            offset: 0.0,
            duration: 0.08,
            triangle: false,
        }],
        3 => &[ToneSpec {
            frequency: 440.0,
            offset: 0.0,
            duration: 0.08,
            triangle: false,
        }],
        4 => &[ToneSpec {
            frequency: 523.25,
            offset: 0.0,
            duration: 0.08,
            triangle: false,
        }],
        5 => &[ToneSpec {
            frequency: 659.25,
            offset: 0.0,
            duration: 0.08,
            triangle: false,
        }],
        _ => return None,
    };
    Some(tones)
}

/// Current feedback-sound volume 0..=1 (production `statusSoundVolume`,
/// default 0.55), synced from prefs by the app shell.
static STATUS_SOUND_VOLUME_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0.55f32.to_bits());

/// Clamp + store the feedback-sound volume used by the status/grade tones.
pub fn set_status_sound_volume(volume: f32) {
    let clamped = volume.clamp(0.0, 1.0);
    STATUS_SOUND_VOLUME_BITS.store(clamped.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

fn status_sound_volume() -> f32 {
    f32::from_bits(STATUS_SOUND_VOLUME_BITS.load(std::sync::atomic::Ordering::Relaxed))
        .clamp(0.0, 1.0)
}

/// Mix `tones` into a short 16-bit PCM WAV in memory: 18 ms attack per
/// tone, linear decay to silence at the tone end (production fades each
/// oscillator out over its duration), at volume × master gain 0.18.
#[cfg(not(target_os = "android"))]
fn render_tones_wav(tones: &[ToneSpec]) -> Vec<u8> {
    const SAMPLE_RATE: u32 = 44_100;
    let amplitude = status_sound_volume() * 0.18;
    const ATTACK_SECONDS: f32 = 0.018;

    let total_seconds: f32 = tones
        .iter()
        .map(|tone| tone.offset + tone.duration)
        .fold(0.0, f32::max)
        + 0.02;
    let sample_count = (total_seconds * SAMPLE_RATE as f32).ceil() as usize;
    let mut samples = vec![0.0f32; sample_count];
    for tone in tones {
        let start = (tone.offset * SAMPLE_RATE as f32) as usize;
        let count = (tone.duration * SAMPLE_RATE as f32) as usize;
        for (index, out) in samples.iter_mut().skip(start).take(count).enumerate() {
            let t = index as f32 / SAMPLE_RATE as f32;
            let angle = std::f32::consts::TAU * tone.frequency * t;
            let wave = if tone.triangle {
                (2.0 / std::f32::consts::PI) * angle.sin().asin()
            } else {
                angle.sin()
            };
            let attack = (t / ATTACK_SECONDS).min(1.0);
            let decay = ((tone.duration - t) / tone.duration).max(0.0);
            *out += wave * attack * decay * amplitude;
        }
    }

    let data_len = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + samples.len() * 2);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_len).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        let value = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        wav.extend_from_slice(&value.to_le_bytes());
    }
    wav
}

/// Shared audio worker for one-shot UI tones and cancellable word speech.
/// Opens `rodio::OutputStream` lazily and drops it after ~5s of idleness so
/// rapid clicks never spawn overlapping threads or audio handles.
#[cfg(not(target_os = "android"))]
mod audio_worker {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, OnceLock};
    use std::time::{Duration, Instant};

    enum Msg {
        Tones(&'static [super::ToneSpec]),
        Speech { generation: u64, mp3: Vec<u8> },
        Stop,
    }

    const IDLE_RELEASE: Duration = Duration::from_secs(5);
    static SPEECH_GEN: AtomicU64 = AtomicU64::new(0);
    static SENDER: OnceLock<mpsc::Sender<Msg>> = OnceLock::new();

    fn sender() -> &'static mpsc::Sender<Msg> {
        SENDER.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<Msg>();
            let _ = std::thread::Builder::new()
                .name("wh-audio".to_string())
                .spawn(move || worker_loop(rx));
            tx
        })
    }

    fn open_stream() -> Option<(rodio::OutputStream, rodio::OutputStreamHandle)> {
        rodio::OutputStream::try_default().ok()
    }

    fn replace_sink(
        device: &mut Option<(rodio::OutputStream, rodio::OutputStreamHandle)>,
        slot: &mut Option<rodio::Sink>,
        source: rodio::Decoder<std::io::Cursor<Vec<u8>>>,
    ) {
        // Drop old Sink non-blockingly (rodio 0.20 stop()+append() deadlocks on stale streams).
        *slot = None;
        if device.is_none() {
            *device = open_stream();
        }
        let mut created = device
            .as_ref()
            .and_then(|(_, handle)| rodio::Sink::try_new(handle).ok());
        if created.is_none() {
            *device = open_stream();
            created = device
                .as_ref()
                .and_then(|(_, handle)| rodio::Sink::try_new(handle).ok());
        }
        if let Some(s) = created {
            s.append(source);
            *slot = Some(s);
        }
    }

    fn worker_loop(rx: mpsc::Receiver<Msg>) {
        let mut device: Option<(rodio::OutputStream, rodio::OutputStreamHandle)> = None;
        let mut speech_sink: Option<rodio::Sink> = None;
        let mut tone_sink: Option<rodio::Sink> = None;
        let mut last_active = Instant::now();

        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Msg::Tones(tones)) => {
                    let wav = super::render_tones_wav(tones);
                    if let Ok(source) = rodio::Decoder::new(std::io::Cursor::new(wav)) {
                        replace_sink(&mut device, &mut tone_sink, source);
                    }
                    last_active = Instant::now();
                }
                Ok(Msg::Stop) => {
                    speech_sink = None;
                    last_active = Instant::now();
                }
                Ok(Msg::Speech { generation, mp3 }) => {
                    if generation != SPEECH_GEN.load(Ordering::Acquire) {
                        continue;
                    }
                    if let Ok(source) = rodio::Decoder::new(std::io::Cursor::new(mp3)) {
                        replace_sink(&mut device, &mut speech_sink, source);
                    }
                    last_active = Instant::now();
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let busy = speech_sink.as_ref().is_some_and(|s| !s.empty())
                        || tone_sink.as_ref().is_some_and(|s| !s.empty());
                    if busy {
                        last_active = Instant::now();
                    } else if device.is_some() && last_active.elapsed() >= IDLE_RELEASE {
                        speech_sink = None;
                        tone_sink = None;
                        device = None;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    pub fn play_tones(tones: &'static [super::ToneSpec]) {
        if !tones.is_empty() {
            let _ = sender().send(Msg::Tones(tones));
        }
    }

    fn fetch_tx() -> &'static mpsc::Sender<(u64, String, String, super::TtsConfig)> {
        static FETCH_TX: OnceLock<mpsc::Sender<(u64, String, String, super::TtsConfig)>> =
            OnceLock::new();
        FETCH_TX.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<(u64, String, String, super::TtsConfig)>();
            let _ = std::thread::Builder::new()
                .name("wh-tts-fetch".to_string())
                .spawn(move || {
                    while let Ok(mut item) = rx.recv() {
                        // Latest-wins coalescing for rapid word clicks.
                        while let Ok(newer) = rx.try_recv() {
                            item = newer;
                        }
                        let (generation, text, lang, config) = item;
                        if generation != SPEECH_GEN.load(Ordering::Acquire) {
                            continue;
                        }
                        match super::synthesize_with_config(&text, &lang, &config) {
                            Ok((mp3, _)) => {
                                if generation == SPEECH_GEN.load(Ordering::Acquire) {
                                    let _ = sender().send(Msg::Speech { generation, mp3 });
                                }
                            }
                            Err(err) => {
                                let eng = config.effective_engine();
                                if matches!(eng, "piper" | "openai_compat") {
                                    eprintln!("TTS ({eng}) failed: {err}");
                                } else if generation == SPEECH_GEN.load(Ordering::Acquire) {
                                    speak_system_fallback(
                                        &text,
                                        &lang,
                                        super::tts_rate_percent(&config.rate_preset),
                                        generation,
                                    );
                                }
                            }
                        }
                    }
                });
            tx
        })
    }

    pub fn speak_word_with_config(text: String, lang: String, config: super::TtsConfig) {
        if text.trim().is_empty() {
            return;
        }
        let generation = SPEECH_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = fetch_tx().send((generation, text, lang, config));
    }

    pub fn speak_word_async(text: String, lang: String, rate: String, use_edge: bool) {
        let config = super::TtsConfig {
            engine: if use_edge { "edge" } else { "system" }.to_string(),
            rate_preset: if rate.starts_with('-') {
                "slow"
            } else if rate.starts_with("+2") || rate.starts_with("+3") {
                "fast"
            } else {
                "normal"
            }
            .to_string(),
            online_allowed: use_edge,
            voice_overrides: std::collections::BTreeMap::new(),
            piper_path: String::new(),
            piper_model_path: String::new(),
            custom_endpoint: String::new(),
            custom_api_key: String::new(),
            custom_model: String::new(),
            custom_voice: String::new(),
        };
        speak_word_with_config(text, lang, config);
    }

    static ACTIVE_PROC: OnceLock<std::sync::Mutex<Option<std::process::Child>>> = OnceLock::new();

    fn active_proc() -> &'static std::sync::Mutex<Option<std::process::Child>> {
        ACTIVE_PROC.get_or_init(|| std::sync::Mutex::new(None))
    }

    pub fn stop_system_fallback() {
        SPEECH_GEN.fetch_add(1, Ordering::AcqRel);
        let _ = sender().send(Msg::Stop);
        if let Ok(mut guard) = active_proc().lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = std::thread::Builder::new()
                    .name("wh-tts-reap".to_string())
                    .spawn(move || {
                        let _ = child.wait();
                    });
            }
        }
    }

    fn speak_system_fallback(text: &str, lang: &str, rate_percent: &str, generation: u64) {
        if generation != SPEECH_GEN.load(Ordering::Acquire) || text.trim().is_empty() {
            return;
        }
        let prefix = lang.split(['-', '_']).next().unwrap_or("en");
        let child = {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt as _;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let rate = if rate_percent.starts_with('-') {
                    "-2"
                } else if rate_percent.starts_with("+2") || rate_percent.starts_with("+3") {
                    "2"
                } else {
                    "0"
                };
                std::process::Command::new("powershell")
                    .creation_flags(CREATE_NO_WINDOW)
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; try { $s.SelectVoiceByHints([System.Globalization.CultureInfo]::GetCultureInfo($env:WH_TTS_LANG)) } catch {}; $s.Rate = [int]$env:WH_TTS_RATE; $s.Speak($env:WH_TTS_TEXT)",
                    ])
                    .env("WH_TTS_TEXT", text)
                    .env("WH_TTS_LANG", prefix)
                    .env("WH_TTS_RATE", rate)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .ok()
            }
            #[cfg(target_os = "macos")]
            {
                let factor: f32 = if rate_percent.starts_with('-') { 0.78 } else if rate_percent.starts_with("+2") || rate_percent.starts_with("+3") { 1.25 } else { 1.0 };
                let wpm = ((180.0_f32 * factor).round() as i32).clamp(90, 360).to_string();
                let _ = prefix;
                std::process::Command::new("say")
                    .args(["-r", &wpm, "--", text])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .ok()
            }
            #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
            {
                let factor: f32 = if rate_percent.starts_with('-') { 0.78 } else if rate_percent.starts_with("+2") || rate_percent.starts_with("+3") { 1.25 } else { 1.0 };
                let wpm = ((165.0_f32 * factor).round() as i32).clamp(80, 360).to_string();
                ["espeak-ng", "espeak"]
                    .iter()
                    .find_map(|bin| {
                        std::process::Command::new(bin)
                            .args(["-v", prefix, "-s", &wpm, "--", text])
                            .stdin(std::process::Stdio::null())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .spawn()
                            .ok()
                    })
                    .or_else(|| {
                        std::process::Command::new("spd-say")
                            .args(["-l", prefix, "--", text])
                            .stdin(std::process::Stdio::null())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .spawn()
                            .ok()
                    })
            }
        };
        let Some(mut child) = child else {
            return;
        };
        {
            let mut guard = active_proc().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut old) = guard.take() {
                let _ = old.kill();
                let _ = old.wait();
            }
            if generation != SPEECH_GEN.load(Ordering::Acquire) {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            *guard = Some(child);
        }
        // Reap finished child when it exits naturally so Unix never leaks zombies.
        let _ = std::thread::Builder::new()
            .name("wh-tts-reap".to_string())
            .spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    let mut guard = active_proc().lock().unwrap_or_else(|e| e.into_inner());
                    match guard.as_mut() {
                        Some(c) => match c.try_wait() {
                            Ok(Some(_)) | Err(_) => {
                                *guard = None;
                                break;
                            }
                            Ok(None) => {}
                        },
                        None => break,
                    }
                }
            });
    }
}

/// Queue `tones` on the shared background audio worker so the UI thread never
/// blocks and rapid status changes reuse a single audio output stream.
#[cfg(not(target_os = "android"))]
fn play_tones(tones: &'static [ToneSpec]) {
    audio_worker::play_tones(tones);
}

/// Cancel any pending or running async word speech (Edge or OS fallback).
#[cfg(not(target_os = "android"))]
pub fn stop_word_async() {
    audio_worker::stop_system_fallback();
}

#[cfg(target_os = "android")]
pub fn stop_word_async() {
    crate::android_jni::stop_tts_android();
}

/// Speak a single word asynchronously via Edge TTS on the shared audio worker.
/// Calling it again cancels any earlier pending/active word utterance so rapid
/// clicks never spawn overlapping `OutputStream` instances.
#[cfg(not(target_os = "android"))]
pub fn speak_word_async(text: String, lang: String, rate: String, use_edge: bool) {
    audio_worker::speak_word_async(text, lang, rate, use_edge);
}

#[cfg(not(target_os = "android"))]
pub fn speak_word_with_config(text: String, lang: String, config: TtsConfig) {
    audio_worker::speak_word_with_config(text, lang, config);
}

#[cfg(target_os = "android")]
pub fn speak_word_with_config(text: String, lang: String, config: TtsConfig) {
    let voice = config.android_voice_for(&lang);
    let _ = speak_android_with_voice(&text, &lang, &config.rate_preset, &voice);
}

#[cfg(target_os = "android")]
pub fn speak_word_async(text: String, lang: String, rate: String, _use_edge: bool) {
    let preset = if rate.starts_with('-') {
        "slow"
    } else if rate.starts_with("+2") || rate.starts_with("+3") {
        "fast"
    } else {
        "normal"
    };
    let _ = speak_android(&text, &lang, preset);
}

/// Play the short feedback motif for a word status (production
/// `playStatusSound`). Callers gate on `Prefs::status_sounds_enabled`.
/// Fire-and-forget; a no-op on Android / when no audio device exists.
#[cfg(not(target_os = "android"))]
pub fn play_status_sound(status: VocabStatus) {
    play_tones(status_tones(status));
}

#[cfg(target_os = "android")]
pub fn play_status_sound(status: VocabStatus) {
    let vol = status_sound_volume();
    if vol <= 0.001 {
        return;
    }
    let tones: Vec<(f32, u32)> = status_tones(status)
        .iter()
        .map(|t| (t.frequency, (t.duration * 1000.0).round() as u32))
        .collect();
    crate::android_jni::play_tone_motif(&tones, vol);
}

/// Play the single pitch blip for a review grade 1–5 (production
/// `playReviewGradeSound`); unknown grades play nothing. Callers gate
/// on `Prefs::status_sounds_enabled`. Fire-and-forget; a no-op on
/// Android / when no audio device exists.
#[cfg(not(target_os = "android"))]
pub fn play_review_grade_sound(quality: i32) {
    if let Some(tones) = grade_tone(quality) {
        play_tones(tones);
    }
}

#[cfg(target_os = "android")]
pub fn play_review_grade_sound(quality: i32) {
    let vol = status_sound_volume();
    if vol <= 0.001 {
        return;
    }
    if let Some(specs) = grade_tone(quality) {
        let tones: Vec<(f32, u32)> = specs
            .iter()
            .map(|t| (t.frequency, (t.duration * 1000.0).round() as u32))
            .collect();
        crate::android_jni::play_tone_motif(&tones, vol);
    }
}
