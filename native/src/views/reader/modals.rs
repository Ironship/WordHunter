//! Reader modal dialogs (edit word, delete confirm, image picker) and Pocket options sheet.

use super::*;

pub(super) fn open_reader_edit_modal(app: &mut WordHunterApp, lang: &str, key: &str) {
    let Some(entry) = app.data.profiles.get(lang).and_then(|p| p.vocab.get(key)) else {
        return;
    };
    app.reader.edit_modal_key = key.to_string();
    app.reader.edit_modal_lang = lang.to_string();
    app.reader.edit_modal_word = entry.word.clone();
    app.reader.edit_modal_article = entry.article.clone();
    app.reader.edit_modal_status = entry.status;
    app.reader.edit_modal_translation = entry.translation.clone();
    app.reader.edit_modal_example = entry.primary_context().to_string();
    app.reader.edit_modal_note = entry.note.clone();
    app.reader.edit_modal_open = true;
}

pub(super) fn show_reader_edit_word_modal(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    if !app.reader.edit_modal_open {
        return;
    }
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let title = app.t("vocab.editWordHeading");
    let title = if title == "vocab.editWordHeading" {
        "Edit word".to_string()
    } else {
        title
    };
    let status_labels = [
        app.t("vocab.statusNew"),
        app.t("vocab.statusLearning"),
        app.t("vocab.statusKnown"),
        app.t("vocab.statusIgnored"),
    ];
    let mut open = true;
    let mut save_clicked = false;
    let mut cancel_clicked = false;
    let safe = app.modal_safe_rect(ui.ctx());
    let edit_modal_w = (safe.width() - 32.0).clamp(240.0, 420.0);
    let edit_modal_max_h = (safe.height() - 100.0).max(160.0);
    let word_lbl = app.t("vocab.addWordLabel");
    let article_lbl = reader_tr(app, "reader.articleLabel", "Article");
    let status_lbl = app.t("vocab.status");
    let translation_lbl = app.t("vocab.thTranslation");
    let example_lbl = app.t("vocab.thExample");
    let note_lbl = reader_tr(app, "reader.noteLabel", "Note");
    let save_lbl = reader_tr(app, "editBook.save", "Save");
    let cancel_lbl = reader_tr(app, "editBook.cancel", "Cancel");
    if let Some(resp) = egui::Window::new(title)
        .id(egui::Id::unique("reader-edit-word-modal"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, app.modal_center_offset(ui.ctx()))
        .default_width(edit_modal_w + 20.0)
        .show(ui.ctx(), |ui| {
            ui.set_width(edit_modal_w);
            egui::ScrollArea::vertical()
                .id_salt("reader-edit-word-scroll")
                .max_height(edit_modal_max_h)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(&word_lbl).small().color(tokens.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut app.reader.edit_modal_word)
                            .id(egui::Id::unique("reader-edit-modal-word"))
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(&article_lbl).small().color(tokens.muted));
                            ui.add(
                                egui::TextEdit::singleline(&mut app.reader.edit_modal_article)
                                    .id(egui::Id::unique("reader-edit-modal-article"))
                                    .desired_width(120.0),
                            );
                        });
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(&status_lbl).small().color(tokens.muted));
                            let cur_idx = VocabStatus::all()
                                .iter()
                                .position(|s| *s == app.reader.edit_modal_status)
                                .unwrap_or(0);
                            egui::ComboBox::from_id_salt("reader-edit-word-status")
                                .selected_text(status_labels[cur_idx].clone())
                                .show_ui(ui, |ui| {
                                    for (st, label) in
                                        VocabStatus::all().iter().zip(status_labels.iter())
                                    {
                                        ui.selectable_value(
                                            &mut app.reader.edit_modal_status,
                                            *st,
                                            label,
                                        );
                                    }
                                });
                        });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(&translation_lbl)
                            .small()
                            .color(tokens.muted),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut app.reader.edit_modal_translation)
                            .id(egui::Id::unique("reader-edit-modal-translation"))
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(&example_lbl)
                            .small()
                            .color(tokens.muted),
                    );
                    ui.add(
                        egui::TextEdit::multiline(&mut app.reader.edit_modal_example)
                            .id(egui::Id::unique("reader-edit-modal-example"))
                            .desired_rows(2)
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(&note_lbl).small().color(tokens.muted));
                    ui.add(
                        egui::TextEdit::multiline(&mut app.reader.edit_modal_note)
                            .id(egui::Id::unique("reader-edit-modal-note"))
                            .desired_rows(3)
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(&save_lbl).color(tokens.accent_ink),
                                )
                                .fill(tokens.accent),
                            )
                            .clicked()
                        {
                            save_clicked = true;
                        }
                        if ui.button(&cancel_lbl).clicked() {
                            cancel_clicked = true;
                        }
                    });
                    crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
                });
        })
    {
        crate::app::bring_modal_to_front(ui.ctx(), resp.response.layer_id);
    }
    if save_clicked {
        let old_key = app.reader.edit_modal_key.clone();
        let lang = app.reader.edit_modal_lang.clone();
        let new_word = app.reader.edit_modal_word.trim().to_string();
        let new_key = tokenizer::vocabulary_word_key(&new_word, &lang);
        if new_word.is_empty() || new_key.is_empty() {
            let msg = app.t("vocab.wordRequired");
            app.set_status(msg);
            return;
        }
        let mut rename_conflict = false;
        if let Some(profile) = app.data.profiles.get_mut(&lang) {
            if new_key != old_key && profile.vocab.contains_key(&new_key) {
                rename_conflict = true;
            } else if let Some(mut entry) = profile.vocab.remove(&old_key) {
                entry.word = new_word.clone();
                entry.article = app.reader.edit_modal_article.trim().to_string();
                srs::set_entry_status(&mut entry, app.reader.edit_modal_status);
                let new_tx = app.reader.edit_modal_translation.trim().to_string();
                if new_tx != entry.translation {
                    entry.translation_auto_rejected =
                        new_tx.is_empty() && !entry.translation.trim().is_empty();
                    entry.translation_source.clear();
                    entry.translation_language.clear();
                    entry.translation = new_tx;
                }
                entry.set_primary_example(app.reader.edit_modal_example.clone());
                entry.note = app.reader.edit_modal_note.clone();
                entry.updated_at = crate::model::now_iso();
                profile.vocab.insert(new_key.clone(), entry);
                if app.selected_word_key.as_deref() == Some(old_key.as_str()) {
                    app.selected_word_key = Some(new_key);
                }
            }
        }
        if rename_conflict {
            let msg = app.t("vocab.wordExists");
            app.set_status(msg);
            return;
        }
        app.reader.edit_modal_open = false;
        app.save();
        let msg = reader_tr(app, "vocab.wordSaved", "Word updated.");
        app.set_status(msg);
    } else if cancel_clicked || !open {
        app.reader.edit_modal_open = false;
    }
}

pub(super) fn show_reader_delete_confirm_modal(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    text_id: &str,
    title: &str,
    lang: &str,
    paragraphs: &[&str],
    paragraph_char_offsets: &[usize],
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
) {
    if !app.reader.delete_confirm_open {
        return;
    }
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let mut open = true;
    let mut confirm = false;
    let mut cancel = false;
    let safe_del = app.modal_safe_rect(ui.ctx());
    let del_modal_w = (safe_del.width() - 32.0).clamp(240.0, 360.0);
    let del_title = reader_tr(app, "reader.deleteWordTitle", "Delete word?");
    let del_body = reader_tr(
        app,
        "reader.deleteWordBody",
        "Remove “{word}” from your vocabulary? Translation, note, examples, and review progress will be lost.",
    )
    .replace("{word}", &app.reader.delete_confirm_word);
    let del_btn = reader_tr(app, "vocab.btnDelete", "Delete");
    let cancel_btn = reader_tr(app, "editBook.cancel", "Cancel");
    if let Some(resp) = egui::Window::new(&del_title)
        .id(egui::Id::unique("reader-delete-word-modal"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, app.modal_center_offset(ui.ctx()))
        .default_width(del_modal_w + 20.0)
        .show(ui.ctx(), |ui| {
            ui.set_width(del_modal_w);
            ui.label(&del_body);
            ui.add_space(10.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(&del_btn).color(egui::Color32::WHITE),
                        )
                        .fill(tokens.red),
                    )
                    .clicked()
                {
                    confirm = true;
                }
                if ui.button(&cancel_btn).clicked() {
                    cancel = true;
                }
            });
        })
    {
        crate::app::bring_modal_to_front(ui.ctx(), resp.response.layer_id);
    }
    if confirm {
        let del_key = app.reader.delete_confirm_key.clone();
        let del_lang = app.reader.delete_confirm_lang.clone();
        app.reader.delete_confirm_open = false;
        let next_ord = app
            .reader
            .nav_ordinal
            .map(|o| (o + 1).min(word_positions.len().saturating_sub(1)));
        if let Some(profile) = app.data.profiles.get_mut(&del_lang) {
            profile.vocab.remove(&del_key);
        }
        app.reader.pending_delete_key = None;
        app.reader.phrase_anchor = None;
        app.selected_word_key = None;
        app.save();
        let removed_msg = app.t("toast.wordRemoved");
        app.set_status(removed_msg);
        if let Some(ord) = next_ord {
            if ord < word_positions.len() {
                focus_ordinal(
                    app,
                    text_id,
                    title,
                    lang,
                    paragraphs,
                    paragraph_char_offsets,
                    word_positions,
                    tokenized,
                    ord,
                    false,
                );
            }
        }
    } else if cancel || !open {
        app.reader.delete_confirm_open = false;
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_pocket_options_sheet(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    text_id: &str,
    content: &str,
    is_pdf_source: bool,
    pdf_has_image_source: bool,
    continuous_mode: bool,
    current_page: usize,
    total_pages: usize,
    word_positions: &[(usize, usize)],
    tokenized: &[Vec<TokenInfo>],
    paragraph_char_offsets: &[usize],
) {
    if !app.compact_layout {
        app.reader.pocket_options_open = false;
        return;
    }
    if !app.reader.pocket_options_open {
        return;
    }
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let content_rect = ui.ctx().content_rect();
    let safe = app.modal_safe_rect(ui.ctx());
    let sheet_w = (safe.width() - 16.0).clamp(260.0, 460.0);
    let sheet_max_h = (safe.height() - 16.0).max(160.0);
    let mut close_requested = false;
    let mut goto_page: Option<u32> = None;
    let mut close_after_jump = false;
    let mut open_translator = false;
    let mut open_find = false;
    let mut toggle_pdf_view = false;
    let mut open_regen_ocr = false;

    // Dimmed click-outside scrim — stop above `android-ime-bar` when visible so
    // the foreground scrim never steals clicks from Paste / Copy / Done buttons.
    let ime_bot = app.safe_insets.4.max(0.0);
    let ime_bar_top = content_rect.max.y - ime_bot - 42.0;
    let scrim_max_y = if app.is_in_ime_bar(egui::pos2(content_rect.center().x, ime_bar_top + 21.0))
    {
        let mut y = ime_bar_top;
        while y > content_rect.min.y
            && app.is_in_ime_bar(egui::pos2(content_rect.center().x, y - 5.0))
        {
            y -= 2.0;
        }
        y.max(content_rect.min.y)
    } else {
        content_rect.max.y
    };
    let scrim_size = egui::vec2(
        content_rect.width(),
        (scrim_max_y - content_rect.min.y).max(0.0),
    );
    let options_blocked = app.any_modal_open() || app.sidebar_open;
    let scrim_resp = egui::Area::new(egui::Id::unique("pocket-options-scrim"))
        .order(egui::Order::Middle)
        .interactable(!options_blocked)
        .fixed_pos(content_rect.min)
        .movable(false)
        .constrain(false)
        .show(ui.ctx(), |ui| {
            let (rect, resp) = ui.allocate_exact_size(scrim_size, egui::Sense::click());
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::ZERO,
                egui::Color32::from_black_alpha(120),
            );
            if resp.clicked()
                && !app.gestures.clicks_suppressed()
                && !egui::Popup::is_any_open(ui.ctx())
            {
                let in_ime = resp
                    .interact_pointer_pos()
                    .is_some_and(|p| app.is_in_ime_bar(p));
                if !in_ime {
                    close_requested = true;
                }
            }
        });

    let page_info: Option<(u32, u32)> = if is_pdf_source {
        let tot = pdf_total_pages(content);
        if tot > 1 {
            Some((current_pdf_page(app, text_id, content, tot), tot))
        } else {
            None
        }
    } else if !continuous_mode && total_pages > 1 {
        Some((current_page as u32, total_pages as u32))
    } else {
        None
    };

    let options_title = reader_tr(app, "reader.optionsTitle", "Reader options");
    let font_size_lbl = reader_tr(app, "reader.fontSizeLabel", "Text size");
    let page_jump_lbl = reader_tr(app, "reader.pageJumpLabel", "Go to page");
    let go_lbl = reader_tr(app, "reader.pageJumpGo", "Go");
    let itr_lbl = app.t("settings.inTextReview");
    let cont_lbl = app.t("settings.continuousScroll");
    let hl_new_lbl = app.t("settings.highlightNewTokens");
    let hide_ki_lbl = app.t("settings.hideKnownIgnored");
    let focus_lbl = reader_tr(app, "reader.pocketFocusMode", "Focus mode (hide bars)");
    let translator_lbl = reader_tr(app, "translator.heading", "Translator");
    let find_lbl = reader_tr(app, "reader.findOpen", "Find in text…");
    let pdf_toggle_lbl = if app.reader.pdf_view_mode == "text" {
        reader_tr(app, "reader.pdfShowBackground", "Show PDF background")
    } else {
        reader_tr(app, "reader.pdfShowText", "Show clean text")
    };
    let regen_ocr_lbl = reader_tr(app, "ocrRegen.title", "Regenerate OCR…");
    let close_tip = reader_tr(app, "reader.close", "Close");

    let offset = egui::vec2(
        safe.center().x - content_rect.center().x,
        (safe.max.y - content_rect.max.y) - 8.0,
    );
    let sheet_fill = if tokens.glass {
        crate::app::glass_elevated_fill(&tokens, 232)
    } else {
        tokens.panel
    };
    let sheet_stroke = if tokens.glass {
        crate::app::glass_card_stroke(&tokens)
    } else {
        egui::Stroke::new(1.0, tokens.line)
    };

    let sheet_resp = egui::Area::new(egui::Id::unique("pocket-options-sheet"))
        .order(egui::Order::Middle)
        .interactable(!options_blocked)
        .anchor(egui::Align2::CENTER_BOTTOM, offset)
        .movable(false)
        .constrain(false)
        .show(ui.ctx(), |ui| {
            let inner_w = (sheet_w - 28.0).max(220.0);
            let frame_resp = egui::Frame::new()
                .fill(sheet_fill)
                .stroke(sheet_stroke)
                .corner_radius(egui::CornerRadius::same(14))
                .inner_margin(egui::Margin::same(14))
                .shadow(egui::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: egui::Color32::from_black_alpha(110),
                })
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    // Header
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(&options_title)
                                .font(crate::app::heading_font(16.5, &app.data.prefs.theme))
                                .color(tokens.ink),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let close_btn = ui
                                .add(
                                    egui::Button::new("")
                                        .min_size(egui::vec2(36.0, 36.0))
                                        .corner_radius(egui::CornerRadius::same(18))
                                        .fill(crate::app::glass_control_fill(&tokens, false, false))
                                        .stroke(crate::app::glass_control_stroke(
                                            &tokens, false, false,
                                        )),
                                )
                                .on_hover_text(&close_tip);
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                ui.painter(),
                                close_btn.rect.center(),
                                16.0,
                                crate::svg_assets::UiIcon::X,
                                tokens.ink,
                            );
                            if close_btn.clicked() {
                                close_requested = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical()
                        .id_salt("pocket-options-scroll")
                        .max_height((sheet_max_h - 80.0).max(110.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(inner_w);
                            // 1. Font size: A- | 18px | A+
                            ui.label(
                                egui::RichText::new(&font_size_lbl)
                                    .size(12.5)
                                    .strong()
                                    .color(tokens.muted),
                            );
                            ui.add_space(4.0);
                            let mut font_changed = false;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let side_w = ((inner_w - 86.0) * 0.5).max(64.0);
                                if ui
                                    .add_enabled(
                                        app.data.prefs.reader_font_size > 14.0,
                                        egui::Button::new(
                                            egui::RichText::new("A-")
                                                .size(15.0)
                                                .strong()
                                                .color(tokens.ink),
                                        )
                                        .min_size(egui::vec2(side_w, 40.0))
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .fill(crate::app::glass_control_fill(&tokens, false, false))
                                        .stroke(crate::app::glass_control_stroke(
                                            &tokens, false, false,
                                        )),
                                    )
                                    .clicked()
                                {
                                    app.data.prefs.reader_font_size =
                                        (app.data.prefs.reader_font_size - 1.0).clamp(14.0, 28.0);
                                    font_changed = true;
                                }
                                ui.allocate_ui_with_layout(
                                    egui::vec2(70.0, 40.0),
                                    egui::Layout::centered_and_justified(
                                        egui::Direction::LeftToRight,
                                    ),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{:.0}px",
                                                app.data.prefs.reader_font_size
                                            ))
                                            .font(crate::app::semibold_font(
                                                15.0,
                                                &app.data.prefs.theme,
                                            ))
                                            .color(tokens.ink),
                                        );
                                    },
                                );
                                if ui
                                    .add_enabled(
                                        app.data.prefs.reader_font_size < 28.0,
                                        egui::Button::new(
                                            egui::RichText::new("A+")
                                                .size(15.0)
                                                .strong()
                                                .color(tokens.ink),
                                        )
                                        .min_size(egui::vec2(side_w, 40.0))
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .fill(crate::app::glass_control_fill(&tokens, false, false))
                                        .stroke(crate::app::glass_control_stroke(
                                            &tokens, false, false,
                                        )),
                                    )
                                    .clicked()
                                {
                                    app.data.prefs.reader_font_size =
                                        (app.data.prefs.reader_font_size + 1.0).clamp(14.0, 28.0);
                                    font_changed = true;
                                }
                            });
                            if font_changed {
                                app.save_without_vocab_rev();
                            }

                            // 2. Page jump (when multi-page)
                            if let Some((cur_p, tot_p)) = page_info {
                                ui.add_space(10.0);
                                ui.separator();
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{page_jump_lbl} ({cur_p} / {tot_p})"
                                    ))
                                    .size(12.5)
                                    .strong()
                                    .color(tokens.muted),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if ui
                                        .add_enabled(
                                            cur_p > 1,
                                            egui::Button::new(
                                                egui::RichText::new("-1")
                                                    .size(14.0)
                                                    .strong()
                                                    .color(tokens.ink),
                                            )
                                            .min_size(egui::vec2(48.0, 40.0))
                                            .corner_radius(egui::CornerRadius::same(8))
                                            .fill(crate::app::glass_control_fill(
                                                &tokens, false, false,
                                            ))
                                            .stroke(crate::app::glass_control_stroke(
                                                &tokens, false, false,
                                            )),
                                        )
                                        .clicked()
                                    {
                                        goto_page = Some(cur_p.saturating_sub(1).max(1));
                                    }
                                    let input_w = (inner_w - 48.0 * 2.0 - 58.0 - 18.0).max(56.0);
                                    let edit_resp = ui.add_sized(
                                        egui::vec2(input_w, 40.0),
                                        egui::TextEdit::singleline(
                                            &mut app.reader.pocket_page_jump_input,
                                        )
                                        .id(egui::Id::unique("pocket-page-jump-input"))
                                        .font(egui::FontId::proportional(15.0))
                                        .hint_text(cur_p.to_string()),
                                    );
                                    let enter_go = edit_resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    let go_clicked = ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(&go_lbl)
                                                    .size(14.0)
                                                    .strong()
                                                    .color(tokens.accent_ink),
                                            )
                                            .min_size(egui::vec2(58.0, 40.0))
                                            .corner_radius(egui::CornerRadius::same(8))
                                            .fill(tokens.accent),
                                        )
                                        .clicked();
                                    if enter_go || go_clicked {
                                        if let Ok(parsed) =
                                            app.reader.pocket_page_jump_input.trim().parse::<u32>()
                                        {
                                            goto_page = Some(parsed.clamp(1, tot_p));
                                            close_after_jump = true;
                                        }
                                    }
                                    if ui
                                        .add_enabled(
                                            cur_p < tot_p,
                                            egui::Button::new(
                                                egui::RichText::new("+1")
                                                    .size(14.0)
                                                    .strong()
                                                    .color(tokens.ink),
                                            )
                                            .min_size(egui::vec2(48.0, 40.0))
                                            .corner_radius(egui::CornerRadius::same(8))
                                            .fill(crate::app::glass_control_fill(
                                                &tokens, false, false,
                                            ))
                                            .stroke(crate::app::glass_control_stroke(
                                                &tokens, false, false,
                                            )),
                                        )
                                        .clicked()
                                    {
                                        goto_page = Some((cur_p + 1).min(tot_p));
                                    }
                                });
                            }

                            // 3. Reading toggles (touch pill switches)
                            ui.add_space(10.0);
                            ui.separator();
                            ui.add_space(8.0);
                            let touch_toggle_row = |ui: &mut egui::Ui,
                                                    label: &str,
                                                    value: &mut bool|
                             -> bool {
                                let label_max_w = (inner_w - 68.0).max(80.0);
                                let galley = ui.painter().layout(
                                    label.to_string(),
                                    egui::FontId::proportional(13.5),
                                    tokens.ink,
                                    label_max_w,
                                );
                                let row_h = (galley.size().y + 18.0).max(42.0);
                                let (rect, resp) = ui.allocate_exact_size(
                                    egui::vec2(inner_w, row_h),
                                    egui::Sense::click(),
                                );
                                let fill = if *value {
                                    tokens.accent.gamma_multiply(0.14)
                                } else {
                                    crate::app::glass_control_fill(&tokens, false, false)
                                };
                                let stroke = if *value {
                                    egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.55))
                                } else {
                                    crate::app::glass_control_stroke(&tokens, false, false)
                                };
                                ui.painter().rect(
                                    rect,
                                    egui::CornerRadius::same(8),
                                    fill,
                                    stroke,
                                    egui::StrokeKind::Inside,
                                );
                                let text_y = rect.center().y - galley.size().y * 0.5;
                                ui.painter().galley(
                                    egui::pos2(rect.left() + 12.0, text_y),
                                    galley,
                                    tokens.ink,
                                );
                                let track = egui::Rect::from_center_size(
                                    egui::pos2(rect.right() - 28.0, rect.center().y),
                                    egui::vec2(36.0, 20.0),
                                );
                                ui.painter().rect_filled(
                                    track,
                                    egui::CornerRadius::same(10),
                                    if *value {
                                        tokens.accent
                                    } else {
                                        tokens.line
                                    },
                                );
                                let knob_x = if *value {
                                    track.right() - 10.0
                                } else {
                                    track.left() + 10.0
                                };
                                ui.painter().circle_filled(
                                    egui::pos2(knob_x, track.center().y),
                                    7.5,
                                    egui::Color32::WHITE,
                                );
                                ui.add_space(5.0);
                                if resp.clicked() {
                                    *value = !*value;
                                    true
                                } else {
                                    false
                                }
                            };

                            if touch_toggle_row(ui, &itr_lbl, &mut app.data.prefs.in_text_review) {
                                app.save_without_vocab_rev();
                            }
                            if !is_pdf_source {
                                let mut cont = app.data.prefs.reader_continuous_scroll
                                    || app.data.prefs.words_per_page >= 999_999;
                                if touch_toggle_row(ui, &cont_lbl, &mut cont) {
                                    app.data.prefs.reader_continuous_scroll = cont;
                                    if !cont && app.data.prefs.words_per_page >= 999_999 {
                                        app.data.prefs.words_per_page = 1000;
                                    }
                                    app.reader.scroll_restored_for = None;
                                    app.reader.page_text_id = None;
                                    app.reader.para_layout_cache = None;
                                    app.save_without_vocab_rev();
                                }
                            }
                            if touch_toggle_row(ui, &hl_new_lbl, &mut app.data.prefs.highlight_new)
                            {
                                app.save_without_vocab_rev();
                            }
                            if touch_toggle_row(
                                ui,
                                &hide_ki_lbl,
                                &mut app.data.prefs.hide_known_ignored,
                            ) {
                                app.save_without_vocab_rev();
                            }
                            if touch_toggle_row(
                                ui,
                                &focus_lbl,
                                &mut app.reader.pocket_chrome_hidden,
                            ) && app.reader.pocket_chrome_hidden
                            {
                                close_requested = true;
                            }

                            // 3b. Underline style & vertical offset (parity with desktop Reader options)
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(8.0);
                            {
                                let ul_label = app.t("settings.underlineStyle");
                                let cur_ul = crate::model::normalize_reader_underline_style(
                                    &app.data.prefs.reader_underline_style,
                                );
                                let ul_opts = [
                                    ("boat", tr_ul_boat(app)),
                                    ("pill", app.t("settings.underlineStylePill")),
                                    ("thin", app.t("settings.underlineStyleThin")),
                                    ("thick", app.t("settings.underlineStyleThick")),
                                    ("dashed", app.t("settings.underlineStyleDashed")),
                                    ("wavy", app.t("settings.underlineStyleWavy")),
                                    ("highlight", app.t("settings.underlineStyleHighlight")),
                                ];
                                let cur_ul_lbl = ul_opts
                                    .iter()
                                    .find(|(code, _)| *code == cur_ul)
                                    .map(|(_, l)| l.as_str())
                                    .unwrap_or(ul_opts[0].1.as_str());
                                ui.label(
                                    egui::RichText::new(&ul_label)
                                        .size(12.5)
                                        .strong()
                                        .color(tokens.muted),
                                );
                                ui.add_space(4.0);
                                let mut next_ul: Option<&'static str> = None;
                                egui::ComboBox::from_id_salt("pocket-options-underline-style")
                                    .selected_text(cur_ul_lbl)
                                    .width(inner_w)
                                    .show_ui(ui, |ui| {
                                        for (code, lbl) in &ul_opts {
                                            if ui.selectable_label(cur_ul == *code, lbl).clicked() {
                                                next_ul = Some(*code);
                                            }
                                        }
                                    });
                                if let Some(val) = next_ul {
                                    if val != app.data.prefs.reader_underline_style {
                                        app.data.prefs.reader_underline_style = val.to_string();
                                        app.save_without_vocab_rev();
                                    }
                                }
                                ui.add_space(6.0);
                                let mut ul_off = crate::model::clamp_reader_underline_offset(
                                    app.data.prefs.reader_underline_offset,
                                );
                                let off_txt = if ul_off.abs() < 0.05 {
                                    "0 px".to_string()
                                } else {
                                    format!("{ul_off:+.1} px")
                                };
                                let off_lbl = {
                                    let raw = app.t("settings.underlineOffset");
                                    if raw == "settings.underlineOffset" {
                                        format!("Underline vertical offset ({off_txt})")
                                    } else {
                                        raw.replace("{n}", &off_txt)
                                    }
                                };
                                ui.label(
                                    egui::RichText::new(off_lbl)
                                        .size(12.5)
                                        .color(tokens.muted),
                                );
                                let sl = ui.add(
                                    egui::Slider::new(&mut ul_off, -2.0..=8.0)
                                        .step_by(0.5)
                                        .show_value(false),
                                );
                                if sl.changed() {
                                    app.data.prefs.reader_underline_offset = ul_off;
                                }
                                if sl.drag_stopped() || (sl.changed() && !sl.dragged()) {
                                    app.save_without_vocab_rev();
                                }
                            }

                            // 4. Quick actions
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(8.0);
                            let action_row_btn =
                                |ui: &mut egui::Ui,
                                 icon: crate::svg_assets::UiIcon,
                                 label: &str|
                                 -> bool {
                                    let resp = ui.add(
                                        egui::Button::new("")
                                            .min_size(egui::vec2(inner_w, 42.0))
                                            .corner_radius(egui::CornerRadius::same(8))
                                            .fill(crate::app::glass_control_fill(
                                                &tokens, false, false,
                                            ))
                                            .stroke(crate::app::glass_control_stroke(
                                                &tokens, false, false,
                                            )),
                                    );
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        egui::pos2(resp.rect.left() + 20.0, resp.rect.center().y),
                                        16.5,
                                        icon,
                                        tokens.accent,
                                    );
                                    ui.painter().text(
                                        egui::pos2(resp.rect.left() + 38.0, resp.rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        label,
                                        egui::FontId::proportional(14.0),
                                        tokens.ink,
                                    );
                                    ui.add_space(5.0);
                                    resp.clicked()
                                };
                            if action_row_btn(
                                ui,
                                crate::svg_assets::UiIcon::NavTranslator,
                                &translator_lbl,
                            ) {
                                open_translator = true;
                                close_requested = true;
                            }
                            if !app.reader.find_open
                                && action_row_btn(
                                    ui,
                                    crate::svg_assets::UiIcon::Search,
                                    &find_lbl,
                                )
                            {
                                open_find = true;
                                close_requested = true;
                            }
                            if is_pdf_source && pdf_has_image_source {
                                let icon = if app.reader.pdf_view_mode == "text" {
                                    crate::svg_assets::UiIcon::FileImage
                                } else {
                                    crate::svg_assets::UiIcon::FileText
                                };
                                if action_row_btn(ui, icon, &pdf_toggle_lbl) {
                                    toggle_pdf_view = true;
                                    close_requested = true;
                                }
                            }
                            if is_pdf_source
                                && action_row_btn(
                                    ui,
                                    crate::svg_assets::UiIcon::Reload,
                                    &regen_ocr_lbl,
                                )
                            {
                                open_regen_ocr = true;
                                close_requested = true;
                            }
                            crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
                        });
                });
            crate::app::paint_glass_sheen(ui.painter(), frame_resp.response.rect, 14, &tokens);
        });
    if !options_blocked {
        ui.ctx().move_to_top(scrim_resp.response.layer_id);
        ui.ctx().move_to_top(sheet_resp.response.layer_id);
    }

    if let Some(target_p) = goto_page {
        if is_pdf_source {
            switch_pdf_page(app, text_id, content, pdf_total_pages(content), target_p);
        } else {
            apply_reader_page(
                app,
                text_id,
                word_positions,
                tokenized,
                paragraph_char_offsets,
                target_p as usize,
            );
        }
        app.reader.pocket_page_jump_input = target_p.to_string();
        if close_after_jump {
            close_requested = true;
        }
        ui.ctx().request_repaint();
    }
    if open_translator {
        app.open_quick_translator(None);
    }
    if open_find {
        app.reader.find_open = true;
        app.reader.find_focus_pending = true;
        app.reader.pocket_chrome_hidden = false;
    }
    if toggle_pdf_view {
        app.reader.pdf_view_mode = if app.reader.pdf_view_mode == "text" {
            "overlay".to_string()
        } else {
            "text".to_string()
        };
        app.reader.pending_scroll_offset = Some(0.0);
    }
    if open_regen_ocr {
        let cur_p = current_pdf_page(app, text_id, content, pdf_total_pages(content));
        app.open_ocr_regen_modal(text_id, Some(cur_p));
    }
    if close_requested {
        app.reader.pocket_options_open = false;
    }
}

/// Reset the reader image picker (Cancel / window × / after a pick);
/// dropping the receiver discards a still-in-flight candidates fetch.
pub(super) fn clear_reader_image_picker(app: &mut WordHunterApp) {
    app.reader.image_picker_open = false;
    app.reader.image_picker_loading = false;
    app.reader.image_picker_error = false;
    app.reader.image_picker_receiver = None;
    #[cfg(target_os = "android")]
    {
        app.reader.image_upload_rx = None;
    }
    app.reader.image_picker_candidates.clear();
    app.reader.image_picker_key = None;
    app.reader.image_picker_lang = None;
    app.reader.image_picker_word.clear();
}

/// Open the 3-thumbnail picker for the selected word (production word
/// panel `search-image` button / `i` key -> `renderImageSearch`): spawns
/// the shared Wikipedia candidates fetch on a worker thread. No-op when
/// no word is selected or a fetch is already in flight.
pub(super) fn open_reader_image_picker(app: &mut WordHunterApp, ctx: &egui::Context, lang: &str, word: &str) {
    let Some(key) = app.selected_word_key.clone() else {
        return;
    };
    let word = word.trim();
    if word.is_empty() || app.reader.image_picker_loading {
        return;
    }
    app.reader.image_picker_error = false;
    app.reader.image_picker_candidates.clear();
    app.reader.image_picker_key = Some(key);
    app.reader.image_picker_lang = Some(lang.to_string());
    app.reader.image_picker_word = word.to_string();
    app.reader.image_picker_open = true;
    if app.data.prefs.online_auto_allowed() {
        let (tx, rx) = mpsc::channel();
        app.reader.image_picker_receiver = Some(rx);
        app.reader.image_picker_loading = true;
        let pick_word = word.to_string();
        let pick_lang = tts_lang_for_book(lang, &app.data.prefs);
        std::thread::spawn(move || {
            let _ = tx.send(crate::views::flashcards::fetch_wikipedia_image_candidates(
                &pick_word, &pick_lang,
            ));
        });
        ctx.request_repaint_after_secs(0.25);
    } else {
        app.reader.image_picker_receiver = None;
        app.reader.image_picker_loading = false;
        app.set_status(
            "Offline-only mode: Wikipedia image search is disabled. You can still upload a local image.",
        );
    }
}

/// Reader image-picker window: picking a tile stores its 300px
/// `thumbnail.source` into the snapshotted entry (production
/// `setWordImage`), persists, and closes.
pub(super) fn show_reader_image_picker(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    if !app.reader.image_picker_open {
        return;
    }
    let title = {
        let text = app.t("vocab.addImage");
        if text == "vocab.addImage" {
            "Add image".to_string()
        } else {
            text
        }
    };
    let cancel_label = {
        let text = app.t("editBook.cancel");
        if text == "editBook.cancel" {
            "Cancel".to_string()
        } else {
            text
        }
    };
    let upload_label = {
        let text = app.t("vocab.uploadOwnImage");
        if text == "vocab.uploadOwnImage" {
            "Upload own image".to_string()
        } else {
            text
        }
    };
    let loading = app.reader.image_picker_loading;
    let error = app.reader.image_picker_error;
    let candidates = app.reader.image_picker_candidates.clone();
    let pick_key = app.reader.image_picker_key.clone();
    let pick_lang = app.reader.image_picker_lang.clone();
    let apply_word_image = |app: &mut WordHunterApp, url: String| {
        clear_reader_image_picker(app);
        let mut applied: Option<String> = None;
        if let (Some(key), Some(pick_lang)) = (&pick_key, &pick_lang) {
            if let Some(entry) = app
                .data
                .profiles
                .get_mut(pick_lang)
                .and_then(|profile| profile.vocab.get_mut(key))
            {
                entry.image_url = url;
                entry.updated_at = crate::model::now_iso();
                applied = Some(if entry.word.is_empty() {
                    key.clone()
                } else {
                    entry.word.clone()
                });
            }
        }
        if let Some(word_display) = applied {
            app.save();
            app.set_status(format!("Image added for {word_display}."));
        }
    };
    #[cfg(target_os = "android")]
    {
        if let Some(rx) = app.reader.image_upload_rx.take() {
            match rx.try_recv() {
                Ok(Ok(url)) => apply_word_image(app, url),
                Ok(Err(e)) => app.set_status(e),
                Err(mpsc::TryRecvError::Empty) => {
                    app.reader.image_upload_rx = Some(rx);
                    ui.ctx().request_repaint_after_secs(0.15);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    app.set_status("Image upload disconnected.");
                }
            }
        }
        if let Some(Ok(uri)) = crate::android_jni::poll_document_picker_for("reader-word-image") {
            app.reader.image_upload_rx = Some(
                crate::views::flashcards::spawn_android_word_image_upload(uri),
            );
            ui.ctx().request_repaint_after_secs(0.15);
        }
    }
    let select_lbl = reader_tr(app, "flashcards.selectImage", "Select");
    let save_tip = reader_tr(app, "flashcards.clickToSave", "Click to save");
    let outcome = crate::views::flashcards::show_image_picker_window(
        ui.ctx(),
        &mut app.reader.image_picker_open,
        &title,
        &cancel_label,
        &upload_label,
        &select_lbl,
        &save_tip,
        loading,
        error,
        &candidates,
    );
    match outcome {
        crate::views::flashcards::ImagePickerOutcome::Pick(url) => apply_word_image(app, url),
        crate::views::flashcards::ImagePickerOutcome::UploadLocal => {
            #[cfg(not(target_os = "android"))]
            {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Image", &["jpg", "jpeg", "png", "webp", "gif"])
                    .pick_file()
                {
                    match crate::views::flashcards::encode_uploaded_word_image(&path) {
                        Ok(url) => apply_word_image(app, url),
                        Err(e) => app.set_status(e),
                    }
                }
            }
            #[cfg(target_os = "android")]
            {
                if !crate::android_jni::open_document_picker_for("reader-word-image", "image/*") {
                    app.set_status("Could not open the file picker.");
                }
            }
        }
        crate::views::flashcards::ImagePickerOutcome::Cancel => clear_reader_image_picker(app),
        crate::views::flashcards::ImagePickerOutcome::None => {
            if !app.reader.image_picker_open {
                clear_reader_image_picker(app);
            }
        }
    }
}
