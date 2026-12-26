//! Unified touch gesture recognizer for Android / Pocket touchscreens.
//!
//! Reads raw `egui::Event::Touch` events directly from `Context::input` so
//! horizontal swipes and bottom-sheet edge pulls work cleanly even over
//! `ScrollArea` containers and word-token buttons that consume pointer drags.

use eframe::egui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureAxis {
    Undecided,
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone)]
pub struct ActiveTouch {
    pub id: egui::TouchId,
    pub start_pos: egui::Pos2,
    pub current_pos: egui::Pos2,
    pub last_pos: egui::Pos2,
    pub start_time: f64,
    pub last_time: f64,
    /// Instantaneous pointer velocity in points per second.
    pub velocity: egui::Vec2,
    pub max_travel: f32,
    /// Locked gesture axis once travel passes slop threshold.
    pub axis: GestureAxis,
    /// Set once a second finger touches down so pinch gestures never trigger
    /// a single-finger swipe when one finger lifts.
    pub multi_touch_tainted: bool,
}

#[derive(Debug, Clone)]
pub struct CompletedTouch {
    pub start_pos: egui::Pos2,
    pub end_pos: egui::Pos2,
    pub delta: egui::Vec2,
    pub duration: f64,
    /// Pointer velocity in points per second at lift-off.
    pub velocity: egui::Vec2,
    pub max_travel: f32,
    pub axis: GestureAxis,
}

#[derive(Debug)]
pub struct TouchGestureState {
    active_touches: Vec<egui::TouchId>,
    primary: Option<ActiveTouch>,
    completed: Option<CompletedTouch>,
    suppress_click_until: f64,
    now: f64,
    multi_touch_active: bool,
    last_frame_nr: u64,
}

impl Default for TouchGestureState {
    fn default() -> Self {
        Self {
            active_touches: Vec::new(),
            primary: None,
            completed: None,
            suppress_click_until: 0.0,
            now: 0.0,
            multi_touch_active: false,
            last_frame_nr: u64::MAX,
        }
    }
}

fn update_axis(axis: &mut GestureAxis, start: egui::Pos2, pos: egui::Pos2) {
    if *axis != GestureAxis::Undecided {
        return;
    }
    let d = pos - start;
    let ax = d.x.abs();
    let ay = d.y.abs();
    if ax.max(ay) >= 10.0 {
        if ax >= ay * 1.15 {
            *axis = GestureAxis::Horizontal;
        } else if ay >= ax * 1.15 {
            *axis = GestureAxis::Vertical;
        } else if d.length() >= 18.0 {
            *axis = if ax >= ay {
                GestureAxis::Horizontal
            } else {
                GestureAxis::Vertical
            };
        }
    }
}

impl TouchGestureState {
    /// Sample this frame's raw touch events. Call once per frame before any view renders.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        let frame_nr = ctx.cumulative_frame_nr();
        if frame_nr == self.last_frame_nr {
            return;
        }
        self.last_frame_nr = frame_nr;
        self.completed = None;
        let (now, has_multi_touch, any_touches, touch_events) = ctx.input(|i| {
            let mut events = Vec::new();
            for ev in &i.events {
                if let egui::Event::Touch { id, phase, pos, .. } = *ev {
                    events.push((id, phase, pos));
                }
            }
            (i.time, i.multi_touch().is_some(), i.any_touches(), events)
        });
        self.now = now;

        let prev_time = self.primary.as_ref().map(|p| p.last_time).unwrap_or(now);
        let prev_pos = self.primary.as_ref().map(|p| p.current_pos);
        for (id, phase, pos) in touch_events {
            match phase {
                egui::TouchPhase::Start => {
                    if !self.active_touches.contains(&id) {
                        self.active_touches.push(id);
                    }
                    if self.active_touches.len() == 1 && self.primary.is_none() {
                        self.primary = Some(ActiveTouch {
                            id,
                            start_pos: pos,
                            current_pos: pos,
                            last_pos: pos,
                            start_time: now,
                            last_time: now,
                            velocity: egui::Vec2::ZERO,
                            max_travel: 0.0,
                            axis: GestureAxis::Undecided,
                            multi_touch_tainted: false,
                        });
                    } else if self.active_touches.len() >= 2 {
                        if let Some(p) = self.primary.as_mut() {
                            p.multi_touch_tainted = true;
                        }
                    }
                }
                egui::TouchPhase::Move => {
                    if let Some(p) = self.primary.as_mut() {
                        if p.id == id {
                            p.current_pos = pos;
                            p.max_travel = p.max_travel.max((pos - p.start_pos).length());
                            update_axis(&mut p.axis, p.start_pos, pos);
                        }
                    }
                }
                egui::TouchPhase::End => {
                    self.active_touches.retain(|&t| t != id);
                    if self.primary.as_ref().is_some_and(|p| p.id == id) {
                        if let Some(mut p) = self.primary.take() {
                            if !p.multi_touch_tainted {
                                // Compute final flick velocity once against the previous frame's
                                // (pos, time) so batched Move+End events never collapse dt to 0.
                                let dt = (now - prev_time) as f32;
                                let base = prev_pos.unwrap_or(p.last_pos);
                                if pos != base && dt > 0.0 && dt <= 0.12 {
                                    let inst = (pos - base) / dt.max(0.008);
                                    p.velocity = if p.velocity == egui::Vec2::ZERO {
                                        inst
                                    } else {
                                        p.velocity * 0.4 + inst * 0.6
                                    };
                                } else if dt > 0.12 {
                                    p.velocity = egui::Vec2::ZERO;
                                }
                                let delta = pos - p.start_pos;
                                let duration = (now - p.start_time).max(0.001);
                                let max_travel = p.max_travel.max(delta.length());
                                update_axis(&mut p.axis, p.start_pos, pos);
                                self.completed = Some(CompletedTouch {
                                    start_pos: p.start_pos,
                                    end_pos: pos,
                                    delta,
                                    duration,
                                    velocity: p.velocity,
                                    max_travel,
                                    axis: p.axis,
                                });
                            }
                        }
                    }
                }
                egui::TouchPhase::Cancel => {
                    self.active_touches.retain(|&t| t != id);
                    if self.primary.as_ref().is_some_and(|p| p.id == id) {
                        self.primary = None;
                    }
                }
            }
        }
        // Update smoothed frame-level velocity once per frame after processing the event batch.
        if let Some(p) = self.primary.as_mut() {
            let dt = (now - p.last_time) as f32;
            if dt > 0.12 {
                p.velocity = egui::Vec2::ZERO;
            } else if dt > 0.0 {
                let inst = (p.current_pos - p.last_pos) / dt.max(0.008);
                p.velocity = if p.velocity == egui::Vec2::ZERO {
                    inst
                } else {
                    p.velocity * 0.4 + inst * 0.6
                };
            }
            p.last_pos = p.current_pos;
            p.last_time = now;
        }

        if !any_touches {
            self.active_touches.clear();
            self.primary = None;
        }
        self.multi_touch_active = self.active_touches.len() >= 2 || has_multi_touch;
        // Avoid unconditional `request_repaint()` while a finger is down: winit already
        // repaints on every TouchPhase::Move event, and busy-repainting fills Android's
        // EGL swapchain queue (2-3 frames of drag lag) while polluting egui's 100ms
        // pointer velocity history with duplicate stationary samples. Schedule only a
        // single wakeup for stationary long-press detection (`reader.rs`).
        if let Some(p) = self.primary.as_ref() {
            if !p.multi_touch_tainted && p.max_travel < 12.0 {
                let elapsed = now - p.start_time;
                if elapsed < 0.42 {
                    ctx.request_repaint_after_secs((0.42 - elapsed).max(0.02) as f32);
                }
            }
        }
    }

    pub fn active(&self) -> Option<&ActiveTouch> {
        self.primary.as_ref().filter(|p| !p.multi_touch_tainted)
    }

    pub fn completed(&self) -> Option<&CompletedTouch> {
        self.completed.as_ref()
    }

    pub fn take_completed(&mut self) -> Option<CompletedTouch> {
        self.completed.take()
    }

    pub fn suppress_clicks(&mut self, duration_secs: f64) {
        self.suppress_click_until = self.suppress_click_until.max(self.now + duration_secs);
    }

    pub fn clicks_suppressed(&self) -> bool {
        self.now < self.suppress_click_until || self.multi_touch_active
    }

    /// Detect a completed horizontal swipe starting inside `rect`.
    /// Returns `Some(1)` for swipe left (next) and `Some(-1)` for swipe right (previous).
    pub fn horizontal_swipe_dir(
        &self,
        rect: egui::Rect,
        min_dist: f32,
        axis_ratio: f32,
        max_vertical: f32,
    ) -> Option<i32> {
        let c = self.completed.as_ref()?;
        if !rect.contains(c.start_pos) {
            return None;
        }
        let abs_x = c.delta.x.abs();
        let abs_y = c.delta.y.abs();
        let locked_h = c.axis == GestureAxis::Horizontal;
        let angle_ok = if locked_h {
            abs_y <= max_vertical.max(abs_x * 0.95)
        } else {
            abs_y <= max_vertical && abs_x >= abs_y * axis_ratio
        };
        if !angle_ok {
            return None;
        }
        let dist_ok = if locked_h {
            abs_x >= min_dist * 0.85
        } else {
            abs_x >= min_dist
        };
        let flick = abs_x >= min_dist * 0.55 && c.velocity.x.abs() >= 260.0;
        if dist_ok || flick {
            if c.delta.x < 0.0 {
                Some(1)
            } else {
                Some(-1)
            }
        } else {
            None
        }
    }

    /// Returns the active horizontal drag offset `dx` if a single-finger drag
    /// started inside `rect` and locked horizontally.
    pub fn live_horizontal_drag(&self, rect: egui::Rect, _axis_ratio: f32) -> Option<f32> {
        let a = self.active()?;
        if !rect.contains(a.start_pos) || a.axis != GestureAxis::Horizontal {
            return None;
        }
        Some((a.current_pos - a.start_pos).x)
    }

    /// Returns the active vertical drag offset `dy` if a single-finger drag
    /// started inside `rect` and locked vertically.
    pub fn live_vertical_drag(&self, rect: egui::Rect) -> Option<f32> {
        let a = self.active()?;
        if !rect.contains(a.start_pos) || a.axis != GestureAxis::Vertical {
            return None;
        }
        Some((a.current_pos - a.start_pos).y)
    }

    /// Returns `Some(dy)` for a completed vertical pull starting inside `rect`.
    pub fn vertical_pull_dy(
        &self,
        rect: egui::Rect,
        min_dist: f32,
        axis_ratio: f32,
    ) -> Option<f32> {
        let c = self.completed.as_ref()?;
        if !rect.contains(c.start_pos) {
            return None;
        }
        if c.delta.y.abs() >= min_dist
            && (c.axis == GestureAxis::Vertical || c.delta.y.abs() >= c.delta.x.abs() * axis_ratio)
        {
            Some(c.delta.y)
        } else {
            None
        }
    }

    /// Returns `Some(start_pos)` while a stationary single-finger touch started
    /// inside `rect` has been held for at least `min_secs` with `max_travel < max_travel_px`.
    pub fn long_press_pos(
        &self,
        rect: egui::Rect,
        min_secs: f64,
        max_travel_px: f32,
    ) -> Option<egui::Pos2> {
        let a = self.active()?;
        if !rect.contains(a.start_pos) {
            return None;
        }
        if a.max_travel < max_travel_px && (self.now - a.start_time) >= min_secs {
            Some(a.start_pos)
        } else {
            None
        }
    }
}
