//! Export view: native transfer ZIP, words-as-YAML, and Anki TSV export.
//!
//! The transfer package is a *native-only* format (a single `state.yaml`
//! holding the whole native `AppData`, plus a `manifest.json`). It is not
//! the production desktop/Android ZIP (per-record YAML files + book images,
//! see README "Exports, imports, and backups") and is labelled as such.
//! The separate production section below imports and exports the real
//! production transfer ZIP (`store::import_production_zip` /
//! `store::export_production_zip`, sha256-named record files).
//!
//! The Anki TSV mirrors production `src-tauri/src/vocab_export/tsv.rs`:
//! `#separator:tab` / `#html:false` / `#columns:word<TAB>translation<TAB>
//! context<TAB>article` header lines, tab-separated rows in that column
//! order, whitespace-collapsed cells, sorted by word. The exported
//! statuses come from `prefs.anki_export_statuses` (production
//! `state/defaults.ts` `ankiExportStatuses` defaults to `["learning"]`,
//! editable in Settings). The article column comes from `entry.article`
//! (empty for entries without one; the trailing tab is kept).

use crate::app::{tokens_for, ThemeTokens, WordHunterApp};
use crate::model::{now_iso, AppData, VocabStatus, WordEntry};
use eframe::egui;
use std::io::{Cursor, Read, Write};
use std::path::Path;
#[cfg(not(target_os = "android"))]
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};

const TRANSFER_FORMAT: &str = "wordhunter-native-transfer";
const TRANSFER_DEFAULT_NAME: &str = "wordhunter-native-transfer.zip";
const PRODUCTION_DEFAULT_NAME: &str = "wordhunter-desktop-transfer.zip";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingClear {
    Words,
    Library,
    Everything,
}

enum BgExportOutcome {
    ExportDone(Result<String, String>),
    ImportDone(Result<(AppData, crate::store::ImportReport, Option<std::path::PathBuf>, String), String>),
}

#[derive(Default)]
struct ExportState {
    /// Two-step import confirm: a parsed package waiting for confirmation.
    armed: bool,
    pending: Option<AppData>,
    pending_texts: usize,
    pending_words: usize,
    pending_name: String,
    /// Profile count for production-package confirms (0 for native ZIPs).
    pending_profiles: usize,
    /// True when the pending package is a production transfer ZIP.
    pending_production: bool,
    /// Staged directory holding extracted book images until import confirmation.
    pending_staged_dir: Option<std::path::PathBuf>,
    /// Target status assigned to newly created entries during Anki TSV import
    /// (discussion #279: allows importing core vocabulary lists directly as Known).
    anki_import_status: VocabStatus,
    /// Armed two-step clear action (words, library, or everything) awaiting confirmation.
    clear_armed: Option<PendingClear>,
    /// Background ZIP export/import worker so large archives never freeze the UI.
    bg_label: String,
    bg_rx: Option<std::sync::mpsc::Receiver<BgExportOutcome>>,
    /// Pending bytes + status message for Android `CREATE_DOCUMENT` save.
    #[cfg(target_os = "android")]
    pending_android_export: Option<(Vec<u8>, String)>,
    /// Pending pre-clear backup bytes + clear action for Android SAF save.
    #[cfg(target_os = "android")]
    pending_android_preclear: Option<(Vec<u8>, PendingClear)>,
}

static STATE: OnceLock<Mutex<ExportState>> = OnceLock::new();

fn state_lock() -> MutexGuard<'static, ExportState> {
    STATE
        .get_or_init(|| Mutex::new(ExportState::default()))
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

/// Force a card frame to the full available width (frames otherwise
/// shrink to their content, leaving short cards half-width on desktop).
/// Widths below 700 keep shrink-to-content: inside a ScrollArea the
/// reported available width can exceed the frame's inner width, and
/// forcing it there would push the card past the right edge.
fn full_width_spacer(ui: &mut egui::Ui) {
    let avail = ui.available_width();
    if avail >= 700.0 {
        ui.allocate_exact_size(egui::vec2(avail, 0.0), egui::Sense::hover());
    }
}

/// Production panel-card frame (`panel` fill, hairline border, radius 8).
fn card_frame(tokens: ThemeTokens) -> egui::Frame {
    egui::Frame::new()
        .fill(tokens.panel)
        .stroke(egui::Stroke::new(1.0, tokens.line))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(16))
}

fn section_heading(ui: &mut egui::Ui, tokens: ThemeTokens, text: &str) {
    ui.label(
        egui::RichText::new(text.to_string())
            .strong()
            .font(crate::app::heading_font(16.0, tokens.name))
            .size(16.0)
            .color(tokens.ink),
    );
}

fn total_words(data: &AppData) -> usize {
    data.profiles.values().map(|p| p.vocab.len()).sum()
}

// --- Native transfer ZIP ----------------------------------------------------

fn build_transfer_zip(data: &AppData) -> Result<Vec<u8>, String> {
    let state_yaml = serde_yaml_ng::to_string(data).map_err(|e| e.to_string())?;
    let manifest = serde_json::to_string_pretty(&serde_json::json!({
        "format": TRANSFER_FORMAT,
        "version": 1,
        "exported_at": now_iso(),
        "texts": data.texts.len(),
        "words": total_words(data),
    }))
    .map_err(|e| e.to_string())?;

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        let options: zip::write::SimpleFileOptions = zip::write::FileOptions::default();
        writer
            .start_file("state.yaml", options)
            .map_err(|e| e.to_string())?;
        writer
            .write_all(state_yaml.as_bytes())
            .map_err(|e| e.to_string())?;
        writer
            .start_file("manifest.json", options)
            .map_err(|e| e.to_string())?;
        writer
            .write_all(manifest.as_bytes())
            .map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(cursor.into_inner())
}

fn read_app_data_from_zip(bytes: Vec<u8>) -> Result<AppData, String> {
    const MAX_STATE_YAML_BYTES: u64 = 64 * 1024 * 1024;
    if bytes.len() as u64 > 256 * 1024 * 1024 {
        return Err("ZIP package exceeds the 256 MiB limit.".to_string());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut state_name: Option<String> = None;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        if name == "state.yaml" || name.ends_with("/state.yaml") {
            state_name = Some(name);
            break;
        }
    }
    let state_name = state_name.ok_or_else(|| "state.yaml not found in ZIP".to_string())?;
    let file = archive.by_name(&state_name).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    file.take(MAX_STATE_YAML_BYTES.saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() as u64 > MAX_STATE_YAML_BYTES {
        return Err("state.yaml exceeds the 64 MiB uncompressed limit.".to_string());
    }
    let text = String::from_utf8(raw).map_err(|e| format!("Invalid UTF-8 in state.yaml: {e}"))?;
    serde_yaml_ng::from_str(&text).map_err(|e| format!("Invalid state.yaml: {e}"))
}

// --- Anki TSV (production vocab_export.rs format) ---------------------------

/// Mirrors `clean_cell` in production `vocab_export/tsv.rs`.
fn clean_cell(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c == '\t' || c == '\r' || c == '\n' {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Production context is the first example, else the note. The native
/// entry stores the sentence in `context`/`example`, so prefer those.
fn entry_context(entry: &WordEntry) -> String {
    for raw in [&entry.context, &entry.example, &entry.note] {
        let cleaned = clean_cell(raw);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    String::new()
}

fn display_word<'a>(key: &'a str, entry: &'a WordEntry) -> &'a str {
    if entry.word.trim().is_empty() {
        key
    } else {
        entry.word.as_str()
    }
}

/// Statuses selected for Anki export (`prefs.anki_export_statuses`, parsed
/// with `VocabStatus::from_str_lossy`), deduplicated in first-seen order.
fn selected_anki_statuses(app: &WordHunterApp) -> Vec<VocabStatus> {
    let mut selected: Vec<VocabStatus> = Vec::new();
    for raw in &app.data.prefs.anki_export_statuses {
        let status = VocabStatus::from_str_lossy(raw);
        if !selected.contains(&status) {
            selected.push(status);
        }
    }
    selected
}

/// Builds the Anki TSV for words whose status is in
/// `prefs.anki_export_statuses` (production default
/// `ankiExportStatuses: ["learning"]`). Returns (content, row count).
fn build_anki_tsv(app: &WordHunterApp) -> (String, usize) {
    let selected = selected_anki_statuses(app);
    let mut entries: Vec<(&String, &WordEntry)> = Vec::new();
    if let Some(profile) = app.data.profile() {
        for (key, entry) in &profile.vocab {
            if selected.contains(&entry.status) {
                entries.push((key, entry));
            }
        }
    }
    entries.sort_by(|a, b| {
        display_word(a.0, a.1)
            .to_lowercase()
            .cmp(&display_word(b.0, b.1).to_lowercase())
    });

    // DEFAULT_ANKI_HEADER in production tsv.rs, with localized column names.
    let mut out = export_anki_header(app);
    let mut count = 0usize;
    for (key, entry) in &entries {
        let word = clean_cell(display_word(key, entry));
        if word.is_empty() {
            continue;
        }
        let translation = clean_cell(&entry.translation);
        let context = entry_context(entry);
        let article = clean_cell(&entry.article);
        out.push_str(&format!("{word}\t{translation}\t{context}\t{article}\n"));
        count += 1;
    }
    (out, count)
}

/// Imports an Anki TSV export into the current profile, mirroring
/// production `importAnkiTsv` (`sync-actions.ts`): per row, resolve
/// the canonical vocabulary key (existing alias keys win), create
/// the entry when missing (status New, native SRS defaults), set
/// the translation only when non-empty and different, overwrite
/// the article when non-empty, and store the context's sentence
/// for the word as the entry example (production prepends it to
/// `examples`; the native single `example` field follows the WoW
/// import precedent). Status/SRS/note are never touched; every
/// processed row bumps `updated_at` and counts toward the toast.
fn import_anki_tsv(app: &mut WordHunterApp, path: &Path, target_status: VocabStatus) {
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > crate::import_formats::MAX_ANKI_IMPORT_BYTES as u64 {
            app.set_status(
                tr(
                    app,
                    "toast.backupTooLarge",
                    "The backup is too large to import (maximum {mb} MB).",
                )
                .replace("{mb}", "32"),
            );
            return;
        }
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            app.set_status(format!("Could not import file: {e}"));
            return;
        }
    };
    let source = String::from_utf8_lossy(&bytes);
    let (_header_found, rows) = crate::import_formats::parse_anki_tsv(&source);
    let lang = app.current_lang();

    // Production's resolveVocabularyKey: an existing key normalizing
    // to the same canonical key wins over the canonical key itself.
    let mut alias: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    if let Some(profile) = app.data.profile() {
        for key in profile.vocab.keys() {
            let canon = crate::tokenizer::vocabulary_word_key(key, &lang);
            if !canon.is_empty() {
                alias.entry(canon).or_insert_with(|| key.clone());
            }
        }
    }

    let mut count = 0usize;
    for row in &rows {
        let canonical = crate::tokenizer::vocabulary_word_key(&row.word, &lang);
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
        let today = crate::model::today_iso();
        let entry = profile
            .vocab
            .entry(key.clone())
            .or_insert_with(|| WordEntry {
                word: row.word.clone(),
                status: target_status,
                next_date: if target_status == VocabStatus::Known {
                    String::new()
                } else {
                    today.clone()
                },
                learning_started_at: if target_status == VocabStatus::Learning {
                    today.clone()
                } else {
                    String::new()
                },
                ..WordEntry::default()
            });
        if !row.translation.is_empty() && entry.translation != row.translation {
            entry.translation = row.translation.clone();
            entry.translation_source.clear();
            entry.translation_language.clear();
            entry.translation_auto_rejected = false;
        }
        if !row.article.is_empty() {
            entry.article = row.article.clone();
        }
        if let Some(sentence) =
            crate::views::library::wow_sentence_for_word(&row.context, &row.word, &canonical, &lang)
        {
            if entry.example != sentence {
                entry.example = sentence;
            }
        }
        entry.updated_at = now_iso();
        count += 1;
    }
    app.save();
    app.set_status(
        tr(app, "toast.importDoneCount", "Import finished ({count}).")
            .replace("{count}", &count.to_string()),
    );
}

// --- File dialogs (desktop only; rfd has no Android backend here) ----------

#[cfg(not(target_os = "android"))]
fn save_path(default_name: &str, filters: &[&str]) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("Word Hunter export", filters)
        .set_file_name(default_name)
        .save_file()
}

#[cfg(not(target_os = "android"))]
fn open_zip_path() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("ZIP package", &["zip"])
        .pick_file()
}

fn clear_words_for_profile(app: &mut WordHunterApp) {
    let profile = app.data.profile_mut();
    profile.vocab.clear();
    profile.reviews_by_day.clear();
    app.notify_data_replaced();
    app.save();
}

fn dated_export_name(prefix: &str, ext: &str) -> String {
    let today = crate::model::today_iso();
    format!("{prefix}-{today}.{ext}")
}

fn export_anki_header(app: &WordHunterApp) -> String {
    let hdr = app.t("settings.ankiTsvHeader");
    let cols = if hdr.is_empty() || hdr == "settings.ankiTsvHeader" {
        "Word\tTranslation\tContext\tArticle".to_string()
    } else {
        hdr.replace(',', "\t")
    };
    format!("#separator:tab\n#html:false\n#columns:{cols}\n")
}

fn clear_library_data(app: &mut WordHunterApp) {
    let lang = app.current_lang();
    let mut removed_ids: Vec<String> = Vec::new();
    app.data.texts.retain(|t| {
        let belongs = t.language.trim().is_empty() || t.language.eq_ignore_ascii_case(&lang);
        if belongs {
            removed_ids.push(t.id.clone());
            false
        } else {
            true
        }
    });
    for id in &removed_ids {
        app.store.remove_book_images(id);
        app.data.prefs.reader_bookmarks.remove(id);
    }
    let starter_ids: std::collections::HashSet<String> = crate::starter_books::for_lang(&lang)
        .into_iter()
        .map(|b| b.id.clone())
        .collect();
    app.data.prefs.builtin_positions.retain(|id, _| !starter_ids.contains(id));
    app.data.prefs.last_read_text_ids.remove(&lang);
    let profile = app.data.profile_mut();
    profile.archived_book_ids.clear();
    profile.hidden_built_in_books.clear();
    app.selected_text_id = None;
    app.notify_data_replaced();
    app.save();
}

fn clear_everything_data(app: &mut WordHunterApp) {
    let _ = app.store.wipe_all_local_data();
    let mut fresh = crate::model::seed_data();
    fresh.prefs.locale = app.data.prefs.locale.clone();
    fresh.prefs.theme = app.data.prefs.theme.clone();
    fresh.prefs.learning_language = app.data.prefs.learning_language.clone();
    fresh.prefs.privacy_choice_made = app.data.prefs.privacy_choice_made;
    fresh.prefs.language_onboarding_done = app.data.prefs.language_onboarding_done;
    app.data = fresh;
    app.selected_text_id = None;
    app.selected_word_key = None;
    app.notify_data_replaced();
    app.save();
}

fn apply_clear(app: &mut WordHunterApp, kind: PendingClear) {
    match kind {
        PendingClear::Words => clear_words_for_profile(app),
        PendingClear::Library => clear_library_data(app),
        PendingClear::Everything => clear_everything_data(app),
    }
    let backup_msg = tr(app, "toast.backupCreated", "Backup created before clearing data.");
    let cleared_msg = tr(app, "toast.dataCleared", "Local data cleared.");
    app.set_status(format!("{backup_msg} {cleared_msg}"));
}

#[cfg(not(target_os = "android"))]
fn open_tsv_path() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("Anki TSV", &["tsv", "txt"])
        .pick_file()
}

#[cfg(not(target_os = "android"))]
fn open_lua_path() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("WordHunterWoW SavedVariables", &["lua"])
        .pick_file()
}

#[cfg(target_os = "android")]
fn poll_android_pickers(app: &mut WordHunterApp) {
    if let Some(outcome) = crate::android_jni::poll_document_picker_for("export-import-native") {
        match outcome {
            Ok(uri) => match crate::android_jni::copy_picker_uri_to_file(&uri) {
                Ok(path) => {
                    let result = std::fs::read(&path)
                        .map_err(|e| e.to_string())
                        .and_then(read_app_data_from_zip);
                    let _ = std::fs::remove_file(&path);
                    match result {
                        Ok(data) => {
                            let texts = data.texts.len();
                            let words = total_words(&data);
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "package.zip".to_string());
                            {
                                let mut st = state_lock();
                                st.pending = Some(data);
                                st.pending_texts = texts;
                                st.pending_words = words;
                                st.pending_name = name.clone();
                                st.pending_profiles = 0;
                                st.pending_production = false;
                                st.armed = true;
                            }
                            app.set_status(format!(
                                "Loaded {name} ({texts} texts · {words} words). Confirm to replace current data."
                            ));
                        }
                        Err(e) => {
                            let mut st = state_lock();
                            st.pending = None;
                            st.armed = false;
                            drop(st);
                            app.set_status(format!("Could not import ZIP package: {e}"));
                        }
                    }
                }
                Err(e) => app.set_status(format!("Could not import ZIP package: {e}")),
            },
            Err(_) => {}
        }
    }
    if let Some(outcome) = crate::android_jni::poll_document_picker_for("export-import-prod") {
        match outcome {
            Ok(uri) => match crate::android_jni::copy_picker_uri_to_file(&uri) {
                Ok(path) => {
                    let result = crate::store::import_production_zip_staged(&path);
                    let _ = std::fs::remove_file(&path);
                    match result {
                        Ok((data, report, staged_dir)) => {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "package.zip".to_string());
                            let old_staged = {
                                let mut st = state_lock();
                                st.pending = Some(data);
                                st.pending_texts = report.texts;
                                st.pending_words = report.vocab_words;
                                st.pending_profiles = report.profiles;
                                st.pending_name = name.clone();
                                st.pending_production = true;
                                st.armed = true;
                                std::mem::replace(&mut st.pending_staged_dir, staged_dir)
                            };
                            if let Some(dir) = old_staged {
                                let _ = std::fs::remove_dir_all(dir);
                            }
                            app.set_status(format!(
                                "Loaded {name} ({} profiles · {} texts · {} words). Confirm to merge with current data.",
                                report.profiles, report.texts, report.vocab_words
                            ));
                        }
                        Err(e) => {
                            let old_staged = {
                                let mut st = state_lock();
                                st.pending = None;
                                st.pending_production = false;
                                st.armed = false;
                                st.pending_staged_dir.take()
                            };
                            if let Some(dir) = old_staged {
                                let _ = std::fs::remove_dir_all(dir);
                            }
                            app.set_status(format!("Could not import production ZIP: {e}"));
                        }
                    }
                }
                Err(e) => app.set_status(format!("Could not import production ZIP: {e}")),
            },
            Err(_) => {}
        }
    }
    if let Some(outcome) = crate::android_jni::poll_document_picker_for("export-import-anki") {
        match outcome {
            Ok(uri) => match crate::android_jni::copy_picker_uri_to_file(&uri) {
                Ok(path) => {
                    let target_status = state_lock().anki_import_status;
                    import_anki_tsv(app, &path, target_status);
                    let _ = std::fs::remove_file(&path);
                }
                Err(e) => app.set_status(format!("Could not import file: {e}")),
            },
            Err(_) => {}
        }
    }
    if let Some(outcome) = crate::android_jni::poll_document_picker_for("export-import-wow") {
        match outcome {
            Ok(uri) => match crate::android_jni::copy_picker_uri_to_file(&uri) {
                Ok(path) => {
                    crate::views::library::import_wow_addon_file(app, &path);
                    let _ = std::fs::remove_file(&path);
                }
                Err(e) => app.set_status(format!("Could not import file: {e}")),
            },
            Err(_) => {}
        }
    }
    if let Some(outcome) = crate::android_jni::poll_document_picker_for("export-save-preclear") {
        let pending = state_lock().pending_android_preclear.take();
        if let Some((bytes, kind)) = pending {
            match outcome {
                Ok(uri) => match crate::android_jni::write_bytes_to_picker_uri(&uri, &bytes) {
                    Ok(()) => apply_clear(app, kind),
                    Err(_) => app.set_status(tr(
                        app,
                        "toast.backupRequired",
                        "Backup was cancelled or failed, so data was not cleared.",
                    )),
                },
                Err(_) => app.set_status(tr(
                    app,
                    "toast.backupRequired",
                    "Backup was cancelled or failed, so data was not cleared.",
                )),
            }
        }
    }
    if let Some(outcome) = crate::android_jni::poll_document_picker_for("export-save") {
        let pending = state_lock().pending_android_export.take();
        if let Some((bytes, ok_msg)) = pending {
            match outcome {
                Ok(uri) => match crate::android_jni::write_bytes_to_picker_uri(&uri, &bytes) {
                    Ok(()) => app.set_status(ok_msg),
                    Err(e) => app.set_status(format!("Could not save export: {e}")),
                },
                Err(_) => {}
            }
        }
    }
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    #[cfg(target_os = "android")]
    poll_android_pickers(app);
    // Poll background desktop ZIP export/import worker.
    let bg_outcome = {
        let mut st = state_lock();
        if let Some(rx) = st.bg_rx.take() {
            match rx.try_recv() {
                Ok(out) => {
                    st.bg_label.clear();
                    Some(out)
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    st.bg_rx = Some(rx);
                    ui.ctx().request_repaint_after_secs(0.15);
                    None
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    st.bg_label.clear();
                    Some(BgExportOutcome::ExportDone(Err("Background job disconnected.".to_string())))
                }
            }
        } else {
            None
        }
    };
    if let Some(outcome) = bg_outcome {
        match outcome {
            BgExportOutcome::ExportDone(Ok(msg)) => app.set_status(msg),
            BgExportOutcome::ExportDone(Err(e)) => app.set_status(e),
            BgExportOutcome::ImportDone(Ok((data, report, staged_dir, name))) => {
                let old_staged = {
                    let mut st = state_lock();
                    st.pending = Some(data);
                    st.pending_texts = report.texts;
                    st.pending_words = report.vocab_words;
                    st.pending_profiles = report.profiles;
                    st.pending_name = name.clone();
                    st.pending_production = true;
                    st.armed = true;
                    std::mem::replace(&mut st.pending_staged_dir, staged_dir)
                };
                if let Some(dir) = old_staged {
                    let _ = std::fs::remove_dir_all(dir);
                }
                app.set_status(format!(
                    "Loaded {name} ({} profiles · {} texts · {} words). Confirm to merge with current data.",
                    report.profiles, report.texts, report.vocab_words
                ));
            }
            BgExportOutcome::ImportDone(Err(e)) => {
                let old_staged = {
                    let mut st = state_lock();
                    st.pending = None;
                    st.pending_production = false;
                    st.armed = false;
                    st.pending_staged_dir.take()
                };
                if let Some(dir) = old_staged {
                    let _ = std::fs::remove_dir_all(dir);
                }
                app.set_status(format!("Could not import production ZIP: {e}"));
            }
        }
    }
    let tokens = tokens_for(&app.data.prefs.theme);
    let bg_label = state_lock().bg_label.clone();
    if !bg_label.is_empty() {
        egui::Frame::new()
            .fill(tokens.panel_strong)
            .stroke(egui::Stroke::new(1.0, tokens.accent))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(egui::RichText::new(&bg_label).color(tokens.ink));
                });
            });
        ui.add_space(6.0);
    }
    egui::ScrollArea::vertical()
        .id_salt("export-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let avail_w = ui.available_width();
            let col_w = avail_w.min(1040.0);
            let pad = ((avail_w - col_w) / 2.0).max(0.0);
            ui.horizontal(|ui| {
                if pad > 0.0 {
                    ui.add_space(pad);
                }
                ui.vertical(|ui| {
                    ui.set_width(col_w);
    let current_lang = app.current_lang();
    let selected_statuses = selected_anki_statuses(app);
    let (profile_words, selected_words) = match app.data.profile() {
        Some(p) => (
            p.vocab.len(),
            p.vocab
                .values()
                .filter(|w| selected_statuses.contains(&w.status))
                .count(),
        ),
        None => (0, 0),
    };
    let selected_labels: Vec<&str> = selected_statuses.iter().map(|s| s.as_str()).collect();

    // --- Transfer package (native format) ----------------------------------
    let mut export_zip_clicked = false;
    let mut import_zip_clicked = false;
    card_frame(tokens).show(ui, |ui| {
        full_width_spacer(ui);
        section_heading(ui, tokens, "Snapshot backup (single-file ZIP)");
        ui.label(
            egui::RichText::new(
                "Compact single-file backup containing state.yaml and manifest.json. \
                 For cross-device transfers with the desktop/Android app, use the \
                 desktop-compatible package below.",
            )
            .size(13.0)
            .color(tokens.muted),
        );
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(tr(app, "transfer.exportAll", "Export everything"))
                            .strong()
                            .color(tokens.accent_ink),
                    )
                    .fill(tokens.accent),
                )
                .clicked()
            {
                export_zip_clicked = true;
            }
            if ui
                .add(
                    egui::Button::new(tr(app, "transfer.import", "Import package"))
                        .fill(tokens.panel_strong),
                )
                .clicked()
            {
                import_zip_clicked = true;
            }
        });
    });

    // Two-step import confirm (shown once a package has been parsed).
    let pending_info = {
        let st = state_lock();
        if st.armed && st.pending.is_some() {
            Some((
                st.pending_name.clone(),
                st.pending_texts,
                st.pending_words,
                st.pending_profiles,
                st.pending_production,
            ))
        } else {
            None
        }
    };
    let mut confirm_clicked = false;
    let mut cancel_clicked = false;
    if let Some((name, texts, words, profiles, production)) = pending_info {
        ui.add_space(6.0);
        let border_color = if production { tokens.accent } else { tokens.red };
        let heading_text = if production {
            "Merge production package?"
        } else {
            "Replace current data?"
        };
        let confirm_label = if production {
            "Confirm merge"
        } else {
            "Confirm import — replace current data"
        };
        egui::Frame::new()
            .fill(tokens.panel_strong)
            .stroke(egui::Stroke::new(1.0, border_color))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(heading_text)
                        .strong()
                        .color(border_color),
                );
                if production {
                    ui.label(format!(
                        "{name}: {profiles} profiles · {texts} texts · {words} words. {}",
                        tr(
                            app,
                            "transfer.mergeHint",
                            "Import keeps other data. If the same record exists on both devices, Word Hunter keeps the one with the newer updatedAt stored in YAML."
                        )
                    ));
                } else {
                    ui.label(format!(
                        "{name}: {texts} texts · {words} words. Importing replaces all current native data."
                    ));
                }
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(confirm_label)
                                    .strong()
                                    .color(tokens.accent_ink),
                            )
                            .fill(tokens.accent),
                        )
                        .clicked()
                    {
                        confirm_clicked = true;
                    }
                    if ui.button(tr(app, "library.moveCancel", "Cancel")).clicked() {
                        cancel_clicked = true;
                    }
                });
            });
    }

    if export_zip_clicked {
        #[cfg(target_os = "android")]
        match build_transfer_zip(&app.data) {
            Ok(bytes) => {
                let ok_msg = tr(
                    app,
                    "toast.transferExported",
                    "WordHunter package exported.",
                );
                state_lock().pending_android_export = Some((bytes, ok_msg));
                if !crate::android_jni::create_document_picker_for(
                    "export-save",
                    TRANSFER_DEFAULT_NAME,
                    "application/zip",
                ) {
                    state_lock().pending_android_export = None;
                    app.set_status("Could not open the save dialog.");
                }
            }
            Err(e) => app.set_status(format!("Could not export transfer package: {e}")),
        }
        #[cfg(not(target_os = "android"))]
        {
            if let Some(path) = save_path(TRANSFER_DEFAULT_NAME, &["zip"]) {
                match build_transfer_zip(&app.data)
                    .and_then(|bytes| crate::store::write_bytes_atomic(&path, &bytes))
                {
                    Ok(()) => app.set_status(format!(
                        "{}: {}",
                        tr(
                            app,
                            "toast.transferExported",
                            "WordHunter package exported."
                        ),
                        path.display()
                    )),
                    Err(e) => app.set_status(format!("Could not export transfer package: {e}")),
                }
            }
        }
    }

    if import_zip_clicked {
        #[cfg(target_os = "android")]
        if !crate::android_jni::open_document_picker_for("export-import-native", "*/*") {
            app.set_status("Could not open the file picker.");
        }
        #[cfg(not(target_os = "android"))]
        {
            if let Some(path) = open_zip_path() {
                let result = std::fs::read(&path)
                    .map_err(|e| e.to_string())
                    .and_then(read_app_data_from_zip);
                match result {
                    Ok(data) => {
                        let texts = data.texts.len();
                        let words = total_words(&data);
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "package.zip".to_string());
                        {
                            let mut st = state_lock();
                            st.pending = Some(data);
                            st.pending_texts = texts;
                            st.pending_words = words;
                            st.pending_name = name.clone();
                            st.pending_profiles = 0;
                            st.pending_production = false;
                            st.armed = true;
                        }
                        app.set_status(format!(
                            "Loaded {name} ({texts} texts · {words} words). Confirm to replace current data."
                        ));
                    }
                    Err(e) => {
                        {
                            let mut st = state_lock();
                            st.pending = None;
                            st.armed = false;
                        }
                        app.set_status(format!("Could not import ZIP package: {e}"));
                    }
                }
            }
        }
    }

    if confirm_clicked {
        let (pending, production, staged_dir) = {
            let mut st = state_lock();
            st.armed = false;
            let production = std::mem::take(&mut st.pending_production);
            (st.pending.take(), production, st.pending_staged_dir.take())
        };
        if let Some(dir) = staged_dir {
            crate::store::commit_staged_zip_images(&dir);
        }
        if let Some(data) = pending {
            if production {
                let summary = crate::store::merge_production_data(&mut app.data, data);
                app.notify_data_replaced();
                app.save();
                app.set_status(format!(
                    "Merged package: +{} words ({} updated), +{} books ({} updated).",
                    summary.words_added,
                    summary.words_updated,
                    summary.books_added,
                    summary.books_updated
                ));
            } else {
                let texts = data.texts.len();
                let words = total_words(&data);
                let profiles = data.profiles.len();
                app.data = data;
                app.notify_data_replaced();
                app.save();
                app.set_status(format!(
                    "Package imported: {profiles} profiles · {texts} texts · {words} words. Previous data replaced."
                ));
            }
        }
    }
    if cancel_clicked {
        let staged_dir = {
            let mut st = state_lock();
            st.pending = None;
            st.pending_production = false;
            st.armed = false;
            st.pending_staged_dir.take()
        };
        if let Some(dir) = staged_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
        app.set_status(tr(app, "toast.importCancelled", "Import cancelled."));
    }

    ui.add_space(14.0);

    // --- Production format (desktop-compatible) -------------------------------
    let mut export_production_clicked = false;
    let mut import_production_clicked = false;
    card_frame(tokens).show(ui, |ui| {
        full_width_spacer(ui);
        section_heading(ui, tokens, "Production format (desktop-compatible)");
        ui.label(
            egui::RichText::new(format!(
                "The production WordHunter transfer ZIP (manifest.yaml plus per-record YAML files and book images). {}",
                tr(
                    app,
                    "transfer.mergeHint",
                    "Import keeps other data. If the same record exists on both devices, Word Hunter keeps the one with the newer updatedAt stored in YAML."
                )
            ))
            .size(13.0)
            .color(tokens.muted),
        );
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new("Export production ZIP")
                            .strong()
                            .font(crate::app::heading_font(13.0, &app.data.prefs.theme))
                            .color(tokens.accent_ink),
                    )
                    .fill(tokens.accent),
                )
                .clicked()
            {
                export_production_clicked = true;
            }
            if ui
                .add(egui::Button::new("Import production ZIP").fill(tokens.panel_strong))
                .clicked()
            {
                import_production_clicked = true;
            }
        });
    });

    if export_production_clicked {
        #[cfg(target_os = "android")]
        {
            let data_dir = app.store.path().parent().map(|p| p.to_path_buf());
            let tmp_zip = data_dir
                .as_deref()
                .unwrap_or_else(|| Path::new("."))
                .join("tmp-prod-export.zip");
            let built = crate::store::export_production_zip(
                &tmp_zip,
                &app.data,
                data_dir.as_deref(),
            )
            .and_then(|count| {
                let bytes = std::fs::read(&tmp_zip).map_err(|e| e.to_string())?;
                Ok((count, bytes))
            });
            let _ = std::fs::remove_file(&tmp_zip);
            match built {
                Ok((count, bytes)) => {
                    state_lock().pending_android_export = Some((
                        bytes,
                        format!("Exported production ZIP ({count} files)."),
                    ));
                    if !crate::android_jni::create_document_picker_for(
                        "export-save",
                        PRODUCTION_DEFAULT_NAME,
                        "application/zip",
                    ) {
                        state_lock().pending_android_export = None;
                        app.set_status("Could not open the save dialog.");
                    }
                }
                Err(e) => app.set_status(format!("Could not export production ZIP: {e}")),
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            let default_name = dated_export_name("wordhunter-desktop-transfer", "zip");
            if let Some(path) = save_path(&default_name, &["zip"]) {
                let data_dir = app.store.path().parent().map(|p| p.to_path_buf());
                let data_snap = app.data.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                {
                    let mut st = state_lock();
                    st.bg_label = "Exporting production ZIP…".to_string();
                    st.bg_rx = Some(rx);
                }
                let path_clone = path.clone();
                let _ = std::thread::Builder::new()
                    .name("wh-zip-export".to_string())
                    .spawn(move || {
                        let res = crate::store::export_production_zip(
                            &path_clone,
                            &data_snap,
                            data_dir.as_deref(),
                        )
                        .map(|count| {
                            format!(
                                "Exported production ZIP ({count} files) to {}",
                                path_clone.display()
                            )
                        })
                        .map_err(|e| format!("Could not export production ZIP: {e}"));
                        let _ = tx.send(BgExportOutcome::ExportDone(res));
                    });
            }
        }
    }

    if import_production_clicked {
        #[cfg(target_os = "android")]
        if !crate::android_jni::open_document_picker_for("export-import-prod", "*/*") {
            app.set_status("Could not open the file picker.");
        }
        #[cfg(not(target_os = "android"))]
        {
            if let Some(path) = open_zip_path() {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "package.zip".to_string());
                let (tx, rx) = std::sync::mpsc::channel();
                {
                    let mut st = state_lock();
                    st.bg_label = format!("Reading {name}…");
                    st.bg_rx = Some(rx);
                }
                let _ = std::thread::Builder::new()
                    .name("wh-zip-import".to_string())
                    .spawn(move || {
                        let res = crate::store::import_production_zip_staged(&path)
                            .map(|(d, r, sd)| (d, r, sd, name));
                        let _ = tx.send(BgExportOutcome::ImportDone(res));
                    });
            }
        }
    }

    ui.add_space(14.0);

    // --- Words only (ZIP + legacy single-profile YAML) -----------------------
    card_frame(tokens).show(ui, |ui| {
        full_width_spacer(ui);
        section_heading(ui, tokens, &tr(app, "transfer.wordsTitle", "Words only"));
        ui.label(
            egui::RichText::new(format!(
                "{} ({current_lang}: {profile_words} words.)",
                tr(
                    app,
                    "transfer.wordsHint",
                    "A small package with words, translations, statuses and change dates, without books or images."
                )
            ))
            .size(13.0)
            .color(tokens.muted),
        );
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(tr(app, "transfer.exportWords", "Export words"))
                            .strong()
                            .font(crate::app::heading_font(13.0, &app.data.prefs.theme))
                            .color(tokens.accent_ink),
                    )
                    .fill(tokens.accent),
                )
                .clicked()
            {
                #[cfg(target_os = "android")]
                {
                    let data_dir = app.store.path().parent().map(|p| p.to_path_buf());
                    let tmp_zip = data_dir
                        .as_deref()
                        .unwrap_or_else(|| Path::new("."))
                        .join("tmp-words-export.zip");
                    let built = crate::store::export_production_words_zip(&tmp_zip, &app.data)
                        .and_then(|count| {
                            let bytes = std::fs::read(&tmp_zip).map_err(|e| e.to_string())?;
                            Ok((count, bytes))
                        });
                    let _ = std::fs::remove_file(&tmp_zip);
                    match built {
                        Ok((count, bytes)) => {
                            state_lock().pending_android_export = Some((
                                bytes,
                                format!("Exported words-only ZIP ({count} files)."),
                            ));
                            if !crate::android_jni::create_document_picker_for(
                                "export-save",
                                "wordhunter-words.zip",
                                "application/zip",
                            ) {
                                state_lock().pending_android_export = None;
                                app.set_status("Could not open the save dialog.");
                            }
                        }
                        Err(e) => app.set_status(format!("Could not export words ZIP: {e}")),
                    }
                }
                #[cfg(not(target_os = "android"))]
                {
                    let words_name = dated_export_name("wordhunter-words", "zip");
                    if let Some(path) = save_path(&words_name, &["zip"]) {
                        match crate::store::export_production_words_zip(&path, &app.data) {
                            Ok(count) => app.set_status(format!(
                                "Exported words-only ZIP ({count} files) to {}",
                                path.display()
                            )),
                            Err(e) => app.set_status(format!("Could not export words ZIP: {e}")),
                        }
                    }
                }
            }
            if ui
                .add(egui::Button::new("Export profile YAML").fill(tokens.panel_strong))
                .clicked()
            {
                #[cfg(target_os = "android")]
                {
                    let exported = app
                        .data
                        .profile()
                        .map(|p| serde_yaml_ng::to_string(&p.vocab).map_err(|e| e.to_string()))
                        .transpose();
                    match exported {
                        Ok(Some(yaml)) => {
                            let default_name = format!("wordhunter-words-{current_lang}.yaml");
                            state_lock().pending_android_export = Some((
                                yaml.into_bytes(),
                                format!("Exported {profile_words} words."),
                            ));
                            if !crate::android_jni::create_document_picker_for(
                                "export-save",
                                &default_name,
                                "application/x-yaml",
                            ) {
                                state_lock().pending_android_export = None;
                                app.set_status("Could not open the save dialog.");
                            }
                        }
                        Ok(None) => {
                            app.set_status(format!("No vocabulary profile for {current_lang} yet."))
                        }
                        Err(e) => app.set_status(format!("Could not export words: {e}")),
                    }
                }
                #[cfg(not(target_os = "android"))]
                {
                    let exported = app
                        .data
                        .profile()
                        .map(|p| serde_yaml_ng::to_string(&p.vocab).map_err(|e| e.to_string()))
                        .transpose();
                    match exported {
                        Ok(Some(yaml)) => {
                            let default_name = format!("wordhunter-words-{current_lang}.yaml");
                            if let Some(path) = save_path(&default_name, &["yaml", "yml"]) {
                                match crate::store::write_bytes_atomic(&path, yaml.as_bytes()) {
                                    Ok(()) => app.set_status(format!(
                                        "Exported {profile_words} words to {}",
                                        path.display()
                                    )),
                                    Err(e) => app.set_status(format!("Could not export words: {e}")),
                                }
                            }
                        }
                        Ok(None) => {
                            app.set_status(format!("No vocabulary profile for {current_lang} yet."))
                        }
                        Err(e) => app.set_status(format!("Could not export words: {e}")),
                    }
                }
            }
        });
    });
    ui.add_space(14.0);

    // --- WordHunterWoW addon import ------------------------------------------
    card_frame(tokens).show(ui, |ui| {
        full_width_spacer(ui);
        section_heading(
            ui,
            tokens,
            &tr(app, "transfer.wowTitle", "World of Warcraft quests"),
        );
        ui.label(
            egui::RichText::new(tr(
                app,
                "transfer.wowHint",
                "Import German words, meanings, statuses, and quest context from the WordHunterWoW SavedVariables file. Select the German learning profile first.",
            ))
            .size(13.0)
            .color(tokens.muted),
        );
        ui.add_space(8.0);
        if ui
            .add(
                egui::Button::new(tr(
                    app,
                    "transfer.importWow",
                    "Import from WordHunterWoW",
                ))
                .fill(tokens.panel_strong),
            )
            .clicked()
        {
            #[cfg(target_os = "android")]
            if !crate::android_jni::open_document_picker_for("export-import-wow", "*/*") {
                app.set_status("Could not open the file picker.");
            }
            #[cfg(not(target_os = "android"))]
            {
                if let Some(path) = open_lua_path() {
                    crate::views::library::import_wow_addon_file(app, &path);
                }
            }
        }
    });
    ui.add_space(14.0);

    // --- Anki ------------------------------------------------------------------
    card_frame(tokens).show(ui, |ui| {
        full_width_spacer(ui);
        section_heading(
            ui,
            tokens,
            &tr(app, "settings.ankiTitle", "Exchange vocabulary with Anki"),
        );
        ui.label(
            egui::RichText::new(format!(
                "Exports {selected_words} words with selected statuses ({}) as TSV \
                 with columns word, translation, context, article (production format).",
                if selected_labels.is_empty() {
                    "none selected".to_string()
                } else {
                    selected_labels.join(", ")
                }
            ))
            .size(13.0)
            .color(tokens.muted),
        );
        ui.add_space(4.0);
        {
            let mut next_selected: Vec<String> = Vec::new();
            let mut any_changed = false;
            let checked_count = VocabStatus::all()
                .iter()
                .filter(|st| {
                    app.data
                        .prefs
                        .anki_export_statuses
                        .iter()
                        .any(|s| s == st.as_str())
                })
                .count();
            ui.horizontal_wrapped(|ui| {
                for status in VocabStatus::all() {
                    let code = status.as_str();
                    let label = match status {
                        VocabStatus::New => tr(app, "vocab.statusNew", "New"),
                        VocabStatus::Learning => tr(app, "vocab.statusLearning", "Learning"),
                        VocabStatus::Known => tr(app, "vocab.statusKnown", "Known"),
                        VocabStatus::Ignored => tr(app, "vocab.statusIgnored", "Ignored"),
                    };
                    let was_checked = app
                        .data
                        .prefs
                        .anki_export_statuses
                        .iter()
                        .any(|s| s == code);
                    let mut checked = was_checked;
                    let enabled = !was_checked || checked_count > 1;
                    if ui
                        .add_enabled(enabled, egui::Checkbox::new(&mut checked, label))
                        .changed()
                    {
                        any_changed = true;
                    }
                    if checked {
                        next_selected.push(code.to_string());
                    }
                }
            });
            if any_changed && !next_selected.is_empty() {
                app.data.prefs.anki_export_statuses = next_selected;
                app.save();
            }
        }
        ui.label(
            egui::RichText::new(tr(
                app,
                "settings.ankiHint",
                "TSV exports words, translations, the first context, and optional articles.",
            ))
            .small()
            .color(tokens.muted),
        );
        ui.add_space(8.0);
        if ui
            .add(
                egui::Button::new(
                    egui::RichText::new(tr(
                        app,
                        "settings.exportAnkiTsv",
                        "Export to Anki (TSV)",
                    ))
                    .strong()
                    .color(tokens.accent_ink),
                )
                .fill(tokens.accent),
            )
            .clicked()
        {
            #[cfg(target_os = "android")]
            {
                let (tsv, count) = build_anki_tsv(app);
                if count == 0 {
                    app.set_status(tr(
                        app,
                        "toast.ankiExportEmpty",
                        "No words match the selected export statuses.",
                    ));
                } else {
                    state_lock().pending_android_export = Some((
                        tsv.into_bytes(),
                        format!("Exported {count} words."),
                    ));
                    if !crate::android_jni::create_document_picker_for(
                        "export-save",
                        "vocab-anki.tsv",
                        "text/tab-separated-values",
                    ) {
                        state_lock().pending_android_export = None;
                        app.set_status("Could not open the save dialog.");
                    }
                }
            }
            #[cfg(not(target_os = "android"))]
            {
                let (tsv, count) = build_anki_tsv(app);
                if count == 0 {
                    app.set_status(tr(
                        app,
                        "toast.ankiExportEmpty",
                        "No words match the selected export statuses.",
                    ));
                } else if let Some(path) = save_path("vocab-anki.tsv", &["tsv", "txt"]) {
                    match crate::store::write_bytes_atomic(&path, tsv.as_bytes()) {
                        Ok(()) => {
                            app.set_status(format!("Exported {count} words to {}", path.display()))
                        }
                        Err(e) => app.set_status(format!("Could not export to Anki: {e}")),
                    }
                }
            }
        }
        ui.add_space(8.0);
        let target_status = {
            let mut st = state_lock();
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Import new words as:")
                        .small()
                        .color(tokens.muted),
                );
                let current_label = match st.anki_import_status {
                    VocabStatus::Learning => "Learning",
                    VocabStatus::Known => "Known",
                    _ => "New",
                };
                egui::ComboBox::from_id_salt("export-anki-import-status")
                    .selected_text(current_label)
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for (val, label) in [
                            (VocabStatus::New, "New"),
                            (VocabStatus::Learning, "Learning"),
                            (VocabStatus::Known, "Known"),
                        ] {
                            ui.selectable_value(&mut st.anki_import_status, val, label);
                        }
                    });
            });
            st.anki_import_status
        };
        ui.add_space(4.0);
        if ui
            .add(egui::Button::new(tr(
                app,
                "settings.importAnkiTsv",
                "Import from Anki (TSV)",
            )))
            .clicked()
        {
            #[cfg(target_os = "android")]
            if !crate::android_jni::open_document_picker_for("export-import-anki", "*/*") {
                app.set_status("Could not open the file picker.");
            }
            #[cfg(not(target_os = "android"))]
            {
                if let Some(path) = open_tsv_path() {
                    import_anki_tsv(app, &path, target_status);
                }
            }
        }
    });

    ui.add_space(14.0);

    // --- Danger zone: Clear word database / Clear library (mandatory backup) --
    let mut run_preclear: Option<PendingClear> = None;
    egui::Frame::new()
        .fill(tokens.panel)
        .stroke(egui::Stroke::new(1.0, tokens.red.gamma_multiply(0.6)))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            full_width_spacer(ui);
            ui.label(
                egui::RichText::new("Danger zone")
                    .strong()
                    .font(crate::app::heading_font(16.0, tokens.name))
                    .size(16.0)
                    .color(tokens.red),
            );
            ui.add_space(8.0);
            let armed_now = state_lock().clear_armed;
            ui.label(
                egui::RichText::new(tr(app, "settings.clearWordsTitle", "Clear word database"))
                    .strong()
                    .color(tokens.ink),
            );
            ui.label(
                egui::RichText::new(tr(
                    app,
                    "settings.clearWordsHint",
                    "Removes all saved words, translations, and learning progress for this language.",
                ))
                .small()
                .color(tokens.muted),
            );
            ui.add_space(4.0);
            if armed_now == Some(PendingClear::Words) {
                ui.label(
                    egui::RichText::new(tr(
                        app,
                        "toast.confirmClearWords",
                        "Delete all words and learning progress for this language?",
                    ))
                    .color(tokens.red),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("Backup & clear words")
                                    .strong()
                                    .color(tokens.accent_ink),
                            )
                            .fill(tokens.red),
                        )
                        .clicked()
                    {
                        run_preclear = Some(PendingClear::Words);
                        state_lock().clear_armed = None;
                    }
                    if ui.button(tr(app, "library.moveCancel", "Cancel")).clicked() {
                        state_lock().clear_armed = None;
                    }
                });
            } else if ui
                .button(tr(app, "settings.clearWords", "Clear words"))
                .clicked()
            {
                state_lock().clear_armed = Some(PendingClear::Words);
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(10.0);

            ui.label(
                egui::RichText::new(tr(app, "settings.clearLibraryTitle", "Clear library"))
                    .strong()
                    .color(tokens.ink),
            );
            ui.label(
                egui::RichText::new(tr(
                    app,
                    "settings.clearLibraryHint",
                    "Removes all custom texts and resets the book list while keeping your word database.",
                ))
                .small()
                .color(tokens.muted),
            );
            ui.add_space(4.0);
            if armed_now == Some(PendingClear::Library) {
                ui.label(
                    egui::RichText::new(tr(
                        app,
                        "toast.confirmClearLibrary",
                        "Delete all custom texts and reset the library while keeping words?",
                    ))
                    .color(tokens.red),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("Backup & clear library")
                                    .strong()
                                    .color(tokens.accent_ink),
                            )
                            .fill(tokens.red),
                        )
                        .clicked()
                    {
                        run_preclear = Some(PendingClear::Library);
                        state_lock().clear_armed = None;
                    }
                    if ui.button(tr(app, "library.moveCancel", "Cancel")).clicked() {
                        state_lock().clear_armed = None;
                    }
                });
            } else if ui
                .button(tr(app, "settings.clearLibrary", "Clear library"))
                .clicked()
            {
                state_lock().clear_armed = Some(PendingClear::Library);
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(10.0);

            ui.label(
                egui::RichText::new(tr(app, "settings.clearEverythingTitle", "Clear everything"))
                    .strong()
                    .color(tokens.red),
            );
            ui.label(
                egui::RichText::new(tr(
                    app,
                    "settings.clearEverythingHint",
                    "Removes all words, books, bookmarks, and reading positions across every language profile after creating a backup.",
                ))
                .small()
                .color(tokens.muted),
            );
            ui.add_space(4.0);
            if armed_now == Some(PendingClear::Everything) {
                ui.label(
                    egui::RichText::new("Delete ALL local words and books across every language?")
                        .color(tokens.red),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("Backup & wipe everything")
                                    .strong()
                                    .color(tokens.accent_ink),
                            )
                            .fill(tokens.red),
                        )
                        .clicked()
                    {
                        run_preclear = Some(PendingClear::Everything);
                        state_lock().clear_armed = None;
                    }
                    if ui.button(tr(app, "library.moveCancel", "Cancel")).clicked() {
                        state_lock().clear_armed = None;
                    }
                });
            } else if ui
                .button(tr(app, "settings.clearEverything", "Clear everything"))
                .clicked()
            {
                state_lock().clear_armed = Some(PendingClear::Everything);
            }
        });

    if let Some(kind) = run_preclear {
        let active_lang = app.current_lang();
        let clear_meta = match kind {
            PendingClear::Words => ("words", Some(active_lang.as_str())),
            PendingClear::Library => ("library", Some(active_lang.as_str())),
            PendingClear::Everything => ("everything", None),
        };
        #[cfg(target_os = "android")]
        {
            let data_dir = app.store.path().parent().map(|p| p.to_path_buf());
            let tmp_zip = data_dir
                .as_deref()
                .unwrap_or_else(|| Path::new("."))
                .join("tmp-preclear-backup.zip");
            let built = crate::store::export_production_zip_with_clear_backup(
                &tmp_zip,
                &app.data,
                data_dir.as_deref(),
                Some(clear_meta),
            )
            .and_then(|_| std::fs::read(&tmp_zip).map_err(|e| e.to_string()));
            let _ = std::fs::remove_file(&tmp_zip);
            match built {
                Ok(bytes) => {
                    let fname = dated_export_name("wordhunter-backup-before-clear", "zip");
                    state_lock().pending_android_preclear = Some((bytes, kind));
                    if !crate::android_jni::create_document_picker_for(
                        "export-save-preclear",
                        &fname,
                        "application/zip",
                    ) {
                        state_lock().pending_android_preclear = None;
                        app.set_status(tr(
                            app,
                            "toast.backupRequired",
                            "Backup was cancelled or failed, so data was not cleared.",
                        ));
                    }
                }
                Err(_) => app.set_status(tr(
                    app,
                    "toast.backupRequired",
                    "Backup was cancelled or failed, so data was not cleared.",
                )),
            }
        }
        #[cfg(not(target_os = "android"))]
        {
            let default_name = match kind {
                PendingClear::Words => dated_export_name("wordhunter-backup-before-clear-words", "zip"),
                PendingClear::Library => dated_export_name("wordhunter-backup-before-clear-library", "zip"),
                PendingClear::Everything => dated_export_name("wordhunter-backup-before-clear-all", "zip"),
            };
            if let Some(path) = save_path(&default_name, &["zip"]) {
                let data_dir = app.store.path().parent().map(|p| p.to_path_buf());
                match crate::store::export_production_zip_with_clear_backup(
                    &path,
                    &app.data,
                    data_dir.as_deref(),
                    Some(clear_meta),
                ) {
                    Ok(_) => apply_clear(app, kind),
                    Err(_) => app.set_status(tr(
                        app,
                        "toast.backupRequired",
                        "Backup was cancelled or failed, so data was not cleared.",
                    )),
                }
            } else {
                app.set_status(tr(
                    app,
                    "toast.backupRequired",
                    "Backup was cancelled or failed, so data was not cleared.",
                ));
            }
        }
    }
                });
            });
    });
}
