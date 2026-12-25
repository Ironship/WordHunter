//! Android on-device offline translation backed by Mozilla Firefox Translations
//! (Bergamot / Marian via `slimt-sys`).

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use slimt_sys::{SlimtModel, SlimtModelPaths, SlimtService};

use super::{AvailablePack, InstalledPack};

const MODELS_INDEX_URL: &str =
    "https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/db/models.json";
const USER_AGENT: &str = "WordHunter-Native";
const REGISTRY_CACHE_TTL: Duration = Duration::from_secs(600);
const INDEX_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const INDEX_READ_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_INDEX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_COMPRESSED_FILE_BYTES: u64 = 250 * 1024 * 1024;
const MAX_UNCOMPRESSED_FILE_BYTES: u64 = 350 * 1024 * 1024;
const SLIMT_WORKERS: usize = 2;
const SLIMT_CACHE_SIZE: usize = 4096;
const MAX_CACHED_MODELS: usize = 2;

#[derive(Debug, Clone)]
struct RemoteFile {
    url: String,
    uncompressed_hash: Option<String>,
    uncompressed_size: Option<u64>,
}

#[derive(Debug, Clone)]
enum RemoteVocab {
    Shared(RemoteFile),
    Split { src: RemoteFile, trg: RemoteFile },
}

#[derive(Debug, Clone)]
struct RemoteModelEntry {
    from: String,
    to: String,
    is_release: bool,
    version: String,
    model: RemoteFile,
    shortlist: RemoteFile,
    vocab: RemoteVocab,
}

#[derive(Debug)]
struct ModelRegistry {
    pairs: BTreeMap<(String, String), RemoteModelEntry>,
}

struct CachedRegistry {
    fetched_at: Instant,
    registry: Arc<ModelRegistry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackMetadata {
    from: String,
    to: String,
    split_vocab: bool,
    #[serde(default)]
    #[allow(dead_code)]
    version: String,
}

struct ValidPack {
    from: String,
    to: String,
    split_vocab: bool,
    dir: PathBuf,
}

struct BergamotRuntime {
    service: Option<Arc<SlimtService>>,
    /// LRU cache of loaded models (most-recently-used at the back), capped at `MAX_CACHED_MODELS`.
    models: Vec<((String, String), Arc<SlimtModel>)>,
}

impl BergamotRuntime {
    fn new() -> Self {
        Self {
            service: None,
            models: Vec::new(),
        }
    }
}

static REGISTRY_CACHE: OnceLock<Mutex<Option<CachedRegistry>>> = OnceLock::new();
static RUNTIME: OnceLock<Mutex<BergamotRuntime>> = OnceLock::new();
static IN_FLIGHT_INSTALLS: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn runtime_lock() -> MutexGuard<'static, BergamotRuntime> {
    RUNTIME
        .get_or_init(|| Mutex::new(BergamotRuntime::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Normalize Word Hunter and Mozilla language codes into a single canonical code.
///
/// Matches `super::norm_argos_lang` (`zh_hant`/`zh-TW` -> `zt`, `no`/`nb-NO` -> `nb`,
/// `zh-CN` -> `zh`) and folds `pb` into `pt` since Mozilla publishes `pt`.
fn canonical_lang(code: &str) -> String {
    let norm = super::norm_argos_lang(code);
    if norm == "pb" {
        "pt".to_string()
    } else {
        norm
    }
}

fn is_safe_lang_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 16
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn fetch_registry() -> Result<Arc<ModelRegistry>, String> {
    let cache = REGISTRY_CACHE.get_or_init(|| Mutex::new(None));
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = guard.as_ref() {
            if cached.fetched_at.elapsed() < REGISTRY_CACHE_TTL {
                return Ok(Arc::clone(&cached.registry));
            }
        }
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(INDEX_CONNECT_TIMEOUT)
        .timeout_read(INDEX_READ_TIMEOUT)
        .build();
    let response = agent
        .get(MODELS_INDEX_URL)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| format!("failed to fetch Mozilla Bergamot model registry: {e}"))?;

    if let Some(len) = response
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
    {
        if len > MAX_INDEX_BYTES {
            return Err("Mozilla Bergamot model registry exceeds size limit".to_string());
        }
    }

    let mut body = String::new();
    let mut reader = BoundedReader::new(response.into_reader(), MAX_INDEX_BYTES);
    reader
        .read_to_string(&mut body)
        .map_err(|e| format!("failed to read Mozilla Bergamot model registry: {e}"))?;

    let root: Value = serde_json::from_str(&body)
        .map_err(|e| format!("invalid Mozilla Bergamot models.json: {e}"))?;
    let registry = Arc::new(parse_registry(&root)?);

    *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(CachedRegistry {
        fetched_at: Instant::now(),
        registry: Arc::clone(&registry),
    });
    Ok(registry)
}

fn parse_registry(root: &Value) -> Result<ModelRegistry, String> {
    let base_url = root
        .get("baseUrl")
        .and_then(Value::as_str)
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| s.starts_with("https://"))
        .ok_or_else(|| "Mozilla models.json missing valid HTTPS baseUrl".to_string())?;
    let models_obj = root
        .get("models")
        .and_then(Value::as_object)
        .ok_or_else(|| "Mozilla models.json missing models map".to_string())?;

    // Track (score, entry) per canonical (from, to) pair so the best candidate wins.
    type Score = (u8, u8, bool, String);
    let mut best: BTreeMap<(String, String), (Score, RemoteModelEntry)> = BTreeMap::new();

    for (pair_key, entries_val) in models_obj {
        let Some(entries) = entries_val.as_array() else {
            continue;
        };
        let mut split_key = pair_key.splitn(2, '-');
        let fallback_from = split_key.next().unwrap_or("");
        let fallback_to = split_key.next().unwrap_or("");

        for entry_val in entries {
            let Some((score, entry)) =
                parse_model_entry(entry_val, fallback_from, fallback_to, base_url)
            else {
                continue;
            };
            let key = (entry.from.clone(), entry.to.clone());
            let replace = best
                .get(&key)
                .is_none_or(|(cur_score, _)| score > *cur_score);
            if replace {
                best.insert(key, (score, entry));
            }
        }
    }

    let pairs = best
        .into_iter()
        .map(|(k, (_, entry))| (k, entry))
        .collect();
    Ok(ModelRegistry { pairs })
}

fn parse_model_entry(
    entry: &Value,
    fallback_from: &str,
    fallback_to: &str,
    base_url: &str,
) -> Option<((u8, u8, bool, String), RemoteModelEntry)> {
    let raw_from = entry
        .get("sourceLanguage")
        .and_then(Value::as_str)
        .unwrap_or(fallback_from);
    let raw_to = entry
        .get("targetLanguage")
        .and_then(Value::as_str)
        .unwrap_or(fallback_to);

    let from = canonical_lang(raw_from);
    let to = canonical_lang(raw_to);
    if !is_safe_lang_code(&from) || !is_safe_lang_code(&to) || from == to {
        return None;
    }

    let files = entry.get("files").and_then(Value::as_object)?;
    let model = parse_remote_file(files, &["model"], base_url)?;
    let shortlist = parse_remote_file(files, &["lexicalShortlist", "lex"], base_url)?;
    let vocab = if let Some(shared) = parse_remote_file(files, &["vocab"], base_url) {
        RemoteVocab::Shared(shared)
    } else {
        let src = parse_remote_file(files, &["srcVocab", "srcvocab"], base_url)?;
        let trg = parse_remote_file(files, &["trgVocab", "trgvocab"], base_url)?;
        RemoteVocab::Split { src, trg }
    };

    let release_status = entry
        .get("releaseStatus")
        .and_then(Value::as_str)
        .unwrap_or("");
    let (is_release, status_rank) = match release_status {
        "Release Android" => (true, 4),
        "Release" => (true, 3),
        "Release Desktop" => (true, 2),
        "Nightly" => (false, 1),
        _ => (false, 0),
    };

    let arch = entry
        .get("architecture")
        .and_then(Value::as_str)
        .unwrap_or("");
    let arch_rank = match arch {
        "base-memory" => 3,
        "base" => 2,
        "tiny" => 1,
        _ => 0,
    };

    let explicit_version = entry
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let version = if let Some(v) = explicit_version {
        v.to_string()
    } else if let Some(hash) = model.uncompressed_hash.as_deref() {
        let short = &hash[..hash.len().min(12)];
        if arch.is_empty() {
            short.to_string()
        } else {
            format!("{arch}-{short}")
        }
    } else if !arch.is_empty() {
        arch.to_string()
    } else {
        "1.0".to_string()
    };

    // When `nb` and `no` both fold to `nb`, prefer the explicit `nb` entry deterministically.
    let prefer_exact = raw_from != "no" && raw_to != "no";
    let version_tiebreak = explicit_version.unwrap_or("").to_string();

    Some((
        (status_rank, arch_rank, prefer_exact, version_tiebreak),
        RemoteModelEntry {
            from,
            to,
            is_release,
            version,
            model,
            shortlist,
            vocab,
        },
    ))
}

fn parse_remote_file(
    files: &serde_json::Map<String, Value>,
    keys: &[&str],
    base_url: &str,
) -> Option<RemoteFile> {
    let file_obj = keys.iter().find_map(|k| files.get(*k))?.as_object()?;
    let raw_path = file_obj.get("path").and_then(Value::as_str)?.trim();
    if raw_path.is_empty()
        || raw_path.contains("..")
        || raw_path.contains('\\')
        || raw_path.contains('\0')
    {
        return None;
    }

    let url = if raw_path.starts_with("https://") {
        raw_path.to_string()
    } else if raw_path.contains("://") {
        return None;
    } else {
        format!("{base_url}/{}", raw_path.trim_start_matches('/'))
    };

    let uncompressed_hash = file_obj
        .get("uncompressedHash")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let uncompressed_size = file_obj.get("uncompressedSize").and_then(Value::as_u64);

    Some(RemoteFile {
        url,
        uncompressed_hash,
        uncompressed_size,
    })
}

pub(crate) fn available_packs() -> Result<Vec<AvailablePack>, String> {
    let registry = fetch_registry()?;
    let packs = registry
        .pairs
        .values()
        .filter(|entry| entry.is_release)
        .map(|entry| AvailablePack {
            from: entry.from.clone(),
            to: entry.to.clone(),
        })
        .collect();
    Ok(packs)
}

pub(crate) fn installed_packs() -> Vec<InstalledPack> {
    let Ok(base_dir) = crate::store::android_bergamot_models_dir() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&base_dir) else {
        return Vec::new();
    };

    let mut packs = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries.filter_map(Result::ok) {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(pack) = read_valid_pack(&dir) else {
            continue;
        };
        if seen.insert((pack.from.clone(), pack.to.clone())) {
            packs.push(InstalledPack {
                from: pack.from,
                to: pack.to,
                tokenizer: "sentencepiece".to_string(),
                dir: pack.dir,
            });
        }
    }
    packs.sort_by(|a, b| a.from.cmp(&b.from).then_with(|| a.to.cmp(&b.to)));
    packs
}

fn read_valid_pack(dir: &Path) -> Option<ValidPack> {
    let raw = fs::read_to_string(dir.join("metadata.json")).ok()?;
    let meta: PackMetadata = serde_json::from_str(&raw).ok()?;
    let from = canonical_lang(&meta.from);
    let to = canonical_lang(&meta.to);
    if !is_safe_lang_code(&from) || !is_safe_lang_code(&to) || from == to {
        return None;
    }
    if !dir.join("model.bin").is_file() || !dir.join("lex.bin").is_file() {
        return None;
    }
    let vocab_ok = if meta.split_vocab {
        dir.join("srcvocab.spm").is_file() && dir.join("trgvocab.spm").is_file()
    } else {
        dir.join("vocab.spm").is_file()
    };
    if !vocab_ok {
        return None;
    }
    Some(ValidPack {
        from,
        to,
        split_vocab: meta.split_vocab,
        dir: dir.to_path_buf(),
    })
}

fn find_installed_pack(from: &str, to: &str) -> Option<ValidPack> {
    let base_dir = crate::store::android_bergamot_models_dir().ok()?;
    let fast_dir = base_dir.join(format!("{from}-{to}"));
    if fast_dir.is_dir() {
        if let Some(pack) = read_valid_pack(&fast_dir) {
            if pack.from == from && pack.to == to {
                return Some(pack);
            }
        }
    }
    let entries = fs::read_dir(&base_dir).ok()?;
    for entry in entries.filter_map(Result::ok) {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        if let Some(pack) = read_valid_pack(&dir) {
            if pack.from == from && pack.to == to {
                return Some(pack);
            }
        }
    }
    None
}

pub(crate) fn install_pair(from: &str, to: &str) -> Result<bool, String> {
    let from = canonical_lang(from);
    let to = canonical_lang(to);
    if from.is_empty() || to.is_empty() {
        return Err("Missing source or target language.".to_string());
    }
    if from == to {
        return Ok(false);
    }
    if find_installed_pack(&from, &to).is_some() {
        return Ok(false);
    }

    let registry = match fetch_registry() {
        Ok(r) => r,
        Err(err) => {
            if from != "en"
                && to != "en"
                && find_installed_pack(&from, "en").is_some()
                && find_installed_pack("en", &to).is_some()
            {
                return Ok(false);
            }
            return Err(err);
        }
    };
    if let Some(entry) = registry.pairs.get(&(from.clone(), to.clone())) {
        return install_entry(entry);
    }

    if from != "en" && to != "en" {
        let leg1 = registry.pairs.get(&(from.clone(), "en".to_string()));
        let leg2 = registry.pairs.get(&("en".to_string(), to.clone()));
        let leg1_ready = find_installed_pack(&from, "en").is_some() || leg1.is_some();
        let leg2_ready = find_installed_pack("en", &to).is_some() || leg2.is_some();
        if leg1_ready && leg2_ready {
            let a = match leg1 {
                Some(entry) => install_entry(entry)?,
                None => false,
            };
            let b = match leg2 {
                Some(entry) => install_entry(entry)?,
                None => false,
            };
            return Ok(a || b);
        }
    }

    Err(format!(
        "No Bergamot pack (direct or via English pivot) found for {from}->{to}."
    ))
}

struct InFlightGuard {
    key: (String, String),
}

impl InFlightGuard {
    fn acquire(from: &str, to: &str) -> Result<Self, String> {
        let key = (from.to_string(), to.to_string());
        let set = IN_FLIGHT_INSTALLS.get_or_init(|| Mutex::new(HashSet::new()));
        let mut guard = set.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.insert(key.clone()) {
            return Err(format!("Pack {from}->{to} is already downloading."));
        }
        Ok(Self { key })
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Some(set) = IN_FLIGHT_INSTALLS.get() {
            set.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.key);
        }
    }
}

fn install_entry(entry: &RemoteModelEntry) -> Result<bool, String> {
    if find_installed_pack(&entry.from, &entry.to).is_some() {
        return Ok(false);
    }
    if !is_safe_lang_code(&entry.from) || !is_safe_lang_code(&entry.to) {
        return Err(format!("Invalid language pair {}->{}", entry.from, entry.to));
    }

    let _in_flight = InFlightGuard::acquire(&entry.from, &entry.to)?;
    if find_installed_pack(&entry.from, &entry.to).is_some() {
        return Ok(false);
    }

    let base_dir = crate::store::android_bergamot_models_dir()?;
    let pair_dir = base_dir.join(format!("{}-{}", entry.from, entry.to));
    // Clear any incomplete leftover directory before writing fresh files.
    let _ = fs::remove_file(pair_dir.join("metadata.json"));
    fs::create_dir_all(&pair_dir)
        .map_err(|e| format!("failed to create {}: {e}", pair_dir.display()))?;

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(DOWNLOAD_CONNECT_TIMEOUT)
        .timeout_read(DOWNLOAD_READ_TIMEOUT)
        .build();

    let download_res = (|| -> Result<(), String> {
        download_and_gunzip(
            &agent,
            &entry.model,
            &pair_dir.join("model.bin"),
            &format!("{}->{} model", entry.from, entry.to),
        )?;
        download_and_gunzip(
            &agent,
            &entry.shortlist,
            &pair_dir.join("lex.bin"),
            &format!("{}->{} shortlist", entry.from, entry.to),
        )?;

        let split_vocab = match &entry.vocab {
            RemoteVocab::Shared(vocab) => {
                download_and_gunzip(
                    &agent,
                    vocab,
                    &pair_dir.join("vocab.spm"),
                    &format!("{}->{} vocab", entry.from, entry.to),
                )?;
                let _ = fs::remove_file(pair_dir.join("srcvocab.spm"));
                let _ = fs::remove_file(pair_dir.join("trgvocab.spm"));
                false
            }
            RemoteVocab::Split { src, trg } => {
                download_and_gunzip(
                    &agent,
                    src,
                    &pair_dir.join("srcvocab.spm"),
                    &format!("{}->{} srcvocab", entry.from, entry.to),
                )?;
                download_and_gunzip(
                    &agent,
                    trg,
                    &pair_dir.join("trgvocab.spm"),
                    &format!("{}->{} trgvocab", entry.from, entry.to),
                )?;
                let _ = fs::remove_file(pair_dir.join("vocab.spm"));
                true
            }
        };

        let meta = PackMetadata {
            from: entry.from.clone(),
            to: entry.to.clone(),
            split_vocab,
            version: entry.version.clone(),
        };
        let meta_bytes = serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?;
        crate::store::write_bytes_atomic(&pair_dir.join("metadata.json"), &meta_bytes)?;
        Ok(())
    })();

    if let Err(err) = download_res {
        // Reclaim storage immediately on failed/aborted download.
        let _ = fs::remove_dir_all(&pair_dir);
        return Err(err);
    }

    evict_pair_from_cache(&entry.from, &entry.to);
    super::invalidate_packs_cache();
    Ok(true)
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

struct BoundedReader<R> {
    inner: R,
    read_bytes: u64,
    limit: u64,
}

impl<R> BoundedReader<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            read_bytes: 0,
            limit,
        }
    }
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let remaining = self.limit.saturating_sub(self.read_bytes);
        let max_chunk = remaining.saturating_add(1).min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..max_chunk])?;
        self.read_bytes = self.read_bytes.saturating_add(n as u64);
        if self.read_bytes > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("download exceeds {} MB limit", self.limit / (1024 * 1024)),
            ));
        }
        Ok(n)
    }
}

fn unique_temp_path(dest: &Path) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut os = dest.as_os_str().to_os_string();
    os.push(format!(".{}.{seq}.tmp", std::process::id()));
    PathBuf::from(os)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn copy_and_hash<R: Read, W: Write>(
    mut reader: R,
    writer: &mut W,
    max_bytes: u64,
    label: &str,
) -> Result<(u64, String), String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("failed downloading/decompressing {label}: {e}"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(format!(
                "{label} exceeds maximum uncompressed size ({} MB)",
                max_bytes / (1024 * 1024)
            ));
        }
        hasher.update(&buf[..n]);
        writer
            .write_all(&buf[..n])
            .map_err(|e| format!("failed writing {label}: {e}"))?;
    }
    Ok((total, hex_lower(&hasher.finalize())))
}

fn download_and_gunzip(
    agent: &ureq::Agent,
    file: &RemoteFile,
    dest: &Path,
    label: &str,
) -> Result<(), String> {
    if !file.url.starts_with("https://") {
        return Err(format!("refusing non-HTTPS URL for {label}"));
    }

    let response = agent
        .get(&file.url)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| format!("failed to download {label}: {e}"))?;

    if let Some(len) = response
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
    {
        if len > MAX_COMPRESSED_FILE_BYTES {
            return Err(format!("{label} exceeds 250 MB download limit"));
        }
    }

    let mut tmp_guard = TempFileGuard::new(unique_temp_path(dest));
    let tmp_file: File = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_guard.path)
        .map_err(|e| format!("failed to create temp file for {label}: {e}"))?;
    let mut writer = BufWriter::new(tmp_file);

    let bounded = BoundedReader::new(response.into_reader(), MAX_COMPRESSED_FILE_BYTES);
    let is_gzip = file
        .url
        .split('?')
        .next()
        .unwrap_or(&file.url)
        .ends_with(".gz");
    let (written, actual_hash) = if is_gzip {
        let decoder = GzDecoder::new(bounded);
        copy_and_hash(decoder, &mut writer, MAX_UNCOMPRESSED_FILE_BYTES, label)?
    } else {
        copy_and_hash(bounded, &mut writer, MAX_UNCOMPRESSED_FILE_BYTES, label)?
    };

    let tmp_file = writer
        .into_inner()
        .map_err(|e| format!("failed flushing {label}: {}", e.error()))?;
    tmp_file
        .sync_all()
        .map_err(|e| format!("failed syncing {label}: {e}"))?;
    drop(tmp_file);

    if written == 0 {
        return Err(format!("{label} decompressed to an empty file"));
    }
    if let Some(expected_size) = file.uncompressed_size {
        if written != expected_size {
            return Err(format!(
                "size mismatch for {label}: expected {expected_size} bytes, got {written}"
            ));
        }
    }
    if let Some(expected_hash) = file.uncompressed_hash.as_deref() {
        if !actual_hash.eq_ignore_ascii_case(expected_hash) {
            return Err(format!(
                "SHA-256 mismatch for {label}: expected {expected_hash}, got {actual_hash}"
            ));
        }
    }

    fs::rename(&tmp_guard.path, dest).map_err(|e| format!("failed to commit {label}: {e}"))?;
    tmp_guard.disarm();
    Ok(())
}

fn evict_pair_from_cache(from: &str, to: &str) {
    if let Some(cell) = RUNTIME.get() {
        let mut rt = cell.lock().unwrap_or_else(|e| e.into_inner());
        rt.models.retain(|((f, t), _)| !(f == from && t == to));
    }
}

pub(crate) fn evict_cached_models() {
    if let Some(cell) = RUNTIME.get() {
        let mut rt = cell.lock().unwrap_or_else(|e| e.into_inner());
        rt.models.clear();
        rt.service = None;
    }
}

pub(crate) fn delete_pack(from: &str, to: &str) -> Result<(), String> {
    let from = canonical_lang(from);
    let to = canonical_lang(to);
    let Some(pack) = find_installed_pack(&from, &to) else {
        return Err(format!("Pack {from}->{to} is not installed."));
    };
    evict_pair_from_cache(&from, &to);
    fs::remove_dir_all(&pack.dir).map_err(|e| e.to_string())?;
    super::invalidate_packs_cache();
    Ok(())
}

fn acquire_service_and_model(
    pack: &ValidPack,
) -> Result<(Arc<SlimtService>, Arc<SlimtModel>), String> {
    let key = (pack.from.clone(), pack.to.clone());

    let (service, cached_model) = {
        let mut rt = runtime_lock();
        let service = match rt.service.as_ref() {
            Some(svc) => Arc::clone(svc),
            None => {
                let svc = Arc::new(SlimtService::new(SLIMT_WORKERS, SLIMT_CACHE_SIZE)?);
                rt.service = Some(Arc::clone(&svc));
                svc
            }
        };
        let cached = if let Some(idx) = rt.models.iter().position(|(k, _)| *k == key) {
            let entry = rt.models.remove(idx);
            let model = Arc::clone(&entry.1);
            rt.models.push(entry);
            Some(model)
        } else {
            None
        };
        (service, cached)
    };

    if let Some(model) = cached_model {
        return Ok((service, model));
    }

    // Load model weights outside the runtime lock so UI eviction/deletion never stalls.
    let paths = if pack.split_vocab {
        SlimtModelPaths {
            model: pack.dir.join("model.bin"),
            shortlist: pack.dir.join("lex.bin"),
            src_vocab: pack.dir.join("srcvocab.spm"),
            trg_vocab: pack.dir.join("trgvocab.spm"),
        }
    } else {
        let vocab = pack.dir.join("vocab.spm");
        SlimtModelPaths {
            model: pack.dir.join("model.bin"),
            shortlist: pack.dir.join("lex.bin"),
            src_vocab: vocab.clone(),
            trg_vocab: vocab,
        }
    };

    let loaded = Arc::new(
        SlimtModel::load(&paths)
            .map_err(|e| format!("failed to load Bergamot model {}->{}: {e}", pack.from, pack.to))?,
    );

    // Re-insert into LRU cache if the pack wasn't deleted while loading.
    let model = if pack.dir.join("metadata.json").is_file() {
        let mut rt = runtime_lock();
        if let Some(idx) = rt.models.iter().position(|(k, _)| *k == key) {
            let entry = rt.models.remove(idx);
            let existing = Arc::clone(&entry.1);
            rt.models.push(entry);
            existing
        } else {
            while rt.models.len() >= MAX_CACHED_MODELS {
                rt.models.remove(0);
            }
            rt.models.push((key, Arc::clone(&loaded)));
            loaded
        }
    } else {
        loaded
    };

    Ok((service, model))
}

fn translate_direct(text: &str, pack: &ValidPack) -> Result<String, String> {
    let normalized = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\0', "");

    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !current.is_empty() {
                paragraphs.push(std::mem::take(&mut current));
            }
        } else {
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(trimmed);
        }
    }
    if !current.is_empty() {
        paragraphs.push(current);
    }
    if paragraphs.is_empty() {
        return Err("Nothing to translate.".to_string());
    }

    let (service, model) = acquire_service_and_model(pack)?;
    let mut out = Vec::with_capacity(paragraphs.len());
    for chunk in &paragraphs {
        let translated = service.translate(&model, chunk, false)?;
        out.push(translated.trim().to_string());
    }
    Ok(out.join("\n\n"))
}

pub(crate) fn translate_pair(text: &str, from: &str, to: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Nothing to translate.".to_string());
    }
    let from = canonical_lang(from);
    let to = canonical_lang(to);
    if from.is_empty() {
        return Err("Missing source language.".to_string());
    }
    if to.is_empty() {
        return Err("Missing target language.".to_string());
    }
    if from == to {
        return Ok(text.to_string());
    }

    if let Some(direct_pack) = find_installed_pack(&from, &to) {
        return translate_direct(text, &direct_pack);
    }

    if from == "en" || to == "en" {
        return Err(format!(
            "Offline pack not found for {from}->{to}. Download it in Settings → Translator."
        ));
    }

    let (Some(leg1), Some(leg2)) = (
        find_installed_pack(&from, "en"),
        find_installed_pack("en", &to),
    ) else {
        return Err(format!(
            "Offline pack not found for {from}->{to} (pivot requires {from}->en and en->{to}). Download it in Settings → Translator."
        ));
    };

    let english = translate_direct(text, &leg1)
        .map_err(|e| format!("Offline pack {from}->{to} not found; pivot {from}->en failed: {e}"))?;
    translate_direct(&english, &leg2)
        .map_err(|e| format!("Offline pack {from}->{to} not found; pivot en->{to} failed: {e}"))
}
