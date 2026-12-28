//! Selected-word inspector panel, sticky header, AI explanations, and shortcuts card.

use super::*;

/// Word-panel action-row icons (production uses Lucide; these painter
/// stand-ins keep the same visual weight at 38px button size).
#[derive(Debug, Clone, Copy)]
pub(super) enum PanelActionIcon {
    Dictionary,
    Speaker,
    YouGlish,
    Copy,
    Edit,
    Delete,
}

pub(super) fn paint_panel_action_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    icon: PanelActionIcon,
    color: egui::Color32,
) {
    let svg_icon = match icon {
        PanelActionIcon::Dictionary => crate::svg_assets::UiIcon::Book,
        PanelActionIcon::Speaker => crate::svg_assets::UiIcon::Speaker,
        PanelActionIcon::Delete => crate::svg_assets::UiIcon::Trash,
        PanelActionIcon::YouGlish => crate::svg_assets::UiIcon::Video,
        PanelActionIcon::Copy => crate::svg_assets::UiIcon::Copy,
        PanelActionIcon::Edit => crate::svg_assets::UiIcon::Edit,
    };
    crate::svg_assets::paint_icon_at(painter.ctx(), painter, rect.center(), 17.0, svg_icon, color);
}

pub(super) fn paint_keycap(ui: &mut egui::Ui, tokens: &crate::app::ThemeTokens, label: &str) {
    egui::Frame::new()
        .fill(crate::app::glass_keycap_fill(tokens))
        .stroke(crate::app::glass_card_stroke(tokens))
        .corner_radius(egui::CornerRadius::same(if tokens.glass { 5 } else { 3 }))
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).size(10.0).color(tokens.muted));
        });
}

/// One word-panel action button with its painted icon and optional shortcut badge.
pub(super) fn panel_action_button(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    icon: PanelActionIcon,
    hover: &str,
    btn_width: f32,
    compact_mode: bool,
) -> egui::Response {
    let kbd = if compact_mode {
        None
    } else {
        match icon {
            PanelActionIcon::Dictionary => Some("M"),
            PanelActionIcon::Speaker => Some("Space"),
            PanelActionIcon::YouGlish => Some("Y"),
            PanelActionIcon::Delete => Some("X"),
            _ => None,
        }
    };
    let btn_h = if compact_mode { 44.0 } else { 38.0 };
    let response = ui
        .add(
            egui::Button::new("")
                .fill(if tokens.glass {
                    crate::app::glass_control_fill(tokens, false, false)
                } else {
                    tokens.panel
                })
                .stroke(if tokens.glass {
                    crate::app::glass_control_stroke(tokens, false, false)
                } else {
                    egui::Stroke::new(1.0, tokens.line)
                })
                .corner_radius(egui::CornerRadius::same(if tokens.glass { 8 } else { 6 }))
                .min_size(egui::vec2(btn_width, btn_h)),
        )
        .on_hover_text(hover);
    let fg = if response.hovered() && matches!(icon, PanelActionIcon::Delete) {
        tokens.red
    } else {
        tokens.ink
    };
    let mut show_kbd_badge = false;
    let mut kbd_galley_w = 0.0_f32;
    if let Some(badge) = kbd {
        let g = ui.painter().layout_no_wrap(
            badge.to_string(),
            egui::FontId::proportional(10.0),
            tokens.muted,
        );
        let bw = g.size().x + 9.0;
        if btn_width >= 30.0 + bw + 12.0 {
            show_kbd_badge = true;
            kbd_galley_w = bw;
        }
    }
    if show_kbd_badge {
        if let Some(badge) = kbd {
            let icon_rect = egui::Rect::from_min_size(
                egui::pos2(response.rect.left() + 6.0, response.rect.top()),
                egui::vec2(24.0, response.rect.height()),
            );
            paint_panel_action_icon(ui.painter(), icon_rect, icon, fg);
            let br = egui::Rect::from_min_max(
                egui::pos2(
                    response.rect.right() - 6.0 - kbd_galley_w,
                    response.rect.center().y - 9.0,
                ),
                egui::pos2(response.rect.right() - 6.0, response.rect.center().y + 9.0),
            );
            ui.painter().rect_filled(
                br,
                egui::CornerRadius::same(4),
                tokens.ink.gamma_multiply(0.10),
            );
            ui.painter().text(
                br.center(),
                egui::Align2::CENTER_CENTER,
                badge,
                egui::FontId::proportional(10.0),
                tokens.muted,
            );
        }
    } else {
        let icon_sz = if compact_mode { 19.0 } else { 17.0 };
        let svg_icon = match icon {
            PanelActionIcon::Dictionary => crate::svg_assets::UiIcon::Book,
            PanelActionIcon::Speaker => crate::svg_assets::UiIcon::Speaker,
            PanelActionIcon::Delete => crate::svg_assets::UiIcon::Trash,
            PanelActionIcon::YouGlish => crate::svg_assets::UiIcon::Video,
            PanelActionIcon::Copy => crate::svg_assets::UiIcon::Copy,
            PanelActionIcon::Edit => crate::svg_assets::UiIcon::Edit,
        };
        crate::svg_assets::paint_icon_at(
            ui.ctx(),
            ui.painter(),
            response.rect.center(),
            icon_sz,
            svg_icon,
            fg,
        );
    }
    response
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_word_panel_with_sticky_header(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    lang: &str,
    text_title: &str,
    paragraphs: &[&str],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    max_total_h: f32,
    scroll_salt: &str,
    disable_drag_scroll: bool,
    compact_mode: bool,
    is_pdf_source: bool,
) {
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let key_changed = app.reader.last_word_panel_key != app.selected_word_key;
    if key_changed {
        app.reader.last_word_panel_key = app.selected_word_key.clone();
    }
    let Some(key) = app.selected_word_key.clone() else {
        show_word_panel(
            app,
            ui,
            lang,
            text_title,
            paragraphs,
            word_positions,
            tokenized,
            compact_mode,
            is_pdf_source,
        );
        return;
    };
    let header_snap = app
        .data
        .profiles
        .get(lang)
        .and_then(|p| p.vocab.get(&key))
        .map(|e| {
            let status_key = match e.status {
                VocabStatus::New => "vocab.statusNew",
                VocabStatus::Learning => "vocab.statusLearning",
                VocabStatus::Known => "vocab.statusKnown",
                VocabStatus::Ignored => "vocab.statusIgnored",
            };
            (
                app.t(status_key),
                crate::views::flashcards::format_headword(&e.word, &e.article),
            )
        });
    let mut header_h = 0.0_f32;
    if let Some((status_text, headword)) = header_snap {
        let top_y = ui.cursor().top();
        let mut close_panel_word = false;
        let headword_sz = if compact_mode { 32.0 } else { 28.0 };
        let close_sz = if compact_mode { 36.0 } else { 30.0 };
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(
                    egui::RichText::new(status_text.to_uppercase())
                        .font(crate::app::semibold_font(12.0, &app.data.prefs.theme))
                        .color(tokens.muted),
                );
                ui.label(
                    egui::RichText::new(headword)
                        .font(crate::app::heading_font(headword_sz, &app.data.prefs.theme))
                        .color(tokens.ink),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                let close_resp = ui
                    .add(
                        egui::Button::new("")
                            .corner_radius(egui::CornerRadius::same((close_sz * 0.5) as u8))
                            .min_size(egui::vec2(close_sz, close_sz))
                            .fill(if tokens.glass {
                                crate::app::glass_control_fill(&tokens, false, false)
                            } else {
                                tokens.panel
                            })
                            .stroke(if tokens.glass {
                                crate::app::glass_control_stroke(&tokens, false, false)
                            } else {
                                egui::Stroke::new(1.0, tokens.line)
                            }),
                    )
                    .on_hover_text(reader_tr(
                        app,
                        "reader.closeWordPanel",
                        "Close word panel",
                    ));
                crate::svg_assets::paint_icon_at(
                    ui.ctx(),
                    ui.painter(),
                    close_resp.rect.center(),
                    if compact_mode { 16.0 } else { 14.0 },
                    crate::svg_assets::UiIcon::X,
                    tokens.ink,
                );
                if close_resp.clicked() {
                    close_panel_word = true;
                }
            });
        });
        if close_panel_word {
            app.selected_word_key = None;
            app.reader.transient_range = None;
            app.reader.phrase_anchor = None;
            return;
        }
        show_pdf_quick_word_bar(app, ui, &tokens, compact_mode);
        ui.add_space(if compact_mode { 12.0 } else { 10.0 });
        header_h = (ui.cursor().top() - top_y).max(0.0);
    }
    let mut body_max_h = (max_total_h - header_h).max(0.0);
    let has_word_or_phrase =
        app.selected_word_key.is_some() || app.reader.transient_range.is_some();
    if !has_word_or_phrase && scroll_salt != "reader-word-panel-scroll" {
        show_word_panel(
            app,
            ui,
            lang,
            text_title,
            paragraphs,
            word_positions,
            tokenized,
            compact_mode,
            is_pdf_source,
        );
        return;
    }
    if body_max_h <= 1.0 {
        if ui.ctx().egui_wants_keyboard_input() {
            // Never skip rendering the panel body while a TextEdit inside it
            // holds focus (doing so would drop focus and dismiss Android IME).
            body_max_h = 64.0;
        } else {
            if scroll_salt == "reader-word-panel-scroll" {
                app.reader.pocket_sheet_scroll_y = 0.0;
                app.reader.pocket_sheet_scroll_max_y = 0.0;
            }
            return;
        }
    }
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(scroll_salt)
        .min_scrolled_height(body_max_h)
        .max_height(body_max_h)
        .auto_shrink([false, false]);
    if disable_drag_scroll {
        scroll = scroll.scroll_source(egui::scroll_area::ScrollSource {
            drag: egui::scroll_area::DragScroll::Never,
            ..Default::default()
        });
    }
    if key_changed {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    let out = scroll.show(ui, |ui| {
        show_word_panel(
            app,
            ui,
            lang,
            text_title,
            paragraphs,
            word_positions,
            tokenized,
            compact_mode,
            is_pdf_source,
        );
        crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
    });
    if scroll_salt == "reader-word-panel-scroll" {
        app.reader.pocket_sheet_scroll_y = out.state.clamped_offset().y;
        app.reader.pocket_sheet_scroll_max_y =
            (out.content_size.y - out.inner_rect.height()).max(0.0);
    }
}

pub(super) fn render_shortcuts_card(
    ui: &mut egui::Ui,
    theme_tokens: &crate::app::ThemeTokens,
    panel_inner_w: f32,
    expanded: bool,
) -> bool {
    let mut toggled = false;
    let sc_resp = crate::app::card_frame(theme_tokens, 8, egui::Margin::symmetric(14, 7))
        .outer_margin(egui::Margin::ZERO)
        .show(ui, |ui| {
            ui.set_width(panel_inner_w);
            ui.set_max_width(panel_inner_w);
            let toggle_resp = ui
                .horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("KEYBOARD SHORTCUTS")
                            .size(10.5)
                            .strong()
                            .color(theme_tokens.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        crate::svg_assets::inline_icon(
                            ui,
                            14.0,
                            if expanded {
                                crate::svg_assets::UiIcon::ChevronDown
                            } else {
                                crate::svg_assets::UiIcon::ChevronRight
                            },
                            theme_tokens.muted,
                        );
                    });
                })
                .response
                .interact(egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if toggle_resp.clicked() {
                toggled = true;
            }
            if expanded {
                ui.add_space(6.0);
                let hint_cell = |ui: &mut egui::Ui, keys: &[&str], desc: &str| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for (i, k) in keys.iter().enumerate() {
                            if i > 0 {
                                ui.label(
                                    egui::RichText::new("+")
                                        .size(9.0)
                                        .color(theme_tokens.muted),
                                );
                            }
                            paint_keycap(ui, theme_tokens, k);
                        }
                        ui.label(
                            egui::RichText::new(desc)
                                .size(10.5)
                                .color(theme_tokens.muted),
                        );
                    });
                };
                ui.columns(2, |cols| {
                    cols[0].spacing_mut().item_spacing.y = 3.0;
                    cols[1].spacing_mut().item_spacing.y = 3.0;
                    hint_cell(&mut cols[0], &["←/→"], "navigate");
                    hint_cell(&mut cols[1], &["1–4"], "set status");
                    hint_cell(&mut cols[0], &["Space"], "speak word");
                    hint_cell(&mut cols[1], &["Ctrl+Space"], "sentence");
                    hint_cell(&mut cols[0], &["B"], "bookmark");
                    hint_cell(&mut cols[1], &["I"], "add image");
                    hint_cell(&mut cols[0], &["Ctrl+C"], "copy");
                    hint_cell(&mut cols[1], &["F6"], "switch panel");
                });
            }
        });
    crate::app::paint_glass_sheen(ui.painter(), sc_resp.response.rect, 10, theme_tokens);
    toggled
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_word_panel(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    lang: &str,
    text_title: &str,
    paragraphs: &[&str],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    compact_mode: bool,
    is_pdf_source: bool,
) {
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    // Consume keyboard focus / AI-explain requests even on the early
    // return below, so they cannot fire stale on a later selection.
    let focus_field = app.reader.focus_field.take();
    let ai_explain_pending = app.reader.ai_explain_pending;
    app.reader.ai_explain_pending = false;
    let mut ai_force_regenerate = app.reader.ai_force_regenerate;
    app.reader.ai_force_regenerate = false;
    // Non-polluting transient multi-word phrase banner (Expand ← / →, Speak, Copy, Save, Clear).
    if let Some((ra, rb)) = app.reader.transient_range {
        if !word_positions.is_empty() {
            let max_ord = word_positions.len() - 1;
            let lo = ra.min(rb).min(max_ord);
            let hi = ra.max(rb).min(max_ord);
            let touch_phrase_mode = compact_mode || cfg!(target_os = "android");
            if lo < hi || touch_phrase_mode {
                let mut phrase_words = Vec::new();
                for ord in lo..=hi {
                    let (p_i, t_i) = word_positions[ord];
                    if let Some(tok) = tokenized.get(p_i).and_then(|p| p.get(t_i)) {
                        phrase_words.push(tok.text.clone());
                    }
                }
                let phrase_text = phrase_words.join(" ");
                let (lo_para, _) = word_positions[lo];
                let (hi_para, _) = word_positions[hi];
                let continuous = is_pdf_source
                    || app.data.prefs.reader_continuous_scroll
                    || app.data.prefs.words_per_page >= 999_999;
                let wpp =
                    crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1)
                        as usize;
                let (page_lo, page_hi) = if continuous {
                    (0, max_ord)
                } else {
                    let p_start = app.reader.page.saturating_sub(1) * wpp;
                    (p_start.min(max_ord), (p_start + wpp).saturating_sub(1).min(max_ord))
                };
                let can_expand_left = lo > page_lo
                    && word_positions
                        .get(lo - 1)
                        .is_some_and(|&(p, _)| p == lo_para);
                let can_expand_right = hi < page_hi
                    && word_positions
                        .get(hi + 1)
                        .is_some_and(|&(p, _)| p == hi_para);

                let heading_txt = if lo == hi {
                    reader_tr(
                        app,
                        "reader.phraseExpandHint",
                        "Tap ← / → to expand phrase",
                    )
                } else {
                    reader_tr(
                        app,
                        "reader.phraseUnsaved",
                        "Selected phrase (not saved yet)",
                    )
                };
                let speak_lbl = reader_tr(app, "reader.phraseSpeak", "Speak");
                let copy_btn_lbl = reader_tr(app, "reader.copySelection", "Copy");
                let save_lbl = reader_tr(app, "reader.phraseSaveLearning", "Save (Learning)");
                let save_tx_lbl = reader_tr(app, "reader.phraseSaveTranslate", "Save & Translate");
                let clear_lbl = reader_tr(app, "discover.clearSelection", "Clear");

                let mut expand_left = false;
                let mut expand_right = false;
                let mut speak_phrase = false;
                let mut copy_phrase = false;
                let mut save_phrase = false;
                let mut tx_phrase = false;
                let mut clear_phrase = false;
                let btn_h = if touch_phrase_mode { 36.0 } else { 34.0 };
                let phrase_btn = |ui: &mut egui::Ui,
                                  label: &str,
                                  min_w: f32,
                                  fill: egui::Color32,
                                  stroke: egui::Stroke,
                                  fg: egui::Color32,
                                  enabled: bool|
                 -> egui::Response {
                    ui.add_enabled(
                        enabled,
                        egui::Button::new(
                            egui::RichText::new(label)
                                .size(13.0)
                                .strong()
                                .color(if enabled { fg } else { tokens.muted }),
                        )
                        .min_size(egui::vec2(min_w, btn_h))
                        .corner_radius(egui::CornerRadius::same(7))
                        .fill(fill)
                        .stroke(stroke),
                    )
                };
                egui::Frame::new()
                    .fill(tokens.accent.gamma_multiply(0.14))
                    .stroke(egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.55)))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(&heading_txt)
                                .size(12.0)
                                .strong()
                                .color(tokens.accent),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            egui::RichText::new(&phrase_text)
                                .size(if touch_phrase_mode { 16.0 } else { 14.5 })
                                .strong()
                                .color(tokens.ink),
                        );
                        ui.add_space(8.0);
                        let neutral_fill = crate::app::glass_control_fill(&tokens, false, false);
                        let neutral_stroke =
                            crate::app::glass_control_stroke(&tokens, false, false);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                            if phrase_btn(
                                ui,
                                "←",
                                42.0,
                                neutral_fill,
                                neutral_stroke,
                                tokens.ink,
                                can_expand_left,
                            )
                            .clicked()
                            {
                                expand_left = true;
                            }
                            if phrase_btn(
                                ui,
                                "→",
                                42.0,
                                neutral_fill,
                                neutral_stroke,
                                tokens.ink,
                                can_expand_right,
                            )
                            .clicked()
                            {
                                expand_right = true;
                            }
                            if phrase_btn(
                                ui,
                                &speak_lbl,
                                62.0,
                                neutral_fill,
                                neutral_stroke,
                                tokens.ink,
                                !phrase_text.trim().is_empty(),
                            )
                            .clicked()
                            {
                                speak_phrase = true;
                            }
                            if phrase_btn(
                                ui,
                                &copy_btn_lbl,
                                58.0,
                                neutral_fill,
                                neutral_stroke,
                                tokens.ink,
                                !phrase_text.trim().is_empty(),
                            )
                            .clicked()
                            {
                                copy_phrase = true;
                            }
                            if phrase_btn(
                                ui,
                                &save_lbl,
                                0.0,
                                tokens.accent.gamma_multiply(0.22),
                                egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.70)),
                                tokens.accent,
                                !phrase_text.trim().is_empty(),
                            )
                            .clicked()
                            {
                                save_phrase = true;
                            }
                            if phrase_btn(
                                ui,
                                &save_tx_lbl,
                                0.0,
                                tokens.accent,
                                egui::Stroke::NONE,
                                tokens.accent_ink,
                                !phrase_text.trim().is_empty(),
                            )
                            .clicked()
                            {
                                save_phrase = true;
                                tx_phrase = true;
                            }
                            if phrase_btn(
                                ui,
                                &clear_lbl,
                                56.0,
                                neutral_fill,
                                neutral_stroke,
                                tokens.muted,
                                true,
                            )
                            .clicked()
                            {
                                clear_phrase = true;
                            }
                        });
                    });
                ui.add_space(6.0);
                if expand_left && lo > 0 {
                    let next_lo = lo - 1;
                    app.reader.transient_range = Some((next_lo, hi));
                    app.reader.phrase_anchor = Some(next_lo);
                    app.reader.nav_ordinal = Some(hi);
                } else if expand_right && hi < max_ord {
                    let next_hi = hi + 1;
                    app.reader.transient_range = Some((lo, next_hi));
                    app.reader.phrase_anchor = Some(lo);
                    app.reader.nav_ordinal = Some(next_hi);
                } else if speak_phrase {
                    let tts_lang = tts_lang_for_book(lang, &app.data.prefs);
                    stop_tts(app);
                    let tts_cfg = crate::tts::TtsConfig::from_prefs(&app.data.prefs);
                    crate::tts::speak_word_with_config(phrase_text, tts_lang, tts_cfg);
                } else if copy_phrase {
                    ui.ctx().copy_text(phrase_text.clone());
                    app.set_status(format_copied_status(&phrase_text));
                } else if clear_phrase {
                    app.reader.transient_range = None;
                    app.reader.phrase_anchor = None;
                } else if save_phrase {
                    let p_key = tokenizer::vocabulary_word_key(&phrase_text, lang);
                    if !p_key.is_empty() {
                        let extracted_ctx = word_positions.get(lo).and_then(|&(p_i, t_lo)| {
                            let para = paragraphs.get(p_i)?;
                            let tok_lo = tokenized.get(p_i)?.get(t_lo)?;
                            let tok_hi = word_positions
                                .get(hi)
                                .filter(|&&(hp, _)| hp == p_i)
                                .and_then(|&(_, t_hi)| tokenized.get(p_i)?.get(t_hi))
                                .unwrap_or(tok_lo);
                            Some(
                                tokenizer::strip_format_markers(&extract_sentence(
                                    para,
                                    tok_lo.byte_start,
                                    tok_hi.byte_end,
                                ))
                                .plain,
                            )
                        });
                        let entry = app
                            .data
                            .profiles
                            .entry(lang.to_string())
                            .or_insert_with(|| crate::model::Profile::new(lang, lang))
                            .vocab
                            .entry(p_key.clone())
                            .or_insert_with(|| {
                                let mut e = WordEntry::default();
                                e.word = phrase_text.clone();
                                e.added_at = crate::model::now_iso();
                                e.next_date = crate::model::today_iso();
                                e
                            });
                        entry.word = phrase_text.clone();
                        if entry.source_title.trim().is_empty() && !text_title.trim().is_empty() {
                            entry.source_title = text_title.to_string();
                        }
                        if let Some(ctx) = extracted_ctx.as_deref() {
                            entry.record_context(ctx);
                        }
                        srs::set_entry_status(entry, VocabStatus::Learning);
                        entry.updated_at = crate::model::now_iso();
                        app.selected_word_key = Some(p_key.clone());
                        app.reader.transient_range = None;
                        app.reader.phrase_anchor = None;
                        app.save();
                        if app.data.prefs.status_sounds_enabled {
                            crate::tts::play_status_sound(VocabStatus::Learning);
                        }
                        if tx_phrase {
                            spawn_translate(app, lang, &p_key, &phrase_text, true);
                        }
                    }
                }
            }
        }
    }
    let Some(key) = app.selected_word_key.clone() else {
        if app.reader.transient_range.is_some() {
            return;
        }
        // No selection yet (production placeholder panel).
        ui.label(
            egui::RichText::new("LEARNING")
                .small()
                .strong()
                .color(tokens.muted),
        );
        ui.add(
            egui::Label::new(
                egui::RichText::new(app.t("reader.wordPanelHeading")).color(tokens.muted),
            )
            .wrap(),
        );
        return;
    };

    // Strings and prefs needed while the entry is borrowed mutably
    // (calling `app.t`/`app.save` during that borrow would conflict).
    let translation_label = app.t("reader.translationLabel");
    let translation_placeholder = app.t("reader.translationPlaceholder");
    let auto_translate_label = app.t("settings.autoTranslate");
    let translate_context_label = app.t("reader.translateContext");
    let context_translation_label = app.t("reader.contextTranslationLabel");
    let translating_label = app.t("translator.translating");
    let note_label = app.t("reader.noteLabel");
    let no_context_label = app.t("reader.noContext");
    let status_labels = [
        app.t("vocab.statusNew"),
        app.t("vocab.statusLearning"),
        app.t("vocab.statusKnown"),
        app.t("vocab.statusIgnored"),
    ];
    let dictionary_template = {
        let url = app.data.prefs.dictionary_url.clone();
        if url.is_empty() {
            "https://en.wiktionary.org/wiki/{{word}}".to_string()
        } else {
            url
        }
    };
    let smart_article_button = app.t("reader.smartSuggestArticleBtn");
    let srs_algorithm = app.data.prefs.srs_algorithm.clone();
    let ai_endpoint = app.data.prefs.ai_endpoint.clone();
    let ai_effort = app.data.prefs.ai_explanation_effort.clone();
    let ai_model = app.data.prefs.ai_model.clone();
    let ai_api_key = app.data.prefs.ai_api_key.clone();
    let ai_loading = app.reader.ai_loading;
    let ai_text_snapshot = app.reader.ai_text.clone();
    let translate_loading_snapshot = app.reader.translate_loading;
    let in_review_mode_snapshot = app.data.prefs.in_text_review;
    let review_revealed = app.reader.review_revealed_for.as_deref() == Some(key.as_str());
    let review_completed = app.reader.review_completed_for.as_deref() == Some(key.as_str());
    let in_text_prompt_label = app.t("sm2.inTextPrompt");
    let show_answer_label = app.t("sm2.showAnswer");
    let in_text_rating_label = app.t("sm2.inTextRating");
    let in_text_recorded_label = app.t("sm2.inTextRecorded");
    let grade_labels: [String; 5] = std::array::from_fn(|i| app.t(&format!("sm2.grade{}", i + 1)));
    let review_guesses_snapshot = app.data.prefs.in_text_review_completed_guesses;
    // Selected-word panel item configuration (production
    // `selectedWordPanelItems`) + related labels/prefs, snapshotted
    // before the mutable entry borrow below.
    let panel_items =
        crate::model::normalize_word_panel_items(&app.data.prefs.selected_word_panel_items);
    let ai_auto_trigger_snapshot = app.data.prefs.ai_explanation_auto_trigger;
    let ai_configured_snapshot = app.data.prefs.ai_explanations_configured();
    let ai_note_marker = app.t("reader.aiNoteMarker");
    let ai_explain_label = app.t("reader.aiExplain");
    let ai_regenerate_label = reader_tr(app, "reader.aiRegenerate", "Regenerate");
    let ai_reject_label = reader_tr(app, "reader.aiDismiss", "Dismiss");
    let ai_asking_label = reader_tr(app, "reader.aiAsking", "Asking AI…");
    let cancel_label = reader_tr(app, "dialog.cancel", "Cancel");
    let article_label = app.t("reader.articleLabel");
    let article_placeholder = app.t("reader.articlePlaceholder");
    let add_image_label = app.t("vocab.addImage");
    let remove_image_label = app.t("reader.removeImage");
    let dictionary_label = app.t("settings.wordPanelItems.dictionary");
    let speech_title = app.t("reader.ttsWordTitle");
    let youglish_title = app.t("reader.youglishWordTitle");
    let copy_label = app.t("settings.wordPanelItems.copy");
    let edit_label = app.t("settings.wordPanelItems.edit");
    let remove_word_label = app.t("reader.removeWord");
    // Smart suggestion (production word-panel suggestion item) computed
    // from an owned snapshot BEFORE the mutable entry borrow below (the
    // separable-verb check scans the vocab, which cannot run while the
    // entry is borrowed mutably).
    let smart_suggestion = selected_smart_suggestion(app, lang);
    let (entry_context_snapshot, entry_title_snapshot) = selected_entry_snapshot(app, lang)
        .map(|entry| (entry.primary_context().to_string(), entry.source_title))
        .unwrap_or_default();
    let ctx_tx_loading = app.reader.context_translating_for.as_deref() == Some(key.as_str());
    let ctx_tx_text = app.reader.context_translation.clone();
    let ctx_tx_err = app.reader.context_translation_error.clone();
    let read_sentence_tip = reader_tr(app, "vocab.readSentence", "Read sentence");
    let copy_sentence_tip = reader_tr(app, "reader.copySentence", "Copy sentence");
    let mut ctx_tx_request: Option<String> = None;
    let mut ctx_speak_request: Option<String> = None;
    let mut ctx_copy_request: Option<String> = None;

    let mut do_save = false;
    let mut panel_debounce_save = false;
    let mut cancel_ai_clicked = false;
    let mut reject_ai_clicked = false;
    // Status set by the status buttons this frame (only when it differs
    // from the entry's previous status, like production `setWordStatus`).
    let mut status_sound: Option<VocabStatus> = None;
    let mut grade: Option<i32> = None;
    let mut grade_via_review = false;
    let mut reveal_requested = false;
    let mut translate_request_word: Option<String> = None;
    let mut speak_requested = false;
    let mut delete_requested = false;
    let mut dictionary_url_to_open: Option<String> = None;
    let mut quick_translate_word: Option<String> = None;
    let eff_lang = crate::model::effective_learning_language(&app.data.prefs);
    let offline_tx_active = app.data.prefs.offline_translator
        && app.data.prefs.argos_as_dict
        && matches!(
            app.data.prefs.translation_provider.as_str(),
            "offline" | "argos"
        );
    let mut image_picker_request_word: Option<String> = None;
    let mut apply_suggestion_word: Option<String> = None;
    let mut article_suggestion_to_apply: Option<(String, String)> = None;
    let mut ai_explain_request: Option<(String, String)> = None;
    // Configured action-item outcomes (copy/edit/youglish), applied
    // after the entry borrow ends like the other panel requests.
    let mut copied_word_request: Option<String> = None;
    let mut youglish_url_to_open: Option<String> = None;
    let mut edit_requested = false;

    {
        let profile = app
            .data
            .profiles
            .entry(lang.to_string())
            .or_insert_with(|| Profile::new(lang, lang));
        let Some(entry) = profile.vocab.get_mut(&key) else {
            ui.label("This word is not in the vocabulary yet.");
            return;
        };

        // AI auto-trigger (production `aiExplanationAutoTrigger`):
        // when enabled, opening a word whose note has no AI block yet
        // fetches its explanation once (the triggered-for key guard
        // keeps a failed/cancelled fetch from looping every frame).
        let ai_explained = entry
            .note
            .lines()
            .any(|line| line == format!("{ai_note_marker}:"));
        let auto_ai = ai_auto_trigger_snapshot
            && ai_configured_snapshot
            && !ai_loading
            && !ai_explained
            && app.reader.ai_auto_triggered_for.as_deref() != Some(key.as_str());
        if auto_ai {
            app.reader.ai_auto_triggered_for = Some(key.clone());
        }

        // Configured panel items in order (production
        // `renderConfiguredItems`): consecutive action items share one
        // icon row, flushed before the next content item.
        let mut pending_actions: Vec<&str> = Vec::new();
        macro_rules! flush_panel_actions {
            () => {
                if !pending_actions.is_empty() {
                    let actions: Vec<&str> = pending_actions.drain(..).collect();
                    let weights: Vec<f32> = actions
                        .iter()
                        .map(|a| {
                            if compact_mode {
                                1.0
                            } else {
                                match *a {
                                    "speech" => 1.32,
                                    "copy" | "edit" => 0.72,
                                    _ => 0.92,
                                }
                            }
                        })
                        .collect();
                    let total_w: f32 = weights.iter().sum();
                    let gap = if compact_mode { 8.0_f32 } else { 6.0_f32 };
                    let avail = (ui.available_width()
                        - gap * (actions.len().saturating_sub(1) as f32))
                        .max(120.0);
                    let use_single_row = actions.len() <= 5 || avail >= 320.0;
                    let btn_w = |idx: usize| -> f32 {
                        if use_single_row {
                            (avail * (weights[idx] / total_w.max(0.01))).max(36.0)
                        } else {
                            match actions[idx] {
                                "speech" => 76.0,
                                "copy" | "edit" => 40.0,
                                _ => 58.0,
                            }
                        }
                    };
                    let mut render_one = |ui: &mut egui::Ui, idx: usize, action: &str| {
                        let w = btn_w(idx);
                        match action {
                            "dictionary" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::Dictionary,
                                    &dictionary_label,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    if offline_tx_active {
                                        quick_translate_word = Some(entry.word.clone());
                                    } else {
                                        dictionary_url_to_open = Some(
                                            dictionary_template
                                                .replace("{{word}}", &percent_encode(&entry.word)),
                                        );
                                    }
                                }
                            }
                            "speech" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::Speaker,
                                    &speech_title,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    speak_requested = true;
                                }
                            }
                            "youglish" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::YouGlish,
                                    &youglish_title,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    youglish_url_to_open = Some(format!(
                                        "https://youglish.com/pronounce/{}/{}",
                                        percent_encode(&entry.word),
                                        youglish_lang_name(&eff_lang)
                                    ));
                                }
                            }
                            "copy" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::Copy,
                                    &copy_label,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    copied_word_request = Some(entry.word.clone());
                                }
                            }
                            "edit" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::Edit,
                                    &edit_label,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    edit_requested = true;
                                }
                            }
                            "remove" => {
                                if panel_action_button(
                                    ui,
                                    &tokens,
                                    PanelActionIcon::Delete,
                                    &remove_word_label,
                                    w,
                                    compact_mode,
                                )
                                .clicked()
                                {
                                    delete_requested = true;
                                }
                            }
                            _ => {}
                        }
                    };
                    if use_single_row {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for (idx, action) in actions.iter().enumerate() {
                                render_one(ui, idx, action);
                            }
                        });
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                            for (idx, action) in actions.iter().enumerate() {
                                render_one(ui, idx, action);
                            }
                        });
                    }
                    ui.add_space(10.0);
                }
            };
        }
        for item in &panel_items {
            if !item.visible {
                continue;
            }
            match item.id.as_str() {
                "dictionary" | "speech" | "youglish" | "copy" | "edit" | "remove" => {
                    pending_actions.push(item.id.as_str());
                }
                "status" => {
                    flush_panel_actions!();
                    let btn_h = if compact_mode { 46.0 } else { 38.0 };
                    let status_col_width = ((ui.available_width() - 8.0) / 2.0).max(80.0);
                    egui::Grid::new("word-panel-status-grid")
                        .num_columns(2)
                        .spacing([8.0, 8.0])
                        .min_col_width(status_col_width)
                        .max_col_width(status_col_width)
                        .show(ui, |ui| {
                            for (index, (status, label)) in VocabStatus::all()
                                .iter()
                                .zip(status_labels.iter())
                                .enumerate()
                            {
                                let active = entry.status == *status;
                                let (status_color, active_soft, status_icon) = match status {
                                    VocabStatus::New => (
                                        tokens.amber,
                                        tokens.amber_soft,
                                        crate::svg_assets::UiIcon::Star,
                                    ),
                                    VocabStatus::Learning => (
                                        tokens.blue,
                                        tokens.blue_soft,
                                        crate::svg_assets::UiIcon::Pencil,
                                    ),
                                    VocabStatus::Known => (
                                        tokens.green,
                                        tokens.green_soft,
                                        crate::svg_assets::UiIcon::Check,
                                    ),
                                    VocabStatus::Ignored => (
                                        tokens.muted,
                                        tokens.panel_strong,
                                        crate::svg_assets::UiIcon::EyeOff,
                                    ),
                                };
                                let (fill, stroke_color, stroke_w, text_color) = if active {
                                    if tokens.glass {
                                        let [sr, sg, sb, _] = status_color.to_srgba_unmultiplied();
                                        (
                                            egui::Color32::from_rgba_unmultiplied(sr, sg, sb, 72),
                                            egui::Color32::from_rgba_unmultiplied(sr, sg, sb, 198),
                                            1.25,
                                            status_color,
                                        )
                                    } else {
                                        (
                                            active_soft,
                                            crate::app::blend_color(tokens.line, status_color, 0.45),
                                            1.2,
                                            status_color,
                                        )
                                    }
                                } else if tokens.glass {
                                    let s = crate::app::glass_control_stroke(&tokens, false, false);
                                    (
                                        crate::app::glass_control_fill(&tokens, false, false),
                                        s.color,
                                        s.width,
                                        tokens.ink,
                                    )
                                } else {
                                    (tokens.panel, tokens.line, 1.0, tokens.ink)
                                };
                                let resp = ui.add(
                                    egui::Button::new("")
                                        .fill(fill)
                                        .stroke(egui::Stroke::new(stroke_w, stroke_color))
                                        .corner_radius(egui::CornerRadius::same(
                                            if tokens.glass { 8 } else { 6 },
                                        ))
                                        .min_size(egui::vec2(status_col_width, btn_h)),
                                );
                                let font_sz = if compact_mode { 15.0 } else { 13.5 };
                                let font = if active {
                                    crate::app::heading_font(font_sz, &app.data.prefs.theme)
                                } else {
                                    crate::app::semibold_font(font_sz, &app.data.prefs.theme)
                                };
                                if compact_mode {
                                    let icon_sz = 15.0;
                                    let gap = 7.0;
                                    let galley = ui.painter().layout_no_wrap(
                                        label.clone(),
                                        font.clone(),
                                        text_color,
                                    );
                                    let total_w = icon_sz + gap + galley.size().x;
                                    let start_x = resp.rect.center().x - total_w * 0.5;
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        egui::pos2(start_x + icon_sz * 0.5, resp.rect.center().y),
                                        icon_sz,
                                        status_icon,
                                        if active { status_color } else { tokens.ink },
                                    );
                                    ui.painter().text(
                                        egui::pos2(start_x + icon_sz + gap, resp.rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        label.as_str(),
                                        font,
                                        text_color,
                                    );
                                } else {
                                    let galley = ui.painter().layout_no_wrap(
                                        label.clone(),
                                        font.clone(),
                                        text_color,
                                    );
                                    let lw = galley.size().x;
                                    let show_badge = 29.0 + lw + 28.0 <= resp.rect.width();
                                    let text_clip = egui::Rect::from_min_max(
                                        egui::pos2(resp.rect.left() + 26.0, resp.rect.top()),
                                        egui::pos2(
                                            if show_badge {
                                                resp.rect.right() - 28.0
                                            } else {
                                                resp.rect.right() - 6.0
                                            },
                                            resp.rect.bottom(),
                                        ),
                                    );
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        egui::pos2(resp.rect.left() + 15.0, resp.rect.center().y),
                                        14.0,
                                        status_icon,
                                        if active { status_color } else { tokens.muted },
                                    );
                                    let text_painter = ui.painter().with_clip_rect(text_clip);
                                    text_painter.text(
                                        egui::pos2(resp.rect.left() + 28.0, resp.rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        label.as_str(),
                                        font,
                                        text_color,
                                    );
                                    if show_badge {
                                        let br = egui::Rect::from_min_max(
                                            egui::pos2(
                                                resp.rect.right() - 25.0,
                                                resp.rect.center().y - 9.0,
                                            ),
                                            egui::pos2(
                                                resp.rect.right() - 7.0,
                                                resp.rect.center().y + 9.0,
                                            ),
                                        );
                                        ui.painter().rect_filled(
                                            br,
                                            egui::CornerRadius::same(4),
                                            if active {
                                                status_color.gamma_multiply(0.18)
                                            } else {
                                                tokens.ink.gamma_multiply(0.10)
                                            },
                                        );
                                        ui.painter().text(
                                            br.center(),
                                            egui::Align2::CENTER_CENTER,
                                            (index + 1).to_string(),
                                            egui::FontId::proportional(10.0),
                                            if active { status_color } else { tokens.muted },
                                        );
                                    }
                                }
                                if resp.clicked() {
                                    if srs::set_entry_status(entry, *status) != *status {
                                        status_sound = Some(*status);
                                    }
                                    do_save = true;
                                }
                                if index % 2 == 1 {
                                    ui.end_row();
                                }
                            }
                        });
                    ui.add_space(10.0);
                }
                "article" => {
                    flush_panel_actions!();
                    ui.label(
                        egui::RichText::new(&article_label)
                            .small()
                            .color(tokens.muted),
                    );
                    let article_response = ui.add(
                        egui::TextEdit::singleline(&mut entry.article)
                            .id(word_panel_edit_id(WordPanelField::Article))
                            .hint_text(article_placeholder.as_str())
                            .desired_width(ui.available_width()),
                    );
                    if article_response.changed() {
                        entry.updated_at = crate::model::now_iso();
                        panel_debounce_save = true;
                    }
                    if article_response.lost_focus() {
                        entry.updated_at = crate::model::now_iso();
                        do_save = true;
                    }
                    let quick_articles: &[&str] = match lang
                        .split(['-', '_'])
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "de" => &["der", "die", "das"],
                        "fr" => &["le", "la", "l'", "les"],
                        "es" => &["el", "la", "los", "las"],
                        "it" => &["il", "la", "lo", "l'"],
                        "pt" => &["o", "a", "os", "as"],
                        _ => &[],
                    };
                    if !quick_articles.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for &art in quick_articles {
                                let active = entry.article.trim().eq_ignore_ascii_case(art);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(art).small().color(if active {
                                                tokens.accent_ink
                                            } else {
                                                tokens.ink
                                            }),
                                        )
                                        .fill(if active {
                                            if tokens.glass {
                                                crate::app::glass_control_fill(&tokens, false, true)
                                            } else {
                                                tokens.accent
                                            }
                                        } else {
                                            crate::app::glass_control_fill(&tokens, false, false)
                                        })
                                        .stroke(crate::app::glass_control_stroke(
                                            &tokens, false, active,
                                        ))
                                        .corner_radius(egui::CornerRadius::same(10))
                                        .min_size(egui::vec2(0.0, 22.0)),
                                    )
                                    .clicked()
                                {
                                    entry.article = if active {
                                        String::new()
                                    } else {
                                        art.to_string()
                                    };
                                    entry.updated_at = crate::model::now_iso();
                                    do_save = true;
                                }
                            }
                        });
                    }
                    if let Some(SmartSuggestion::Article { article, word }) = &smart_suggestion {
                        let label = smart_article_button.replace("{article}", article);
                        let btn_text = if compact_mode {
                            label
                        } else {
                            format!("{label} (5)")
                        };
                        if ui.button(btn_text).clicked() {
                            article_suggestion_to_apply = Some((article.clone(), word.clone()));
                        }
                    }
                    ui.add_space(6.0);
                }
                "suggestion" => {
                    flush_panel_actions!();
                    // Separable-verb smart suggestion (the article
                    // kind lives in the article item, like production).
                    if let Some(SmartSuggestion::Separable { word }) = &smart_suggestion {
                        let btn_text = if compact_mode {
                            format!("Use suggested word '{word}'")
                        } else {
                            format!("Use suggested word '{word}' (5)")
                        };
                        if ui.button(btn_text).clicked() {
                            apply_suggestion_word = Some(word.clone());
                        }
                    }
                    ui.add_space(6.0);
                }
                "translation" => {
                    flush_panel_actions!();
                    // In-text review masking (production word-panel.ts
                    // renderInTextReview): review mode on + in-text-due
                    // + not yet revealed replaces the whole translation
                    // item with the prompt + Show answer button.
                    let review_due = is_in_text_review_due(entry);
                    let review_masked = in_review_mode_snapshot && review_due && !review_revealed;
                    if !review_masked {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(&translation_label)
                                    .font(crate::app::semibold_font(14.0, &app.data.prefs.theme))
                                    .color(tokens.muted),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if translate_loading_snapshot {
                                        ui.spinner();
                                    } else {
                                        // Quiet icon-only re-translate button prevents overlap with long
                                        // localized settings.autoTranslate strings (e.g. Polish/German/Russian).
                                        let tx_resp = ui
                                            .add(
                                                egui::Button::new("")
                                                    .fill(egui::Color32::TRANSPARENT)
                                                    .stroke(egui::Stroke::NONE)
                                                    .min_size(egui::vec2(28.0, 26.0)),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text(&auto_translate_label);
                                        crate::svg_assets::paint_icon_at(
                                            ui.ctx(),
                                            ui.painter(),
                                            tx_resp.rect.center(),
                                            14.5,
                                            crate::svg_assets::UiIcon::Reload,
                                            if tx_resp.hovered() {
                                                tokens.accent
                                            } else {
                                                tokens.muted
                                            },
                                        );
                                        if tx_resp.clicked() {
                                            translate_request_word = Some(entry.word.clone());
                                        }
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);
                    }
                    if review_masked {
                        if review_guesses_snapshot < IN_TEXT_REVIEW_PROMPT_COMPLETION_LIMIT {
                            ui.label(
                                egui::RichText::new(&in_text_prompt_label)
                                    .small()
                                    .color(tokens.muted),
                            );
                            ui.add_space(4.0);
                        }
                        let btn_resp = ui.add(
                            egui::Button::new("")
                                .fill(if tokens.glass {
                                    crate::app::glass_control_fill(&tokens, false, false)
                                } else {
                                    tokens.panel
                                })
                                .stroke(if tokens.glass {
                                    crate::app::glass_control_stroke(&tokens, false, false)
                                } else {
                                    egui::Stroke::new(1.0, tokens.line)
                                })
                                .corner_radius(egui::CornerRadius::same(
                                    if tokens.glass { 8 } else { 6 },
                                ))
                                .min_size(egui::vec2(ui.available_width(), 42.0)),
                        );
                        ui.painter().text(
                            if compact_mode {
                                btn_resp.rect.center()
                            } else {
                                egui::pos2(btn_resp.rect.center().x - 18.0, btn_resp.rect.center().y)
                            },
                            egui::Align2::CENTER_CENTER,
                            &show_answer_label,
                            crate::app::semibold_font(14.0, &app.data.prefs.theme),
                            tokens.ink,
                        );
                        if !compact_mode {
                            let br = egui::Rect::from_center_size(
                                egui::pos2(btn_resp.rect.right() - 28.0, btn_resp.rect.center().y),
                                egui::vec2(42.0, 20.0),
                            );
                            ui.painter().rect_filled(
                                br,
                                egui::CornerRadius::same(4),
                                tokens.ink.gamma_multiply(0.10),
                            );
                            ui.painter().text(
                                br.center(),
                                egui::Align2::CENTER_CENTER,
                                "Enter",
                                egui::FontId::proportional(10.0),
                                tokens.muted,
                            );
                        }
                        if btn_resp.clicked() {
                            reveal_requested = true;
                        }
                    } else if in_review_mode_snapshot
                        && review_due
                        && review_revealed
                        && !entry.translation.trim().is_empty()
                    {
                        ui.label(
                            egui::RichText::new(format!(
                                "{translation_label}: {}",
                                entry.translation
                            ))
                            .font(crate::app::heading_font(15.5, &app.data.prefs.theme))
                            .color(tokens.ink),
                        );
                    } else {
                        let before_translation = entry.translation.clone();
                        let tx_font_sz = if compact_mode { 15.5 } else { 15.0 };
                        let translation_response = egui::Frame::new()
                            .fill(crate::app::glass_input_fill(&tokens))
                            .stroke(if tokens.glass {
                                crate::app::glass_control_stroke(&tokens, false, false)
                            } else {
                                egui::Stroke::new(1.0, tokens.line)
                            })
                            .corner_radius(egui::CornerRadius::same(
                                if tokens.glass { 8 } else { 6 },
                            ))
                            .inner_margin(egui::Margin::symmetric(12, 10))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut entry.translation)
                                        .id(word_panel_edit_id(WordPanelField::Translation))
                                        .frame(egui::Frame::NONE)
                                        .font(crate::app::semibold_font(
                                            tx_font_sz,
                                            &app.data.prefs.theme,
                                        ))
                                        .text_color(tokens.ink)
                                        .hint_text(translation_placeholder.as_str())
                                        .desired_width(ui.available_width()),
                                )
                            })
                            .inner;
                        if translation_response.changed() && entry.translation != before_translation
                        {
                            let cleared_auto = entry.translation.trim().is_empty()
                                && !before_translation.trim().is_empty();
                            entry.translation_source.clear();
                            entry.translation_language.clear();
                            entry.translation_auto_rejected = cleared_auto;
                            entry.updated_at = crate::model::now_iso();
                            panel_debounce_save = true;
                        }
                        if translation_response.lost_focus() {
                            entry.updated_at = crate::model::now_iso();
                            do_save = true;
                        }
                        if focus_field == Some(WordPanelField::Translation) {
                            translation_response.request_focus();
                        }
                    }
                    if review_masked {
                    } else if review_completed {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(&in_text_recorded_label)
                                .small()
                                .color(tokens.muted),
                        );
                    } else if in_review_mode_snapshot && review_due && review_revealed {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(&in_text_rating_label)
                                .small()
                                .color(tokens.muted),
                        );
                        ui.add_space(4.0);
                        let gap = 5.0;
                        let col_w = ((ui.available_width() - 4.0 * gap) / 5.0).max(32.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for quality in 1..=5 {
                                let g_color = match quality {
                                    1 | 2 => tokens.red,
                                    3 => tokens.amber,
                                    _ => tokens.green,
                                };
                                let resp = ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(quality.to_string())
                                                .strong()
                                                .color(g_color),
                                        )
                                        .fill(g_color.gamma_multiply(0.18))
                                        .stroke(egui::Stroke::new(1.0, g_color.gamma_multiply(0.75)))
                                        .min_size(egui::vec2(col_w, 34.0)),
                                    )
                                    .on_hover_text(grade_labels[(quality - 1) as usize].clone());
                                if resp.clicked() {
                                    grade = Some(quality);
                                    grade_via_review = true;
                                }
                            }
                        });
                        ui.add_space(4.0);
                        ui.scope(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.5;
                            ui.spacing_mut().interact_size.y = 0.0;
                            let num_font =
                                crate::app::semibold_font(11.0, &app.data.prefs.theme);
                            let text_font = egui::FontId::proportional(11.0);
                            let wrap_w = ui.available_width().max(120.0);
                            for quality in 1..=5 {
                                let raw = &grade_labels[(quality - 1) as usize];
                                let meaning = raw
                                    .trim_start_matches(|c: char| {
                                        c.is_ascii_digit()
                                            || c.is_whitespace()
                                            || matches!(c, '—' | '–' | '-')
                                    })
                                    .trim();
                                let g_color = match quality {
                                    1 | 2 => tokens.red,
                                    3 => tokens.amber,
                                    _ => tokens.green,
                                };
                                let mut job = LayoutJob::default();
                                job.wrap.max_width = wrap_w;
                                job.append(
                                    &quality.to_string(),
                                    0.0,
                                    TextFormat {
                                        font_id: num_font.clone(),
                                        color: g_color,
                                        ..Default::default()
                                    },
                                );
                                job.append(
                                    &format!(" – {meaning}"),
                                    0.0,
                                    TextFormat {
                                        font_id: text_font.clone(),
                                        color: tokens.muted,
                                        ..Default::default()
                                    },
                                );
                                ui.add(egui::Label::new(job).wrap());
                            }
                        });
                    }
                    ui.add_space(6.0);
                }
                "note" => {
                    flush_panel_actions!();
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(&note_label)
                                .font(crate::app::semibold_font(13.5, &app.data.prefs.theme))
                                .color(tokens.muted),
                        );
                        if !compact_mode {
                            paint_keycap(ui, &tokens, "N");
                        }
                    });
                    let note_hint = format!("{}…", note_label);
                    let note_response = ui.add(
                        egui::TextEdit::multiline(&mut entry.note)
                            .id(word_panel_edit_id(WordPanelField::Note))
                            .desired_rows(3)
                            .desired_width(ui.available_width())
                            .hint_text(&note_hint),
                    );
                    if note_response.changed() {
                        entry.updated_at = crate::model::now_iso();
                        panel_debounce_save = true;
                    }
                    if note_response.lost_focus() {
                        entry.updated_at = crate::model::now_iso();
                        do_save = true;
                    }
                    if focus_field == Some(WordPanelField::Note) {
                        note_response.request_focus();
                    }
                    ui.add_space(6.0);
                }
                "image" => {
                    flush_panel_actions!();
                    if !entry.image_url.is_empty() {
                        let image_url = entry.image_url.clone();
                        crate::views::flashcards::show_word_image(ui, &image_url, 320.0);
                        if ui.button(&remove_image_label).clicked() {
                            entry.image_url = String::new();
                            entry.updated_at = crate::model::now_iso();
                            do_save = true;
                        }
                    } else if ui.button(&add_image_label).clicked() {
                        image_picker_request_word = Some(entry.word.clone());
                    }
                    ui.add_space(6.0);
                }
                "context" => {
                    flush_panel_actions!();
                    let primary_ctx = entry.primary_context().to_string();
                    if primary_ctx.is_empty() {
                        ui.label(
                            egui::RichText::new(&no_context_label)
                                .size(13.5)
                                .color(tokens.muted),
                        );
                    } else {
                        let ctx_font_sz = if compact_mode { 15.0 } else { 14.5 };
                        let quote_cr = egui::CornerRadius::same(if tokens.glass { 8 } else { 6 });
                        let quote_response = egui::Frame::new()
                            .fill(crate::app::glass_subpanel_fill(&tokens))
                            .stroke(if tokens.glass {
                                crate::app::glass_card_stroke(&tokens)
                            } else {
                                egui::Stroke::NONE
                            })
                            .corner_radius(quote_cr)
                            .inner_margin(egui::Margin {
                                left: 16,
                                right: 14,
                                top: 12,
                                bottom: 12,
                            })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    egui::RichText::new(&primary_ctx)
                                        .size(ctx_font_sz)
                                        .color(tokens.ink),
                                );
                                ui.add_space(10.0);
                                let ctx_icon_sz = if compact_mode || cfg!(target_os = "android") {
                                    egui::vec2(34.0, 34.0)
                                } else {
                                    egui::vec2(28.0, 28.0)
                                };
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                                    let btn_label = if ctx_tx_loading {
                                        translating_label.clone()
                                    } else {
                                        translate_context_label.clone()
                                    };
                                    let g_font = crate::app::semibold_font(
                                        13.5,
                                        &app.data.prefs.theme,
                                    );
                                    let g_tw = ui
                                        .painter()
                                        .layout_no_wrap(btn_label.clone(), g_font.clone(), tokens.ink)
                                        .size()
                                        .x;
                                    let ghost_resp = ui
                                        .add_enabled(
                                            !ctx_tx_loading,
                                            egui::Button::new("")
                                                .fill(egui::Color32::TRANSPARENT)
                                                .stroke(egui::Stroke::NONE)
                                                .min_size(egui::vec2(
                                                    g_tw + 26.0,
                                                    ctx_icon_sz.y,
                                                )),
                                        )
                                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                                    let g_color = if ghost_resp.hovered() {
                                        tokens.accent
                                    } else {
                                        tokens.ink
                                    };
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        egui::pos2(
                                            ghost_resp.rect.left() + 8.0,
                                            ghost_resp.rect.center().y,
                                        ),
                                        14.0,
                                        crate::svg_assets::UiIcon::Swap,
                                        g_color,
                                    );
                                    ui.painter().text(
                                        egui::pos2(
                                            ghost_resp.rect.left() + 22.0,
                                            ghost_resp.rect.center().y,
                                        ),
                                        egui::Align2::LEFT_CENTER,
                                        btn_label,
                                        g_font,
                                        g_color,
                                    );
                                    if ghost_resp.clicked() {
                                        ctx_tx_request = Some(primary_ctx.clone());
                                    }
                                    if ctx_tx_loading {
                                        ui.spinner();
                                    }
                                    let ctx_icon_btn = |ui: &mut egui::Ui,
                                                        icon: crate::svg_assets::UiIcon,
                                                        tip: &str|
                                     -> bool {
                                        let r = ui
                                            .add(
                                                egui::Button::new("")
                                                    .min_size(ctx_icon_sz)
                                                    .corner_radius(egui::CornerRadius::same(7))
                                                    .fill(crate::app::glass_control_fill(
                                                        &tokens, false, false,
                                                    ))
                                                    .stroke(crate::app::glass_control_stroke(
                                                        &tokens, false, false,
                                                    )),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text(tip);
                                        crate::svg_assets::paint_icon_at(
                                            ui.ctx(),
                                            ui.painter(),
                                            r.rect.center(),
                                            if compact_mode || cfg!(target_os = "android") {
                                                16.0
                                            } else {
                                                14.5
                                            },
                                            icon,
                                            if r.hovered() {
                                                tokens.accent
                                            } else {
                                                tokens.ink
                                            },
                                        );
                                        r.clicked()
                                    };
                                    if ctx_icon_btn(
                                        ui,
                                        crate::svg_assets::UiIcon::Speaker,
                                        &read_sentence_tip,
                                    ) {
                                        ctx_speak_request = Some(primary_ctx.clone());
                                    }
                                    if ctx_icon_btn(
                                        ui,
                                        crate::svg_assets::UiIcon::Copy,
                                        &copy_sentence_tip,
                                    ) {
                                        ctx_copy_request = Some(primary_ctx.clone());
                                    }
                                });
                                if let Some(tx) = &ctx_tx_text {
                                    ui.add_space(6.0);
                                    ui.separator();
                                    ui.add_space(6.0);
                                    let mut job = egui::text::LayoutJob::default();
                                    job.append(
                                        &format!("{context_translation_label} "),
                                        0.0,
                                        egui::TextFormat {
                                            font_id: crate::app::semibold_font(
                                                14.0,
                                                &app.data.prefs.theme,
                                            ),
                                            color: tokens.ink,
                                            ..Default::default()
                                        },
                                    );
                                    job.append(
                                        tx,
                                        0.0,
                                        egui::TextFormat {
                                            font_id: egui::FontId::proportional(14.0),
                                            color: tokens.ink,
                                            ..Default::default()
                                        },
                                    );
                                    ui.label(job);
                                } else if let Some(err) = &ctx_tx_err {
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new(err)
                                            .size(13.0)
                                            .color(tokens.red),
                                    );
                                }
                            });
                        let quote_rect = quote_response.response.rect;
                        let stripe_r = if tokens.glass { 8 } else { 6 };
                        ui.painter().rect_filled(
                            egui::Rect::from_min_max(
                                quote_rect.min,
                                egui::pos2(quote_rect.min.x + 4.0, quote_rect.max.y),
                            ),
                            egui::CornerRadius {
                                nw: stripe_r,
                                sw: stripe_r,
                                ne: 0,
                                se: 0,
                            },
                            tokens.green,
                        );
                    }
                    ui.add_space(8.0);
                }
                "ai" => {
                    flush_panel_actions!();
                    let has_ai_reply = ai_text_snapshot.is_some();
                    let btn_resp = ui
                        .add_enabled(
                            !ai_loading,
                            egui::Button::new("")
                                .fill(if tokens.glass {
                                    crate::app::glass_control_fill(&tokens, false, false)
                                } else {
                                    tokens.panel
                                })
                                .stroke(if tokens.glass {
                                    crate::app::glass_control_stroke(&tokens, false, false)
                                } else {
                                    egui::Stroke::new(1.0, tokens.line)
                                })
                                .corner_radius(egui::CornerRadius::same(
                                    if tokens.glass { 8 } else { 6 },
                                ))
                                .min_size(egui::vec2(
                                    ui.available_width(),
                                    if compact_mode { 42.0 } else { 36.0 },
                                )),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    let btn_resp = if has_ai_reply && !ai_loading {
                        btn_resp.on_hover_text(format!("{ai_regenerate_label} (Ctrl+E)"))
                    } else {
                        btn_resp
                    };
                    crate::svg_assets::paint_icon_at(
                        ui.ctx(),
                        ui.painter(),
                        egui::pos2(btn_resp.rect.left() + 18.0, btn_resp.rect.center().y),
                        15.0,
                        crate::svg_assets::UiIcon::Sparkles,
                        if ai_configured_snapshot { tokens.accent } else { tokens.muted },
                    );
                    let main_btn_text = if has_ai_reply && !ai_loading {
                        ai_regenerate_label.clone()
                    } else {
                        ai_explain_label.clone()
                    };
                    ui.painter().text(
                        egui::pos2(btn_resp.rect.left() + 33.0, btn_resp.rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        main_btn_text,
                        crate::app::semibold_font(13.5, &app.data.prefs.theme),
                        tokens.ink,
                    );
                    if !compact_mode {
                        let br = egui::Rect::from_center_size(
                            egui::pos2(btn_resp.rect.right() - 30.0, btn_resp.rect.center().y),
                            egui::vec2(46.0, 20.0),
                        );
                        ui.painter().rect_filled(
                            br,
                            egui::CornerRadius::same(4),
                            tokens.ink.gamma_multiply(0.10),
                        );
                        ui.painter().text(
                            br.center(),
                            egui::Align2::CENTER_CENTER,
                            "Ctrl+E",
                            egui::FontId::proportional(10.0),
                            tokens.muted,
                        );
                    }
                    if btn_resp.clicked() {
                        if has_ai_reply {
                            ai_force_regenerate = true;
                        }
                        ai_explain_request = Some((entry.word.clone(), entry.primary_context().to_string()));
                    }
                    if ai_loading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(&ai_asking_label);
                            if ui.small_button(&cancel_label).clicked() {
                                cancel_ai_clicked = true;
                            }
                        });
                    }
                    if let Some(ai_text) = &ai_text_snapshot {
                        ui.add_space(4.0);
                        render_simple_markdown(ui, ai_text, &tokens);
                        if !ai_loading {
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let regen_btn = ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(&ai_regenerate_label)
                                                .small()
                                                .color(tokens.ink),
                                        )
                                        .fill(crate::app::glass_control_fill(&tokens, false, false))
                                        .stroke(crate::app::glass_control_stroke(&tokens, false, false))
                                        .corner_radius(egui::CornerRadius::same(6))
                                        .min_size(egui::vec2(0.0, if compact_mode { 32.0 } else { 26.0 })),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text("Ctrl+E");
                                if regen_btn.clicked() {
                                    ai_force_regenerate = true;
                                    ai_explain_request = Some((
                                        entry.word.clone(),
                                        entry.primary_context().to_string(),
                                    ));
                                }
                                let reject_btn = ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(&ai_reject_label)
                                                .small()
                                                .color(tokens.red),
                                        )
                                        .fill(tokens.red.gamma_multiply(0.12))
                                        .stroke(egui::Stroke::new(
                                            1.0,
                                            tokens.red.gamma_multiply(0.55),
                                        ))
                                        .corner_radius(egui::CornerRadius::same(6))
                                        .min_size(egui::vec2(0.0, if compact_mode { 32.0 } else { 26.0 })),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                if reject_btn.clicked() {
                                    reject_ai_clicked = true;
                                }
                            });
                        }
                    }
                    ui.add_space(6.0);
                }
                _ => {}
            }
        }
        flush_panel_actions!();

        if ai_explain_pending || auto_ai {
            ai_explain_request = Some((entry.word.clone(), entry.primary_context().to_string()));
        }
    }

    if cancel_ai_clicked {
        app.reader.ai_receiver = None;
        app.reader.ai_loading = false;
        let msg = reader_tr(app, "reader.aiCancelled", "AI explanation cancelled.");
        app.set_status(msg);
    }
    if reject_ai_clicked {
        let dismissed = app.reader.ai_text.take();
        app.reader.ai_note_choice = None;
        app.reader.ai_receiver = None;
        app.reader.ai_loading = false;
        app.reader.ai_auto_triggered_for = Some(key.clone());
        let reply_lang = effective_translation_target(&app.data.prefs);
        let cache_key = ai_explanation_cache_key(
            &app.data.prefs,
            lang,
            &key,
            &reply_lang,
            &entry_context_snapshot,
        );
        if app.ui_state.ai_explanation_cache.remove(&cache_key).is_some() {
            app.store.save_ui_state(&app.ui_state);
        }
        if let Some(text) = dismissed.as_deref() {
            app.dismiss_ai_explanation_from_note(lang, &key, text);
        }
        let msg = reader_tr(app, "reader.aiRejected", "AI explanation dismissed.");
        app.set_status(msg);
    }
    if panel_debounce_save {
        app.reader.panel_save_due =
            Some(Instant::now() + std::time::Duration::from_millis(350));
    }
    if let Some(due) = app.reader.panel_save_due {
        let now = Instant::now();
        if now >= due {
            app.reader.panel_save_due = None;
            app.save();
        } else {
            ui.ctx().request_repaint_after(due.saturating_duration_since(now));
        }
    }
    if let Some(sentence) = ctx_tx_request {
        spawn_context_translate(app, lang, &key, &sentence);
        ui.ctx().request_repaint();
    }
    if let Some(sentence) = ctx_speak_request {
        let tts_lang = tts_lang_for_book(lang, &app.data.prefs);
        stop_tts(app);
        let tts_cfg = crate::tts::TtsConfig::from_prefs(&app.data.prefs);
        crate::tts::speak_word_with_config(sentence, tts_lang, tts_cfg);
    }
    if let Some(sentence) = ctx_copy_request {
        ui.ctx().copy_text(sentence.clone());
        app.set_status(format_copied_status(&sentence));
    }

    if reveal_requested {
        app.reader.review_revealed_for = Some(key.clone());
    }
    if let Some(quality) = grade {
        let profile = app
            .data
            .profiles
            .entry(lang.to_string())
            .or_insert_with(|| Profile::new(lang, lang));
        let mut applied = false;
        if let Some(entry) = profile.vocab.get_mut(&key) {
            srs::apply_review_with_status(entry, quality, &srs_algorithm);
            entry.updated_at = crate::model::now_iso();
            applied = true;
        }
        srs::record_review_day(profile);
        do_save = true;
        if applied && app.data.prefs.status_sounds_enabled {
            crate::tts::play_review_grade_sound(quality);
        }
        if grade_via_review {
            // Production parity: stay on the word in the recorded state
            // and count the guess toward the prompt limit (cap 3).
            app.reader.review_completed_for = Some(key.clone());
            app.data.prefs.in_text_review_completed_guesses =
                (app.data.prefs.in_text_review_completed_guesses.max(0) + 1)
                    .min(IN_TEXT_REVIEW_PROMPT_COMPLETION_LIMIT);
        }
    }
    if speak_requested {
        if let Some(current) = resolve_current_ordinal(app, word_positions, tokenized) {
            let (p_idx, t_idx) = word_positions[current];
            let headword = app
                .data
                .profiles
                .get(lang)
                .and_then(|p| p.vocab.get(&key))
                .map(|e| crate::views::flashcards::format_headword(&e.word, &e.article))
                .unwrap_or_else(|| tokenized[p_idx][t_idx].text.clone());
            let tts_lang = tts_lang_for_book(lang, &app.data.prefs);
            speak_single(app, headword, (current, current), p_idx, &tts_lang);
        }
    }
    if delete_requested {
        // Icon-row delete: same two-press flow as the `x` key.
        delete_selected_word(app, lang);
    }
    if let Some(word) = copied_word_request {
        // Copy action item (production `copySelectedWordToClipboard`).
        ui.ctx().copy_text(word.clone());
        app.set_status(format!("Copied: {word}"));
    }
    if let Some(url) = youglish_url_to_open {
        // YouGlish action item (same URL shape as the `y` key).
        open_url(&url);
    }
    if edit_requested {
        open_reader_edit_modal(app, lang, &key);
    }
    if let Some((word, context)) = ai_explain_request {
        if !app.data.prefs.ai_explanations_enabled || ai_endpoint.trim().is_empty() {
            let msg = app.t("reader.aiExplainNotConfigured");
            let msg = if msg == "reader.aiExplainNotConfigured" {
                "Configure AI explanations in Settings → AI explanations.".to_string()
            } else {
                msg
            };
            app.set_status(msg);
        } else if !app.reader.ai_loading {
            let reply_lang = effective_translation_target(&app.data.prefs);
            let cache_key =
                ai_explanation_cache_key(&app.data.prefs, lang, &key, &reply_lang, &context);
            if ai_force_regenerate {
                if app.ui_state.ai_explanation_cache.remove(&cache_key).is_some() {
                    app.store.save_ui_state(&app.ui_state);
                }
            } else if let Some(cached) = app.ui_state.ai_explanation_cache.get(&cache_key).cloned()
            {
                app.reader.ai_text = Some(cached);
                app.reader.ai_for_key = Some(key.clone());
                app.reader.ai_for_lang = Some(lang.to_string());
                return;
            }
            let model = if ai_model.trim().is_empty() {
                "gpt-4o-mini".to_string()
            } else {
                ai_model.clone()
            };
            let (system, prompt) = crate::model::build_ai_explanation_prompts(
                &app.data.prefs,
                &word,
                &context,
                &eff_lang,
                &reply_lang,
            );
            let vision_target: Option<(String, String, std::path::PathBuf, Option<std::path::PathBuf>)> = app
                .selected_text_id
                .as_deref()
                .and_then(|tid| app.data.text(tid))
                .and_then(|doc| {
                    let pdf_page = match app.reader.pdf_page_override.as_ref() {
                        Some((id, p)) if id == &doc.id => *p,
                        _ => page_of_position(&doc.content, app.reader.position_chars),
                    }
                    .max(1);
                    let page_idx = (pdf_page as usize).saturating_sub(1);
                    let ocr_page = doc.pdf_ocr_pages.get(page_idx)?;
                    if ocr_page.image_name.trim().is_empty() {
                        return None;
                    }
                    let native_dir = app.store.path().parent()?.to_path_buf();
                    let records_dir = app.store.records_dir().map(std::path::Path::to_path_buf);
                    Some((doc.id.clone(), ocr_page.image_name.clone(), native_dir, records_dir))
                });
            let (tx, rx) = mpsc::channel();
            app.reader.ai_receiver = Some(rx);
            app.reader.ai_loading = true;
            app.reader.ai_text = None;
            app.reader.ai_for_key = Some(key.clone());
            app.reader.ai_for_lang = Some(lang.to_string());
            std::thread::spawn(move || {
                let vision_data_url = vision_target.and_then(|(book_id, img_name, native_dir, records_dir)| {
                    let path = crate::store::book_image_path(&native_dir, &book_id, &img_name)
                        .filter(|p| p.is_file())
                        .or_else(|| {
                            records_dir.and_then(|rdir| {
                                let live_dir = crate::store::live_data_dir_from_records_dir(&rdir);
                                crate::store::book_image_path(&live_dir, &book_id, &img_name)
                                    .filter(|p| p.is_file())
                            })
                        })?;
                    let bytes = std::fs::read(&path).ok()?;
                    let img = image::load_from_memory(&bytes).ok()?;
                    let resized = if img.width() > 1024 || img.height() > 1024 {
                        img.resize(1024, 1024, image::imageops::FilterType::Triangle)
                    } else {
                        img
                    };
                    let mut jpeg = Vec::new();
                    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80);
                    enc.encode_image(&resized.to_rgb8()).ok()?;
                    Some(format!(
                        "data:image/jpeg;base64,{}",
                        crate::import_formats::base64_encode(&jpeg)
                    ))
                });
                crate::app::ai_explain_worker_with_image(
                    &ai_endpoint,
                    &model,
                    &ai_api_key,
                    &ai_effort,
                    &system,
                    &prompt,
                    vision_data_url.as_deref(),
                    &tx,
                );
            });
            ui.ctx().request_repaint();
        }
    }
    if let Some(word) = translate_request_word {
        // Manual Auto-translate button: overwrite any existing translation
        // (the show() poll applies the result marked by spawn_translate).
        spawn_translate(app, lang, &key, &word, true);
        ui.ctx().request_repaint();
    }
    if do_save {
        app.save();
        if let Some(status) = status_sound {
            if app.data.prefs.status_sounds_enabled {
                crate::tts::play_status_sound(status);
            }
        }
        if grade.is_some() {
            app.set_status("Review recorded.");
        } else {
            app.set_status("Word saved.");
        }
    }
    if let Some(suggested) = apply_suggestion_word {
        apply_separable_suggestion(
            app,
            lang,
            &suggested,
            &entry_context_snapshot,
            &entry_title_snapshot,
        );
    }
    if let Some((article, word)) = article_suggestion_to_apply {
        apply_article_suggestion(app, lang, &article, &word, &entry_context_snapshot);
    }
    if let Some(url) = dictionary_url_to_open {
        open_url(&url);
    }
    if let Some(word) = quick_translate_word {
        app.open_quick_translator(Some(word));
    }
    if let Some(word) = image_picker_request_word {
        open_reader_image_picker(app, ui.ctx(), lang, &word);
    }
    // AI-note Append/Replace/Cancel choice (production ai-note-append).
    let mut ai_note_pending = app.reader.ai_note_choice.clone();
    app.show_ai_note_choice_dialog(ui.ctx(), &mut ai_note_pending);
    app.reader.ai_note_choice = ai_note_pending;
}
