//! Android on-device OCR powered by Alibaba MNN and Apache-2.0 PP-OCRv5 Mobile
//! FP16 / optional universal PP-OCRv6 models, downloaded on demand with pinned
//! SHA-256 verification and CTC word-box projection for interactive reader overlays.

use crate::model::PdfOcrPage;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const HF_BASE_URL: &str = "https://huggingface.co/launcher-rs/rupix-models/resolve/main/";

/// Runtime OCR settings synchronized from user preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrRuntimeConfig {
    pub model_tier: String,
    pub quality: String,
    pub allow_auto_download: bool,
}

impl Default for OcrRuntimeConfig {
    fn default() -> Self {
        Self {
            model_tier: "small".to_string(),
            quality: "balanced".to_string(),
            allow_auto_download: false,
        }
    }
}

/// Metadata describing an on-demand PP-OCRv5 Mobile script pack.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OcrPackInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub approx_mb: f32,
    pub languages: &'static [&'static str],
}

/// Metadata describing an optional universal PP-OCRv6 model tier pack.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OcrTierPackInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub approx_mb: f32,
}

struct ModelFileSpec {
    repo_path: &'static str,
    sha256: &'static str,
    max_bytes: u64,
}

struct PackFilesSpec {
    id: &'static str,
    rec: ModelFileSpec,
    dict: ModelFileSpec,
}

struct TierPackFilesSpec {
    id: &'static str,
    det_filename: &'static str,
    det: ModelFileSpec,
    rec_filename: &'static str,
    rec: ModelFileSpec,
    dict_filename: &'static str,
    dict: ModelFileSpec,
}

const DET_MODEL_FILENAME: &str = "PP-OCRv5_mobile_det_fp16.mnn";

const DET_MODEL_FILE: ModelFileSpec = ModelFileSpec {
    repo_path: "ocr/pp-ocrv5-mobile-fp16/PP-OCRv5_mobile_det_fp16.mnn",
    sha256: "617b5228b101275594f96ebb6ae7662fd1618bcf8e84b0ffde1cf3b48e754951",
    max_bytes: 16 * 1024 * 1024,
};

static PACK_INFOS: [OcrPackInfo; 9] = [
    OcrPackInfo {
        id: "latin",
        label: "Latin (EN, DE, PL, FR, ES, IT…)",
        approx_mb: 6.2,
        languages: &[
            "en", "de", "pl", "fr", "es", "it", "pt", "nl", "cs", "sk", "sl", "hr", "bs", "hu",
            "ro", "sv", "da", "no", "nb", "nn", "fi", "et", "lv", "lt", "tr", "az", "sq", "ga",
            "cy", "is", "mt", "la", "id", "ms", "ca", "eu", "gl", "af", "sw", "tl", "vi",
        ],
    },
    OcrPackInfo {
        id: "eslav",
        label: "Cyrillic (RU, UK, BE)",
        approx_mb: 6.1,
        languages: &["ru", "uk", "be"],
    },
    OcrPackInfo {
        id: "cjk",
        label: "Japanese & Chinese (JA, ZH)",
        approx_mb: 10.3,
        languages: &["ja", "zh", "zt", "yue"],
    },
    OcrPackInfo {
        id: "el",
        label: "Greek (EL, GRC)",
        approx_mb: 6.1,
        languages: &["el", "grc"],
    },
    OcrPackInfo {
        id: "cyrillic",
        label: "Cyrillic Extended (BG, SR, MK…)",
        approx_mb: 6.2,
        languages: &["bg", "sr", "mk", "kk", "ky", "mn", "tg", "uz"],
    },
    OcrPackInfo {
        id: "korean",
        label: "Korean (KO)",
        approx_mb: 8.8,
        languages: &["ko"],
    },
    OcrPackInfo {
        id: "arabic",
        label: "Arabic (AR, FA, UR)",
        approx_mb: 6.2,
        languages: &["ar", "fa", "ur", "ug"],
    },
    OcrPackInfo {
        id: "devanagari",
        label: "Devanagari (HI, MR)",
        approx_mb: 6.1,
        languages: &["hi", "mr", "ne", "sa"],
    },
    OcrPackInfo {
        id: "th",
        label: "Thai (TH)",
        approx_mb: 6.1,
        languages: &["th"],
    },
];

static PACK_FILES: [PackFilesSpec; 9] = [
    PackFilesSpec {
        id: "latin",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-latin/latin_PP-OCRv5_mobile_rec_infer.mnn",
            sha256: "f3da21186ade13e0d3553867205a8983d9fda46e10b6a15e5f6308325e6e7a55",
            max_bytes: 24 * 1024 * 1024,
        },
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-latin/ppocr_keys_latin.txt",
            sha256: "5ddc5c6086d61db3e1485f1237e059b89df9a228cebdac40a54406c6005bca67",
            max_bytes: 2 * 1024 * 1024,
        },
    },
    PackFilesSpec {
        id: "eslav",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-eslav/eslav_PP-OCRv5_mobile_rec_infer.mnn",
            sha256: "6d8a4d28dffc32a91d3b04e224df528adac6924c0702c955f10bc84d19cbdade",
            max_bytes: 24 * 1024 * 1024,
        },
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-eslav/ppocr_keys_eslav.txt",
            sha256: "9b1eb9617a9090088a440aa0d7a585d948108f13ca627bf905cf07be84fab33d",
            max_bytes: 2 * 1024 * 1024,
        },
    },
    PackFilesSpec {
        id: "cjk",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-mobile-fp16/PP-OCRv5_mobile_rec_fp16.mnn",
            sha256: "ff03e4204260325eabe9f4eae0ec8cc6b79b8a97a8e38a5292ba69cf02a689fc",
            max_bytes: 32 * 1024 * 1024,
        },
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-mobile-fp16/ppocr_keys_v5.txt",
            sha256: "f3ff5ed81ad3c267593fd3f7183528bb12bbaaa3ab05145ea0ac9ffeffbc6efe",
            max_bytes: 4 * 1024 * 1024,
        },
    },
    PackFilesSpec {
        id: "el",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-el/el_PP-OCRv5_mobile_rec_infer.mnn",
            sha256: "302097ec28112f9be70a1edd1147f9392755c2ea4d7831cdf95d04f1bc065e2b",
            max_bytes: 24 * 1024 * 1024,
        },
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-el/ppocr_keys_el.txt",
            sha256: "3e67d52a7e9ebc207160143ba1a128eef4923b995a0d65c10308d9158fc6dccb",
            max_bytes: 2 * 1024 * 1024,
        },
    },
    PackFilesSpec {
        id: "cyrillic",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-cyrillic/cyrillic_PP-OCRv5_mobile_rec_infer.mnn",
            sha256: "5fe37fb8382e9cd227afa2605ba99202466960bc7aa9e22ae6b1ce05ecedf2e1",
            max_bytes: 24 * 1024 * 1024,
        },
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-cyrillic/ppocr_keys_cyrillic.txt",
            sha256: "54d92ec6d2873654d1def513c7a95951402eac2f3b90f5c9c382640bb3f6bbb5",
            max_bytes: 2 * 1024 * 1024,
        },
    },
    PackFilesSpec {
        id: "korean",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-korean/korean_PP-OCRv5_mobile_rec_infer.mnn",
            sha256: "806d9773f5f0b00c16eac2b13ba91d50de3485f28ca7669be2e7ea9a66a41e38",
            max_bytes: 32 * 1024 * 1024,
        },
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-korean/ppocr_keys_korean.txt",
            sha256: "2193f5dd0c62a4f268902b5d96dadfec3908d299afa9a6e5cad2c6a96c772828",
            max_bytes: 4 * 1024 * 1024,
        },
    },
    PackFilesSpec {
        id: "arabic",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-arabic/arabic_PP-OCRv5_mobile_rec_infer.mnn",
            sha256: "6c5d0653cdcf78317321b3932b62f02814b8d3b8bd2a8760ffc7316f8727cf33",
            max_bytes: 24 * 1024 * 1024,
        },
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-arabic/ppocr_keys_arabic.txt",
            sha256: "1dc997ab937ab0348b172dbd8a5346426f737958b942ff77c90cb356fde89651",
            max_bytes: 2 * 1024 * 1024,
        },
    },
    PackFilesSpec {
        id: "devanagari",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-devanagari/devanagari_PP-OCRv5_mobile_rec_infer.mnn",
            sha256: "8faa2c1a31b4e4bb4cedb765511edcb47d3050a493ace7abd9670250f40e15cc",
            max_bytes: 24 * 1024 * 1024,
        },
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-devanagari/ppocr_keys_devanagari.txt",
            sha256: "f3ac932023e83fb0e995383957c8953cd3e506737308fe44cffab61549deadb3",
            max_bytes: 2 * 1024 * 1024,
        },
    },
    PackFilesSpec {
        id: "th",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-th/th_PP-OCRv5_mobile_rec_infer.mnn",
            sha256: "da289707e95c01dcf1e927f2512525bd1260602aa12ae677534d8f36754322ff",
            max_bytes: 24 * 1024 * 1024,
        },
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv5-th/ppocr_keys_th.txt",
            sha256: "acc2b4734336349a01654683fa0df6347b66aff0947f5591069ba062b597df80",
            max_bytes: 2 * 1024 * 1024,
        },
    },
];

static TIER_PACK_INFOS: [OcrTierPackInfo; 2] = [
    OcrTierPackInfo {
        id: "v6_small",
        label: "PP-OCRv6 Small (50 languages)",
        approx_mb: 15.0,
    },
    OcrTierPackInfo {
        id: "v6_medium",
        label: "PP-OCRv6 Medium — High Accuracy (50 languages)",
        approx_mb: 66.3,
    },
];

static TIER_PACK_FILES: [TierPackFilesSpec; 2] = [
    TierPackFilesSpec {
        id: "v6_small",
        det_filename: "PP-OCRv6_small_det.mnn",
        det: ModelFileSpec {
            repo_path: "ocr/pp-ocrv6-small/PP-OCRv6_small_det.mnn",
            sha256: "2c6277abbbddb4c77a790f4650cdd7f8ab33512db38fac372ed5471538070619",
            max_bytes: 16 * 1024 * 1024,
        },
        rec_filename: "PP-OCRv6_small_rec.mnn",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv6-small/PP-OCRv6_small_rec.mnn",
            sha256: "ed59cc294fe2d564bd64f929b5356b70abd0977f99e7e60e3b08cfeef4ef72be",
            max_bytes: 24 * 1024 * 1024,
        },
        dict_filename: "ppocr_keys_v6.txt",
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv6-small/ppocr_keys_v6_small.txt",
            sha256: "769e7fa79bb297b5f18d8dbd149e364a45bc61f2b3f574e5ea836f0b261c23a6",
            max_bytes: 2 * 1024 * 1024,
        },
    },
    TierPackFilesSpec {
        id: "v6_medium",
        det_filename: "PP-OCRv6_medium_det.mnn",
        det: ModelFileSpec {
            repo_path: "ocr/pp-ocrv6-medium/PP-OCRv6_medium_det.mnn",
            sha256: "a174009ef81dd84f29034047cd56e50b73ef624a3a409226418be63ffc46ca60",
            max_bytes: 64 * 1024 * 1024,
        },
        rec_filename: "PP-OCRv6_medium_rec.mnn",
        rec: ModelFileSpec {
            repo_path: "ocr/pp-ocrv6-medium/PP-OCRv6_medium_rec.mnn",
            sha256: "11bbedb5af3a33cb7fee505de19223243d85b82c7b507af51e345ea1b4e68e72",
            max_bytes: 80 * 1024 * 1024,
        },
        dict_filename: "ppocr_keys_v6.txt",
        dict: ModelFileSpec {
            repo_path: "ocr/pp-ocrv6-medium/ppocr_keys_v6_medium.txt",
            sha256: "769e7fa79bb297b5f18d8dbd149e364a45bc61f2b3f574e5ea836f0b261c23a6",
            max_bytes: 2 * 1024 * 1024,
        },
    },
];

struct InstalledState {
    script_packs: Vec<&'static str>,
    tier_packs: Vec<&'static str>,
}

static RUNTIME_CONFIG: OnceLock<Mutex<OcrRuntimeConfig>> = OnceLock::new();
static PACK_IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static INSTALLED_CACHE: OnceLock<Mutex<Option<InstalledState>>> = OnceLock::new();

fn runtime_config_lock() -> &'static Mutex<OcrRuntimeConfig> {
    RUNTIME_CONFIG.get_or_init(|| Mutex::new(OcrRuntimeConfig::default()))
}

fn current_runtime_config() -> OcrRuntimeConfig {
    runtime_config_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn pack_io_lock() -> &'static Mutex<()> {
    PACK_IO_LOCK.get_or_init(|| Mutex::new(()))
}

fn invalidate_installed_cache() {
    if let Some(slot) = INSTALLED_CACHE.get() {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

fn with_installed_state<R>(f: impl FnOnce(&InstalledState) -> R) -> R {
    let slot = INSTALLED_CACHE.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = guard.as_ref() {
        return f(cached);
    }
    let Ok(root) = crate::store::android_ocr_models_dir() else {
        let empty = InstalledState {
            script_packs: Vec::new(),
            tier_packs: Vec::new(),
        };
        return f(&empty);
    };
    let script_packs: Vec<&'static str> = if is_nonempty_file(&det_model_path(&root)) {
        PACK_INFOS
            .iter()
            .filter(|pack| {
                is_nonempty_file(&pack_rec_path(&root, pack.id))
                    && is_nonempty_file(&pack_dict_path(&root, pack.id))
            })
            .map(|pack| pack.id)
            .collect()
    } else {
        Vec::new()
    };
    let tier_packs: Vec<&'static str> = TIER_PACK_FILES
        .iter()
        .filter(|spec| {
            is_nonempty_file(&tier_det_path(&root, spec))
                && is_nonempty_file(&tier_rec_path(&root, spec))
                && is_nonempty_file(&tier_dict_path(&root, spec))
        })
        .map(|spec| spec.id)
        .collect();
    let fresh = InstalledState {
        script_packs,
        tier_packs,
    };
    let result = f(&fresh);
    *guard = Some(fresh);
    result
}

fn find_pack_files(pack_id: &str) -> Option<&'static PackFilesSpec> {
    PACK_FILES.iter().find(|spec| spec.id == pack_id)
}

fn canonical_tier_pack_id(tier_id: &str) -> Option<&'static str> {
    match tier_id.trim() {
        "v6_small" => Some("v6_small"),
        "v6_medium" | "medium" => Some("v6_medium"),
        _ => None,
    }
}

fn find_tier_pack_files(tier_id: &str) -> Option<&'static TierPackFilesSpec> {
    let canonical = canonical_tier_pack_id(tier_id)?;
    TIER_PACK_FILES.iter().find(|spec| spec.id == canonical)
}

fn det_dir(root: &Path) -> PathBuf {
    root.join("det")
}

fn det_model_path(root: &Path) -> PathBuf {
    det_dir(root).join(DET_MODEL_FILENAME)
}

fn pack_dir(root: &Path, pack_id: &str) -> PathBuf {
    root.join(pack_id)
}

fn pack_rec_path(root: &Path, pack_id: &str) -> PathBuf {
    pack_dir(root, pack_id).join("rec.mnn")
}

fn pack_dict_path(root: &Path, pack_id: &str) -> PathBuf {
    pack_dir(root, pack_id).join("dict.txt")
}

fn v6_dir(root: &Path) -> PathBuf {
    root.join("v6")
}

fn tier_det_path(root: &Path, spec: &TierPackFilesSpec) -> PathBuf {
    v6_dir(root).join(spec.det_filename)
}

fn tier_rec_path(root: &Path, spec: &TierPackFilesSpec) -> PathBuf {
    v6_dir(root).join(spec.rec_filename)
}

fn tier_dict_path(root: &Path, spec: &TierPackFilesSpec) -> PathBuf {
    v6_dir(root).join(spec.dict_filename)
}

fn tmp_path_for(path: &Path) -> PathBuf {
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    PathBuf::from(tmp_os)
}

fn remove_file_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Failed to delete {}: {e}", path.display())),
    }
}

fn other_v6_tier_installed(root: &Path, exclude_id: &str) -> bool {
    TIER_PACK_FILES.iter().any(|other| {
        other.id != exclude_id
            && is_nonempty_file(&tier_det_path(root, other))
            && is_nonempty_file(&tier_rec_path(root, other))
            && is_nonempty_file(&tier_dict_path(root, other))
    })
}

fn build_download_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .timeout(Duration::from_secs(600))
        .build()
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

fn download_verified_file(
    agent: &ureq::Agent,
    spec: &ModelFileSpec,
    dest: &Path,
    check_cancel: bool,
) -> Result<(), String> {
    if is_nonempty_file(dest) && file_matches_sha256(dest, spec.sha256) {
        return Ok(());
    }
    if check_cancel && crate::import_formats::is_ocr_cancelled() {
        return Err("OCR cancelled.".to_string());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Could not create OCR model dir: {e}"))?;
    }

    let url = format!("{HF_BASE_URL}{}", spec.repo_path);
    let response = agent
        .get(&url)
        .set("User-Agent", "WordHunter-Native")
        .call()
        .map_err(|e| format!("Failed to download OCR model ({}): {e}", spec.repo_path))?;

    let tmp_path = tmp_path_for(dest);

    let download_res = (|| -> Result<String, String> {
        let mut out = fs::File::create(&tmp_path)
            .map_err(|e| format!("Could not create temp model file: {e}"))?;
        let mut reader = response.into_reader();
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut total: u64 = 0;

        loop {
            if check_cancel && crate::import_formats::is_ocr_cancelled() {
                return Err("OCR cancelled.".to_string());
            }
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("Download read error ({}): {e}", spec.repo_path))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > spec.max_bytes {
                return Err(format!(
                    "OCR model {} exceeded maximum allowed size.",
                    spec.repo_path
                ));
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])
                .map_err(|e| format!("Failed writing OCR model: {e}"))?;
        }
        out.sync_all()
            .map_err(|e| format!("Failed flushing OCR model: {e}"))?;
        Ok(hex_lower(&hasher.finalize()))
    })();

    let digest = match download_res {
        Ok(d) => d,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };

    if digest != spec.sha256 {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "SHA-256 verification failed for {} (expected {}, got {digest}).",
            spec.repo_path, spec.sha256
        ));
    }

    if let Err(err) = fs::rename(&tmp_path, dest) {
        if dest.exists() {
            let _ = fs::remove_file(dest);
            if fs::rename(&tmp_path, dest).is_ok() {
                return Ok(());
            }
        }
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("Could not finalize OCR model file: {err}"));
    }
    Ok(())
}

fn download_pack_internal(pack_id: &str, check_cancel: bool) -> Result<(), String> {
    let spec = find_pack_files(pack_id)
        .ok_or_else(|| format!("Unknown offline OCR pack: {pack_id}"))?;
    let _guard = pack_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    let root = crate::store::android_ocr_models_dir()?;

    let agent = build_download_agent();

    let res = (|| -> Result<(), String> {
        download_verified_file(&agent, &DET_MODEL_FILE, &det_model_path(&root), check_cancel)?;
        download_verified_file(
            &agent,
            &spec.rec,
            &pack_rec_path(&root, spec.id),
            check_cancel,
        )?;
        download_verified_file(
            &agent,
            &spec.dict,
            &pack_dict_path(&root, spec.id),
            check_cancel,
        )?;
        Ok(())
    })();
    invalidate_installed_cache();
    res
}

/// All available on-demand PP-OCRv5 Mobile FP16 script packs.
pub fn all_packs() -> &'static [OcrPackInfo] {
    &PACK_INFOS
}

/// Optional larger universal PP-OCRv6 model tier packs (MNN format).
pub fn tier_packs() -> &'static [OcrTierPackInfo] {
    &TIER_PACK_INFOS
}

/// Map a BCP-47 / profile language tag (e.g. `"pl"`, `"ru-RU"`, `"ja"`) to its
/// script pack ID, defaulting to `"latin"`.
pub fn pack_id_for_lang(lang: &str) -> &'static str {
    let base = lang
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    PACK_INFOS
        .iter()
        .find(|pack| pack.languages.contains(&base.as_str()))
        .map(|pack| pack.id)
        .unwrap_or("latin")
}

/// Whether both the shared detector and the requested script pack are installed.
pub fn is_pack_installed(pack_id: &str) -> bool {
    if find_pack_files(pack_id).is_none() {
        return false;
    }
    with_installed_state(|state| state.script_packs.contains(&pack_id))
}

/// Return all currently installed script packs in catalog order.
pub fn installed_packs() -> Vec<&'static OcrPackInfo> {
    with_installed_state(|state| {
        PACK_INFOS
            .iter()
            .filter(|pack| state.script_packs.contains(&pack.id))
            .collect()
    })
}

/// Whether the requested optional PP-OCRv6 tier pack (`"v6_small"` or `"v6_medium"`)
/// is fully installed (cached in memory so UI rendering never touches disk).
pub fn is_tier_pack_installed(tier_id: &str) -> bool {
    let Some(canonical) = canonical_tier_pack_id(tier_id) else {
        return false;
    };
    with_installed_state(|state| state.tier_packs.contains(&canonical))
}

/// Download and SHA-256-verify the shared detector and the requested script pack.
pub fn download_pack(pack_id: &str) -> Result<(), String> {
    download_pack_internal(pack_id, false)
}

/// Download and SHA-256-verify an optional PP-OCRv6 tier pack (`"v6_small"` or `"v6_medium"`).
pub fn download_tier_pack(tier_id: &str) -> Result<(), String> {
    let spec = find_tier_pack_files(tier_id)
        .ok_or_else(|| format!("Unknown offline OCR tier pack: {tier_id}"))?;
    let _guard = pack_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    let root = crate::store::android_ocr_models_dir()?;

    let det_path = tier_det_path(&root, spec);
    let rec_path = tier_rec_path(&root, spec);
    let dict_path = tier_dict_path(&root, spec);
    let agent = build_download_agent();

    let res = (|| -> Result<(), String> {
        download_verified_file(&agent, &spec.det, &det_path, false)?;
        download_verified_file(&agent, &spec.rec, &rec_path, false)?;
        download_verified_file(&agent, &spec.dict, &dict_path, false)?;
        Ok(())
    })();

    if res.is_err() {
        let _ = fs::remove_file(&det_path);
        let _ = fs::remove_file(tmp_path_for(&det_path));
        let _ = fs::remove_file(&rec_path);
        let _ = fs::remove_file(tmp_path_for(&rec_path));
        if !other_v6_tier_installed(&root, spec.id) {
            let _ = fs::remove_file(&dict_path);
            let _ = fs::remove_file(tmp_path_for(&dict_path));
            let _ = fs::remove_dir(v6_dir(&root));
        }
    }

    invalidate_installed_cache();
    res
}

/// Delete an installed PP-OCRv6 tier pack, evict cached MNN engines, and remove
/// the shared `ppocr_keys_v6.txt` dictionary only if no other v6 tier pack remains.
pub fn delete_tier_pack(tier_id: &str) -> Result<(), String> {
    let spec = find_tier_pack_files(tier_id)
        .ok_or_else(|| format!("Unknown offline OCR tier pack: {tier_id}"))?;
    let _guard = pack_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    evict_cached_engines();

    let root = crate::store::android_ocr_models_dir()?;
    let det_path = tier_det_path(&root, spec);
    let rec_path = tier_rec_path(&root, spec);
    let dict_path = tier_dict_path(&root, spec);

    let res = (|| -> Result<(), String> {
        remove_file_if_exists(&det_path)?;
        let _ = fs::remove_file(tmp_path_for(&det_path));
        remove_file_if_exists(&rec_path)?;
        let _ = fs::remove_file(tmp_path_for(&rec_path));

        if !other_v6_tier_installed(&root, spec.id) {
            remove_file_if_exists(&dict_path)?;
            let _ = fs::remove_file(tmp_path_for(&dict_path));
            let _ = fs::remove_dir(v6_dir(&root));
        }
        Ok(())
    })();

    invalidate_installed_cache();
    res
}

/// Delete an installed script pack, evict cached MNN engines, and clean up the
/// shared detector when no script packs remain installed.
pub fn delete_pack(pack_id: &str) -> Result<(), String> {
    let spec = find_pack_files(pack_id)
        .ok_or_else(|| format!("Unknown offline OCR pack: {pack_id}"))?;
    let _guard = pack_io_lock().lock().unwrap_or_else(|e| e.into_inner());
    evict_cached_engines();

    let root = crate::store::android_ocr_models_dir()?;
    let target = pack_dir(&root, spec.id);
    if target.exists() {
        if let Err(e) = fs::remove_dir_all(&target) {
            invalidate_installed_cache();
            return Err(format!("Failed to delete OCR pack '{}': {e}", spec.id));
        }
    }

    let any_remaining = PACK_INFOS.iter().any(|pack| {
        is_nonempty_file(&pack_rec_path(&root, pack.id))
            && is_nonempty_file(&pack_dict_path(&root, pack.id))
    });
    if !any_remaining {
        let det = det_dir(&root);
        if det.exists() {
            let _ = fs::remove_dir_all(&det);
        }
    }
    invalidate_installed_cache();
    Ok(())
}

/// Synchronize runtime OCR model tier, quality preset, and auto-download permission.
pub fn set_runtime_config(model_tier: &str, quality: &str, allow_auto_download: bool) {
    let mut guard = runtime_config_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.model_tier = crate::model::normalize_ocr_model_tier(model_tier).to_string();
    guard.quality = crate::model::normalize_ocr_quality(quality).to_string();
    guard.allow_auto_download = allow_auto_download;
}

/// Control whether OCR imports may automatically download a missing script pack.
pub fn set_allow_auto_download(allow: bool) {
    let mut guard = runtime_config_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.allow_auto_download = allow;
}

/// Release cached MNN detector/recognizer sessions (called on Android `onTrimMemory`).
pub fn evict_cached_engines() {
    #[cfg(target_os = "android")]
    engine::evict();
}

/// Human-readable status string shown in Settings.
pub fn status_label() -> String {
    let cfg = current_runtime_config();
    let installed_v5 = installed_packs();
    let v5_count = installed_v5.len();
    let plural = if v5_count == 1 { "" } else { "s" };

    if cfg.model_tier == "medium" && is_tier_pack_installed("v6_medium") {
        return if v5_count > 0 {
            format!("On-device MNN (PP-OCRv6 Medium, +{v5_count} script pack{plural})")
        } else {
            "On-device MNN (PP-OCRv6 Medium)".to_string()
        };
    }
    if cfg.model_tier == "v6_small" && is_tier_pack_installed("v6_small") {
        return if v5_count > 0 {
            format!("On-device MNN (PP-OCRv6 Small, +{v5_count} script pack{plural})")
        } else {
            "On-device MNN (PP-OCRv6 Small)".to_string()
        };
    }

    if v5_count > 0 {
        format!("On-device MNN (PP-OCRv5 Mobile, {v5_count} pack{plural})")
    } else if cfg.allow_auto_download {
        "On-device MNN (PP-OCRv5, downloads on demand)".to_string()
    } else {
        "On-device MNN (PP-OCRv5, no packs installed)".to_string()
    }
}

/// OCR a scanned PDF on Android using `PdfRenderer` + MNN (PP-OCRv5 Mobile / optional PP-OCRv6).
pub fn pdf_ocr_import_android(
    path: &Path,
    lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    pdf_ocr_import_android_with_options(path, lang, None, None)
}

/// OCR a scanned PDF on Android with optional per-job quality and model-tier overrides.
pub fn pdf_ocr_import_android_with_options(
    path: &Path,
    lang: &str,
    quality_override: Option<&str>,
    model_tier_override: Option<&str>,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    #[cfg(target_os = "android")]
    {
        engine::pdf_ocr_import(path, lang, quality_override, model_tier_override)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (path, lang, quality_override, model_tier_override);
        Err("Android on-device OCR is only available on Android.".to_string())
    }
}

/// OCR a single image on Android using MNN (PP-OCRv5 Mobile / optional PP-OCRv6).
pub fn image_ocr_import_android(
    path: &Path,
    lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    image_ocr_import_android_with_options(path, lang, None, None)
}

/// OCR a single image on Android with optional per-job quality and model-tier overrides.
pub fn image_ocr_import_android_with_options(
    path: &Path,
    lang: &str,
    quality_override: Option<&str>,
    model_tier_override: Option<&str>,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    #[cfg(target_os = "android")]
    {
        engine::image_ocr_import(path, lang, quality_override, model_tier_override)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (path, lang, quality_override, model_tier_override);
        Err("Android on-device OCR is only available on Android.".to_string())
    }
}

/// OCR a single PDF page (or cached fallback page image) on Android with optional
/// per-job quality and model-tier overrides.
pub fn pdf_ocr_single_page_android_with_options(
    pdf_path: Option<&Path>,
    fallback_image_path: Option<&Path>,
    page_1based: u32,
    lang: &str,
    quality_override: Option<&str>,
    model_tier_override: Option<&str>,
) -> Result<(PdfOcrPage, String), String> {
    #[cfg(target_os = "android")]
    {
        engine::pdf_ocr_single_page(
            pdf_path,
            fallback_image_path,
            page_1based,
            lang,
            quality_override,
            model_tier_override,
        )
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (
            pdf_path,
            fallback_image_path,
            page_1based,
            lang,
            quality_override,
            model_tier_override,
        );
        Err("Android on-device OCR is only available on Android.".to_string())
    }
}

#[cfg(target_os = "android")]
mod engine {
    use super::{
        current_runtime_config, det_model_path, download_pack_internal, find_tier_pack_files,
        is_nonempty_file, is_tier_pack_installed, pack_dict_path, pack_id_for_lang, pack_rec_path,
        tier_det_path, tier_dict_path, tier_rec_path, OcrRuntimeConfig,
    };
    use crate::model::{OcrWordBox, PdfOcrPage};
    use image::imageops::{crop_imm, resize, FilterType};
    use image::metadata::Orientation;
    use image::{DynamicImage, ImageDecoder as _, ImageReader, Limits, RgbImage};
    use mnn_sys_lite::MnnEngine;
    use std::fs;
    use std::io::Cursor;
    use std::ops::{Deref, DerefMut};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};
    use unicode_segmentation::UnicodeSegmentation;

    const ENGINE_NAME_V5: &str = "android-mnn-ppocrv5";
    const ENGINE_NAME_V6_SMALL: &str = "android-mnn-ppocrv6-small";
    const ENGINE_NAME_V6_MEDIUM: &str = "android-mnn-ppocrv6-medium";
    const BOUNDS_VERSION: &str = "ctc-word-v1";
    const MAX_OCR_PAGES: usize = 2_000;
    const MAX_IMAGE_FILE_BYTES: u64 = 64 * 1024 * 1024;
    const MAX_IMAGE_DIMENSION: u32 = 16_384;
    const MAX_IMAGE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;
    const MAX_LINES_PER_PAGE: usize = 512;

    const DET_BIN_THRESH: f32 = 0.30;
    const DET_BOX_SCORE_THRESH: f32 = 0.50;
    const DET_MIN_COMPONENT_DIM: usize = 3;
    const DET_UNCLIP_RATIO: f32 = 1.55;
    const REC_HEIGHT: usize = 48;
    const REC_MIN_LINE_CONF: f32 = 0.20;

    #[derive(Clone, Copy)]
    struct QualityPreset {
        pdf_dpi: u32,
        max_det_side: u32,
        max_work_side: u32,
    }

    fn quality_preset(quality: &str) -> QualityPreset {
        match crate::model::normalize_ocr_quality(quality) {
            "fast" => QualityPreset {
                pdf_dpi: 120,
                max_det_side: 736,
                max_work_side: 1_440,
            },
            "high" => QualityPreset {
                pdf_dpi: 200,
                max_det_side: 1_280,
                max_work_side: 2_560,
            },
            _ => QualityPreset {
                pdf_dpi: 150,
                max_det_side: 960,
                max_work_side: 2_048,
            },
        }
    }

    struct ActiveModel {
        det_path: PathBuf,
        rec_path: PathBuf,
        dict_path: PathBuf,
        engine_name: &'static str,
    }

    struct CachedDet {
        det_path: PathBuf,
        engine: MnnEngine,
    }

    struct CachedRec {
        rec_path: PathBuf,
        dict_path: PathBuf,
        engine: MnnEngine,
        keys: Vec<String>,
    }

    struct EngineCache {
        det: Option<CachedDet>,
        rec: Option<CachedRec>,
    }

    static ENGINE_CACHE: OnceLock<Mutex<EngineCache>> = OnceLock::new();
    static PENDING_EVICT: AtomicBool = AtomicBool::new(false);

    fn cache_lock() -> &'static Mutex<EngineCache> {
        ENGINE_CACHE.get_or_init(|| {
            Mutex::new(EngineCache {
                det: None,
                rec: None,
            })
        })
    }

    struct CacheGuard<'a>(Option<MutexGuard<'a, EngineCache>>);

    impl Deref for CacheGuard<'_> {
        type Target = EngineCache;

        fn deref(&self) -> &Self::Target {
            self.0.as_ref().expect("ENGINE_CACHE lock held")
        }
    }

    impl DerefMut for CacheGuard<'_> {
        fn deref_mut(&mut self) -> &mut Self::Target {
            self.0.as_mut().expect("ENGINE_CACHE lock held")
        }
    }

    impl Drop for CacheGuard<'_> {
        fn drop(&mut self) {
            if let Some(mut guard) = self.0.take() {
                if PENDING_EVICT.swap(false, Ordering::AcqRel) {
                    guard.det = None;
                    guard.rec = None;
                }
                drop(guard);
                if PENDING_EVICT.load(Ordering::Acquire) {
                    evict();
                }
            }
        }
    }

    pub(super) fn evict() {
        let Some(slot) = ENGINE_CACHE.get() else {
            return;
        };
        match slot.try_lock() {
            Ok(mut guard) => {
                guard.det = None;
                guard.rec = None;
                PENDING_EVICT.store(false, Ordering::Release);
            }
            Err(TryLockError::Poisoned(poisoned)) => {
                let mut guard = poisoned.into_inner();
                guard.det = None;
                guard.rec = None;
                PENDING_EVICT.store(false, Ordering::Release);
            }
            Err(TryLockError::WouldBlock) => {
                PENDING_EVICT.store(true, Ordering::Release);
            }
        }
    }

    fn inference_threads() -> usize {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(4)
    }

    fn ensure_pack_ready(
        root: &Path,
        pack_id: &'static str,
        allow_auto_download: bool,
    ) -> Result<(), String> {
        if is_nonempty_file(&det_model_path(root))
            && is_nonempty_file(&pack_rec_path(root, pack_id))
            && is_nonempty_file(&pack_dict_path(root, pack_id))
        {
            return Ok(());
        }
        if allow_auto_download {
            download_pack_internal(pack_id, true)?;
            return Ok(());
        }
        Err(format!(
            "Offline OCR pack for {pack_id} is not installed. Download it in Settings -> Offline OCR."
        ))
    }

    fn resolve_active_model(lang: &str, cfg: &OcrRuntimeConfig) -> Result<ActiveModel, String> {
        let pack_id = pack_id_for_lang(lang);
        let root = crate::store::android_ocr_models_dir()?;
        let v6_universal = matches!(pack_id, "latin" | "cjk");

        let selected_tier = match cfg.model_tier.as_str() {
            "medium" if is_tier_pack_installed("v6_medium") => find_tier_pack_files("v6_medium"),
            "v6_small" if is_tier_pack_installed("v6_small") => find_tier_pack_files("v6_small"),
            _ => None,
        };

        if let Some(tier) = selected_tier {
            let det_path = tier_det_path(&root, tier);
            let engine_name = if tier.id == "v6_medium" {
                ENGINE_NAME_V6_MEDIUM
            } else {
                ENGINE_NAME_V6_SMALL
            };
            if v6_universal {
                return Ok(ActiveModel {
                    det_path,
                    rec_path: tier_rec_path(&root, tier),
                    dict_path: tier_dict_path(&root, tier),
                    engine_name,
                });
            }
            let rec_path = pack_rec_path(&root, pack_id);
            let dict_path = pack_dict_path(&root, pack_id);
            if !(is_nonempty_file(&rec_path) && is_nonempty_file(&dict_path)) {
                if cfg.allow_auto_download {
                    download_pack_internal(pack_id, true)?;
                } else {
                    return Err(format!(
                        "Offline OCR pack for {pack_id} is not installed. Download it in Settings -> Offline OCR."
                    ));
                }
            }
            return Ok(ActiveModel {
                det_path,
                rec_path,
                dict_path,
                engine_name,
            });
        }

        ensure_pack_ready(&root, pack_id, cfg.allow_auto_download)?;
        Ok(ActiveModel {
            det_path: det_model_path(&root),
            rec_path: pack_rec_path(&root, pack_id),
            dict_path: pack_dict_path(&root, pack_id),
            engine_name: ENGINE_NAME_V5,
        })
    }

    fn effective_runtime_config(
        quality_override: Option<&str>,
        model_tier_override: Option<&str>,
    ) -> OcrRuntimeConfig {
        let mut cfg = current_runtime_config();
        if let Some(q) = quality_override {
            cfg.quality = crate::model::normalize_ocr_quality(q).to_string();
        }
        if let Some(tier) = model_tier_override {
            cfg.model_tier = crate::model::normalize_ocr_model_tier(tier).to_string();
        }
        cfg
    }

    pub(super) fn pdf_ocr_import(
        path: &Path,
        lang: &str,
        quality_override: Option<&str>,
        model_tier_override: Option<&str>,
    ) -> Result<(String, Vec<PdfOcrPage>, String), String> {
        if crate::import_formats::is_ocr_cancelled() {
            return Err("OCR cancelled.".to_string());
        }
        let cfg = effective_runtime_config(quality_override, model_tier_override);
        let preset = quality_preset(&cfg.quality);
        let model = resolve_active_model(lang, &cfg)?;
        let path_str = path
            .to_str()
            .ok_or_else(|| "Invalid PDF file path.".to_string())?;
        let page_count = crate::android_jni::get_pdf_page_count_android(path_str)?;
        let total_pages = (page_count as usize).min(MAX_OCR_PAGES);
        let mut pages = Vec::with_capacity(total_pages);

        for page_num in 1..=(total_pages as u32) {
            if crate::import_formats::is_ocr_cancelled() {
                return Err("OCR cancelled.".to_string());
            }
            let png_bytes =
                crate::android_jni::render_pdf_page_png_android(path_str, page_num, preset.pdf_dpi)?;
            if crate::import_formats::is_ocr_cancelled() {
                return Err("OCR cancelled.".to_string());
            }
            let page = ocr_image_bytes(&png_bytes, &model, preset)?;
            pages.push(page);
        }

        let full_text = pages
            .iter()
            .map(|page| crate::import_formats::sanitize_pdf_page_text(&page.text))
            .collect::<Vec<_>>()
            .join(crate::import_formats::PDF_PAGE_SEPARATOR);
        if full_text.trim().is_empty() {
            return Err("OCR did not find readable text in this PDF".to_string());
        }
        Ok((full_text, pages, model.engine_name.to_string()))
    }

    pub(super) fn image_ocr_import(
        path: &Path,
        lang: &str,
        quality_override: Option<&str>,
        model_tier_override: Option<&str>,
    ) -> Result<(String, Vec<PdfOcrPage>, String), String> {
        if crate::import_formats::is_ocr_cancelled() {
            return Err("OCR cancelled.".to_string());
        }
        let cfg = effective_runtime_config(quality_override, model_tier_override);
        let preset = quality_preset(&cfg.quality);
        let model = resolve_active_model(lang, &cfg)?;
        let meta = fs::metadata(path).map_err(|e| format!("Could not open image file: {e}"))?;
        if meta.len() > MAX_IMAGE_FILE_BYTES {
            return Err("Image file exceeds the 64 MB OCR size limit.".to_string());
        }
        let bytes = fs::read(path).map_err(|e| format!("Could not read image file: {e}"))?;
        if crate::import_formats::is_ocr_cancelled() {
            return Err("OCR cancelled.".to_string());
        }
        let page = ocr_image_bytes(&bytes, &model, preset)?;
        if page.text.trim().is_empty() {
            return Err("OCR did not find readable text in this image".to_string());
        }
        Ok((page.text.clone(), vec![page], model.engine_name.to_string()))
    }

    pub(super) fn pdf_ocr_single_page(
        pdf_path: Option<&Path>,
        fallback_image_path: Option<&Path>,
        page_1based: u32,
        lang: &str,
        quality_override: Option<&str>,
        model_tier_override: Option<&str>,
    ) -> Result<(PdfOcrPage, String), String> {
        if crate::import_formats::is_ocr_cancelled() {
            return Err("OCR cancelled.".to_string());
        }
        let cfg = effective_runtime_config(quality_override, model_tier_override);
        let preset = quality_preset(&cfg.quality);
        let model = resolve_active_model(lang, &cfg)?;
        let bytes = if let Some(pdf) = pdf_path.filter(|p| p.is_file()) {
            let path_str = pdf
                .to_str()
                .ok_or_else(|| "Invalid PDF file path.".to_string())?;
            crate::android_jni::render_pdf_page_png_android(path_str, page_1based.max(1), preset.pdf_dpi)?
        } else if let Some(img) = fallback_image_path.filter(|p| p.is_file()) {
            let meta = fs::metadata(img).map_err(|e| format!("Could not open image file: {e}"))?;
            if meta.len() > MAX_IMAGE_FILE_BYTES {
                return Err("Image file exceeds the 64 MB OCR size limit.".to_string());
            }
            fs::read(img).map_err(|e| format!("Could not read image file: {e}"))?
        } else {
            return Err(
                "Source PDF file and cached page image are unavailable for OCR regeneration."
                    .to_string(),
            );
        };
        if crate::import_formats::is_ocr_cancelled() {
            return Err("OCR cancelled.".to_string());
        }
        let page = ocr_image_bytes(&bytes, &model, preset)?;
        if page.text.trim().is_empty() {
            return Err("OCR did not find readable text on this page".to_string());
        }
        Ok((page, model.engine_name.to_string()))
    }

    fn load_dict(path: &Path) -> Result<Vec<String>, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read OCR dictionary {}: {e}", path.display()))?;
        let mut lines: Vec<&str> = raw
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .collect();
        if lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        if lines.is_empty() {
            return Err(format!("OCR dictionary {} is empty", path.display()));
        }
        let mut keys = Vec::with_capacity(lines.len() + 2);
        keys.push(String::new()); // index 0 = CTC blank
        for line in lines {
            keys.push(line.to_string());
        }
        keys.push(" ".to_string()); // PaddleOCR use_space_char trailing space
        Ok(keys)
    }

    fn to_rgb_on_white(img: DynamicImage) -> RgbImage {
        if !img.color().has_alpha() {
            return img.to_rgb8();
        }
        let rgba = img.to_rgba8();
        let (w, h) = rgba.dimensions();
        let mut out = RgbImage::new(w, h);
        for (dst, src) in out.pixels_mut().zip(rgba.pixels()) {
            let [r, g, b, a] = src.0;
            let alpha = u16::from(a);
            let inv = 255u16 - alpha;
            dst.0 = [
                ((u16::from(r) * alpha + 255 * inv + 127) / 255) as u8,
                ((u16::from(g) * alpha + 255 * inv + 127) / 255) as u8,
                ((u16::from(b) * alpha + 255 * inv + 127) / 255) as u8,
            ];
        }
        out
    }

    fn decode_image(bytes: &[u8], max_work_side: u32) -> Result<(RgbImage, u32, u32), String> {
        let mut reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| format!("Could not identify image format: {e}"))?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
        limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
        limits.max_alloc = Some(MAX_IMAGE_ALLOC_BYTES);
        reader.limits(limits);

        let mut decoder = reader
            .into_decoder()
            .map_err(|e| format!("Could not decode image header: {e}"))?;
        let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
        let mut dynamic = DynamicImage::from_decoder(decoder)
            .map_err(|e| format!("Could not decode image: {e}"))?;
        dynamic.apply_orientation(orientation);

        let orig_w = dynamic.width().max(1);
        let orig_h = dynamic.height().max(1);
        let rgb = to_rgb_on_white(dynamic);
        let max_side = orig_w.max(orig_h);
        let work_rgb = if max_side > max_work_side {
            let scale = max_work_side as f32 / max_side as f32;
            let new_w = ((orig_w as f32 * scale).round() as u32).max(1);
            let new_h = ((orig_h as f32 * scale).round() as u32).max(1);
            resize(&rgb, new_w, new_h, FilterType::Triangle)
        } else {
            rgb
        };
        Ok((work_rgb, orig_w, orig_h))
    }

    #[derive(Clone, Copy)]
    struct DetBox {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    }

    fn detect_lines(
        det_engine: &mut MnnEngine,
        work_rgb: &RgbImage,
        max_det_side: u32,
    ) -> Result<Vec<DetBox>, String> {
        let (work_w, work_h) = work_rgb.dimensions();
        let max_side = work_w.max(work_h);
        let (resized_w, resized_h, det_rgb_owned) = if max_side > max_det_side {
            let scale = max_det_side as f32 / max_side as f32;
            let rw = ((work_w as f32 * scale).round() as u32).max(1);
            let rh = ((work_h as f32 * scale).round() as u32).max(1);
            (rw, rh, Some(resize(work_rgb, rw, rh, FilterType::Triangle)))
        } else {
            (work_w, work_h, None)
        };
        let det_rgb: &RgbImage = det_rgb_owned.as_ref().unwrap_or(work_rgb);

        let det_w = (((resized_w + 31) / 32) * 32).max(32) as usize;
        let det_h = (((resized_h + 31) / 32) * 32).max(32) as usize;
        let plane = det_h * det_w;
        let mut input = vec![0.0f32; 3 * plane];

        const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
        const STD: [f32; 3] = [0.229, 0.224, 0.225];
        for y in 0..resized_h as usize {
            let row_off = y * det_w;
            for x in 0..resized_w as usize {
                let [r, g, b] = det_rgb.get_pixel(x as u32, y as u32).0;
                let idx = row_off + x;
                input[idx] = (r as f32 / 255.0 - MEAN[0]) / STD[0];
                input[plane + idx] = (g as f32 / 255.0 - MEAN[1]) / STD[1];
                input[2 * plane + idx] = (b as f32 / 255.0 - MEAN[2]) / STD[2];
            }
        }
        drop(det_rgb_owned);

        let output = det_engine.run_nchw(&input, &[1, 3, det_h, det_w])?;
        let (map_h, map_w) = match output.shape.as_slice() {
            [_, _, h, w] => (*h, *w),
            [_, h, w] => (*h, *w),
            [h, w] => (*h, *w),
            other => {
                return Err(format!("Unexpected OCR detector output shape: {other:?}"));
            }
        };
        if map_h == 0 || map_w == 0 || output.data.len() < map_h * map_w {
            return Ok(Vec::new());
        }

        let valid_w = (((resized_w as f32 * map_w as f32) / det_w as f32).ceil() as usize)
            .clamp(1, map_w);
        let valid_h = (((resized_h as f32 * map_h as f32) / det_h as f32).ceil() as usize)
            .clamp(1, map_h);
        let map_to_work_x = (det_w as f32 / map_w as f32) * (work_w as f32 / resized_w as f32);
        let map_to_work_y = (det_h as f32 / map_h as f32) * (work_h as f32 / resized_h as f32);

        let mut visited = vec![false; valid_h * valid_w];
        let mut stack: Vec<(usize, usize)> = Vec::new();
        let mut boxes: Vec<DetBox> = Vec::new();

        for sy in 0..valid_h {
            for sx in 0..valid_w {
                let v_idx = sy * valid_w + sx;
                if visited[v_idx] {
                    continue;
                }
                let p0 = output.data[sy * map_w + sx];
                if !p0.is_finite() || p0 < DET_BIN_THRESH {
                    continue;
                }

                visited[v_idx] = true;
                stack.clear();
                stack.push((sx, sy));

                let mut min_x = sx;
                let mut max_x = sx;
                let mut min_y = sy;
                let mut max_y = sy;
                let mut count: usize = 0;
                let mut prob_sum: f32 = 0.0;

                while let Some((cx, cy)) = stack.pop() {
                    let prob = output.data[cy * map_w + cx];
                    count += 1;
                    prob_sum += prob;
                    if cx < min_x {
                        min_x = cx;
                    }
                    if cx > max_x {
                        max_x = cx;
                    }
                    if cy < min_y {
                        min_y = cy;
                    }
                    if cy > max_y {
                        max_y = cy;
                    }

                    let ny_start = cy.saturating_sub(1);
                    let ny_end = (cy + 1).min(valid_h - 1);
                    let nx_start = cx.saturating_sub(1);
                    let nx_end = (cx + 1).min(valid_w - 1);
                    for ny in ny_start..=ny_end {
                        let v_row = ny * valid_w;
                        let m_row = ny * map_w;
                        for nx in nx_start..=nx_end {
                            let n_vidx = v_row + nx;
                            if visited[n_vidx] {
                                continue;
                            }
                            let np = output.data[m_row + nx];
                            if np.is_finite() && np >= DET_BIN_THRESH {
                                visited[n_vidx] = true;
                                stack.push((nx, ny));
                            }
                        }
                    }
                }

                let comp_w = max_x - min_x + 1;
                let comp_h = max_y - min_y + 1;
                if comp_w < DET_MIN_COMPONENT_DIM || comp_h < DET_MIN_COMPONENT_DIM || count < 9 {
                    continue;
                }
                let mean_prob = prob_sum / count as f32;
                if mean_prob < DET_BOX_SCORE_THRESH {
                    continue;
                }

                let fw = comp_w as f32;
                let fh = comp_h as f32;
                let area = fw * fh;
                let perimeter = 2.0 * (fw + fh);
                let pad = (area * DET_UNCLIP_RATIO) / perimeter.max(1.0);

                let mx0 = (min_x as f32 - pad).clamp(0.0, valid_w as f32);
                let my0 = (min_y as f32 - pad).clamp(0.0, valid_h as f32);
                let mx1 = ((max_x + 1) as f32 + pad).clamp(mx0, valid_w as f32);
                let my1 = ((max_y + 1) as f32 + pad).clamp(my0, valid_h as f32);

                let wx0 = (mx0 * map_to_work_x).clamp(0.0, work_w as f32);
                let wy0 = (my0 * map_to_work_y).clamp(0.0, work_h as f32);
                let wx1 = (mx1 * map_to_work_x).clamp(wx0, work_w as f32);
                let wy1 = (my1 * map_to_work_y).clamp(wy0, work_h as f32);
                let ww = wx1 - wx0;
                let wh = wy1 - wy0;
                if ww >= 4.0 && wh >= 4.0 {
                    boxes.push(DetBox {
                        x: wx0,
                        y: wy0,
                        w: ww,
                        h: wh,
                    });
                    if boxes.len() >= MAX_LINES_PER_PAGE {
                        break;
                    }
                }
            }
            if boxes.len() >= MAX_LINES_PER_PAGE {
                break;
            }
        }

        sort_reading_order(&mut boxes);
        Ok(boxes)
    }

    fn sort_reading_order(boxes: &mut Vec<DetBox>) {
        if boxes.len() <= 1 {
            return;
        }
        boxes.sort_by(|a, b| {
            let cy_a = a.y + a.h * 0.5;
            let cy_b = b.y + b.h * 0.5;
            cy_a.total_cmp(&cy_b).then_with(|| a.x.total_cmp(&b.x))
        });

        let mut rows: Vec<(f32, f32, Vec<DetBox>)> = Vec::new();
        for b in boxes.drain(..) {
            let cy = b.y + b.h * 0.5;
            if let Some((row_cy, row_min_h, row_items)) = rows.last_mut() {
                let tol = 0.55 * row_min_h.min(b.h);
                if (cy - *row_cy).abs() <= tol {
                    let n = row_items.len() as f32;
                    *row_cy = (*row_cy * n + cy) / (n + 1.0);
                    *row_min_h = row_min_h.min(b.h);
                    row_items.push(b);
                    continue;
                }
            }
            rows.push((cy, b.h, vec![b]));
        }

        for (_, _, mut row_items) in rows {
            row_items.sort_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)));
            boxes.extend(row_items);
        }
    }

    struct EmittedChar {
        ch: char,
        prob: f32,
        at: f32,
    }

    fn recognize_line(
        rec_engine: &mut MnnEngine,
        keys: &[String],
        work_rgb: &RgbImage,
        line: DetBox,
        max_work_side: u32,
    ) -> Result<Vec<EmittedChar>, String> {
        let (work_w, work_h) = work_rgb.dimensions();
        let cx = (line.x.floor() as i32).clamp(0, work_w.saturating_sub(1) as i32) as u32;
        let cy = (line.y.floor() as i32).clamp(0, work_h.saturating_sub(1) as i32) as u32;
        let cx2 = ((line.x + line.w).ceil() as u32).clamp((cx + 1).min(work_w), work_w);
        let cy2 = ((line.y + line.h).ceil() as u32).clamp((cy + 1).min(work_h), work_h);
        let cw = cx2.saturating_sub(cx).max(1);
        let ch = cy2.saturating_sub(cy).max(1);

        let cropped = crop_imm(work_rgb, cx, cy, cw, ch).to_image();
        let w_exact = (((cw as f32 * REC_HEIGHT as f32) / ch as f32).round() as usize)
            .clamp(8, max_work_side as usize);
        let w_pad = (((w_exact + 15) / 16) * 16).max(32);
        let content_fraction = (w_exact as f32 / w_pad as f32).clamp(0.01, 1.0);

        let resized = resize(&cropped, w_exact as u32, REC_HEIGHT as u32, FilterType::CatmullRom);
        let plane = REC_HEIGHT * w_pad;
        let mut input = vec![0.0f32; 3 * plane];
        for y in 0..REC_HEIGHT {
            let row_off = y * w_pad;
            for x in 0..w_exact {
                let [r, g, b] = resized.get_pixel(x as u32, y as u32).0;
                let idx = row_off + x;
                input[idx] = (r as f32 / 255.0 - 0.5) / 0.5;
                input[plane + idx] = (g as f32 / 255.0 - 0.5) / 0.5;
                input[2 * plane + idx] = (b as f32 / 255.0 - 0.5) / 0.5;
            }
        }

        let output = rec_engine.run_nchw(&input, &[1, 3, REC_HEIGHT, w_pad])?;
        let (d0, d1) = match output.shape.as_slice() {
            [_, a, b] => (*a, *b),
            [a, b] => (*a, *b),
            other => {
                return Err(format!("Unexpected OCR recognizer output shape: {other:?}"));
            }
        };
        if d0 == 0 || d1 == 0 || output.data.len() < d0 * d1 {
            return Ok(Vec::new());
        }

        let dict_len = keys.len();
        let transposed = if d1.abs_diff(dict_len) <= 2 {
            false
        } else if d0.abs_diff(dict_len) <= 2 {
            true
        } else {
            d0 > d1 && d0 > 100
        };
        let (steps, classes) = if transposed { (d1, d0) } else { (d0, d1) };

        let mut emitted = Vec::new();
        let mut prev_idx = 0usize;

        for t in 0..steps {
            let mut best_idx = 0usize;
            let mut best_val = f32::NEG_INFINITY;
            let mut min_val = f32::INFINITY;
            let mut sum_val = 0.0f32;

            if !transposed {
                let row = &output.data[t * classes..(t + 1) * classes];
                for (c, &v) in row.iter().enumerate() {
                    if !v.is_finite() {
                        continue;
                    }
                    if v > best_val {
                        best_val = v;
                        best_idx = c;
                    }
                    if v < min_val {
                        min_val = v;
                    }
                    sum_val += v;
                }
            } else {
                for c in 0..classes {
                    let v = output.data[c * steps + t];
                    if !v.is_finite() {
                        continue;
                    }
                    if v > best_val {
                        best_val = v;
                        best_idx = c;
                    }
                    if v < min_val {
                        min_val = v;
                    }
                    sum_val += v;
                }
            }

            if !best_val.is_finite() {
                prev_idx = 0;
                continue;
            }

            if best_idx != 0 && best_idx != prev_idx {
                if let Some(token) = keys.get(best_idx) {
                    if !token.is_empty() {
                        let already_probs = min_val >= -1e-3
                            && best_val <= 1.0 + 1e-3
                            && (sum_val - 1.0).abs() < 0.05;
                        let prob = if already_probs {
                            best_val.clamp(0.0, 1.0)
                        } else {
                            let mut denom = 0.0f32;
                            if !transposed {
                                for &v in &output.data[t * classes..(t + 1) * classes] {
                                    if v.is_finite() {
                                        denom += (v - best_val).exp();
                                    }
                                }
                            } else {
                                for c in 0..classes {
                                    let v = output.data[c * steps + t];
                                    if v.is_finite() {
                                        denom += (v - best_val).exp();
                                    }
                                }
                            }
                            if denom.is_finite() && denom > 0.0 {
                                (1.0 / denom).clamp(0.0, 1.0)
                            } else {
                                0.0
                            }
                        };

                        let at = (((t as f32 + 0.5) / steps as f32) / content_fraction)
                            .clamp(0.0, 1.0);
                        for ch in token.chars() {
                            emitted.push(EmittedChar { ch, prob, at });
                        }
                    }
                }
            }
            prev_idx = best_idx;
        }

        Ok(emitted)
    }

    fn median_half_advance(emitted: &[EmittedChar]) -> f32 {
        let mut deltas: Vec<f32> = emitted
            .windows(2)
            .map(|pair| pair[1].at - pair[0].at)
            .filter(|&d| d > 1e-4)
            .collect();
        if deltas.is_empty() {
            return (0.5 / emitted.len().max(1) as f32).clamp(0.05, 0.5);
        }
        deltas.sort_by(f32::total_cmp);
        let med = deltas[deltas.len() / 2];
        (med * 0.5).clamp(0.005, 0.25)
    }

    fn ocr_image_bytes(
        bytes: &[u8],
        model: &ActiveModel,
        preset: QualityPreset,
    ) -> Result<PdfOcrPage, String> {
        let (work_rgb, orig_w, orig_h) = decode_image(bytes, preset.max_work_side)?;
        let (work_w, work_h) = work_rgb.dimensions();
        let scale_x = orig_w as f64 / work_w.max(1) as f64;
        let scale_y = orig_h as f64 / work_h.max(1) as f64;

        let threads = inference_threads();

        let mut cache = CacheGuard(Some(cache_lock().lock().unwrap_or_else(|e| e.into_inner())));
        let need_det_reload = cache
            .det
            .as_ref()
            .is_none_or(|cached| cached.det_path != model.det_path);
        if need_det_reload {
            cache.det = None; // Drop old detector before loading new one to cap peak RAM.
            let engine = MnnEngine::from_file(&model.det_path, threads, true, false)?;
            cache.det = Some(CachedDet {
                det_path: model.det_path.clone(),
                engine,
            });
        }
        let need_rec_reload = cache.rec.as_ref().is_none_or(|cached| {
            cached.rec_path != model.rec_path || cached.dict_path != model.dict_path
        });
        if need_rec_reload {
            cache.rec = None; // Drop old recognizer before loading new one to cap peak RAM.
            let keys = load_dict(&model.dict_path)?;
            let engine = MnnEngine::from_file(&model.rec_path, threads, true, false)?;
            cache.rec = Some(CachedRec {
                rec_path: model.rec_path.clone(),
                dict_path: model.dict_path.clone(),
                engine,
                keys,
            });
        }

        let EngineCache { det, rec } = &mut *cache;
        let det_engine = &mut det
            .as_mut()
            .ok_or_else(|| "OCR detector engine not initialized.".to_string())?
            .engine;
        let cached_rec = rec
            .as_mut()
            .ok_or_else(|| "OCR recognizer engine not initialized.".to_string())?;

        let det_boxes = detect_lines(det_engine, &work_rgb, preset.max_det_side)?;
        let mut words: Vec<OcrWordBox> = Vec::new();
        let mut lines: Vec<OcrWordBox> = Vec::new();
        let mut text_lines: Vec<String> = Vec::new();

        for line_box in det_boxes {
            if crate::import_formats::is_ocr_cancelled() {
                return Err("OCR cancelled.".to_string());
            }
            let emitted = recognize_line(
                &mut cached_rec.engine,
                &cached_rec.keys,
                &work_rgb,
                line_box,
                preset.max_work_side,
            )?;
            if emitted.is_empty() {
                continue;
            }
            let raw_text: String = emitted.iter().map(|e| e.ch).collect();
            let trimmed = raw_text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let line_conf = emitted.iter().map(|e| e.prob).sum::<f32>() / emitted.len() as f32;
            if line_conf < REC_MIN_LINE_CONF {
                continue;
            }

            let lx = (line_box.x as f64 * scale_x).clamp(0.0, orig_w as f64);
            let ly = (line_box.y as f64 * scale_y).clamp(0.0, orig_h as f64);
            let lw = (line_box.w as f64 * scale_x)
                .max(2.0)
                .min((orig_w as f64 - lx).max(2.0));
            let lh = (line_box.h as f64 * scale_y)
                .max(2.0)
                .min((orig_h as f64 - ly).max(2.0));

            let half_adv = median_half_advance(&emitted);
            let mut char_idx = 0usize;
            for segment in raw_text.split_word_bounds() {
                let seg_chars = segment.chars().count();
                let c0 = char_idx;
                let c1 = char_idx + seg_chars;
                char_idx = c1;
                if seg_chars == 0 || !segment.chars().any(char::is_alphanumeric) {
                    continue;
                }
                let seg_slice = &emitted[c0..c1];
                let left_pad = if c0 > 0 {
                    ((seg_slice[0].at - emitted[c0 - 1].at) * 0.5).clamp(0.002, half_adv)
                } else {
                    half_adv
                };
                let right_pad = if c1 < emitted.len() {
                    ((emitted[c1].at - seg_slice[seg_chars - 1].at) * 0.5).clamp(0.002, half_adv)
                } else {
                    half_adv
                };
                let norm_x0 = (seg_slice[0].at - left_pad).clamp(0.0, 1.0);
                let norm_x1 = (seg_slice[seg_chars - 1].at + right_pad).clamp(norm_x0, 1.0);
                let x0 = (lx + lw * norm_x0 as f64).clamp(0.0, orig_w as f64);
                let x1 = (lx + lw * norm_x1 as f64).clamp(x0, orig_w as f64);
                let avg_prob =
                    seg_slice.iter().map(|e| e.prob as f64).sum::<f64>() / seg_chars as f64;

                words.push(OcrWordBox {
                    text: segment.to_string(),
                    x: x0,
                    y: ly,
                    width: (x1 - x0).max(2.0),
                    height: lh.max(2.0),
                    confidence: Some(avg_prob.clamp(0.0, 1.0)),
                });
            }

            lines.push(OcrWordBox {
                text: trimmed.to_string(),
                x: lx,
                y: ly,
                width: lw,
                height: lh,
                confidence: Some(line_conf.clamp(0.0, 1.0) as f64),
            });
            text_lines.push(trimmed.to_string());
        }

        Ok(PdfOcrPage {
            image_name: String::new(),
            width: orig_w as f64,
            height: orig_h as f64,
            text: text_lines.join("\n"),
            corrected_text: None,
            words,
            lines,
            bounds_version: BOUNDS_VERSION.to_string(),
        })
    }
}
