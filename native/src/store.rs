//! Single-file YAML persistence for the experiment, with an opt-in live
//! production-records mirror (see `WORDHUNTER_NATIVE_RECORDS_DIR` below).

use crate::model::{
    days_to_iso, seed_data, AppData, OcrWordBox, PdfOcrPage, Profile, TextDoc, VocabStatus,
    WordEntry,
};
use serde_yaml_ng::{Mapping, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

struct LiveMirrorCache {
    root: PathBuf,
    /// key -> (kind, sha256(kind, "\0", payload_yaml))
    live_hashes: HashMap<String, (String, [u8; 32])>,
    cleaned_up: bool,
}

pub struct Store {
    path: PathBuf,
    /// Opt-in live production records root (`WORDHUNTER_NATIVE_RECORDS_DIR`),
    /// unset unless the env var is set and non-empty.
    records_dir: Option<PathBuf>,
    /// Dirty-record hash cache for incremental live-mirror saves.
    live_cache: Mutex<Option<LiveMirrorCache>>,
}

impl Store {
    pub fn new() -> Self {
        Store {
            path: data_file_path(),
            records_dir: records_dir_from_env(),
            live_cache: Mutex::new(None),
        }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// The live production records root, when opt-in mode is enabled.
    #[allow(dead_code)] // diagnostics/driver accessor; load/save read the field
    pub fn records_dir(&self) -> Option<&Path> {
        self.records_dir.as_deref()
    }

    pub fn load(&self) -> Result<AppData, String> {
        // Live records mode: a set, existing, non-empty records directory
        // is authoritative and is parsed with the exact same code path as
        // the production Settings import. A missing/empty/not-a-records
        // directory falls through to the state.yaml behavior below.
        if let Some(records_dir) = &self.records_dir {
            if let Ok(root) = resolve_records_root(records_dir) {
                if records_dir_has_record_files(&root) {
                    let loaded = load_records_dir(records_dir)?;
                    *self.live_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    if let Some(native_data_dir) = self.path.parent() {
                        let live_data_dir = live_data_dir_from_records_dir(records_dir);
                        if live_data_dir != native_data_dir {
                            sync_book_images_dir(&live_data_dir, native_data_dir);
                        }
                    }
                    return Ok(loaded);
                }
            }
        }
        if !self.path.exists() {
            let data = seed_data();
            let _ = self.save(&data);
            return Ok(data);
        }
        let text = std::fs::read_to_string(&self.path).map_err(|e| e.to_string())?;
        let mut data: AppData = serde_yaml_ng::from_str(&text)
            .map_err(|e| format!("parse {}: {e}", self.path.display()))?;
        // One-shot aiExplanationsEnabled seeding: pre-field files
        // could only express "enabled" as a non-empty endpoint.
        if !data.prefs.ai_explanations_enabled_migrated {
            data.prefs.ai_explanations_enabled = !data.prefs.ai_endpoint.trim().is_empty();
            data.prefs.ai_explanations_enabled_migrated = true;
        }
        Ok(data)
    }

    pub fn save(&self, data: &AppData) -> Result<(), String> {
        // state.yaml is always written first, exactly as before; a mirror
        // failure below can never lose or roll back this write.
        let text = serde_yaml_ng::to_string(data).map_err(|e| e.to_string())?;
        write_file_atomic(&self.path, &text)?;
        if let Some(records_dir) = &self.records_dir {
            if let Err(e) = write_live_records_tree_cached(records_dir, data, &self.live_cache) {
                eprintln!(
                    "failed to mirror live production records to {}: {e}",
                    records_dir.display()
                );
                return Err(format!(
                    "saved {} but failed to mirror production records to {}: {e}",
                    self.path.display(),
                    records_dir.display()
                ));
            }
            if let Some(native_data_dir) = self.path.parent() {
                let live_data_dir = live_data_dir_from_records_dir(records_dir);
                if live_data_dir != native_data_dir {
                    sync_book_images_dir(native_data_dir, &live_data_dir);
                }
            }
        }
        Ok(())
    }

    /// Persist one book inline image (`[IMG:<img_name>]`) under the native
    /// data dir and, when the live production-records mirror is enabled,
    /// mirror it to `<live_data_dir>/books/<id>/images/<img_name>`.
    pub fn write_book_image(
        &self,
        book_id: &str,
        img_name: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, String> {
        let Some(native_data_dir) = self.path.parent() else {
            return Err("Native data directory is unavailable.".to_string());
        };
        let Some(dest) = book_image_path(native_data_dir, book_id, img_name) else {
            return Err("Invalid book image path.".to_string());
        };
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&dest, bytes).map_err(|e| e.to_string())?;
        if let Some(records_dir) = &self.records_dir {
            let live_data_dir = live_data_dir_from_records_dir(records_dir);
            if live_data_dir != native_data_dir {
                if let Some(mirror_dest) = book_image_path(&live_data_dir, book_id, img_name) {
                    if let Some(parent) = mirror_dest.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    std::fs::write(&mirror_dest, bytes).map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(dest)
    }
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

/// Default production data directory shared with the Tauri desktop app
/// (`%APPDATA%\WordHunter` on Windows, `~/Library/Application Support/WordHunter`
/// on macOS, `$XDG_DATA_HOME/WordHunter` or `~/.local/share/WordHunter` on Linux).
pub fn default_production_dir() -> PathBuf {
    const APP_NAME: &str = "WordHunter";
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return PathBuf::from(appdata).join(APP_NAME);
            }
        }
        if let Ok(home) = std::env::var("USERPROFILE") {
            if !home.trim().is_empty() {
                return PathBuf::from(home)
                    .join("AppData")
                    .join("Roaming")
                    .join(APP_NAME);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home)
                    .join("Library/Application Support")
                    .join(APP_NAME);
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join(APP_NAME);
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home).join(".local/share").join(APP_NAME);
            }
        }
    }
    PathBuf::from(APP_NAME)
}

/// Live production records root.
///
/// Precedence:
/// 1. `WORDHUNTER_NATIVE_RECORDS_DIR`: `"none"|"off"|"0"|"false"` disables live
///    mirroring; any other non-empty path enables it at that location (accepts
///    either `records/v1` itself or a parent data dir containing it).
/// 2. `WORDHUNTER_NATIVE_DATA`: when explicitly set (isolated test runs, CI,
///    and Android `android_main`), live mirroring stays off unless opted in.
/// 3. Default on desktop: share the Tauri app's `<default_production_dir>/records/v1`
///    store directly so vocabulary, texts, and progress stay live across both apps.
fn records_dir_from_env() -> Option<PathBuf> {
    if let Ok(v) = std::env::var("WORDHUNTER_NATIVE_RECORDS_DIR") {
        let trimmed = v.trim();
        if matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "none" | "off" | "0" | "false"
        ) {
            return None;
        }
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Ok(data_override) = std::env::var("WORDHUNTER_NATIVE_DATA") {
        if !data_override.trim().is_empty() {
            return None;
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        Some(default_production_dir().join("records").join("v1"))
    }
    #[cfg(target_os = "android")]
    {
        None
    }
}

/// Atomic replace: write a sibling temp file (target path with ".tmp"
/// appended), then rename it over the target (retrying once after removing
/// the target on platforms that refuse to rename over an existing file),
/// creating parent directories as needed.
fn write_file_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);
    std::fs::write(&tmp_path, text).map_err(|e| e.to_string())?;
    match std::fs::rename(&tmp_path, path) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = std::fs::remove_file(path);
            std::fs::rename(&tmp_path, path)
                .map_err(|e| format!("rename {} -> {}: {e}", tmp_path.display(), path.display()))
        }
    }
}

pub fn data_file_path() -> PathBuf {
    if let Ok(v) = std::env::var("WORDHUNTER_NATIVE_DATA") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    default_production_dir().join("native-state.yaml")
}

// ---------------------------------------------------------------------------
// Production-data import (Tauri `records/v1` per-record YAML store).
//
// On-disk envelope (src-tauri/src/store/record_files/{model,io}.rs):
//   {format: 1, schemaVersion: 2, key, kind, updatedAt: "<millis>",
//    deletedAt: "<millis>" | null, deviceId, causal: {...}, data: <payload>}
// Files live under `<data>/records/v1/{profiles,vocab,texts,prefs,hidden,books}/
// <sha256(key)>.yaml` (legacy FNV names and .json/.yml/.bak siblings are also
// read by production; *.sync-conflict-* files are skipped). Payloads:
//   profile:<lang>            -> {preferences:{dictionaryUrl,
//                                  translationSourceLanguage,...},
//                                  reviewsByDay:{day:count}, ...}
//   vocab:<lang>:<word-key>   -> WhVocabEntry (word, status, translation,
//                                  note, examples[], repetition, interval,
//                                  efactor, stability, difficulty,
//                                  srsAlgorithm, nextDate, addedAt,
//                                  updatedAt, learningStartedAt,
//                                  lastReviewedAt, knownAt, ...)
//   text:<id>                 -> WhText {id, title, author, text, lang,
//                                  level, createdAt, updatedAt, ...}
//   book:<lang>:<id>          -> same WhText shape under books/; the transfer
//                                  package layout books/<id>/book.yaml wraps
//                                  envelopes in a {records:[...]} object.
//   pref:<name>               -> the pref value directly (scalar or object)
//   hidden:<id>               -> id string (no native field; ignored)
// ---------------------------------------------------------------------------

/// Counts of what a production import actually mapped into `AppData`.
#[allow(dead_code)] // prefs_found is part of the report API (probe/callers)
#[derive(Debug, Clone, Copy, Default)]
pub struct ImportReport {
    pub profiles: usize,
    pub vocab_words: usize,
    pub texts: usize,
    pub prefs_found: bool,
}

/// One parsed production record (envelope unwrapped, tombstones removed).
struct ParsedRecord {
    key: String,
    kind: String,
    data: Value,
    updated_ms: u128,
}

/// Production transfer `is_device_secret`: a pref record whose name
/// (lowercased) ends in "apikey" belongs to the device it was entered
/// on and never travels in transfer packages.
fn is_device_secret_pref(record: &ParsedRecord) -> bool {
    record.kind == "pref"
        && record
            .key
            .strip_prefix("pref:")
            .is_some_and(|name| name.to_ascii_lowercase().ends_with("apikey"))
}

const RECORD_DIRS: [&str; 6] = ["profiles", "vocab", "texts", "prefs", "hidden", "books"];

/// Import the production Tauri store rooted at `dir`.
///
/// `dir` may be the production data dir (containing `records/v1/...`) or the
/// `records/v1` folder itself. Read-only: nothing under `dir` is written.
/// Missing per-kind subdirectories are treated as empty (production does the
/// same; real stores, for instance, may have no `hidden/` folder), while a
/// missing root layout is an error. Individual malformed files are skipped.
/// The import replaces the whole `AppData` (no merging with current state).
pub fn import_production(dir: &Path) -> Result<(AppData, ImportReport), String> {
    parse_records_dir(dir, false)
}

/// ZIP transfer import core: like [`import_production`] but incoming
/// device-secret pref records (`pref:*apikey`) are dropped, mirroring
/// production transfer restore. Live/directory imports keep them.
fn import_production_zip_tree(dir: &Path) -> Result<(AppData, ImportReport), String> {
    parse_records_dir(dir, true)
}

/// Load `AppData` from a production records directory: the exact parsing
/// path of [`import_production`] without the import report. Used by the
/// live records mode (`Store::load`); same replace-all mapping, same
/// "no records found" error for a layout with no profiles/texts.
pub fn load_records_dir(dir: &Path) -> Result<AppData, String> {
    parse_records_dir(dir, false).map(|(data, _report)| data)
}

/// Shared parsing core of [`import_production`], [`load_records_dir`]
/// and the ZIP transfer import ([`import_production_zip_tree`], which
/// additionally drops device-secret pref records).
fn parse_records_dir(
    dir: &Path,
    drop_device_secrets: bool,
) -> Result<(AppData, ImportReport), String> {
    let root = resolve_records_root(dir)?;
    let mut records = collect_records(&root);
    if drop_device_secrets {
        records.retain(|_, record| !is_device_secret_pref(record));
    }

    let mut data = AppData::default();
    // lang -> (translationSourceLanguage, dictionaryUrl, dictionaryMode)
    // from profile prefs, needed to canonicalize vocab keys of the
    // "other" profile and for the dictionary fallbacks below.
    let mut profile_prefs: BTreeMap<String, (String, String, String)> = BTreeMap::new();

    // Profiles first so vocab records land in pre-existing profiles.
    for record in records.values().filter(|r| r.kind == "profile") {
        let Some(lang) = record.key.strip_prefix("profile:") else {
            continue;
        };
        if lang.is_empty() {
            continue;
        }
        let name = ystr(&record.data, "name");
        let name = if name.trim().is_empty() {
            first_nonempty(&record.data, &["title", "label"])
        } else {
            name
        };
        let mut profile = Profile::new(lang, if name.trim().is_empty() { lang } else { &name });
        if let Some(days) = yget(&record.data, "reviewsByDay") {
            if let Value::Mapping(days) = days {
                for (day, count) in days {
                    if let (Some(day), Some(count)) = (day.as_str(), yi64(count)) {
                        profile.reviews_by_day.insert(day.to_string(), count);
                    }
                }
            }
        }
        if let Some(Value::Sequence(ids)) = yget(&record.data, "archivedBookIds") {
            let fresh: Vec<String> = ids
                .iter()
                .filter_map(|id| id.as_str())
                .filter(|id| !id.is_empty() && !profile.archived_book_ids.iter().any(|x| x == *id))
                .map(|id| id.to_string())
                .collect();
            profile.archived_book_ids.extend(fresh);
        }
        if let Some(Value::Sequence(ids)) = yget(&record.data, "hiddenBuiltInBooks") {
            let fresh: Vec<String> = ids
                .iter()
                .filter_map(|id| id.as_str())
                .filter(|id| {
                    !id.is_empty() && !profile.hidden_built_in_books.iter().any(|x| x == *id)
                })
                .map(|id| id.to_string())
                .collect();
            profile.hidden_built_in_books.extend(fresh);
        }
        if let Some(prefs) = yget(&record.data, "preferences") {
            profile_prefs.insert(
                lang.to_string(),
                (
                    ystr(prefs, "translationSourceLanguage"),
                    ystr(prefs, "dictionaryUrl"),
                    ystr(prefs, "dictionaryMode"),
                ),
            );
        }
        data.profiles.insert(lang.to_string(), profile);
    }

    // Vocabulary records into the profile named by the record key.
    for record in records.values().filter(|r| r.kind == "vocab") {
        let Some(rest) = record.key.strip_prefix("vocab:") else {
            continue;
        };
        let (lang, suffix) = match rest.split_once(':') {
            Some((lang, suffix)) => (lang, suffix),
            None => (rest, ""),
        };
        if lang.is_empty() {
            continue;
        }
        let word_field = ystr(&record.data, "word");
        let identity = if word_field.trim().is_empty() {
            suffix
        } else {
            &word_field
        };
        let effective_lang = if lang == "other" {
            profile_prefs
                .get("other")
                .map(|(source, _, _)| source.as_str())
                .filter(|source| !source.trim().is_empty())
                .unwrap_or("other")
        } else {
            lang
        };
        let computed = crate::tokenizer::vocabulary_word_key(identity, effective_lang);
        let map_key = if computed.trim().is_empty() {
            suffix.to_string()
        } else {
            computed
        };
        if map_key.is_empty() {
            continue;
        }
        let entry = map_word_entry(&record.data, identity);
        let profile = data
            .profiles
            .entry(lang.to_string())
            .or_insert_with(|| Profile::new(lang, lang));
        match profile.vocab.get(&map_key) {
            // Two on-disk records canonicalizing to one key (alias pairs):
            // keep the one with the later updatedAt.
            Some(existing)
                if !existing.updated_at.is_empty()
                    && entry.updated_at.as_str() < existing.updated_at.as_str() =>
            {
                continue;
            }
            _ => {
                profile.vocab.insert(map_key, entry);
            }
        }
    }

    // Texts and books become TextDocs. Book images are NOT imported (the
    // native model has no image assets); image-only books keep empty content.
    let mut texts: BTreeMap<(String, String), (u128, TextDoc)> = BTreeMap::new();
    for record in records
        .values()
        .filter(|r| r.kind == "text" || r.kind == "book")
    {
        let Some(doc) = map_text_doc(record) else {
            continue;
        };
        let slot = texts.entry((doc.kind.clone(), doc.id.clone()));
        match slot {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert((record.updated_ms, doc));
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                if record.updated_ms >= slot.get().0 {
                    slot.insert((record.updated_ms, doc));
                }
            }
        }
    }
    let mut text_docs: Vec<TextDoc> = texts.into_values().map(|(_, doc)| doc).collect();
    text_docs.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.title.cmp(&b.title)));
    data.texts = text_docs;

    // Preferences: one pref record per key, value is the record payload.
    // Overlay the recognized subset onto AppData::default() prefs so absent
    // keys keep native defaults (theme/locale included).
    let mut prefs_applied = false;
    let mut tts_highlight_raw: Option<bool> = None;
    let mut tts_highlight_version: Option<i64> = None;
    let mut dictionary_from_pref = false;
    let mut dictionary_mode_from_pref = false;
    for record in records.values().filter(|r| r.kind == "hidden") {
        if let Some(rest) = record.key.strip_prefix("hidden:") {
            if let Some((lang, book_id)) = rest.split_once(':') {
                if !lang.is_empty() && !book_id.is_empty() {
                    let profile = data
                        .profiles
                        .entry(lang.to_string())
                        .or_insert_with(|| Profile::new(lang, lang));
                    if !profile.hidden_built_in_books.iter().any(|x| x == book_id) {
                        profile.hidden_built_in_books.push(book_id.to_string());
                    }
                }
            }
        }
    }

    for record in records.values().filter(|r| r.kind == "pref") {
        let Some(name) = record.key.strip_prefix("pref:") else {
            continue;
        };
        let value = &record.data;
        let applied = match name {
            "theme" => match yvalue_str(value).and_then(|s| map_theme(&s)) {
                Some(theme) => {
                    data.prefs.theme = theme;
                    true
                }
                None => false,
            },
            "locale" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.locale = s;
                    true
                }
                None => false,
            },
            "learningLanguage" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.learning_language = s;
                    true
                }
                None => false,
            },
            "readerFontSize" => match yf64(value).filter(|n| *n > 0.0) {
                Some(n) => {
                    data.prefs.reader_font_size = n as f32;
                    true
                }
                None => false,
            },
            "srsAlgorithm" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.srs_algorithm = s;
                    true
                }
                None => false,
            },
            "autoAddLearningOnly" => match ybool(value) {
                Some(b) => {
                    data.prefs.auto_add_learning_only = b;
                    true
                }
                None => false,
            },
            "hideKnownIgnored" => match ybool(value) {
                Some(b) => {
                    data.prefs.hide_known_ignored = b;
                    true
                }
                None => false,
            },
            "languageOnboardingDone" => match ybool(value) {
                Some(b) => {
                    data.prefs.language_onboarding_done = b;
                    true
                }
                None => false,
            },
            "statusSoundsEnabled" => match ybool(value) {
                Some(b) => {
                    data.prefs.status_sounds_enabled = b;
                    true
                }
                None => false,
            },
            "statusSoundVolume" => match yf64(value) {
                Some(n) => {
                    data.prefs.status_sound_volume = (n as f32).clamp(0.0, 1.0);
                    true
                }
                None => false,
            },
            "inTextReviewCompletedGuesses" => match yi64(value) {
                Some(n) => {
                    data.prefs.in_text_review_completed_guesses = n;
                    true
                }
                None => false,
            },
            "inTextReview" => match ybool(value) {
                Some(b) => {
                    data.prefs.in_text_review = b;
                    true
                }
                None => false,
            },
            "cardStatsMode" => match nonempty_str(value) {
                Some(mode) if ["percentages", "counts", "both"].contains(&mode.as_str()) => {
                    data.prefs.card_stats_mode = mode;
                    true
                }
                _ => false,
            },
            "showCardStats" => match ybool(value) {
                Some(b) => {
                    data.prefs.show_card_stats = b;
                    true
                }
                None => false,
            },
            "showCovers" => match ybool(value) {
                Some(b) => {
                    data.prefs.show_covers = b;
                    true
                }
                None => false,
            },
            "selectedWordPanelItems" => match value {
                Value::Sequence(items) => {
                    let parsed: Vec<crate::model::WordPanelItemSetting> = items
                        .iter()
                        .filter_map(|item| {
                            let id = ystr(item, "id");
                            if id.is_empty() {
                                return None;
                            }
                            Some(crate::model::WordPanelItemSetting {
                                id,
                                visible: yget(item, "visible").and_then(ybool).unwrap_or(true),
                            })
                        })
                        .collect();
                    if parsed.is_empty() {
                        false
                    } else {
                        data.prefs.selected_word_panel_items =
                            crate::model::normalize_word_panel_items(&parsed);
                        true
                    }
                }
                _ => false,
            },
            "aiExplanationAutoTrigger" => match ybool(value) {
                Some(b) => {
                    data.prefs.ai_explanation_auto_trigger = b;
                    true
                }
                None => false,
            },
            "autoTranslateWords" => match ybool(value) {
                Some(b) => {
                    data.prefs.auto_translate_words = b;
                    true
                }
                None => false,
            },
            "highlightTokens" => match ybool(value) {
                Some(b) => {
                    data.prefs.highlight_tokens = b;
                    true
                }
                None => false,
            },
            "pdfHighlightThickness" => match nonempty_str(value) {
                Some(s) if ["thin", "medium", "thick"].contains(&s.as_str()) => {
                    data.prefs.pdf_highlight_thickness = s;
                    true
                }
                _ => false,
            },
            "autoLearnOnClick" => match ybool(value) {
                Some(b) => {
                    data.prefs.auto_learn_on_click = b;
                    true
                }
                None => false,
            },
            // Captured transiently; resolved after the loop like
            // production's ttsWordHighlightDefaultVersion migration.
            "ttsWordHighlight" => match ybool(value) {
                Some(b) => {
                    tts_highlight_raw = Some(b);
                    true
                }
                None => false,
            },
            "ttsWordHighlightDefaultVersion" => match yi64(value) {
                Some(n) => {
                    tts_highlight_version = Some(n);
                    true
                }
                None => false,
            },
            "removalBehavior" => match nonempty_str(value) {
                Some(s) if ["ignored", "delete"].contains(&s.as_str()) => {
                    data.prefs.removal_behavior = s;
                    true
                }
                _ => false,
            },
            "reviewReverse" => match ybool(value) {
                Some(b) => {
                    data.prefs.review_reverse = b;
                    true
                }
                None => false,
            },
            "reviewGraphType" => match nonempty_str(value) {
                Some(s)
                    if [
                        "heatmap",
                        "dueForecast",
                        "intervals",
                        "easeDistribution",
                        "repetitions",
                    ]
                    .contains(&s.as_str()) =>
                {
                    data.prefs.review_graph_type = s;
                    true
                }
                _ => false,
            },
            "reviewUpcomingVisible" => match ybool(value) {
                Some(b) => {
                    data.prefs.review_upcoming_visible = b;
                    true
                }
                None => false,
            },
            "translationSourceLanguage" => match value {
                Value::String(s) => {
                    data.prefs.translation_source_language = s.clone();
                    true
                }
                _ => false,
            },
            "translationTargetLanguage" => match value {
                Value::String(s) => {
                    data.prefs.translation_target_language = s.clone();
                    true
                }
                _ => false,
            },
            "aiExplanationEffort" => match value.as_str() {
                Some(s) if ["", "minimal", "low", "medium", "high", "max"].contains(&s.trim()) => {
                    data.prefs.ai_explanation_effort = s.trim().to_string();
                    true
                }
                _ => false,
            },
            "aiExplanationModelsCache" => {
                data.prefs.ai_explanation_models_cache = Some(value.clone());
                true
            }
            "wordDetectionAlgorithm" => match nonempty_str(value) {
                Some(s) if ["modern", "classic"].contains(&s.as_str()) => {
                    data.prefs.word_detection_algorithm = s;
                    true
                }
                _ => false,
            },
            "uiScale" => match yf64(value).filter(|n| n.is_finite()) {
                Some(n) => {
                    data.prefs.ui_scale = if n == 0.0 {
                        100.0
                    } else {
                        n.round().clamp(80.0, 150.0)
                    };
                    true
                }
                None => false,
            },
            "lastReadTextIds" => match value {
                Value::Mapping(map) => {
                    let mut ids = BTreeMap::new();
                    for (k, v) in map {
                        if let (Some(ks), Some(vs)) = (k.as_str(), v.as_str()) {
                            ids.insert(ks.to_string(), vs.to_string());
                        }
                    }
                    data.prefs.last_read_text_ids = ids;
                    true
                }
                _ => false,
            },
            "graphRange" => match nonempty_str(value) {
                Some(s) if ["recent", "all"].contains(&s.as_str()) => {
                    data.prefs.graph_range = s;
                    true
                }
                _ => false,
            },
            // Real persisted flag (Option A): endpoint/model/key stay
            // dormant while disabled; gates read the configured()
            // helper. The migration marker is set so the one-shot
            // YAML seed never overrides an imported value.
            "aiExplanationsEnabled" => match ybool(value) {
                Some(b) => {
                    data.prefs.ai_explanations_enabled = b;
                    data.prefs.ai_explanations_enabled_migrated = true;
                    true
                }
                None => false,
            },
            "disableUpdateCheck" => match ybool(value) {
                Some(b) => {
                    data.prefs.disable_update_check = b;
                    true
                }
                None => false,
            },
            "skippedVersion" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.skipped_version = s;
                    true
                }
                None => false,
            },
            "privacyChoiceMade" => match ybool(value) {
                Some(b) => {
                    data.prefs.privacy_choice_made = b;
                    true
                }
                None => false,
            },
            // Production spells this highlightNewTokens; accept both.
            "highlightNewTokens" | "highlightNew" => match ybool(value) {
                Some(b) => {
                    data.prefs.highlight_new = b;
                    true
                }
                None => false,
            },
            "dictionaryUrl" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.dictionary_url = s;
                    dictionary_from_pref = true;
                    true
                }
                None => false,
            },
            // Orphaned native equivalents, mapped both ways (production
            // spellings in pref_export_records below).
            "readerFont" => match nonempty_str(value) {
                Some(s) => {
                    // Production spells the dyslexia font "dyslexic";
                    // mono/atkinson are preserved verbatim (the native
                    // reader falls back to serif for them) so they
                    // round-trip instead of being silently dropped.
                    data.prefs.reader_font_family = if s == "dyslexic" {
                        "dyslexia".to_string()
                    } else {
                        s
                    };
                    true
                }
                None => false,
            },
            "aiExplanationEndpoint" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.ai_endpoint = s;
                    true
                }
                None => false,
            },
            "aiExplanationModel" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.ai_model = s;
                    true
                }
                None => false,
            },
            "aiExplanationApiKey" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.ai_api_key = s;
                    true
                }
                None => false,
            },
            "translationProvider" => match nonempty_str(value) {
                Some(s) if ["offline", "deepl", "google", "lmstudio"].contains(&s.as_str()) => {
                    data.prefs.translation_provider = s;
                    true
                }
                _ => false,
            },
            "deeplApiKey" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.deepl_api_key = s;
                    true
                }
                None => false,
            },
            "lmStudioEndpoint" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.lmstudio_endpoint = s;
                    true
                }
                None => false,
            },
            "lmStudioModel" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.lmstudio_model = s;
                    true
                }
                None => false,
            },
            "ankiExportStatuses" => match value {
                Value::Sequence(items) => {
                    // Production normalizeAnkiExportStatuses: keep
                    // allowed entries in order (duplicates preserved),
                    // empty/all-invalid falls back to ["learning"].
                    let mut statuses: Vec<String> = Vec::new();
                    for item in items {
                        if let Value::String(s) = item {
                            if ["new", "learning", "known", "ignored"].contains(&s.as_str()) {
                                statuses.push(s.clone());
                            }
                        }
                    }
                    if statuses.is_empty() {
                        // Production cannot represent "none":
                        // normalizeAnkiExportStatuses turns [] (or
                        // all-invalid) into ["learning"], so coerce
                        // explicitly at the boundary instead of relying
                        // on the AppData default underneath.
                        data.prefs.anki_export_statuses = vec!["learning".to_string()];
                        true
                    } else {
                        data.prefs.anki_export_statuses = statuses;
                        true
                    }
                }
                _ => false,
            },
            // Group C: reader layout / colors / TTS / dictionary /
            // offline prefs, mapped both ways (exports below).
            "readerLineHeight" => match nonempty_str(value) {
                Some(s) if ["compact", "normal", "loose"].contains(&s.as_str()) => {
                    data.prefs.reader_line_height = s;
                    true
                }
                _ => false,
            },
            "readerTextAlign" => match nonempty_str(value) {
                Some(s) if ["left", "justify"].contains(&s.as_str()) => {
                    data.prefs.reader_text_align = s;
                    true
                }
                _ => false,
            },
            "readerMaxWidth" => match nonempty_str(value) {
                Some(s) if ["narrow", "medium", "wide", "full"].contains(&s.as_str()) => {
                    data.prefs.reader_max_width = s;
                    true
                }
                _ => false,
            },
            "readerFocusMode" => match ybool(value) {
                Some(b) => {
                    data.prefs.reader_focus_mode = b;
                    true
                }
                None => false,
            },
            "readerWordPanelVisible" => match ybool(value) {
                Some(b) => {
                    data.prefs.reader_word_panel_visible = b;
                    true
                }
                None => false,
            },
            "readerSidebarWidth" => match yi64(value).filter(|n| *n > 0) {
                Some(n) => {
                    data.prefs.reader_sidebar_width = crate::model::clamp_reader_sidebar_width(n);
                    true
                }
                None => false,
            },
            "librarySidebarWidth" => match yi64(value).filter(|n| *n > 0) {
                Some(n) => {
                    data.prefs.library_sidebar_width = crate::model::clamp_library_sidebar_width(n);
                    true
                }
                None => false,
            },
            "touchControls" => match ybool(value) {
                Some(b) => {
                    data.prefs.touch_controls = b;
                    true
                }
                None => false,
            },
            "dynamicLearningColors" => match ybool(value) {
                Some(b) => {
                    data.prefs.dynamic_learning_colors = b;
                    true
                }
                None => false,
            },
            "learningColors" => match value {
                Value::Sequence(items) => {
                    let raw: Vec<String> = items
                        .iter()
                        .filter_map(|item| item.as_str().map(|s| s.to_string()))
                        .collect();
                    data.prefs.learning_colors = crate::model::normalize_learning_colors(&raw);
                    true
                }
                _ => false,
            },
            "colorNew" => match nonempty_str(value).filter(|s| crate::model::is_valid_hex_color(s))
            {
                Some(s) => {
                    data.prefs.color_new = s.to_lowercase();
                    true
                }
                None => false,
            },
            "colorLearning" => {
                match nonempty_str(value).filter(|s| crate::model::is_valid_hex_color(s)) {
                    Some(s) => {
                        data.prefs.color_learning = s.to_lowercase();
                        true
                    }
                    None => false,
                }
            }
            "colorKnown" => {
                match nonempty_str(value).filter(|s| crate::model::is_valid_hex_color(s)) {
                    Some(s) => {
                        data.prefs.color_known = s.to_lowercase();
                        true
                    }
                    None => false,
                }
            }
            "colorIgnored" => {
                match nonempty_str(value).filter(|s| crate::model::is_valid_hex_color(s)) {
                    Some(s) => {
                        data.prefs.color_ignored = s.to_lowercase();
                        true
                    }
                    None => false,
                }
            }
            "dictionaryMode" => match nonempty_str(value) {
                Some(s) if ["internal", "external"].contains(&s.as_str()) => {
                    data.prefs.dictionary_mode = s;
                    dictionary_mode_from_pref = true;
                    true
                }
                _ => false,
            },
            "ttsRate" => match nonempty_str(value) {
                Some(s) if ["slow", "normal", "fast"].contains(&s.as_str()) => {
                    data.prefs.tts_rate = s;
                    true
                }
                _ => false,
            },
            "autoTtsOnWordFocus" => match ybool(value) {
                Some(b) => {
                    data.prefs.auto_tts_on_word_focus = b;
                    true
                }
                None => false,
            },
            "autoTtsOnFlashcardOpen" => match ybool(value) {
                Some(b) => {
                    data.prefs.auto_tts_on_flashcard_open = b;
                    true
                }
                None => false,
            },
            "useEdgeTts" => match ybool(value) {
                Some(b) => {
                    data.prefs.use_edge_tts = b;
                    true
                }
                None => false,
            },
            "wordsPerPage" => match yi64(value).filter(|n| *n > 0) {
                Some(n) => {
                    data.prefs.words_per_page = n;
                    true
                }
                None => false,
            },
            "offlineTranslator" => match ybool(value) {
                Some(b) => {
                    data.prefs.offline_translator = b;
                    true
                }
                None => false,
            },
            "argosAsDict" => match ybool(value) {
                Some(b) => {
                    data.prefs.argos_as_dict = b;
                    true
                }
                None => false,
            },
            "readerBookmarks" => match value {
                Value::Mapping(map) => {
                    // Production shape: textId -> WhReaderBookmark[].
                    // Native BookmarkItem's Deserialize accepts both
                    // that shape and legacy native rows; normalize
                    // here mirrors production load normalization
                    // (cap 200/book, dedupe ids, clamp page/scroll).
                    let mut bookmarks: BTreeMap<String, Vec<crate::model::BookmarkItem>> =
                        BTreeMap::new();
                    for (text_id, items) in map {
                        let Some(text_id) = text_id.as_str() else {
                            continue;
                        };
                        let Value::Sequence(items) = items else {
                            continue;
                        };
                        let mut seen_ids: Vec<String> = Vec::new();
                        let mut parsed_items: Vec<crate::model::BookmarkItem> = Vec::new();
                        for item in items {
                            let Ok(mut bm) = serde_yaml_ng::from_value::<crate::model::BookmarkItem>(
                                item.clone(),
                            ) else {
                                continue;
                            };
                            if bm.id.trim().is_empty() || seen_ids.contains(&bm.id) {
                                continue;
                            }
                            seen_ids.push(bm.id.clone());
                            bm.label = crate::model::clean_bookmark_label(&bm.label);
                            bm.color = crate::model::clean_bookmark_color(&bm.color).to_string();
                            bm.page = bm.page.clamp(1, 1_000_000);
                            bm.scroll_top = bm.scroll_top.min(1_000_000_000);
                            bm.anchor_word = bm
                                .anchor_word
                                .as_ref()
                                .map(|s| s.trim().chars().take(160).collect::<String>())
                                .filter(|s| !s.is_empty());
                            bm.anchor_before = bm
                                .anchor_before
                                .as_ref()
                                .map(|s| s.trim().chars().take(160).collect::<String>())
                                .filter(|s| !s.is_empty());
                            bm.anchor_after = bm
                                .anchor_after
                                .as_ref()
                                .map(|s| s.trim().chars().take(160).collect::<String>())
                                .filter(|s| !s.is_empty());
                            if !matches!(
                                bm.word_algorithm.as_deref(),
                                Some("classic") | Some("modern")
                            ) {
                                bm.word_algorithm = None;
                            }
                            parsed_items.push(bm);
                            if parsed_items.len() >= 200 {
                                break;
                            }
                        }
                        if !parsed_items.is_empty() {
                            bookmarks.insert(text_id.to_string(), parsed_items);
                        }
                    }
                    data.prefs.reader_bookmarks = bookmarks;
                    true
                }
                _ => false,
            },
            _ => false,
        };
        prefs_applied |= applied;
    }
    // Production ttsWordHighlight migration: the stored boolean only
    // counts when the version marker is 1; otherwise default true.
    if tts_highlight_raw.is_some() || tts_highlight_version.is_some() {
        data.prefs.tts_word_highlight = if tts_highlight_version == Some(1) {
            tts_highlight_raw.unwrap_or(true)
        } else {
            true
        };
        data.prefs.tts_word_highlight_default_version = 1;
        prefs_applied = true;
    }
    if !dictionary_from_pref {
        if let Some((_, url, _)) = profile_prefs.get(&data.prefs.learning_language) {
            if !url.trim().is_empty() {
                let url = url.clone();
                data.prefs.dictionary_url = url;
                prefs_applied = true;
            }
        }
    }
    if !dictionary_mode_from_pref {
        if let Some((_, _, mode)) = profile_prefs.get(&data.prefs.learning_language) {
            if ["internal", "external"].contains(&mode.as_str()) {
                let mode = mode.clone();
                data.prefs.dictionary_mode = mode;
                prefs_applied = true;
            }
        }
    }

    if data.profiles.is_empty() && data.texts.is_empty() {
        return Err(format!(
            "no records found in {}: expected a production records/v1 store \
             (profiles/vocab/texts/prefs/hidden/books)",
            root.display()
        ));
    }

    let report = ImportReport {
        profiles: data.profiles.len(),
        vocab_words: data.profiles.values().map(|p| p.vocab.len()).sum(),
        texts: data.texts.len(),
        prefs_found: prefs_applied,
    };
    Ok((data, report))
}

// ---------------------------------------------------------------------------
// Production ZIP packages.
//
// Two zip shapes are accepted on import:
//  1. The production transfer package (`transfer.rs` export_transfer):
//       manifest.yaml                       {format:"wordhunter-transfer",
//                                            schemaVersion:1, appVersion,
//                                            exportedAt:"<millis>", scope:"all"}
//       words/<sha256(key)>.yaml            one envelope per vocab record
//       records/<sha256(key)>.yaml          one envelope per other record
//                                           (profile/pref/hidden/…)
//       books/<bookId>/book.yaml            {schemaVersion:1, bookId,
//                                            records:[<envelope>, …]} grouping
//                                           every text/book record of that book
//                                           (or books/<bookId>/records/
//                                           <sha256(key)>.yaml when too large)
//       books/<bookId>/images/…             book assets (not imported here)
//     Envelopes are `record_value` output: {format:1, schemaVersion:2, key,
//     kind, updatedAt:"<millis>", deletedAt:"<millis>"|null, deviceId,
//     causal:{<deviceId>:<counter>}, data:<payload>}. `causal` is a map, not
//     a string: bump_causal keeps counter = max(now_millis, prev+1) per device.
//  2. A zipped production data dir / records tree (`records/v1/<kind>/…`),
//     which `import_production` reads directly.
//
// Export (see `export_production_zip` below) mirrors shape 1: transfer
// filenames are sha256(key) hex, via the `sha2` crate.
// ---------------------------------------------------------------------------

/// Import a production ZIP package (transfer layout or zipped records tree).
///
/// Extracts into a temporary directory (path-traversal, symlink, entry-count
/// and total-size guarded, mirroring production `validated_archive_name`),
/// imports read-only via [`import_production`], then removes the temp tree.
/// The transfer layout is first rewritten into an equivalent
/// `records/v1/<kind>/` tree under the temp dir (words → vocab/, records/*
/// placed by envelope `kind`, books/<id>/book.yaml kept as the book wrapper
/// the importer already understands; images are dropped) so the existing
/// importer stays the single mapping implementation.
pub fn import_production_zip(zip_path: &Path) -> Result<(AppData, ImportReport), String> {
    let file = std::fs::File::open(zip_path)
        .map_err(|e| format!("could not open ZIP {}: {e}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("invalid ZIP {}: {e}", zip_path.display()))?;
    if archive.is_empty() {
        return Err(format!("ZIP {} is empty", zip_path.display()));
    }
    if archive.len() > 100_000 {
        return Err(format!(
            "ZIP {} has too many files ({} > 100,000)",
            zip_path.display(),
            archive.len()
        ));
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let tmp_base = if cfg!(target_os = "android") {
        data_file_path()
            .parent()
            .map(|p| p.join("tmp"))
            .unwrap_or_else(std::env::temp_dir)
    } else {
        std::env::temp_dir()
    };
    let tmp_root = tmp_base.join(format!(
        "wordhunter-zip-import-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_root);
    std::fs::create_dir_all(&tmp_root).map_err(|e| e.to_string())?;

    let result = match extract_zip(&mut archive, &tmp_root) {
        Ok(()) => import_extracted_production(&tmp_root),
        Err(e) => Err(e),
    };
    if result.is_ok() {
        // Book inline images ride along in the package under
        // books/<id>/images/; copy them into the native data dir so
        // `[IMG:name]` tokens resolve in the reader.
        if let Some(parent) = data_file_path().parent() {
            let parent = parent.to_path_buf();
            copy_imported_book_images(&tmp_root, &parent);
        }
    }
    let _ = std::fs::remove_dir_all(&tmp_root);
    result
}

/// Export `data` as a production transfer ZIP at `zip_path`; returns the
/// number of zip entries written (manifest.yaml included; one entry per
/// `words/<sha256(key)>.yaml`, `records/<sha256(key)>.yaml` and
/// `books/<id>/book.yaml` file).
///
/// Layout mirrors production `export_transfer`: `manifest.yaml`
/// (format/schemaVersion/appVersion/exportedAt-millis-string/scope "all"),
/// one `words/<sha256(key)>.yaml` envelope per vocab record, one
/// `records/<sha256(key)>.yaml` per profile/pref record, and every text
/// grouped as `books/<id>/book.yaml`
/// (`{schemaVersion:1, bookId, records:[envelope]}`). Envelopes are
/// `{format:1, schemaVersion:2, key, kind, updatedAt:"<millis>",
/// deletedAt:null, deviceId:"wordhunter-native",
/// causal:{"wordhunter-native":<millis>}, data:<payload>}` with payload
/// shapes `import_production` maps back (vocab `examples:[example]`,
/// profile `{preferences:{dictionaryUrl}, reviewsByDay}`, pref raw values
/// with theme alt→"alternative-familiar", text WhText shape).
///
/// Deviations kept: native texts are exported as text/book records without
/// book images (the native model has no image assets); a `TextDoc` with
/// kind "book" becomes a `book:<lang>:<id>` record and every other text a
/// `text:<id>` record. The native model has a single global
/// `dictionary_url`, so it is mirrored into every profile's
/// `preferences.dictionaryUrl` and also exported as `pref:dictionaryUrl`.
#[allow(dead_code)] // desktop-only caller (export view); unused on Android
pub fn export_production_zip(
    zip_path: &Path,
    data: &AppData,
    data_dir: Option<&Path>,
) -> Result<usize, String> {
    // Validate book ids up front (production `sanitize_id` rules) so an
    // invalid text id fails before a partial package is written.
    for text in &data.texts {
        validate_export_book_id(&text.id)?;
    }
    if let Some(parent) = zip_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let file = std::fs::File::create(zip_path)
        .map_err(|e| format!("could not create export {}: {e}", zip_path.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let mut entries = 0usize;

    let mut manifest = Mapping::new();
    manifest.insert("format".into(), "wordhunter-transfer".into());
    manifest.insert("schemaVersion".into(), 1i64.into());
    manifest.insert("appVersion".into(), env!("CARGO_PKG_VERSION").into());
    manifest.insert("exportedAt".into(), now_millis().to_string().into());
    manifest.insert("scope".into(), "all".into());
    write_export_zip_yaml(&mut zip, "manifest.yaml", &Value::Mapping(manifest))?;
    entries += 1;

    // Vocabulary records: words/<sha256(key)>.yaml, key vocab:<lang>:<map-key>.
    for (lang, profile) in &data.profiles {
        for (map_key, entry) in &profile.vocab {
            let key = format!("vocab:{lang}:{map_key}");
            let envelope = export_envelope(
                &key,
                "vocab",
                vocab_export_payload(map_key, entry),
                now_millis(),
            );
            write_export_zip_yaml(
                &mut zip,
                &format!("words/{}.yaml", stable_hash_hex(&key)),
                &envelope,
            )?;
            entries += 1;
        }
    }

    // Profile and pref records: records/<sha256(key)>.yaml.
    for (lang, profile) in &data.profiles {
        let key = format!("profile:{lang}");
        let envelope = export_envelope(
            &key,
            "profile",
            profile_export_payload(
                profile,
                &data.prefs.dictionary_url,
                &data.prefs.dictionary_mode,
            ),
            now_millis(),
        );
        write_export_zip_yaml(
            &mut zip,
            &format!("records/{}.yaml", stable_hash_hex(&key)),
            &envelope,
        )?;
        entries += 1;
    }
    for (name, value) in pref_export_records(&data.prefs) {
        // Production transfer packages never carry device secrets
        // (`is_device_secret`: pref keys ending in "apikey" — DeepL / AI
        // keys belong to the device they were entered on). The live
        // records mirror below keeps them; only the ZIP strips them.
        if name.to_ascii_lowercase().ends_with("apikey") {
            continue;
        }
        let key = format!("pref:{name}");
        let envelope = export_envelope(&key, "pref", value, now_millis());
        write_export_zip_yaml(
            &mut zip,
            &format!("records/{}.yaml", stable_hash_hex(&key)),
            &envelope,
        )?;
        entries += 1;
    }

    // Texts grouped by book id (the TextDoc id) into books/<id>/book.yaml.
    let mut books: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for text in &data.texts {
        let (key, kind) = if text.kind == "book" {
            (format!("book:{}:{}", text.language, text.id), "book")
        } else {
            (format!("text:{}", text.id), "text")
        };
        let envelope = export_envelope(&key, kind, text_export_payload(text), now_millis());
        books.entry(text.id.clone()).or_default().push(envelope);
    }
    for (book_id, records) in &books {
        let mut wrapper = Mapping::new();
        wrapper.insert("schemaVersion".into(), 1i64.into());
        wrapper.insert("bookId".into(), book_id.as_str().into());
        wrapper.insert("records".into(), Value::Sequence(records.clone()));
        write_export_zip_yaml(
            &mut zip,
            &format!("books/{book_id}/book.yaml"),
            &Value::Mapping(wrapper),
        )?;
        entries += 1;
    }

    // Book inline images under <data_dir>/books/<id>/images/ ride
    // along at the same package paths production uses.
    if let Some(dir) = data_dir {
        use std::io::Write as _;
        let books_root = dir.join("books");
        if let Ok(book_dirs) = std::fs::read_dir(&books_root) {
            let mut book_dirs: Vec<_> = book_dirs.flatten().collect();
            book_dirs.sort_by_key(|e| e.path());
            for book_entry in book_dirs {
                if !book_entry.path().is_dir() {
                    continue;
                }
                let Some(book_id) = book_entry.file_name().to_str().map(|s| s.to_string()) else {
                    continue;
                };
                if sanitize_book_asset_id(&book_id).is_none() {
                    continue;
                }
                let images_dir = book_entry.path().join("images");
                let Ok(files) = std::fs::read_dir(&images_dir) else {
                    continue;
                };
                let mut files: Vec<_> = files.flatten().collect();
                files.sort_by_key(|e| e.path());
                for file_entry in files {
                    if !file_entry.path().is_file() {
                        continue;
                    }
                    let Some(name) = file_entry.file_name().to_str().map(|s| s.to_string()) else {
                        continue;
                    };
                    if sanitize_book_asset_id(&name).is_none() {
                        continue;
                    }
                    let Ok(bytes) = std::fs::read(file_entry.path()) else {
                        continue;
                    };
                    if bytes.len() as u64 > MAX_BOOK_IMAGE_BYTES {
                        continue;
                    }
                    let options = zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated)
                        .unix_permissions(0o600);
                    zip.start_file(format!("books/{book_id}/images/{name}"), options)
                        .map_err(|e| e.to_string())?;
                    zip.write_all(&bytes).map_err(|e| e.to_string())?;
                    entries += 1;
                }
            }
        }
    }

    zip.finish()
        .map_err(|e| format!("could not finish export {}: {e}", zip_path.display()))?;
    Ok(entries)
}

const EXPORT_DEVICE_ID: &str = "wordhunter-native";

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Production `stable_hash`: full 64-char lowercase hex SHA-256 of the key.
fn stable_hash_hex(key: &str) -> String {
    use std::fmt::Write as _;

    let digest = Sha256::digest(key.as_bytes());
    digest
        .iter()
        .fold(String::with_capacity(64), |mut output, byte| {
            let _ = write!(output, "{byte:02x}");
            output
        })
}

/// One production envelope (`record_value` output) for `key`/`kind`.
fn export_envelope(key: &str, kind: &str, data: Value, millis: u128) -> Value {
    let mut causal = Mapping::new();
    causal.insert(
        EXPORT_DEVICE_ID.into(),
        Value::Number(u64::try_from(millis).unwrap_or(u64::MAX).into()),
    );
    let mut envelope = Mapping::new();
    envelope.insert("format".into(), 1i64.into());
    envelope.insert("schemaVersion".into(), 2i64.into());
    envelope.insert("key".into(), key.into());
    envelope.insert("kind".into(), kind.into());
    envelope.insert("updatedAt".into(), millis.to_string().into());
    envelope.insert("deletedAt".into(), Value::Null);
    envelope.insert("deviceId".into(), EXPORT_DEVICE_ID.into());
    envelope.insert("causal".into(), Value::Mapping(causal));
    envelope.insert("data".into(), data);
    Value::Mapping(envelope)
}

fn write_export_zip_yaml(
    zip: &mut zip::ZipWriter<std::fs::File>,
    name: &str,
    value: &Value,
) -> Result<(), String> {
    use std::io::Write as _;

    let yaml =
        serde_yaml_ng::to_string(value).map_err(|e| format!("could not serialize {name}: {e}"))?;
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o600);
    zip.start_file(name, options).map_err(|e| e.to_string())?;
    zip.write_all(yaml.as_bytes()).map_err(|e| e.to_string())
}

/// Production book ids are single path components (`sanitize_id` rules).
fn validate_export_book_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\', ':']) {
        return Err(format!("cannot export text with invalid book id {id:?}"));
    }
    Ok(())
}

/// Production `sanitize_id` (src-tauri/src/paths.rs): a single path
/// component with no separators/colons. Returns the id verbatim when
/// valid (production never rewrites it, it rejects).
pub fn sanitize_book_asset_id(id: &str) -> Option<String> {
    if id.contains('/') || id.contains('\\') || id.contains(':') {
        return None;
    }
    let name = Path::new(id).file_name()?.to_str()?;
    if name.is_empty() || name == "." || name == ".." || name != id {
        return None;
    }
    Some(name.to_string())
}

/// Per-image size cap for book asset copies (production paste cap is
/// 16 MB per inline image; native copies allow some headroom).
pub const MAX_BOOK_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

/// Resolve a book-inline image (`[IMG:name]` in a text) to its file
/// under `<data_dir>/books/<book>/images/<name>`, production
/// `book_image_path` layout minus its `safe_join` (sanitized single
/// components cannot escape by construction).
pub fn book_image_path(data_dir: &Path, book: &str, img: &str) -> Option<PathBuf> {
    let book = sanitize_book_asset_id(book)?;
    let img = sanitize_book_asset_id(img)?;
    Some(data_dir.join("books").join(book).join("images").join(img))
}

/// Derive the production data root (parent of `records/v1` and `books/`)
/// from a configured `WORDHUNTER_NATIVE_RECORDS_DIR`.
pub fn live_data_dir_from_records_dir(records_dir: &Path) -> PathBuf {
    let root = live_records_root(records_dir);
    if root.file_name().and_then(|n| n.to_str()) == Some("v1") {
        if let Some(records) = root.parent() {
            if records.file_name().and_then(|n| n.to_str()) == Some("records") {
                if let Some(data_dir) = records.parent() {
                    return data_dir.to_path_buf();
                }
            }
        }
    } else if root.file_name().and_then(|n| n.to_str()) == Some("records") {
        if let Some(data_dir) = root.parent() {
            return data_dir.to_path_buf();
        }
    }
    records_dir.to_path_buf()
}

/// Best-effort sync of `<src_data_dir>/books/*/images/*` into
/// `<dst_data_dir>/books/*/images/*`, skipping files whose destination
/// already exists with matching byte length and mtime >= source.
pub(crate) fn sync_book_images_dir(src_data_dir: &Path, dst_data_dir: &Path) {
    let books_root = src_data_dir.join("books");
    let Ok(book_entries) = std::fs::read_dir(&books_root) else {
        return;
    };
    let mut synced = 0usize;
    for book_entry in book_entries.flatten() {
        let Ok(book_meta) = book_entry.metadata() else {
            continue;
        };
        if !book_meta.is_dir() {
            continue;
        }
        let Some(book_raw) = book_entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Some(book_id) = sanitize_book_asset_id(&book_raw) else {
            continue;
        };
        let images_dir = book_entry.path().join("images");
        let Ok(image_entries) = std::fs::read_dir(&images_dir) else {
            continue;
        };
        for image_entry in image_entries.flatten() {
            if synced >= 10_000 {
                return;
            }
            let Ok(src_meta) = image_entry.metadata() else {
                continue;
            };
            if !src_meta.is_file() || src_meta.len() > MAX_BOOK_IMAGE_BYTES {
                continue;
            }
            let Some(name_raw) = image_entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if name_raw.contains(".sync-conflict-") {
                continue;
            }
            let Some(name) = sanitize_book_asset_id(&name_raw) else {
                continue;
            };
            let Some(dst_path) = book_image_path(dst_data_dir, &book_id, &name) else {
                continue;
            };
            if let Ok(dst_meta) = std::fs::metadata(&dst_path) {
                let up_to_date = match (src_meta.modified(), dst_meta.modified()) {
                    (Ok(sm), Ok(dm)) => dst_meta.len() == src_meta.len() && dm >= sm,
                    _ => dst_meta.len() == src_meta.len(),
                };
                if up_to_date {
                    continue;
                }
            }
            if let Some(parent) = dst_path.parent() {
                if std::fs::create_dir_all(parent).is_ok()
                    && std::fs::copy(image_entry.path(), &dst_path).is_ok()
                {
                    synced += 1;
                }
            }
        }
    }
}

/// Copy `books/<id>/images/<file>` entries out of an extracted
/// transfer ZIP tree into the native data dir (best-effort: files
/// with unsanitizable names or oversize are skipped).
fn copy_imported_book_images(src_root: &Path, data_dir: &Path) {
    let mut stack = vec![src_root.to_path_buf()];
    let mut copied = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if copied >= 10_000 {
                return;
            }
            let components: Vec<String> = path
                .components()
                .filter_map(|c| c.as_os_str().to_str().map(|s| s.to_string()))
                .collect();
            if components.len() < 4 {
                continue;
            }
            let n = components.len();
            if components[n - 4] != "books" || components[n - 2] != "images" {
                continue;
            }
            let (Some(book), Some(name)) = (
                sanitize_book_asset_id(&components[n - 3]),
                sanitize_book_asset_id(&components[n - 1]),
            ) else {
                continue;
            };
            let Ok(meta) = entry.metadata() else { continue };
            if meta.len() > MAX_BOOK_IMAGE_BYTES {
                continue;
            }
            let Some(dest) = book_image_path(data_dir, &book, &name) else {
                continue;
            };
            if let Some(parent) = dest.parent() {
                if std::fs::create_dir_all(parent).is_ok() && std::fs::copy(&path, &dest).is_ok() {
                    copied += 1;
                }
            }
        }
    }
}

/// Inverse of `map_word_entry`: production vocab payload for one entry.
/// `context`/`sourceTitle` are included only when non-empty (the importer
/// maps them back onto the entry, and reader-created entries carry them).
fn vocab_export_payload(map_key: &str, entry: &WordEntry) -> Value {
    let word = if entry.word.trim().is_empty() {
        map_key
    } else {
        entry.word.as_str()
    };
    let mut payload = Mapping::new();
    payload.insert("word".into(), word.into());
    payload.insert("status".into(), entry.status.as_str().into());
    payload.insert("translation".into(), entry.translation.clone().into());
    payload.insert("note".into(), entry.note.clone().into());
    if !entry.example.is_empty() {
        payload.insert("examples".into(), vec![entry.example.clone()].into());
    }
    payload.insert("repetition".into(), entry.repetition.into());
    payload.insert("interval".into(), entry.interval.into());
    payload.insert("efactor".into(), entry.efactor.into());
    payload.insert("stability".into(), entry.stability.into());
    payload.insert("difficulty".into(), entry.difficulty.into());
    payload.insert("srsAlgorithm".into(), entry.srs_algorithm.clone().into());
    payload.insert("nextDate".into(), entry.next_date.clone().into());
    payload.insert("addedAt".into(), entry.added_at.clone().into());
    payload.insert("updatedAt".into(), entry.updated_at.clone().into());
    payload.insert(
        "learningStartedAt".into(),
        entry.learning_started_at.clone().into(),
    );
    payload.insert(
        "lastReviewedAt".into(),
        entry.last_reviewed_at.clone().into(),
    );
    if !entry.context.is_empty() {
        payload.insert("context".into(), entry.context.clone().into());
    }
    if !entry.source_title.is_empty() {
        payload.insert("sourceTitle".into(), entry.source_title.clone().into());
    }
    if !entry.article.is_empty() {
        payload.insert("article".into(), entry.article.clone().into());
    }
    if !entry.image_url.is_empty() {
        payload.insert("imageUrl".into(), entry.image_url.clone().into());
    }
    if !entry.translation_source.is_empty() {
        payload.insert(
            "translationSource".into(),
            entry.translation_source.clone().into(),
        );
    }
    if !entry.translation_language.is_empty() {
        payload.insert(
            "translationLanguage".into(),
            entry.translation_language.clone().into(),
        );
    }
    if entry.translation_auto_rejected {
        payload.insert("translationAutoRejected".into(), true.into());
    }
    Value::Mapping(payload)
}

/// Inverse of the profile branch of `import_production`.
fn profile_export_payload(profile: &Profile, dictionary_url: &str, dictionary_mode: &str) -> Value {
    let mut payload = Mapping::new();
    if !profile.name.trim().is_empty() {
        payload.insert("name".into(), profile.name.clone().into());
    }
    let mut preferences = Mapping::new();
    preferences.insert("dictionaryUrl".into(), dictionary_url.into());
    preferences.insert("dictionaryMode".into(), dictionary_mode.into());
    payload.insert("preferences".into(), Value::Mapping(preferences));
    let mut reviews_by_day = Mapping::new();
    for (day, count) in &profile.reviews_by_day {
        reviews_by_day.insert(day.as_str().into(), (*count).into());
    }
    payload.insert("reviewsByDay".into(), Value::Mapping(reviews_by_day));
    let archived: Vec<Value> = profile
        .archived_book_ids
        .iter()
        .map(|id| Value::String(id.clone()))
        .collect();
    payload.insert("archivedBookIds".into(), Value::Sequence(archived));
    let hidden: Vec<Value> = profile
        .hidden_built_in_books
        .iter()
        .map(|id| Value::String(id.clone()))
        .collect();
    payload.insert("hiddenBuiltInBooks".into(), Value::Sequence(hidden));
    Value::Mapping(payload)
}

/// Pref records with raw values, in production spelling (theme alt is
/// exported as "alternative-familiar", the reverse of `map_theme`).
fn pref_export_records(prefs: &crate::model::Prefs) -> Vec<(&'static str, Value)> {
    let theme = match prefs.theme.as_str() {
        "alt" => "alternative-familiar",
        other => other,
    };
    let word_panel_items: Vec<Value> =
        crate::model::normalize_word_panel_items(&prefs.selected_word_panel_items)
            .iter()
            .map(|item| {
                let mut payload = Mapping::new();
                payload.insert("id".into(), item.id.clone().into());
                payload.insert("visible".into(), item.visible.into());
                Value::Mapping(payload)
            })
            .collect();
    let ai_enabled = prefs.ai_explanations_enabled;
    // Production cannot represent "export nothing": normalize turns
    // [] into ["learning"], so coerce at the boundary (the native
    // empty selection itself is kept locally).
    let anki_statuses: Vec<Value> = if prefs.anki_export_statuses.is_empty() {
        vec!["learning".to_string().into()]
    } else {
        prefs
            .anki_export_statuses
            .iter()
            .map(|s| s.clone().into())
            .collect()
    };
    let learning_colors: Vec<Value> =
        crate::model::normalize_learning_colors(&prefs.learning_colors)
            .iter()
            .map(|s| s.clone().into())
            .collect();
    // Production bookmark shape (WhReaderBookmark): the native-only
    // char `offset` is not exported (anchorOffset carries it).
    let reader_bookmarks: Value = {
        let mut map = Mapping::new();
        for (text_id, items) in &prefs.reader_bookmarks {
            if items.is_empty() {
                continue;
            }
            let seq: Vec<Value> = items
                .iter()
                .map(|bm| {
                    let mut payload = Mapping::new();
                    payload.insert("id".into(), bm.id.clone().into());
                    payload.insert("label".into(), bm.label.clone().into());
                    payload.insert(
                        "color".into(),
                        crate::model::clean_bookmark_color(&bm.color).into(),
                    );
                    payload.insert("page".into(), bm.page.max(1).into());
                    payload.insert("scrollTop".into(), bm.scroll_top.into());
                    payload.insert(
                        "wordIndex".into(),
                        bm.word_index.map(Value::from).unwrap_or(Value::Null),
                    );
                    payload.insert(
                        "anchorOffset".into(),
                        bm.anchor_offset.unwrap_or(bm.offset).into(),
                    );
                    if let Some(word) = &bm.anchor_word {
                        if !word.trim().is_empty() {
                            payload.insert("anchorWord".into(), word.clone().into());
                        }
                    }
                    if let Some(before) = &bm.anchor_before {
                        if !before.trim().is_empty() {
                            payload.insert("anchorBefore".into(), before.clone().into());
                        }
                    }
                    if let Some(after) = &bm.anchor_after {
                        if !after.trim().is_empty() {
                            payload.insert("anchorAfter".into(), after.clone().into());
                        }
                    }
                    if let Some(algorithm) = &bm.word_algorithm {
                        if ["classic", "modern"].contains(&algorithm.as_str()) {
                            payload.insert("wordAlgorithm".into(), algorithm.clone().into());
                        }
                    }
                    payload.insert("createdAt".into(), bm.created_at.clone().into());
                    Value::Mapping(payload)
                })
                .collect();
            map.insert(text_id.as_str().into(), Value::Sequence(seq));
        }
        Value::Mapping(map)
    };
    let mut records = vec![
        ("theme", theme.into()),
        ("locale", prefs.locale.clone().into()),
        ("learningLanguage", prefs.learning_language.clone().into()),
        ("readerFontSize", f64::from(prefs.reader_font_size).into()),
        ("uiScale", prefs.ui_scale.into()),
        ("srsAlgorithm", prefs.srs_algorithm.clone().into()),
        (
            "wordDetectionAlgorithm",
            prefs.word_detection_algorithm.clone().into(),
        ),
        ("autoAddLearningOnly", prefs.auto_add_learning_only.into()),
        ("hideKnownIgnored", prefs.hide_known_ignored.into()),
        ("highlightNewTokens", prefs.highlight_new.into()),
        ("highlightTokens", prefs.highlight_tokens.into()),
        (
            "pdfHighlightThickness",
            prefs.pdf_highlight_thickness.clone().into(),
        ),
        ("autoLearnOnClick", prefs.auto_learn_on_click.into()),
        ("dictionaryUrl", prefs.dictionary_url.clone().into()),
        (
            "languageOnboardingDone",
            prefs.language_onboarding_done.into(),
        ),
        ("statusSoundsEnabled", prefs.status_sounds_enabled.into()),
        (
            "statusSoundVolume",
            f64::from(prefs.status_sound_volume.clamp(0.0, 1.0)).into(),
        ),
        ("ttsWordHighlight", prefs.tts_word_highlight.into()),
        (
            "ttsWordHighlightDefaultVersion",
            prefs.tts_word_highlight_default_version.into(),
        ),
        ("removalBehavior", prefs.removal_behavior.clone().into()),
        ("reviewReverse", prefs.review_reverse.into()),
        ("reviewGraphType", prefs.review_graph_type.clone().into()),
        (
            "reviewUpcomingVisible",
            prefs.review_upcoming_visible.into(),
        ),
        (
            "inTextReviewCompletedGuesses",
            prefs.in_text_review_completed_guesses.into(),
        ),
        ("inTextReview", prefs.in_text_review.into()),
        ("cardStatsMode", prefs.card_stats_mode.clone().into()),
        ("showCardStats", prefs.show_card_stats.into()),
        ("showCovers", prefs.show_covers.into()),
        ("selectedWordPanelItems", Value::Sequence(word_panel_items)),
        (
            "aiExplanationAutoTrigger",
            prefs.ai_explanation_auto_trigger.into(),
        ),
        ("autoTranslateWords", prefs.auto_translate_words.into()),
        ("disableUpdateCheck", prefs.disable_update_check.into()),
        ("skippedVersion", prefs.skipped_version.clone().into()),
        ("privacyChoiceMade", prefs.privacy_choice_made.into()),
        // Orphaned native equivalents, production spellings (readerFont
        // "dyslexia" is exported under production's "dyslexic").
        (
            "readerFont",
            if prefs.reader_font_family == "dyslexia" {
                "dyslexic".to_string()
            } else {
                prefs.reader_font_family.clone()
            }
            .into(),
        ),
        ("aiExplanationsEnabled", ai_enabled.into()),
        ("aiExplanationEndpoint", prefs.ai_endpoint.clone().into()),
        ("aiExplanationModel", prefs.ai_model.clone().into()),
        (
            "aiExplanationEffort",
            prefs.ai_explanation_effort.clone().into(),
        ),
        ("aiExplanationApiKey", prefs.ai_api_key.clone().into()),
        (
            "translationProvider",
            prefs.translation_provider.clone().into(),
        ),
        (
            "translationSourceLanguage",
            prefs.translation_source_language.clone().into(),
        ),
        (
            "translationTargetLanguage",
            prefs.translation_target_language.clone().into(),
        ),
        ("deeplApiKey", prefs.deepl_api_key.clone().into()),
        ("lmStudioEndpoint", prefs.lmstudio_endpoint.clone().into()),
        ("lmStudioModel", prefs.lmstudio_model.clone().into()),
        ("ankiExportStatuses", Value::Sequence(anki_statuses)),
        ("lastReadTextIds", {
            let mut map = Mapping::new();
            for (lang, id) in &prefs.last_read_text_ids {
                map.insert(lang.as_str().into(), id.clone().into());
            }
            Value::Mapping(map)
        }),
        ("graphRange", prefs.graph_range.clone().into()),
        // Group C prefs (reader layout / colors / TTS / dictionary /
        // offline), production spellings.
        ("readerLineHeight", prefs.reader_line_height.clone().into()),
        ("readerTextAlign", prefs.reader_text_align.clone().into()),
        ("readerMaxWidth", prefs.reader_max_width.clone().into()),
        ("readerFocusMode", prefs.reader_focus_mode.into()),
        (
            "readerWordPanelVisible",
            prefs.reader_word_panel_visible.into(),
        ),
        (
            "readerSidebarWidth",
            crate::model::clamp_reader_sidebar_width(prefs.reader_sidebar_width).into(),
        ),
        (
            "librarySidebarWidth",
            crate::model::clamp_library_sidebar_width(prefs.library_sidebar_width).into(),
        ),
        ("touchControls", prefs.touch_controls.into()),
        (
            "dynamicLearningColors",
            prefs.dynamic_learning_colors.into(),
        ),
        ("learningColors", Value::Sequence(learning_colors)),
        ("colorNew", prefs.color_new.clone().into()),
        ("colorLearning", prefs.color_learning.clone().into()),
        ("colorKnown", prefs.color_known.clone().into()),
        ("colorIgnored", prefs.color_ignored.clone().into()),
        ("dictionaryMode", prefs.dictionary_mode.clone().into()),
        ("ttsRate", prefs.tts_rate.clone().into()),
        ("autoTtsOnWordFocus", prefs.auto_tts_on_word_focus.into()),
        (
            "autoTtsOnFlashcardOpen",
            prefs.auto_tts_on_flashcard_open.into(),
        ),
        ("useEdgeTts", prefs.use_edge_tts.into()),
        ("wordsPerPage", prefs.words_per_page.into()),
        ("offlineTranslator", prefs.offline_translator.into()),
        ("argosAsDict", prefs.argos_as_dict.into()),
        ("readerBookmarks", reader_bookmarks),
    ];
    if let Some(cache) = &prefs.ai_explanation_models_cache {
        records.push(("aiExplanationModelsCache", cache.clone()));
    }
    records
}

fn ocr_boxes_payload(boxes: &[OcrWordBox]) -> Vec<Value> {
    boxes
        .iter()
        .map(|box_| {
            let mut payload = Mapping::new();
            payload.insert("text".into(), box_.text.clone().into());
            payload.insert("x".into(), box_.x.into());
            payload.insert("y".into(), box_.y.into());
            payload.insert("width".into(), box_.width.into());
            payload.insert("height".into(), box_.height.into());
            if let Some(confidence) = box_.confidence {
                payload.insert("confidence".into(), confidence.into());
            }
            Value::Mapping(payload)
        })
        .collect()
}

/// WhText payload for one native text (`text`/`content`, `lang`/`language`;
/// `level` only when non-empty, per the export recipe).
fn text_export_payload(text: &TextDoc) -> Value {
    let mut payload = Mapping::new();
    payload.insert("id".into(), text.id.clone().into());
    payload.insert("title".into(), text.title.clone().into());
    payload.insert("author".into(), text.author.clone().into());
    payload.insert("text".into(), text.content.clone().into());
    payload.insert("lang".into(), text.language.clone().into());
    if !text.level.is_empty() {
        payload.insert("level".into(), text.level.clone().into());
    }
    if !text.tags.is_empty() {
        let tags: Vec<Value> = crate::model::clean_tag_list(&text.tags)
            .iter()
            .map(|tag| tag.clone().into())
            .collect();
        payload.insert("tags".into(), Value::Sequence(tags));
    }
    if text.cover_url.starts_with("data:") {
        payload.insert("coverDataUrl".into(), text.cover_url.clone().into());
    } else if !text.cover_url.is_empty() {
        payload.insert("coverUrl".into(), text.cover_url.clone().into());
    }
    if !text.created_at.is_empty() {
        payload.insert("createdAt".into(), text.created_at.clone().into());
    }
    if !text.updated_at.is_empty() {
        payload.insert("updatedAt".into(), text.updated_at.clone().into());
    }
    if text.position_chars > 0 {
        payload.insert("positionChars".into(), text.position_chars.into());
    }
    if !text.pdf_ocr_pages.is_empty() {
        let pages: Vec<Value> = text
            .pdf_ocr_pages
            .iter()
            .map(|page| {
                let mut payload = Mapping::new();
                if !page.image_name.is_empty() {
                    payload.insert("imageName".into(), page.image_name.clone().into());
                }
                payload.insert("width".into(), page.width.into());
                payload.insert("height".into(), page.height.into());
                payload.insert("text".into(), page.text.clone().into());
                if let Some(corrected) = &page.corrected_text {
                    payload.insert("correctedText".into(), corrected.clone().into());
                }
                payload.insert(
                    "words".into(),
                    Value::Sequence(ocr_boxes_payload(&page.words)),
                );
                payload.insert(
                    "lines".into(),
                    Value::Sequence(ocr_boxes_payload(&page.lines)),
                );
                if !page.bounds_version.is_empty() {
                    payload.insert("boundsVersion".into(), page.bounds_version.clone().into());
                }
                Value::Mapping(payload)
            })
            .collect();
        payload.insert("pdfOcrPages".into(), Value::Sequence(pages));
    }
    if !text.pdf_ocr_engine.is_empty() {
        payload.insert("pdfOcrEngine".into(), text.pdf_ocr_engine.clone().into());
    }
    Value::Mapping(payload)
}

// ---------------------------------------------------------------------------
// Live production records mirror.
//
// The production on-disk layout (src-tauri/src/store/record_files/io.rs) is
// a flat tree under the data dir's `records/v1/`:
//   profiles/<sha256(key)>.yaml   vocab/<sha256(key)>.yaml
//   texts/<sha256(key)>.yaml      prefs/<sha256(key)>.yaml
//   hidden/<sha256(key)>.yaml     books/<sha256(key)>.yaml
// There is NO manifest and NO books/<id>/book.yaml wrapper in the live dir
// (both exist only in the transfer ZIP); production `load_records` reads
// only the top level of each kind dir and rejects files whose name is not
// the SHA-256 (or legacy FNV) hash of the envelope key, so this writer
// emits exactly those flat hash-named envelope files. No `.bak` recovery
// siblings are written (production's atomic writer keeps one copy of the
// previous file; loaders here and in production work without it, it is
// only a recovery aid).
//
// Deletion mirrors production: deleting a record writes a tombstone
// envelope (`deletedAt` set, `data: null`) at the same canonical path
// instead of removing the file (`delete_text_record`/`tombstone_with_base`
// in production io.rs/merge.rs), so the deletion propagates on sync.
// Records of kinds this app does not model (`hidden`, unknown kinds) are
// left untouched rather than tombstoned, and newer-format records
// (format/schemaVersion above what production writes) are never
// overwritten or pruned. Files for keys we (re)write or tombstone that
// live at non-canonical paths (legacy FNV names, .json/.bak siblings,
// nested transfer-style book wrappers) are removed or filtered so stale
// copies cannot resurrect a record; their `.bak` siblings go with them,
// since an orphaned `.bak` would be read as a recovery record.
// ---------------------------------------------------------------------------

/// Probe: does the resolved records root contain any record files, using
/// the same candidate discovery as the importer (extension filter,
/// `.sync-conflict-*` skip, `.bak` only without a primary sibling)?
fn records_dir_has_record_files(root: &Path) -> bool {
    let mut candidates: Vec<(PathBuf, u8, bool)> = Vec::new();
    for name in RECORD_DIRS {
        let dir = root.join(name);
        if dir.is_dir() {
            collect_candidates(&dir, name == "books", &mut candidates);
        }
    }
    !candidates.is_empty()
}

/// Records root to write to for a configured records dir: an existing
/// layout resolves exactly like the importer (data dir -> its
/// `records/v1`, or the `records/v1` folder itself); a missing/empty dir
/// is the records root itself, created on demand (the documented env var
/// form, e.g. `.../WordHunter/records/v1` or a fresh copy).
fn live_records_root(dir: &Path) -> PathBuf {
    match resolve_records_root(dir) {
        Ok(root) => root,
        Err(_) => dir.to_path_buf(),
    }
}

fn canonical_record_path(root: &Path, kind: &str, key: &str) -> PathBuf {
    let dir_name = kind_dir_name(kind).unwrap_or("records");
    root.join(dir_name)
        .join(format!("{}.yaml", stable_hash_hex(key)))
}

/// Production tombstone envelope for `key`/`kind`: `data` is null and
/// `deletedAt` == `updatedAt` (production `tombstone_with_base`).
fn tombstone_envelope(key: &str, kind: &str, millis: u128) -> Value {
    let mut causal = Mapping::new();
    causal.insert(
        EXPORT_DEVICE_ID.into(),
        Value::Number(u64::try_from(millis).unwrap_or(u64::MAX).into()),
    );
    let mut envelope = Mapping::new();
    envelope.insert("format".into(), 1i64.into());
    envelope.insert("schemaVersion".into(), 2i64.into());
    envelope.insert("key".into(), key.into());
    envelope.insert("kind".into(), kind.into());
    envelope.insert("updatedAt".into(), millis.to_string().into());
    envelope.insert("deletedAt".into(), millis.to_string().into());
    envelope.insert("deviceId".into(), EXPORT_DEVICE_ID.into());
    envelope.insert("causal".into(), Value::Mapping(causal));
    envelope.insert("data".into(), Value::Null);
    Value::Mapping(envelope)
}

fn payload_sha256(kind: &str, payload: &Value) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(kind.as_bytes());
    hasher.update(b"\0");
    if let Ok(yaml) = serde_yaml_ng::to_string(payload) {
        hasher.update(yaml.as_bytes());
    }
    hasher.finalize().into()
}

/// The full desired record payloads for `data` (no envelope timestamps):
/// key -> (kind, payload).
fn desired_live_payloads(data: &AppData) -> BTreeMap<String, (String, Value)> {
    let mut desired: BTreeMap<String, (String, Value)> = BTreeMap::new();
    for (lang, profile) in &data.profiles {
        for (map_key, entry) in &profile.vocab {
            let key = format!("vocab:{lang}:{map_key}");
            desired.insert(
                key,
                ("vocab".to_string(), vocab_export_payload(map_key, entry)),
            );
        }
        let key = format!("profile:{lang}");
        desired.insert(
            key,
            (
                "profile".to_string(),
                profile_export_payload(
                    profile,
                    &data.prefs.dictionary_url,
                    &data.prefs.dictionary_mode,
                ),
            ),
        );
    }
    for (name, value) in pref_export_records(&data.prefs) {
        let key = format!("pref:{name}");
        desired.insert(key, ("pref".to_string(), value));
    }
    for text in &data.texts {
        let (key, kind) = if text.kind == "book" {
            (format!("book:{}:{}", text.language, text.id), "book")
        } else {
            (format!("text:{}", text.id), "text")
        };
        desired.insert(key, (kind.to_string(), text_export_payload(text)));
    }
    desired
}

/// One record found in an existing file, without the importer's tombstone/
/// alias filtering (the writer needs to see tombstones and duplicates).
struct RawRecordInfo {
    key: String,
    kind: String,
    live: bool,
    /// Envelope format/schemaVersion newer than production writes today;
    /// such files are left completely alone.
    foreign: bool,
    /// SHA-256 of `(kind, "\0", data_yaml)` for live records.
    data_hash: Option<[u8; 32]>,
}

struct ExistingRecordFile {
    path: PathBuf,
    records: Vec<RawRecordInfo>,
}

fn raw_records_from_value(value: &Value, bare_payload_ok: bool) -> Vec<RawRecordInfo> {
    let key = ystr(value, "key");
    if !key.trim().is_empty() {
        let kind = {
            let kind = ystr(value, "kind");
            if kind.trim().is_empty() {
                key.split(':').next().unwrap_or("record").to_string()
            } else {
                kind
            }
        };
        let foreign = yget(value, "format").and_then(yi64).is_some_and(|f| f > 1)
            || yget(value, "schemaVersion")
                .and_then(yi64)
                .is_some_and(|s| s > 2);
        // Same tombstone predicate as `parse_envelope`.
        let deleted = match yget(value, "deletedAt") {
            Some(v) if matches!(v, Value::Number(_)) => true,
            Some(v) if !matches!(v, Value::Null) => yvalue_str(v).is_none_or(|s| !s.is_empty()),
            _ => false,
        };
        let data = yget(value, "data");
        let alias_stub = data.is_some_and(|d| yget(d, "_wordHunterCanonicalAlias").is_some());
        let data_missing = matches!(data, None | Some(Value::Null));
        let live = !deleted && !alias_stub && !data_missing && !foreign;
        let data_hash = if live {
            data.map(|d| payload_sha256(&kind, d))
        } else {
            None
        };
        return vec![RawRecordInfo {
            key,
            kind,
            live,
            foreign,
            data_hash,
        }];
    }
    if let Some(Value::Sequence(items)) = yget(value, "records") {
        let mut out = Vec::new();
        for item in items {
            out.extend(raw_records_from_value(item, bare_payload_ok));
        }
        return out;
    }
    if bare_payload_ok && yget(value, "id").is_some() {
        let id = ystr(value, "id");
        let lang = first_nonempty(value, &["lang", "language"]);
        if !id.trim().is_empty() {
            let key = if lang.is_empty() {
                format!("book::{id}")
            } else {
                format!("book:{lang}:{id}")
            };
            return vec![RawRecordInfo {
                key,
                kind: "book".to_string(),
                live: true,
                foreign: false,
                data_hash: None,
            }];
        }
    }
    Vec::new()
}

/// Scan every candidate record file under the resolved root (same
/// discovery as the importer), keeping the file path per record so stale
/// non-canonical copies can be cleaned up after rewriting.
fn scan_existing_records(root: &Path) -> Vec<ExistingRecordFile> {
    let mut candidates: Vec<(PathBuf, u8, bool)> = Vec::new();
    for name in RECORD_DIRS {
        let dir = root.join(name);
        if dir.is_dir() {
            collect_candidates(&dir, name == "books", &mut candidates);
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    for (path, _priority, is_book_file) in candidates {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_yaml_ng::from_str::<Value>(&text) else {
            continue;
        };
        let records = raw_records_from_value(&value, is_book_file);
        if !records.is_empty() {
            out.push(ExistingRecordFile { path, records });
        }
    }
    out
}

/// Production refuses to overwrite a newer unsupported record
/// (`reject_future_record_at_path`); mirror that guard for canonical paths.
fn reject_future_record(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    let raw = std::fs::read(path)
        .map_err(|e| format!("could not inspect record {}: {e}", path.display()))?;
    let Ok(value) = serde_yaml_ng::from_slice::<Value>(&raw) else {
        return Ok(());
    };
    let future_format = yget(&value, "format").and_then(yi64).is_some_and(|f| f > 1);
    let future_schema = yget(&value, "schemaVersion")
        .and_then(yi64)
        .is_some_and(|s| s > 2);
    if future_format || future_schema {
        return Err(format!(
            "refusing to overwrite newer unsupported record {}",
            path.display()
        ));
    }
    Ok(())
}

fn remove_record_file_and_backup(path: &Path) -> Result<(), String> {
    // For a `.bak` candidate, `with_extension("bak")` is the path itself;
    // the second removal then just hits NotFound, handled below.
    for candidate in [path.to_path_buf(), path.with_extension("bak")] {
        match std::fs::remove_file(&candidate) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "could not remove stale record {}: {e}",
                    candidate.display()
                ));
            }
        }
    }
    Ok(())
}

/// Remove/filter pre-existing files for keys that were (re)written at
/// their canonical path or tombstoned, so no stale copy (legacy name,
/// other extension, nested book wrapper) can resurrect them. Files whose
/// records are all already tombstones, foreign-format records, and
/// unparseable files are left untouched.
fn cleanup_existing_files(
    root: &Path,
    existing: &[ExistingRecordFile],
    desired_keys: &BTreeSet<String>,
    tombstone_keys: &BTreeSet<String>,
) -> Result<(), String> {
    for file in existing {
        if file.records.iter().any(|r| r.foreign) {
            continue;
        }
        let covered = |key: &str| desired_keys.contains(key) || tombstone_keys.contains(key);
        if file.records.len() == 1 {
            let record = &file.records[0];
            if file.path == canonical_record_path(root, &record.kind, &record.key) {
                continue;
            }
            if covered(&record.key) {
                remove_record_file_and_backup(&file.path)?;
            }
            continue;
        }
        // Multi-record file: a transfer-style book wrapper. Drop the
        // records now covered canonically; keep already-tombstoned ones.
        let Ok(text) = std::fs::read_to_string(&file.path) else {
            continue;
        };
        let Ok(value) = serde_yaml_ng::from_str::<Value>(&text) else {
            continue;
        };
        let Some(Value::Sequence(items)) = yget(&value, "records") else {
            continue;
        };
        let mut kept: Vec<Value> = Vec::new();
        for item in items {
            let item_keys: Vec<String> = raw_records_from_value(item, true)
                .into_iter()
                .map(|r| r.key)
                .collect();
            if item_keys.iter().any(|k| covered(k)) {
                continue;
            }
            kept.push(item.clone());
        }
        if kept.len() == items.len() {
            continue;
        }
        if kept.is_empty() {
            remove_record_file_and_backup(&file.path)?;
        } else if let Value::Mapping(mut wrapper) = value {
            for (k, v) in wrapper.iter_mut() {
                if matches!(k, Value::String(s) if s == "records") {
                    *v = Value::Sequence(kept.clone());
                }
            }
            let text = serde_yaml_ng::to_string(&Value::Mapping(wrapper))
                .map_err(|e| format!("could not serialize {}: {e}", file.path.display()))?;
            write_file_atomic(&file.path, &text)?;
        }
    }
    Ok(())
}

/// Incrementally mirror `data` into the flat production records tree under
/// `records_dir`, rewriting only records whose payload hash changed since the
/// last scan/save and tombstoning removed generated-kind keys. Returns the
/// number of record files written (dirty desired records + new tombstones).
fn write_live_records_tree_cached(
    records_dir: &Path,
    data: &AppData,
    cache_slot: &Mutex<Option<LiveMirrorCache>>,
) -> Result<usize, String> {
    let root = live_records_root(records_dir);
    let millis = now_millis();
    let desired = desired_live_payloads(data);
    let generated_kinds = ["profile", "vocab", "text", "book", "pref"];

    let mut cache_guard = cache_slot.lock().unwrap_or_else(|e| e.into_inner());
    let cache_valid = cache_guard
        .as_ref()
        .is_some_and(|c| c.root == root && root.is_dir());

    let mut existing_for_cleanup: Option<Vec<ExistingRecordFile>> = None;
    let mut cache = if cache_valid {
        cache_guard.take().unwrap()
    } else {
        let existing = scan_existing_records(&root);
        let mut live_hashes: HashMap<String, (String, [u8; 32])> = HashMap::new();
        for file in &existing {
            for record in &file.records {
                if record.live
                    && file.path == canonical_record_path(&root, &record.kind, &record.key)
                {
                    if let Some(hash) = record.data_hash {
                        live_hashes.insert(record.key.clone(), (record.kind.clone(), hash));
                    }
                } else if record.live && generated_kinds.contains(&record.kind.as_str()) {
                    // Track non-canonical live keys with a zero hash so they get
                    // rewritten canonically (and cleaned up) on this pass.
                    live_hashes
                        .entry(record.key.clone())
                        .or_insert_with(|| (record.kind.clone(), [0u8; 32]));
                }
            }
        }
        existing_for_cleanup = Some(existing);
        LiveMirrorCache {
            root: root.clone(),
            live_hashes,
            cleaned_up: false,
        }
    };

    let deletable_kinds = ["profile", "vocab", "text", "book"];
    let tombstone_keys: BTreeSet<String> = cache
        .live_hashes
        .iter()
        .filter(|(key, (kind, _))| {
            !desired.contains_key(*key) && deletable_kinds.contains(&kind.as_str())
        })
        .map(|(key, _)| key.clone())
        .collect();

    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let mut written = 0usize;
    let mut desired_keys: BTreeSet<String> = BTreeSet::new();
    for (key, (kind, payload)) in desired {
        let hash = payload_sha256(&kind, &payload);
        desired_keys.insert(key.clone());
        let up_to_date = cache
            .live_hashes
            .get(&key)
            .is_some_and(|(prev_kind, prev_hash)| prev_kind == &kind && prev_hash == &hash);
        if up_to_date {
            continue;
        }
        let path = canonical_record_path(&root, &kind, &key);
        reject_future_record(&path)?;
        let envelope = export_envelope(&key, &kind, payload, millis);
        let text = serde_yaml_ng::to_string(&envelope)
            .map_err(|e| format!("could not serialize record {key}: {e}"))?;
        write_file_atomic(&path, &text)
            .map_err(|e| format!("could not write record {} ({key}): {e}", path.display()))?;
        cache.live_hashes.insert(key, (kind, hash));
        written += 1;
    }
    for key in &tombstone_keys {
        let kind = cache
            .live_hashes
            .get(key)
            .map(|(k, _)| k.clone())
            .unwrap_or_else(|| key.split(':').next().unwrap_or("record").to_string());
        let path = canonical_record_path(&root, &kind, key);
        reject_future_record(&path)?;
        let text = serde_yaml_ng::to_string(&tombstone_envelope(key, &kind, millis))
            .map_err(|e| format!("could not serialize tombstone {key}: {e}"))?;
        write_file_atomic(&path, &text)
            .map_err(|e| format!("could not write tombstone {} ({key}): {e}", path.display()))?;
        cache.live_hashes.remove(key);
        written += 1;
    }
    if !cache.cleaned_up {
        if let Some(existing) = existing_for_cleanup {
            cleanup_existing_files(&root, &existing, &desired_keys, &tombstone_keys)?;
        }
        cache.cleaned_up = true;
    }
    *cache_guard = Some(cache);
    Ok(written)
}

/// Extract every entry under `root`, rejecting absolute/`..`/backslash paths
/// and symlinks (production `validated_archive_name` rules, plus a 2 GiB
/// total-size cap).
fn extract_zip(archive: &mut zip::ZipArchive<std::fs::File>, root: &Path) -> Result<(), String> {
    use std::path::Component;

    let mut total: u64 = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err("ZIP package cannot contain symlinks".to_string());
        }
        let name = entry.name().to_string();
        if name.contains('\\') {
            return Err(format!("invalid ZIP entry path: {name}"));
        }
        let mut dest = root.to_path_buf();
        for component in Path::new(&name).components() {
            match component {
                Component::Normal(part) => {
                    let part = part
                        .to_str()
                        .ok_or_else(|| format!("ZIP entry path is not UTF-8: {name}"))?;
                    dest.push(part);
                }
                _ => return Err(format!("invalid ZIP entry path: {name}")),
            }
        }
        if dest == root {
            continue;
        }
        total = total
            .checked_add(entry.size())
            .ok_or_else(|| "ZIP package is too large".to_string())?;
        if total > 2 * 1024 * 1024 * 1024 {
            return Err("ZIP package is too large".to_string());
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn import_extracted_production(tmp_root: &Path) -> Result<(AppData, ImportReport), String> {
    if let Some(transfer_root) = find_transfer_root(tmp_root) {
        let synth = tmp_root.join("synth-records");
        match import_transfer_layout(&transfer_root, &synth) {
            Ok(result) => return Ok(result),
            Err(transfer_err) => match import_production_zip_tree(tmp_root) {
                Ok(result) => return Ok(result),
                Err(_) => return Err(transfer_err),
            },
        }
    }
    import_production_zip_tree(tmp_root)
}

/// The extracted root holding a transfer package (`manifest.yaml` and/or
/// `words/`), tolerating one wrapping folder from a rezipped download.
fn find_transfer_root(tmp_root: &Path) -> Option<PathBuf> {
    let is_transfer =
        |dir: &Path| dir.join("manifest.yaml").is_file() || dir.join("words").is_dir();
    if is_transfer(tmp_root) {
        return Some(tmp_root.to_path_buf());
    }
    let mut subdirs: Vec<PathBuf> = std::fs::read_dir(tmp_root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    subdirs.sort();
    subdirs.into_iter().find(|dir| is_transfer(dir))
}

/// Rewrite a production transfer package tree into an equivalent
/// `records/v1/<kind>/` tree under `synth` and import it with
/// [`import_production`]. Book images are not copied (no native assets).
fn import_transfer_layout(
    extracted: &Path,
    synth: &Path,
) -> Result<(AppData, ImportReport), String> {
    let v1 = synth.join("records").join("v1");
    for name in RECORD_DIRS {
        std::fs::create_dir_all(v1.join(name)).map_err(|e| e.to_string())?;
    }
    let mut copied = 0usize;
    copied += copy_yaml_files(&extracted.join("words"), &v1.join("vocab"))?;
    // records/<hash>.yaml: place each file by its envelope kind.
    let records_dir = extracted.join("records");
    if records_dir.is_dir() {
        for path in yaml_files_in(&records_dir) {
            let Some(kind) = envelope_kind(&path) else {
                continue;
            };
            let Some(dir_name) = kind_dir_name(&kind) else {
                continue;
            };
            let file_name = path.file_name().unwrap_or_default();
            std::fs::copy(&path, v1.join(dir_name).join(file_name)).map_err(|e| e.to_string())?;
            copied += 1;
        }
    }
    // books/<id>/book.yaml wrappers and books/<id>/records/<hash>.yaml.
    let books_dir = extracted.join("books");
    if books_dir.is_dir() {
        let mut book_ids: Vec<PathBuf> = std::fs::read_dir(&books_dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        book_ids.sort();
        for book_dir in book_ids {
            let Some(id) = book_dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let book_yaml = book_dir.join("book.yaml");
            if book_yaml.is_file() {
                let dest_dir = v1.join("books").join(id);
                std::fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
                std::fs::copy(&book_yaml, dest_dir.join("book.yaml")).map_err(|e| e.to_string())?;
                copied += 1;
            }
            copied += copy_yaml_files(
                &book_dir.join("records"),
                &v1.join("books").join(id).join("records"),
            )?;
        }
    }
    if copied == 0 {
        return Err(format!(
            "no production transfer records found in {}: expected manifest.yaml \
             with words/, records/ and books/<id>/book.yaml",
            extracted.display()
        ));
    }
    import_production_zip_tree(synth)
}

fn kind_dir_name(kind: &str) -> Option<&'static str> {
    match kind {
        "profile" => Some("profiles"),
        "vocab" => Some("vocab"),
        "text" => Some("texts"),
        "pref" => Some("prefs"),
        "hidden" => Some("hidden"),
        "book" => Some("books"),
        _ => None,
    }
}

/// Envelope `kind` of a record file (falling back to the key prefix).
fn envelope_kind(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_yaml_ng::from_str(&text).ok()?;
    let kind = ystr(&value, "kind");
    if !kind.trim().is_empty() {
        return Some(kind);
    }
    let key = ystr(&value, "key");
    let prefix = key.split(':').next().unwrap_or_default();
    (!prefix.is_empty()).then(|| prefix.to_string())
}

fn yaml_files_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && matches!(
                    path.extension().and_then(|e| e.to_str()),
                    Some("yaml" | "yml" | "json")
                )
        })
        .collect();
    paths.sort();
    paths
}

fn copy_yaml_files(src: &Path, dst: &Path) -> Result<usize, String> {
    if !src.is_dir() {
        return Ok(0);
    }
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let mut count = 0usize;
    for path in yaml_files_in(src) {
        let file_name = path.file_name().unwrap_or_default();
        std::fs::copy(&path, dst.join(file_name)).map_err(|e| e.to_string())?;
        count += 1;
    }
    Ok(count)
}

fn resolve_records_root(dir: &Path) -> Result<PathBuf, String> {
    if !dir.exists() {
        return Err(format!(
            "production data directory not found: {} (expected {} under it)",
            dir.display(),
            dir.join("records").join("v1").display()
        ));
    }
    let nested = dir.join("records").join("v1");
    if nested.is_dir() {
        return Ok(nested);
    }
    // Tolerate being handed the records/v1 folder itself.
    if RECORD_DIRS.iter().any(|name| dir.join(name).is_dir()) {
        return Ok(dir.to_path_buf());
    }
    Err(format!(
        "{} is not a production data directory: expected {} \
         (records/v1 with profiles/vocab/texts/prefs/hidden/books), \
         or the records/v1 folder itself",
        dir.display(),
        nested.display()
    ))
}

/// Walk the per-kind directories, parse every record file, and dedupe by
/// record key (yaml > yml > json > .bak, later updatedAt wins ties).
fn collect_records(root: &Path) -> BTreeMap<String, ParsedRecord> {
    // (priority by extension, record)
    let mut best: BTreeMap<String, (u8, ParsedRecord)> = BTreeMap::new();
    let mut candidates: Vec<(PathBuf, u8, bool)> = Vec::new();
    for name in RECORD_DIRS {
        let dir = root.join(name);
        if !dir.is_dir() {
            continue;
        }
        // books/ is flat hash-named records in records/v1, but the transfer
        // layout nests books/<id>/book.yaml (+ records/) one level down.
        collect_candidates(&dir, name == "books", &mut candidates);
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, priority, is_book_file) in candidates {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_yaml_ng::from_str::<Value>(&text) else {
            continue;
        };
        for record in records_from_value(&value, is_book_file) {
            match best.get(&record.key) {
                Some((existing_priority, existing))
                    if *existing_priority > priority
                        || (*existing_priority == priority
                            && existing.updated_ms > record.updated_ms) => {}
                _ => {
                    best.insert(record.key.clone(), (priority, record));
                }
            }
        }
    }
    best.into_values()
        .map(|(_, record)| record)
        .map(|r| (r.key.clone(), r))
        .collect()
}

/// Gather record-file candidates under `dir` (recursively when `recursive`).
/// Mirrors production io.rs: skip *.sync-conflict-* files, and accept a .bak
/// recovery file only when no primary sibling exists.
fn collect_candidates(dir: &Path, recursive: bool, out: &mut Vec<(PathBuf, u8, bool)>) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|entry| entry.path());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                if recursive {
                    stack.push(path);
                }
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if file_name.contains(".sync-conflict-") {
                continue;
            }
            // Files under books/<id>/images/ etc. are filtered by extension
            // below; book.yaml wrappers are the nested case we care about.
            let (priority, is_bak) = match path.extension().and_then(|e| e.to_str()) {
                Some("yaml") => (3, false),
                Some("yml") => (2, false),
                Some("json") => (1, false),
                Some("bak") => (0, true),
                _ => continue,
            };
            if is_bak {
                let stem = path.with_extension("");
                let has_primary = ["yaml", "yml", "json"]
                    .iter()
                    .any(|ext| stem.with_extension(ext).exists());
                if has_primary {
                    continue;
                }
            }
            out.push((path, priority, recursive));
        }
    }
}

/// Unwrap one parsed YAML document into zero or more live records.
/// Handles the SyncRecord envelope, the transfer `book.yaml` wrapper
/// (`{records: [<envelope>, ...]}`), and — for book files only — a bare
/// book payload with no envelope.
fn records_from_value(value: &Value, bare_payload_ok: bool) -> Vec<ParsedRecord> {
    if let Some(record) = parse_envelope(value) {
        return vec![record];
    }
    if let Some(records) = yget(value, "records") {
        if let Value::Sequence(items) = records {
            let mut out = Vec::new();
            for item in items {
                out.extend(records_from_value(item, bare_payload_ok));
            }
            return out;
        }
    }
    if bare_payload_ok && yget(value, "id").is_some() {
        let id = ystr(value, "id");
        let lang = first_nonempty(value, &["lang", "language"]);
        let key = if lang.is_empty() {
            format!("book::{id}")
        } else {
            format!("book:{lang}:{id}")
        };
        if !id.trim().is_empty() {
            return vec![ParsedRecord {
                key,
                kind: "book".to_string(),
                data: value.clone(),
                updated_ms: 0,
            }];
        }
    }
    Vec::new()
}

fn parse_envelope(value: &Value) -> Option<ParsedRecord> {
    let key = ystr(value, "key");
    if key.trim().is_empty() {
        return None;
    }
    // Skip newer/older unsupported layouts instead of misreading them.
    if let Some(format) = yget(value, "format") {
        if yi64(format) != Some(1) {
            return None;
        }
    }
    if let Some(schema) = yget(value, "schemaVersion") {
        match yi64(schema) {
            Some(1..=2) => {}
            Some(_) => return None,
            None => {}
        }
    }
    let kind = ystr(value, "kind");
    let kind = if kind.trim().is_empty() {
        key.split(':').next().unwrap_or("record").to_string()
    } else {
        kind
    };
    // Tombstone: deletedAt present and non-null.
    if let Some(deleted) = yget(value, "deletedAt") {
        if !matches!(deleted, Value::Null) && yvalue_str(deleted).is_none_or(|s| !s.is_empty()) {
            return None;
        }
        if matches!(deleted, Value::Number(_)) {
            return None;
        }
    }
    let data = yget(value, "data")?.clone();
    if matches!(data, Value::Null) {
        return None;
    }
    // Canonical-alias retirement stubs (data._wordHunterCanonicalAlias).
    if yget(&data, "_wordHunterCanonicalAlias").is_some() {
        return None;
    }
    let updated_ms = yget(value, "updatedAt")
        .and_then(|v| match v {
            Value::String(s) => s.trim().parse::<u128>().ok(),
            Value::Number(n) => n
                .as_u64()
                .map(u128::from)
                .or_else(|| n.as_i64().map(|i| i.max(0) as u128)),
            _ => None,
        })
        .unwrap_or(0);
    Some(ParsedRecord {
        key,
        kind,
        data,
        updated_ms,
    })
}

fn map_word_entry(data: &Value, identity_fallback: &str) -> WordEntry {
    let mut entry = WordEntry::default();
    let word = ystr(data, "word");
    entry.word = if word.trim().is_empty() {
        identity_fallback.to_string()
    } else {
        word
    };
    entry.status = VocabStatus::from_str_lossy(&ystr(data, "status"));
    entry.translation = ystr(data, "translation");
    entry.note = ystr(data, "note");
    // Production stores example sentences as `examples: [String]`; the native
    // model keeps a single example string.
    let example = match yget(data, "examples") {
        Some(Value::Sequence(items)) => items.first().and_then(|item| match item {
            Value::String(s) => Some(s.clone()),
            other => {
                let text = ystr(other, "text");
                if text.is_empty() {
                    None
                } else {
                    Some(text)
                }
            }
        }),
        _ => None,
    };
    entry.example = example.unwrap_or_else(|| ystr(data, "example"));
    entry.context = ystr(data, "context");
    entry.source_title = first_nonempty(data, &["sourceTitle", "source_title", "textTitle"]);
    entry.article = ystr(data, "article");
    entry.image_url = first_nonempty(data, &["imageUrl", "image_url"]);
    entry.translation_source = first_nonempty(data, &["translationSource", "translation_source"]);
    entry.translation_language =
        first_nonempty(data, &["translationLanguage", "translation_language"]);
    entry.translation_auto_rejected = yget(data, "translationAutoRejected")
        .or_else(|| yget(data, "translation_auto_rejected"))
        .and_then(ybool)
        .unwrap_or(false);
    if let Some(v) = yget(data, "repetition").and_then(yi64) {
        entry.repetition = v;
    }
    if let Some(v) = yget(data, "interval").and_then(yi64) {
        entry.interval = v;
    }
    if let Some(v) = yget(data, "efactor").and_then(yf64) {
        entry.efactor = v;
    }
    if let Some(v) = yget(data, "stability").and_then(yf64) {
        entry.stability = v;
    }
    if let Some(v) = yget(data, "difficulty").and_then(yf64) {
        entry.difficulty = v;
    }
    let next_date = first_nonempty(data, &["nextDate", "next_date"]);
    if !next_date.is_empty() {
        // Native SRS compares dates as YYYY-MM-DD; trim any time part.
        entry.next_date = if next_date.len() > 10 && next_date.as_bytes().get(10) == Some(&b'T') {
            next_date[..10].to_string()
        } else {
            next_date
        };
    }
    let last_reviewed = first_nonempty(data, &["lastReviewedAt", "last_reviewed_at"]);
    if !last_reviewed.is_empty() {
        entry.last_reviewed_at = last_reviewed;
    }
    let added = first_nonempty(data, &["addedAt", "added_at"]);
    if !added.is_empty() {
        entry.added_at = added;
    }
    let updated = first_nonempty(data, &["updatedAt", "updated_at"]);
    if !updated.is_empty() {
        entry.updated_at = updated;
    }
    entry.learning_started_at = first_nonempty(data, &["learningStartedAt", "learning_started_at"]);
    let algorithm = first_nonempty(data, &["srsAlgorithm", "srs_algorithm"]);
    if !algorithm.is_empty() {
        entry.srs_algorithm = algorithm;
    }
    entry
}

fn map_text_doc(record: &ParsedRecord) -> Option<TextDoc> {
    let data = &record.data;
    let mut id = ystr(data, "id");
    if id.trim().is_empty() {
        id = record_id_suffix(&record.key, &record.kind);
    }
    if id.trim().is_empty() {
        return None;
    }
    let title = ystr(data, "title");
    let created_at = {
        let created = first_nonempty(data, &["createdAt", "created_at"]);
        if created.is_empty() {
            millis_to_iso(record.updated_ms)
        } else {
            created
        }
    };
    let updated = first_nonempty(data, &["updatedAt", "updated_at"]);
    let updated_at = if updated.is_empty() {
        created_at.clone()
    } else {
        updated
    };
    let pdf_ocr_pages = parse_pdf_ocr_pages(data);
    // With OCR pages present, rebuild the content from their effective
    // texts joined by form feeds so the native reader's page
    // segmentation (form-feed based) aligns with `pdfOcrPages`
    // (production joins pages with "\n\n" instead).
    let content = if pdf_ocr_pages.is_empty() {
        extract_content(data)
    } else {
        let joined = pdf_ocr_pages
            .iter()
            .map(PdfOcrPage::effective_text)
            .collect::<Vec<_>>()
            .join("\n\u{C}\n");
        if joined.trim().is_empty() {
            extract_content(data)
        } else {
            joined
        }
    };
    Some(TextDoc {
        id: id.clone(),
        title: if title.trim().is_empty() { id } else { title },
        author: ystr(data, "author"),
        language: first_nonempty(data, &["lang", "language"]),
        level: ystr(data, "level"),
        tags: match yget(data, "tags") {
            Some(Value::Sequence(items)) => {
                let raw: Vec<String> = items
                    .iter()
                    .filter_map(|item| item.as_str().map(|s| s.to_string()))
                    .collect();
                crate::model::clean_tag_list(&raw)
            }
            Some(Value::String(s)) => crate::model::parse_tag_list_str(s),
            _ => Vec::new(),
        },
        cover_url: first_nonempty(data, &["coverDataUrl", "coverUrl"]),
        content,
        // Local-only PDF source path (native model); production records
        // carry no such path, so imported texts start without one.
        source_path: String::new(),
        kind: if record.kind == "book" {
            "book".to_string()
        } else {
            "imported".to_string()
        },
        created_at,
        updated_at,
        position_chars: extract_position_chars(data),
        pdf_ocr_pages,
        pdf_ocr_engine: ystr(data, "pdfOcrEngine"),
    })
}

fn record_id_suffix(key: &str, kind: &str) -> String {
    if kind == "book" {
        // book:<lang>:<id>
        let mut parts = key.splitn(3, ':');
        let _ = parts.next();
        let _ = parts.next();
        parts.next().unwrap_or_default().to_string()
    } else {
        key.strip_prefix("text:")
            .unwrap_or(key)
            .trim_start_matches("text:")
            .to_string()
    }
}

/// Body text lives under `text` in production (WhText), `content` in some
/// payloads; OCR books may only carry per-page `pdfOcrPages[].text`.
fn extract_content(data: &Value) -> String {
    let text = ystr(data, "text");
    if !text.is_empty() {
        return text;
    }
    let content = ystr(data, "content");
    if !content.is_empty() {
        return content;
    }
    for key in ["pdfOcrPages", "pages"] {
        if let Some(Value::Sequence(pages)) = yget(data, key) {
            let parts: Vec<String> = pages
                .iter()
                .filter_map(|page| match page {
                    Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
                    other => {
                        let text = first_nonempty(other, &["text", "content"]);
                        if text.is_empty() {
                            None
                        } else {
                            Some(text)
                        }
                    }
                })
                .collect();
            if !parts.is_empty() {
                return parts.join("\n\n");
            }
        }
    }
    String::new()
}

/// Production `pdfOcrPages` (or `pages`) payload → native OCR pages.
/// Word/line entries may be objects (`{text,x,y,width,height,
/// confidence}`) or bare strings; `correctedText` presence (even
/// empty) is preserved via `Option`.
fn parse_pdf_ocr_pages(data: &Value) -> Vec<PdfOcrPage> {
    let pages = yget(data, "pdfOcrPages")
        .or_else(|| yget(data, "pages"))
        .and_then(|value| match value {
            Value::Sequence(pages) => Some(pages),
            _ => None,
        });
    let Some(pages) = pages else {
        return Vec::new();
    };
    pages
        .iter()
        .map(|page| PdfOcrPage {
            image_name: ystr(page, "imageName"),
            width: yget(page, "width").and_then(yf64).unwrap_or(0.0),
            height: yget(page, "height").and_then(yf64).unwrap_or(0.0),
            text: first_nonempty(page, &["text", "content"]),
            corrected_text: match yget(page, "correctedText") {
                Some(Value::String(text)) => Some(text.clone()),
                _ => None,
            },
            words: parse_ocr_boxes(page, "words"),
            lines: parse_ocr_boxes(page, "lines"),
            bounds_version: ystr(page, "boundsVersion"),
        })
        .collect()
}

fn parse_ocr_boxes(page: &Value, key: &str) -> Vec<OcrWordBox> {
    let Some(Value::Sequence(items)) = yget(page, key) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item {
            Value::String(text) if !text.trim().is_empty() => Some(OcrWordBox {
                text: text.clone(),
                ..OcrWordBox::default()
            }),
            Value::Mapping(_) => {
                let text = ystr(item, "text");
                if text.trim().is_empty() {
                    None
                } else {
                    Some(OcrWordBox {
                        text,
                        x: yget(item, "x").and_then(yf64).unwrap_or(0.0),
                        y: yget(item, "y").and_then(yf64).unwrap_or(0.0),
                        width: yget(item, "width").and_then(yf64).unwrap_or(0.0),
                        height: yget(item, "height").and_then(yf64).unwrap_or(0.0),
                        confidence: yget(item, "confidence").and_then(yf64),
                    })
                }
            }
            _ => None,
        })
        .collect()
}

fn extract_position_chars(data: &Value) -> usize {
    for key in [
        "positionChars",
        "position_chars",
        "charIndex",
        "characterOffset",
    ] {
        if let Some(v) = yget(data, key) {
            if let Some(n) = yi64(v) {
                if n >= 0 {
                    return n as usize;
                }
            }
        }
    }
    if let Some(position) = yget(data, "position") {
        if let Some(n) = yi64(position) {
            if n >= 0 {
                return n as usize;
            }
        }
        if let Some(n) = first_nonempty(position, &["chars", "char", "characterOffset"])
            .parse::<usize>()
            .ok()
        {
            return n;
        }
    }
    0
}

/// Production theme names -> native ones (see app::theme_names). Returns
/// None for names with no native equivalent, keeping the native default.
fn map_theme(name: &str) -> Option<String> {
    match name.trim() {
        "familiar" => Some("familiar".to_string()),
        "alternative-familiar" | "alt" => Some("alt".to_string()),
        "classic-light" => Some("classic-light".to_string()),
        "classic-dark" => Some("classic-dark".to_string()),
        "pixel" => Some("pixel".to_string()),
        // classic-auto follows the OS scheme in production; the native app
        // has no auto variant, so default to the classic light tokens.
        "classic-auto" => Some("classic-light".to_string()),
        _ => None,
    }
}

fn millis_to_iso(ms: u128) -> String {
    if ms == 0 {
        return String::new();
    }
    let secs = (ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        days_to_iso(days),
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

// --- serde_yaml_ng::Value helpers ------------------------------------------

fn yget<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Mapping(map) => map
            .iter()
            .find(|(k, _)| matches!(k, Value::String(s) if s == key))
            .map(|(_, v)| v),
        _ => None,
    }
}

fn ystr(value: &Value, key: &str) -> String {
    yget(value, key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn first_nonempty(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        let found = ystr(value, key);
        if !found.trim().is_empty() {
            return found;
        }
    }
    String::new()
}

/// The scalar itself as a string (numbers rendered, strings cloned).
fn yvalue_str(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn nonempty_str(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn yi64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn yf64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn ybool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}
