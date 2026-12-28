//! Embedded YouTube / local video playback panel synced with subtitle cues.

use super::*;

pub(super) fn format_video_time(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Shared layout geometry for a YouTube timestamp cue pill: `(label, margin_pill_w, is_inline)`.
pub(super) fn yt_cue_pill_layout(cue: crate::store::PersistedVideoCue, side_pad: f32) -> (String, f32, bool) {
    let label = format_video_time(cue.start_ms as f64 / 1000.0);
    let margin_pill_w = if label.len() > 5 { 50.0 } else { 40.0 };
    let is_inline = side_pad < margin_pill_w + 10.0;
    (label, margin_pill_w, is_inline)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_embedded_video_panel(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    video_id: &str,
    text_id: &str,
    thumb_url: &str,
    saved_pos: f64,
    fallback_dur: f64,
    avail_h: f32,
    needs_subs: bool,
    lang: &str,
) -> crate::video_player::VideoSnapshot {
    let tex_id = crate::video_player::poll_and_update_texture(ui.ctx(), video_id);
    let snap = crate::video_player::snapshot(video_id, saved_pos);
    let effective_dur = snap.duration_secs.max(fallback_dur);
    let collapsed = app.ui_state.video_player_collapsed;
    let fetching_subs = app.reader.video_sub_fetch_rx.is_some();

    let radius = egui::CornerRadius::same(if tokens.glass { 10 } else { 8 });
    let frame_fill = crate::app::glass_subpanel_fill(tokens);
    let frame_stroke = crate::app::glass_card_stroke(tokens);

    let mut toggle_collapse = false;
    let mut cycle_size = false;
    let mut fetch_subs_clicked = false;
    let mut open_external = false;
    let mut toggle_play = false;
    let mut seek_to: Option<f64> = None;
    let mut next_speed: Option<f32> = None;
    let mut toggle_mute = false;
    let mut toggle_follow = false;

    let size_label = match app.reader.video_size_mode {
        1 => "L",
        2 => "S",
        _ => "M",
    };
    let mode_cap_h = match app.reader.video_size_mode {
        1 => 360.0_f32,
        2 => 175.0_f32,
        _ => 250.0_f32,
    };
    let max_stage_h = (avail_h * 0.44).clamp(140.0, 380.0).min(mode_cap_h);
    let avail_w = ui.available_width().max(220.0);

    egui::Frame::new()
        .fill(frame_fill)
        .stroke(frame_stroke)
        .corner_radius(radius)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width((avail_w - 22.0).max(200.0));
            ui.set_max_width((avail_w - 22.0).max(200.0));

            // Compact header bar
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                egui::Frame::new()
                    .fill(tokens.accent.gamma_multiply(0.18))
                    .stroke(egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.55)))
                    .corner_radius(egui::CornerRadius::same(5))
                    .inner_margin(egui::Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new("YouTube")
                                .size(11.0)
                                .strong()
                                .color(tokens.accent),
                        );
                    });
                let toggle_lbl = if collapsed {
                    reader_tr(app, "reader.videoShow", "Show video")
                } else {
                    reader_tr(app, "reader.videoHide", "Hide video")
                };
                if ui
                    .small_button(format!(
                        "{} {toggle_lbl}",
                        if collapsed { "▾" } else { "▴" }
                    ))
                    .clicked()
                {
                    toggle_collapse = true;
                }
                if snap.playing {
                    ui.label(
                        egui::RichText::new(format_video_time(snap.position_secs))
                            .size(11.5)
                            .color(tokens.muted),
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui
                        .small_button(format!(
                            "{} ↗",
                            reader_tr(app, "reader.videoOpenExternal", "Open on YouTube")
                        ))
                        .clicked()
                    {
                        open_external = true;
                    }
                    if needs_subs || fetching_subs {
                        let sub_lbl = if fetching_subs {
                            reader_tr(app, "reader.videoFetchingSubs", "Fetching subtitles…")
                        } else {
                            reader_tr(app, "reader.videoFetchSubs", "Fetch subtitles")
                        };
                        if ui
                            .add_enabled(
                                !fetching_subs,
                                egui::Button::new(
                                    egui::RichText::new(sub_lbl)
                                        .size(11.5)
                                        .color(tokens.accent_ink),
                                )
                                .fill(tokens.accent)
                                .corner_radius(egui::CornerRadius::same(6))
                                .min_size(egui::vec2(0.0, 22.0)),
                            )
                            .clicked()
                        {
                            fetch_subs_clicked = true;
                        }
                    }
                    if !cfg!(target_os = "android") && !collapsed && !snap.ffmpeg_missing {
                        if ui
                            .small_button(format!("{size_label}"))
                            .on_hover_text("S / M / L")
                            .clicked()
                        {
                            cycle_size = true;
                        }
                    }
                });
            });

            if !collapsed {
                ui.add_space(6.0);
                let aspect = snap.aspect.clamp(0.5, 3.0);
                let stage_max_w = (ui.available_width() - 4.0).max(180.0);
                let mut stage_h = max_stage_h;
                let mut stage_w = stage_h * aspect;
                if stage_w > stage_max_w {
                    stage_w = stage_max_w;
                    stage_h = (stage_w / aspect).max(120.0);
                }
                let pad_x = ((stage_max_w - stage_w) * 0.5).max(0.0);
                ui.horizontal(|ui| {
                    if pad_x > 0.0 {
                        ui.add_space(pad_x);
                    }
                    let (stage_rect, stage_resp) = ui.allocate_exact_size(
                        egui::vec2(stage_w, stage_h),
                        egui::Sense::click(),
                    );
                    let stage_rad = egui::CornerRadius::same(8);
                    ui.painter()
                        .rect_filled(stage_rect, stage_rad, egui::Color32::from_rgb(10, 14, 20));
                    if let Some(tid) = tex_id {
                        ui.painter().image(
                            tid,
                            stage_rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                    } else {
                        crate::views::flashcards::paint_cover_image(ui, thumb_url, stage_rect);
                        ui.painter().rect_filled(
                            stage_rect,
                            stage_rad,
                            egui::Color32::from_black_alpha(96),
                        );
                    }
                    ui.painter().rect_stroke(
                        stage_rect,
                        stage_rad,
                        crate::app::glass_card_stroke(tokens),
                        egui::StrokeKind::Inside,
                    );

                    // Centered play / loading overlay when not actively rendering live video.
                    if snap.loading {
                        let pill_rect = egui::Rect::from_center_size(
                            stage_rect.center(),
                            egui::vec2(180.0, 34.0),
                        );
                        ui.painter().rect_filled(
                            pill_rect,
                            egui::CornerRadius::same(17),
                            egui::Color32::from_black_alpha(180),
                        );
                        ui.painter().text(
                            pill_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            reader_tr(app, "reader.videoLoading", "Loading video stream…"),
                            egui::FontId::proportional(12.5),
                            egui::Color32::WHITE,
                        );
                    } else if !snap.playing {
                        let center = stage_rect.center();
                        let circle_r = if stage_resp.hovered() { 29.0 } else { 26.0 };
                        ui.painter().circle_filled(
                            center,
                            circle_r,
                            if stage_resp.hovered() {
                                tokens.accent
                            } else {
                                egui::Color32::from_black_alpha(175)
                            },
                        );
                        ui.painter().circle_stroke(
                            center,
                            circle_r,
                            egui::Stroke::new(1.5, egui::Color32::from_white_alpha(190)),
                        );
                        crate::svg_assets::paint_icon_at(
                            ui.ctx(),
                            ui.painter(),
                            center + egui::vec2(1.5, 0.0),
                            20.0,
                            crate::svg_assets::UiIcon::Play,
                            if stage_resp.hovered() {
                                tokens.accent_ink
                            } else {
                                egui::Color32::WHITE
                            },
                        );
                    }

                    // Bottom status pill for errors or missing ffmpeg.
                    let notice = if cfg!(target_os = "android") {
                        Some(reader_tr(
                            app,
                            "reader.videoOpenYoutube",
                            "Tap to open video on YouTube",
                        ))
                    } else if snap.ffmpeg_missing {
                        Some(reader_tr(
                            app,
                            "reader.videoFfmpegMissing",
                            "Install ffmpeg to play YouTube video inline.",
                        ))
                    } else {
                        snap.error.clone()
                    };
                    if let Some(msg) = notice {
                        let bar_rect = egui::Rect::from_min_max(
                            egui::pos2(stage_rect.min.x + 8.0, stage_rect.max.y - 30.0),
                            egui::pos2(stage_rect.max.x - 8.0, stage_rect.max.y - 6.0),
                        );
                        ui.painter().rect_filled(
                            bar_rect,
                            egui::CornerRadius::same(6),
                            egui::Color32::from_black_alpha(200),
                        );
                        ui.painter().text(
                            bar_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            msg,
                            egui::FontId::proportional(11.0),
                            egui::Color32::from_rgb(255, 210, 160),
                        );
                    }

                    if stage_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        if cfg!(target_os = "android") || snap.ffmpeg_missing {
                            open_external = true;
                        } else {
                            toggle_play = true;
                        }
                    }
                });

                // Transport controls bar (desktop with ffmpeg)
                if !cfg!(target_os = "android") && !snap.ffmpeg_missing {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let play_tip = if snap.playing {
                            reader_tr(app, "reader.videoPause", "Pause")
                        } else {
                            reader_tr(app, "reader.videoPlay", "Play")
                        };
                        let play_btn = ui
                            .add(
                                egui::Button::new("")
                                    .min_size(egui::vec2(28.0, 24.0))
                                    .fill(tokens.accent)
                                    .corner_radius(egui::CornerRadius::same(6)),
                            )
                            .on_hover_text(play_tip);
                        crate::svg_assets::paint_icon_at(
                            ui.ctx(),
                            ui.painter(),
                            play_btn.rect.center(),
                            13.0,
                            if snap.playing {
                                crate::svg_assets::UiIcon::Pause
                            } else {
                                crate::svg_assets::UiIcon::Play
                            },
                            tokens.accent_ink,
                        );
                        if play_btn.clicked() {
                            toggle_play = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("−5s").size(11.0))
                                    .min_size(egui::vec2(34.0, 24.0)),
                            )
                            .on_hover_text(reader_tr(app, "reader.videoBack5s", "Back 5s"))
                            .clicked()
                        {
                            seek_to = Some((snap.position_secs - 5.0).max(0.0));
                        }
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("+5s").size(11.0))
                                    .min_size(egui::vec2(34.0, 24.0)),
                            )
                            .on_hover_text(reader_tr(app, "reader.videoFwd5s", "Forward 5s"))
                            .clicked()
                        {
                            let cap = if effective_dur > 0.0 {
                                effective_dur
                            } else {
                                snap.position_secs + 5.0
                            };
                            seek_to = Some((snap.position_secs + 5.0).min(cap));
                        }

                        let time_text = if effective_dur > 0.0 {
                            format!(
                                "{} / {}",
                                format_video_time(
                                    app.reader.video_scrub_draft.unwrap_or(snap.position_secs)
                                ),
                                format_video_time(effective_dur)
                            )
                        } else {
                            format_video_time(
                                app.reader.video_scrub_draft.unwrap_or(snap.position_secs),
                            )
                        };
                        ui.label(
                            egui::RichText::new(time_text)
                                .size(11.5)
                                .color(tokens.muted),
                        );

                        let speed_lbl = format!("{:.2}×", snap.speed)
                            .replace(".00×", "×")
                            .replace(".50×", ".5×");
                        let right_reserve = 190.0_f32;
                        let slider_w = (ui.available_width() - right_reserve).max(70.0);
                        let dur_max = effective_dur.max(1.0);
                        let mut draft_pos = app
                            .reader
                            .video_scrub_draft
                            .unwrap_or(snap.position_secs)
                            .clamp(0.0, dur_max);
                        let slider_resp = ui.add_sized(
                            egui::vec2(slider_w, 22.0),
                            egui::Slider::new(&mut draft_pos, 0.0..=dur_max).show_value(false),
                        );
                        if slider_resp.dragged() {
                            app.reader.video_scrub_draft = Some(draft_pos);
                        }
                        if slider_resp.drag_stopped()
                            || (slider_resp.clicked() && !slider_resp.dragged())
                        {
                            seek_to = Some(draft_pos);
                            app.reader.video_scrub_draft = None;
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let follow = app.reader.video_auto_follow;
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(reader_tr(
                                            app,
                                            "reader.videoAutoFollow",
                                            "Auto-follow",
                                        ))
                                        .size(11.0)
                                        .color(if follow {
                                            tokens.accent
                                        } else {
                                            tokens.muted
                                        }),
                                    )
                                    .fill(if follow {
                                        tokens.accent.gamma_multiply(0.16)
                                    } else {
                                        egui::Color32::TRANSPARENT
                                    })
                                    .stroke(egui::Stroke::new(
                                        1.0,
                                        if follow {
                                            tokens.accent.gamma_multiply(0.55)
                                        } else {
                                            tokens.line
                                        },
                                    ))
                                    .corner_radius(egui::CornerRadius::same(10))
                                    .min_size(egui::vec2(0.0, 22.0)),
                                )
                                .clicked()
                            {
                                toggle_follow = true;
                            }
                            let mute_tip = if snap.muted {
                                reader_tr(app, "reader.videoUnmute", "Unmute")
                            } else {
                                reader_tr(app, "reader.videoMute", "Mute")
                            };
                            let mute_btn = ui
                                .add(
                                    egui::Button::new("")
                                        .min_size(egui::vec2(26.0, 22.0))
                                        .corner_radius(egui::CornerRadius::same(6)),
                                )
                                .on_hover_text(mute_tip);
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                ui.painter(),
                                mute_btn.rect.center(),
                                13.5,
                                if snap.muted {
                                    crate::svg_assets::UiIcon::VolumeOff
                                } else {
                                    crate::svg_assets::UiIcon::Speaker
                                },
                                if snap.muted { tokens.red } else { tokens.ink },
                            );
                            if mute_btn.clicked() {
                                toggle_mute = true;
                            }
                            if ui
                                .small_button(speed_lbl)
                                .on_hover_text(reader_tr(
                                    app,
                                    "reader.videoSpeed",
                                    "Playback speed",
                                ))
                                .clicked()
                            {
                                let next = if snap.speed < 0.9 {
                                    1.0
                                } else if snap.speed < 1.15 {
                                    1.25
                                } else if snap.speed < 1.4 {
                                    1.5
                                } else {
                                    0.75
                                };
                                next_speed = Some(next);
                            }
                        });
                    });
                }
            }
        });

    if toggle_collapse {
        app.ui_state.video_player_collapsed = !collapsed;
        app.store.save_ui_state(&app.ui_state);
    }
    if cycle_size {
        app.reader.video_size_mode = (app.reader.video_size_mode + 1) % 3;
    }
    if toggle_follow {
        app.reader.video_auto_follow = !app.reader.video_auto_follow;
    }
    if toggle_mute {
        crate::video_player::toggle_mute();
    }
    if let Some(sp) = next_speed {
        crate::video_player::set_speed(ui.ctx(), video_id, sp);
    }
    if let Some(target) = seek_to {
        crate::video_player::seek(ui.ctx(), video_id, target);
        app.ui_state
            .video_positions
            .insert(text_id.to_string(), target);
        app.store.save_ui_state(&app.ui_state);
        app.reader.video_last_saved_pos = target;
    }
    if toggle_play {
        crate::video_player::toggle_play_pause(ui.ctx(), video_id, saved_pos);
    }
    if open_external {
        let t_secs = snap.position_secs.floor() as u64;
        let url = if t_secs > 2 {
            format!("https://www.youtube.com/watch?v={video_id}&t={t_secs}s")
        } else {
            crate::import_formats::canonical_youtube_watch_url(video_id)
        };
        open_url(&url);
    }
    if fetch_subs_clicked && app.reader.video_sub_fetch_rx.is_none() {
        let watch_url = crate::import_formats::canonical_youtube_watch_url(video_id);
        let pref_lang = lang.to_string();
        let tid = text_id.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        app.reader.video_sub_fetch_rx = Some(rx);
        std::thread::spawn(move || {
            let res =
                crate::import_formats::fetch_youtube_video_with_captions(&watch_url, &pref_lang);
            let _ = tx.send((tid, res));
        });
        ui.ctx().request_repaint_after_secs(0.15);
        app.set_status(reader_tr(
            app,
            "reader.videoFetchingSubs",
            "Fetching subtitles…",
        ));
    }

    snap
}
