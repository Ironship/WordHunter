//! Lightweight KDE Plasma / Kirigami-inspired animation helpers for egui.
//!
//! Zero idle CPU: repaints are requested only while a transition is actively
//! moving toward its target. Respects the global `set_enabled` flag so users
//! can switch to instant motion in Settings.

use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};

/// KDE Kirigami-inspired transition durations (seconds).
pub const SHORT_DUR: f32 = 0.14;
pub const MED_DUR: f32 = 0.18;
pub const LONG_DUR: f32 = 0.24;

static ANIM_ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(on: bool) {
    ANIM_ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ANIM_ENABLED.load(Ordering::Relaxed)
}

pub fn dur(base: f32) -> f32 {
    if enabled() {
        base.max(0.0)
    } else {
        0.0
    }
}

#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

#[inline]
pub fn ease_out_quint(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(5)
}

#[inline]
#[allow(dead_code)]
pub fn ease_in_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
    }
}

#[inline]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

#[inline]
pub fn lerp_color(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let k = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| -> u8 { lerp(x as f32, y as f32, k).round().clamp(0.0, 255.0) as u8 };
    egui::Color32::from_rgba_premultiplied(
        ch(a.r(), b.r()),
        ch(a.g(), b.g()),
        ch(a.b(), b.b()),
        ch(a.a(), b.a()),
    )
}

/// Smoothly animate a boolean state with KDE `OutQuint` easing.
pub fn bool_t(ctx: &egui::Context, id: egui::Id, target: bool, base_dur: f32) -> f32 {
    let d = dur(base_dur);
    if d <= 0.0 {
        return if target { 1.0 } else { 0.0 };
    }
    ctx.animate_bool_with_time_and_easing(id, target, d, ease_out_quint)
}

/// Smoothly animate hover/active highlight state with `OutCubic` easing.
pub fn hover_t(ctx: &egui::Context, id: egui::Id, active: bool) -> f32 {
    let d = dur(SHORT_DUR);
    if d <= 0.0 {
        return if active { 1.0 } else { 0.0 };
    }
    ctx.animate_bool_with_time_and_easing(id, active, d, ease_out_cubic)
}

/// Smooth mid-flight retargetable eased float tween.
#[derive(Debug, Clone)]
pub struct Tween {
    from: f32,
    to: f32,
    started_at: f64,
    duration: f32,
    initialized: bool,
}

impl Default for Tween {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl Tween {
    pub const fn new(initial: f32) -> Self {
        Self {
            from: initial,
            to: initial,
            started_at: 0.0,
            duration: 0.0,
            initialized: false,
        }
    }

    pub fn snap(&mut self, val: f32) {
        self.from = val;
        self.to = val;
        self.duration = 0.0;
        self.initialized = true;
    }

    pub fn set_target(&mut self, target: f32, now: f64, base_dur: f32) {
        if !self.initialized {
            self.snap(target);
            return;
        }
        if (self.to - target).abs() < 0.0005 {
            return;
        }
        let d = dur(base_dur);
        if d <= 0.0 {
            self.snap(target);
            return;
        }
        self.from = self.sample(now);
        self.to = target;
        self.started_at = now;
        self.duration = d;
    }

    fn sample(&self, now: f64) -> f32 {
        if self.duration <= 0.0 || (self.to - self.from).abs() < 0.0005 {
            return self.to;
        }
        let t = ((now - self.started_at) as f32 / self.duration).clamp(0.0, 1.0);
        lerp(self.from, self.to, ease_out_quint(t))
    }

    pub fn value(&mut self, ctx: &egui::Context, now: f64) -> f32 {
        let v = self.sample(now);
        if self.duration > 0.0
            && ((now - self.started_at) as f32) < self.duration
            && (v - self.to).abs() >= 0.0015
        {
            ctx.request_repaint();
            v
        } else {
            self.from = self.to;
            self.duration = 0.0;
            self.to
        }
    }
}
