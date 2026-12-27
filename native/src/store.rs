//! Single-file YAML persistence for the experiment, with an opt-in live
//! production-records mirror (see `WORDHUNTER_NATIVE_RECORDS_DIR` below).

use crate::model::{
    days_to_iso, seed_data, AppData, OcrWordBox, PdfOcrPage, Profile, TextDoc, VocabStatus,
    WordEntry,
};
use serde_yaml_ng::{Mapping, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, OnceLock};

const MAX_YAML_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ZIP_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_ZIP_PATH_DEPTH: usize = 16;

static ANDROID_DATA_PATH: OnceLock<PathBuf> = OnceLock::new();
static ANDROID_TMP_DIR: OnceLock<PathBuf> = OnceLock::new();

#[cfg(target_os = "android")]
pub fn set_android_paths(data_path: PathBuf, tmp_dir: PathBuf) {
    let _ = ANDROID_DATA_PATH.set(data_path);
    let _ = ANDROID_TMP_DIR.set(tmp_dir);
}

#[allow(dead_code)]
pub fn android_tmp_dir() -> Option<&'static Path> {
    ANDROID_TMP_DIR.get().map(PathBuf::as_path)
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct LocalMeta {
    #[serde(default)]
    pub device_id: String,
    #[serde(default = "default_graphics_renderer")]
    pub graphics_renderer: String,
    #[serde(default)]
    pub builtin_positions: BTreeMap<String, usize>,
    #[serde(default)]
    pub text_source_paths: BTreeMap<String, String>,
}

fn default_graphics_renderer() -> String {
    "auto".to_string()
}

fn local_meta_path() -> PathBuf {
    let base = data_file_path();
    let parent = base
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(default_production_dir);
    parent.join("native-local.yaml")
}

fn generate_device_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let digest = Sha256::digest(format!("wh-native-{pid}-{nanos}").as_bytes());
    let short: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    format!("wordhunter-native-{short}")
}

pub fn load_local_meta() -> LocalMeta {
    let path = local_meta_path();
    let mut meta: LocalMeta = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str(&s).ok())
        .unwrap_or_default();
    if meta.device_id.trim().is_empty() {
        meta.device_id = generate_device_id();
        let _ = save_local_meta(&meta);
    }
    if meta.graphics_renderer.trim().is_empty() {
        meta.graphics_renderer = default_graphics_renderer();
    }
    meta
}

pub fn save_local_meta(meta: &LocalMeta) -> Result<(), String> {
    let text = serde_yaml_ng::to_string(meta).map_err(|e| e.to_string())?;
    write_file_atomic(&local_meta_path(), &text)
}

#[derive(Clone)]
struct BaselineRecord {
    kind: String,
    fingerprint: u64,
    causal: Mapping,
    raw_text: Option<String>,
    /// Pre-1.1.2 canonical alias key preserved to avoid same-ms tombstone deletion in Tauri.
    on_disk_key: Option<String>,
}

struct LiveMirrorCache {
    root: PathBuf,
    device_id: String,
    entries: HashMap<String, BaselineRecord>,
    /// Last fingerprint of local-only overlay metadata (builtin_positions + text_source_paths).
    local_meta_fp: u64,
    cleaned_up: bool,
}

enum DirtyOp {
    Upsert {
        key: String,
        kind: String,
        payload: Value,
        causal: Mapping,
        millis: u128,
        device_id: String,
    },
    Tombstone {
        key: String,
        kind: String,
        causal: Mapping,
        millis: u128,
        device_id: String,
    },
}

enum WriterMsg {
    LiveOps {
        root: PathBuf,
        ops: Vec<DirtyOp>,
        local_meta: Option<LocalMeta>,
        cache: Arc<Mutex<Option<LiveMirrorCache>>>,
    },
    SingleFile {
        path: PathBuf,
        data: Box<AppData>,
    },
    Flush(mpsc::Sender<()>),
}

fn spawn_writer_thread() -> mpsc::Sender<WriterMsg> {
    let (tx, rx) = mpsc::channel::<WriterMsg>();
    let _ = std::thread::Builder::new()
        .name("wh-store-writer".to_string())
        .spawn(move || {
            while let Ok(msg) = rx.recv() {
                match msg {
                    WriterMsg::LiveOps {
                        root,
                        ops,
                        local_meta,
                        cache,
                    } => {
                        if let Err(e) = apply_live_ops(&root, ops, Some(&cache)) {
                            eprintln!("background live save failed: {e}");
                            // Invalidate optimistic fingerprints so the next save retries instead of dropping writes.
                            *cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
                            record_bg_save_error(format!("Background save failed: {e}"));
                        }
                        if let Some(meta) = local_meta {
                            if let Err(e) = save_local_meta(&meta) {
                                eprintln!("background local meta save failed: {e}");
                            }
                        }
                    }
                    WriterMsg::SingleFile { path, mut data } => {
                        // Coalesce back-to-back snapshots so rapid edits write once.
                        let mut deferred_flushes = Vec::new();
                        let mut deferred_ops = Vec::new();
                        while let Ok(next) = rx.try_recv() {
                            match next {
                                WriterMsg::SingleFile {
                                    path: np,
                                    data: nd,
                                } if np == path => {
                                    data = nd;
                                }
                                WriterMsg::Flush(ack) => deferred_flushes.push(ack),
                                other => deferred_ops.push(other),
                            }
                        }
                        if let Ok(text) = serde_yaml_ng::to_string(&*data) {
                            if let Err(e) = write_file_atomic(&path, &text) {
                                eprintln!("background save failed for {}: {e}", path.display());
                                record_bg_save_error(format!("Save failed: {e}"));
                            }
                        }
                        for other in deferred_ops {
                            match other {
                                WriterMsg::LiveOps {
                                    root,
                                    ops,
                                    local_meta,
                                    cache,
                                } => {
                                    if let Err(e) = apply_live_ops(&root, ops, Some(&cache)) {
                                        eprintln!("background live save failed: {e}");
                                        *cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
                                        record_bg_save_error(format!("Background save failed: {e}"));
                                    }
                                    if let Some(m) = local_meta {
                                        let _ = save_local_meta(&m);
                                    }
                                }
                                WriterMsg::SingleFile { path: dp, data: dd } => {
                                    if let Ok(text) = serde_yaml_ng::to_string(&*dd) {
                                        if let Err(e) = write_file_atomic(&dp, &text) {
                                            eprintln!("background save failed for {}: {e}", dp.display());
                                            record_bg_save_error(format!("Save failed: {e}"));
                                        }
                                    }
                                }
                                WriterMsg::Flush(ack) => deferred_flushes.push(ack),
                            }
                        }
                        for ack in deferred_flushes {
                            let _ = ack.send(());
                        }
                    }
                    WriterMsg::Flush(ack) => {
                        let _ = ack.send(());
                    }
                }
            }
        });
    tx
}

pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_bytes_atomic_inner(path, bytes, true)
}

fn write_bytes_atomic_inner(path: &Path, bytes: &[u8], fsync: bool) -> Result<(), String> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static BIN_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let seq = BIN_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{seq}.tmp", std::process::id()));
    let tmp_path = PathBuf::from(tmp_os);
    let write_res = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(bytes)?;
        if fsync {
            file.sync_all()?;
        }
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("write {}: {e}", tmp_path.display()));
    }
    if std::fs::rename(&tmp_path, path).is_ok() {
        return Ok(());
    }
    let mut rescue_os = path.as_os_str().to_os_string();
    rescue_os.push(format!(".{}.{seq}.rescue", std::process::id()));
    let rescue_path = PathBuf::from(rescue_os);
    let backed_up = path.exists() && std::fs::rename(path, &rescue_path).is_ok();
    match std::fs::rename(&tmp_path, path) {
        Ok(()) => {
            if backed_up {
                let _ = std::fs::remove_file(&rescue_path);
            }
            Ok(())
        }
        Err(e) => {
            if backed_up {
                let _ = std::fs::rename(&rescue_path, path);
            }
            let _ = std::fs::remove_file(&tmp_path);
            Err(format!("rename {} -> {}: {e}", tmp_path.display(), path.display()))
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct StoreDiagnostics {
    pub last_load_ok: bool,
    pub skipped_records: usize,
    pub sync_conflicts: usize,
    pub last_error: Option<String>,
}

static DIAGNOSTICS: OnceLock<Mutex<StoreDiagnostics>> = OnceLock::new();
static PENDING_BG_SAVE_ERROR: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn record_bg_save_error(msg: String) {
    diagnostics_lock().last_error = Some(msg.clone());
    *PENDING_BG_SAVE_ERROR
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(msg);
}

/// Take the latest unsurfaced background writer error (if any) so the UI can warn the user.
pub fn take_bg_save_error() -> Option<String> {
    PENDING_BG_SAVE_ERROR
        .get()?
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

fn diagnostics_lock() -> std::sync::MutexGuard<'static, StoreDiagnostics> {
    DIAGNOSTICS
        .get_or_init(|| Mutex::new(StoreDiagnostics { last_load_ok: true, ..Default::default() }))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Directory holding downloaded Argos/CTranslate2 translation packs
/// (shared with classic Tauri at `<data_dir>/argos-packages`).
/// Honors `WORDHUNTER_NATIVE_DATA` so isolated runs never touch live packs.
pub fn argos_packages_dir() -> Result<PathBuf, String> {
    let base = if let Ok(v) = std::env::var("WORDHUNTER_NATIVE_DATA") {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            let is_yaml = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("yaml") || e.eq_ignore_ascii_case("yml"))
                .unwrap_or(false);
            if is_yaml {
                p.parent().map(Path::to_path_buf).unwrap_or(p)
            } else {
                p
            }
        } else {
            default_production_dir()
        }
    } else {
        default_production_dir()
    };
    let dir = base.join("argos-packages");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn app_data_root_dir() -> PathBuf {
    let base = data_file_path();
    base.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(default_production_dir)
}

/// Directory holding downloaded on-device/optional OCR models (`<data_dir>/ocr-models`).
#[allow(dead_code)]
pub fn ocr_models_dir() -> Result<PathBuf, String> {
    let dir = app_data_root_dir().join("ocr-models");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Directory holding downloaded Android on-device OCR models (`<filesDir>/ocr-models`).
#[allow(dead_code)]
pub fn android_ocr_models_dir() -> Result<PathBuf, String> {
    ocr_models_dir()
}

/// Directory holding optional desktop OCR models (`<data_dir>/ocr-models`).
#[allow(dead_code)]
pub fn desktop_ocr_models_dir() -> Result<PathBuf, String> {
    ocr_models_dir()
}

/// Directory holding downloaded Android Mozilla Firefox Translations / Bergamot models
/// (`<filesDir>/bergamot-models`).
#[allow(dead_code)]
pub fn android_bergamot_models_dir() -> Result<PathBuf, String> {
    let dir = app_data_root_dir().join("bergamot-models");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

pub fn store_diagnostics() -> StoreDiagnostics {
    diagnostics_lock().clone()
}

pub fn record_sync_conflict() {
    diagnostics_lock().sync_conflicts += 1;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CausalOrder {
    IncomingDescends,
    CurrentDescends,
    Concurrent,
    Equal,
}

fn causal_get(map: &Mapping, dev: &str) -> u64 {
    map.iter()
        .find(|(k, _)| matches!(k, Value::String(s) if s == dev))
        .and_then(|(_, v)| yi64(v).map(|n| n.max(0) as u64))
        .unwrap_or(0)
}

fn merge_causal_maps(target: &mut Mapping, source: &Mapping) {
    for (k, v) in source {
        if let (Some(dev), Some(cnt)) = (k.as_str(), yi64(v).map(|n| n.max(0) as u64)) {
            let cur = causal_get(target, dev);
            if cnt > cur {
                target.insert(Value::String(dev.to_string()), Value::Number(cnt.into()));
            }
        }
    }
}

fn compare_causal_maps(incoming: &Mapping, current: &Mapping) -> CausalOrder {
    let mut devs = BTreeSet::new();
    for (k, _) in incoming.iter().chain(current.iter()) {
        if let Some(s) = k.as_str() {
            devs.insert(s);
        }
    }
    let mut inc_gt = false;
    let mut cur_gt = false;
    for d in devs {
        let iv = causal_get(incoming, d);
        let cv = causal_get(current, d);
        if iv > cv {
            inc_gt = true;
        } else if cv > iv {
            cur_gt = true;
        }
    }
    match (inc_gt, cur_gt) {
        (true, false) => CausalOrder::IncomingDescends,
        (false, true) => CausalOrder::CurrentDescends,
        (true, true) => CausalOrder::Concurrent,
        (false, false) => CausalOrder::Equal,
    }
}

fn apply_live_ops(
    root: &Path,
    ops: Vec<DirtyOp>,
    cache_slot: Option<&Arc<Mutex<Option<LiveMirrorCache>>>>,
) -> Result<(), String> {
    if ops.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let mut merged_causals: Vec<(String, Mapping)> = Vec::new();
    for op in ops {
        match op {
            DirtyOp::Upsert {
                key,
                kind,
                mut payload,
                mut causal,
                millis,
                device_id,
            } => {
                let path = canonical_record_path(root, &kind, &key);
                if reject_future_record(&path).is_err() {
                    eprintln!("skipping newer unsupported record {key} at {}", path.display());
                    diagnostics_lock().skipped_records += 1;
                    continue;
                }
                // Check for concurrent external edit (Syncthing / Dropbox / Tauri) and merge clocks/fields.
                let mut merged_disk = false;
                if let Ok(raw) = std::fs::read(&path) {
                    if let Ok(disk_val) = serde_yaml_ng::from_slice::<Value>(&raw) {
                        if let Some(Value::Mapping(disk_causal)) = yget(&disk_val, "causal") {
                            let order = compare_causal_maps(&causal, disk_causal);
                            if matches!(order, CausalOrder::Concurrent | CausalOrder::CurrentDescends) {
                                merge_causal_maps(&mut causal, disk_causal);
                                bump_causal(&mut causal, &device_id, millis);
                                merged_disk = true;
                                if kind == "vocab" {
                                    if let (Some(Value::Mapping(disk_data)), Value::Mapping(local_data)) =
                                        (yget(&disk_val, "data"), &mut payload)
                                    {
                                        for f in ["translation", "note", "article", "imageUrl"] {
                                            let local_empty = local_data
                                                .get(Value::String(f.to_string()))
                                                .and_then(Value::as_str)
                                                .is_none_or(|s| s.trim().is_empty());
                                            if local_empty {
                                                if let Some(dv) = disk_data.get(Value::String(f.to_string())) {
                                                    if !dv.as_str().is_none_or(|s| s.trim().is_empty()) {
                                                        local_data.insert(Value::String(f.to_string()), dv.clone());
                                                    }
                                                }
                                            }
                                        }
                                        let ex_key = Value::String("examples".to_string());
                                        let mut merged_examples: Vec<String> = Vec::new();
                                        for src in [local_data.get(&ex_key), disk_data.get(&ex_key)] {
                                            if let Some(Value::Sequence(items)) = src {
                                                for item in items {
                                                    if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                                                        if !merged_examples.iter().any(|x| x == s) {
                                                            merged_examples.push(s.to_string());
                                                        }
                                                    }
                                                    if merged_examples.len() >= 3 {
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                        if !merged_examples.is_empty() {
                                            local_data.insert(
                                                ex_key,
                                                Value::Sequence(merged_examples.into_iter().map(Value::String).collect()),
                                            );
                                        }
                                        let l_status_ts = local_data
                                            .get(Value::String("statusUpdatedAt".to_string()))
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        let d_status_ts = disk_data
                                            .get(Value::String("statusUpdatedAt".to_string()))
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        if !d_status_ts.is_empty() && d_status_ts > l_status_ts {
                                            for sf in ["status", "statusUpdatedAt", "knownAt", "learningStartedAt"] {
                                                let sk = Value::String(sf.to_string());
                                                if let Some(dv) = disk_data.get(&sk) {
                                                    local_data.insert(sk, dv.clone());
                                                }
                                            }
                                        }
                                        let l_rev_ts = local_data
                                            .get(Value::String("lastReviewedAt".to_string()))
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        let d_rev_ts = disk_data
                                            .get(Value::String("lastReviewedAt".to_string()))
                                            .and_then(Value::as_str)
                                            .unwrap_or("");
                                        if !d_rev_ts.is_empty() && d_rev_ts > l_rev_ts {
                                            for rf in ["repetition", "interval", "efactor", "nextDate", "stability", "difficulty", "srsAlgorithm", "lastReviewedAt"] {
                                                let rk = Value::String(rf.to_string());
                                                if let Some(dv) = disk_data.get(&rk) {
                                                    local_data.insert(rk, dv.clone());
                                                }
                                            }
                                        }
                                    }
                                }
                                record_sync_conflict();
                            }
                        }
                    }
                }
                if merged_disk {
                    merged_causals.push((key.clone(), causal.clone()));
                }
                // Causal clock was already bumped once inside `collect_live_dirty_ops`.
                let envelope = export_envelope_with_causal(&key, &kind, payload, millis, &device_id, causal);
                let text = serde_yaml_ng::to_string(&envelope)
                    .map_err(|e| format!("could not serialize record {key}: {e}"))?;
                write_file_atomic(&path, &text).map_err(|e| {
                    format!("could not write record {} ({key}): {e}", path.display())
                })?;
                remove_stale_bak_sibling(&path);
            }
            DirtyOp::Tombstone {
                key,
                kind,
                mut causal,
                millis,
                device_id,
            } => {
                let path = canonical_record_path(root, &kind, &key);
                if reject_future_record(&path).is_err() {
                    eprintln!("skipping newer unsupported tombstone {key} at {}", path.display());
                    diagnostics_lock().skipped_records += 1;
                    continue;
                }
                if let Ok(raw) = std::fs::read(&path) {
                    if let Ok(disk_val) = serde_yaml_ng::from_slice::<Value>(&raw) {
                        if let Some(Value::Mapping(disk_causal)) = yget(&disk_val, "causal") {
                            merge_causal_maps(&mut causal, disk_causal);
                        }
                    }
                }
                bump_causal(&mut causal, &device_id, millis);
                let text = serde_yaml_ng::to_string(&tombstone_envelope_with_causal(
                    &key, &kind, millis, &device_id, causal,
                ))
                .map_err(|e| format!("could not serialize tombstone {key}: {e}"))?;
                write_file_atomic(&path, &text).map_err(|e| {
                    format!("could not write tombstone {} ({key}): {e}", path.display())
                })?;
                remove_stale_bak_sibling(&path);
            }
        }
    }
    if let (Some(slot), false) = (cache_slot, merged_causals.is_empty()) {
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cache) = guard.as_mut() {
            for (k, c) in merged_causals {
                if let Some(entry) = cache.entries.get_mut(&k) {
                    entry.causal = c;
                } else if let Some(entry) = cache.entries.values_mut().find(|e| e.on_disk_key.as_deref() == Some(k.as_str())) {
                    entry.causal = c;
                }
            }
        }
    }
    Ok(())
}

fn bump_causal(causal: &mut Mapping, device_id: &str, millis: u128) {
    let now_u64 = u64::try_from(millis).unwrap_or(u64::MAX);
    let prev = causal
        .iter()
        .find(|(k, _)| matches!(k, Value::String(s) if s == device_id))
        .and_then(|(_, v)| yi64(v).map(|n| n.max(0) as u64))
        .unwrap_or(0);
    let next = now_u64.max(prev.saturating_add(1));
    let key_val = Value::String(device_id.to_string());
    causal.insert(key_val, Value::Number(next.into()));
}

fn remove_stale_bak_sibling(canonical_path: &Path) {
    let bak = canonical_path.with_extension("bak");
    if bak != canonical_path && bak.exists() {
        let _ = std::fs::remove_file(&bak);
    }
}

pub struct Store {
    path: PathBuf,
    /// Opt-in / desktop-default live production records root (`records/v1`).
    records_dir: Option<PathBuf>,
    /// In-memory structural fingerprint baseline for zero-YAML-rescan incremental saves.
    live_cache: Arc<Mutex<Option<LiveMirrorCache>>>,
    /// Dedicated background writer thread so UI clicks never stall on disk I/O.
    writer: mpsc::Sender<WriterMsg>,
    /// Cached device ID & renderer setting from `native-local.yaml`.
    local_meta: Mutex<LocalMeta>,
}

static GLOBAL_WRITER: OnceLock<Mutex<Option<mpsc::Sender<WriterMsg>>>> = OnceLock::new();

pub fn flush_global_writer_bounded(timeout: std::time::Duration) {
    if let Some(cell) = GLOBAL_WRITER.get() {
        let tx_opt = cell.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(tx) = tx_opt {
            let (ack_tx, ack_rx) = mpsc::channel();
            if tx.send(WriterMsg::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv_timeout(timeout);
            }
        }
    }
}

pub fn flush_global_writer() {
    flush_global_writer_bounded(std::time::Duration::from_secs(10));
}

impl Store {
    pub fn new() -> Self {
        let local_meta = load_local_meta();
        let writer = spawn_writer_thread();
        let slot = GLOBAL_WRITER.get_or_init(|| Mutex::new(None));
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(writer.clone());
        Store {
            path: data_file_path(),
            records_dir: records_dir_from_env(),
            live_cache: Arc::new(Mutex::new(None)),
            writer,
            local_meta: Mutex::new(local_meta),
        }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// The live production records root, when live mode is enabled.
    #[allow(dead_code)]
    pub fn records_dir(&self) -> Option<&Path> {
        self.records_dir.as_deref()
    }

    pub fn graphics_renderer(&self) -> String {
        self.local_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .graphics_renderer
            .clone()
    }

    pub fn set_graphics_renderer(&self, mode: &str) -> Result<(), String> {
        let mut meta = self.local_meta.lock().unwrap_or_else(|e| e.into_inner());
        meta.graphics_renderer = match mode.trim().to_ascii_lowercase().as_str() {
            "glow" | "gl" | "opengl" => "glow".to_string(),
            _ => "auto".to_string(),
        };
        save_local_meta(&meta)
    }

    /// Wait until all queued background writes have finished flushing to disk.
    pub fn flush(&self) {
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.writer.send(WriterMsg::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(std::time::Duration::from_secs(10));
        }
    }

    pub fn load(&self) -> Result<AppData, String> {
        // Live records mode: authoritative shared Tauri store; baseline is
        // seeded during parse so the very first click does ZERO disk rescan.
        if let Some(records_dir) = &self.records_dir {
            if let Ok(root) = resolve_records_root(records_dir) {
                if records_dir_has_record_files(&root) {
                    let meta_snapshot = self
                        .local_meta
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    let (mut loaded, _report, mut baseline) =
                        match parse_records_dir_full(records_dir, false, &meta_snapshot.device_id) {
                            Ok(v) => v,
                            Err(e) => {
                                let mut d = diagnostics_lock();
                                d.last_load_ok = false;
                                d.last_error = Some(e.clone());
                                return Err(e);
                            }
                        };
                    {
                        let mut d = diagnostics_lock();
                        d.last_load_ok = true;
                        d.last_error = None;
                    }
                    // Overlay native-local fields not stored in Tauri's records/v1.
                    if !meta_snapshot.builtin_positions.is_empty() {
                        loaded.prefs.builtin_positions = meta_snapshot.builtin_positions.clone();
                    }
                    for doc in &mut loaded.texts {
                        if doc.source_path.is_empty() {
                            if let Some(sp) = meta_snapshot.text_source_paths.get(&doc.id) {
                                doc.source_path = sp.clone();
                            }
                        }
                    }
                    baseline.local_meta_fp = local_meta_overlay_fp(&loaded);
                    *self.live_cache.lock().unwrap_or_else(|e| e.into_inner()) = Some(baseline);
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
            let _ = self.save_sync(&data);
            let mut d = diagnostics_lock();
            d.last_load_ok = true;
            d.last_error = None;
            return Ok(data);
        }
        let text = match read_yaml_bounded(&self.path) {
            Ok(t) => t,
            Err(e) => {
                let mut d = diagnostics_lock();
                d.last_load_ok = false;
                d.last_error = Some(e.clone());
                return Err(e);
            }
        };
        let mut data: AppData = match serde_yaml_ng::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                let msg = format!("parse {}: {e}", self.path.display());
                let mut d = diagnostics_lock();
                d.last_load_ok = false;
                d.last_error = Some(msg.clone());
                return Err(msg);
            }
        };
        {
            let mut d = diagnostics_lock();
            d.last_load_ok = true;
            d.last_error = None;
        }
        if !data.prefs.ai_explanations_enabled_migrated {
            data.prefs.ai_explanations_enabled = !data.prefs.ai_endpoint.trim().is_empty();
            data.prefs.ai_explanations_enabled_migrated = true;
        }
        // Self-heal any OCR books whose per-page text contained literal form-feed
        // (\u{C}) characters from broken PDF text layers, keeping `content`
        // strictly 1-to-1 aligned with `pdf_ocr_pages`.
        for doc in &mut data.texts {
            if !doc.pdf_ocr_pages.is_empty() {
                let mut had_ff = false;
                for page in &mut doc.pdf_ocr_pages {
                    if page.text.contains('\u{C}') {
                        page.text = page.text.replace('\u{C}', "\n");
                        had_ff = true;
                    }
                    if let Some(corr) = page.corrected_text.as_mut() {
                        if corr.contains('\u{C}') {
                            *corr = corr.replace('\u{C}', "\n");
                            had_ff = true;
                        }
                    }
                }
                if had_ff || doc.content.split('\u{C}').count() != doc.pdf_ocr_pages.len() {
                    let joined = doc
                        .pdf_ocr_pages
                        .iter()
                        .map(PdfOcrPage::effective_text)
                        .collect::<Vec<_>>()
                        .join("\n\u{C}\n");
                    if !joined.trim().is_empty() {
                        doc.content = joined;
                    }
                }
            }
        }
        Ok(data)
    }

    /// Clear the cached pre-existing `data["text"]` for an OCR text record so
    /// the next save writes the freshly regenerated/edited page text into the
    /// record file instead of preserving stale pre-regeneration text.
    pub fn invalidate_text_raw_cache(&self, id: &str, kind: &str, language: &str) {
        let key = if kind == "book" {
            format!("book:{language}:{id}")
        } else {
            format!("text:{id}")
        };
        if let Some(cache) = self
            .live_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            if let Some(entry) = cache.entries.get_mut(&key) {
                entry.raw_text = None;
            }
        }
    }

    /// Non-blocking save: computes only changed record fingerprints in memory
    /// (< 0.2 ms in live mode, zero full-book YAML serialization on UI thread)
    /// and dispatches writes to the dedicated background writer thread.
    pub fn save(&self, data: &AppData) -> Result<(), String> {
        if let Some(records_dir) = &self.records_dir {
            let root = live_records_root(records_dir);
            let (ops, local_meta_update) = self.collect_live_dirty_ops(&root, data);
            if !ops.is_empty() || local_meta_update.is_some() {
                let _ = self.writer.send(WriterMsg::LiveOps {
                    root,
                    ops,
                    local_meta: local_meta_update,
                    cache: Arc::clone(&self.live_cache),
                });
            }
            return Ok(());
        }
        let _ = self.writer.send(WriterMsg::SingleFile {
            path: self.path.clone(),
            data: Box::new(data.clone()),
        });
        Ok(())
    }

    /// Synchronous save used for first-launch seed or explicit barrier callers.
    pub fn save_sync(&self, data: &AppData) -> Result<(), String> {
        if let Some(records_dir) = &self.records_dir {
            let root = live_records_root(records_dir);
            let (ops, local_meta_update) = self.collect_live_dirty_ops(&root, data);
            apply_live_ops(&root, ops, Some(&self.live_cache))?;
            if let Some(meta) = local_meta_update {
                save_local_meta(&meta)?;
            }
            return Ok(());
        }
        let text = serde_yaml_ng::to_string(data).map_err(|e| e.to_string())?;
        write_file_atomic(&self.path, &text)
    }

    fn collect_live_dirty_ops(
        &self,
        root: &Path,
        data: &AppData,
    ) -> (Vec<DirtyOp>, Option<LocalMeta>) {
        let millis = now_millis();
        let mut cache_guard = self.live_cache.lock().unwrap_or_else(|e| e.into_inner());
        let cache = cache_guard.get_or_insert_with(|| {
            let device_id = self
                .local_meta
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .device_id
                .clone();
            LiveMirrorCache {
                root: root.to_path_buf(),
                device_id,
                entries: HashMap::new(),
                local_meta_fp: 0,
                cleaned_up: true,
            }
        });
        if cache.root != root {
            cache.root = root.to_path_buf();
            cache.entries.clear();
            cache.local_meta_fp = 0;
        }
        let device_id = cache.device_id.clone();
        let mut ops: Vec<DirtyOp> = Vec::new();
        let mut seen_keys: BTreeSet<String> = BTreeSet::new();

        // Vocab + profiles.
        for (lang, profile) in &data.profiles {
            for (map_key, entry) in &profile.vocab {
                let default_key = format!("vocab:{lang}:{map_key}");
                let target_key = cache
                    .entries
                    .get(&default_key)
                    .and_then(|b| b.on_disk_key.clone())
                    .unwrap_or_else(|| default_key.clone());
                let fp = hash_word_entry(map_key, entry);
                seen_keys.insert(default_key.clone());
                let unchanged = cache
                    .entries
                    .get(&default_key)
                    .is_some_and(|b| b.kind == "vocab" && b.fingerprint == fp);
                if unchanged {
                    continue;
                }
                let mut causal = cache
                    .entries
                    .get(&default_key)
                    .map(|b| b.causal.clone())
                    .unwrap_or_default();
                bump_causal(&mut causal, &device_id, millis);
                let payload = vocab_export_payload(map_key, entry);
                ops.push(DirtyOp::Upsert {
                    key: target_key.clone(),
                    kind: "vocab".to_string(),
                    payload,
                    causal: causal.clone(),
                    millis,
                    device_id: device_id.clone(),
                });
                cache.entries.insert(
                    default_key,
                    BaselineRecord {
                        kind: "vocab".to_string(),
                        fingerprint: fp,
                        causal,
                        raw_text: None,
                        on_disk_key: (target_key != format!("vocab:{lang}:{map_key}"))
                            .then_some(target_key),
                    },
                );
            }
            let pkey = format!("profile:{lang}");
            let pfp = hash_profile(profile, &data.prefs.dictionary_url, &data.prefs.dictionary_mode);
            seen_keys.insert(pkey.clone());
            if !cache
                .entries
                .get(&pkey)
                .is_some_and(|b| b.kind == "profile" && b.fingerprint == pfp)
            {
                let mut causal = cache
                    .entries
                    .get(&pkey)
                    .map(|b| b.causal.clone())
                    .unwrap_or_default();
                bump_causal(&mut causal, &device_id, millis);
                let payload = profile_export_payload(
                    profile,
                    &data.prefs.dictionary_url,
                    &data.prefs.dictionary_mode,
                );
                ops.push(DirtyOp::Upsert {
                    key: pkey.clone(),
                    kind: "profile".to_string(),
                    payload,
                    causal: causal.clone(),
                    millis,
                    device_id: device_id.clone(),
                });
                cache.entries.insert(
                    pkey,
                    BaselineRecord {
                        kind: "profile".to_string(),
                        fingerprint: pfp,
                        causal,
                        raw_text: None,
                        on_disk_key: None,
                    },
                );
            }
            for book_id in &profile.hidden_built_in_books {
                let hkey = format!("hidden:{book_id}");
                seen_keys.insert(hkey.clone());
                let hfp = {
                    let mut hh = std::collections::hash_map::DefaultHasher::new();
                    book_id.hash(&mut hh);
                    lang.hash(&mut hh);
                    hh.finish()
                };
                if !cache
                    .entries
                    .get(&hkey)
                    .is_some_and(|b| b.kind == "hidden" && b.fingerprint == hfp)
                {
                    let mut causal = cache
                        .entries
                        .get(&hkey)
                        .map(|b| b.causal.clone())
                        .unwrap_or_default();
                    bump_causal(&mut causal, &device_id, millis);
                    let mut payload = Mapping::new();
                    payload.insert("id".into(), book_id.clone().into());
                    payload.insert("lang".into(), lang.clone().into());
                    payload.insert("hidden".into(), true.into());
                    ops.push(DirtyOp::Upsert {
                        key: hkey.clone(),
                        kind: "hidden".to_string(),
                        payload: Value::Mapping(payload),
                        causal: causal.clone(),
                        millis,
                        device_id: device_id.clone(),
                    });
                    cache.entries.insert(
                        hkey,
                        BaselineRecord {
                            kind: "hidden".to_string(),
                            fingerprint: hfp,
                            causal,
                            raw_text: None,
                            on_disk_key: None,
                        },
                    );
                }
            }
        }

        // Texts and books — hashed purely from struct fields (zero YAML serialization when unchanged!).
        for text in &data.texts {
            let (key, kind) = if text.kind == "book" {
                (format!("book:{}:{}", text.language, text.id), "book")
            } else {
                (format!("text:{}", text.id), "text")
            };
            let fp = hash_text_doc(text);
            seen_keys.insert(key.clone());
            if cache
                .entries
                .get(&key)
                .is_some_and(|b| b.kind == kind && b.fingerprint == fp)
            {
                continue;
            }
            let prev = cache.entries.get(&key);
            let mut causal = prev.map(|b| b.causal.clone()).unwrap_or_default();
            let preserved_raw_text = if !text.pdf_ocr_pages.is_empty() {
                prev.and_then(|b| b.raw_text.clone())
            } else {
                None
            };
            bump_causal(&mut causal, &device_id, millis);
            let payload =
                text_export_payload_preserving(text, preserved_raw_text.as_deref(), None);
            ops.push(DirtyOp::Upsert {
                key: key.clone(),
                kind: kind.to_string(),
                payload,
                causal: causal.clone(),
                millis,
                device_id: device_id.clone(),
            });
            cache.entries.insert(
                key,
                BaselineRecord {
                    kind: kind.to_string(),
                    fingerprint: fp,
                    causal,
                    raw_text: preserved_raw_text,
                    on_disk_key: None,
                },
            );
        }

        // Prefs — only compare cheap pref records.
        let prefs_fp = hash_prefs(&data.prefs);
        let prefs_cache_key = "__prefs_bundle__";
        if !cache
            .entries
            .get(prefs_cache_key)
            .is_some_and(|b| b.fingerprint == prefs_fp)
        {
            for (name, value) in pref_export_records(&data.prefs) {
                let key = format!("pref:{name}");
                let fp = hash_yaml_value_fast(&value);
                seen_keys.insert(key.clone());
                if cache
                    .entries
                    .get(&key)
                    .is_some_and(|b| b.kind == "pref" && b.fingerprint == fp)
                {
                    continue;
                }
                let mut causal = cache
                    .entries
                    .get(&key)
                    .map(|b| b.causal.clone())
                    .unwrap_or_default();
                bump_causal(&mut causal, &device_id, millis);
                ops.push(DirtyOp::Upsert {
                    key: key.clone(),
                    kind: "pref".to_string(),
                    payload: value,
                    causal: causal.clone(),
                    millis,
                    device_id: device_id.clone(),
                });
                cache.entries.insert(
                    key,
                    BaselineRecord {
                        kind: "pref".to_string(),
                        fingerprint: fp,
                        causal,
                        raw_text: None,
                        on_disk_key: None,
                    },
                );
            }
            cache.entries.insert(
                prefs_cache_key.to_string(),
                BaselineRecord {
                    kind: "__bundle__".to_string(),
                    fingerprint: prefs_fp,
                    causal: Mapping::new(),
                    raw_text: None,
                    on_disk_key: None,
                },
            );
        } else {
            for key in cache
                .entries
                .iter()
                .filter(|(_, b)| b.kind == "pref")
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>()
            {
                seen_keys.insert(key);
            }
        }

        // Tombstone deleted deletable records (never touch pref/__bundle__).
        let deletable_kinds = ["profile", "vocab", "text", "book", "hidden"];
        let removed_keys: Vec<String> = cache
            .entries
            .iter()
            .filter(|(k, b)| {
                !seen_keys.contains(*k) && deletable_kinds.contains(&b.kind.as_str())
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in removed_keys {
            if let Some(prev) = cache.entries.remove(&key) {
                let target_key = prev.on_disk_key.unwrap_or_else(|| key.clone());
                ops.push(DirtyOp::Tombstone {
                    key: target_key,
                    kind: prev.kind,
                    causal: prev.causal,
                    millis,
                    device_id: device_id.clone(),
                });
            }
        }

        // Update tiny local overlay metadata if builtin_positions or source_paths changed.
        let new_local_fp = local_meta_overlay_fp(data);
        let local_meta_update = if new_local_fp != cache.local_meta_fp {
            cache.local_meta_fp = new_local_fp;
            let mut meta = self.local_meta.lock().unwrap_or_else(|e| e.into_inner());
            meta.builtin_positions = data.prefs.builtin_positions.clone();
            meta.text_source_paths = data
                .texts
                .iter()
                .filter(|t| !t.source_path.trim().is_empty())
                .map(|t| (t.id.clone(), t.source_path.clone()))
                .collect();
            Some(meta.clone())
        } else {
            None
        };

        (ops, local_meta_update)
    }

    /// Read a persisted book image bytes from native data dir (or live mirror).
    pub fn read_book_image(&self, book_id: &str, img_name: &str) -> Result<Vec<u8>, String> {
        if let Some(native_data_dir) = self.path.parent() {
            if let Some(p) = book_image_path(native_data_dir, book_id, img_name) {
                if p.is_file() {
                    return std::fs::read(&p).map_err(|e| e.to_string());
                }
            }
        }
        if let Some(records_dir) = &self.records_dir {
            let live_data_dir = live_data_dir_from_records_dir(records_dir);
            if let Some(p) = book_image_path(&live_data_dir, book_id, img_name) {
                if p.is_file() {
                    return std::fs::read(&p).map_err(|e| e.to_string());
                }
            }
        }
        Err("Book image not found.".to_string())
    }

    pub fn device_id(&self) -> String {
        self.local_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .device_id
            .clone()
    }

    pub fn clone_for_relocate(&self) -> Self {
        let meta = self
            .local_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Self {
            path: self.path.clone(),
            records_dir: self.records_dir.clone(),
            live_cache: Arc::clone(&self.live_cache),
            writer: self.writer.clone(),
            local_meta: Mutex::new(meta),
        }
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
        let device_id = self.device_id();
        write_book_image_detached(
            native_data_dir,
            self.records_dir.as_deref(),
            &device_id,
            book_id,
            img_name,
            bytes,
        )
    }

    /// Delete stored media images for `book_id` and record tombstones in `media-manifest.yaml`.
    pub fn remove_book_images(&self, book_id: &str) {
        if sanitize_book_asset_id(book_id).is_none() {
            return;
        }
        let device_id = self
            .local_meta
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .device_id
            .clone();
        let mut removed_names: Vec<String> = Vec::new();
        let collect_and_remove = |data_dir: &Path, out: &mut Vec<String>| {
            let dir = data_dir.join("books").join(book_id).join("images");
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for e in entries.flatten() {
                    if let Some(n) = e.file_name().to_str() {
                        if !out.iter().any(|x| x == n) {
                            out.push(n.to_string());
                        }
                    }
                }
            }
            let _ = std::fs::remove_dir_all(&dir);
        };
        if let Some(native_data_dir) = self.path.parent() {
            collect_and_remove(native_data_dir, &mut removed_names);
        }
        if let Some(records_dir) = &self.records_dir {
            let live_dir = live_data_dir_from_records_dir(records_dir);
            collect_and_remove(&live_dir, &mut removed_names);
            let root = live_records_root(records_dir);
            for img_name in &removed_names {
                let _ = update_media_manifest(&root, book_id, img_name, None, &device_id);
            }
        }
    }

    /// Flush writes, copy/merge data into `target_dir`, update the OS relocation
    /// pointer (`WordHunter-data-dir.txt`), and re-target this `Store` live in place.
    #[cfg(not(target_os = "android"))]
    pub fn relocate(&mut self, target_dir: &Path, merge_existing: bool) -> Result<(), String> {
        if !target_dir.is_absolute() {
            return Err("Target data folder must be an absolute path.".to_string());
        }
        self.flush();
        let src_dir = self
            .records_dir
            .as_deref()
            .map(live_data_dir_from_records_dir)
            .or_else(|| self.path.parent().map(Path::to_path_buf))
            .unwrap_or_else(default_production_dir);
        if src_dir == target_dir {
            return Ok(());
        }
        std::fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
        // Reject self-nested target inside src (or vice versa) to prevent infinite copy recursion.
        if let (Ok(src_c), Ok(dst_c)) = (std::fs::canonicalize(&src_dir), std::fs::canonicalize(target_dir)) {
            if dst_c == src_c {
                return Ok(());
            }
            if dst_c.starts_with(&src_c) || src_c.starts_with(&dst_c) {
                return Err("Target folder cannot be nested inside the current data folder (or vice versa).".to_string());
            }
        }
        // Verify target is writable.
        let probe = target_dir.join(format!(".wh-relocate-probe-{}", std::process::id()));
        write_file_atomic(&probe, "ok")?;
        let _ = std::fs::remove_file(&probe);

        if merge_existing {
            for sub in ["records", "books", "argos-packages"] {
                let from = src_dir.join(sub);
                if from.is_dir() {
                    copy_dir_recursive_safe(&from, &target_dir.join(sub))?;
                }
            }
            for fname in ["native-state.yaml", "native-ui-state.json", "ui-state.json", "native-local.yaml"] {
                let from = src_dir.join(fname);
                if from.is_file() {
                    let to = target_dir.join(fname);
                    if !to.exists() {
                        let _ = std::fs::copy(&from, &to);
                    }
                }
            }
        }
        write_custom_data_dir_override(target_dir)?;
        crate::offline_translator::invalidate_packs_cache();
        let new_records = target_dir.join("records").join("v1");
        self.records_dir = Some(new_records);
        self.path = target_dir.join("native-state.yaml");
        *self.live_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    /// Clear all local records, books, and cached baseline (`Wipe all data`).
    pub fn wipe_all_local_data(&mut self) -> Result<(), String> {
        self.flush();
        let ui_path = ui_state_path(&self.path, self.records_dir.as_deref());
        let _ = std::fs::remove_file(&ui_path);
        if let Some(records_dir) = &self.records_dir {
            let root = live_records_root(records_dir);
            let live_dir = live_data_dir_from_records_dir(records_dir);
            let _ = std::fs::remove_dir_all(&root);
            let _ = std::fs::remove_dir_all(live_dir.join("books"));
        }
        if let Some(native_dir) = self.path.parent() {
            let _ = std::fs::remove_dir_all(native_dir.join("books"));
            let _ = std::fs::remove_dir_all(native_dir.join("imports"));
            let _ = std::fs::remove_file(native_dir.join("native-ui-state.json"));
        }
        let _ = std::fs::remove_file(&self.path);
        {
            let mut meta = self.local_meta.lock().unwrap_or_else(|e| e.into_inner());
            meta.builtin_positions.clear();
            meta.text_source_paths.clear();
            let _ = save_local_meta(&meta);
        }
        *self.live_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }
}

fn fnv1a_64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn copy_dir_recursive_safe(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    let entries = std::fs::read_dir(src).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_recursive_safe(&path, &target)?;
        } else if meta.is_file() {
            // Do not clobber a newer existing file (e.g. Syncthing/Dropbox remote).
            if let (Ok(src_m), Ok(dst_m)) = (std::fs::metadata(&path), std::fs::metadata(&target)) {
                if let (Ok(sm), Ok(dm)) = (src_m.modified(), dst_m.modified()) {
                    if dm >= sm {
                        continue;
                    }
                } else {
                    continue;
                }
            }
            std::fs::copy(&path, &target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn update_media_manifest(
    records_root: &Path,
    book_id: &str,
    img_name: &str,
    present: Option<(&str, u64)>,
    device_id: &str,
) -> Result<(), String> {
    let manifest_path = records_root.join("assets").join("media-manifest.yaml");
    let mut root_map: Mapping = std::fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|s| serde_yaml_ng::from_str::<Value>(&s).ok())
        .and_then(|v| match v {
            Value::Mapping(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();
    root_map.insert("schemaVersion".into(), 1i64.into());
    let assets_key = Value::String("assets".to_string());
    let mut assets_map = match root_map.remove(&assets_key) {
        Some(Value::Mapping(m)) => m,
        _ => Mapping::new(),
    };
    let rel = format!("books/{book_id}/images/{img_name}");
    let millis = now_millis().to_string();
    let prev_entry = assets_map
        .get(Value::String(rel.clone()))
        .and_then(Value::as_mapping)
        .cloned();
    // Exact Classic Tauri schema: { hash (FNV-1a 64-bit 16-hex), size, updatedAt, deletedAt, deviceId }.
    let mut entry = Mapping::new();
    entry.insert("updatedAt".into(), millis.clone().into());
    entry.insert("deviceId".into(), device_id.into());
    match present {
        Some((fnv_hash, size)) => {
            entry.insert("hash".into(), fnv_hash.into());
            entry.insert("size".into(), (size as i64).into());
            entry.insert("deletedAt".into(), Value::Null);
        }
        None => {
            let prev_hash = prev_entry
                .as_ref()
                .and_then(|m| m.get(Value::String("hash".to_string())))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let prev_size = prev_entry
                .as_ref()
                .and_then(|m| m.get(Value::String("size".to_string())))
                .and_then(yi64)
                .unwrap_or(0);
            entry.insert("hash".into(), prev_hash.into());
            entry.insert("size".into(), prev_size.into());
            entry.insert("deletedAt".into(), millis.into());
        }
    }
    assets_map.insert(Value::String(rel), Value::Mapping(entry));
    root_map.insert(assets_key, Value::Mapping(assets_map));
    let text = serde_yaml_ng::to_string(&Value::Mapping(root_map)).map_err(|e| e.to_string())?;
    write_file_atomic(&manifest_path, &text)
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ReaderScrollAnchor {
    #[serde(default)]
    pub char_offset: usize,
    #[serde(default)]
    pub word_ordinal: Option<usize>,
    #[serde(default)]
    pub para_idx: usize,
    #[serde(default)]
    pub sub_para_fraction: f32,
    #[serde(default)]
    pub page: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CustomDiscoverSource {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub language: String,
}

#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct PersistedVideoCue {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PersistedUiState {
    #[serde(default)]
    pub active_view: String,
    #[serde(default)]
    pub current_text_id: Option<String>,
    #[serde(default)]
    pub reader_scrolls: BTreeMap<String, ReaderScrollAnchor>,
    #[serde(default)]
    pub reader_scrolls_per_page: BTreeMap<String, f32>,
    #[serde(default)]
    pub pdf_zoom: f64,
    #[serde(default)]
    pub pdf_view_mode: String,
    #[serde(default)]
    pub library_search: String,
    #[serde(default)]
    pub library_level: String,
    #[serde(default)]
    pub library_archive: String,
    #[serde(default)]
    pub library_sort: String,
    #[serde(default)]
    pub library_sort_reverse: bool,
    #[serde(default)]
    pub vocab_query: String,
    #[serde(default)]
    pub vocab_source: String,
    #[serde(default)]
    pub vocab_statuses: Vec<String>,
    #[serde(default)]
    pub discover_query: String,
    #[serde(default)]
    pub discover_source: String,
    #[serde(default)]
    pub custom_discover_sources: Vec<CustomDiscoverSource>,
    #[serde(default)]
    pub discover_sort: String,
    #[serde(default)]
    pub discover_level: String,
    #[serde(default)]
    pub ai_explained_words: Vec<String>,
    #[serde(default)]
    pub ai_explanation_cache: BTreeMap<String, String>,
    #[serde(default = "default_pocket_sheet_frac")]
    pub pocket_sheet_height_frac: f32,
    #[serde(default)]
    pub library_sidebar_width: Option<f32>,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub topbar_collapsed: bool,
    #[serde(default)]
    pub smooth_animations: Option<bool>,
    #[serde(default)]
    pub ui_antialiasing: Option<bool>,
    #[serde(default)]
    pub text_smoothing: String,
    #[serde(default)]
    pub library_categories: Vec<String>,
    #[serde(default)]
    pub library_book_categories: BTreeMap<String, String>,
    #[serde(default)]
    pub library_group_by_category: bool,
    #[serde(default)]
    pub library_category_filter: String,
    #[serde(default)]
    pub library_collapsed_categories: Vec<String>,
    #[serde(default)]
    pub video_cues: BTreeMap<String, Vec<PersistedVideoCue>>,
    #[serde(default)]
    pub video_positions: BTreeMap<String, f64>,
    #[serde(default)]
    pub video_player_collapsed: bool,
    #[serde(default)]
    pub reader_header_collapsed: bool,
}

pub const UNCATEGORIZED_FILTER: &str = "__uncategorized__";

impl PersistedUiState {
    pub fn animations_enabled(&self) -> bool {
        self.smooth_animations.unwrap_or(true)
    }

    pub fn ui_antialiasing_enabled(&self) -> bool {
        self.ui_antialiasing.unwrap_or(true)
    }

    pub fn text_smoothing_mode(&self) -> &'static str {
        match self.text_smoothing.trim().to_ascii_lowercase().as_str() {
            "soft" => "soft",
            "sharp" => "sharp",
            _ => "smooth",
        }
    }

    pub fn add_library_category(&mut self, raw_name: &str) -> Result<String, &'static str> {
        let trimmed = raw_name.trim();
        if trimmed.is_empty() || trimmed == UNCATEGORIZED_FILTER {
            return Err("empty");
        }
        let lower = trimmed.to_lowercase();
        if self
            .library_categories
            .iter()
            .any(|c| c.to_lowercase() == lower)
        {
            return Err("duplicate");
        }
        if self.library_categories.is_empty() {
            self.library_group_by_category = true;
        }
        let name = trimmed.to_string();
        self.library_categories.push(name.clone());
        Ok(name)
    }

    pub fn rename_library_category(
        &mut self,
        old_name: &str,
        new_raw: &str,
    ) -> Result<String, &'static str> {
        let trimmed = new_raw.trim();
        if trimmed.is_empty() || trimmed == UNCATEGORIZED_FILTER {
            return Err("empty");
        }
        let Some(idx) = self.library_categories.iter().position(|c| c == old_name) else {
            return Err("missing");
        };
        let lower = trimmed.to_lowercase();
        if self
            .library_categories
            .iter()
            .enumerate()
            .any(|(i, c)| i != idx && c.to_lowercase() == lower)
        {
            return Err("duplicate");
        }
        let new_name = trimmed.to_string();
        self.library_categories[idx] = new_name.clone();
        for v in self.library_book_categories.values_mut() {
            if v == old_name {
                *v = new_name.clone();
            }
        }
        if self.library_category_filter == old_name {
            self.library_category_filter = new_name.clone();
        }
        for c in &mut self.library_collapsed_categories {
            if c == old_name {
                *c = new_name.clone();
            }
        }
        Ok(new_name)
    }

    pub fn delete_library_category(&mut self, name: &str) -> bool {
        let before = self.library_categories.len();
        self.library_categories.retain(|c| c != name);
        if self.library_categories.len() == before {
            return false;
        }
        self.library_book_categories.retain(|_, v| v != name);
        if self.library_category_filter == name {
            self.library_category_filter.clear();
        }
        self.library_collapsed_categories.retain(|c| c != name);
        true
    }

    pub fn move_library_category(&mut self, name: &str, delta: isize) -> bool {
        let Some(idx) = self.library_categories.iter().position(|c| c == name) else {
            return false;
        };
        let target = idx as isize + delta;
        if target < 0 || target as usize >= self.library_categories.len() {
            return false;
        }
        let target = target as usize;
        if target == idx {
            return false;
        }
        self.library_categories.swap(idx, target);
        true
    }

    pub fn set_book_category(&mut self, book_id: &str, category: Option<&str>) {
        if let Some(cat) = category {
            let trimmed = cat.trim();
            if !trimmed.is_empty() {
                let lower = trimmed.to_lowercase();
                if let Some(canonical) = self
                    .library_categories
                    .iter()
                    .find(|c| c.to_lowercase() == lower)
                    .cloned()
                {
                    self.library_book_categories
                        .insert(book_id.to_string(), canonical);
                    return;
                }
            }
        }
        self.library_book_categories.remove(book_id);
    }

    pub fn book_category(&self, book_id: &str) -> Option<&str> {
        let cat = self.library_book_categories.get(book_id)?;
        self.library_categories
            .iter()
            .any(|c| c == cat)
            .then_some(cat.as_str())
    }

    pub fn is_category_collapsed(&self, key: &str) -> bool {
        self.library_collapsed_categories.iter().any(|c| c == key)
    }

    pub fn toggle_category_collapsed(&mut self, key: &str) {
        if let Some(pos) = self
            .library_collapsed_categories
            .iter()
            .position(|c| c == key)
        {
            self.library_collapsed_categories.remove(pos);
        } else {
            self.library_collapsed_categories.push(key.to_string());
        }
    }
}

fn default_pocket_sheet_frac() -> f32 {
    0.44
}

fn ui_state_path(store_path: &Path, records_dir: Option<&Path>) -> PathBuf {
    let base = records_dir
        .map(live_data_dir_from_records_dir)
        .or_else(|| store_path.parent().map(Path::to_path_buf))
        .unwrap_or_else(default_production_dir);
    base.join("native-ui-state.json")
}

impl Store {
    pub fn ui_state_file_path(&self) -> PathBuf {
        ui_state_path(&self.path, self.records_dir.as_deref())
    }

    pub fn save_ui_state_to_path(path: &Path, state: &PersistedUiState) {
        if let Ok(text) = serde_json::to_string(state) {
            let _ = write_bytes_atomic_inner(path, text.as_bytes(), false);
        }
    }

    pub fn load_ui_state(&self) -> PersistedUiState {
        let path = ui_state_path(&self.path, self.records_dir.as_deref());
        let mut state = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<PersistedUiState>(&s).ok())
            .unwrap_or_default();
        if state.pocket_sheet_height_frac < 0.05 {
            state.pocket_sheet_height_frac = default_pocket_sheet_frac();
        }
        state
    }

    pub fn save_ui_state(&self, state: &PersistedUiState) {
        let path = ui_state_path(&self.path, self.records_dir.as_deref());
        Self::save_ui_state_to_path(&path, state);
        #[cfg(target_os = "android")]
        crate::android_jni::update_pause_ui_snapshot(self, state);
    }
}

trait StoreExtPlaceholder {}
#[allow(dead_code)]
fn _unused_store_placeholder() {
    let _ = std::marker::PhantomData::<()>;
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
    // Honor Tauri's optional `<config_dir>/WordHunter-data-dir.txt` relocation file.
    if let Some(relocated) = read_tauri_relocated_data_dir() {
        return relocated;
    }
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
    // Both Linux and macOS match src-tauri/src/paths.rs ($XDG_DATA_HOME or ~/.local/share).
    #[cfg(unix)]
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
    std::env::temp_dir().join(APP_NAME)
}

fn read_tauri_relocated_data_dir() -> Option<PathBuf> {
    let config_dir = {
        #[cfg(windows)]
        {
            std::env::var("APPDATA").ok().filter(|v| !v.trim().is_empty()).map(PathBuf::from)
        }
        #[cfg(target_os = "macos")]
        {
            // Match src-tauri/src/paths.rs:72-84 (~/.config/WordHunter-data-dir.txt).
            std::env::var("HOME")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            std::env::var("XDG_CONFIG_HOME")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var("HOME")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                        .map(|h| PathBuf::from(h).join(".config"))
                })
        }
    }?;
    let pointer = config_dir.join("WordHunter-data-dir.txt");
    let raw = std::fs::read_to_string(pointer).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = PathBuf::from(trimmed);
    (candidate.is_absolute() && candidate.exists()).then_some(candidate)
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
    if ANDROID_DATA_PATH.get().is_some() {
        return None;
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

/// Crash-safe atomic replace: write to a unique temp file with `0o600` on
/// Unix, `sync_all()`, and back up the previous target before any fallback
/// remove+rename so a mid-replace failure can never lose user data.
fn write_file_atomic(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{seq}.tmp", std::process::id()));
    let tmp_path = PathBuf::from(tmp_os);

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp_path)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("write {}: {e}", tmp_path.display()));
    }

    if std::fs::rename(&tmp_path, path).is_ok() {
        return Ok(());
    }
    // Windows fallback when destination is locked/refuses overwrite: keep a
    // sibling rescue copy until rename succeeds so data is never lost.
    let mut rescue_os = path.as_os_str().to_os_string();
    rescue_os.push(format!(".{}.{seq}.rescue", std::process::id()));
    let rescue_path = PathBuf::from(rescue_os);
    let backed_up = path.exists() && std::fs::rename(path, &rescue_path).is_ok();
    match std::fs::rename(&tmp_path, path) {
        Ok(()) => {
            if backed_up {
                let _ = std::fs::remove_file(&rescue_path);
            }
            Ok(())
        }
        Err(e) => {
            if backed_up {
                let _ = std::fs::rename(&rescue_path, path);
            }
            let _ = std::fs::remove_file(&tmp_path);
            Err(format!("rename {} -> {}: {e}", tmp_path.display(), path.display()))
        }
    }
}

fn read_yaml_bounded(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_YAML_BYTES {
        return Err(format!(
            "YAML file {} exceeds {} MiB limit",
            path.display(),
            MAX_YAML_BYTES / (1024 * 1024)
        ));
    }
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

pub fn data_file_path() -> PathBuf {
    if let Some(p) = ANDROID_DATA_PATH.get() {
        return p.clone();
    }
    if let Ok(v) = std::env::var("WORDHUNTER_NATIVE_DATA") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    default_production_dir().join("native-state.yaml")
}

// Fast structural fingerprints (zero YAML serialization for unchanged records).
fn hash_word_entry(map_key: &str, entry: &WordEntry) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    map_key.hash(&mut h);
    entry.word.hash(&mut h);
    entry.status.as_str().hash(&mut h);
    entry.translation.hash(&mut h);
    entry.note.hash(&mut h);
    entry.example.hash(&mut h);
    entry.extra_examples.hash(&mut h);
    entry.context.hash(&mut h);
    entry.source_title.hash(&mut h);
    entry.known_at.hash(&mut h);
    entry.status_updated_at.hash(&mut h);
    entry.last_seen_at.hash(&mut h);
    entry.encounter_count.hash(&mut h);
    entry.article.hash(&mut h);
    entry.image_url.len().hash(&mut h);
    if !entry.image_url.is_empty() {
        let b = entry.image_url.as_bytes();
        b[..b.len().min(64)].hash(&mut h);
        b[b.len().saturating_sub(64)..].hash(&mut h);
    }
    entry.translation_source.hash(&mut h);
    entry.translation_language.hash(&mut h);
    entry.translation_auto_rejected.hash(&mut h);
    entry.repetition.hash(&mut h);
    entry.interval.hash(&mut h);
    entry.efactor.to_bits().hash(&mut h);
    entry.stability.to_bits().hash(&mut h);
    entry.difficulty.to_bits().hash(&mut h);
    entry.next_date.hash(&mut h);
    entry.last_reviewed_at.hash(&mut h);
    entry.added_at.hash(&mut h);
    entry.updated_at.hash(&mut h);
    entry.learning_started_at.hash(&mut h);
    entry.srs_algorithm.hash(&mut h);
    h.finish()
}

fn hash_profile(profile: &Profile, _fallback_dict_url: &str, fallback_dict_mode: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    profile.name.hash(&mut h);
    profile.code.hash(&mut h);
    let dict_url = if profile.dictionary_url.is_empty() {
        crate::model::default_dictionary_url(&profile.code)
    } else {
        &profile.dictionary_url
    };
    let dict_mode = if profile.dictionary_mode.is_empty() {
        fallback_dict_mode
    } else {
        &profile.dictionary_mode
    };
    dict_url.hash(&mut h);
    dict_mode.hash(&mut h);
    profile.translation_source_language.hash(&mut h);
    profile.translation_target_language.hash(&mut h);
    profile.youglish_mode.hash(&mut h);
    profile.reviews_by_day.hash(&mut h);
    profile.archived_book_ids.hash(&mut h);
    profile.hidden_built_in_books.hash(&mut h);
    h.finish()
}

fn hash_str_sampled(s: &str, h: &mut std::collections::hash_map::DefaultHasher) {
    let bytes = s.as_bytes();
    bytes.len().hash(h);
    if bytes.len() <= 2048 {
        bytes.hash(h);
    } else {
        bytes[..512].hash(h);
        let mid = bytes.len() / 2;
        bytes[mid - 256..mid + 256].hash(h);
        bytes[bytes.len() - 512..].hash(h);
    }
}

fn hash_text_doc(text: &TextDoc) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.id.hash(&mut h);
    text.title.hash(&mut h);
    text.author.hash(&mut h);
    text.language.hash(&mut h);
    text.level.hash(&mut h);
    text.tags.hash(&mut h);
    hash_str_sampled(&text.cover_url, &mut h);
    text.content.hash(&mut h);
    text.kind.hash(&mut h);
    text.created_at.hash(&mut h);
    text.updated_at.hash(&mut h);
    text.position_chars.hash(&mut h);
    text.source_url.hash(&mut h);
    text.page_url.hash(&mut h);
    text.blurb.hash(&mut h);
    text.gutenberg_id.hash(&mut h);
    text.pdf_ocr_engine.hash(&mut h);
    text.source.hash(&mut h);
    text.text_url.hash(&mut h);
    text.experimental.hash(&mut h);
    text.pdf_ocr_pages.len().hash(&mut h);
    for p in &text.pdf_ocr_pages {
        p.image_name.hash(&mut h);
        p.corrected_text.hash(&mut h);
        p.bounds_version.hash(&mut h);
        p.text.hash(&mut h);
        p.words.len().hash(&mut h);
        for w in &p.words {
            w.text.hash(&mut h);
            w.x.to_bits().hash(&mut h);
            w.y.to_bits().hash(&mut h);
            w.width.to_bits().hash(&mut h);
            w.height.to_bits().hash(&mut h);
        }
        p.lines.len().hash(&mut h);
    }
    h.finish()
}

fn hash_prefs(prefs: &crate::model::Prefs) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    prefs.theme.hash(&mut h);
    prefs.locale.hash(&mut h);
    prefs.learning_language.hash(&mut h);
    prefs.reader_font_size.to_bits().hash(&mut h);
    prefs.srs_algorithm.hash(&mut h);
    prefs.auto_add_learning_only.hash(&mut h);
    prefs.hide_known_ignored.hash(&mut h);
    prefs.highlight_new.hash(&mut h);
    prefs.highlight_tokens.hash(&mut h);
    prefs.reader_underline_style.hash(&mut h);
    prefs.reader_underline_offset.to_bits().hash(&mut h);
    prefs.glass_opacity.to_bits().hash(&mut h);
    prefs.glass_window_opacity.to_bits().hash(&mut h);
    prefs.glass_backdrop.hash(&mut h);
    prefs.pdf_highlight_thickness.hash(&mut h);
    prefs.auto_learn_on_click.hash(&mut h);
    prefs.tts_word_highlight.hash(&mut h);
    prefs.tts_word_highlight_default_version.hash(&mut h);
    prefs.removal_behavior.hash(&mut h);
    prefs.review_reverse.hash(&mut h);
    prefs.review_graph_type.hash(&mut h);
    prefs.review_upcoming_visible.hash(&mut h);
    prefs.translation_source_language.hash(&mut h);
    prefs.translation_target_language.hash(&mut h);
    prefs.ai_explanation_effort.hash(&mut h);
    prefs.word_detection_algorithm.hash(&mut h);
    prefs.ui_scale.to_bits().hash(&mut h);
    prefs.last_read_text_ids.hash(&mut h);
    prefs.graph_range.hash(&mut h);
    prefs.dictionary_url.hash(&mut h);
    prefs.ai_explanations_enabled.hash(&mut h);
    prefs.ai_endpoint.hash(&mut h);
    prefs.ai_model.hash(&mut h);
    prefs.ai_api_key.hash(&mut h);
    prefs.ai_profiles.hash(&mut h);
    prefs.ai_active_profile_id.hash(&mut h);
    prefs.ai_explanation_styles.hash(&mut h);
    prefs.ai_active_style_id.hash(&mut h);
    prefs.translation_provider.hash(&mut h);
    prefs.deepl_api_key.hash(&mut h);
    prefs.lmstudio_endpoint.hash(&mut h);
    prefs.lmstudio_model.hash(&mut h);
    prefs.auto_translate_words.hash(&mut h);
    prefs.anki_export_statuses.hash(&mut h);
    prefs.reader_font_family.hash(&mut h);
    prefs.language_onboarding_done.hash(&mut h);
    prefs.status_sounds_enabled.hash(&mut h);
    prefs.disable_update_check.hash(&mut h);
    prefs.skipped_version.hash(&mut h);
    prefs.privacy_choice_made.hash(&mut h);
    prefs.status_sound_volume.to_bits().hash(&mut h);
    prefs.in_text_review_completed_guesses.hash(&mut h);
    prefs.in_text_review.hash(&mut h);
    prefs.card_stats_mode.hash(&mut h);
    prefs.show_card_stats.hash(&mut h);
    prefs.show_covers.hash(&mut h);
    prefs.ai_explanation_auto_trigger.hash(&mut h);
    prefs.reader_line_height.hash(&mut h);
    prefs.reader_text_align.hash(&mut h);
    prefs.reader_max_width.hash(&mut h);
    prefs.reader_focus_mode.hash(&mut h);
    prefs.reader_word_panel_visible.hash(&mut h);
    prefs.reader_sidebar_width.hash(&mut h);
    prefs.library_sidebar_width.hash(&mut h);
    prefs.touch_controls.hash(&mut h);
    prefs.dynamic_learning_colors.hash(&mut h);
    prefs.learning_colors.hash(&mut h);
    prefs.color_new.hash(&mut h);
    prefs.color_learning.hash(&mut h);
    prefs.color_known.hash(&mut h);
    prefs.color_ignored.hash(&mut h);
    prefs.dictionary_mode.hash(&mut h);
    prefs.tts_rate.hash(&mut h);
    prefs.auto_tts_on_word_focus.hash(&mut h);
    prefs.auto_tts_on_flashcard_open.hash(&mut h);
    prefs.use_edge_tts.hash(&mut h);
    prefs.words_per_page.hash(&mut h);
    prefs.offline_translator.hash(&mut h);
    prefs.argos_as_dict.hash(&mut h);
    prefs.reader_continuous_scroll.hash(&mut h);
    prefs.offline_only.hash(&mut h);
    prefs.youglish_mode.hash(&mut h);
    prefs.flashcard_swipe_mode.hash(&mut h);
    prefs.tts_engine.hash(&mut h);
    prefs.tts_voice_overrides.hash(&mut h);
    prefs.tts_piper_path.hash(&mut h);
    prefs.tts_piper_model_path.hash(&mut h);
    prefs.tts_custom_endpoint.hash(&mut h);
    prefs.tts_custom_api_key.hash(&mut h);
    prefs.tts_custom_model.hash(&mut h);
    prefs.tts_custom_voice.hash(&mut h);
    prefs.ocr_model_tier.hash(&mut h);
    prefs.ocr_quality.hash(&mut h);
    prefs.ocr_device.hash(&mut h);
    prefs.ocr_angle.hash(&mut h);
    prefs.ocr_layout.hash(&mut h);
    prefs.ocr_engine.hash(&mut h);
    prefs.ocr_auto_download.hash(&mut h);
    if let Some(cache) = &prefs.ai_explanation_models_cache {
        hash_yaml_value_fast(cache).hash(&mut h);
    }
    prefs.reader_bookmarks.len().hash(&mut h);
    for (tid, bms) in &prefs.reader_bookmarks {
        tid.hash(&mut h);
        for bm in bms {
            bm.id.hash(&mut h);
            bm.label.hash(&mut h);
            bm.color.hash(&mut h);
            bm.offset.hash(&mut h);
            bm.word_index.hash(&mut h);
            bm.page.hash(&mut h);
            bm.scroll_top.hash(&mut h);
            bm.anchor_word.hash(&mut h);
            bm.anchor_before.hash(&mut h);
            bm.anchor_after.hash(&mut h);
            bm.word_algorithm.hash(&mut h);
        }
    }
    for item in &prefs.selected_word_panel_items {
        item.id.hash(&mut h);
        item.visible.hash(&mut h);
    }
    h.finish()
}

fn hash_yaml_value_fast(v: &Value) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Ok(s) = serde_yaml_ng::to_string(v) {
        s.hash(&mut h);
    }
    h.finish()
}

fn local_meta_overlay_fp(data: &AppData) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.prefs.builtin_positions.hash(&mut h);
    for t in &data.texts {
        if !t.source_path.trim().is_empty() {
            t.id.hash(&mut h);
            t.source_path.hash(&mut h);
        }
    }
    h.finish()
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

/// One parsed production record (envelope unwrapped; tombstones retained until dedupe).
struct ParsedRecord {
    key: String,
    kind: String,
    data: Value,
    updated_ms: u128,
    causal: Mapping,
    deleted: bool,
    alias_stub: bool,
    raw_text: Option<String>,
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
    parse_records_dir_full(dir, false, EXPORT_DEVICE_ID).map(|(data, report, _)| (data, report))
}

/// ZIP transfer import core: like [`import_production`] but incoming
/// device-secret pref records (`pref:*apikey`) are dropped, mirroring
/// production transfer restore. Live/directory imports keep them.
fn import_production_zip_tree(dir: &Path) -> Result<(AppData, ImportReport), String> {
    parse_records_dir_full(dir, true, EXPORT_DEVICE_ID).map(|(data, report, _)| (data, report))
}

#[allow(dead_code)]
pub fn load_records_dir(dir: &Path) -> Result<AppData, String> {
    parse_records_dir_full(dir, false, EXPORT_DEVICE_ID).map(|(data, _report, _)| data)
}

/// Shared parsing core returning `(AppData, ImportReport, LiveMirrorCache)`.
fn parse_records_dir_full(
    dir: &Path,
    drop_device_secrets: bool,
    device_id: &str,
) -> Result<(AppData, ImportReport, LiveMirrorCache), String> {
    let root = resolve_records_root(dir)?;
    let raw_records = collect_records(&root);
    let saw_any_record_or_tombstone = !raw_records.is_empty();
    let mut records: BTreeMap<String, ParsedRecord> = raw_records
        .into_iter()
        .filter(|(_, r)| !r.deleted && !r.alias_stub)
        .collect();
    if drop_device_secrets {
        records.retain(|_, record| !is_device_secret_pref(record));
    }

    let mut data = AppData::default();
    let mut baseline = LiveMirrorCache {
        root: root.clone(),
        device_id: device_id.to_string(),
        entries: HashMap::new(),
        local_meta_fp: 0,
        cleaned_up: true,
    };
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
            let tsl = ystr(prefs, "translationSourceLanguage");
            let ttl = ystr(prefs, "translationTargetLanguage");
            let ygm = ystr(prefs, "youglishMode");
            let durl = ystr(prefs, "dictionaryUrl");
            let dmode = ystr(prefs, "dictionaryMode");
            profile.translation_source_language = tsl.clone();
            profile.translation_target_language = ttl;
            profile.youglish_mode = ygm;
            profile.dictionary_url = durl.clone();
            profile.dictionary_mode = dmode.clone();
            profile_prefs.insert(lang.to_string(), (tsl, durl, dmode));
        }
        baseline.entries.insert(
            record.key.clone(),
            BaselineRecord {
                kind: "profile".to_string(),
                fingerprint: hash_profile(&profile, "", ""),
                causal: record.causal.clone(),
                raw_text: None,
                on_disk_key: None,
            },
        );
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
        let default_key = format!("vocab:{lang}:{map_key}");
        let profile = data
            .profiles
            .entry(lang.to_string())
            .or_insert_with(|| Profile::new(lang, lang));
        let take_record = match profile.vocab.get(&map_key) {
            Some(existing)
                if !existing.updated_at.is_empty()
                    && !entry.updated_at.is_empty()
                    && entry.updated_at.as_str() < existing.updated_at.as_str() =>
            {
                false
            }
            _ => true,
        };
        if take_record {
            baseline.entries.insert(
                default_key.clone(),
                BaselineRecord {
                    kind: "vocab".to_string(),
                    fingerprint: hash_word_entry(&map_key, &entry),
                    causal: record.causal.clone(),
                    raw_text: None,
                    on_disk_key: (record.key != default_key).then_some(record.key.clone()),
                },
            );
            profile.vocab.insert(map_key, entry);
        }
    }

    // Texts and books become TextDocs keyed by (kind, language, id) for books so
    // same-ID books in different languages never overwrite each other.
    let mut texts: BTreeMap<(String, String, String), (u128, TextDoc, BaselineRecord, String)> =
        BTreeMap::new();
    for record in records
        .values()
        .filter(|r| r.kind == "text" || r.kind == "book")
    {
        let Some(doc) = map_text_doc(record) else {
            continue;
        };
        let dedupe_lang = if doc.kind == "book" {
            doc.language.clone()
        } else {
            String::new()
        };
        let fp = hash_text_doc(&doc);
        let b_entry = BaselineRecord {
            kind: record.kind.clone(),
            fingerprint: fp,
            causal: record.causal.clone(),
            raw_text: record.raw_text.clone(),
            on_disk_key: None,
        };
        let slot = texts.entry((doc.kind.clone(), dedupe_lang, doc.id.clone()));
        match slot {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert((record.updated_ms, doc, b_entry, record.key.clone()));
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                if record.updated_ms >= slot.get().0 {
                    slot.insert((record.updated_ms, doc, b_entry, record.key.clone()));
                }
            }
        }
    }
    let mut text_docs: Vec<TextDoc> = Vec::with_capacity(texts.len());
    for (_, doc, b_entry, rec_key) in texts.into_values() {
        let canonical_key = if doc.kind == "book" {
            format!("book:{}:{}", doc.language, doc.id)
        } else {
            format!("text:{}", doc.id)
        };
        let _ = rec_key;
        baseline.entries.insert(canonical_key, b_entry);
        text_docs.push(doc);
    }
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
    let mut tts_engine_from_pref = false;
    for record in records.values().filter(|r| r.kind == "hidden") {
        if let Some(rest) = record.key.strip_prefix("hidden:") {
            let (target_lang, book_id) = if let Some((lang, bid)) = rest.split_once(':') {
                (lang.to_string(), bid.to_string())
            } else if !rest.is_empty() {
                // Tauri writes `hidden:<book_id>` without language prefix.
                let tl = crate::starter_books::find(rest)
                    .map(|m| m.lang.clone())
                    .unwrap_or_else(|| data.current_lang());
                (tl, rest.to_string())
            } else {
                continue;
            };
            if !target_lang.is_empty() && !book_id.is_empty() {
                let profile = data
                    .profiles
                    .entry(target_lang.clone())
                    .or_insert_with(|| Profile::new(&target_lang, &target_lang));
                if !profile.hidden_built_in_books.iter().any(|x| x == &book_id) {
                    profile.hidden_built_in_books.push(book_id.clone());
                }
                let mut hh = std::collections::hash_map::DefaultHasher::new();
                book_id.hash(&mut hh);
                target_lang.hash(&mut hh);
                baseline.entries.insert(
                    format!("hidden:{book_id}"),
                    BaselineRecord {
                        kind: "hidden".to_string(),
                        fingerprint: hh.finish(),
                        causal: record.causal.clone(),
                        raw_text: None,
                        on_disk_key: (record.key != format!("hidden:{book_id}"))
                            .then(|| record.key.clone()),
                    },
                );
            }
        }
    }

    for record in records.values().filter(|r| r.kind == "pref") {
        let Some(name) = record.key.strip_prefix("pref:") else {
            continue;
        };
        baseline.entries.insert(
            record.key.clone(),
            BaselineRecord {
                kind: "pref".to_string(),
                fingerprint: hash_yaml_value_fast(&record.data),
                causal: record.causal.clone(),
                raw_text: None,
                on_disk_key: None,
            },
        );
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
            "readerFontSize" => match yf64(value).filter(|n| n.is_finite() && *n > 0.0) {
                Some(n) => {
                    data.prefs.reader_font_size = (n as f32).clamp(12.0, 32.0);
                    true
                }
                None => false,
            },
            "readerContinuousScroll" => match ybool(value) {
                Some(b) => {
                    data.prefs.reader_continuous_scroll = b;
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
            "statusSoundVolume" => match yf64(value).filter(|n| n.is_finite()) {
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
            "readerUnderlineStyle" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.reader_underline_style =
                        crate::model::normalize_reader_underline_style(&s).to_string();
                    true
                }
                None => false,
            },
            "readerUnderlineOffset" => match yf64(value) {
                Some(v) if v.is_finite() => {
                    data.prefs.reader_underline_offset =
                        crate::model::clamp_reader_underline_offset(v as f32);
                    true
                }
                _ => false,
            },
            "glassOpacity" => match yf64(value) {
                Some(v) if v.is_finite() => {
                    data.prefs.glass_opacity = (v as f32).clamp(0.25, 0.90);
                    true
                }
                _ => false,
            },
            "glassWindowOpacity" => match yf64(value) {
                Some(v) if v.is_finite() => {
                    data.prefs.glass_window_opacity = (v as f32).clamp(0.20, 1.0);
                    true
                }
                _ => false,
            },
            "glassBackdrop" => match nonempty_str(value) {
                Some(s) => {
                    data.prefs.glass_backdrop =
                        crate::model::normalize_glass_backdrop(&s).to_string();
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
            "aiExplanationProfiles" => match value {
                Value::Sequence(seq) => {
                    let mut profiles = Vec::new();
                    let mut seen_ids = std::collections::HashSet::new();
                    for item in seq {
                        let Some(map) = item.as_mapping() else {
                            continue;
                        };
                        let get_str = |key: &str| {
                            map.get(Value::from(key))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                                .unwrap_or_default()
                        };
                        let id = get_str("id").trim().to_string();
                        if id.is_empty() || !seen_ids.insert(id.clone()) {
                            continue;
                        }
                        let endpoint = get_str("endpoint");
                        let raw_name = get_str("name");
                        let name = if raw_name.trim().is_empty() {
                            crate::model::infer_ai_profile_name(&endpoint)
                        } else {
                            raw_name.trim().to_string()
                        };
                        let api_key = if drop_device_secrets {
                            String::new()
                        } else {
                            let k = get_str("apiKey");
                            if k.is_empty() {
                                get_str("api_key")
                            } else {
                                k
                            }
                        };
                        let effort = match map.get(Value::from("effort")).and_then(|v| v.as_str()) {
                            Some(s) => s.to_string(),
                            None => crate::model::default_ai_explanation_effort(),
                        };
                        profiles.push(crate::model::AiExplanationProfile {
                            id,
                            name,
                            endpoint,
                            model: get_str("model"),
                            api_key,
                            effort,
                        });
                    }
                    data.prefs.ai_profiles = profiles;
                    true
                }
                _ => false,
            },
            "aiActiveProfileId" => match value.as_str() {
                Some(s) => {
                    data.prefs.ai_active_profile_id = s.trim().to_string();
                    true
                }
                None => false,
            },
            "aiExplanationStyles" => match value {
                Value::Sequence(seq) => {
                    let mut styles = Vec::new();
                    let mut seen_ids = std::collections::HashSet::new();
                    for item in seq {
                        let Some(map) = item.as_mapping() else {
                            continue;
                        };
                        let get_str = |key: &str| {
                            map.get(Value::from(key))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                                .unwrap_or_default()
                        };
                        let id = get_str("id").trim().to_string();
                        if id.is_empty() || !seen_ids.insert(id.clone()) {
                            continue;
                        }
                        let builtin = map
                            .get(Value::from("builtin"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or_else(|| {
                                crate::model::BUILTIN_AI_STYLE_IDS.contains(&id.as_str())
                            });
                        styles.push(crate::model::AiExplanationStyle {
                            id,
                            name: get_str("name").trim().to_string(),
                            prompt: get_str("prompt"),
                            builtin,
                        });
                    }
                    data.prefs.ai_explanation_styles = styles;
                    data.prefs.ensure_ai_explanation_styles();
                    true
                }
                _ => false,
            },
            "aiActiveStyleId" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => {
                    data.prefs.ai_active_style_id = s.trim().to_string();
                    true
                }
                _ => false,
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
            "offlineOnly" => match ybool(value) {
                Some(b) => {
                    data.prefs.offline_only = b;
                    true
                }
                None => false,
            },
            "youglishMode" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => {
                    data.prefs.youglish_mode = s.trim().to_string();
                    true
                }
                _ => false,
            },
            "flashcardSwipeMode" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => {
                    data.prefs.flashcard_swipe_mode = s.trim().to_string();
                    true
                }
                _ => false,
            },
            "ttsEngine" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => {
                    data.prefs.tts_engine = s.trim().to_ascii_lowercase();
                    tts_engine_from_pref = true;
                    true
                }
                _ => false,
            },
            "ttsVoiceOverrides" => match value {
                Value::Mapping(m) => {
                    let mut map = BTreeMap::new();
                    for (k, v) in m {
                        if let (Some(ks), Some(vs)) = (k.as_str(), v.as_str()) {
                            let kt = ks.trim().to_lowercase();
                            let vt = vs.trim().to_string();
                            if !kt.is_empty() && !vt.is_empty() {
                                map.insert(kt, vt);
                            }
                        }
                    }
                    data.prefs.tts_voice_overrides = map;
                    true
                }
                _ => false,
            },
            "ttsPiperPath" => match value.as_str() {
                Some(s) => {
                    data.prefs.tts_piper_path = s.to_string();
                    true
                }
                None => false,
            },
            "ttsPiperModelPath" => match value.as_str() {
                Some(s) => {
                    data.prefs.tts_piper_model_path = s.to_string();
                    true
                }
                None => false,
            },
            "ttsCustomEndpoint" => match value.as_str() {
                Some(s) => {
                    data.prefs.tts_custom_endpoint = s.to_string();
                    true
                }
                None => false,
            },
            "ocrModelTier" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => {
                    data.prefs.ocr_model_tier =
                        crate::model::normalize_ocr_model_tier(s).to_string();
                    true
                }
                _ => false,
            },
            "ocrQuality" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => {
                    data.prefs.ocr_quality = crate::model::normalize_ocr_quality(s).to_string();
                    true
                }
                _ => false,
            },
            "ocrDevice" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => {
                    data.prefs.ocr_device = crate::model::normalize_ocr_device(s).to_string();
                    true
                }
                _ => false,
            },
            "ocrAngle" => match ybool(value) {
                Some(b) => {
                    data.prefs.ocr_angle = b;
                    true
                }
                None => false,
            },
            "ocrLayout" => match ybool(value) {
                Some(b) => {
                    data.prefs.ocr_layout = b;
                    true
                }
                None => false,
            },
            "ocrEngine" => match value.as_str() {
                Some(s) if !s.trim().is_empty() => {
                    data.prefs.ocr_engine = crate::model::normalize_ocr_engine(s).to_string();
                    true
                }
                _ => false,
            },
            "ocrAutoDownload" => match ybool(value) {
                Some(b) => {
                    data.prefs.ocr_auto_download = b;
                    true
                }
                None => false,
            },
            "ttsCustomApiKey" => match value.as_str() {
                Some(s) => {
                    data.prefs.tts_custom_api_key = s.to_string();
                    true
                }
                None => false,
            },
            "ttsCustomModel" => match value.as_str() {
                Some(s) => {
                    data.prefs.tts_custom_model = s.to_string();
                    true
                }
                None => false,
            },
            "ttsCustomVoice" => match value.as_str() {
                Some(s) => {
                    data.prefs.tts_custom_voice = s.to_string();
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
    if !tts_engine_from_pref && !data.prefs.use_edge_tts {
        data.prefs.tts_engine = "system".to_string();
    }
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

    // Never trigger one-shot migration again on a records/v1 profile.
    data.prefs.ai_explanations_enabled_migrated = true;

    // Allow valid prefs-only or tombstones-only stores instead of failing and risking overwrite.
    if data.profiles.is_empty() && data.texts.is_empty() && !prefs_applied && !saw_any_record_or_tombstone {
        return Err(format!(
            "no records found in {}: expected a production records/v1 store \
             (profiles/vocab/texts/prefs/hidden/books)",
            root.display()
        ));
    }

    // Recompute profile baseline hashes using resolved fallback dictionary prefs so
    // untouched profiles never dirty on the first save.
    for (lang, profile) in &data.profiles {
        let pkey = format!("profile:{lang}");
        if let Some(b) = baseline.entries.get_mut(&pkey) {
            b.fingerprint =
                hash_profile(profile, &data.prefs.dictionary_url, &data.prefs.dictionary_mode);
        }
    }
    baseline.entries.insert(
        "__prefs_bundle__".to_string(),
        BaselineRecord {
            kind: "__bundle__".to_string(),
            fingerprint: hash_prefs(&data.prefs),
            causal: Mapping::new(),
            raw_text: None,
            on_disk_key: None,
        },
    );

    let report = ImportReport {
        profiles: data.profiles.len(),
        vocab_words: data.profiles.values().map(|p| p.vocab.len()).sum(),
        texts: data.texts.len(),
        prefs_found: prefs_applied,
    };
    Ok((data, report, baseline))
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
/// Import a production ZIP package staging extracted book images until confirmation.
pub fn import_production_zip_staged(
    zip_path: &Path,
) -> Result<(AppData, ImportReport, Option<PathBuf>), String> {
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
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_base = ANDROID_TMP_DIR
        .get()
        .cloned()
        .or_else(|| data_file_path().parent().map(|p| p.join("tmp")))
        .unwrap_or_else(std::env::temp_dir);
    std::fs::create_dir_all(&tmp_base).map_err(|e| e.to_string())?;
    let tmp_root = tmp_base.join(format!(
        "wordhunter-zip-import-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir(&tmp_root).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp_root, std::fs::Permissions::from_mode(0o700));
    }

    match extract_zip(&mut archive, &tmp_root).and_then(|()| import_extracted_production(&tmp_root)) {
        Ok((data, report)) => Ok((data, report, Some(tmp_root))),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp_root);
            Err(e)
        }
    }
}

fn finalize_export_zip(tmp_zip_path: &Path, zip_path: &Path) -> Result<(), String> {
    if std::fs::rename(tmp_zip_path, zip_path).is_ok() {
        return Ok(());
    }
    let mut rescue_os = zip_path.as_os_str().to_os_string();
    rescue_os.push(format!(".{}.rescue", std::process::id()));
    let rescue_path = PathBuf::from(rescue_os);
    let backed_up = zip_path.exists() && std::fs::rename(zip_path, &rescue_path).is_ok();
    match std::fs::rename(tmp_zip_path, zip_path) {
        Ok(()) => {
            if backed_up {
                let _ = std::fs::remove_file(&rescue_path);
            }
            Ok(())
        }
        Err(e) => {
            if backed_up {
                let _ = std::fs::rename(&rescue_path, zip_path);
            }
            let _ = std::fs::remove_file(tmp_zip_path);
            Err(format!("could not finalize export {}: {e}", zip_path.display()))
        }
    }
}

fn export_tmp_zip_path(zip_path: &Path) -> PathBuf {
    static EXPORT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = EXPORT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut tmp_zip_os = zip_path.as_os_str().to_os_string();
    tmp_zip_os.push(format!(".{}.{seq}.tmp", std::process::id()));
    PathBuf::from(tmp_zip_os)
}

/// Commit staged ZIP book images into the active live data directory and clean up staging.
pub fn commit_staged_zip_images_to(staged_root: &Path, dest_data_dir: &Path) {
    copy_imported_book_images(staged_root, dest_data_dir);
    let _ = std::fs::remove_dir_all(staged_root);
}

/// Commit staged ZIP book images into the live app data directory and clean up staging.
pub fn commit_staged_zip_images(staged_root: &Path) {
    if let Some(parent) = data_file_path().parent() {
        copy_imported_book_images(staged_root, parent);
    }
    let _ = std::fs::remove_dir_all(staged_root);
}

#[allow(dead_code)]
pub fn import_production_zip(zip_path: &Path) -> Result<(AppData, ImportReport), String> {
    let (data, report, staged) = import_production_zip_staged(zip_path)?;
    if let Some(dir) = staged {
        commit_staged_zip_images(&dir);
    }
    Ok((data, report))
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
#[derive(Debug, Clone, Default)]
pub struct MergeSummary {
    pub words_added: usize,
    pub words_updated: usize,
    pub books_added: usize,
    pub books_updated: usize,
}

/// Non-destructively merge an imported production dataset into `dest`,
/// preferring newer `updated_at` timestamps and never deleting local words
/// or books absent from `incoming`.
pub fn merge_production_data(dest: &mut AppData, incoming: AppData) -> MergeSummary {
    let mut summary = MergeSummary::default();
    for (lang, inc_profile) in incoming.profiles {
        let dst_profile = dest
            .profiles
            .entry(lang.clone())
            .or_insert_with(|| Profile::new(&lang, &inc_profile.name));
        if dst_profile.name.trim().is_empty() && !inc_profile.name.trim().is_empty() {
            dst_profile.name = inc_profile.name.clone();
        }
        if dst_profile.dictionary_url.trim().is_empty() && !inc_profile.dictionary_url.trim().is_empty() {
            dst_profile.dictionary_url = inc_profile.dictionary_url.clone();
        }
        if dst_profile.dictionary_mode.trim().is_empty() && !inc_profile.dictionary_mode.trim().is_empty() {
            dst_profile.dictionary_mode = inc_profile.dictionary_mode.clone();
        }
        for (day, count) in inc_profile.reviews_by_day {
            let entry = dst_profile.reviews_by_day.entry(day).or_insert(0);
            if count > *entry {
                *entry = count;
            }
        }
        for bid in inc_profile.archived_book_ids {
            if !dst_profile.archived_book_ids.contains(&bid) {
                dst_profile.archived_book_ids.push(bid);
            }
        }
        for bid in inc_profile.hidden_built_in_books {
            if !dst_profile.hidden_built_in_books.contains(&bid) {
                dst_profile.hidden_built_in_books.push(bid);
            }
        }
        for (key, mut inc_word) in inc_profile.vocab {
            if inc_word.context.trim().is_empty() && !inc_word.example.trim().is_empty() {
                inc_word.context = inc_word.example.clone();
            } else if inc_word.example.trim().is_empty() && !inc_word.context.trim().is_empty() {
                inc_word.example = inc_word.context.clone();
            }
            match dst_profile.vocab.get_mut(&key) {
                None => {
                    dst_profile.vocab.insert(key, inc_word);
                    summary.words_added += 1;
                }
                Some(existing) => {
                    // Field-level merge: preserve richer local/incoming fields and take
                    // newer timestamp for status/SRS scheduling (avoids clobbering concurrent edits).
                    let inc_newer =
                        !inc_word.updated_at.is_empty() && inc_word.updated_at > existing.updated_at;
                    let inc_has_more_srs = inc_word.repetition > existing.repetition
                        || (inc_word.repetition == existing.repetition
                            && inc_word.last_reviewed_at > existing.last_reviewed_at);
                    let mut changed = false;
                    if existing.translation.trim().is_empty() && !inc_word.translation.trim().is_empty()
                    {
                        existing.translation = inc_word.translation.clone();
                        existing.translation_source = inc_word.translation_source.clone();
                        existing.translation_language = inc_word.translation_language.clone();
                        changed = true;
                    } else if inc_newer
                        && !inc_word.translation.trim().is_empty()
                        && inc_word.translation != existing.translation
                    {
                        existing.translation = inc_word.translation.clone();
                        existing.translation_source = inc_word.translation_source.clone();
                        existing.translation_language = inc_word.translation_language.clone();
                        changed = true;
                    }
                    if existing.note.trim().is_empty() && !inc_word.note.trim().is_empty() {
                        existing.note = inc_word.note.clone();
                        changed = true;
                    } else if inc_newer && !inc_word.note.trim().is_empty() && inc_word.note != existing.note {
                        existing.note = inc_word.note.clone();
                        changed = true;
                    }
                    if existing.article.trim().is_empty() && !inc_word.article.trim().is_empty() {
                        existing.article = inc_word.article.clone();
                        changed = true;
                    } else if inc_newer
                        && !inc_word.article.trim().is_empty()
                        && inc_word.article != existing.article
                    {
                        existing.article = inc_word.article.clone();
                        changed = true;
                    }
                    if existing.image_url.trim().is_empty() && !inc_word.image_url.trim().is_empty() {
                        existing.image_url = inc_word.image_url.clone();
                        changed = true;
                    }
                    if existing.primary_context().is_empty() && !inc_word.primary_context().is_empty() {
                        existing.set_primary_example(inc_word.primary_context().to_string());
                        changed = true;
                    }
                    // Union extra_examples (deduplicated, max 2 extras / 3 total).
                    let prim = existing.primary_context().to_string();
                    for ex in inc_word
                        .extra_examples
                        .iter()
                        .chain(std::iter::once(&inc_word.example))
                    {
                        let t = ex.trim();
                        if !t.is_empty()
                            && t != prim
                            && !existing.extra_examples.iter().any(|x| x.trim() == t)
                            && existing.extra_examples.len() < 2
                        {
                            existing.extra_examples.push(t.to_string());
                            changed = true;
                        }
                    }
                    if inc_word.encounter_count > existing.encounter_count {
                        existing.encounter_count = inc_word.encounter_count;
                        changed = true;
                    }
                    if inc_word.last_seen_at > existing.last_seen_at {
                        existing.last_seen_at = inc_word.last_seen_at.clone();
                        changed = true;
                    }
                    if inc_newer || inc_has_more_srs {
                        if inc_newer && inc_word.status != existing.status {
                            existing.status = inc_word.status;
                            existing.status_updated_at = inc_word.status_updated_at.clone();
                            if !inc_word.known_at.is_empty() {
                                existing.known_at = inc_word.known_at.clone();
                            }
                            if !inc_word.learning_started_at.is_empty() {
                                existing.learning_started_at = inc_word.learning_started_at.clone();
                            }
                            changed = true;
                        }
                        if inc_has_more_srs {
                            existing.repetition = inc_word.repetition;
                            existing.interval = inc_word.interval;
                            existing.efactor = inc_word.efactor;
                            existing.next_date = inc_word.next_date.clone();
                            existing.stability = inc_word.stability;
                            existing.difficulty = inc_word.difficulty;
                            existing.srs_algorithm = inc_word.srs_algorithm.clone();
                            existing.last_reviewed_at = inc_word.last_reviewed_at.clone();
                            changed = true;
                        }
                        if inc_word.updated_at > existing.updated_at {
                            existing.updated_at = inc_word.updated_at.clone();
                        }
                    }
                    if changed {
                        summary.words_updated += 1;
                    }
                }
            }
        }
    }
    for inc_text in incoming.texts {
        if let Some(existing) = dest.texts.iter_mut().find(|t| {
            t.id == inc_text.id
                && t.kind == inc_text.kind
                && (t.kind != "book" || t.language == inc_text.language)
        }) {
            if !inc_text.updated_at.is_empty() && inc_text.updated_at > existing.updated_at {
                let keep_source_path = if inc_text.source_path.is_empty() {
                    existing.source_path.clone()
                } else {
                    inc_text.source_path.clone()
                };
                *existing = inc_text;
                existing.source_path = keep_source_path;
                summary.books_updated += 1;
            }
        } else {
            dest.texts.push(inc_text);
            summary.books_added += 1;
        }
    }
    for (text_id, inc_bookmarks) in incoming.prefs.reader_bookmarks {
        let list = dest.prefs.reader_bookmarks.entry(text_id).or_default();
        for bm in inc_bookmarks {
            if !list.iter().any(|existing| existing.id == bm.id) {
                list.push(bm);
            }
        }
        list.sort_by_key(|b| (b.offset, b.page));
    }
    for (lang, text_id) in incoming.prefs.last_read_text_ids {
        dest.prefs.last_read_text_ids.entry(lang).or_insert(text_id);
    }
    for (id, pos) in incoming.prefs.builtin_positions {
        let slot = dest.prefs.builtin_positions.entry(id).or_insert(0);
        if pos > *slot {
            *slot = pos;
        }
    }
    summary
}

/// Export a classic-compatible words-only transfer ZIP (`scope: "vocabulary"`),
/// omitting books and images so it can be merged safely across devices.
pub fn export_production_words_zip(zip_path: &Path, data: &AppData) -> Result<usize, String> {
    if let Some(parent) = zip_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }
    let tmp_zip_path = export_tmp_zip_path(zip_path);
    struct ExportTmpGuard(PathBuf, bool);
    impl Drop for ExportTmpGuard {
        fn drop(&mut self) {
            if !self.1 {
                let _ = std::fs::remove_file(&self.0);
            }
        }
    }
    let mut guard = ExportTmpGuard(tmp_zip_path.clone(), false);
    let file = std::fs::File::create(&tmp_zip_path)
        .map_err(|e| format!("could not create export {}: {e}", zip_path.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let mut entries = 0usize;

    let mut manifest = Mapping::new();
    manifest.insert("format".into(), "wordhunter-transfer".into());
    manifest.insert("schemaVersion".into(), 1i64.into());
    manifest.insert("appVersion".into(), env!("CARGO_PKG_VERSION").into());
    manifest.insert("exportedAt".into(), now_millis().to_string().into());
    manifest.insert("scope".into(), "vocabulary".into());
    write_export_zip_yaml(&mut zip, "manifest.yaml", &Value::Mapping(manifest))?;
    entries += 1;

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
        for (map_key, entry) in &profile.vocab {
            let vkey = format!("vocab:{lang}:{map_key}");
            let envelope = export_envelope(
                &vkey,
                "vocab",
                vocab_export_payload(map_key, entry),
                now_millis(),
            );
            write_export_zip_yaml(
                &mut zip,
                &format!("words/{}.yaml", stable_hash_hex(&vkey)),
                &envelope,
            )?;
            entries += 1;
        }
    }

    zip.finish()
        .map_err(|e| format!("could not finish export {}: {e}", zip_path.display()))?;
    finalize_export_zip(&tmp_zip_path, zip_path)?;
    guard.1 = true;
    Ok(entries)
}

/// Write Tauri's `<config_dir>/WordHunter-data-dir.txt` relocation pointer.
pub fn write_custom_data_dir_override(dir: &Path) -> Result<(), String> {
    if !dir.is_absolute() {
        return Err("Data folder path must be absolute.".to_string());
    }
    let config_dir = {
        #[cfg(windows)]
        {
            std::env::var("APPDATA")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
        }
        #[cfg(target_os = "macos")]
        {
            // Match src-tauri/src/paths.rs:72-84 (~/.config/WordHunter-data-dir.txt).
            std::env::var("HOME")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            std::env::var("XDG_CONFIG_HOME")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var("HOME")
                        .ok()
                        .filter(|v| !v.trim().is_empty())
                        .map(|h| PathBuf::from(h).join(".config"))
                })
        }
    }
    .ok_or_else(|| "Could not determine OS configuration directory.".to_string())?;
    std::fs::create_dir_all(&config_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    write_file_atomic(
        &config_dir.join("WordHunter-data-dir.txt"),
        &dir.to_string_lossy(),
    )
    .map_err(|e| e.to_string())
}

pub fn export_production_zip_with_clear_backup(
    zip_path: &Path,
    data: &AppData,
    data_dir: Option<&Path>,
    clear_kind: Option<(&str, Option<&str>)>,
) -> Result<usize, String> {
    export_production_zip_inner(zip_path, data, data_dir, clear_kind)
}

pub fn export_production_zip(
    zip_path: &Path,
    data: &AppData,
    data_dir: Option<&Path>,
) -> Result<usize, String> {
    export_production_zip_inner(zip_path, data, data_dir, None)
}

fn export_production_zip_inner(
    zip_path: &Path,
    data: &AppData,
    data_dir: Option<&Path>,
    clear_kind: Option<(&str, Option<&str>)>,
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
    let tmp_zip_path = export_tmp_zip_path(zip_path);
    struct ExportTmpGuard(PathBuf, bool);
    impl Drop for ExportTmpGuard {
        fn drop(&mut self) {
            if !self.1 {
                let _ = std::fs::remove_file(&self.0);
            }
        }
    }
    let mut guard = ExportTmpGuard(tmp_zip_path.clone(), false);
    let file = std::fs::File::create(&tmp_zip_path)
        .map_err(|e| format!("could not create export {}: {e}", zip_path.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let mut entries = 0usize;

    let mut manifest = Mapping::new();
    manifest.insert("format".into(), "wordhunter-transfer".into());
    manifest.insert("schemaVersion".into(), 1i64.into());
    manifest.insert("appVersion".into(), env!("CARGO_PKG_VERSION").into());
    manifest.insert("exportedAt".into(), now_millis().to_string().into());
    manifest.insert("scope".into(), "all".into());
    if let Some((clear, clear_lang)) = clear_kind {
        let mut cb = Mapping::new();
        cb.insert("purpose".into(), "backup-before-clear".into());
        cb.insert("clear".into(), clear.into());
        if let Some(lang) = clear_lang {
            cb.insert("clearLanguage".into(), lang.into());
        }
        manifest.insert("clearBackup".into(), Value::Mapping(cb));
    }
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
    for (name, mut value) in pref_export_records(&data.prefs) {
        // Production transfer packages never carry device secrets
        // (`is_device_secret`: pref keys ending in "apikey" and per-profile
        // `apiKey` fields inside `aiExplanationProfiles`). The live
        // records mirror below keeps them; only the ZIP strips them.
        if name.to_ascii_lowercase().ends_with("apikey") {
            continue;
        }
        if name == "aiExplanationProfiles" {
            if let Value::Sequence(seq) = &mut value {
                for item in seq.iter_mut() {
                    if let Value::Mapping(map) = item {
                        map.insert("apiKey".into(), String::new().into());
                        map.remove(Value::from("api_key"));
                    }
                }
            }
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

    // Book inline images under <data_dir>/books/<id>/images/ ride
    // along at the same package paths production uses. Pack them before
    // emitting `books/<id>/book.yaml` so `imageName` is only ever emitted
    // when the corresponding image file was actually verified and written
    // into the transfer ZIP.
    let mut packed_images: BTreeSet<(String, String)> = BTreeSet::new();
    if let Some(dir) = data_dir {
        use std::io::Write as _;
        let books_root = dir.join("books");
        if let Ok(book_dirs) = std::fs::read_dir(&books_root) {
            let mut book_dirs: Vec<_> = book_dirs.flatten().collect();
            book_dirs.sort_by_key(|e| e.path());
            for book_entry in book_dirs {
                let Ok(meta) = std::fs::symlink_metadata(book_entry.path()) else {
                    continue;
                };
                if meta.file_type().is_symlink() || !meta.is_dir() {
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
                    let Ok(fmeta) = std::fs::symlink_metadata(file_entry.path()) else {
                        continue;
                    };
                    if fmeta.file_type().is_symlink() || !fmeta.is_file() {
                        continue;
                    }
                    let Some(name) = file_entry.file_name().to_str().map(|s| s.to_string()) else {
                        continue;
                    };
                    let Some(img_path) = book_image_path(dir, &book_id, &name) else {
                        continue;
                    };
                    let Ok(bytes) = std::fs::read(&img_path) else {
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
                    packed_images.insert((book_id.clone(), name));
                    entries += 1;
                }
            }
        }
    }

    // Texts grouped by book id (the TextDoc id) into books/<id>/book.yaml.
    let mut books: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for text in &data.texts {
        let (key, kind) = if text.kind == "book" {
            (format!("book:{}:{}", text.language, text.id), "book")
        } else {
            (format!("text:{}", text.id), "text")
        };
        let envelope = export_envelope(
            &key,
            kind,
            text_export_payload_preserving(text, None, Some(&packed_images)),
            now_millis(),
        );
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
    finalize_export_zip(&tmp_zip_path, zip_path)?;
    guard.1 = true;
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

/// One production envelope (`record_value` output) preserving existing causal map.
fn export_envelope_with_causal(
    key: &str,
    kind: &str,
    data: Value,
    millis: u128,
    device_id: &str,
    causal: Mapping,
) -> Value {
    let mut envelope = Mapping::new();
    envelope.insert("format".into(), 1i64.into());
    envelope.insert("schemaVersion".into(), 2i64.into());
    envelope.insert("key".into(), key.into());
    envelope.insert("kind".into(), kind.into());
    envelope.insert("updatedAt".into(), millis.to_string().into());
    envelope.insert("deletedAt".into(), Value::Null);
    envelope.insert("deviceId".into(), device_id.into());
    envelope.insert("causal".into(), Value::Mapping(causal));
    envelope.insert("data".into(), data);
    Value::Mapping(envelope)
}

fn export_envelope(key: &str, kind: &str, data: Value, millis: u128) -> Value {
    let mut causal = Mapping::new();
    causal.insert(
        EXPORT_DEVICE_ID.into(),
        Value::Number(u64::try_from(millis).unwrap_or(u64::MAX).into()),
    );
    export_envelope_with_causal(key, kind, data, millis, EXPORT_DEVICE_ID, causal)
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

/// Write a book inline image atomically (plus live mirror & `media-manifest.yaml`
/// when `records_dir` is set) without borrowing `&Store` — safe from background threads.
pub(crate) fn write_book_image_detached(
    native_data_dir: &Path,
    records_dir: Option<&Path>,
    device_id: &str,
    book_id: &str,
    img_name: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let Some(dest) = book_image_path(native_data_dir, book_id, img_name) else {
        return Err("Invalid book image path.".to_string());
    };
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_bytes_atomic(&dest, bytes)?;
    let hash_hex = fnv1a_64_hex(bytes);
    if let Some(records_dir) = records_dir {
        let live_data_dir = live_data_dir_from_records_dir(records_dir);
        if live_data_dir != native_data_dir {
            if let Some(mirror_dest) = book_image_path(&live_data_dir, book_id, img_name) {
                write_bytes_atomic(&mirror_dest, bytes)?;
            }
        }
        let _ = update_media_manifest(
            &live_records_root(records_dir),
            book_id,
            img_name,
            Some((&hash_hex, bytes.len() as u64)),
            device_id,
        );
    }
    Ok(dest)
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
    let mut examples: Vec<String> = Vec::new();
    let primary = entry.primary_context();
    if !primary.is_empty() {
        examples.push(primary.to_string());
    }
    for ex in &entry.extra_examples {
        let t = ex.trim();
        if !t.is_empty() && !examples.iter().any(|e| e == t) {
            examples.push(t.to_string());
        }
        if examples.len() >= 3 {
            break;
        }
    }
    if !examples.is_empty() {
        payload.insert("examples".into(), examples.into());
    }
    if !entry.known_at.is_empty() {
        payload.insert("knownAt".into(), entry.known_at.clone().into());
    }
    if !entry.status_updated_at.is_empty() {
        payload.insert("statusUpdatedAt".into(), entry.status_updated_at.clone().into());
    }
    if !entry.last_seen_at.is_empty() {
        payload.insert("lastSeenAt".into(), entry.last_seen_at.clone().into());
    }
    if entry.encounter_count > 0 {
        payload.insert("encounterCount".into(), (entry.encounter_count as i64).into());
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
fn profile_export_payload(profile: &Profile, _dictionary_url: &str, dictionary_mode: &str) -> Value {
    let mut payload = Mapping::new();
    if !profile.name.trim().is_empty() {
        payload.insert("name".into(), profile.name.clone().into());
    }
    let mut preferences = Mapping::new();
    let d_url = if profile.dictionary_url.is_empty() {
        crate::model::default_dictionary_url(&profile.code)
    } else {
        profile.dictionary_url.as_str()
    };
    let d_mode = if profile.dictionary_mode.is_empty() {
        dictionary_mode
    } else {
        profile.dictionary_mode.as_str()
    };
    preferences.insert("dictionaryUrl".into(), d_url.into());
    preferences.insert("dictionaryMode".into(), d_mode.into());
    if !profile.translation_source_language.is_empty() {
        preferences.insert(
            "translationSourceLanguage".into(),
            profile.translation_source_language.clone().into(),
        );
    }
    if !profile.translation_target_language.is_empty() {
        preferences.insert(
            "translationTargetLanguage".into(),
            profile.translation_target_language.clone().into(),
        );
    }
    if !profile.youglish_mode.is_empty() {
        preferences.insert(
            "youglishMode".into(),
            profile.youglish_mode.clone().into(),
        );
    }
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
            "readerUnderlineStyle",
            crate::model::normalize_reader_underline_style(&prefs.reader_underline_style)
                .into(),
        ),
        (
            "readerUnderlineOffset",
            (crate::model::clamp_reader_underline_offset(prefs.reader_underline_offset) as f64)
                .into(),
        ),
        (
            "glassOpacity",
            f64::from(prefs.glass_opacity.clamp(0.25, 0.90)).into(),
        ),
        (
            "glassWindowOpacity",
            f64::from(prefs.glass_window_opacity.clamp(0.20, 1.0)).into(),
        ),
        (
            "glassBackdrop",
            crate::model::normalize_glass_backdrop(&prefs.glass_backdrop).into(),
        ),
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
            "aiExplanationProfiles",
            Value::Sequence(
                prefs
                    .ai_profiles
                    .iter()
                    .map(|p| {
                        let mut m = Mapping::new();
                        m.insert("id".into(), p.id.clone().into());
                        m.insert("name".into(), p.name.clone().into());
                        m.insert("endpoint".into(), p.endpoint.clone().into());
                        m.insert("model".into(), p.model.clone().into());
                        m.insert("apiKey".into(), p.api_key.clone().into());
                        m.insert("effort".into(), p.effort.clone().into());
                        Value::Mapping(m)
                    })
                    .collect(),
            ),
        ),
        (
            "aiActiveProfileId",
            prefs.ai_active_profile_id.clone().into(),
        ),
        (
            "aiExplanationStyles",
            Value::Sequence(
                prefs
                    .ai_explanation_styles
                    .iter()
                    .map(|s| {
                        let mut m = Mapping::new();
                        m.insert("id".into(), s.id.clone().into());
                        m.insert("name".into(), s.name.clone().into());
                        m.insert("prompt".into(), s.prompt.clone().into());
                        m.insert("builtin".into(), s.builtin.into());
                        Value::Mapping(m)
                    })
                    .collect(),
            ),
        ),
        (
            "aiActiveStyleId",
            prefs.ai_active_style_id.clone().into(),
        ),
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
        ("readerContinuousScroll", prefs.reader_continuous_scroll.into()),
        ("offlineTranslator", prefs.offline_translator.into()),
        ("argosAsDict", prefs.argos_as_dict.into()),
        ("offlineOnly", prefs.offline_only.into()),
        ("youglishMode", prefs.youglish_mode.clone().into()),
        ("flashcardSwipeMode", prefs.flashcard_swipe_mode.clone().into()),
        ("ttsEngine", prefs.tts_engine.clone().into()),
        (
            "ttsVoiceOverrides",
            Value::Mapping(
                prefs
                    .tts_voice_overrides
                    .iter()
                    .map(|(k, v)| (Value::String(k.clone()), Value::String(v.clone())))
                    .collect(),
            ),
        ),
        ("ttsPiperPath", prefs.tts_piper_path.clone().into()),
        ("ttsPiperModelPath", prefs.tts_piper_model_path.clone().into()),
        ("ttsCustomEndpoint", prefs.tts_custom_endpoint.clone().into()),
        ("ttsCustomApiKey", prefs.tts_custom_api_key.clone().into()),
        ("ttsCustomModel", prefs.tts_custom_model.clone().into()),
        ("ttsCustomVoice", prefs.tts_custom_voice.clone().into()),
        ("ocrModelTier", prefs.ocr_model_tier.clone().into()),
        ("ocrQuality", prefs.ocr_quality.clone().into()),
        ("ocrDevice", prefs.ocr_device.clone().into()),
        ("ocrAngle", prefs.ocr_angle.into()),
        ("ocrLayout", prefs.ocr_layout.into()),
        ("ocrEngine", prefs.ocr_engine.clone().into()),
        ("ocrAutoDownload", prefs.ocr_auto_download.into()),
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
fn text_export_payload_preserving(
    text: &TextDoc,
    preserved_raw_text: Option<&str>,
    verified_zip_images: Option<&BTreeSet<(String, String)>>,
) -> Value {
    let mut payload = Mapping::new();
    payload.insert("id".into(), text.id.clone().into());
    payload.insert("title".into(), text.title.clone().into());
    payload.insert("author".into(), text.author.clone().into());
    let exported_text = preserved_raw_text.unwrap_or(&text.content);
    payload.insert("text".into(), exported_text.into());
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
                if !page.image_name.is_empty()
                    && verified_zip_images.is_none_or(|packed| {
                        packed.contains(&(text.id.clone(), page.image_name.clone()))
                    })
                {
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
    if !text.source_url.is_empty() {
        payload.insert("sourceUrl".into(), text.source_url.clone().into());
    }
    if !text.page_url.is_empty() {
        payload.insert("pageUrl".into(), text.page_url.clone().into());
    }
    if !text.blurb.is_empty() {
        payload.insert("blurb".into(), text.blurb.clone().into());
    }
    if let Some(gid) = text.gutenberg_id {
        payload.insert("gutenbergId".into(), (gid as i64).into());
    }
    if !text.source.is_empty() {
        payload.insert("source".into(), text.source.clone().into());
    }
    if !text.text_url.is_empty() {
        payload.insert("textUrl".into(), text.text_url.clone().into());
    }
    if text.experimental {
        payload.insert("experimental".into(), true.into());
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

/// Production tombstone envelope preserving causal history.
fn tombstone_envelope_with_causal(
    key: &str,
    kind: &str,
    millis: u128,
    device_id: &str,
    causal: Mapping,
) -> Value {
    let mut envelope = Mapping::new();
    envelope.insert("format".into(), 1i64.into());
    envelope.insert("schemaVersion".into(), 2i64.into());
    envelope.insert("key".into(), key.into());
    envelope.insert("kind".into(), kind.into());
    envelope.insert("updatedAt".into(), millis.to_string().into());
    envelope.insert("deletedAt".into(), millis.to_string().into());
    envelope.insert("deviceId".into(), device_id.into());
    envelope.insert("causal".into(), Value::Mapping(causal));
    envelope.insert("data".into(), Value::Null);
    Value::Mapping(envelope)
}

#[allow(dead_code)]
fn tombstone_envelope(key: &str, kind: &str, millis: u128) -> Value {
    let mut causal = Mapping::new();
    causal.insert(
        EXPORT_DEVICE_ID.into(),
        Value::Number(u64::try_from(millis).unwrap_or(u64::MAX).into()),
    );
    tombstone_envelope_with_causal(key, kind, millis, EXPORT_DEVICE_ID, causal)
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
        desired.insert(
            key,
            (
                kind.to_string(),
                text_export_payload_preserving(text, None, None),
            ),
        );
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

/// Extract every entry under `root`, rejecting absolute/`..`/backslash/colon
/// paths, excessive depth, symlinks, and actual decompressed bytes over cap.
fn extract_zip(archive: &mut zip::ZipArchive<std::fs::File>, root: &Path) -> Result<(), String> {
    use std::io::Read as _;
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
        if name.contains('\\') || name.contains(':') {
            return Err(format!("invalid ZIP entry path: {name}"));
        }
        let mut dest = root.to_path_buf();
        let mut depth = 0usize;
        for component in Path::new(&name).components() {
            match component {
                Component::Normal(part) => {
                    depth += 1;
                    if depth > MAX_ZIP_PATH_DEPTH {
                        return Err(format!("ZIP entry path too deep: {name}"));
                    }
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
        let remaining = MAX_ZIP_TOTAL_BYTES.saturating_sub(total);
        if remaining == 0 {
            return Err("ZIP package is too large".to_string());
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
        let written = std::io::copy(&mut entry.by_ref().take(remaining + 1), &mut out)
            .map_err(|e| e.to_string())?;
        if written > remaining {
            let _ = std::fs::remove_file(&dest);
            return Err("ZIP package exceeds maximum extracted size".to_string());
        }
        total = total.saturating_add(written);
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
    let text = read_yaml_bounded(path).ok()?;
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
        let Ok(text) = read_yaml_bounded(&path) else {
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
                let has_primary = ["yaml", "yml", "json"]
                    .iter()
                    .any(|ext| path.with_extension(ext).exists());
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
                causal: Mapping::new(),
                deleted: false,
                alias_stub: false,
                raw_text: None,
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
    let causal = match yget(value, "causal") {
        Some(Value::Mapping(m)) => m.clone(),
        _ => Mapping::new(),
    };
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
    // Keep tombstones through deduplication so a stale .bak/legacy file cannot resurrect them.
    let deleted = match yget(value, "deletedAt") {
        Some(Value::Number(_)) => true,
        Some(v) if !matches!(v, Value::Null) => yvalue_str(v).is_none_or(|s| !s.is_empty()),
        _ => false,
    };
    if deleted {
        return Some(ParsedRecord {
            key,
            kind,
            data: Value::Null,
            updated_ms,
            causal,
            deleted: true,
            alias_stub: false,
            raw_text: None,
        });
    }
    let data = yget(value, "data")?.clone();
    if matches!(data, Value::Null) {
        return None;
    }
    let alias_stub = yget(&data, "_wordHunterCanonicalAlias").is_some();
    let raw_text = if matches!(kind.as_str(), "text" | "book") {
        let ocr_present = matches!(yget(&data, "pdfOcrPages"), Some(Value::Sequence(s)) if !s.is_empty());
        if ocr_present {
            Some(extract_content(&data))
        } else {
            None
        }
    } else {
        None
    };
    Some(ParsedRecord {
        key,
        kind,
        data,
        updated_ms,
        causal,
        deleted: false,
        alias_stub,
        raw_text,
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
    // Production stores example sentences as `examples: [String]`; preserve
    // extra examples (`examples[1..]`) and status timestamps across live sync.
    let all_examples: Vec<String> = match yget(data, "examples") {
        Some(Value::Sequence(items)) => items
            .iter()
            .filter_map(|item| match item {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                other => {
                    let text = ystr(other, "text");
                    (!text.is_empty()).then_some(text)
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    if let Some(first) = all_examples.first() {
        entry.example = first.clone();
        entry.extra_examples = all_examples[1..].to_vec();
    } else {
        entry.example = ystr(data, "example");
    }
    entry.known_at = first_nonempty(data, &["knownAt", "known_at"]);
    entry.status_updated_at = first_nonempty(data, &["statusUpdatedAt", "status_updated_at"]);
    entry.last_seen_at = first_nonempty(data, &["lastSeenAt", "last_seen_at"]);
    entry.encounter_count = yget(data, "encounterCount")
        .or_else(|| yget(data, "encounter_count"))
        .and_then(yi64)
        .map(|v| v.max(0) as u32)
        .unwrap_or(0);
    entry.context = ystr(data, "context");
    if entry.context.trim().is_empty() && !entry.example.trim().is_empty() {
        entry.context = entry.example.clone();
    } else if entry.example.trim().is_empty() && !entry.context.trim().is_empty() {
        entry.example = entry.context.clone();
    }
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
        source_url: first_nonempty(data, &["sourceUrl", "source_url"]),
        page_url: first_nonempty(data, &["pageUrl", "page_url"]),
        blurb: ystr(data, "blurb"),
        gutenberg_id: yget(data, "gutenbergId")
            .or_else(|| yget(data, "gutenberg_id"))
            .and_then(|v| match v {
                Value::Number(n) => n.as_u64(),
                Value::String(s) => s.trim().parse::<u64>().ok(),
                _ => None,
            }),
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
        source: ystr(data, "source"),
        text_url: first_nonempty(data, &["textUrl", "text_url"]),
        experimental: yget(data, "experimental").and_then(ybool).unwrap_or(false),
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
            text: first_nonempty(page, &["text", "content"]).replace('\u{C}', "\n"),
            corrected_text: match yget(page, "correctedText") {
                Some(Value::String(text)) => Some(text.replace('\u{C}', "\n")),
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
        "glass" => Some("glass".to_string()),
        // Preserve Tauri's "classic-auto" verbatim (tokens_for maps it visually).
        "classic-auto" => Some("classic-auto".to_string()),
        _ => None,
    }
}

fn millis_to_iso(ms: u128) -> String {
    if ms == 0 {
        return String::new();
    }
    let secs = (ms / 1000).min(253_402_300_799) as i64;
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
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn yf64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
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
