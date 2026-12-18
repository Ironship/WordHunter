//! Discover view: Project Gutenberg catalog search via the Gutendex API.
//!
//! Mirrors production (`src/web/js/discover/gutendex.ts` +
//! `src/web/js/views/discover.ts`): `GET https://gutendex.com/books/` with
//! `search`, `languages` (production always passes the current learning
//! language, `effectiveLearningLanguage(...).split("-")[0]`) and `page=1`
//! parameters; production also defaults to `sort=popular` ("top" books when
//! the query is empty). Book text comes from the formats map
//! (`text/plain; charset=utf-8`, else any `text/plain*` key), falling back
//! to the Gutenberg cache URL as in production `book-actions/sources.ts`.
//!
//! Network work runs on a background `std::thread` per request; results are
//! handed back over an `mpsc` channel stored in the view state and polled
//! each frame (with `request_repaint` while pending).

use crate::app::{tokens_for, View, WordHunterApp};
use crate::model::{now_iso, TextDoc};
use eframe::egui;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// Upper bound for a downloaded book text (production streams lazily; the
/// native experiment adds the whole text to the library, so cap it).
const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;
const GUTENDEX_URL: &str = "https://gutendex.com/books/";

#[derive(Debug, Clone, Default, Deserialize)]
struct GutendexAuthor {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct GutendexBook {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    authors: Vec<GutendexAuthor>,
    #[serde(default)]
    formats: BTreeMap<String, String>,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default)]
    download_count: i64,
}

#[derive(Debug, Default, Deserialize)]
struct GutendexResponse {
    #[serde(default)]
    results: Vec<GutendexBook>,
    #[serde(default)]
    count: Option<usize>,
}

struct SearchOutcome {
    count: usize,
    results: Vec<GutendexBook>,
}

struct DownloadOutcome {
    book: GutendexBook,
    content: String,
}

#[derive(Default)]
struct DiscoverState {
    query: String,
    results: Vec<GutendexBook>,
    searched: bool,
    status: String,
    pending_search: Option<Receiver<Result<SearchOutcome, String>>>,
    pending_download: Option<Receiver<Result<DownloadOutcome, String>>>,
    downloading_id: Option<i64>,
}

static STATE: OnceLock<Mutex<DiscoverState>> = OnceLock::new();

fn state_lock() -> MutexGuard<'static, DiscoverState> {
    STATE
        .get_or_init(|| Mutex::new(DiscoverState::default()))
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

fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Gutendex language code for the current learning language
/// (production: `effectiveLearningLanguage(...).split("-")[0]`).
fn gutendex_language(app: &WordHunterApp) -> String {
    app.current_lang()
        .split('-')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase()
}

fn search_url(query: &str, language: &str) -> String {
    let mut params: Vec<String> = Vec::new();
    let query = query.trim();
    if !query.is_empty() {
        params.push(format!("search={}", percent_encode(query)));
    }
    if !language.is_empty() {
        params.push(format!("languages={}", percent_encode(language)));
    }
    // Production's default sort; with no query this yields the top books.
    params.push("sort=popular".to_string());
    params.push("page=1".to_string());
    format!("{GUTENDEX_URL}?{}", params.join("&"))
}

fn pick_text_url(book: &GutendexBook) -> String {
    if let Some(url) = book.formats.get("text/plain; charset=utf-8") {
        return url.clone();
    }
    if let Some((_, url)) = book
        .formats
        .iter()
        .find(|(key, _)| key.starts_with("text/plain"))
    {
        return url.clone();
    }
    // Production fallback (book-actions/sources.ts).
    format!(
        "https://www.gutenberg.org/cache/epub/{}/pg{}.txt",
        book.id, book.id
    )
}

fn author_names(book: &GutendexBook) -> String {
    book.authors
        .iter()
        .map(|a| a.name.trim())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Generated cover placeholder tile (64×88): tinted gradient block + book
/// initial, hashed from the Gutendex id like the library view covers.
fn draw_cover_tile(ui: &mut egui::Ui, seed: &str, title: &str) {
    let (cover_rect, _) = ui.allocate_exact_size(egui::vec2(64.0, 88.0), egui::Sense::hover());
    let hash = seed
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
    let initial = title.trim().chars().next().unwrap_or('?').to_string();
    p.text(
        cover_rect.center(),
        egui::Align2::CENTER_CENTER,
        initial,
        egui::FontId::proportional(24.0),
        egui::Color32::WHITE,
    );
}

fn first_author(book: &GutendexBook) -> String {
    book.authors
        .iter()
        .map(|a| a.name.trim())
        .find(|name| !name.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// Runs on a background thread: GET the Gutendex search page and parse it.
fn fetch_search(url: String) -> Result<SearchOutcome, String> {
    let resp = ureq::get(&url).call().map_err(|e| e.to_string())?;
    let body = resp.into_string().map_err(|e| e.to_string())?;
    let parsed: GutendexResponse =
        serde_json::from_str(&body).map_err(|e| format!("Invalid Gutendex response: {e}"))?;
    let count = parsed.count.unwrap_or_else(|| parsed.results.len());
    Ok(SearchOutcome {
        count,
        results: parsed.results,
    })
}

/// Runs on a background thread: download a book's plain text (capped).
/// `into_reader` + `take` bounds the read instead of loading unbounded text.
fn fetch_book_text(book: GutendexBook, url: String) -> Result<DownloadOutcome, String> {
    let resp = ureq::get(&url).call().map_err(|e| e.to_string())?;
    let reader = resp.into_reader();
    let mut bytes = Vec::new();
    reader
        .take(MAX_TEXT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_TEXT_BYTES {
        bytes.truncate(MAX_TEXT_BYTES as usize);
    }
    // Lossy: a truncated multi-byte character at the cap boundary is fine.
    let content = String::from_utf8_lossy(&bytes).into_owned();
    if content.trim().is_empty() {
        return Err("Downloaded text is empty.".to_string());
    }
    Ok(DownloadOutcome { book, content })
}

fn start_search(query: String, language: String) {
    let url = search_url(&query, &language);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_search(url));
    });
    let mut st = state_lock();
    st.pending_search = Some(rx);
    st.results.clear();
    st.searched = false;
    st.status.clear();
}

fn start_download(book: GutendexBook) {
    let url = pick_text_url(&book);
    let downloading_id = book.id;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_book_text(book, url));
    });
    let mut st = state_lock();
    st.pending_download = Some(rx);
    st.downloading_id = Some(downloading_id);
    st.status = "Downloading…".to_string();
}

/// Polls pending receivers; returns a finished download for the caller to
/// insert into `app.data` outside the state lock.
fn poll_pending(app: &WordHunterApp) -> Option<DownloadOutcome> {
    let mut downloaded = None;

    let search_rx = state_lock().pending_search.take();
    if let Some(rx) = search_rx {
        match rx.try_recv() {
            Ok(Ok(outcome)) => {
                let count = outcome.count;
                let mut st = state_lock();
                st.results = outcome.results;
                st.searched = true;
                let query = st.query.trim().to_string();
                st.status = if query.is_empty() {
                    format!("{count} · (popular)")
                } else {
                    format!("{count} · „{query}”")
                };
            }
            Ok(Err(e)) => {
                let mut st = state_lock();
                st.results.clear();
                st.searched = true;
                st.status = format!(
                    "{} {e}",
                    tr(app, "discover.error", "Could not fetch results. Try again.")
                );
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                state_lock().pending_search = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let mut st = state_lock();
                st.searched = true;
                st.status = tr(app, "discover.error", "Could not fetch results. Try again.");
            }
        }
    }

    let download_rx = state_lock().pending_download.take();
    if let Some(rx) = download_rx {
        match rx.try_recv() {
            Ok(Ok(outcome)) => {
                let mut st = state_lock();
                st.downloading_id = None;
                st.status.clear();
                downloaded = Some(outcome);
            }
            Ok(Err(e)) => {
                let mut st = state_lock();
                st.downloading_id = None;
                st.status = format!("Download failed: {e}");
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                state_lock().pending_download = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let mut st = state_lock();
                st.downloading_id = None;
                st.status = "Download failed: worker stopped.".to_string();
            }
        }
    }

    downloaded
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let tokens = tokens_for(&app.data.prefs.theme);
    let language = gutendex_language(app);

    // --- Poll background workers -------------------------------------------
    if let Some(outcome) = poll_pending(app) {
        let lang = app.current_lang();
        let book_id = format!("gutendex-{}", outcome.book.id);
        if app.data.texts.iter().any(|t| t.id == book_id) {
            state_lock().status = tr(app, "discover.added", "In library");
        } else {
            let title = outcome.book.title.clone();
            let now = now_iso();
            app.data.ensure_profile(&lang, &lang);
            app.data.texts.push(TextDoc {
                id: book_id.clone(),
                title: title.clone(),
                author: first_author(&outcome.book),
                language: lang,
                level: String::new(),
                content: outcome.content,
                kind: "gutenberg".to_string(),
                created_at: now.clone(),
                updated_at: now,
                position_chars: 0,
            });
            app.selected_text_id = Some(book_id);
            app.save();
            app.set_status(format!(
                "{}: {}",
                tr(app, "toast.textAdded", "Text added to library"),
                title
            ));
            app.goto(View::Reader);
            return;
        }
    }

    let (is_searching, is_downloading) = {
        let st = state_lock();
        (st.pending_search.is_some(), st.pending_download.is_some())
    };
    if is_searching || is_downloading {
        ui.ctx().request_repaint();
    }

    // --- Top card: intro, Gutendex note, search row ---------------------------
    let mut search_clicked = false;
    egui::Frame::new()
        .fill(tokens.panel)
        .stroke(egui::Stroke::new(1.0, tokens.line))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(tr(app, "discover.heading", "Book search"))
                    .strong().font(crate::app::heading_font(17.0, &app.data.prefs.theme))
                    .size(17.0)
                    .color(tokens.ink),
            );
            ui.label(
                egui::RichText::new(tr(
                    app,
                    "discover.infoBody",
                    "Search uses the open gutendex.com API. Once added, metadata is stored locally and the text is fetched from Project Gutenberg on demand.",
                ))
                .small()
                .color(tokens.muted),
            );
            if language.is_empty() {
                ui.label(
                    egui::RichText::new("Searching Project Gutenberg (gutendex.com) — no language filter.")
                        .small()
                        .color(tokens.muted),
                );
            } else {
                ui.label(
                    egui::RichText::new(format!(
                        "Searching Project Gutenberg (gutendex.com) · language filter: {language}"
                    ))
                    .small()
                    .color(tokens.muted),
                );
            }
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(tr(
                    app,
                    "discover.queryLabel",
                    "Search by author, title, topic",
                ))
                .small()
                .color(tokens.muted),
            );
            ui.add_space(4.0);
            {
                let mut st = state_lock();
                ui.horizontal(|ui| {
                    let input_width = (ui.available_width() - 110.0).max(160.0);
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut st.query)
                            .hint_text(tr(
                                app,
                                "discover.queryPlaceholder",
                                "e.g. Goethe, Märchen, Schiller...",
                            ))
                            .desired_width(input_width),
                    );
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        search_clicked = true;
                    }
                    if ui
                        .add_enabled(
                            !is_searching,
                            egui::Button::new(
                                egui::RichText::new(tr(app, "discover.submit", "Search"))
                                    .strong()
                                    .color(tokens.accent_ink),
                            )
                            .fill(tokens.accent),
                        )
                        .clicked()
                    {
                        search_clicked = true;
                    }
                });
            }

            if is_searching {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    ui.label(tr(
                        app,
                        "discover.loading",
                        "Searching the Project Gutenberg catalog…",
                    ));
                });
            }
            if is_downloading {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    ui.label("Downloading…");
                });
            }
            {
                let status = state_lock().status.clone();
                if !status.is_empty() {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(status).small().color(tokens.muted));
                }
            }
        });
    if search_clicked {
        let query = state_lock().query.clone();
        start_search(query, language.clone());
    }
    ui.add_space(10.0);

    // --- Results -------------------------------------------------------------
    let (results, searched) = {
        let st = state_lock();
        (st.results.clone(), st.searched)
    };
    let downloading_id = state_lock().downloading_id;

    let mut download_request: Option<GutendexBook> = None;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if results.is_empty() {
                if !is_searching {
                    if searched {
                        ui.label(tr(app, "discover.noResults", "No results for the given phrase."));
                    } else {
                        ui.label(tr(
                            app,
                            "discover.emptyPrompt",
                            "Enter a phrase and click “Search” to query the Project Gutenberg catalog.",
                        ));
                    }
                }
                return;
            }
            for book in &results {
                let gutendex_id = format!("gutendex-{}", book.id);
                let in_library = app.data.texts.iter().any(|t| t.id == gutendex_id);
                let this_downloading = downloading_id == Some(book.id);
                let authors = author_names(book);
                let downloads_text = tr(app, "discover.downloads", "{n} downloads")
                    .replace("{n}", &book.download_count.to_string());
                let languages = book.languages.join(", ");

                egui::Frame::new()
                    .fill(tokens.panel)
                    .stroke(egui::Stroke::new(1.0, tokens.line))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            draw_cover_tile(ui, &gutendex_id, &book.title);
                            ui.add_space(12.0);
                            ui.vertical(|ui| {
                                ui.label(
                                    egui::RichText::new(if book.title.trim().is_empty() {
                                        "—".to_string()
                                    } else {
                                        book.title.clone()
                                    })
                                    .strong().font(crate::app::heading_font(16.0, &app.data.prefs.theme))
                                    .size(16.0)
                                    .color(tokens.ink),
                                );
                                ui.label(
                                    egui::RichText::new(if authors.is_empty() {
                                        "—".to_string()
                                    } else {
                                        authors
                                    })
                                    .size(13.0)
                                    .color(tokens.muted),
                                );
                                let gutenberg_tag =
                                    tr(app, "discover.sourceGutenberg", "Gutenberg #{id}")
                                        .replace("{id}", &book.id.to_string());
                                let mut meta = format!("{downloads_text} · {gutenberg_tag}");
                                if !languages.is_empty() {
                                    meta = format!("{meta} · {languages}");
                                }
                                ui.label(
                                    egui::RichText::new(meta).small().color(tokens.muted),
                                );
                                ui.add_space(6.0);
                                if in_library {
                                    ui.add_enabled(
                                        false,
                                        egui::Button::new(tr(
                                            app,
                                            "discover.added",
                                            "In library",
                                        )),
                                    );
                                } else if this_downloading {
                                    ui.add_enabled(
                                        false,
                                        egui::Button::new("Downloading…"),
                                    );
                                } else if ui
                                    .add_enabled(
                                        !is_downloading,
                                        egui::Button::new(
                                            egui::RichText::new("Download")
                                                .strong()
                                                .color(tokens.accent_ink),
                                        )
                                        .fill(tokens.accent),
                                    )
                                    .clicked()
                                {
                                    download_request = Some(book.clone());
                                }
                            });
                        });
                    });
                ui.add_space(10.0);
            }
        });

    if let Some(book) = download_request {
        start_download(book);
    }
}
