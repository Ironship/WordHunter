//! Opt-in frame profiler and deterministic scroll benchmark driver.
//!
//! Zero runtime overhead unless `WORDHUNTER_NATIVE_PROFILE` or
//! `WORDHUNTER_NATIVE_BENCH_SCROLL` is set in the environment.

use eframe::egui;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

const WARMUP_FRAMES: usize = 5;

#[derive(Debug, Clone, Copy, Default)]
struct FrameSample {
    total_us: u64,
    resolve_us: u64,
    tokenize_us: u64,
    stats_us: u64,
    layout_us: u64,
    paint_us: u64,
}

#[derive(Default)]
struct ProfilerState {
    gpu_info: String,
    active_frame_start: Option<Instant>,
    current: FrameSample,
    samples: Vec<FrameSample>,
    frame_counter: usize,
    reported: bool,
    scroll_offset: f32,
    scroll_dir: f32,
}

fn state() -> &'static Mutex<ProfilerState> {
    static STATE: OnceLock<Mutex<ProfilerState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(ProfilerState {
            scroll_dir: 1.0,
            ..Default::default()
        })
    })
}

fn profile_output_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        std::env::var("WORDHUNTER_NATIVE_PROFILE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
    })
    .as_deref()
}

pub fn bench_scroll_frames() -> Option<usize> {
    static FRAMES: OnceLock<Option<usize>> = OnceLock::new();
    *FRAMES.get_or_init(|| {
        std::env::var("WORDHUNTER_NATIVE_BENCH_SCROLL")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n > 0)
    })
}

pub fn bench_text_filter() -> Option<&'static str> {
    static FILTER: OnceLock<Option<String>> = OnceLock::new();
    FILTER
        .get_or_init(|| {
            std::env::var("WORDHUNTER_NATIVE_BENCH_TEXT")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        })
        .as_deref()
}

pub fn bench_scroll_active() -> bool {
    bench_scroll_frames().is_some()
}

pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| profile_output_path().is_some() || bench_scroll_frames().is_some())
}

pub fn gpu_info_empty() -> bool {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.gpu_info.is_empty()
}

pub fn gpu_info() -> String {
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.gpu_info.clone()
}

pub fn set_gpu_info(info: String) {
    if enabled() {
        eprintln!("GPU_INFO: {info}");
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.gpu_info = info;
}

pub fn begin_frame() {
    if !enabled() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.active_frame_start = Some(Instant::now());
    st.current = FrameSample::default();
}

pub fn add_resolve(us: u64) {
    if !enabled() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.current.resolve_us = st.current.resolve_us.saturating_add(us);
}

pub fn add_tokenize(us: u64) {
    if !enabled() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.current.tokenize_us = st.current.tokenize_us.saturating_add(us);
}

pub fn add_stats(us: u64) {
    if !enabled() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.current.stats_us = st.current.stats_us.saturating_add(us);
}

pub fn add_layout(us: u64) {
    if !enabled() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.current.layout_us = st.current.layout_us.saturating_add(us);
}

pub fn add_paint(us: u64) {
    if !enabled() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.current.paint_us = st.current.paint_us.saturating_add(us);
}

pub fn next_bench_scroll_offset(ctx: &egui::Context) -> Option<f32> {
    if !bench_scroll_active() {
        return None;
    }
    ctx.request_repaint();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let step = 28.0_f32;
    let phase = st.frame_counter % 80;
    st.scroll_dir = if phase < 40 { 1.0 } else { -1.0 };
    st.scroll_offset = (st.scroll_offset + step * st.scroll_dir).max(0.0);
    Some(st.scroll_offset)
}

fn percentile_ms(sorted_us: &[u64], pct: f64) -> f64 {
    if sorted_us.is_empty() {
        return 0.0;
    }
    let idx = (((sorted_us.len() - 1) as f64) * pct).round() as usize;
    sorted_us[idx.min(sorted_us.len() - 1)] as f64 / 1000.0
}

fn stats_line(name: &str, values: &mut [u64]) -> String {
    if values.is_empty() {
        return format!("{name}: no samples");
    }
    values.sort_unstable();
    let sum: u128 = values.iter().map(|&v| v as u128).sum();
    let mean_ms = (sum as f64 / values.len() as f64) / 1000.0;
    let p50 = percentile_ms(values, 0.50);
    let p95 = percentile_ms(values, 0.95);
    let p99 = percentile_ms(values, 0.99);
    let max_ms = *values.last().unwrap_or(&0) as f64 / 1000.0;
    format!(
        "{name:<10} mean={mean_ms:6.3}ms  p50={p50:6.3}ms  p95={p95:6.3}ms  p99={p99:6.3}ms  max={max_ms:6.3}ms"
    )
}

pub fn end_frame(ctx: &egui::Context) {
    if !enabled() {
        return;
    }
    let mut report: Option<String> = None;
    let mut should_close = false;
    {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(start) = st.active_frame_start.take() else {
            return;
        };
        let mut sample = st.current;
        sample.total_us = start.elapsed().as_micros() as u64;
        st.frame_counter += 1;
        if st.frame_counter > WARMUP_FRAMES {
            st.samples.push(sample);
        }
        if let Some(target) = bench_scroll_frames() {
            ctx.request_repaint();
            if st.samples.len() >= target && !st.reported {
                st.reported = true;
                should_close = true;
                let mut total: Vec<u64> = st.samples.iter().map(|s| s.total_us).collect();
                let mut resolve: Vec<u64> = st.samples.iter().map(|s| s.resolve_us).collect();
                let mut tokenize: Vec<u64> = st.samples.iter().map(|s| s.tokenize_us).collect();
                let mut stats: Vec<u64> = st.samples.iter().map(|s| s.stats_us).collect();
                let mut layout: Vec<u64> = st.samples.iter().map(|s| s.layout_us).collect();
                let mut paint: Vec<u64> = st.samples.iter().map(|s| s.paint_us).collect();
                let sum_total: u128 = total.iter().map(|&v| v as u128).sum();
                let mean_total_ms = if total.is_empty() {
                    0.0
                } else {
                    (sum_total as f64 / total.len() as f64) / 1000.0
                };
                let est_fps = if mean_total_ms > 0.001 {
                    1000.0 / mean_total_ms
                } else {
                    0.0
                };
                let lines = [
                    "PROFILE_SUMMARY".to_string(),
                    format!("gpu={}", st.gpu_info),
                    format!("frames={} (warmup={})", st.samples.len(), WARMUP_FRAMES),
                    format!("cpu_limited_fps={est_fps:.1}"),
                    stats_line("total", &mut total),
                    stats_line("resolve", &mut resolve),
                    stats_line("tokenize", &mut tokenize),
                    stats_line("stats", &mut stats),
                    stats_line("layout", &mut layout),
                    stats_line("paint", &mut paint),
                ];
                report = Some(lines.join("\n"));
            }
        }
    }
    if let Some(text) = report {
        eprintln!("{text}");
        if let Some(path) = profile_output_path() {
            if path != "1" && !path.eq_ignore_ascii_case("true") {
                let _ = std::fs::write(path, format!("{text}\n"));
            }
        }
    }
    if should_close {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}
