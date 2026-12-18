//! Single-file YAML persistence for the experiment.

use crate::model::{days_to_iso, seed_data, AppData, Profile, TextDoc, VocabStatus, WordEntry};
use serde_yaml_ng::{Mapping, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn new() -> Self {
        Store {
            path: data_file_path(),
        }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn load(&self) -> Result<AppData, String> {
        if !self.path.exists() {
            let data = seed_data();
            let _ = self.save(&data);
            return Ok(data);
        }
        let text = std::fs::read_to_string(&self.path).map_err(|e| e.to_string())?;
        serde_yaml_ng::from_str(&text).map_err(|e| format!("parse {}: {e}", self.path.display()))
    }

    pub fn save(&self, data: &AppData) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        let text = serde_yaml_ng::to_string(data).map_err(|e| e.to_string())?;
        // Atomic replace: write a sibling temp file (target path with ".tmp"
        // appended), then rename it over the target.
        let mut tmp_os = self.path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp_path = PathBuf::from(tmp_os);
        std::fs::write(&tmp_path, text).map_err(|e| e.to_string())?;
        match std::fs::rename(&tmp_path, &self.path) {
            Ok(()) => Ok(()),
            Err(_) => {
                // Some platforms/filesystems refuse to rename over an
                // existing target: remove it and retry the rename once.
                let _ = std::fs::remove_file(&self.path);
                std::fs::rename(&tmp_path, &self.path).map_err(|e| {
                    format!(
                        "rename {} -> {}: {e}",
                        tmp_path.display(),
                        self.path.display()
                    )
                })
            }
        }
    }
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

pub fn data_file_path() -> PathBuf {
    if let Ok(v) = std::env::var("WORDHUNTER_NATIVE_DATA") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            return PathBuf::from(appdata)
                .join("WordHunterNative")
                .join("state.yaml");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library/Application Support/WordHunterNative/state.yaml");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("wordhunter-native/state.yaml");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".local/share/wordhunter-native/state.yaml");
        }
    }
    PathBuf::from("wordhunter-native-data/state.yaml")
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

const RECORD_DIRS: [&str; 6] = ["profiles", "vocab", "texts", "prefs", "hidden", "books"];

/// Import the production Tauri store rooted at `dir`.
///
/// `dir` may be the production data dir (containing `records/v1/...`) or the
/// `records/v1` folder itself. Read-only: nothing under `dir` is written.
/// Missing per-kind subdirectories are treated as empty (production does the
/// same; real stores, for instance, may have no `hidden/` folder), while a
/// missing root layout is an error. Individual malformed files are skipped.
pub fn import_production(dir: &Path) -> Result<(AppData, ImportReport), String> {
    let root = resolve_records_root(dir)?;
    let records = collect_records(&root);

    let mut data = AppData::default();
    // lang -> (translationSourceLanguage, dictionaryUrl) from profile prefs,
    // needed to canonicalize vocab keys of the "other" profile.
    let mut profile_prefs: BTreeMap<String, (String, String)> = BTreeMap::new();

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
        if let Some(prefs) = yget(&record.data, "preferences") {
            profile_prefs.insert(
                lang.to_string(),
                (
                    ystr(prefs, "translationSourceLanguage"),
                    ystr(prefs, "dictionaryUrl"),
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
                .map(|(source, _)| source.as_str())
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
    let mut dictionary_from_pref = false;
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
            _ => false,
        };
        prefs_applied |= applied;
    }
    if !dictionary_from_pref {
        if let Some((_, url)) = profile_prefs.get(&data.prefs.learning_language) {
            if !url.trim().is_empty() {
                let url = url.clone();
                data.prefs.dictionary_url = url;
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
#[allow(dead_code)] // desktop-only caller (export view); unused on Android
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
    let tmp_root = std::env::temp_dir().join(format!(
        "wordhunter-zip-import-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp_root);
    std::fs::create_dir_all(&tmp_root).map_err(|e| e.to_string())?;

    let result = match extract_zip(&mut archive, &tmp_root) {
        Ok(()) => import_extracted_production(&tmp_root),
        Err(e) => Err(e),
    };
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
pub fn export_production_zip(zip_path: &Path, data: &AppData) -> Result<usize, String> {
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
            profile_export_payload(profile, &data.prefs.dictionary_url),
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
    Value::Mapping(payload)
}

/// Inverse of the profile branch of `import_production`.
fn profile_export_payload(profile: &Profile, dictionary_url: &str) -> Value {
    let mut payload = Mapping::new();
    if !profile.name.trim().is_empty() {
        payload.insert("name".into(), profile.name.clone().into());
    }
    let mut preferences = Mapping::new();
    preferences.insert("dictionaryUrl".into(), dictionary_url.into());
    payload.insert("preferences".into(), Value::Mapping(preferences));
    let mut reviews_by_day = Mapping::new();
    for (day, count) in &profile.reviews_by_day {
        reviews_by_day.insert(day.as_str().into(), (*count).into());
    }
    payload.insert("reviewsByDay".into(), Value::Mapping(reviews_by_day));
    Value::Mapping(payload)
}

/// Pref records with raw values, in production spelling (theme alt is
/// exported as "alternative-familiar", the reverse of `map_theme`).
fn pref_export_records(prefs: &crate::model::Prefs) -> Vec<(&'static str, Value)> {
    let theme = match prefs.theme.as_str() {
        "alt" => "alternative-familiar",
        other => other,
    };
    vec![
        ("theme", theme.into()),
        ("locale", prefs.locale.clone().into()),
        ("learningLanguage", prefs.learning_language.clone().into()),
        ("readerFontSize", f64::from(prefs.reader_font_size).into()),
        ("srsAlgorithm", prefs.srs_algorithm.clone().into()),
        ("autoAddLearningOnly", prefs.auto_add_learning_only.into()),
        ("hideKnownIgnored", prefs.hide_known_ignored.into()),
        ("highlightNewTokens", prefs.highlight_new.into()),
        ("dictionaryUrl", prefs.dictionary_url.clone().into()),
        (
            "languageOnboardingDone",
            prefs.language_onboarding_done.into(),
        ),
        ("statusSoundsEnabled", prefs.status_sounds_enabled.into()),
        ("disableUpdateCheck", prefs.disable_update_check.into()),
        ("skippedVersion", prefs.skipped_version.clone().into()),
        ("privacyChoiceMade", prefs.privacy_choice_made.into()),
    ]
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
    Value::Mapping(payload)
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
            Err(transfer_err) => match import_production(tmp_root) {
                Ok(result) => return Ok(result),
                Err(_) => return Err(transfer_err),
            },
        }
    }
    import_production(tmp_root)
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
    import_production(synth)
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
    Some(TextDoc {
        id: id.clone(),
        title: if title.trim().is_empty() { id } else { title },
        author: ystr(data, "author"),
        language: first_nonempty(data, &["lang", "language"]),
        level: ystr(data, "level"),
        cover_url: first_nonempty(data, &["coverDataUrl", "coverUrl"]),
        content: extract_content(data),
        kind: if record.kind == "book" {
            "book".to_string()
        } else {
            "imported".to_string()
        },
        created_at,
        updated_at,
        position_chars: extract_position_chars(data),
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
