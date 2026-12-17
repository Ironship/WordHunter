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
    language: String,
    level: String,
    kind: String,
    words: usize,
    chars: usize,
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

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    // Page title/eyebrow come from the app shell header.
    ui.add_space(4.0);

    // --- Summary row -------------------------------------------------------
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
    let current_lang = app.current_lang();
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("{} texts", total_texts));
        ui.separator();
        ui.label(format!("{} words ({})", total_words, current_lang));
        ui.separator();
        ui.label(format!("{} due", due_count));
        if ui.button("Review due").clicked() {
            app.goto(View::Flashcards);
        }
    });
    ui.add_space(4.0);

    // --- Search ------------------------------------------------------------
    {
        let mut st = state_lock();
        ui.horizontal(|ui| {
            ui.label(tr(app, "library.search", "Search"));
            ui.add(
                egui::TextEdit::singleline(&mut st.search)
                    .hint_text(tr(
                        app,
                        "library.searchPlaceholder",
                        "Search title, author, text…",
                    ))
                    .desired_width(ui.available_width()),
            );
        });
    }
    ui.add_space(4.0);

    // --- Import file -------------------------------------------------------
    if ui
        .button(tr(app, "import.fileLabel", "Import file…"))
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
    ui.add_space(4.0);

    // --- Add text form (collapsible) ---------------------------------------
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

    let mut add_request: Option<(String, String, String, String, String)> = None;
    let mut youtube_request: Option<String> = None;
    egui::CollapsingHeader::new(tr(app, "import.heading", "Add text"))
        .default_open(false)
        .show(ui, |ui| {
            let mut st = state_lock();
            ui.label(tr(app, "import.title", "Title"));
            ui.add(
                egui::TextEdit::singleline(&mut st.new_title)
                    .hint_text(tr(app, "import.titlePlaceholder", "e.g. Lesson 1"))
                    .desired_width(ui.available_width()),
            );
            ui.label(tr(app, "import.author", "Author (optional)"));
            ui.add(
                egui::TextEdit::singleline(&mut st.new_author)
                    .hint_text(tr(app, "import.authorPlaceholder", "e.g. Heinrich Böll"))
                    .desired_width(ui.available_width()),
            );
            ui.label("Language");
            ui.add(
                egui::TextEdit::singleline(&mut st.new_language)
                    .hint_text("de, en, fr…")
                    .desired_width(ui.available_width()),
            );
            ui.label("Level (optional)");
            ui.add(
                egui::TextEdit::singleline(&mut st.new_level)
                    .hint_text("A1, B1…")
                    .desired_width(120.0),
            );
            ui.label(tr(app, "import.text", "Text"));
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
            if ui
                .button(tr(app, "import.submit", "Add to library"))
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
            ui.add_space(8.0);
            ui.label("YouTube URL");
            ui.add(
                egui::TextEdit::singleline(&mut st.youtube_url)
                    .hint_text("https://www.youtube.com/watch?v=…")
                    .desired_width(ui.available_width()),
            );
            if ui.button("Import YouTube captions").clicked() {
                youtube_request = Some(st.youtube_url.clone());
            }
        });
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

    ui.separator();

    // --- Text list ----------------------------------------------------------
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
            RowData {
                id: t.id.clone(),
                title: if t.title.trim().is_empty() {
                    untitled.clone()
                } else {
                    t.title.clone()
                },
                author: t.author.clone(),
                language: t.language.clone(),
                level: t.level.clone(),
                kind: t.kind.clone(),
                words: t.content.split_whitespace().count(),
                chars,
                progress_pct,
            }
        })
        .collect();

    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if rows.is_empty() {
                ui.label(&empty_msg);
                return;
            }
            for row in &rows {
                let armed = {
                    let st = state_lock();
                    st.confirming_delete.as_deref() == Some(row.id.as_str())
                };
                let mut open_clicked = false;
                let mut delete_clicked = false;
                let mut confirm_clicked = false;
                let mut cancel_clicked = false;
                // Card frame mirroring the production book cards (panel fill,
                // hairline border, rounded corners).
                egui::Frame::new()
                    .fill(tokens.panel)
                    .stroke(egui::Stroke::new(1.0, tokens.line))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            // Generated cover placeholder (production built-in books
                            // have real covers; user texts get a tinted initial tile).
                            let (cover_rect, _) = ui
                                .allocate_exact_size(egui::vec2(54.0, 72.0), egui::Sense::hover());
                            let hash = row
                                .id
                                .bytes()
                                .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
                            let base = egui::Color32::from_rgb(
                                70 + (hash % 120) as u8,
                                90 + ((hash >> 8) % 110) as u8,
                                120 + ((hash >> 16) % 110) as u8,
                            )
                            .gamma_multiply(0.85);
                            let p = ui.painter();
                            p.rect_filled(cover_rect, egui::CornerRadius::same(4), base);
                            let bottom = egui::Rect::from_min_max(
                                cover_rect.left_bottom() + egui::vec2(0.0, -18.0),
                                cover_rect.right_bottom(),
                            );
                            p.rect_filled(
                                bottom,
                                egui::CornerRadius::same(4),
                                base.gamma_multiply(0.55),
                            );
                            let initial = row.title.chars().next().unwrap_or('?').to_string();
                            p.text(
                                cover_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                initial,
                                egui::FontId::proportional(24.0),
                                egui::Color32::WHITE,
                            );
                            ui.add_space(12.0);
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        egui::RichText::new(row.title.clone())
                                            .strong()
                                            .size(16.0)
                                            .color(tokens.ink),
                                    );
                                    if !row.language.trim().is_empty() {
                                        ui.label(
                                            egui::RichText::new(format!("[{}]", row.language))
                                                .small(),
                                        );
                                    }
                                    if !row.level.trim().is_empty() {
                                        ui.label(
                                            egui::RichText::new(row.level.clone())
                                                .small()
                                                .strong()
                                                .color(tokens.accent)
                                                .background_color(tokens.panel_strong),
                                        );
                                    }
                                    if !row.kind.trim().is_empty() {
                                        ui.label(egui::RichText::new(row.kind.clone()).small());
                                    }
                                    if !row.author.trim().is_empty() {
                                        ui.label(row.author.clone());
                                    }
                                });

                                ui.horizontal_wrapped(|ui| {
                                    ui.add(
                                        egui::ProgressBar::new(row.progress_pct as f32 / 100.0)
                                            .desired_width(150.0)
                                            .fill(tokens.accent),
                                    );
                                    ui.label(format!(
                                        "{}% · {} words · {} chars",
                                        row.progress_pct, row.words, row.chars
                                    ));
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("Read")
                                                    .strong()
                                                    .color(tokens.accent_ink),
                                            )
                                            .fill(tokens.accent)
                                            .min_size(egui::vec2(110.0, 30.0)),
                                        )
                                        .clicked()
                                    {
                                        open_clicked = true;
                                    }
                                    if armed {
                                        if ui
                                            .button(
                                                egui::RichText::new(tr(
                                                    app,
                                                    "library.removeConfirmButton",
                                                    "Confirm delete?",
                                                ))
                                                .color(egui::Color32::RED),
                                            )
                                            .clicked()
                                        {
                                            confirm_clicked = true;
                                        }
                                        if ui
                                            .button(tr(app, "library.moveCancel", "Cancel"))
                                            .clicked()
                                        {
                                            cancel_clicked = true;
                                        }
                                    } else if ui.button("Delete").clicked() {
                                        delete_clicked = true;
                                    }
                                });
                            });
                        });
                    });
                ui.add_space(10.0);

                if open_clicked {
                    app.selected_text_id = Some(row.id.clone());
                    app.goto(View::Reader);
                } else if confirm_clicked {
                    let was_selected = app.selected_text_id.as_deref() == Some(row.id.as_str());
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
                } else if delete_clicked {
                    let mut st = state_lock();
                    st.confirming_delete = Some(row.id.clone());
                } else if cancel_clicked {
                    let mut st = state_lock();
                    if st.confirming_delete.as_deref() == Some(row.id.as_str()) {
                        st.confirming_delete = None;
                    }
                }
            }
        });
}
