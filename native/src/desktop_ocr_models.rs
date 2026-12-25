//! Optional desktop OCR model packs (PP-OCRv6 Medium, PP-OCRv6 Medium Cyrillic,
//! PP-DocLayoutV4) downloaded on demand into `<data_dir>/ocr-models/` with
//! pinned SHA-256 verification and loaded alongside the bundled PP-OCRv6 Small
//! runtime.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Metadata describing an optional desktop OCR model pack.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DesktopOcrPackInfo {
    pub id: &'static str,
    pub label_key: &'static str,
    pub label_fallback: &'static str,
    pub desc_key: &'static str,
    pub desc_fallback: &'static str,
    pub approx_mb: f32,
}

struct ModelFileSpec {
    filename: &'static str,
    url: &'static str,
    sha256: &'static str,
    max_bytes: u64,
}

struct PackFilesSpec {
    id: &'static str,
    files: &'static [ModelFileSpec],
}

static PACK_INFOS: [DesktopOcrPackInfo; 3] = [
    DesktopOcrPackInfo {
        id: "v6_medium",
        label_key: "settings.ocrPackV6MediumLabel",
        label_fallback: "PP-OCRv6 Medium (Universal)",
        desc_key: "settings.ocrPackV6MediumDesc",
        desc_fallback: "Higher-accuracy universal detection & recognition across 50 languages.",
        approx_mb: 132.3,
    },
    DesktopOcrPackInfo {
        id: "v6_medium_cyrillic",
        label_key: "settings.ocrPackV6MediumCyrillicLabel",
        label_fallback: "PP-OCRv6 Medium Cyrillic",
        desc_key: "settings.ocrPackV6MediumCyrillicDesc",
        desc_fallback: "Higher-accuracy Cyrillic recognizer (RU, UK, BE, BG, SR…)",
        approx_mb: 59.9,
    },
    DesktopOcrPackInfo {
        id: "doclayout_v4",
        label_key: "settings.ocrPackDocLayoutV4Label",
        label_fallback: "PP-DocLayoutV4 (Page Layout)",
        desc_key: "settings.ocrPackDocLayoutV4Desc",
        desc_fallback: "Multi-column page layout analysis and reading order.",
        approx_mb: 130.5,
    },
];

static V6_MEDIUM_FILES: [ModelFileSpec; 3] = [
    ModelFileSpec {
        filename: "pp-ocrv6_medium_det.onnx",
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_det_onnx/resolve/main/inference.onnx",
        sha256: "eb13b44b25bb36f89528b68720af8a61d9cf381176107f465db1757b65d086e1",
        max_bytes: 128 * 1024 * 1024,
    },
    ModelFileSpec {
        filename: "pp-ocrv6_medium_rec.onnx",
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_rec_onnx/resolve/main/inference.onnx",
        sha256: "9c09abf0957f7968c7586464b7397b84ad2387a0497a351af40e9acc71b673ba",
        max_bytes: 160 * 1024 * 1024,
    },
    ModelFileSpec {
        filename: "pp-ocrv6_medium_rec.yml",
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv6_medium_rec_onnx/resolve/main/inference.yml",
        sha256: "991b700facf5b50a7de193468207d5f4255b538dde0d312ae3b7c7a9b6873129",
        max_bytes: 4 * 1024 * 1024,
    },
];

static V6_MEDIUM_CYRILLIC_FILES: [ModelFileSpec; 2] = [
    ModelFileSpec {
        filename: "cyrillic_pp-ocrv6_medium_rec.onnx",
        url: "https://huggingface.co/metrika-labs/PP-OCRv6_medium_rec_cyrillic_onnx/resolve/main/inference.onnx",
        sha256: "7783d40db0a9a09a6c8bdd35bc707132b1308d6ad03e03e5ec174b8c14ca0920",
        max_bytes: 128 * 1024 * 1024,
    },
    ModelFileSpec {
        filename: "cyrillic_pp-ocrv6_medium_rec.yml",
        url: "https://huggingface.co/metrika-labs/PP-OCRv6_medium_rec_cyrillic_onnx/resolve/main/inference.yml",
        sha256: "a47360afa550306ae66dff3cfba14d703d47c87596a07fc683bf51c577ee9cf8",
        max_bytes: 4 * 1024 * 1024,
    },
];

static DOCLAYOUT_V4_FILES: [ModelFileSpec; 1] = [ModelFileSpec {
    filename: "pp-doclayoutv4.onnx",
    url: "https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_onnx/resolve/main/inference.onnx",
    sha256: "47e158c877ba082674a00463e01a52aa84917f3ba5a2c77731688c85eb4b6e75",
    max_bytes: 256 * 1024 * 1024,
}];

static PACK_FILES: [PackFilesSpec; 3] = [
    PackFilesSpec {
        id: "v6_medium",
        files: &V6_MEDIUM_FILES,
    },
    PackFilesSpec {
        id: "v6_medium_cyrillic",
        files: &V6_MEDIUM_CYRILLIC_FILES,
    },
    PackFilesSpec {
        id: "doclayout_v4",
        files: &DOCLAYOUT_V4_FILES,
    },
];

static PACK_IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static INSTALLED_CACHE: OnceLock<Mutex<Option<Vec<&'static str>>>> = OnceLock::new();

fn pack_io_lock() -> &'static Mutex<()> {
    PACK_IO_LOCK.get_or_init(|| Mutex::new(()))
}

fn find_pack_files(pack_id: &str) -> Option<&'static PackFilesSpec> {
    PACK_FILES.iter().find(|spec| spec.id == pack_id)
}

fn is_nonempty_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn file_matches_sha256(path: &Path, expected_hex: &str) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    hex_lower(&hasher.finalize()) == expected_hex
}

fn part_path_for(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

/// Download and verify one file into `dest`, returning `Ok(true)` if a new file
/// was written or `Ok(false)` if `dest` was already present and hash-verified.
fn download_verified_file(
    agent: &ureq::Agent,
    spec: &ModelFileSpec,
    dest: &Path,
) -> Result<bool, String> {
    if is_nonempty_file(dest) && file_matches_sha256(dest, spec.sha256) {
        return Ok(false);
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create desktop OCR models directory: {e}"))?;
    }

    let response = agent
        .get(spec.url)
        .set("User-Agent", "WordHunter-Native")
        .call()
        .map_err(|e| format!("Failed to download OCR model ({}): {e}", spec.filename))?;

    let part_path = part_path_for(dest);
    let download_res = (|| -> Result<String, String> {
        let mut out = fs::File::create(&part_path)
            .map_err(|e| format!("Could not create temp model file ({}): {e}", spec.filename))?;
        let mut reader = response.into_reader();
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut total: u64 = 0;

        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("Download read error ({}): {e}", spec.filename))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > spec.max_bytes {
                return Err(format!(
                    "OCR model {} exceeded maximum allowed size.",
                    spec.filename
                ));
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|e| format!("Failed writing OCR model ({}): {e}", spec.filename))?;
        }
        out.sync_all()
            .map_err(|e| format!("Failed flushing OCR model ({}): {e}", spec.filename))?;
        Ok(hex_lower(&hasher.finalize()))
    })();

    let digest = match download_res {
        Ok(digest) => digest,
        Err(err) => {
            let _ = fs::remove_file(&part_path);
            return Err(err);
        }
    };

    if digest != spec.sha256 {
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "SHA-256 verification failed for {} (expected {}, got {digest}).",
            spec.filename, spec.sha256
        ));
    }

    if let Err(err) = fs::rename(&part_path, dest) {
        if dest.exists() {
            let _ = fs::remove_file(dest);
            if fs::rename(&part_path, dest).is_ok() {
                return Ok(true);
            }
        }
        let _ = fs::remove_file(&part_path);
        return Err(format!(
            "Could not finalize OCR model file ({}): {err}",
            spec.filename
        ));
    }

    Ok(true)
}

fn with_installed_pack_ids<R>(f: impl FnOnce(&[&'static str]) -> R) -> R {
    let slot = INSTALLED_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = guard.as_deref() {
        return f(cached);
    }
    let Ok(root) = crate::store::desktop_ocr_models_dir() else {
        return f(&[]);
    };
    let fresh: Vec<&'static str> = PACK_FILES
        .iter()
        .filter(|spec| {
            spec.files
                .iter()
                .all(|file| is_nonempty_file(&root.join(file.filename)))
        })
        .map(|spec| spec.id)
        .collect();
    let result = f(&fresh);
    *guard = Some(fresh);
    result
}

/// All available optional desktop OCR model packs.
pub fn all_packs() -> &'static [DesktopOcrPackInfo] {
    &PACK_INFOS
}

/// Invalidate the cached installed-pack list (call after external changes or data-dir relocation).
pub fn invalidate_cache() {
    if let Some(slot) = INSTALLED_CACHE.get() {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Whether all files belonging to `pack_id` are installed on disk.
pub fn is_pack_installed(pack_id: &str) -> bool {
    if find_pack_files(pack_id).is_none() {
        return false;
    }
    with_installed_pack_ids(|ids| ids.contains(&pack_id))
}

/// Download and SHA-256-verify all files for `pack_id` into `<data_dir>/ocr-models/`.
pub fn download_pack(pack_id: &str) -> Result<(), String> {
    let spec = find_pack_files(pack_id)
        .ok_or_else(|| format!("Unknown desktop OCR model pack: {pack_id}"))?;
    let _guard = pack_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    let root = crate::store::desktop_ocr_models_dir()?;

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .timeout(Duration::from_secs(900))
        .build();

    let mut written_files: Vec<PathBuf> = Vec::new();
    for file in spec.files {
        let dest = root.join(file.filename);
        match download_verified_file(&agent, file, &dest) {
            Ok(true) => written_files.push(dest),
            Ok(false) => {}
            Err(err) => {
                for path in written_files {
                    let _ = fs::remove_file(path);
                }
                invalidate_cache();
                return Err(err);
            }
        }
    }

    invalidate_cache();
    Ok(())
}

/// Remove all files belonging to `pack_id` from `<data_dir>/ocr-models/`.
pub fn delete_pack(pack_id: &str) -> Result<(), String> {
    let spec = find_pack_files(pack_id)
        .ok_or_else(|| format!("Unknown desktop OCR model pack: {pack_id}"))?;
    let _guard = pack_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    let root = crate::store::desktop_ocr_models_dir()?;

    let mut first_err: Option<String> = None;
    for file in spec.files {
        let target = root.join(file.filename);
        if let Err(err) = fs::remove_file(&target) {
            if err.kind() != ErrorKind::NotFound && first_err.is_none() {
                first_err = Some(format!(
                    "Failed to delete OCR model file ({}): {err}",
                    file.filename
                ));
            }
        }
        let part = part_path_for(&target);
        let _ = fs::remove_file(&part);
    }

    invalidate_cache();
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Probe hardware OCR acceleration via the bundled `wordhunter-paddleocr --gpu-status` runner.
pub fn probe_gpu_status() -> Result<(String, String), String> {
    crate::import_formats::probe_paddle_gpu_status()
}
