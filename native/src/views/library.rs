//! Library view: summary, search, text list, paste-to-add form, file import.

use crate::app::{View, WordHunterApp};
use crate::model::{now_iso, TextDoc, VocabStatus};
use eframe::egui;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// UI state that must survive frames. The views cannot add fields to
/// `WordHunterApp`, so per-view state lives here (single-threaded GUI).
#[derive(Default)]
struct LibraryState {
    search: String,
    new_title: String,
    new_author: String,
    new_language: String,
    new_level: String,
    lang_initialized: bool,
    new_content: String,
    youtube_url: String,
    confirming_delete: Option<String>,
}

static STATE: OnceLock<Mutex<LibraryState>> = OnceLock::new();

fn state_lock() -> MutexGuard<'static, LibraryState> {
    STATE
        .get_or_init(|| Mutex::new(LibraryState::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// `app.t(key)` with a literal fallback when the key is missing.
fn tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let s = app.t(key);
    if s == key {
        fallback.to_string()
    } else {
        s
    }
}

struct RowData {
    id: String,
    title: String,
    author: String,
    level: String,
    kind: String,
    description: String,
    words: usize,
    unique_words: usize,
    known_pct: usize,
    learning_pct: usize,
    new_pct: usize,
    progress_pct: usize,
}

fn add_text(
    app: &mut WordHunterApp,
    title: &str,
    author: &str,
    language: &str,
    content: &str,
    kind: &str,
    level: &str,
) {
    let lang = {
        let lang = language.trim();
        if lang.is_empty() {
            app.current_lang()
        } else {
            lang.to_string()
        }
    };
    let title = {
        let title = title.trim();
        if title.is_empty() {
            tr(app, "library.untitled", "Untitled")
        } else {
            title.to_string()
        }
    };
    let id = format!(
        "t-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let now = now_iso();
    app.data.ensure_profile(&lang, &lang);
    app.data.texts.push(TextDoc {
        id: id.clone(),
        title: title.clone(),
        author: author.trim().to_string(),
        language: lang,
        level: level.trim().to_string(),
        content: content.to_string(),
        kind: kind.to_string(),
        created_at: now.clone(),
        updated_at: now,
        position_chars: 0,
    });
    app.selected_text_id = Some(id);
    app.save();
    app.set_status(format!(
        "{}: {}",
        tr(app, "toast.textAdded", "Text added to library"),
        title
    ));
    app.goto(View::Reader);
}

/// One colored percentage + muted label pair in a book card's stats row
/// (production `.card-stat` layout, single-line form).
fn stat_label(
    ui: &mut egui::Ui,
    pct: usize,
    label: &str,
    color: egui::Color32,
    muted: egui::Color32,
) {
    ui.label(
        egui::RichText::new(format!("{pct}% "))
            .strong()
            .color(color),
    );
    ui.label(egui::RichText::new(label).small().color(muted));
}

/// The import form card content (right column on desktop widths, bottom
/// sheet on compact widths): heading, file-import button, paste fields,
/// YouTube URL row and the submit button. Returns the pending add-text /
/// YouTube requests for `show()` to apply (the file-import handler runs
/// inline here, as before).
fn show_import_card(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
) -> (
    Option<(String, String, String, String, String)>,
    Option<String>,
) {
    let mut add_request: Option<(String, String, String, String, String)> = None;
    let mut youtube_request: Option<String> = None;

    ui.label(
        egui::RichText::new("CUSTOM TEXT")
            .small()
            .strong()
            .font(crate::app::heading_font(24.0, &app.data.prefs.theme))
            .color(tokens.muted),
    );
    ui.label(
        egui::RichText::new("Import")
            .size(24.0)
            .strong()
            .font(crate::app::heading_font(24.0, &app.data.prefs.theme))
            .color(tokens.ink),
    );
    ui.add_space(8.0);

    // --- Import file (full-width outlined, production file button) ----------
    if ui
        .add(
            egui::Button::new(
                egui::RichText::new(tr(app, "import.fileLabel", "Import file…")).color(tokens.ink),
            )
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::new(1.0, tokens.line))
            .min_size(egui::vec2(ui.available_width(), 38.0)),
        )
        .clicked()
    {
        #[cfg(not(target_os = "android"))]
        {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Text", &["txt", "md"])
                .add_filter("EPUB", &["epub"])
                .add_filter("PDF", &["pdf"])
                .add_filter("Subtitles", &["srt", "vtt"])
                .add_filter("Images (OCR)", &["jpg", "jpeg", "png", "webp"])
                .add_filter("Ebooks", &["mobi", "azw", "azw3"])
                .pick_file()
            {
                let extension = path
                    .extension()
                    .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                // Same language `add_text` below gives the new TextDoc, so
                // OCR (PDF fallback / images) recognizes in that language.
                let lang = app.current_lang();
                let content: Result<String, String> = match extension.as_str() {
                    "epub" => crate::import_formats::epub_text(&path),
                    // Text layer first; scanned PDFs fall back to OCR here.
                    "pdf" => crate::import_formats::pdf_text_or_ocr(&path, &lang),
                    "jpg" | "jpeg" | "png" | "webp" => {
                        crate::import_formats::image_ocr_text(&path, &lang)
                    }
                    "mobi" | "azw" | "azw3" => crate::import_formats::mobi_text(&path),
                    "srt" | "vtt" => crate::import_formats::subtitle_text(&path),
                    _ => std::fs::read_to_string(&path)
                        .map_err(|e| format!("Could not import file: {e}")),
                };
                match content {
                    Ok(content) if content.trim().is_empty() => {
                        app.set_status("Imported file is empty.");
                    }
                    Ok(content) => {
                        let title = path
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "Untitled".to_string());
                        add_text(app, &title, "", &lang, &content, "file", "");
                    }
                    Err(e) => {
                        app.set_status(e);
                    }
                }
            }
        }
        #[cfg(target_os = "android")]
        {
            app.set_status("File import is desktop-only in this build.");
        }
    }
    ui.add_space(10.0);

    // --- Paste-to-add fields + YouTube row -----------------------------------
    {
        let mut st = state_lock();
        let field_label = |ui: &mut egui::Ui, text: String| {
            ui.label(egui::RichText::new(text).small().color(tokens.muted));
        };
        field_label(ui, tr(app, "import.title", "Title"));
        ui.add(
            egui::TextEdit::singleline(&mut st.new_title)
                .hint_text(tr(app, "import.titlePlaceholder", "e.g. Lesson 1"))
                .desired_width(ui.available_width()),
        );
        field_label(ui, tr(app, "import.author", "Author (optional)"));
        ui.add(
            egui::TextEdit::singleline(&mut st.new_author)
                .hint_text(tr(app, "import.authorPlaceholder", "e.g. Heinrich Böll"))
                .desired_width(ui.available_width()),
        );
        field_label(ui, "Language".to_string());
        ui.add(
            egui::TextEdit::singleline(&mut st.new_language)
                .hint_text("de, en, fr…")
                .desired_width(ui.available_width()),
        );
        field_label(ui, "Level (optional)".to_string());
        ui.add(
            egui::TextEdit::singleline(&mut st.new_level)
                .hint_text("A1, B1…")
                .desired_width(ui.available_width()),
        );
        field_label(ui, tr(app, "import.text", "Text"));
        ui.add(
            egui::TextEdit::multiline(&mut st.new_content)
                .hint_text(tr(
                    app,
                    "import.textPlaceholder",
                    "Paste text or load a file above…",
                ))
                .desired_rows(6)
                .desired_width(ui.available_width()),
        );
        ui.add_space(4.0);
        field_label(ui, "YouTube URL".to_string());
        ui.add(
            egui::TextEdit::singleline(&mut st.youtube_url)
                .hint_text("https://www.youtube.com/watch?v=…")
                .desired_width(ui.available_width()),
        );
        if ui
            .add(
                egui::Button::new(egui::RichText::new("Import YouTube captions").color(tokens.ink))
                    .fill(egui::Color32::TRANSPARENT)
                    .stroke(egui::Stroke::new(1.0, tokens.line))
                    .min_size(egui::vec2(ui.available_width(), 38.0)),
            )
            .clicked()
        {
            youtube_request = Some(st.youtube_url.clone());
        }
        ui.add_space(8.0);
        if ui
            .add(
                egui::Button::new(
                    egui::RichText::new(tr(app, "import.submit", "Add to library"))
                        .strong()
                        .color(tokens.accent_ink),
                )
                .fill(tokens.accent)
                .min_size(egui::vec2(ui.available_width(), 38.0)),
            )
            .clicked()
        {
            add_request = Some((
                st.new_title.clone(),
                st.new_author.clone(),
                st.new_language.clone(),
                st.new_content.clone(),
                st.new_level.clone(),
            ));
        }
    }

    ui.add_space(10.0);
    ui.label(
        egui::RichText::new("UTF-8 text, subtitles, .epub, PDFs and images (OCR) are supported.")
            .small()
            .color(tokens.muted),
    );
    ui.add_space(8.0);
    egui::Frame::new()
        .fill(tokens.panel_strong)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(
                    "Bundled OCR models cover this language (Chinese, English, Japanese, \
                     Latin, East Slavic and Greek scripts) for scanned PDFs and images.",
                )
                .small()
                .color(tokens.ink),
            );
        });

    (add_request, youtube_request)
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);

    // --- Summary totals (header card) ----------------------------------------
    let today = crate::model::today_iso();
    let (total_words, due_count) = match app.data.profile() {
        Some(profile) => (
            profile.vocab.len(),
            profile
                .vocab
                .values()
                .filter(|w| {
                    w.status != VocabStatus::Known
                        && w.status != VocabStatus::Ignored
                        && w.next_date.as_str() <= today.as_str()
                })
                .count(),
        ),
        None => (0, 0),
    };
    let total_texts = app.data.texts.len();

    // --- Import language field initialization --------------------------------
    {
        let mut st = state_lock();
        if !st.lang_initialized {
            if st.new_language.trim().is_empty() {
                let lang = app.current_lang();
                st.new_language = lang;
            }
            st.lang_initialized = true;
        }
    }

    // --- Text rows (filtered + per-card stats) --------------------------------
    let query = state_lock().search.trim().to_lowercase();
    let untitled = tr(app, "library.untitled", "Untitled");
    let empty_msg = tr(app, "library.empty", "No texts match.");
    let rows: Vec<RowData> = app
        .data
        .texts
        .iter()
        .filter(|t| {
            query.is_empty()
                || t.title.to_lowercase().contains(&query)
                || t.author.to_lowercase().contains(&query)
                || t.content.to_lowercase().contains(&query)
        })
        .map(|t| {
            let chars = t.content.chars().count();
            let progress_pct = if chars == 0 {
                0
            } else {
                (t.position_chars * 100 / chars).min(100)
            };
            // Description: first ~160 chars, whitespace collapsed.
            let truncated: String = t.content.chars().take(160).collect();
            let mut description = truncated.split_whitespace().collect::<Vec<_>>().join(" ");
            if chars > 160 && !description.is_empty() {
                description.push('…');
            }
            // Unique words + status percentages over the unique set,
            // classified against the profile of the text's own language
            // (no profile => everything counts as new).
            let mut unique: std::collections::HashSet<String> = std::collections::HashSet::new();
            for token in t.content.split_whitespace() {
                unique.insert(crate::tokenizer::vocabulary_word_key(token, &t.language));
            }
            let profile = app.data.profiles.get(&t.language);
            let (mut known, mut learning) = (0usize, 0usize);
            for key in &unique {
                match profile.and_then(|p| p.vocab.get(key)).map(|e| e.status) {
                    Some(VocabStatus::Known | VocabStatus::Ignored) => known += 1,
                    Some(VocabStatus::Learning) => learning += 1,
                    _ => {}
                }
            }
            let unique_words = unique.len();
            let (known_pct, learning_pct, new_pct) = if unique_words == 0 {
                (0, 0, 0)
            } else {
                let known_pct = known * 100 / unique_words;
                let learning_pct = learning * 100 / unique_words;
                (
                    known_pct,
                    learning_pct,
                    100usize.saturating_sub(known_pct + learning_pct),
                )
            };
            RowData {
                id: t.id.clone(),
                title: if t.title.trim().is_empty() {
                    untitled.clone()
                } else {
                    t.title.clone()
                },
                author: t.author.clone(),
                level: t.level.clone(),
                kind: t.kind.clone(),
                description,
                words: t.content.split_whitespace().count(),
                unique_words,
                known_pct,
                learning_pct,
                new_pct,
                progress_pct,
            }
        })
        .collect();

    // --- Import column (right on desktop widths, bottom sheet when compact) --
    // Shown first so the panel carves its space out of the view rect (the
    // reader's Panel::top/right pattern); the books column uses the rest.
    let compact = ui.available_width() < 700.0;
    let import_card_frame = egui::Frame::new()
        .fill(tokens.panel)
        .stroke(egui::Stroke::new(1.0, tokens.line))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(16))
        .outer_margin(egui::Margin::same(8));
    let (add_request, youtube_request) = if compact {
        egui::Panel::bottom("library-import")
            .default_size(360.0)
            .min_size(240.0)
            .resizable(true)
            .frame(
                egui::Frame::new()
                    .fill(tokens.bg)
                    .inner_margin(egui::Margin::same(0)),
            )
            .show(ui, |ui| {
                import_card_frame
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| show_import_card(app, ui, &tokens))
                            .inner
                    })
                    .inner
            })
            .inner
    } else {
        egui::Panel::right("library-import")
            .default_size(340.0)
            .min_size(300.0)
            .frame(
                egui::Frame::new()
                    .fill(tokens.bg)
                    .inner_margin(egui::Margin::same(0)),
            )
            .show(ui, |ui| {
                import_card_frame
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| show_import_card(app, ui, &tokens))
                            .inner
                    })
                    .inner
            })
            .inner
    };

    if let Some((title, author, language, content, level)) = add_request {
        if content.trim().is_empty() {
            app.set_status(tr(app, "toast.emptyFields", "Fill in the title and text."));
        } else {
            add_text(app, &title, &author, &language, &content, "paste", &level);
            let mut st = state_lock();
            st.new_title.clear();
            st.new_author.clear();
            st.new_content.clear();
            // Keep the language field for the next entry.
        }
    }

    if let Some(url) = youtube_request {
        #[cfg(not(target_os = "android"))]
        {
            let url = url.trim();
            if url.is_empty() {
                app.set_status("Paste a YouTube URL first.");
            } else {
                // Runs synchronously: the UI freezes while yt-dlp downloads
                // (acceptable for this experiment); egui only repaints with
                // the outcome afterwards.
                app.set_status("Fetching captions…");
                match crate::import_formats::youtube_captions_text(url) {
                    Ok(text) if text.trim().is_empty() => {
                        app.set_status("Imported captions are empty.");
                    }
                    Ok(text) => {
                        // No video title without a `yt-dlp -J` round trip:
                        // use the first caption line (truncated) instead.
                        let title: String = text
                            .lines()
                            .next()
                            .map(|line| line.chars().take(60).collect::<String>())
                            .unwrap_or_default();
                        let title = if title.trim().is_empty() {
                            "YouTube captions".to_string()
                        } else {
                            title.trim().to_string()
                        };
                        let lang = app.current_lang();
                        add_text(app, &title, "", &lang, &text, "youtube", "");
                        let mut st = state_lock();
                        st.youtube_url.clear();
                    }
                    Err(e) => {
                        app.set_status(e);
                    }
                }
            }
        }
        #[cfg(target_os = "android")]
        {
            let _ = url;
            app.set_status("YouTube captions are desktop-only in this build.");
        }
    }

    // --- Books header card -----------------------------------------------------
    ui.add_space(4.0);
    {
        let mut st = state_lock();
        egui::Frame::new()
            .fill(tokens.panel)
            .stroke(egui::Stroke::new(1.0, tokens.line))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                let books_font = crate::app::heading_font(20.0, &app.data.prefs.theme);
                let title_block = |ui: &mut egui::Ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new("OFFLINE CATALOG")
                                .small()
                                .strong()
                                .color(tokens.muted),
                        );
                        ui.label(
                            egui::RichText::new("Books")
                                .size(20.0)
                                .strong()
                                .font(books_font.clone())
                                .color(tokens.ink),
                        );
                    });
                };
                if compact {
                    // Pocket: stack controls under the title. The desktop
                    // right-to-left group is wider than a phone screen and
                    // paints over the title / off the left edge.
                    ui.vertical(|ui| {
                        title_block(ui);
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{total_texts} texts · {total_words} words · {due_count} due"
                                ))
                                .color(tokens.muted),
                            );
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Review due").color(tokens.accent),
                                    )
                                    .fill(egui::Color32::TRANSPARENT)
                                    .stroke(egui::Stroke::new(1.0, tokens.accent)),
                                )
                                .clicked()
                            {
                                app.goto(View::Flashcards);
                            }
                            ui.add(
                                egui::TextEdit::singleline(&mut st.search)
                                    .hint_text(tr(
                                        app,
                                        "library.searchPlaceholder",
                                        "Search title, author, text…",
                                    ))
                                    .desired_width(ui.available_width().min(220.0)),
                            );
                        });
                    });
                } else {
                    ui.horizontal_wrapped(|ui| {
                        title_block(ui);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // Right-to-left: search ends up rightmost.
                            ui.add(
                                egui::TextEdit::singleline(&mut st.search)
                                    .hint_text(tr(
                                        app,
                                        "library.searchPlaceholder",
                                        "Search title, author, text…",
                                    ))
                                    .desired_width(220.0),
                            );
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Review due").color(tokens.accent),
                                    )
                                    .fill(egui::Color32::TRANSPARENT)
                                    .stroke(egui::Stroke::new(1.0, tokens.accent)),
                                )
                                .clicked()
                            {
                                app.goto(View::Flashcards);
                            }
                            ui.label(
                                egui::RichText::new(format!(
                                    "{total_texts} texts · {total_words} words · {due_count} due"
                                ))
                                .color(tokens.muted),
                            );
                        });
                    });
                }
            });
    }
    ui.add_space(12.0);

    // --- Book cards grid -------------------------------------------------------
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if rows.is_empty() {
                ui.label(&empty_msg);
                return;
            }
            // Equal columns (production book-card grid at desktop widths; a
            // single column when compact/Pocket). `ui.columns` bounds each
            // column to its share of the scroll width; egui::Grid let card
            // content overflow under the import panel, and
            // allocate_ui_with_layout with infinite height made this scroll
            // area render nothing at all.
            let num_columns = if compact { 1 } else { 2 };
            ui.columns(num_columns, |columns| {
                for col_offset in 0..num_columns {
                    let ui = &mut columns[col_offset];
                    for (index, row) in rows
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| i % num_columns == col_offset)
                    {
                        let armed = {
                            let st = state_lock();
                            st.confirming_delete.as_deref() == Some(row.id.as_str())
                        };
                        // Cell flags: the footer buttons live inside nested
                        // egui closures (frame + menu), which cannot move
                        // plain locals (reader toolbar pattern).
                        let open_clicked = std::cell::Cell::new(false);
                        let delete_clicked = std::cell::Cell::new(false);
                        let confirm_clicked = std::cell::Cell::new(false);
                        let cancel_clicked = std::cell::Cell::new(false);
                        // Card frame mirroring the production book cards (panel fill,
                        // hairline border, rounded corners). The columns child
                        // bounds this to the column width; no allocate wrapper
                        // (its left-to-right layout pushed the footer beside
                        // the text and overflowed the column).
                        egui::Frame::new()
                            .fill(tokens.panel)
                            .stroke(egui::Stroke::new(1.0, tokens.line))
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(16))
                            .show(ui, |ui| {
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                                ui.horizontal(|ui| {
                                    // Generated cover placeholder (production built-in books
                                    // have real covers; user texts get a tinted initial tile).
                                    if !compact {
                                        let (cover_rect, _) = ui.allocate_exact_size(
                                            egui::vec2(76.0, 104.0),
                                            egui::Sense::hover(),
                                        );
                                        let hash = row.id.bytes().fold(0u32, |a, b| {
                                            a.wrapping_mul(31).wrapping_add(b as u32)
                                        });
                                        let base = egui::Color32::from_rgb(
                                            70 + (hash % 120) as u8,
                                            90 + ((hash >> 8) % 110) as u8,
                                            120 + ((hash >> 16) % 110) as u8,
                                        )
                                        .gamma_multiply(0.85);
                                        let p = ui.painter().clone();
                                        p.rect_filled(
                                            cover_rect,
                                            egui::CornerRadius::same(4),
                                            base,
                                        );
                                        let bottom = egui::Rect::from_min_max(
                                            cover_rect.left_bottom() + egui::vec2(0.0, -18.0),
                                            cover_rect.right_bottom(),
                                        );
                                        p.rect_filled(
                                            bottom,
                                            egui::CornerRadius::same(4),
                                            base.gamma_multiply(0.55),
                                        );
                                        let initial =
                                            row.title.chars().next().unwrap_or('?').to_string();
                                        p.text(
                                            cover_rect.center(),
                                            egui::Align2::CENTER_CENTER,
                                            initial,
                                            egui::FontId::proportional(28.0),
                                            egui::Color32::WHITE,
                                        );
                                        ui.add_space(12.0);
                                    }
                                    ui.vertical(|ui| {
                                        if !row.level.trim().is_empty() {
                                            ui.label(
                                                egui::RichText::new(row.level.clone())
                                                    .small()
                                                    .strong()
                                                    .color(tokens.accent)
                                                    .background_color(tokens.panel_strong),
                                            );
                                            ui.add_space(4.0);
                                        }
                                        ui.label(
                                            egui::RichText::new(row.title.clone())
                                                .strong()
                                                .font(crate::app::heading_font(
                                                    16.5,
                                                    &app.data.prefs.theme,
                                                ))
                                                .size(16.5)
                                                .color(tokens.ink),
                                        );
                                        let sub = if !row.author.trim().is_empty() {
                                            row.author.clone()
                                        } else {
                                            row.kind.clone()
                                        };
                                        if !sub.trim().is_empty() {
                                            ui.label(
                                                egui::RichText::new(sub)
                                                    .size(13.0)
                                                    .color(tokens.muted),
                                            );
                                        }
                                        if !row.description.is_empty() {
                                            ui.add_space(4.0);
                                            ui.label(
                                                egui::RichText::new(row.description.clone())
                                                    .size(13.0)
                                                    .color(tokens.muted),
                                            );
                                        }
                                        ui.add_space(6.0);
                                        ui.horizontal_wrapped(|ui| {
                                            stat_label(
                                                ui,
                                                row.known_pct,
                                                "known/ignored",
                                                tokens.green,
                                                tokens.muted,
                                            );
                                            stat_label(
                                                ui,
                                                row.learning_pct,
                                                "learning",
                                                tokens.blue,
                                                tokens.muted,
                                            );
                                            stat_label(
                                                ui,
                                                row.new_pct,
                                                "new",
                                                tokens.amber,
                                                tokens.muted,
                                            );
                                        });
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} word occurrences · {} unique words",
                                                row.words, row.unique_words
                                            ))
                                            .small()
                                            .color(tokens.muted),
                                        );
                                        ui.add_space(4.0);
                                        ui.add(
                                            egui::ProgressBar::new(row.progress_pct as f32 / 100.0)
                                                .desired_width(ui.available_width())
                                                .fill(tokens.accent),
                                        );
                                    });
                                });
                                ui.add_space(8.0);
                                // Footer: full-width-ish Read + overflow menu
                                // (or the two-step delete confirm while armed).
                                ui.horizontal_wrapped(|ui| {
                                    let reserved = if armed { 190.0 } else { 48.0 };
                                    let read_width = (ui.available_width() - reserved).max(90.0);
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("Read")
                                                    .strong()
                                                    .color(tokens.accent_ink),
                                            )
                                            .fill(tokens.accent)
                                            .min_size(egui::vec2(read_width, 38.0)),
                                        )
                                        .clicked()
                                    {
                                        open_clicked.set(true);
                                    }
                                    if armed {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(tr(
                                                        app,
                                                        "library.removeConfirmButton",
                                                        "Confirm delete?",
                                                    ))
                                                    .color(egui::Color32::RED),
                                                )
                                                .min_size(egui::vec2(140.0, 38.0)),
                                            )
                                            .clicked()
                                        {
                                            confirm_clicked.set(true);
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(tr(
                                                    app,
                                                    "library.moveCancel",
                                                    "Cancel",
                                                ))
                                                .min_size(egui::vec2(80.0, 38.0)),
                                            )
                                            .clicked()
                                        {
                                            cancel_clicked.set(true);
                                        }
                                    } else {
                                        ui.menu_button(
                                            egui::RichText::new("...").color(tokens.muted),
                                            |ui| {
                                                if ui
                                                    .button(
                                                        egui::RichText::new("Delete")
                                                            .color(tokens.red),
                                                    )
                                                    .clicked()
                                                {
                                                    delete_clicked.set(true);
                                                }
                                            },
                                        );
                                    }
                                });
                            });

                        if open_clicked.get() {
                            app.selected_text_id = Some(row.id.clone());
                            app.goto(View::Reader);
                        } else if confirm_clicked.get() {
                            let was_selected =
                                app.selected_text_id.as_deref() == Some(row.id.as_str());
                            app.data.remove_text(&row.id);
                            if was_selected {
                                app.selected_text_id = None;
                            }
                            {
                                let mut st = state_lock();
                                if st.confirming_delete.as_deref() == Some(row.id.as_str()) {
                                    st.confirming_delete = None;
                                }
                            }
                            app.save();
                            app.set_status(tr(app, "toast.textRemoved", "Text removed."));
                        } else if delete_clicked.get() {
                            let mut st = state_lock();
                            st.confirming_delete = Some(row.id.clone());
                        } else if cancel_clicked.get() {
                            let mut st = state_lock();
                            if st.confirming_delete.as_deref() == Some(row.id.as_str()) {
                                st.confirming_delete = None;
                            }
                        }
                        ui.add_space(16.0);
                    }
                }
            });
        });
}
