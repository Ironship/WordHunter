//! Library view: summary, search, text list, paste-to-add form, file import.

use crate::app::{View, WordHunterApp};
use crate::model::{now_iso, TextDoc, VocabStatus, WordEntry};
use eframe::egui;
use std::path::Path;
use std::sync::{mpsc, Mutex, MutexGuard, OnceLock};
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
    /// In-flight WoW post-import auto-translation batch (key -> translation).
    wow_translate_rx: Option<mpsc::Receiver<Vec<(String, String)>>>,
    /// In-flight YouTube caption download (worker thread running
    /// `youtube_captions_for_track`); polled in `show()` so the UI stays
    /// responsive while yt-dlp runs.
    youtube_rx: Option<mpsc::Receiver<Result<String, String>>>,
    youtube_loading: bool,
    /// In-flight YouTube track listing (`youtube_video_tracks` worker);
    /// its result opens the track picker (or downloads a lone track).
    youtube_listing_rx: Option<mpsc::Receiver<Result<crate::import_formats::YtVideoInfo, String>>>,
    youtube_listing: bool,
    /// (title, author, thumbnail_url) from the listing step, applied to
    /// the created book when the download completes.
    youtube_pending_meta: Option<(String, String, String)>,
    /// Track-picker dialog state (production track selection).
    youtube_picker_open: bool,
    youtube_picker_url: String,
    youtube_picker_info: Option<crate::import_formats::YtVideoInfo>,
    youtube_picker_selected: usize,
    /// Edit-book dialog drafts (production `edit-modal.ts`): fields
    /// are cloned from the TextDoc on open; `edit_original` is the
    /// joined snapshot used for dirty checks on close.
    edit_open: bool,
    edit_id: Option<String>,
    edit_title: String,
    edit_author: String,
    edit_tags: String,
    edit_level: String,
    edit_cover: String,
    edit_text: String,
    edit_text_readonly: bool,
    edit_original: String,
    edit_confirm_close: bool,
    /// Header filters (production `state.filters.library*`): level
    /// ("all" | A1..C2), archive status ("active" | "archived" | "all")
    /// and sort key + reverse toggle.
    level_filter: String,
    archive_filter: String,
    sort_key: String,
    sort_reverse: bool,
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
    cover_url: String,
    kind: String,
    description: String,
    words: usize,
    unique_words: usize,
    known_pct: usize,
    learning_pct: usize,
    new_pct: usize,
    /// Occurrence counts behind the percentages (known+ignored combined,
    /// like production's card stats).
    known_count: usize,
    learning_count: usize,
    new_count: usize,
    /// Publication/creation year for the "By date" sort (0 = unknown).
    year: i64,
    archived: bool,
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
    cover_url: &str,
    source_path: &str,
    pdf_ocr_pages: Vec<crate::model::PdfOcrPage>,
    pdf_ocr_engine: &str,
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
        tags: Vec::new(),
        cover_url: cover_url.to_string(),
        content: content.to_string(),
        source_path: source_path.to_string(),
        kind: kind.to_string(),
        created_at: now.clone(),
        updated_at: now,
        position_chars: 0,
        pdf_ocr_pages,
        pdf_ocr_engine: pdf_ocr_engine.to_string(),
    });
    app.selected_text_id = Some(id);
    app.save();
    app.set_status(format!(
        "{}: {}",
        // The locale string ends with a period ("Text added to library.");
        // trim it so the ": title" suffix does not read "library.: title".
        tr(app, "toast.textAdded", "Text added to library").trim_end_matches('.'),
        title
    ));
    app.goto(View::Reader);
}

/// Cap for the post-import auto-translation batch (production translates
/// every collected entry; native bounds the background work).
const WOW_AUTO_TRANSLATE_CAP: usize = 50;

/// Import a WordHunterWoW SavedVariables (.lua) file: vocabulary rows merged
/// into the current (German-only, as in production) profile following
/// `mergeWordHunterWowEntry` in `wow-addon-format.ts`. Existing entries keep
/// their SRS scheduling; status/translation/note are only taken from the
/// import when the imported change is at least as new as the local one (or
/// the local field is empty). The row's quest context becomes the entry's
/// `example` sentence (production prepends it to `examples`, which the
/// native store maps onto the single `example` field).
fn import_wow_addon(app: &mut WordHunterApp, path: &Path) {
    // Production checks the size before the German-profile gate.
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > crate::import_formats::MAX_WOW_IMPORT_BYTES as u64 {
            app.set_status(tr(
                app,
                "toast.wowImportTooLarge",
                "The WordHunterWoW file is too large.",
            ));
            return;
        }
    }
    if app.current_lang() != "de" {
        app.set_status(tr(
            app,
            "toast.wowImportGermanProfile",
            "Select the German learning profile before importing WordHunterWoW words.",
        ));
        return;
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            app.set_status(format!("Could not import file: {e}"));
            return;
        }
    };
    let source = String::from_utf8_lossy(&bytes);
    let rows = match crate::import_formats::wow_addon_entries(&source) {
        Ok(rows) => rows,
        Err(e) => {
            app.set_status(e);
            return;
        }
    };
    if rows.is_empty() {
        app.set_status(
            tr(
                app,
                "toast.wowImportDone",
                "Imported or updated {count} words from WordHunterWoW.",
            )
            .replace("{count}", "0"),
        );
        return;
    }

    // Production's resolveVocabularyKey: an existing key normalizing to the
    // same canonical key wins over the canonical key itself.
    let mut alias: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    if let Some(profile) = app.data.profile() {
        for key in profile.vocab.keys() {
            let canon = crate::tokenizer::vocabulary_word_key(key, "de");
            if !canon.is_empty() {
                alias.entry(canon).or_insert_with(|| key.clone());
            }
        }
    }

    let mut changed = 0usize;
    // Post-import auto-translation candidates (production
    // `translationKeys`): changed/new entries still lacking a translation.
    let mut translate_candidates: Vec<(String, String)> = Vec::new();
    let mut translate_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for row in &rows {
        let canonical = crate::tokenizer::vocabulary_word_key(&row.word, "de");
        if canonical.is_empty() {
            continue;
        }
        let profile = app.data.profile_mut();
        let key = if profile.vocab.contains_key(&canonical) {
            canonical.clone()
        } else {
            alias
                .get(&canonical)
                .cloned()
                .unwrap_or_else(|| canonical.clone())
        };
        let existed = profile.vocab.contains_key(&key);
        let entry = profile.vocab.entry(key.clone()).or_insert_with(|| {
            let mut fresh = WordEntry::default();
            fresh.word = row.word.clone();
            fresh
        });
        let before = format!("{entry:?}");
        // Snapshots before this row's merge (production's local*Time values).
        // The native entry has no statusUpdatedAt, so updated_at is the
        // local status clock (production's fallback when it is unset).
        let local_updated_at = entry.updated_at.clone();
        let local_updated_ms = if existed {
            wow_iso_ms(&entry.updated_at)
        } else {
            0
        };
        let local_status_ms = local_updated_ms;

        let imported_status_ms = row.status_changed_at * 1000;
        if imported_status_ms >= local_status_ms {
            let status_iso = wow_unix_iso(row.status_changed_at);
            if entry.status == row.status {
                if imported_status_ms > local_updated_ms {
                    entry.updated_at = status_iso;
                }
            } else {
                let previous = entry.status;
                entry.status = row.status;
                if row.status == VocabStatus::Learning && previous != VocabStatus::Learning {
                    entry.learning_started_at = status_iso.clone();
                    // setEntryStatus -> scheduleFirstLearningReview(entry, statusIso)
                    entry.next_date = wow_next_day(&status_iso);
                }
                entry.updated_at = status_iso;
                if local_updated_ms > imported_status_ms {
                    entry.updated_at = local_updated_at.clone();
                }
            }
        }
        if !row.translation.is_empty()
            && (row.updated_at * 1000 >= local_updated_ms || entry.translation.is_empty())
        {
            entry.translation = row.translation.clone();
            entry.updated_at = wow_unix_iso(row.updated_at);
        }
        if !row.note.is_empty()
            && (row.note_updated_at * 1000 >= local_updated_ms || entry.note.is_empty())
        {
            entry.note = row.note.clone();
            entry.updated_at = wow_unix_iso(row.note_updated_at);
        }
        if row.first_seen_at > 0
            && (entry.added_at.is_empty() || row.first_seen_at * 1000 < wow_iso_ms(&entry.added_at))
        {
            entry.added_at = wow_unix_iso(row.first_seen_at);
        }
        // lastSeenAt/encounterCount have no native WordEntry fields.

        let source_context = if !row.context.is_empty() && !row.quest_title.is_empty() {
            format!("[WoW: {}] {}", row.quest_title, row.context)
        } else {
            row.context.clone()
        };
        if let Some(sentence) = wow_sentence_for_word(&source_context, &row.word, &canonical, "de")
        {
            if entry.example != sentence {
                entry.example = sentence;
                entry.updated_at = now_iso();
            }
        }

        let row_changed = format!("{entry:?}") != before;
        if row_changed {
            changed += 1;
        }
        // Production collects every non-ignored entry without a translation
        // after the merge; ignored entries stay untranslated.
        if (row_changed || !existed)
            && entry.status != VocabStatus::Ignored
            && entry.translation.trim().is_empty()
            && translate_candidates.len() < WOW_AUTO_TRANSLATE_CAP
            && translate_seen.insert(key.clone())
        {
            let word = if entry.word.trim().is_empty() {
                row.word.clone()
            } else {
                entry.word.clone()
            };
            if !word.trim().is_empty() {
                translate_candidates.push((key.clone(), word));
            }
        }
    }
    app.save();
    app.set_status(
        tr(
            app,
            "toast.wowImportDone",
            "Imported or updated {count} words from WordHunterWoW.",
        )
        .replace("{count}", &changed.to_string()),
    );
    start_wow_auto_translate(app, translate_candidates);
}

/// Spawn the WoW post-import auto-translation batch: one background thread
/// translating each candidate (de -> prefs locale) sequentially via
/// `reader::translate_text`, mirroring `translator.rs`'s thread+mpsc
/// pattern. Gated on `auto_translate_words` (production
/// `maybeAutoTranslateWord`) and the DeepL-without-key provider gate
/// (reader parity); per-word failures are skipped silently.
fn start_wow_auto_translate(app: &WordHunterApp, candidates: Vec<(String, String)>) {
    if candidates.is_empty() || !app.data.prefs.auto_translate_words {
        return;
    }
    if app
        .data
        .prefs
        .translation_provider
        .trim()
        .eq_ignore_ascii_case("deepl")
        && app.data.prefs.deepl_api_key.trim().is_empty()
    {
        return;
    }
    if state_lock().wow_translate_rx.is_some() {
        return;
    }
    let provider = app.data.prefs.translation_provider.clone();
    let deepl_key = app.data.prefs.deepl_api_key.clone();
    let lm_endpoint = app.data.prefs.lmstudio_endpoint.clone();
    let lm_model = app.data.prefs.lmstudio_model.clone();
    let target = app.data.prefs.locale.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut done: Vec<(String, String)> = Vec::new();
        for (key, word) in candidates {
            if let Ok(translated) = crate::views::reader::translate_text(
                &provider,
                &deepl_key,
                &lm_endpoint,
                &lm_model,
                &word,
                "de",
                &target,
            ) {
                // Production accepts only a non-empty result differing
                // from the display word.
                let translated = translated.trim().to_string();
                if !translated.is_empty() && translated != word.trim() {
                    done.push((key, translated));
                }
            }
        }
        let _ = tx.send(done);
    });
    state_lock().wow_translate_rx = Some(rx);
}

/// Poll the WoW auto-translation batch (called from `show()`); applies
/// results to entries in the de profile that are still untranslated and
/// saves once. Returns whether a batch is still pending.
fn poll_wow_auto_translate(app: &mut WordHunterApp) -> bool {
    let Some(rx) = state_lock().wow_translate_rx.take() else {
        return false;
    };
    match rx.try_recv() {
        Ok(results) => {
            let mut applied = 0usize;
            if let Some(profile) = app.data.profiles.get_mut("de") {
                for (key, translation) in results {
                    if let Some(entry) = profile.vocab.get_mut(&key) {
                        if entry.translation.trim().is_empty() && !translation.trim().is_empty() {
                            entry.translation = translation;
                            entry.updated_at = now_iso();
                            applied += 1;
                        }
                    }
                }
            }
            if applied > 0 {
                app.save();
                app.set_status(
                    tr(
                        app,
                        "toast.wowAutoTranslated",
                        "Auto-translated {count} words from the WordHunterWoW import.",
                    )
                    .replace("{count}", &applied.to_string()),
                );
            }
            false
        }
        Err(mpsc::TryRecvError::Empty) => {
            state_lock().wow_translate_rx = Some(rx);
            true
        }
        Err(mpsc::TryRecvError::Disconnected) => false,
    }
}

/// Spawn the track-listing worker for `url` (60s yt-dlp budget inside).
fn spawn_youtube_listing(app: &mut WordHunterApp, ui: &egui::Ui, url: String) {
    let (tx, rx) = mpsc::channel();
    {
        let mut st = state_lock();
        st.youtube_listing_rx = Some(rx);
        st.youtube_listing = true;
    }
    std::thread::spawn(move || {
        let _ = tx.send(crate::import_formats::youtube_video_tracks(&url));
    });
    app.set_status("Fetching caption tracks…");
    ui.ctx().request_repaint_after_secs(0.25);
}

/// Spawn the caption download worker for one chosen track; `meta` is the
/// (title, author, thumbnail_url) from the listing step.
fn spawn_youtube_download(
    app: &mut WordHunterApp,
    ui: &egui::Ui,
    url: String,
    track: crate::import_formats::YtTrack,
    meta: (String, String, String),
) {
    let (tx, rx) = mpsc::channel();
    {
        let mut st = state_lock();
        st.youtube_rx = Some(rx);
        st.youtube_loading = true;
        st.youtube_pending_meta = Some(meta);
    }
    std::thread::spawn(move || {
        let _ = tx.send(crate::import_formats::youtube_captions_for_track(
            &url, &track,
        ));
    });
    app.set_status("Fetching captions…");
    ui.ctx().request_repaint_after_secs(0.25);
}

/// Poll the track-listing worker; returns true while still pending. A
/// single track downloads immediately; several open the picker dialog.
fn poll_youtube_listing(app: &mut WordHunterApp, ui: &egui::Ui) -> bool {
    let Some(rx) = state_lock().youtube_listing_rx.take() else {
        return false;
    };
    match rx.try_recv() {
        Ok(Ok(info)) => {
            state_lock().youtube_listing = false;
            if info.tracks.is_empty() {
                app.set_status("No captions found for this video.");
            } else if info.tracks.len() == 1 {
                let track = info.tracks[0].clone();
                let meta = (
                    info.title.clone(),
                    info.author.clone(),
                    info.thumbnail_url.clone(),
                );
                let url = state_lock().youtube_url.clone();
                spawn_youtube_download(app, ui, url, track, meta);
            } else {
                let mut st = state_lock();
                st.youtube_picker_selected = info.tracks.iter().position(|t| !t.auto).unwrap_or(0);
                st.youtube_picker_info = Some(info);
                st.youtube_picker_url = st.youtube_url.clone();
                st.youtube_picker_open = true;
            }
            false
        }
        Ok(Err(e)) => {
            state_lock().youtube_listing = false;
            app.set_status(e);
            false
        }
        Err(mpsc::TryRecvError::Empty) => {
            state_lock().youtube_listing_rx = Some(rx);
            true
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            state_lock().youtube_listing = false;
            false
        }
    }
}

/// Track-picker dialog (production track selection): radio list of the
/// video's caption tracks with Download/Cancel.
fn show_youtube_picker(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let (open, info, selected) = {
        let st = state_lock();
        (
            st.youtube_picker_open,
            st.youtube_picker_info.clone(),
            st.youtube_picker_selected,
        )
    };
    if !open {
        return;
    }
    let Some(info) = info else { return };
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let mut new_open = true;
    let mut picked: Option<usize> = None;
    let mut download_clicked = false;
    let mut cancel_clicked = false;
    egui::Window::new(tr(app, "import.youtubeTitle", "YouTube captions"))
        .open(&mut new_open)
        .collapsible(false)
        .resizable(false)
        .default_width(420.0)
        .show(ui.ctx(), |ui| {
            ui.set_width(400.0);
            if !info.title.trim().is_empty() {
                ui.label(
                    egui::RichText::new(info.title.clone())
                        .strong()
                        .size(15.0)
                        .color(tokens.ink),
                );
            }
            if !info.author.trim().is_empty() {
                ui.label(
                    egui::RichText::new(info.author.clone())
                        .small()
                        .color(tokens.muted),
                );
            }
            ui.add_space(6.0);
            for (i, track) in info.tracks.iter().enumerate() {
                let label = if track.name.trim().is_empty() {
                    track.language.clone()
                } else {
                    track.name.clone()
                };
                let kind = if track.auto { "auto" } else { "manual" };
                if ui
                    .selectable_label(selected == i, format!("{label} ({kind})"))
                    .clicked()
                {
                    picked = Some(i);
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr(app, "editBook.cancel", "Cancel")).clicked() {
                    cancel_clicked = true;
                }
                if ui
                    .button(tr(app, "import.downloadCaptions", "Download"))
                    .clicked()
                {
                    download_clicked = true;
                }
            });
        });
    if let Some(i) = picked {
        state_lock().youtube_picker_selected = i;
    }
    if download_clicked {
        let (url, track, meta) = {
            let mut st = state_lock();
            st.youtube_picker_open = false;
            let info = st.youtube_picker_info.take();
            let url = st.youtube_picker_url.clone();
            match info {
                Some(info) => {
                    let idx = st
                        .youtube_picker_selected
                        .min(info.tracks.len().saturating_sub(1));
                    let track = info.tracks.get(idx).cloned();
                    let meta = (
                        info.title.clone(),
                        info.author.clone(),
                        info.thumbnail_url.clone(),
                    );
                    (Some(url), track, Some(meta))
                }
                None => (None, None, None),
            }
        };
        if let (Some(url), Some(track), Some(meta)) = (url, track, meta) {
            spawn_youtube_download(app, ui, url, track, meta);
        }
    } else if cancel_clicked || !new_open {
        let mut st = state_lock();
        st.youtube_picker_open = false;
        st.youtube_picker_info = None;
    }
}

/// Join the edit-dialog drafts into the dirty-check snapshot
/// (production edit-modal.ts snapshot-on-open semantics).
fn edit_snapshot(
    title: &str,
    author: &str,
    tags: &str,
    level: &str,
    cover: &str,
    text: &str,
) -> String {
    [title, author, tags, level, cover, text].join("\u{1f}")
}

/// Open the edit-book dialog for `id` (production `openEditBookModal`):
/// drafts cloned from the TextDoc; the text field is read-only for
/// OCR texts and downloaded books (gutenberg/mediawiki/book kinds),
/// matching production's custom-text-only textarea rule.
fn open_edit_book(app: &mut WordHunterApp, id: &str) {
    let Some(doc) = app.data.text(id) else {
        return;
    };
    let readonly_text = !doc.pdf_ocr_pages.is_empty()
        || matches!(
            doc.kind.as_str(),
            "gutenberg" | "Wikipedia" | "Wikinews" | "book"
        );
    let tags_joined = crate::model::clean_tag_list(&doc.tags).join(", ");
    let original = edit_snapshot(
        &doc.title,
        &doc.author,
        &tags_joined,
        &doc.level,
        &doc.cover_url,
        &doc.content,
    );
    let mut st = state_lock();
    st.edit_open = true;
    st.edit_id = Some(id.to_string());
    st.edit_title = doc.title.clone();
    st.edit_author = doc.author.clone();
    st.edit_tags = tags_joined;
    st.edit_level = doc.level.clone();
    st.edit_cover = doc.cover_url.clone();
    st.edit_text = doc.content.clone();
    st.edit_text_readonly = readonly_text;
    st.edit_original = original;
    st.edit_confirm_close = false;
}

/// Edit-book dialog (production `edit-modal.ts`): title (required),
/// author, tags, level, cover (preview/upload/remove), and the text
/// body for editable custom texts. Save validation mirrors
/// production; closing dirty asks for Discard/Keep first.
fn show_edit_book_window(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let (
        open,
        edit_id,
        mut title,
        mut author,
        mut tags,
        mut level,
        mut cover,
        mut text,
        readonly_text,
        original,
        confirm_close,
    ) = {
        let st = state_lock();
        (
            st.edit_open,
            st.edit_id.clone(),
            st.edit_title.clone(),
            st.edit_author.clone(),
            st.edit_tags.clone(),
            st.edit_level.clone(),
            st.edit_cover.clone(),
            st.edit_text.clone(),
            st.edit_text_readonly,
            st.edit_original.clone(),
            st.edit_confirm_close,
        )
    };
    if !open {
        return;
    }
    let Some(edit_id) = edit_id else { return };
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    let mut new_open = true;
    let mut save_clicked = false;
    let mut cancel_clicked = false;
    let mut discard_clicked = false;
    let mut keep_clicked = false;
    let mut upload_clicked = false;
    let mut remove_cover_clicked = false;
    let window_pos = ui.ctx().content_rect().center() - egui::vec2(250.0, 330.0);
    egui::Window::new(tr(app, "editBook.title", "Edit book"))
        .open(&mut new_open)
        .collapsible(false)
        .resizable(true)
        .default_width(480.0)
        .default_pos(window_pos)
        .show(ui.ctx(), |ui| {
            ui.set_width(460.0);
            egui::ScrollArea::vertical()
                .id_salt("edit-book-scroll")
                .max_height(560.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.label(tr(app, "editBook.titleLabel", "Title"));
                    let title_response = ui.add(
                        egui::TextEdit::singleline(&mut title)
                            .desired_width(f32::INFINITY)
                            .hint_text(tr(app, "editBook.titleLabel", "Title")),
                    );
                    ui.add_space(6.0);
                    ui.label(tr(app, "editBook.authorLabel", "Author"));
                    let author_response = ui.add(
                        egui::TextEdit::singleline(&mut author)
                            .desired_width(f32::INFINITY)
                            .hint_text(tr(app, "editBook.authorLabel", "Author")),
                    );
                    ui.add_space(6.0);
                    ui.label(tr(app, "editBook.tagsLabel", "Tags"));
                    let tags_response = ui.add(
                        egui::TextEdit::singleline(&mut tags)
                            .desired_width(f32::INFINITY)
                            .hint_text("tag1, tag2"),
                    );
                    ui.add_space(6.0);
                    ui.label(tr(app, "editBook.levelLabel", "Level"));
                    let mut picked_level: Option<String> = None;
                    egui::ComboBox::from_id_salt("edit-book-level")
                        .selected_text(if level.is_empty() {
                            tr(app, "discover.levelAny", "Any")
                        } else {
                            level.clone()
                        })
                        .show_ui(ui, |ui| {
                            for option in ["", "A1", "A2", "B1", "B2", "C1", "C2"] {
                                let label = if option.is_empty() {
                                    tr(app, "discover.levelAny", "Any")
                                } else {
                                    option.to_string()
                                };
                                if ui.selectable_label(level == option, label).clicked() {
                                    picked_level = Some(option.to_string());
                                }
                            }
                        });
                    if let Some(picked) = picked_level {
                        level = picked;
                    }
                    ui.add_space(6.0);
                    ui.label(tr(app, "editBook.coverLabel", "Cover"));
                    if !cover.is_empty() {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(120.0, 160.0), egui::Sense::hover());
                        crate::views::flashcards::paint_cover_image(ui, &cover, rect);
                        if ui
                            .button(tr(app, "editBook.deleteCover", "Remove cover"))
                            .clicked()
                        {
                            remove_cover_clicked = true;
                        }
                    } else {
                        ui.label(
                            egui::RichText::new(tr(app, "editBook.coverLabel", "Cover"))
                                .small()
                                .color(tokens.muted),
                        );
                    }
                    if ui
                        .button(tr(app, "editBook.changeCover", "Change cover"))
                        .clicked()
                    {
                        upload_clicked = true;
                    }
                    ui.add_space(6.0);
                    ui.label(tr(
                        app,
                        "editBook.textLabel",
                        "Text (You can paste images with Ctrl+V)",
                    ));
                    let mut fmt_marker: Option<&'static str> = None;
                    if !readonly_text {
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("B").strong().color(tokens.ink),
                                    )
                                    .fill(tokens.panel_strong),
                                )
                                .on_hover_text(tr(app, "editBook.formatBold", "Bold (**text**)"))
                                .clicked()
                            {
                                fmt_marker = Some("**");
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("I").italics().color(tokens.ink),
                                    )
                                    .fill(tokens.panel_strong),
                                )
                                .on_hover_text(tr(app, "editBook.formatItalic", "Italic (*text*)"))
                                .clicked()
                            {
                                fmt_marker = Some("*");
                            }
                        });
                    }
                    let text_response = ui
                        .add_enabled_ui(!readonly_text, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut text)
                                    .id_salt("edit-book-text")
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(10),
                            )
                        })
                        .inner;
                    if let Some(marker) = fmt_marker {
                        wrap_edit_book_selection(ui.ctx(), text_response.id, &mut text, marker);
                        text_response.request_focus();
                    }
                    if !readonly_text {
                        let word_count = text.split_whitespace().count();
                        let char_count = text.chars().count();
                        ui.label(
                            egui::RichText::new(format!("{word_count} · {char_count}"))
                                .small()
                                .color(tokens.muted),
                        );
                    }
                    // Clipboard image paste (desktop; production
                    // pasteImageToEditBook + document-level cover
                    // paste): into the text body at the cursor, or as
                    // cover when no text field is focused.
                    #[cfg(not(target_os = "android"))]
                    {
                        // egui-winit turns Ctrl+V into Event::Paste /
                        // Event::PasteImage (the V key event never
                        // reaches egui), so image pastes arrive here.
                        let paste_image = ui.ctx().input(|i| {
                            i.events.iter().find_map(|e| match e {
                                egui::Event::PasteImage(img) => Some(img.clone()),
                                _ => None,
                            })
                        });
                        if let Some(image) = paste_image {
                            if let Some(png) = clipboard_png_bytes(&image) {
                                if text_response.has_focus() && !readonly_text {
                                    paste_image_into_edit_text(
                                        app,
                                        ui.ctx(),
                                        &edit_id,
                                        text_response.id,
                                        &mut text,
                                        &png,
                                    );
                                } else if !text_response.has_focus()
                                    && !title_response.has_focus()
                                    && !author_response.has_focus()
                                    && !tags_response.has_focus()
                                {
                                    paste_image_as_cover(app, &mut cover, &png);
                                }
                            }
                        }
                    }
                });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr(app, "editBook.cancel", "Cancel")).clicked() {
                    cancel_clicked = true;
                }
                if ui
                    .button(
                        egui::RichText::new(tr(app, "editBook.save", "Save"))
                            .strong()
                            .color(tokens.ink),
                    )
                    .clicked()
                {
                    save_clicked = true;
                }
            });
            if confirm_close {
                ui.add_space(6.0);
                ui.label("Discard unsaved changes?");
                ui.horizontal(|ui| {
                    if ui.button("Discard").clicked() {
                        discard_clicked = true;
                    }
                    if ui.button("Keep editing").clicked() {
                        keep_clicked = true;
                    }
                });
            }
        });
    // Cover upload (desktop rfd / Android SAF): read the picked image
    // as a data URL, capped like production's 1.5 MB cover limit.
    #[cfg(target_os = "android")]
    if let Some(picked) = crate::android_jni::poll_document_picker_for("edit-cover") {
        match picked {
            Ok(uri) => match crate::android_jni::copy_picker_uri_to_file(&uri) {
                Ok(path) => {
                    let read = std::fs::read(&path);
                    let _ = std::fs::remove_file(&path);
                    match read {
                        Ok(bytes)
                            if (bytes.len() as u64)
                                <= crate::import_formats::EPUB_COVER_MAX_BYTES =>
                        {
                            let path_str = path.to_string_lossy();
                            cover = format!(
                                "data:{};base64,{}",
                                crate::import_formats::mime_from_path(&path_str),
                                crate::import_formats::base64_encode(&bytes)
                            );
                        }
                        _ => {
                            app.set_status(tr(
                                app,
                                "toast.coverTooBig",
                                "Cover is too large (max ~1.5 MB).",
                            ));
                        }
                    }
                }
                Err(e) => app.set_status(e),
            },
            Err(_) => {}
        }
    }
    if upload_clicked {
        #[cfg(not(target_os = "android"))]
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Cover image", &["jpg", "jpeg", "png", "webp", "gif"])
            .pick_file()
        {
            match std::fs::read(&path) {
                Ok(bytes)
                    if (bytes.len() as u64) <= crate::import_formats::EPUB_COVER_MAX_BYTES =>
                {
                    let path_str = path.to_string_lossy();
                    cover = format!(
                        "data:{};base64,{}",
                        crate::import_formats::mime_from_path(&path_str),
                        crate::import_formats::base64_encode(&bytes)
                    );
                }
                _ => {
                    app.set_status(tr(
                        app,
                        "toast.coverTooBig",
                        "Cover is too large (max ~1.5 MB).",
                    ));
                }
            }
        }
        #[cfg(target_os = "android")]
        if !crate::android_jni::open_document_picker_for("edit-cover", "image/*") {
            app.set_status("Could not open the file picker.");
        }
    }
    if remove_cover_clicked {
        cover = String::new();
    }
    let dirty = edit_snapshot(&title, &author, &tags, &level, &cover, &text) != original;
    // Persist drafts back to the session state for the next frame.
    {
        let mut st = state_lock();
        st.edit_title = title.clone();
        st.edit_author = author.clone();
        st.edit_tags = tags.clone();
        st.edit_level = level.clone();
        st.edit_cover = cover.clone();
        st.edit_text = text.clone();
    }
    if save_clicked {
        if title.trim().is_empty() || (!readonly_text && text.trim().is_empty()) {
            app.set_status(tr(app, "toast.emptyFields", "Fill in the title and text."));
        } else {
            let was_selected = app.selected_text_id.as_deref() == Some(edit_id.as_str());
            if let Some(doc) = app.data.text_mut(&edit_id) {
                doc.title = title.trim().to_string();
                doc.author = author.trim().to_string();
                doc.tags = crate::model::parse_tag_list_str(&tags);
                doc.level = level.clone();
                doc.cover_url = cover.clone();
                if !readonly_text {
                    doc.content = text.trim().to_string();
                    let max_pos = doc.content.chars().count();
                    if doc.position_chars > max_pos {
                        doc.position_chars = max_pos;
                    }
                }
                doc.updated_at = now_iso();
            }
            if was_selected {
                app.selected_word_key = None;
                app.reader.nav_ordinal = None;
                app.reader.review_revealed_for = None;
            }
            app.save();
            state_lock().edit_open = false;
            app.set_status(tr(app, "toast.bookUpdated", "Book updated."));
        }
    } else if discard_clicked {
        state_lock().edit_open = false;
    } else if keep_clicked {
        state_lock().edit_confirm_close = false;
    } else if cancel_clicked || !new_open {
        if dirty && !confirm_close {
            state_lock().edit_confirm_close = true;
        } else {
            state_lock().edit_open = false;
        }
    }
}

/// Encode a pasted clipboard image (`Event::PasteImage` payload)
/// to PNG bytes. Production stores the clipboard file as-is; the
/// native clipboard path only exposes decoded pixels, so we
/// re-encode as PNG (any format decodes back via the image crate).
#[cfg(not(target_os = "android"))]
fn clipboard_png_bytes(image: &egui::ColorImage) -> Option<Vec<u8>> {
    let [width, height] = image.resolution();
    let mut rgba = Vec::with_capacity(width * height * 4);
    for pixel in image.pixels() {
        rgba.extend_from_slice(&pixel.to_srgba_unmultiplied());
    }
    let rgba = image::RgbaImage::from_raw(
        u32::try_from(width).ok()?,
        u32::try_from(height).ok()?,
        rgba,
    )?;
    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

fn char_to_byte_index(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map(|(byte, _)| byte)
        .unwrap_or_else(|| text.len())
}

/// Mirror production `wrapEditBookSelection` (`edit-modal.ts`):
/// wrap/unwrap the current selection in `**` or `*`, or insert an
/// empty pair and place the cursor inside when nothing is selected.
fn wrap_edit_book_selection(
    ctx: &egui::Context,
    text_id: egui::Id,
    text: &mut String,
    marker: &str,
) {
    let mut state = egui::TextEdit::load_state(ctx, text_id).unwrap_or_default();
    let char_len = text.chars().count();
    let (start_char, end_char) = match state.cursor.char_range() {
        Some(range) => {
            let sorted = range.as_sorted_char_range();
            (sorted.start.0.min(char_len), sorted.end.0.min(char_len))
        }
        None => (char_len, char_len),
    };
    let marker_chars = marker.chars().count();
    let byte_start = char_to_byte_index(text, start_char);
    let byte_end = char_to_byte_index(text, end_char);
    let wrapped_before = start_char >= marker_chars
        && text[char_to_byte_index(text, start_char - marker_chars)..byte_start] == *marker;
    let wrapped_after = end_char + marker_chars <= char_len
        && text[byte_end..char_to_byte_index(text, end_char + marker_chars)] == *marker;
    let new_range = if wrapped_before && wrapped_after {
        let after_end = char_to_byte_index(text, end_char + marker_chars);
        let before_start = char_to_byte_index(text, start_char - marker_chars);
        let inner = text[byte_start..byte_end].to_string();
        text.replace_range(before_start..after_end, &inner);
        (start_char - marker_chars, end_char - marker_chars)
    } else if start_char != end_char {
        let inner = text[byte_start..byte_end].to_string();
        let replacement = format!("{marker}{inner}{marker}");
        text.replace_range(byte_start..byte_end, &replacement);
        (start_char + marker_chars, end_char + marker_chars)
    } else {
        let replacement = format!("{marker}{marker}");
        text.replace_range(byte_start..byte_end, &replacement);
        (start_char + marker_chars, start_char + marker_chars)
    };
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::new(new_range.0),
            egui::text::CCursor::new(new_range.1),
        )));
    egui::TextEdit::store_state(ctx, text_id, state);
}

/// Paste-image into the edit text body (production
/// `pasteImageToEditBook`): stores under `books/<id>/images/` (and
/// mirrors when `WORDHUNTER_NATIVE_RECORDS_DIR` is enabled) and
/// inserts `\n[IMG:<name>]\n` at the cursor, replacing the selection.
/// Oversize (>16 MB encoded) shows the import-failed toast.
#[cfg(not(target_os = "android"))]
fn paste_image_into_edit_text(
    app: &mut WordHunterApp,
    ctx: &egui::Context,
    edit_id: &str,
    text_id: egui::Id,
    text: &mut String,
    bytes: &[u8],
) {
    let failed = |app: &mut WordHunterApp| {
        app.set_status(tr(app, "toast.importFailed", "Import failed."));
    };
    if bytes.len() > 16 * 1024 * 1024 {
        failed(app);
        return;
    }
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let img_name = format!("img_{millis}.png");
    if app
        .store
        .write_book_image(edit_id, &img_name, bytes)
        .is_err()
    {
        failed(app);
        return;
    }
    let mut state = egui::TextEdit::load_state(ctx, text_id).unwrap_or_default();
    let (start_char, end_char) = match state.cursor.char_range() {
        Some(range) => {
            let sorted = range.as_sorted_char_range();
            (sorted.start.0, sorted.end.0)
        }
        None => {
            let n = text.chars().count();
            (n, n)
        }
    };
    let inserted = format!("\n[IMG:{img_name}]\n");
    let byte_start = char_to_byte_index(text, start_char);
    let byte_end = char_to_byte_index(text, end_char);
    text.replace_range(byte_start..byte_end, &inserted);
    let new_pos = start_char + inserted.chars().count();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(new_pos),
        )));
    egui::TextEdit::store_state(ctx, text_id, state);
}

/// Paste-image as the book cover (production document-level paste
/// into the open edit dialog): same 1.5 MB data-URL cap as upload.
#[cfg(not(target_os = "android"))]
fn paste_image_as_cover(app: &mut WordHunterApp, cover: &mut String, bytes: &[u8]) {
    if bytes.len() as u64 <= crate::import_formats::EPUB_COVER_MAX_BYTES {
        *cover = format!(
            "data:{};base64,{}",
            crate::import_formats::mime_from_path("cover.png"),
            crate::import_formats::base64_encode(bytes)
        );
    } else {
        app.set_status(tr(
            app,
            "toast.coverTooBig",
            "Cover is too large (max ~1.5 MB).",
        ));
    }
}

/// Poll the YouTube caption worker; returns true while still pending (the
/// caller repaints on a timer). On success the captions become a new text
/// titled from the listing step's video title (author/cover likewise),
/// falling back to the first caption line like the old synchronous path.
fn poll_youtube_captions(app: &mut WordHunterApp) -> bool {
    let Some(rx) = state_lock().youtube_rx.take() else {
        return false;
    };
    match rx.try_recv() {
        Ok(Ok(text)) => {
            state_lock().youtube_loading = false;
            let meta = state_lock().youtube_pending_meta.take();
            if text.trim().is_empty() {
                app.set_status("Imported captions are empty.");
            } else {
                let (title, author, cover) = match &meta {
                    Some((t, a, c)) if !t.trim().is_empty() => (t.clone(), a.clone(), c.clone()),
                    _ => {
                        let first: String = text
                            .lines()
                            .next()
                            .map(|line| line.chars().take(60).collect::<String>())
                            .unwrap_or_default();
                        let title = if first.trim().is_empty() {
                            "YouTube captions".to_string()
                        } else {
                            first.trim().to_string()
                        };
                        (title, String::new(), String::new())
                    }
                };
                let lang = app.current_lang();
                add_text(
                    app,
                    &title,
                    &author,
                    &lang,
                    &text,
                    "youtube",
                    "",
                    &cover,
                    "",
                    Vec::new(),
                    "",
                );
                state_lock().youtube_url.clear();
            }
            false
        }
        Ok(Err(e)) => {
            state_lock().youtube_loading = false;
            app.set_status(e);
            false
        }
        Err(mpsc::TryRecvError::Empty) => {
            state_lock().youtube_rx = Some(rx);
            true
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            state_lock().youtube_loading = false;
            false
        }
    }
}

/// Unix seconds -> `YYYY-MM-DDTHH:MM:SSZ` (production's `unixSecondsToIso`).
fn wow_unix_iso(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        crate::model::days_to_iso(days),
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Epoch milliseconds for a stored ISO timestamp; 0 when unparseable
/// (production's `isoTime`). Trailing timezone is ignored (native
/// timestamps are UTC `Z`).
fn wow_iso_ms(value: &str) -> i64 {
    let Some((date, time)) = value.split_once('T') else {
        return 0;
    };
    let Some(days) = crate::model::iso_to_days(date) else {
        return 0;
    };
    let mut parts = time.split(':');
    let hour: i64 = match parts.next().and_then(|p| p.parse().ok()) {
        Some(hour) => hour,
        None => return 0,
    };
    let minute: i64 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let sec_part = parts.next().unwrap_or("0");
    let (sec_digits, frac) = match sec_part.split_once('.') {
        Some((digits, frac)) => (digits, frac),
        None => (sec_part, ""),
    };
    let second: i64 = sec_digits
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    let mut frac_digits: String = frac
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .take(3)
        .collect();
    while frac_digits.len() < 3 {
        frac_digits.push('0');
    }
    let frac_ms: i64 = frac_digits.parse().unwrap_or(0);
    (days * 86_400 + hour * 3600 + minute * 60 + second) * 1000 + frac_ms
}

/// The day after an ISO timestamp's date (scheduleFirstLearningReview).
fn wow_next_day(iso: &str) -> String {
    match iso.get(..10).and_then(crate::model::iso_to_days) {
        Some(days) => crate::model::days_to_iso(days + 1),
        None => crate::model::add_days_iso(1),
    }
}

/// Simplified `getSentenceForWord`: the sentence around the first
/// bounded (non-letter neighbors) case-insensitive match of `word`
/// in `text` (max 100 chars each side), validated to contain a token
/// with the word's canonical key (WoW uses German; Anki import uses
/// the current profile language); fallback is a ±100-char snippet
/// around the first substring match. No quote-depth tracking.
pub(crate) fn wow_sentence_for_word(
    text: &str,
    word: &str,
    canonical_key: &str,
    lang: &str,
) -> Option<String> {
    if text.is_empty() || word.is_empty() {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let word_chars: Vec<char> = word.chars().collect();
    let matches_at = |start: usize| -> bool {
        start + word_chars.len() <= chars.len()
            && chars[start..start + word_chars.len()]
                .iter()
                .zip(word_chars.iter())
                .all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
    };
    let mut index = 0;
    while index + word_chars.len() <= chars.len() {
        if matches_at(index) {
            let prev_ok = index == 0 || !chars[index - 1].is_alphabetic();
            let after = index + word_chars.len();
            let next_ok = after >= chars.len() || !chars[after].is_alphabetic();
            if prev_ok && next_ok {
                let sentence = wow_extract_around(&chars, index, word_chars.len());
                if sentence.split_whitespace().any(|token| {
                    crate::tokenizer::vocabulary_word_key(token, lang) == canonical_key
                }) {
                    let sentence = sentence.trim().to_string();
                    if !sentence.is_empty() {
                        return Some(sentence);
                    }
                }
            }
        }
        index += 1;
    }
    (0..=chars.len().saturating_sub(word_chars.len()))
        .find(|&start| matches_at(start))
        .map(|start| {
            let from = start.saturating_sub(100);
            let to = (start + word_chars.len() + 100).min(chars.len());
            chars[from..to]
                .iter()
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|snippet| !snippet.is_empty())
}

fn wow_extract_around(chars: &[char], index: usize, word_len: usize) -> String {
    let is_end_punct = |c: char| matches!(c, '.' | '!' | '?' | '。' | '！' | '？');
    let mut start = index;
    let mut back = 0usize;
    while start > 0 && back < 100 {
        let c = chars[start - 1];
        if is_end_punct(c) {
            break;
        }
        if (c == '\n' || c == '\r') && start > 1 && chars[start - 2] == '\n' {
            break;
        }
        start -= 1;
        back += 1;
    }
    if back >= 100 && start > 0 {
        let window = start.saturating_sub(30);
        if let Some(pos) = chars[window..start].iter().rposition(|c| *c == ' ') {
            start = window + pos + 1;
        }
    }
    let mut end = index + word_len;
    let mut forward = 0usize;
    while end < chars.len() && forward < 100 {
        let c = chars[end];
        if c == '\n' && end + 1 < chars.len() && matches!(chars[end + 1], '\n' | '\r') {
            end += 1;
            break;
        }
        if is_end_punct(c) {
            end += 1;
            break;
        }
        end += 1;
        forward += 1;
    }
    if forward >= 100 {
        if let Some(pos) = chars[end..].iter().take(30).position(|c| *c == ' ') {
            end += pos;
        }
    }
    chars[start..end].iter().collect()
}

/// Locale-grouped count (production `Intl.NumberFormat`): de/es/it use
/// '.', pl/uk/ru space, everything else ','.
fn format_count(n: usize, locale: &str) -> String {
    let sep = match locale {
        "de" | "es" | "it" => '.',
        "pl" | "uk" | "ru" => ' ',
        _ => ',',
    };
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(ch);
    }
    out
}

/// One labeled ComboBox over `(value, label)` options; returns the picked
/// value (if a different row was clicked this frame).
fn filter_combo(
    ui: &mut egui::Ui,
    salt: &str,
    options: &[(String, String)],
    current: &str,
) -> Option<String> {
    let current_label = options
        .iter()
        .find(|(value, _)| value == current)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| current.to_string());
    let mut picked = None;
    egui::ComboBox::from_id_salt(salt)
        .selected_text(current_label)
        .show_ui(ui, |ui| {
            for (value, label) in options {
                if ui
                    .selectable_label(current == value.as_str(), label.clone())
                    .clicked()
                {
                    picked = Some(value.clone());
                }
            }
        });
    picked
}

/// Header filter row (production `level-filter` / `library-archive-filter`
/// / `library-sort` + reverse toggle): wraps onto multiple lines at
/// narrow widths instead of overflowing the header card.
fn library_filter_row(
    ui: &mut egui::Ui,
    app: &WordHunterApp,
    tokens: &crate::app::ThemeTokens,
    st: &mut LibraryState,
) {
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        let field_label = |ui: &mut egui::Ui, text: String| {
            ui.label(
                egui::RichText::new(text)
                    .small()
                    .strong()
                    .color(tokens.muted),
            );
        };
        field_label(ui, tr(app, "library.level", "Level"));
        let level_options: Vec<(String, String)> = vec![
            ("all".to_string(), tr(app, "library.levelAll", "All")),
            ("A1".to_string(), "A1".to_string()),
            ("A2".to_string(), "A2".to_string()),
            ("B1".to_string(), "B1".to_string()),
            ("B2".to_string(), "B2".to_string()),
            ("C1".to_string(), "C1".to_string()),
            ("C2".to_string(), "C2".to_string()),
        ];
        let level_current = if st.level_filter.is_empty() {
            "all".to_string()
        } else {
            st.level_filter.clone()
        };
        if let Some(v) = filter_combo(ui, "library-level", &level_options, &level_current) {
            st.level_filter = v;
        }
        ui.add_space(10.0);
        field_label(ui, tr(app, "library.archiveFilter", "Status"));
        let archive_options: Vec<(String, String)> = vec![
            (
                "active".to_string(),
                tr(app, "library.archiveActive", "Active"),
            ),
            (
                "archived".to_string(),
                tr(app, "library.archiveArchived", "Archive"),
            ),
            ("all".to_string(), tr(app, "library.archiveAll", "All")),
        ];
        let archive_current = if st.archive_filter.is_empty() {
            "active".to_string()
        } else {
            st.archive_filter.clone()
        };
        if let Some(v) = filter_combo(ui, "library-archive", &archive_options, &archive_current) {
            st.archive_filter = v;
        }
        ui.add_space(10.0);
        field_label(ui, tr(app, "library.sort", "Sort"));
        let sort_options: Vec<(String, String)> = vec![
            (
                "title".to_string(),
                tr(app, "library.sortByTitle", "By title"),
            ),
            (
                "author".to_string(),
                tr(app, "library.sortByAuthor", "By author"),
            ),
            (
                "length".to_string(),
                tr(app, "library.sortByLength", "By length"),
            ),
            (
                "known".to_string(),
                tr(app, "library.sortByKnown", "Known words"),
            ),
            ("new".to_string(), tr(app, "library.sortByNew", "New words")),
            (
                "learning".to_string(),
                tr(app, "library.sortByLearning", "Learning words"),
            ),
            (
                "progress".to_string(),
                tr(app, "library.sortByProgress", "By progress"),
            ),
            ("year".to_string(), tr(app, "library.sortByYear", "By date")),
        ];
        let sort_current = if st.sort_key.is_empty() {
            "title".to_string()
        } else {
            st.sort_key.clone()
        };
        if let Some(v) = filter_combo(ui, "library-sort", &sort_options, &sort_current) {
            st.sort_key = v;
        }
        let reverse_button = ui
            .add(
                egui::Button::new(egui::RichText::new("⇅").color(if st.sort_reverse {
                    tokens.accent_ink
                } else {
                    tokens.ink
                }))
                .fill(if st.sort_reverse {
                    tokens.accent
                } else {
                    tokens.panel_strong
                })
                .stroke(egui::Stroke::new(1.0, tokens.line)),
            )
            .on_hover_text(tr(app, "library.sortReverse", "Reverse sort"));
        if reverse_button.clicked() {
            st.sort_reverse = !st.sort_reverse;
        }
    });
}

/// One book-card stat (production `.card-stat`): value line(s) per the
/// `cardStatsMode` pref (percentages | counts | both) over the label.
fn stat_label(
    ui: &mut egui::Ui,
    pct: usize,
    count: usize,
    mode: &str,
    locale: &str,
    label: &str,
    color: egui::Color32,
    muted: egui::Color32,
) {
    ui.vertical(|ui| {
        match mode {
            "counts" => {
                ui.label(
                    egui::RichText::new(format_count(count, locale))
                        .strong()
                        .color(color),
                );
            }
            "both" => {
                ui.label(egui::RichText::new(format!("{pct}%")).strong().color(color));
                ui.label(
                    egui::RichText::new(format_count(count, locale))
                        .small()
                        .color(muted),
                );
            }
            _ => {
                ui.label(egui::RichText::new(format!("{pct}%")).strong().color(color));
            }
        }
        ui.label(egui::RichText::new(label).small().color(muted));
    });
}

/// The import form card content (right column on desktop widths, bottom
/// sheet on compact widths): heading, file-import button, paste fields,
/// YouTube URL row and the submit button. Returns the pending add-text /
/// File-import outcome: `(content, cover, author, ocr_pages, ocr_engine)`.
type FileImportResult = Result<
    (
        String,
        Option<String>,
        String,
        Vec<crate::model::PdfOcrPage>,
        String,
    ),
    String,
>;

/// Import one picked file (desktop rfd dialog or Android SAF copy)
/// by extension dispatch, exactly like production's file import.
fn import_picked_file(app: &mut WordHunterApp, path: &Path) {
    let extension = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if extension == "lua" {
        // WordHunterWoW SavedVariables: vocabulary rows, not a text.
        import_wow_addon(app, path);
    } else {
        // Same language `add_text` below gives the new TextDoc, so
        // OCR (PDF fallback / images) recognizes in that language.
        let lang = app.current_lang();
        let imported: FileImportResult = match extension.as_str() {
            "epub" => crate::import_formats::epub_text_and_cover(path)
                .map(|(text, cover, author)| (text, cover, author, Vec::new(), String::new())),
            // Text layer first; scanned PDFs fall back to OCR
            // (with per-page word boxes) here.
            "pdf" => crate::import_formats::pdf_import(path, &lang)
                .map(|(text, pages, engine)| (text, None, String::new(), pages, engine)),
            "jpg" | "jpeg" | "png" | "webp" => crate::import_formats::image_ocr_import(path, &lang)
                .map(|(text, pages, engine)| (text, None, String::new(), pages, engine)),
            "mobi" | "azw" | "azw3" => crate::import_formats::mobi_text_and_cover(path)
                .map(|(text, cover, author)| (text, cover, author, Vec::new(), String::new())),
            "srt" | "vtt" => crate::import_formats::subtitle_text(path)
                .map(|text| (text, None, String::new(), Vec::new(), String::new())),
            _ => std::fs::read_to_string(path)
                .map(|text| (text, None, String::new(), Vec::new(), String::new()))
                .map_err(|e| format!("Could not import file: {e}")),
        };
        match imported {
            Ok((content, _cover, _author, _pages, _engine)) if content.trim().is_empty() => {
                app.set_status("Imported file is empty.");
            }
            Ok((content, cover, author, ocr_pages, ocr_engine)) => {
                let title = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Untitled".to_string());
                // PDF imports (text layer or OCR) keep the file
                // path so the reader can render page images.
                let source_path = if extension == "pdf" {
                    path.to_string_lossy().into_owned()
                } else {
                    String::new()
                };
                // EPUB/MOBI carry their dc:creator here; other
                // formats pass "" (add_text keeps it empty).
                add_text(
                    app,
                    &title,
                    &author,
                    &lang,
                    &content,
                    "file",
                    "",
                    cover.as_deref().unwrap_or(""),
                    &source_path,
                    ocr_pages,
                    &ocr_engine,
                );
            }
            Err(e) => {
                app.set_status(e);
            }
        }
    }
}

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

    // Android SAF picker outcome (launched from the import button below):
    // copy the granted URI into files/imports and import it like desktop.
    #[cfg(target_os = "android")]
    if let Some(outcome) = crate::android_jni::poll_document_picker_for("library-import") {
        match outcome {
            Ok(uri) => match crate::android_jni::copy_picker_uri_to_file(&uri) {
                Ok(path) => import_picked_file(app, &path),
                Err(e) => app.set_status(e),
            },
            Err(_) => {} // cancelled: silent, like the desktop dialog
        }
    }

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
                .add_filter("WordHunterWoW SavedVariables", &["lua"])
                .pick_file()
            {
                import_picked_file(app, &path);
            }
        }
        #[cfg(target_os = "android")]
        {
            if !crate::android_jni::open_document_picker_for("library-import", "*/*") {
                app.set_status("Could not open the file picker.");
            }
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
        let youtube_busy = st.youtube_loading || st.youtube_listing;
        let youtube_label = if st.youtube_listing {
            "Fetching caption tracks…"
        } else if st.youtube_loading {
            "Fetching captions…"
        } else {
            "Import YouTube captions"
        };
        if ui
            .add_enabled(
                !youtube_busy,
                egui::Button::new(egui::RichText::new(youtube_label).color(tokens.ink))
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
        egui::RichText::new("UTF-8 text, subtitles, .epub, PDFs, images (OCR) and WordHunterWoW (.lua) are supported.")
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

    // --- Poll WoW post-import auto-translation batch -------------------------
    if poll_wow_auto_translate(app) {
        ui.ctx().request_repaint();
    }
    if poll_youtube_captions(app) {
        ui.ctx().request_repaint_after_secs(0.25);
    }
    if poll_youtube_listing(app, ui) {
        ui.ctx().request_repaint_after_secs(0.25);
    }
    show_youtube_picker(app, ui);
    show_edit_book_window(app, ui);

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
    let (query, level_filter, archive_filter, sort_key, sort_reverse) = {
        let st = state_lock();
        (
            st.search.trim().to_lowercase(),
            st.level_filter.clone(),
            st.archive_filter.clone(),
            st.sort_key.clone(),
            st.sort_reverse,
        )
    };
    let archived_ids: std::collections::HashSet<String> = app
        .data
        .profile()
        .map(|p| p.archived_book_ids.iter().cloned().collect())
        .unwrap_or_default();
    let untitled = tr(app, "library.untitled", "Untitled");
    let empty_msg = tr(app, "library.empty", "No texts match.");
    let mut rows: Vec<RowData> = app
        .data
        .texts
        .iter()
        .filter(|t| {
            // Production filters (library.ts): archive status (default
            // "active"), level ("all" or empty level matches), then the
            // normalized search query over title/author/level/blurb.
            let is_archived = archived_ids.contains(&t.id);
            let archive = if archive_filter.is_empty() {
                "active"
            } else {
                archive_filter.as_str()
            };
            if archive == "active" && is_archived {
                return false;
            }
            if archive == "archived" && !is_archived {
                return false;
            }
            let level = if level_filter.is_empty() {
                "all"
            } else {
                level_filter.as_str()
            };
            if level != "all" && !t.level.is_empty() && t.level != level {
                return false;
            }
            query.is_empty()
                || t.title.to_lowercase().contains(&query)
                || t.author.to_lowercase().contains(&query)
                || t.level.to_lowercase().contains(&query)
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
            // Unique words + status percentages, production `getTextStats`
            // semantics: tokenizer-based (CJK texts without spaces segment
            // correctly — `split_whitespace` collapsed them to a handful of
            // "words"), percentages over token OCCURRENCES, unique = distinct
            // normalized keys. Classified against the profile of the text's
            // own language (no profile => everything counts as new).
            let profile = app.data.profiles.get(&t.language);
            let mut unique: std::collections::HashSet<String> = std::collections::HashSet::new();
            let (mut occurrences, mut known, mut learning) = (0usize, 0usize, 0usize);
            crate::tokenizer::for_each_token(
                &t.content,
                &t.language,
                Some(app.data.prefs.word_detection_algorithm.as_str()),
                |kind, token| {
                    if kind != crate::tokenizer::TokenKind::Word {
                        return;
                    }
                    occurrences += 1;
                    let key = crate::tokenizer::vocabulary_word_key(token, &t.language);
                    match profile.and_then(|p| p.vocab.get(&key)).map(|e| e.status) {
                        Some(VocabStatus::Known | VocabStatus::Ignored) => known += 1,
                        Some(VocabStatus::Learning) => learning += 1,
                        _ => {}
                    }
                    unique.insert(key);
                },
            );
            let unique_words = unique.len();
            let (known_pct, learning_pct, new_pct) = if occurrences == 0 {
                (0, 0, 0)
            } else {
                let known_pct = known * 100 / occurrences;
                let learning_pct = learning * 100 / occurrences;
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
                cover_url: t.cover_url.clone(),
                kind: t.kind.clone(),
                description,
                words: occurrences,
                unique_words,
                known_pct,
                learning_pct,
                new_pct,
                known_count: known,
                learning_count: learning,
                new_count: occurrences.saturating_sub(known + learning),
                year: t
                    .created_at
                    .chars()
                    .take(4)
                    .collect::<String>()
                    .parse::<i64>()
                    .unwrap_or(0),
                archived: archived_ids.contains(&t.id),
                progress_pct,
            }
        })
        .collect();

    // Production sort (`getSortValue`): stat keys are descending by
    // default (negated values), year ascending, title/author lexical;
    // the reverse toggle flips the comparison.
    rows.sort_by(|a, b| {
        let ord = match sort_key.as_str() {
            "author" => a
                .author
                .to_lowercase()
                .cmp(&b.author.to_lowercase())
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
            "length" => b.words.cmp(&a.words),
            "known" => b.known_count.cmp(&a.known_count),
            "new" => b.new_count.cmp(&a.new_count),
            "learning" => b.learning_count.cmp(&a.learning_count),
            "progress" => {
                let lhs = a.known_count as u128 * b.words.max(1) as u128;
                let rhs = b.known_count as u128 * a.words.max(1) as u128;
                rhs.cmp(&lhs)
            }
            "year" => a.year.cmp(&b.year),
            _ => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
        };
        if sort_reverse {
            ord.reverse()
        } else {
            ord
        }
    });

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
                            .id_salt("library-import-scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| show_import_card(app, ui, &tokens))
                            .inner
                    })
                    .inner
            })
            .inner
    } else {
        egui::Panel::right("library-import")
            .default_size(crate::model::clamp_library_sidebar_width(
                app.data.prefs.library_sidebar_width,
            ) as f32)
            .min_size(280.0)
            .frame(
                egui::Frame::new()
                    .fill(tokens.bg)
                    .inner_margin(egui::Margin::same(0)),
            )
            .show(ui, |ui| {
                import_card_frame
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("library-import-scroll")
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
            add_text(
                app,
                &title,
                &author,
                &language,
                &content,
                "paste",
                &level,
                "",
                "",
                Vec::new(),
                "",
            );
            let mut st = state_lock();
            st.new_title.clear();
            st.new_author.clear();
            st.new_content.clear();
            // Keep the language field for the next entry.
        }
    }

    if let Some(url) = youtube_request {
        let url = url.trim();
        if url.is_empty() {
            app.set_status("Paste a YouTube URL first.");
        } else if state_lock().youtube_loading || state_lock().youtube_listing {
            app.set_status("Fetching captions…");
        } else {
            // Two-stage async flow (production parity): list the video's
            // caption tracks first (`poll_youtube_listing` opens the
            // picker, or downloads directly when there is only one),
            // then download the chosen track. The Android stubs error
            // immediately.
            spawn_youtube_listing(app, ui, url.to_string());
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
                // Below ~640px inside the header frame (effective
                // ~672px of catalog width, conservative: the frame
                // eats 32px of margins) the desktop right-to-left
                // control group overflows the card on the left
                // (seen at 1024px windows); stack like Pocket.
                let stacked_header = compact || ui.available_width() < 640.0;
                if stacked_header {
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
                library_filter_row(ui, app, &tokens, &mut st);
            });
    }
    ui.add_space(12.0);

    // --- Book cards grid -------------------------------------------------------
    egui::ScrollArea::vertical()
        .id_salt("library-books-scroll")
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
            // One column when the catalog column is too narrow for
            // two cards side by side (cover + text need ~340px each;
            // at 1024px windows two columns overflowed under the
            // import panel).
            let num_columns = if compact || ui.available_width() < 760.0 {
                1
            } else {
                2
            };
            ui.columns(num_columns, |columns| {
                for col_offset in 0..num_columns {
                    let ui = &mut columns[col_offset];
                    for (_index, row) in rows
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
                        let archive_clicked = std::cell::Cell::new(false);
                        let edit_clicked = std::cell::Cell::new(false);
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
                                        if app.data.prefs.show_covers
                                            && !row.cover_url.trim().is_empty()
                                        {
                                            // Cover image painted into exactly the tile
                                            // rect (cover-crop fit; the letter tile
                                            // stays as the loading/failure fallback).
                                            // Painting into the reserved rect — rather
                                            // than allocating the image in a child Ui —
                                            // keeps it inside the tile instead of
                                            // overflowing over neighbouring cards.
                                            crate::views::flashcards::paint_cover_image(
                                                ui,
                                                &row.cover_url,
                                                cover_rect,
                                            );
                                        }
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
                                        if row.archived {
                                            ui.label(
                                                egui::RichText::new(tr(
                                                    app,
                                                    "library.archivedTag",
                                                    "Archive",
                                                ))
                                                .small()
                                                .color(tokens.muted)
                                                .background_color(tokens.panel_strong),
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
                                        if app.data.prefs.show_card_stats {
                                            let stats_mode =
                                                app.data.prefs.card_stats_mode.as_str();
                                            let stat_locale = app.data.prefs.locale.as_str();
                                            ui.horizontal_wrapped(|ui| {
                                                stat_label(
                                                    ui,
                                                    row.known_pct,
                                                    row.known_count,
                                                    stats_mode,
                                                    stat_locale,
                                                    "known/ignored",
                                                    tokens.green,
                                                    tokens.muted,
                                                );
                                                ui.add_space(12.0);
                                                stat_label(
                                                    ui,
                                                    row.learning_pct,
                                                    row.learning_count,
                                                    stats_mode,
                                                    stat_locale,
                                                    "learning",
                                                    tokens.blue,
                                                    tokens.muted,
                                                );
                                                ui.add_space(12.0);
                                                stat_label(
                                                    ui,
                                                    row.new_pct,
                                                    row.new_count,
                                                    stats_mode,
                                                    stat_locale,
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
                                                egui::ProgressBar::new(
                                                    row.progress_pct as f32 / 100.0,
                                                )
                                                .desired_width(ui.available_width())
                                                .fill(tokens.accent),
                                            );
                                        }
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
                                                let archive_label = if row.archived {
                                                    tr(app, "library.unarchiveBook", "Unarchive")
                                                } else {
                                                    tr(app, "library.archiveBook", "Archive")
                                                };
                                                if ui.button(archive_label).clicked() {
                                                    archive_clicked.set(true);
                                                }
                                                if ui
                                                    .button(tr(app, "editBook.title", "Edit book"))
                                                    .clicked()
                                                {
                                                    edit_clicked.set(true);
                                                }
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
                        } else if edit_clicked.get() {
                            open_edit_book(app, &row.id);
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
                        } else if archive_clicked.get() {
                            let now_archived = !row.archived;
                            let profile = app.data.profile_mut();
                            if now_archived {
                                if !profile.archived_book_ids.iter().any(|id| id == &row.id) {
                                    profile.archived_book_ids.push(row.id.clone());
                                }
                            } else {
                                profile.archived_book_ids.retain(|id| id != &row.id);
                            }
                            app.save();
                            app.set_status(tr(
                                app,
                                if now_archived {
                                    "toast.bookArchived"
                                } else {
                                    "toast.bookUnarchived"
                                },
                                if now_archived {
                                    "Text moved to archive."
                                } else {
                                    "Text restored from archive."
                                },
                            ));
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
