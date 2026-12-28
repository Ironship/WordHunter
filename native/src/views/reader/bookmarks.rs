//! Reader bookmarks modal, ribbon painting, and algorithm remapping.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn open_bookmarks_modal(
    app: &mut WordHunterApp,
    text_id: &str,
    lang: &str,
    content: &str,
    is_pdf_source: bool,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
) {
    let wpp = crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
    let pending = if let Some(ord) = app
        .reader
        .nav_ordinal
        .filter(|&o| o < word_positions.len())
    {
        let (p_idx, t_idx) = word_positions[ord];
        let tok = &tokenized[p_idx][t_idx];
        let offset = paragraph_char_offsets[p_idx] + tok.char_start;
        let page = if is_pdf_source {
            page_of_position(content, offset).max(1) as usize
        } else {
            ord / wpp + 1
        };
        let anchor_word = Some(tokenizer::vocabulary_word_key(&tok.text, lang));
        let anchor_before = tokenized[p_idx][..t_idx]
            .iter()
            .rev()
            .find(|t| t.kind == TokenKind::Word)
            .map(|t| tokenizer::vocabulary_word_key(&t.text, lang));
        let anchor_after = tokenized[p_idx][t_idx + 1..]
            .iter()
            .find(|t| t.kind == TokenKind::Word)
            .map(|t| tokenizer::vocabulary_word_key(&t.text, lang));
        PendingBookmarkPos {
            offset,
            word_index: Some(ord),
            page,
            anchor_word,
            anchor_before,
            anchor_after,
        }
    } else {
        let top_p = app
            .reader
            .last_scrolled_para
            .as_ref()
            .filter(|(id, _)| id == text_id)
            .map(|(_, p)| *p);
        let offset = top_p
            .and_then(|p| paragraph_char_offsets.get(p).copied())
            .unwrap_or(app.reader.position_chars);
        let ord = ordinal_for_char_offset(tokenized, paragraph_char_offsets, offset);
        let page = if is_pdf_source {
            page_of_position(content, offset).max(1) as usize
        } else if let Some(o) = ord {
            o / wpp + 1
        } else {
            app.reader.page.max(1)
        };
        PendingBookmarkPos {
            offset,
            word_index: ord,
            page,
            anchor_word: None,
            anchor_before: None,
            anchor_after: None,
        }
    };
    app.reader.bookmark_pending_pos = Some(pending);
    app.reader.bookmark_editing_id = None;
    app.reader.bookmark_draft_label.clear();
    app.reader.bookmark_draft_color = "amber".to_string();
    app.reader.bookmarks_modal_open = true;
}

/// Remap stored reader bookmarks onto word indices produced by `new_algo`,
/// matching saved `(anchor_word, anchor_before, anchor_after)` near `bm.offset`.
pub fn remap_reader_bookmarks_for_algorithm(data: &mut crate::model::AppData, new_algo: &str) {
    let text_ids_with_bms: Vec<String> = data
        .prefs
        .reader_bookmarks
        .iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(id, _)| id.clone())
        .collect();
    for tid in text_ids_with_bms {
        let Some((lang, content)) = data
            .text(&tid)
            .map(|d| (d.language.clone(), d.content.clone()))
        else {
            continue;
        };
        // Collect (word_lower, global_char_offset) using the target algorithm.
        let mut words: Vec<(String, usize)> = Vec::new();
        let mut char_cursor = 0usize;
        for para in content.split('\n') {
            let stripped = tokenizer::strip_format_markers(para);
            let mut plain_pos = 0usize;
            let para_chars = para.chars().count();
            tokenizer::for_each_token(&stripped.plain, &lang, Some(new_algo), |kind, tok| {
                let display_len = if kind == TokenKind::Image {
                    tok.chars().count() + 6
                } else {
                    tok.chars().count()
                };
                if kind == TokenKind::Word {
                    let orig_start = stripped
                        .char_map
                        .get(plain_pos)
                        .copied()
                        .unwrap_or(para_chars);
                    words.push((tok.to_lowercase(), char_cursor + orig_start));
                }
                plain_pos += display_len;
            });
            char_cursor += para_chars + 1;
        }
        let Some(list) = data.prefs.reader_bookmarks.get_mut(&tid) else {
            continue;
        };
        for bm in list.iter_mut() {
            if words.is_empty() {
                bm.word_index = None;
                bm.word_algorithm = Some(new_algo.to_string());
                continue;
            }
            let target_word = bm.anchor_word.as_deref().unwrap_or("").trim().to_lowercase();
            let target_before = bm.anchor_before.as_deref().unwrap_or("").trim().to_lowercase();
            let target_after = bm.anchor_after.as_deref().unwrap_or("").trim().to_lowercase();
            let best = if !target_word.is_empty() {
                let mut best_entry: Option<(i32, usize, usize)> = None; // (score, dist, ord)
                for (ord, (w, off)) in words.iter().enumerate() {
                    if w != &target_word {
                        continue;
                    }
                    let dist = off.abs_diff(bm.offset);
                    let mut score = if dist <= 400 { 1 } else { 0 };
                    if !target_before.is_empty()
                        && ord > 0
                        && words[ord - 1].0 == target_before
                    {
                        score += 2;
                    }
                    if !target_after.is_empty()
                        && ord + 1 < words.len()
                        && words[ord + 1].0 == target_after
                    {
                        score += 2;
                    }
                    let better = match best_entry {
                        None => true,
                        Some((bs, bd, _)) => score > bs || (score == bs && dist < bd),
                    };
                    if better {
                        best_entry = Some((score, dist, ord));
                    }
                }
                best_entry.map(|(_, _, ord)| ord)
            } else {
                None
            };
            let chosen = best.unwrap_or_else(|| {
                let idx = words.partition_point(|&(_, off)| off < bm.offset);
                if idx < words.len() {
                    idx
                } else {
                    words.len() - 1
                }
            });
            bm.word_index = Some(chosen);
            bm.offset = words[chosen].1;
            bm.word_algorithm = Some(new_algo.to_string());
        }
    }
}

/// Non-mutating jump to a bookmark (restores page/scroll/highlight without
/// creating a vocab entry or firing auto-TTS/auto-translate).
#[allow(clippy::too_many_arguments)]
pub(super) fn jump_to_bookmark(
    app: &mut WordHunterApp,
    text_id: &str,
    content: &str,
    is_pdf_source: bool,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
    bm: &BookmarkItem,
) {
    if is_pdf_source {
        app.reader.pdf_page_override =
            Some((text_id.to_string(), page_of_position(content, bm.offset).max(1)));
    }
    let algo_matches =
        bm.word_algorithm.as_deref() == Some(app.data.prefs.word_detection_algorithm.as_str());
    let ord = bm
        .word_index
        .filter(|&o| algo_matches && o < word_positions.len())
        .or_else(|| ordinal_for_char_offset(tokenized, paragraph_char_offsets, bm.offset));
    app.reader.phrase_anchor = None;
    app.reader.transient_range = None;
    app.reader.arrival_pulse = Some((bm.offset, Instant::now()));
    if let Some(ordinal) = ord {
        let wpp =
            crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
        app.reader.page = (ordinal / wpp + 1).max(1);
        app.reader.page_text_id = Some(text_id.to_string());
        app.reader.page_wpp = wpp as i64;
        let (p_idx, t_idx) = word_positions[ordinal];
        app.reader.nav_ordinal = Some(ordinal);
        app.reader.nav_scroll_para = Some(p_idx);
        let pos = paragraph_char_offsets[p_idx] + tokenized[p_idx][t_idx].char_start;
        app.reader.position_chars = pos;
        app.data.update_text_position(text_id, pos);
    } else {
        app.reader.position_chars = bm.offset;
        if let Some(p_idx) = paragraph_char_offsets.iter().rposition(|&s| s <= bm.offset) {
            app.reader.nav_scroll_para = Some(p_idx);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_bookmarks_modal(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    text_id: &str,
    content: &str,
    is_pdf_source: bool,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
) {
    if !app.reader.bookmarks_modal_open {
        return;
    }
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let title = {
        let t = app.t("reader.bookmarksTitle");
        if t == "reader.bookmarksTitle" {
            "Bookmarks in this book".to_string()
        } else {
            t
        }
    };
    let mut items_snapshot: Vec<BookmarkItem> = app
        .data
        .prefs
        .reader_bookmarks
        .get(text_id)
        .cloned()
        .unwrap_or_default();
    let wpp = crate::model::effective_words_per_page(app.data.prefs.words_per_page).max(1) as usize;
    items_snapshot.sort_by_key(|bm| {
        let page = if is_pdf_source {
            page_of_position(content, bm.offset).max(1) as usize
        } else if let Some(o) = bm.word_index {
            o / wpp + 1
        } else {
            bm.page.max(1)
        };
        (page, bm.word_index.unwrap_or(usize::MAX), bm.offset)
    });

    let mut open = true;
    let mut submit = false;
    let mut cancel_edit = false;
    let mut edit_item: Option<BookmarkItem> = None;
    let mut delete_id: Option<String> = None;
    let mut jump_item: Option<BookmarkItem> = None;

    let colors: [(&str, String); 5] = [
        ("amber", reader_tr(app, "reader.bookmarkColorAmber", "Amber")),
        ("red", reader_tr(app, "reader.bookmarkColorRed", "Red")),
        ("green", reader_tr(app, "reader.bookmarkColorGreen", "Green")),
        ("blue", reader_tr(app, "reader.bookmarkColorBlue", "Blue")),
        ("purple", reader_tr(app, "reader.bookmarkColorPurple", "Purple")),
    ];

    let safe_bm = app.modal_safe_rect(ui.ctx());
    let modal_w = (safe_bm.width() - 24.0).clamp(240.0, 460.0);
    let list_max_h = (safe_bm.height() - 180.0).clamp(110.0, 300.0);
    if let Some(resp) = egui::Window::new(title)
        .id(egui::Id::unique("reader-bookmarks-modal"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, app.modal_center_offset(ui.ctx()))
        .default_width(modal_w + 20.0)
        .show(ui.ctx(), |ui| {
            ui.set_width(modal_w);
            let editing = app.reader.bookmark_editing_id.is_some();
            let bm_page_hint_tmpl = reader_tr(app, "reader.bookmarkPageNum", "Page {page}");
            let draft_hint = if let Some(pos) = &app.reader.bookmark_pending_pos {
                format!(
                    "{} — {}",
                    reader_tr(app, "reader.bookmarkPlaceholder", "Label (optional)"),
                    bm_page_hint_tmpl.replace("{page}", &pos.page.to_string()),
                )
            } else {
                reader_tr(app, "reader.bookmarkPlaceholder", "Label (optional)")
            };
            ui.horizontal(|ui| {
                let edit_resp = ui.add(
                    egui::TextEdit::singleline(&mut app.reader.bookmark_draft_label)
                        .id(egui::Id::unique("reader-bookmark-label-input"))
                        .char_limit(160)
                        .hint_text(draft_hint)
                        .desired_width(ui.available_width()),
                );
                if std::mem::take(&mut app.reader.bookmark_focus_pending) {
                    edit_resp.request_focus();
                }
                if edit_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for (cname, clabel) in &colors {
                    let color = bookmark_dot_color(&tokens, cname);
                    let selected = clean_bookmark_color(&app.reader.bookmark_draft_color) == *cname;
                    let (rect, resp) =
                        ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
                    let resp = resp
                        .on_hover_text(clabel.as_str())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if selected {
                        ui.painter().circle_stroke(
                            rect.center(),
                            11.5,
                            egui::Stroke::new(2.0, tokens.ink),
                        );
                    }
                    ui.painter().circle_filled(rect.center(), 8.5, color);
                    if resp.clicked() {
                        app.reader.bookmark_draft_color = (*cname).to_string();
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let btn_label = if editing {
                        reader_tr(app, "editBook.save", "Save")
                    } else {
                        reader_tr(app, "reader.bookmarkAddHere", "Add here")
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(&btn_label).color(tokens.accent_ink),
                            )
                            .fill(tokens.accent),
                        )
                        .clicked()
                    {
                        submit = true;
                    }
                    if editing
                        && ui
                            .button(reader_tr(app, "editBook.cancel", "Cancel"))
                            .clicked()
                    {
                        cancel_edit = true;
                    }
                });
            });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            if items_snapshot.is_empty() {
                ui.label(
                    egui::RichText::new(reader_tr(
                        app,
                        "reader.bookmarksEmptyHint",
                        "No bookmarks in this book yet. Enter a label above and click Add here.",
                    ))
                    .small()
                    .color(tokens.muted),
                );
            } else {
                let bm_jump_tmpl =
                    reader_tr(app, "reader.bookmarkJumpToPage", "Jump to page {page}");
                let bm_delete_tip = reader_tr(app, "reader.bookmarkDelete", "Delete bookmark");
                let bm_edit_tip = reader_tr(app, "reader.bookmarkEdit", "Edit bookmark");
                let bm_page_tmpl = reader_tr(app, "reader.bookmarkPageNum", "Page {page}");
                egui::ScrollArea::vertical()
                    .id_salt("bookmarks-modal-list")
                    .max_height(list_max_h)
                    .show(ui, |ui| {
                        for bm in &items_snapshot {
                            let page = if is_pdf_source {
                                page_of_position(content, bm.offset).max(1) as usize
                            } else if let Some(o) = bm.word_index {
                                o / wpp + 1
                            } else {
                                bm.page.max(1)
                            };
                            let display_label = if bm.label.trim().is_empty() {
                                bookmark_snippet(content, bm.offset)
                            } else {
                                bm.label.trim().to_string()
                            };
                            let dot_color = bookmark_dot_color(&tokens, &bm.color);
                            egui::Frame::new()
                                .fill(tokens.panel_strong)
                                .stroke(egui::Stroke::new(1.0, tokens.line))
                                .corner_radius(egui::CornerRadius::same(6))
                                .inner_margin(egui::Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let (drect, _) = ui.allocate_exact_size(
                                            egui::vec2(12.0, 12.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(drect.center(), 5.0, dot_color);
                                        let label_resp = ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(&display_label)
                                                        .strong()
                                                        .color(tokens.ink),
                                                )
                                                .fill(egui::Color32::TRANSPARENT)
                                                .stroke(egui::Stroke::NONE),
                                            )
                                            .on_hover_text(
                                                bm_jump_tmpl.replace("{page}", &page.to_string()),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                                        if label_resp.clicked() {
                                            jump_item = Some(bm.clone());
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .small_button("×")
                                                    .on_hover_text(&bm_delete_tip)
                                                    .clicked()
                                                {
                                                    delete_id = Some(bm.id.clone());
                                                }
                                                let edit_btn = ui
                                                    .add(
                                                        egui::Button::new("")
                                                            .fill(egui::Color32::TRANSPARENT)
                                                            .stroke(egui::Stroke::NONE)
                                                            .min_size(egui::vec2(24.0, 24.0)),
                                                    )
                                                    .on_hover_text(&bm_edit_tip);
                                                crate::svg_assets::paint_icon_at(
                                                    ui.ctx(),
                                                    ui.painter(),
                                                    edit_btn.rect.center(),
                                                    13.0,
                                                    crate::svg_assets::UiIcon::Edit,
                                                    tokens.muted,
                                                );
                                                if edit_btn.clicked() {
                                                    edit_item = Some(bm.clone());
                                                }
                                                ui.label(
                                                    egui::RichText::new(
                                                        bm_page_tmpl
                                                            .replace("{page}", &page.to_string()),
                                                    )
                                                    .small()
                                                    .color(tokens.muted),
                                                );
                                            },
                                        );
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    });
            }
        })
    {
        crate::app::bring_modal_to_front(ui.ctx(), resp.response.layer_id);
    }

    if cancel_edit {
        app.reader.bookmark_editing_id = None;
        app.reader.bookmark_draft_label.clear();
        app.reader.bookmark_draft_color = "amber".to_string();
    } else if let Some(bm) = edit_item {
        app.reader.bookmark_editing_id = Some(bm.id);
        app.reader.bookmark_draft_label = bm.label;
        app.reader.bookmark_draft_color = clean_bookmark_color(&bm.color).to_string();
        app.reader.bookmark_focus_pending = true;
    } else if let Some(id) = delete_id {
        let now_empty = match app.data.prefs.reader_bookmarks.get_mut(text_id) {
            Some(items) => {
                items.retain(|b| b.id != id);
                items.is_empty()
            }
            None => false,
        };
        if now_empty {
            app.data.prefs.reader_bookmarks.remove(text_id);
        }
        if app.reader.bookmark_editing_id.as_deref() == Some(id.as_str()) {
            app.reader.bookmark_editing_id = None;
            app.reader.bookmark_draft_label.clear();
        }
        app.save();
        app.set_status("Bookmark deleted.");
    } else if submit {
        let label = clean_bookmark_label(&app.reader.bookmark_draft_label);
        let color = clean_bookmark_color(&app.reader.bookmark_draft_color).to_string();
        if let Some(editing_id) = app.reader.bookmark_editing_id.take() {
            if let Some(item) = app
                .data
                .prefs
                .reader_bookmarks
                .get_mut(text_id)
                .and_then(|list| list.iter_mut().find(|b| b.id == editing_id))
            {
                item.label = label;
                item.color = color;
            }
            app.reader.bookmark_draft_label.clear();
            app.reader.bookmark_draft_color = "amber".to_string();
            app.save();
            app.set_status("Bookmark updated.");
        } else if let Some(pos) = app.reader.bookmark_pending_pos.clone() {
            let list = app
                .data
                .prefs
                .reader_bookmarks
                .entry(text_id.to_string())
                .or_default();
            if list.len() >= 200 {
                app.set_status("Bookmark limit (200) reached for this text.");
            } else {
                let mut item = BookmarkItem::new(pos.offset);
                item.label = label;
                item.color = color;
                item.page = pos.page.max(1);
                item.word_index = pos.word_index;
                item.anchor_word = pos.anchor_word;
                item.anchor_before = pos.anchor_before;
                item.anchor_after = pos.anchor_after;
                item.word_algorithm = Some(app.data.prefs.word_detection_algorithm.clone());
                item.created_at = crate::model::now_iso();
                list.push(item);
                list.sort_by_key(|b| (b.page, b.word_index.unwrap_or(usize::MAX), b.offset));
                app.reader.bookmark_draft_label.clear();
                app.reader.bookmark_draft_color = "amber".to_string();
                app.save();
                app.set_status("Bookmark added.");
            }
        }
    } else if let Some(bm) = jump_item {
        jump_to_bookmark(
            app,
            text_id,
            content,
            is_pdf_source,
            word_positions,
            tokenized,
            paragraph_char_offsets,
            &bm,
        );
        app.reader.bookmarks_modal_open = false;
    } else if !open {
        app.reader.bookmarks_modal_open = false;
        app.reader.bookmark_editing_id = None;
    }
}

/// Paint a notched bookmark ribbon above a token or OCR box top-right
/// corner (production `.reader-inline-bookmark::before`).
pub(super) fn paint_bookmark_ribbon(
    painter: &egui::Painter,
    x_right: f32,
    y_top: f32,
    scale: f32,
    color: egui::Color32,
) {
    let rx1 = x_right + 0.16 * scale;
    let rx0 = rx1 - 0.48 * scale;
    let ry0 = y_top - 0.72 * scale;
    let ry1 = ry0 + 0.76 * scale;
    let notch_y = ry0 + 0.74 * 0.76 * scale;
    painter.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(rx0, ry0),
            egui::pos2(rx1, ry0),
            egui::pos2(rx1, ry1),
            egui::pos2((rx0 + rx1) / 2.0, notch_y),
            egui::pos2(rx0, ry1),
        ],
        color,
        egui::Stroke::NONE,
    ));
}

/// Menu color-dot paint for a stored bookmark color name. Production
/// maps the names to theme CSS vars (`--amber` etc.); the native
/// `ThemeTokens` cover amber/red/green/blue but have no purple token
/// (`app.rs` is out of scope this round), so purple uses a fixed
/// mid-purple constant. Unknown/empty names clean to amber.
pub(super) fn bookmark_dot_color(tokens: &crate::app::ThemeTokens, color: &str) -> egui::Color32 {
    match clean_bookmark_color(color) {
        "red" => tokens.red,
        "green" => tokens.green,
        "blue" => tokens.blue,
        "purple" => egui::Color32::from_rgb(0x9b, 0x7e, 0xd8),
        _ => tokens.amber,
    }
}

/// One-line bookmark menu label: the text around `offset` (±20 chars),
/// whitespace collapsed, ellipsized where truncated.
pub(super) fn bookmark_snippet(content: &str, offset: usize) -> String {
    if content.is_empty() {
        return "(empty text)".to_string();
    }
    let start = offset.saturating_sub(20);
    let mut chars_iter = content.chars().skip(start);
    let mut buf = String::with_capacity(64);
    let mut taken = 0usize;
    while taken < 41 {
        let Some(ch) = chars_iter.next() else {
            break;
        };
        buf.push(ch);
        taken += 1;
    }
    let has_more = chars_iter.next().is_some();
    if buf.is_empty() {
        return "(bookmark)".to_string();
    }
    let collapsed = buf.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "(bookmark)".to_string();
    }
    let mut snippet = if start > 0 {
        format!("…{collapsed}")
    } else {
        collapsed
    };
    if has_more {
        snippet.push('…');
    }
    snippet
}
