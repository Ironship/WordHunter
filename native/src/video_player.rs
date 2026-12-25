//! Native embedded video player synced with timestamped transcript cues.
//!
//! Desktop (`not(target_os = "android")`): uses `yt-dlp` (cached stream URLs)
//! to resolve video + audio streams, `ffmpeg` to decode video frames to RGBA
//! rawvideo pipes and audio to s16le stereo PCM pipes, and `rodio` (same
//! deadlock-free sink-replacement pattern as `tts.rs`) for audio output and
//! master playback clock.
//!
//! Android: exposes matching no-op stubs so callers compile cleanly without
//! platform `#[cfg]` clutter.

#[derive(Debug, Clone, Default)]
pub struct VideoSnapshot {
    pub video_id: Option<String>,
    pub loading: bool,
    pub playing: bool,
    pub paused: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub speed: f32,
    pub volume: f32,
    pub muted: bool,
    pub error: Option<String>,
    pub ffmpeg_missing: bool,
    pub has_frame: bool,
    pub aspect: f32,
}

#[cfg(not(target_os = "android"))]
mod desktop {
    use super::VideoSnapshot;
    use crate::import_formats::{canonical_youtube_watch_url, ytdlp_resolve_stream, YtStreamInfo};
    use eframe::egui;
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::io::Read as _;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    const PCM_SAMPLE_RATE: u32 = 44_100;
    const PCM_CHANNELS: u16 = 2;
    const VIDEO_FPS: f64 = 24.0;
    const STREAM_CACHE_TTL: Duration = Duration::from_secs(3 * 60 * 60);
    const AUDIO_CHUNK_SAMPLES: usize = 4096; // 2048 stereo frames ≈ 46 ms
    const MAX_AUDIO_CHUNKS: usize = 32; // ≈ 1.5 s buffer

    fn no_window(command: &mut Command) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            command.creation_flags(0x0800_0000);
        }
        #[cfg(not(windows))]
        let _ = command;
    }

    pub fn ffmpeg_bin() -> OsString {
        if let Some(v) = std::env::var_os("WORDHUNTER_FFMPEG").filter(|s| !s.is_empty()) {
            return v;
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let name = if cfg!(windows) {
                    "ffmpeg.exe"
                } else {
                    "ffmpeg"
                };
                let local = dir.join(name);
                if local.is_file() {
                    return local.into_os_string();
                }
            }
        }
        "ffmpeg".into()
    }

    pub fn ffmpeg_available() -> bool {
        static AVAILABLE: OnceLock<bool> = OnceLock::new();
        *AVAILABLE.get_or_init(|| {
            let mut cmd = Command::new(ffmpeg_bin());
            cmd.arg("-version")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            no_window(&mut cmd);
            cmd.status().is_ok_and(|s| s.success())
        })
    }

    struct PlaybackClock {
        base_secs: f64,
        speed: f32,
        frames_consumed: AtomicU64,
        paused: AtomicBool,
        stopped: AtomicBool,
        eof_reached: AtomicBool,
    }

    impl PlaybackClock {
        fn new(base_secs: f64, speed: f32) -> Self {
            Self {
                base_secs: base_secs.max(0.0),
                speed: speed.clamp(0.5, 2.0),
                frames_consumed: AtomicU64::new(0),
                paused: AtomicBool::new(false),
                stopped: AtomicBool::new(false),
                eof_reached: AtomicBool::new(false),
            }
        }

        fn current_secs(&self) -> f64 {
            let frames = self.frames_consumed.load(Ordering::Relaxed);
            self.base_secs + (frames as f64 / PCM_SAMPLE_RATE as f64) * self.speed as f64
        }
    }

    struct PcmPipeSource {
        rx: mpsc::Receiver<Vec<i16>>,
        buf: Vec<i16>,
        idx: usize,
        clock: Arc<PlaybackClock>,
    }

    impl Iterator for PcmPipeSource {
        type Item = i16;

        fn next(&mut self) -> Option<i16> {
            loop {
                if self.clock.stopped.load(Ordering::Acquire) {
                    return None;
                }
                if self.idx < self.buf.len() {
                    let sample = self.buf[self.idx];
                    self.idx += 1;
                    if self.idx & 1 == 0 {
                        self.clock.frames_consumed.fetch_add(1, Ordering::Relaxed);
                    }
                    return Some(sample);
                }
                match self.rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(chunk) => {
                        self.buf = chunk;
                        self.idx = 0;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if self.clock.stopped.load(Ordering::Acquire) {
                            return None;
                        }
                        if self.clock.paused.load(Ordering::Acquire) {
                            return Some(0);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        self.clock.eof_reached.store(true, Ordering::Release);
                        return None;
                    }
                }
            }
        }
    }

    impl rodio::Source for PcmPipeSource {
        fn current_frame_len(&self) -> Option<usize> {
            None
        }

        fn channels(&self) -> u16 {
            PCM_CHANNELS
        }

        fn sample_rate(&self) -> u32 {
            PCM_SAMPLE_RATE
        }

        fn total_duration(&self) -> Option<Duration> {
            None
        }
    }

    enum AudioCmd {
        Play {
            source: PcmPipeSource,
            volume: f32,
        },
        Pause,
        Resume,
        SetVolume(f32),
        Stop,
    }

    fn audio_tx() -> &'static mpsc::Sender<AudioCmd> {
        static TX: OnceLock<mpsc::Sender<AudioCmd>> = OnceLock::new();
        TX.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<AudioCmd>();
            let _ = std::thread::Builder::new()
                .name("wh-video-audio".to_string())
                .spawn(move || {
                    let mut device: Option<(rodio::OutputStream, rodio::OutputStreamHandle)> = None;
                    let mut sink: Option<rodio::Sink> = None;
                    let open = || rodio::OutputStream::try_default().ok();

                    while let Ok(cmd) = rx.recv() {
                        match cmd {
                            AudioCmd::Play { source, volume } => {
                                sink = None;
                                if device.is_none() {
                                    device = open();
                                }
                                let mut created = device
                                    .as_ref()
                                    .and_then(|(_, h)| rodio::Sink::try_new(h).ok());
                                if created.is_none() {
                                    device = open();
                                    created = device
                                        .as_ref()
                                        .and_then(|(_, h)| rodio::Sink::try_new(h).ok());
                                }
                                if let Some(s) = created {
                                    s.set_volume(volume.clamp(0.0, 1.0));
                                    s.append(source);
                                    sink = Some(s);
                                }
                            }
                            AudioCmd::Pause => {
                                if let Some(s) = sink.as_ref() {
                                    s.pause();
                                }
                            }
                            AudioCmd::Resume => {
                                if let Some(s) = sink.as_ref() {
                                    s.play();
                                }
                            }
                            AudioCmd::SetVolume(vol) => {
                                if let Some(s) = sink.as_ref() {
                                    s.set_volume(vol.clamp(0.0, 1.0));
                                }
                            }
                            AudioCmd::Stop => {
                                sink = None;
                            }
                        }
                    }
                });
            tx
        })
    }

    struct Session {
        video_id: String,
        clock: Arc<PlaybackClock>,
        audio_child: Arc<Mutex<Option<Child>>>,
        video_child: Arc<Mutex<Option<Child>>>,
        latest_frame: Arc<Mutex<Option<egui::ColorImage>>>,
        duration_secs: f64,
        aspect: f32,
        last_error: Arc<Mutex<Option<String>>>,
        invalidate_cache: Arc<AtomicBool>,
    }

    impl Session {
        fn stop(&self) {
            self.clock.stopped.store(true, Ordering::Release);
            let _ = audio_tx().send(AudioCmd::Stop);
            kill_child_slot(&self.audio_child);
            kill_child_slot(&self.video_child);
        }
    }

    fn apply_ffmpeg_http_args(cmd: &mut Command, headers: &[(String, String)], is_hls: bool) {
        cmd.arg("-icy").arg("0");
        if !is_hls {
            cmd.arg("-reconnect")
                .arg("1")
                .arg("-reconnect_streamed")
                .arg("1")
                .arg("-reconnect_delay_max")
                .arg("5");
        }
        let mut extra_headers = String::new();
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("user-agent") {
                cmd.arg("-user_agent").arg(value);
            } else {
                extra_headers.push_str(name);
                extra_headers.push_str(": ");
                extra_headers.push_str(value);
                extra_headers.push_str("\r\n");
            }
        }
        if !extra_headers.is_empty() {
            cmd.arg("-headers").arg(extra_headers);
        }
    }

    fn spawn_stderr_drain(
        mut pipe: std::process::ChildStderr,
        buf: Arc<Mutex<String>>,
        name: &'static str,
    ) {
        let _ = std::thread::Builder::new().name(name.to_string()).spawn(move || {
            let mut chunk = [0u8; 512];
            while let Ok(n) = pipe.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let text = String::from_utf8_lossy(&chunk[..n]);
                let mut guard = buf.lock().unwrap_or_else(|e| e.into_inner());
                if guard.len() < 4096 {
                    let remain = 4096 - guard.len();
                    let take = text.len().min(remain);
                    let mut end = take;
                    while end > 0 && !text.is_char_boundary(end) {
                        end -= 1;
                    }
                    guard.push_str(&text[..end]);
                }
            }
        });
    }

    fn format_ffmpeg_error(a_err_text: &str, v_err_text: &str) -> (String, bool) {
        let combined = format!("{a_err_text}\n{v_err_text}");
        if combined.contains("403") || combined.contains("Forbidden") {
            return (
                "YouTube returned 403 Forbidden — update yt-dlp or open on YouTube.".to_string(),
                true,
            );
        }
        let last_line = combined
            .lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .unwrap_or("");
        if last_line.is_empty() {
            return (
                "Video stream ended without audio/video data.".to_string(),
                false,
            );
        }
        let sanitized = match last_line.find("https://") {
            Some(idx) => {
                let prefix = last_line[..idx].trim_end_matches([' ', ':', '.']);
                if prefix.is_empty() {
                    "Stream request failed".to_string()
                } else {
                    prefix.to_string()
                }
            }
            None => last_line.to_string(),
        };
        let mut short = sanitized;
        if short.chars().count() > 140 {
            short = short.chars().take(137).collect::<String>() + "…";
        }
        (format!("Video stream failed: {short}"), false)
    }

    fn kill_child_slot(slot: &Arc<Mutex<Option<Child>>>) {
        let child = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut c) = child {
            let _ = c.kill();
            let _ = std::thread::Builder::new()
                .name("wh-video-reap".to_string())
                .spawn(move || {
                    let _ = c.wait();
                });
        }
    }

    fn spawn_stream_session(
        ctx: &egui::Context,
        video_id: &str,
        stream: &YtStreamInfo,
        start_secs: f64,
        speed: f32,
        effective_volume: f32,
    ) -> Result<Session, String> {
        if !ffmpeg_available() {
            return Err("ffmpeg not found — install ffmpeg to play videos inline.".to_string());
        }
        let speed = speed.clamp(0.5, 2.0);
        let safe_start = if stream.duration_secs > 1.0 {
            start_secs.clamp(0.0, (stream.duration_secs - 0.5).max(0.0))
        } else {
            start_secs.max(0.0)
        };
        let aspect = if stream.width > 0 && stream.height > 0 {
            (stream.width as f32 / stream.height as f32).clamp(0.5, 3.0)
        } else {
            16.0 / 9.0
        };
        let decode_w: usize = 640;
        let raw_h = if stream.width > 0 && stream.height > 0 {
            (decode_w as u64 * stream.height as u64 / stream.width as u64) as usize
        } else {
            360
        };
        let decode_h: usize = ((raw_h / 2) * 2).clamp(180, 480);

        let clock = Arc::new(PlaybackClock::new(safe_start, speed));
        let latest_frame: Arc<Mutex<Option<egui::ColorImage>>> = Arc::new(Mutex::new(None));
        let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let invalidate_cache = Arc::new(AtomicBool::new(false));
        let a_stderr_buf: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let v_stderr_buf: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
        let bin = ffmpeg_bin();

        // --- Audio ffmpeg process ---
        let mut a_cmd = Command::new(&bin);
        a_cmd.arg("-hide_banner").arg("-loglevel").arg("error");
        apply_ffmpeg_http_args(&mut a_cmd, &stream.audio_headers, stream.audio_is_hls);
        if safe_start > 0.05 {
            a_cmd.arg("-ss").arg(format!("{safe_start:.3}"));
        }
        a_cmd.arg("-i").arg(&stream.audio_url).arg("-vn");
        if (speed - 1.0).abs() > 0.01 {
            a_cmd.arg("-af").arg(format!("atempo={speed:.2}"));
        }
        a_cmd
            .arg("-f")
            .arg("s16le")
            .arg("-ac")
            .arg("2")
            .arg("-ar")
            .arg(PCM_SAMPLE_RATE.to_string())
            .arg("pipe:1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        no_window(&mut a_cmd);
        let mut a_child = a_cmd
            .spawn()
            .map_err(|e| format!("Failed to start ffmpeg audio: {e}"))?;
        let mut a_stdout = a_child
            .stdout
            .take()
            .ok_or_else(|| "ffmpeg audio stdout unavailable".to_string())?;
        if let Some(a_se) = a_child.stderr.take() {
            spawn_stderr_drain(a_se, Arc::clone(&a_stderr_buf), "wh-video-a-err");
        }
        let audio_child = Arc::new(Mutex::new(Some(a_child)));

        let (pcm_tx, pcm_rx) = mpsc::sync_channel::<Vec<i16>>(MAX_AUDIO_CHUNKS);
        let a_clock = Arc::clone(&clock);
        let a_err = Arc::clone(&last_error);
        let a_inv = Arc::clone(&invalidate_cache);
        let a_se_read = Arc::clone(&a_stderr_buf);
        let v_se_for_a = Arc::clone(&v_stderr_buf);
        let a_ctx = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("wh-video-a-pipe".to_string())
            .spawn(move || {
                let mut byte_buf = vec![0u8; AUDIO_CHUNK_SAMPLES * 2];
                let mut leftover: Option<u8> = None;
                let mut received_any = false;
                while !a_clock.stopped.load(Ordering::Acquire) {
                    let read_res = a_stdout.read(&mut byte_buf);
                    let n = match read_res {
                        Ok(0) => break,
                        Ok(n) => {
                            received_any = true;
                            n
                        }
                        Err(e) => {
                            if !a_clock.stopped.load(Ordering::Acquire) {
                                *a_err.lock().unwrap_or_else(|x| x.into_inner()) =
                                    Some(format!("Audio stream read error: {e}"));
                                a_ctx.request_repaint();
                            }
                            break;
                        }
                    };
                    let mut samples = Vec::with_capacity(n.div_ceil(2));
                    let mut pos = 0usize;
                    if let Some(lo) = leftover.take() {
                        samples.push(i16::from_le_bytes([lo, byte_buf[0]]));
                        pos = 1;
                    }
                    while pos + 1 < n {
                        samples.push(i16::from_le_bytes([byte_buf[pos], byte_buf[pos + 1]]));
                        pos += 2;
                    }
                    if pos < n {
                        leftover = Some(byte_buf[pos]);
                    }
                    if !samples.is_empty() {
                        let mut chunk = samples;
                        loop {
                            if a_clock.stopped.load(Ordering::Acquire) {
                                return;
                            }
                            match pcm_tx.try_send(chunk) {
                                Ok(()) => break,
                                Err(mpsc::TrySendError::Full(c)) => {
                                    chunk = c;
                                    std::thread::sleep(Duration::from_millis(12));
                                }
                                Err(mpsc::TrySendError::Disconnected(_)) => return,
                            }
                        }
                    }
                }
                if !a_clock.stopped.load(Ordering::Acquire)
                    && !received_any
                    && a_clock.frames_consumed.load(Ordering::Relaxed) == 0
                {
                    for _ in 0..3 {
                        if !a_se_read.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    let ae = a_se_read.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let ve = v_se_for_a.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let (msg, is_403) = format_ffmpeg_error(&ae, &ve);
                    if is_403 {
                        a_inv.store(true, Ordering::Release);
                    }
                    let mut err_slot = a_err.lock().unwrap_or_else(|e| e.into_inner());
                    if err_slot.is_none() {
                        *err_slot = Some(msg);
                    }
                    a_clock.eof_reached.store(true, Ordering::Release);
                    a_ctx.request_repaint();
                }
            });

        let pcm_source = PcmPipeSource {
            rx: pcm_rx,
            buf: Vec::new(),
            idx: 0,
            clock: Arc::clone(&clock),
        };
        let _ = audio_tx().send(AudioCmd::Play {
            source: pcm_source,
            volume: effective_volume,
        });

        // --- Video ffmpeg process ---
        let mut v_cmd = Command::new(&bin);
        v_cmd.arg("-hide_banner").arg("-loglevel").arg("error");
        apply_ffmpeg_http_args(&mut v_cmd, &stream.video_headers, stream.video_is_hls);
        if safe_start > 0.05 {
            v_cmd.arg("-ss").arg(format!("{safe_start:.3}"));
        }
        let fps_expr = if (speed - 1.0).abs() > 0.01 {
            format!("setpts=PTS/{speed:.3},scale={decode_w}:{decode_h}:flags=fast_bilinear,fps={VIDEO_FPS:.0}")
        } else {
            format!("scale={decode_w}:{decode_h}:flags=fast_bilinear,fps={VIDEO_FPS:.0}")
        };
        v_cmd
            .arg("-i")
            .arg(&stream.video_url)
            .arg("-an")
            .arg("-vf")
            .arg(fps_expr)
            .arg("-pix_fmt")
            .arg("rgba")
            .arg("-f")
            .arg("rawvideo")
            .arg("pipe:1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        no_window(&mut v_cmd);
        let cleanup_audio = || {
            clock.stopped.store(true, Ordering::Release);
            let _ = audio_tx().send(AudioCmd::Stop);
            if let Some(mut c) = audio_child.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        };
        let mut v_child = match v_cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                cleanup_audio();
                return Err(format!("Failed to start ffmpeg video: {e}"));
            }
        };
        let mut v_stdout = match v_child.stdout.take() {
            Some(s) => s,
            None => {
                let _ = v_child.kill();
                let _ = v_child.wait();
                cleanup_audio();
                return Err("ffmpeg video stdout unavailable".to_string());
            }
        };
        if let Some(v_se) = v_child.stderr.take() {
            spawn_stderr_drain(v_se, Arc::clone(&v_stderr_buf), "wh-video-v-err");
        }
        let video_child = Arc::new(Mutex::new(Some(v_child)));

        let v_clock = Arc::clone(&clock);
        let v_frame = Arc::clone(&latest_frame);
        let v_err = Arc::clone(&last_error);
        let v_inv = Arc::clone(&invalidate_cache);
        let v_se_read = Arc::clone(&v_stderr_buf);
        let a_se_for_v = Arc::clone(&a_stderr_buf);
        let v_ctx = ctx.clone();
        let frame_bytes = decode_w * decode_h * 4;
        let _ = std::thread::Builder::new()
            .name("wh-video-v-pipe".to_string())
            .spawn(move || {
                let mut buf = vec![0u8; frame_bytes];
                let mut frame_idx: u64 = 0;
                while !v_clock.stopped.load(Ordering::Acquire) {
                    if v_stdout.read_exact(&mut buf).is_err() {
                        break;
                    }
                    let frame_pts = safe_start + (frame_idx as f64 / VIDEO_FPS) * speed as f64;
                    frame_idx += 1;
                    if frame_idx == 1 {
                        let img = egui::ColorImage::from_rgba_unmultiplied(
                            [decode_w, decode_h],
                            &buf,
                        );
                        *v_frame.lock().unwrap_or_else(|e| e.into_inner()) = Some(img);
                        v_ctx.request_repaint();
                        continue;
                    }

                    loop {
                        if v_clock.stopped.load(Ordering::Acquire)
                            || v_clock.eof_reached.load(Ordering::Acquire)
                        {
                            return;
                        }
                        if v_clock.paused.load(Ordering::Acquire) {
                            std::thread::sleep(Duration::from_millis(16));
                            continue;
                        }
                        let audio_pts = v_clock.current_secs();
                        if frame_pts > audio_pts + 0.015 {
                            std::thread::sleep(Duration::from_millis(8));
                            continue;
                        }
                        // Drop late frames (>150 ms behind audio master clock).
                        if frame_pts + 0.15 < audio_pts && frame_idx > 2 {
                            break;
                        }
                        let img = egui::ColorImage::from_rgba_unmultiplied(
                            [decode_w, decode_h],
                            &buf,
                        );
                        *v_frame.lock().unwrap_or_else(|e| e.into_inner()) = Some(img);
                        v_ctx.request_repaint();
                        break;
                    }
                }
                if !v_clock.stopped.load(Ordering::Acquire) && frame_idx == 0 {
                    for _ in 0..3 {
                        if !v_se_read.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    let ae = a_se_for_v.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let ve = v_se_read.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let (msg, is_403) = format_ffmpeg_error(&ae, &ve);
                    if is_403 {
                        v_inv.store(true, Ordering::Release);
                    }
                    let mut err_slot = v_err.lock().unwrap_or_else(|e| e.into_inner());
                    if err_slot.is_none() {
                        *err_slot = Some(msg);
                    }
                    v_ctx.request_repaint();
                }
            });

        Ok(Session {
            video_id: video_id.to_string(),
            clock,
            audio_child,
            video_child,
            latest_frame,
            duration_secs: stream.duration_secs,
            aspect,
            last_error,
            invalidate_cache,
        })
    }

    type PendingResolve = (String, f64, mpsc::Receiver<Result<YtStreamInfo, String>>);

    struct VideoPlayerState {
        stream_cache: HashMap<String, (YtStreamInfo, Instant)>,
        pending_resolve: Option<PendingResolve>,
        session: Option<Session>,
        texture: Option<(String, egui::TextureHandle)>,
        has_frame: bool,
        speed: f32,
        volume: f32,
        muted: bool,
        error: Option<String>,
        error_for: Option<String>,
    }

    impl Default for VideoPlayerState {
        fn default() -> Self {
            Self {
                stream_cache: HashMap::new(),
                pending_resolve: None,
                session: None,
                texture: None,
                has_frame: false,
                speed: 1.0,
                volume: 0.9,
                muted: false,
                error: None,
                error_for: None,
            }
        }
    }

    fn state() -> &'static Mutex<VideoPlayerState> {
        static STATE: OnceLock<Mutex<VideoPlayerState>> = OnceLock::new();
        STATE.get_or_init(|| Mutex::new(VideoPlayerState::default()))
    }

    fn effective_vol(st: &VideoPlayerState) -> f32 {
        if st.muted {
            0.0
        } else {
            st.volume.clamp(0.0, 1.0)
        }
    }

    fn start_resolve(st: &mut VideoPlayerState, video_id: &str, start_secs: f64) {
        st.error = None;
        st.error_for = None;
        let url = canonical_youtube_watch_url(video_id);
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("wh-video-resolve".to_string())
            .spawn(move || {
                let _ = tx.send(ytdlp_resolve_stream(&url));
            });
        st.pending_resolve = Some((video_id.to_string(), start_secs.max(0.0), rx));
    }

    pub fn snapshot(video_id: &str, saved_pos: f64) -> VideoSnapshot {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let loading = st
            .pending_resolve
            .as_ref()
            .is_some_and(|(id, _, _)| id == video_id);
        let cached_dur = st
            .stream_cache
            .get(video_id)
            .map(|(s, _)| s.duration_secs)
            .unwrap_or(0.0);
        let error = if st.error_for.as_deref() == Some(video_id) {
            st.error.clone()
        } else {
            None
        };
        let has_tex = st
            .texture
            .as_ref()
            .is_some_and(|(id, _)| id == video_id)
            && st.has_frame;
        if let Some(sess) = st.session.as_ref().filter(|s| s.video_id == video_id) {
            let eof = sess.clock.eof_reached.load(Ordering::Acquire);
            let paused = sess.clock.paused.load(Ordering::Acquire);
            let pos = sess.clock.current_secs();
            let err = error.or_else(|| {
                sess.last_error
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
            });
            VideoSnapshot {
                video_id: Some(video_id.to_string()),
                loading,
                playing: !paused && !eof,
                paused,
                position_secs: if sess.duration_secs > 0.0 {
                    pos.clamp(0.0, sess.duration_secs)
                } else {
                    pos.max(0.0)
                },
                duration_secs: sess.duration_secs.max(cached_dur),
                speed: st.speed,
                volume: st.volume,
                muted: st.muted,
                error: err,
                ffmpeg_missing: !ffmpeg_available(),
                has_frame: has_tex,
                aspect: sess.aspect,
            }
        } else {
            VideoSnapshot {
                video_id: Some(video_id.to_string()),
                loading,
                playing: false,
                paused: false,
                position_secs: saved_pos.max(0.0),
                duration_secs: cached_dur,
                speed: st.speed,
                volume: st.volume,
                muted: st.muted,
                error,
                ffmpeg_missing: !ffmpeg_available(),
                has_frame: has_tex,
                aspect: 16.0 / 9.0,
            }
        }
    }

    pub fn poll_and_update_texture(ctx: &egui::Context, video_id: &str) -> Option<egui::TextureId> {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let mut stop_other = false;
        if let Some(sess) = st.session.as_ref() {
            if sess.video_id != video_id {
                sess.stop();
                stop_other = true;
            }
        }
        if stop_other {
            st.session = None;
            st.has_frame = false;
            st.texture = None;
        }

        let resolved_ready = if let Some((pending_id, start_secs, rx)) = st.pending_resolve.take() {
            if pending_id != video_id {
                None
            } else {
                match rx.try_recv() {
                    Ok(Ok(stream)) => {
                        st.stream_cache
                            .insert(pending_id.clone(), (stream.clone(), Instant::now()));
                        Some((pending_id, start_secs, stream))
                    }
                    Ok(Err(e)) => {
                        st.error = Some(e);
                        st.error_for = Some(pending_id);
                        None
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        st.pending_resolve = Some((pending_id, start_secs, rx));
                        ctx.request_repaint_after_secs(0.05);
                        None
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        st.error = Some("Video resolver stopped unexpectedly.".to_string());
                        st.error_for = Some(pending_id);
                        None
                    }
                }
            }
        } else {
            None
        };

        if let Some((vid, start_secs, stream)) = resolved_ready {
            if let Some(old) = st.session.take() {
                old.stop();
            }
            let vol = effective_vol(&st);
            let speed = st.speed;
            match spawn_stream_session(ctx, &vid, &stream, start_secs, speed, vol) {
                Ok(sess) => {
                    st.session = Some(sess);
                    st.error = None;
                    st.error_for = None;
                }
                Err(e) => {
                    st.error = Some(e);
                    st.error_for = Some(vid);
                }
            }
        }

        if st
            .session
            .as_ref()
            .is_some_and(|s| s.video_id == video_id && s.invalidate_cache.load(Ordering::Acquire))
        {
            st.stream_cache.remove(video_id);
        }

        let (new_img, should_repaint) =
            if let Some(sess) = st.session.as_ref().filter(|s| s.video_id == video_id) {
                let img = sess
                    .latest_frame
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                let repaint = !sess.clock.paused.load(Ordering::Acquire)
                    && !sess.clock.eof_reached.load(Ordering::Acquire);
                (img, repaint)
            } else {
                (None, false)
            };
        if let Some(img) = new_img {
            match st.texture.as_mut() {
                Some((tid, handle)) if tid == video_id => {
                    handle.set(img, egui::TextureOptions::LINEAR);
                }
                _ => {
                    let handle = ctx.load_texture(
                        format!("wh-video-frame-{video_id}"),
                        img,
                        egui::TextureOptions::LINEAR,
                    );
                    st.texture = Some((video_id.to_string(), handle));
                }
            }
            st.has_frame = true;
        }
        if should_repaint {
            ctx.request_repaint_after_secs(0.033);
        }

        st.texture
            .as_ref()
            .filter(|(id, _)| id == video_id && st.has_frame)
            .map(|(_, h)| h.id())
    }

    pub fn play_or_resume(ctx: &egui::Context, video_id: &str, start_secs: f64) {
        if !ffmpeg_available() {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            st.error = Some("ffmpeg not found — install ffmpeg to play videos inline.".to_string());
            st.error_for = Some(video_id.to_string());
            return;
        }
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sess) = st.session.as_ref().filter(|s| s.video_id == video_id) {
            if !sess.clock.eof_reached.load(Ordering::Acquire) {
                sess.clock.paused.store(false, Ordering::Release);
                let _ = audio_tx().send(AudioCmd::Resume);
                ctx.request_repaint();
                return;
            }
        }
        if let Some(old) = st.session.take() {
            old.stop();
        }
        let cached = st
            .stream_cache
            .get(video_id)
            .filter(|(_, ts)| ts.elapsed() < STREAM_CACHE_TTL)
            .map(|(s, _)| s.clone());
        if let Some(stream) = cached {
            let vol = effective_vol(&st);
            let speed = st.speed;
            match spawn_stream_session(ctx, video_id, &stream, start_secs, speed, vol) {
                Ok(sess) => {
                    st.session = Some(sess);
                    st.error = None;
                    st.error_for = None;
                }
                Err(e) => {
                    st.error = Some(e);
                    st.error_for = Some(video_id.to_string());
                }
            }
        } else {
            start_resolve(&mut st, video_id, start_secs);
        }
        ctx.request_repaint();
    }

    pub fn pause() {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sess) = st.session.as_ref() {
            sess.clock.paused.store(true, Ordering::Release);
            let _ = audio_tx().send(AudioCmd::Pause);
        }
    }

    pub fn toggle_play_pause(ctx: &egui::Context, video_id: &str, saved_pos: f64) {
        let (is_active_playing, resume_pos) = {
            let st = state().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(sess) = st.session.as_ref().filter(|s| s.video_id == video_id) {
                let paused = sess.clock.paused.load(Ordering::Acquire);
                let eof = sess.clock.eof_reached.load(Ordering::Acquire);
                let pos = if eof { 0.0 } else { sess.clock.current_secs() };
                (!paused && !eof, pos)
            } else {
                (false, saved_pos)
            }
        };
        if is_active_playing {
            pause();
        } else {
            play_or_resume(ctx, video_id, resume_pos);
        }
    }

    pub fn seek(ctx: &egui::Context, video_id: &str, target_secs: f64) {
        if !ffmpeg_available() {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            st.error = Some("ffmpeg is required for inline video playback.".to_string());
            st.error_for = Some(video_id.to_string());
            ctx.request_repaint();
            return;
        }
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let target = target_secs.max(0.0);
        let was_paused = st
            .session
            .as_ref()
            .filter(|s| s.video_id == video_id)
            .is_some_and(|s| s.clock.paused.load(Ordering::Acquire));
        if let Some(old) = st.session.take() {
            old.stop();
        }
        let cached = st
            .stream_cache
            .get(video_id)
            .filter(|(_, ts)| ts.elapsed() < STREAM_CACHE_TTL)
            .map(|(s, _)| s.clone());
        if let Some(stream) = cached {
            let vol = effective_vol(&st);
            let speed = st.speed;
            match spawn_stream_session(ctx, video_id, &stream, target, speed, vol) {
                Ok(sess) => {
                    if was_paused {
                        sess.clock.paused.store(true, Ordering::Release);
                        let _ = audio_tx().send(AudioCmd::Pause);
                    }
                    st.session = Some(sess);
                    st.error = None;
                    st.error_for = None;
                }
                Err(e) => {
                    st.error = Some(e);
                    st.error_for = Some(video_id.to_string());
                }
            }
        } else {
            start_resolve(&mut st, video_id, target);
        }
        ctx.request_repaint();
    }

    pub fn set_speed(ctx: &egui::Context, video_id: &str, speed: f32) {
        let clamped = speed.clamp(0.5, 2.0);
        let restart_pos = {
            let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
            st.speed = clamped;
            st.session
                .as_ref()
                .filter(|s| s.video_id == video_id && !s.clock.eof_reached.load(Ordering::Acquire))
                .map(|s| s.clock.current_secs())
        };
        if let Some(pos) = restart_pos {
            seek(ctx, video_id, pos);
        }
    }

    pub fn set_volume(volume: f32) {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.volume = volume.clamp(0.0, 1.0);
        if st.volume > 0.01 {
            st.muted = false;
        }
        let vol = effective_vol(&st);
        let _ = audio_tx().send(AudioCmd::SetVolume(vol));
    }

    pub fn toggle_mute() {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.muted = !st.muted;
        let vol = effective_vol(&st);
        let _ = audio_tx().send(AudioCmd::SetVolume(vol));
    }

    pub fn stop() {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.pending_resolve = None;
        if let Some(sess) = st.session.take() {
            sess.stop();
        }
        st.has_frame = false;
    }
}

#[cfg(target_os = "android")]
mod android {
    use super::VideoSnapshot;
    use eframe::egui;

    pub fn ffmpeg_available() -> bool {
        false
    }

    pub fn snapshot(video_id: &str, saved_pos: f64) -> VideoSnapshot {
        VideoSnapshot {
            video_id: Some(video_id.to_string()),
            position_secs: saved_pos.max(0.0),
            ffmpeg_missing: false,
            aspect: 16.0 / 9.0,
            speed: 1.0,
            volume: 1.0,
            ..Default::default()
        }
    }

    pub fn poll_and_update_texture(_ctx: &egui::Context, _video_id: &str) -> Option<egui::TextureId> {
        None
    }

    pub fn play_or_resume(_ctx: &egui::Context, _video_id: &str, _start_secs: f64) {}
    pub fn pause() {}
    pub fn toggle_play_pause(_ctx: &egui::Context, _video_id: &str, _saved_pos: f64) {}
    pub fn seek(_ctx: &egui::Context, _video_id: &str, _target_secs: f64) {}
    pub fn set_speed(_ctx: &egui::Context, _video_id: &str, _speed: f32) {}
    pub fn set_volume(_volume: f32) {}
    pub fn toggle_mute() {}
    pub fn stop() {}
}

#[cfg(not(target_os = "android"))]
pub use desktop::{
    ffmpeg_available, pause, play_or_resume, poll_and_update_texture, seek, set_speed, set_volume,
    snapshot, stop, toggle_mute, toggle_play_pause,
};

#[cfg(target_os = "android")]
pub use android::{
    ffmpeg_available, pause, play_or_resume, poll_and_update_texture, seek, set_speed, set_volume,
    snapshot, stop, toggle_mute, toggle_play_pause,
};
