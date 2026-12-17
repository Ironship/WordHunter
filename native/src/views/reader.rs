//! Reader view: annotated text with clickable words and a word panel.
//!
//! Hit-testing approach used: per-paragraph `egui::Label::layout_in_ui`
//! (egui 0.38.1) returns a `Galley`; we paint it ourselves with
//! `TextShape` (section colors in the `LayoutJob` are preserved) and, on
//! click, map the pointer position back with `Galley::cursor_from_pos`
//! (a *character* index, converted to a byte offset) to the token that
//! contains that character. The cruder horizontal-flow fallback was not
//! needed.
//!
//! Known limitation: the whole document is laid out every frame (no
//! virtualization), which may be slow for very large texts — acceptable
//! for this oneshot experiment.

use crate::app::{View, WordHunterApp};
use crate::model::{Profile, VocabStatus, WordEntry};
use crate::srs;
use crate::tokenizer::{self, TokenKind};
use eframe::egui;
use eframe::egui::text::{LayoutJob, TextFormat};
use std::process::Command;

#[derive(Debug)]
pub struct ReaderState {
    pub show_word_panel: bool,
    /// Mirror of the open text's `position_chars` (see module docs).
    pub position_chars: usize,
    /// Text id for which the saved position was already scrolled to.
    pub scroll_restored_for: Option<String>,
}

impl Default for ReaderState {
    fn default() -> Self {
        // Like production, the word panel is visible by default (with a
        // placeholder until a word is clicked); the toolbar checkbox hides it.
        ReaderState {
            show_word_panel: true,
            position_chars: 0,
            scroll_restored_for: None,
        }
    }
}

/// One token of a paragraph, with ranges in both bytes (for slicing the
/// paragraph) and chars (for mapping `CCursor` hit-test results).
#[derive(Debug, Clone)]
struct TokenInfo {
    text: String,
    kind: TokenKind,
    /// Text as shown in the layout job (images are re-wrapped in `[IMG:…]`).
    display: String,
    byte_start: usize,
    byte_end: usize,
    char_start: usize,
    char_end: usize,
    key: Option<String>,
    status: Option<VocabStatus>,
}

struct ClickedWord {
    token: String,
    paragraph: String,
    byte_start: usize,
    byte_end: usize,
    paragraph_char_offset: usize,
}

/// Open a URL with the platform handler. Errors are ignored.
pub fn open_url(url: &str) {
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(url).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = url;
    }
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let Some(text_id) = app.selected_text_id.clone() else {
        show_no_text_hint(app, ui);
        return;
    };

    // Snapshot everything the render loop needs from `app` so the loop
    // itself only reads local data and defers mutations to a click action.
    let (title, author, content, saved_position, text_language) = {
        let Some(text) = app.data.text(&text_id) else {
            show_no_text_hint(app, ui);
            return;
        };
        (
            text.title.clone(),
            text.author.clone(),
            text.content.clone(),
            text.position_chars,
            text.language.clone(),
        )
    };

    // Vocabulary lookup uses the TEXT's language profile, not the global
    // learning language: opening a Japanese text while the current profile
    // is German must still highlight Japanese words from the ja profile.
    let lang = if text_language.trim().is_empty() {
        app.current_lang()
    } else {
        text_language.clone()
    };
    let font_size = app.data.prefs.reader_font_size;
    let hide_known_ignored = app.data.prefs.hide_known_ignored;
    let highlight_new = app.data.prefs.highlight_new;
    let selected_key = app.selected_word_key.clone();

    if app.reader.scroll_restored_for.as_deref() != Some(text_id.as_str()) {
        app.reader.position_chars = saved_position;
    }

    // Paragraphs (split on '\n') with char offsets into the full content
    // and pre-tokenized tokens with vocab statuses snapshotted.
    let paragraphs: Vec<&str> = content.split('\n').collect();
    let mut paragraph_char_offsets: Vec<usize> = Vec::with_capacity(paragraphs.len());
    let mut tokenized: Vec<Vec<TokenInfo>> = Vec::with_capacity(paragraphs.len());
    {
        let profile = app.data.profiles.get(&lang);
        let mut char_offset = 0usize;
        for paragraph in &paragraphs {
            paragraph_char_offsets.push(char_offset);
            char_offset += paragraph.chars().count() + 1; // '\n'
            let mut tokens: Vec<TokenInfo> = Vec::new();
            let mut byte_pos = 0usize;
            let mut char_pos = 0usize;
            tokenizer::for_each_token(paragraph, &lang, Some("modern"), |kind, token| {
                let display = if kind == TokenKind::Image {
                    format!("[IMG:{token}]")
                } else {
                    token.to_string()
                };
                let char_len = display.chars().count();
                let (key, status) = if kind == TokenKind::Word {
                    let key = tokenizer::vocabulary_word_key(token, &lang);
                    let status = profile
                        .and_then(|p| p.vocab.get(&key))
                        .map(|entry| entry.status);
                    (Some(key), status)
                } else {
                    (None, None)
                };
                // Byte ranges are into the paragraph; for images the
                // display reconstructs the original `[IMG:…]` text, so
                // use the display length (not the stripped token length).
                let byte_len = display.len();
                tokens.push(TokenInfo {
                    text: token.to_string(),
                    kind,
                    display,
                    byte_start: byte_pos,
                    byte_end: byte_pos + byte_len,
                    char_start: char_pos,
                    char_end: char_pos + char_len,
                    key,
                    status,
                });
                byte_pos += byte_len;
                char_pos += char_len;
            });
            tokenized.push(tokens);
        }
    }

    // Paragraph to scroll to on first open (contains the saved position):
    // the last paragraph whose char offset is <= the saved position.
    let restore_paragraph = if saved_position > 0 {
        paragraph_char_offsets
            .iter()
            .rposition(|&start| start <= saved_position)
    } else {
        None
    };

    // Toolbar.
    egui::Panel::top("reader-toolbar").show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.heading(if title.is_empty() {
                app.t("reader.title")
            } else {
                title.clone()
            });
            if !author.is_empty() {
                ui.label(author.clone());
            }
            ui.separator();
            ui.label(app.t("reader.fontSizeLabel"));
            let slider = egui::Slider::new(&mut app.data.prefs.reader_font_size, 12.0..=32.0);
            if ui.add(slider).changed() {
                app.save();
            }
            let mut hide = app.data.prefs.hide_known_ignored;
            if ui.checkbox(&mut hide, "Hide known/ignored").changed() {
                app.data.prefs.hide_known_ignored = hide;
                app.save();
            }
            let mut highlight = app.data.prefs.highlight_new;
            if ui.checkbox(&mut highlight, "Highlight new").changed() {
                app.data.prefs.highlight_new = highlight;
                app.save();
            }
            let mut show_panel = app.reader.show_word_panel;
            if ui.checkbox(&mut show_panel, "Word panel").changed() {
                app.reader.show_word_panel = show_panel;
            }
        });
    });

    // Word panel: right column on desktop; bottom sheet on Pocket widths
    // (mirrors the production Android reader).
    if app.reader.show_word_panel {
        if ui.available_width() < 700.0 {
            egui::Panel::bottom("reader-word-panel")
                .default_size(300.0)
                .show(ui, |ui| {
                    show_word_panel(app, ui, &lang);
                });
        } else {
            egui::Panel::right("reader-word-panel")
                .default_size(280.0)
                .min_size(180.0)
                .show(ui, |ui| {
                    show_word_panel(app, ui, &lang);
                });
        }
    }

    // Document body.
    let mut clicked: Option<ClickedWord> = None;
    let theme_tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let default_color = ui.visuals().text_color();
    let fallback_color = ui.visuals().text_color();
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (p_idx, paragraph) in paragraphs.iter().enumerate() {
                let tokens = &tokenized[p_idx];
                let mut job = LayoutJob::default();
                if tokens.is_empty() {
                    // Blank paragraph: keep a row of the right height.
                    job.append(
                        " ",
                        0.0,
                        TextFormat {
                            font_id: egui::FontId::new(
                                font_size,
                                egui::FontFamily::Name("reader-serif".into()),
                            ),
                            color: default_color,
                            background: egui::Color32::TRANSPARENT,
                            line_height: Some(font_size * 1.45),
                            ..Default::default()
                        },
                    );
                } else {
                    for token in tokens {
                        let format = token_format(
                            token,
                            font_size,
                            default_color,
                            hide_known_ignored,
                            highlight_new,
                            selected_key.as_deref(),
                            ui.visuals().selection.bg_fill,
                            &theme_tokens,
                        );
                        job.append(&token.display, 0.0, format);
                    }
                }

                let label = egui::Label::new(job)
                    .selectable(false)
                    .sense(egui::Sense::click())
                    .wrap();
                let (galley_pos, galley, response) = label.layout_in_ui(ui);
                if ui.is_rect_visible(response.rect) {
                    ui.painter().add(egui::epaint::TextShape::new(
                        galley_pos,
                        galley.clone(),
                        fallback_color,
                    ));
                }

                if restore_paragraph == Some(p_idx)
                    && app.reader.scroll_restored_for.as_deref() != Some(text_id.as_str())
                {
                    ui.scroll_to_rect(response.rect, Some(egui::Align::Min));
                    app.reader.scroll_restored_for = Some(text_id.clone());
                }

                if response.clicked() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        // Galley::cursor_from_pos takes galley-local coords
                        // and returns a CCursor whose index counts chars.
                        let cursor = galley.cursor_from_pos(pos - galley_pos);
                        let char_idx: usize = cursor.index.into();
                        if let Some(token) = token_at_char(tokens, char_idx) {
                            clicked = Some(ClickedWord {
                                token: token.text.clone(),
                                paragraph: (*paragraph).to_string(),
                                byte_start: token.byte_start,
                                byte_end: token.byte_end,
                                paragraph_char_offset: paragraph_char_offsets[p_idx],
                            });
                        }
                    }
                }

                ui.add_space(font_size * 0.35);
            }
        });

    if let Some(click) = clicked {
        select_word(app, &text_id, &title, &lang, &click);
    }
}

fn show_no_text_hint(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    ui.vertical_centered(|ui| {
        ui.add_space(48.0);
        ui.heading(app.t("reader.empty"));
        ui.label("Open a text from the library first.");
        if ui.button(app.t("nav.library")).clicked() {
            app.goto(View::Library);
        }
    });
}

fn token_format(
    token: &TokenInfo,
    font_size: f32,
    default_color: egui::Color32,
    hide_known_ignored: bool,
    highlight_new: bool,
    selected_key: Option<&str>,
    selection_bg: egui::Color32,
    tokens: &crate::app::ThemeTokens,
) -> TextFormat {
    // Production styling: learning words carry a thick amber underline in
    // the ink color (not colored text); the selected word gets a filled
    // background plus a blue underline. Body font is the serif family.
    let mut color = default_color;
    let mut background = egui::Color32::TRANSPARENT;
    let mut underline = egui::Stroke::NONE;
    if token.kind == TokenKind::Word {
        match token.status {
            Some(VocabStatus::Learning) => {
                underline = egui::Stroke::new(2.0, tokens.amber);
            }
            Some(VocabStatus::Known) => {}
            Some(VocabStatus::Ignored) => {
                color = egui::Color32::from_gray(110);
            }
            Some(VocabStatus::New) => {
                if highlight_new {
                    underline = egui::Stroke::new(2.0, tokens.red);
                }
            }
            None => {}
        }
        // When hiding known/ignored, dim them rather than removing them:
        // removing tokens would break the document layout.
        if hide_known_ignored
            && matches!(
                token.status,
                Some(VocabStatus::Known | VocabStatus::Ignored)
            )
        {
            color = egui::Color32::from_gray(100);
        }
        if let (Some(key), Some(selected)) = (&token.key, selected_key) {
            if key == selected {
                background = selection_bg;
                underline = egui::Stroke::new(2.5, tokens.accent);
            }
        }
    }
    TextFormat {
        font_id: egui::FontId::new(
            font_size,
            egui::FontFamily::Name("reader-serif".into()),
        ),
        color,
        background,
        underline,
        line_height: Some(font_size * 1.45),
        ..Default::default()
    }
}

/// Find the word token containing character index `char_idx`. Falls back
/// to a word ending exactly at `char_idx` (click on its right edge).
fn token_at_char(tokens: &[TokenInfo], char_idx: usize) -> Option<&TokenInfo> {
    tokens
        .iter()
        .find(|t| t.kind == TokenKind::Word && t.char_start <= char_idx && char_idx < t.char_end)
        .or_else(|| {
            tokens
                .iter()
                .find(|t| t.kind == TokenKind::Word && char_idx > 0 && t.char_end == char_idx)
        })
}

fn extract_sentence(paragraph: &str, byte_start: usize, byte_end: usize) -> String {
    let is_terminator = |c: char| matches!(c, '.' | '!' | '?' | '\u{2026}');
    let start = paragraph[..byte_start]
        .char_indices()
        .rev()
        .find(|(_, c)| is_terminator(*c))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0);
    let mut end = paragraph.len();
    for (i, c) in paragraph[byte_end..].char_indices() {
        if is_terminator(c) {
            end = byte_end + i + c.len_utf8();
            break;
        }
    }
    let sentence = paragraph[start..end].trim();
    if sentence.is_empty() {
        paragraph.trim().to_string()
    } else {
        sentence.to_string()
    }
}

fn select_word(
    app: &mut WordHunterApp,
    text_id: &str,
    text_title: &str,
    lang: &str,
    click: &ClickedWord,
) {
    let key = tokenizer::vocabulary_word_key(&click.token, lang);
    app.selected_word_key = Some(key.clone());
    app.reader.show_word_panel = true;
    app.reader.position_chars = click.paragraph_char_offset;

    let profile = app
        .data
        .profiles
        .entry(lang.to_string())
        .or_insert_with(|| Profile::new(lang, lang));
    if !profile.vocab.contains_key(&key) {
        let now = crate::model::now_iso();
        let entry = WordEntry {
            word: click.token.clone(),
            status: VocabStatus::New,
            context: extract_sentence(&click.paragraph, click.byte_start, click.byte_end),
            source_title: text_title.to_string(),
            added_at: now.clone(),
            updated_at: now,
            next_date: crate::model::today_iso(),
            ..WordEntry::default()
        };
        profile.vocab.insert(key.clone(), entry);
    }

    if let Some(text) = app.data.text_mut(text_id) {
        text.position_chars = click.paragraph_char_offset;
    }
    app.save();
    app.set_status(format!("Selected: {}", click.token));
}

fn show_word_panel(app: &mut WordHunterApp, ui: &mut egui::Ui, lang: &str) {
    ui.heading(app.t("reader.wordPanelEyebrow"));
    let Some(key) = app.selected_word_key.clone() else {
        ui.label(app.t("reader.wordPanelHeading"));
        ui.label("Click a word in the reader to see its details here.");
        return;
    };

    // Strings and prefs needed while the entry is borrowed mutably
    // (calling `app.t`/`app.save` during that borrow would conflict).
    let translation_label = app.t("reader.translationLabel");
    let note_label = app.t("reader.noteLabel");
    let example_label = app.t("vocab.thExample");
    let save_label = app.t("vocab.editWordConfirm");
    let dictionary_label = app.t("vocab.openDictionary");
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
    let srs_algorithm = app.data.prefs.srs_algorithm.clone();

    let mut do_save = false;
    let mut grade: Option<i32> = None;
    let mut dictionary_url_to_open: Option<String> = None;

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

        ui.heading(entry.word.clone());
        ui.label(format!(
            "{} · {}",
            entry.status.as_str(),
            entry.source_title
        ));

        // Status buttons.
        ui.horizontal_wrapped(|ui| {
            for (status, label) in VocabStatus::all().iter().zip(status_labels.iter()) {
                if ui
                    .selectable_label(entry.status == *status, label.clone())
                    .clicked()
                {
                    entry.status = *status;
                    if *status == VocabStatus::Learning && entry.learning_started_at.is_empty() {
                        entry.learning_started_at = crate::model::now_iso();
                    }
                    entry.updated_at = crate::model::now_iso();
                    do_save = true;
                }
            }
        });

        ui.label(&translation_label);
        ui.add(egui::TextEdit::singleline(&mut entry.translation).hint_text("e.g. transformation"));
        ui.label(&note_label);
        ui.add(
            egui::TextEdit::multiline(&mut entry.note)
                .desired_rows(2)
                .hint_text("Note…"),
        );
        ui.label(&example_label);
        ui.add(
            egui::TextEdit::multiline(&mut entry.example)
                .desired_rows(2)
                .hint_text("Example…"),
        );

        if ui.button(&save_label).clicked() {
            entry.updated_at = crate::model::now_iso();
            do_save = true;
        }
        if ui.button(&dictionary_label).clicked() {
            dictionary_url_to_open =
                Some(dictionary_template.replace("{{word}}", &percent_encode(&entry.word)));
        }

        ui.separator();
        ui.label("Context");
        if entry.context.trim().is_empty() {
            ui.label(&no_context_label);
        } else {
            let context = entry.context.clone();
            ui.label(context);
        }

        if srs::is_due(entry) {
            ui.separator();
            ui.label("Review this word:");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Again (1)").clicked() {
                    grade = Some(1);
                }
                if ui.button("Hard (3)").clicked() {
                    grade = Some(3);
                }
                if ui.button("Good (4)").clicked() {
                    grade = Some(4);
                }
                if ui.button("Easy (5)").clicked() {
                    grade = Some(5);
                }
            });
            ui.label(format!("Next review: {}", entry.next_date));
        }
        ui.label(format!(
            "Repetition {} · Interval {}",
            entry.repetition, entry.interval
        ));
    }

    if let Some(quality) = grade {
        let profile = app
            .data
            .profiles
            .entry(lang.to_string())
            .or_insert_with(|| Profile::new(lang, lang));
        if let Some(entry) = profile.vocab.get_mut(&key) {
            srs::apply_review(entry, quality, &srs_algorithm);
            entry.updated_at = crate::model::now_iso();
        }
        srs::record_review_day(profile);
        do_save = true;
    }
    if do_save {
        app.save();
        if grade.is_some() {
            app.set_status("Review recorded.");
        } else {
            app.set_status("Word saved.");
        }
    }
    if let Some(url) = dictionary_url_to_open {
        open_url(&url);
    }
}
