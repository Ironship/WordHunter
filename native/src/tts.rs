//! Text-to-speech: Microsoft Edge TTS synthesis (`edge-tts-rust`) plus
//! playback through `rodio`. Desktop only: the crates are declared under
//! `cfg(not(target_os = "android"))` in Cargo.toml, and the Android build
//! gets stubs with the same API that return an error.
//!
//! Synthesis (`synthesize`) is blocking by design — callers run it on a
//! worker thread. Playback (`TtsPlayer`) owns the rodio output stream and
//! sink and must only be touched from the UI thread.

use crate::model::VocabStatus;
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
        "el" | "grc" => "el-GR-NestorasNeural",
        "pt" => "pt-BR-FranciscaNeural",
        _ => "en-US-AriaNeural",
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
fn synthesize_full(
    text: &str,
    lang: &str,
    rate_percent: &str,
    use_edge: bool,
) -> Result<(Vec<u8>, Vec<WordTiming>), String> {
    // Production falls back to the local speechSynthesis when Edge
    // TTS is off; native has no local engine, so synthesis fails
    // (callers surface/discard the error like a synth failure).
    if !use_edge {
        return Err("Edge TTS is disabled in Settings.".to_string());
    }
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
    let rate = rate_percent.to_string();
    let result = runtime()?.block_on(async move {
        let options = SpeakOptions {
            voice,
            rate,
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
    /// Lazy constructor — opens no audio device until the first `play` call,
    /// avoiding startup stalls and idle device holds.
    pub fn new() -> Self {
        TtsPlayer { inner: None }
    }

    fn open() -> Option<(rodio::OutputStream, rodio::Sink)> {
        let (stream, handle) = rodio::OutputStream::try_default().ok()?;
        let sink = rodio::Sink::try_new(&handle).ok()?;
        Some((stream, sink))
    }

    /// Decode `mp3` and queue it for playback, replacing anything current.
    /// Reopens the output stream once if the previous device became stale.
    /// Returns the approximate duration in seconds (used by the reader for
    /// read-along highlighting): the decoder's reported duration, or an
    /// estimate from the byte length (Edge TTS streams ~48 kbit/s MP3) when
    /// the container does not report one.
    pub fn play(&mut self, mp3: Vec<u8>) -> Result<f32, String> {
        use rodio::Source;

        let byte_len = mp3.len();
        let source = rodio::Decoder::new(std::io::Cursor::new(mp3))
            .map_err(|error| format!("Could not decode TTS audio: {error}"))?;
        let duration = source
            .total_duration()
            .map(|duration| duration.as_secs_f32())
            .unwrap_or_else(|| (byte_len as f32 / 6000.0).max(0.3));
        if self.inner.is_none() {
            self.inner = Self::open();
        }
        let Some((_, sink)) = self.inner.as_mut() else {
            return Err("No audio output device is available.".to_string());
        };
        sink.stop();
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
pub fn speak_android(text: &str, lang: &str, rate_preset: &str) -> Result<(), String> {
    crate::android_jni::speak_tts_android(text, lang, tts_rate_factor(rate_preset))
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

    fn worker_loop(rx: mpsc::Receiver<Msg>) {
        let mut device: Option<(rodio::OutputStream, rodio::OutputStreamHandle)> = None;
        let mut speech_sink: Option<rodio::Sink> = None;
        let mut tone_sink: Option<rodio::Sink> = None;
        let mut last_active = Instant::now();

        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Msg::Tones(tones)) => {
                    let wav = super::render_tones_wav(tones);
                    if device.is_none() {
                        device = open_stream();
                    }
                    if let Some((_, handle)) = device.as_ref() {
                        if let Ok(source) = rodio::Decoder::new(std::io::Cursor::new(wav)) {
                            let sink = tone_sink
                                .take()
                                .or_else(|| rodio::Sink::try_new(handle).ok());
                            if let Some(s) = sink {
                                s.stop();
                                s.append(source);
                                tone_sink = Some(s);
                            } else if let Ok(s) = rodio::Sink::try_new(handle) {
                                s.append(source);
                                tone_sink = Some(s);
                            }
                        }
                    }
                    last_active = Instant::now();
                }
                Ok(Msg::Speech { generation, mp3 }) => {
                    if generation != SPEECH_GEN.load(Ordering::Acquire) {
                        continue;
                    }
                    if device.is_none() {
                        device = open_stream();
                    }
                    let decoded = rodio::Decoder::new(std::io::Cursor::new(mp3));
                    if let (Some((_, handle)), Ok(source)) = (device.as_ref(), decoded) {
                        let sink = speech_sink
                            .take()
                            .or_else(|| rodio::Sink::try_new(handle).ok());
                        if let Some(s) = sink {
                            s.stop();
                            s.append(source);
                            speech_sink = Some(s);
                        }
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

    pub fn speak_word_async(text: String, lang: String, rate: String, use_edge: bool) {
        if text.trim().is_empty() {
            return;
        }
        let generation = SPEECH_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = std::thread::Builder::new()
            .name("wh-tts-fetch".to_string())
            .spawn(move || {
                if generation != SPEECH_GEN.load(Ordering::Acquire) {
                    return;
                }
                if !use_edge {
                    speak_system_fallback(&text, &rate, generation);
                    return;
                }
                if let Ok(mp3) = super::synthesize(&text, &lang, &rate, use_edge) {
                    if generation == SPEECH_GEN.load(Ordering::Acquire) {
                        let _ = sender().send(Msg::Speech { generation, mp3 });
                    }
                    return;
                }
                if generation == SPEECH_GEN.load(Ordering::Acquire) {
                    speak_system_fallback(&text, &rate, generation);
                }
            });
    }

    static ACTIVE_PROC: OnceLock<std::sync::Mutex<Option<std::process::Child>>> = OnceLock::new();

    fn active_proc() -> &'static std::sync::Mutex<Option<std::process::Child>> {
        ACTIVE_PROC.get_or_init(|| std::sync::Mutex::new(None))
    }

    pub fn stop_system_fallback() {
        SPEECH_GEN.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = active_proc().lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    fn speak_system_fallback(text: &str, rate_percent: &str, generation: u64) {
        if generation != SPEECH_GEN.load(Ordering::Acquire) || text.trim().is_empty() {
            return;
        }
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
                        "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.Rate = [int]$env:WH_TTS_RATE; $s.Speak($env:WH_TTS_TEXT)",
                    ])
                    .env("WH_TTS_TEXT", text)
                    .env("WH_TTS_RATE", rate)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .ok()
            }
            #[cfg(target_os = "macos")]
            {
                let _ = rate_percent;
                std::process::Command::new("say")
                    .arg("--")
                    .arg(text)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .ok()
            }
            #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
            {
                let _ = rate_percent;
                ["spd-say", "espeak-ng", "espeak"]
                    .iter()
                    .find_map(|bin| {
                        std::process::Command::new(bin)
                            .arg("--")
                            .arg(text)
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
    let tones: Vec<(f32, u32)> = status_tones(status)
        .iter()
        .map(|t| (t.frequency, (t.duration * 1000.0).round() as u32))
        .collect();
    crate::android_jni::play_tone_motif(&tones);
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
    if let Some(specs) = grade_tone(quality) {
        let tones: Vec<(f32, u32)> = specs
            .iter()
            .map(|t| (t.frequency, (t.duration * 1000.0).round() as u32))
            .collect();
        crate::android_jni::play_tone_motif(&tones);
    }
}
