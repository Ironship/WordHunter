//! Text-to-speech: Microsoft Edge TTS synthesis (`edge-tts-rust`) plus
//! playback through `rodio`. Desktop only: the crates are declared under
//! `cfg(not(target_os = "android"))` in Cargo.toml, and the Android build
//! gets stubs with the same API that return an error.
//!
//! Synthesis (`synthesize`) is blocking by design — callers run it on a
//! worker thread. Playback (`TtsPlayer`) owns the rodio output stream and
//! sink and must only be touched from the UI thread.

use std::fmt;

pub const DESKTOP_ONLY_ERROR: &str = "Text-to-speech is desktop-only in this build.";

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
fn voice_for(lang: &str) -> &'static str {
    let lower = lang.to_lowercase();
    let prefix = lower.split(['-', '_']).next().unwrap_or("");
    match prefix {
        "pl" => "pl-PL-MarekNeural",
        "de" => "de-DE-ConradNeural",
        "es" => "es-ES-AlvaroNeural",
        "fr" => "fr-FR-HenriNeural",
        "it" => "it-IT-DiegoNeural",
        "uk" => "uk-UA-OstapNeural",
        "ru" => "ru-RU-DmitryNeural",
        "ja" => "ja-JP-KeitaNeural",
        "zh" => "zh-CN-YunjianNeural",
        "el" => "el-GR-NestorasNeural",
        "pt" => "pt-BR-FranciscaNeural",
        _ => "en-US-AriaNeural",
    }
}

/// Edge TTS reports boundary timings in 100ns ticks (10,000,000 per second).
#[cfg(not(target_os = "android"))]
fn ticks_to_duration(ticks: u64) -> std::time::Duration {
    std::time::Duration::new(ticks / 10_000_000, ((ticks % 10_000_000) * 100) as u32)
}

/// Blocking synthesis of `text` spoken in `lang` to MP3 bytes. Safe to call
/// from any thread (never from the UI thread in practice: it blocks on the
/// network). A shared tokio runtime and Edge TTS client are created once
/// per process and cached, with a 14s timeout like production.
#[cfg(not(target_os = "android"))]
pub fn synthesize(text: &str, lang: &str) -> Result<Vec<u8>, String> {
    Ok(synthesize_full(text, lang)?.0)
}

/// Like [`synthesize`], but also returns the per-word boundary timings Edge
/// TTS reports for the audio (in spoken order), for read-along highlighting.
#[cfg(not(target_os = "android"))]
pub fn synthesize_timed(text: &str, lang: &str) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    synthesize_full(text, lang)
}

#[cfg(not(target_os = "android"))]
fn synthesize_full(text: &str, lang: &str) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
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
        // Only successes are cached: a failed build is retried next call.
        Ok(RUNTIME.get_or_init(move || built))
    }

    fn client() -> Result<EdgeTtsClient, String> {
        if let Some(client) = CLIENT.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            return Ok(client.clone());
        }
        let built = EdgeTtsClient::builder()
            // Dropping a timed-out synthesis is not cancellation-safe for
            // pooled sockets (mirrors production src-tauri/src/tts.rs).
            .ws_pool_size(0)
            .ws_warmup(false)
            .build()
            .map_err(|error| error.to_string())?;
        let mut guard = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.get_or_insert(built).clone())
    }

    let client = client()?;
    let voice = voice_for(lang).to_string();
    let text = text.to_string();
    let result = runtime()?.block_on(async move {
        let options = SpeakOptions {
            voice,
            rate: "+0%".to_string(),
            boundary: Boundary::Word,
            // edge-tts-rust 0.1.7 defaults to WebM/Opus, which rodio cannot
            // decode (live probe: Decoder end-of-stream). Force MP3.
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
    // `client.synthesize` already collects the metadata the server sends
    // for `Boundary::Word` into `SynthesisResult::boundaries`, in order.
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

#[cfg(target_os = "android")]
pub fn synthesize(_text: &str, _lang: &str) -> Result<Vec<u8>, String> {
    Err(DESKTOP_ONLY_ERROR.to_string())
}

#[cfg(target_os = "android")]
pub fn synthesize_timed(_text: &str, _lang: &str) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    Err(DESKTOP_ONLY_ERROR.to_string())
}

/// MP3 player owning the rodio output stream + sink (desktop). On Android
/// this is a stub: `play` errors, `is_playing` is always false.
#[cfg(not(target_os = "android"))]
pub struct TtsPlayer {
    inner: Option<(rodio::OutputStream, rodio::Sink)>,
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
    pub fn new() -> Self {
        TtsPlayer {
            inner: Self::open(),
        }
    }

    fn open() -> Option<(rodio::OutputStream, rodio::Sink)> {
        let (stream, handle) = rodio::OutputStream::try_default().ok()?;
        let sink = rodio::Sink::try_new(&handle).ok()?;
        Some((stream, sink))
    }

    /// Decode `mp3` and queue it for playback, replacing anything current.
    /// Returns the approximate duration in seconds (used by the reader for
    /// read-along highlighting): the decoder's reported duration, or an
    /// estimate from the byte length (Edge TTS streams ~48 kbit/s MP3) when
    /// the container does not report one.
    pub fn play(&mut self, mp3: Vec<u8>) -> Result<f32, String> {
        use rodio::Source;

        if self.inner.is_none() {
            self.inner = Self::open();
        }
        let Some((_, sink)) = self.inner.as_mut() else {
            return Err("No audio output device is available.".to_string());
        };
        sink.stop();
        let byte_len = mp3.len();
        let source = rodio::Decoder::new(std::io::Cursor::new(mp3))
            .map_err(|error| format!("Could not decode TTS audio: {error}"))?;
        let duration = source
            .total_duration()
            .map(|duration| duration.as_secs_f32())
            .unwrap_or_else(|| (byte_len as f32 / 6000.0).max(0.3));
        sink.append(source);
        Ok(duration)
    }

    pub fn stop(&mut self) {
        if let Some((_, sink)) = self.inner.as_mut() {
            sink.stop();
        }
    }

    pub fn is_playing(&self) -> bool {
        self.inner.as_ref().map_or(false, |(_, sink)| !sink.empty())
    }
}

#[cfg(target_os = "android")]
impl TtsPlayer {
    pub fn new() -> Self {
        TtsPlayer
    }

    pub fn play(&mut self, _mp3: Vec<u8>) -> Result<f32, String> {
        Err(DESKTOP_ONLY_ERROR.to_string())
    }

    pub fn stop(&mut self) {}

    pub fn is_playing(&self) -> bool {
        false
    }
}

impl Default for TtsPlayer {
    fn default() -> Self {
        Self::new()
    }
}
