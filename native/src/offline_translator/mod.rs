//! Offline CTranslate2 / Argos translation engine (desktop only).
//! Shares `<data_dir>/argos-packages` 1:1 with classic Tauri.

#[cfg(not(target_os = "android"))]
pub(crate) mod bpe;
#[cfg(not(target_os = "android"))]
pub(crate) mod ct2;
#[cfg(not(target_os = "android"))]
pub(crate) mod models;
#[cfg(not(target_os = "android"))]
pub(crate) mod package;

#[derive(Debug, Clone)]
pub struct InstalledPack {
    pub from: String,
    pub to: String,
    pub tokenizer: String,
    pub dir: std::path::PathBuf,
}

#[derive(Debug, Clone)]
pub struct AvailablePack {
    pub from: String,
    pub to: String,
}

#[cfg(not(target_os = "android"))]
static PACKS_CACHE: std::sync::OnceLock<std::sync::Mutex<Option<Vec<InstalledPack>>>> =
    std::sync::OnceLock::new();

/// Normalize language codes for Argos/CTranslate2 (shared across lookup, install, delete, translate).
pub fn norm_argos_lang(code: &str) -> String {
    let lower = code.trim().replace('_', "-").to_ascii_lowercase();
    match lower.as_str() {
        "zh-tw" | "zh-hant" | "zh-hk" | "zh-mo" => "zt".to_string(),
        "no" | "nb-no" => "nb".to_string(),
        _ => lower.split('-').next().unwrap_or("").to_string(),
    }
}

pub fn invalidate_packs_cache() {
    #[cfg(not(target_os = "android"))]
    if let Some(m) = PACKS_CACHE.get() {
        *m.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(not(target_os = "android"))]
pub fn translate_pair(text: &str, from: &str, to: &str) -> Result<String, String> {
    ct2::translate_pair(text, from, to)
}

#[cfg(target_os = "android")]
pub fn translate_pair(_text: &str, _from: &str, _to: &str) -> Result<String, String> {
    Err("Offline CTranslate2 translator is desktop-only in this build.".to_string())
}

#[cfg(not(target_os = "android"))]
pub fn run_worker() -> i32 {
    ct2::run_worker()
}

#[cfg(target_os = "android")]
pub fn run_worker() -> i32 {
    2
}

#[cfg(not(target_os = "android"))]
pub fn installed_packs() -> Vec<InstalledPack> {
    let slot = PACKS_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = g.as_ref() {
        return cached.clone();
    }
    let fresh = models::native_ct2_models();
    *g = Some(fresh.clone());
    fresh
}

#[cfg(target_os = "android")]
pub fn installed_packs() -> Vec<InstalledPack> {
    Vec::new()
}

#[cfg(not(target_os = "android"))]
pub fn has_pack_or_pivot(from: &str, to: &str) -> bool {
    let from = norm_argos_lang(from);
    let to = norm_argos_lang(to);
    if from.is_empty() || to.is_empty() {
        return false;
    }
    if from == to {
        return true;
    }
    let packs = installed_packs();
    let has = |f: &str, t: &str| packs.iter().any(|p| p.from == f && p.to == t);
    let has_with_pb = |f: &str, t: &str| {
        has(f, t) || (f == "pt" && has("pb", t)) || (t == "pt" && has(f, "pb"))
    };
    if has_with_pb(&from, &to) {
        return true;
    }
    from != "en" && to != "en" && has_with_pb(&from, "en") && has_with_pb("en", &to)
}

#[cfg(target_os = "android")]
pub fn has_pack_or_pivot(_from: &str, _to: &str) -> bool {
    false
}

#[cfg(not(target_os = "android"))]
pub fn available_packs() -> Result<Vec<AvailablePack>, String> {
    package::fetch_package_index().map(|items| {
        items
            .into_iter()
            .filter(|p| p.package_type == "translate")
            .map(|p| AvailablePack {
                from: p.from_code,
                to: p.to_code,
            })
            .collect()
    })
}

#[cfg(target_os = "android")]
pub fn available_packs() -> Result<Vec<AvailablePack>, String> {
    Err("Offline CTranslate2 packs are desktop-only in this build.".to_string())
}

#[cfg(not(target_os = "android"))]
pub fn install_pair(from: &str, to: &str) -> Result<bool, String> {
    let from = norm_argos_lang(from);
    let to = norm_argos_lang(to);
    let res = package::install_pair(&from, &to);
    if matches!(res, Ok(true)) {
        invalidate_packs_cache();
    }
    res
}

#[cfg(target_os = "android")]
pub fn install_pair(_from: &str, _to: &str) -> Result<bool, String> {
    Err("Offline CTranslate2 packs are desktop-only in this build.".to_string())
}

#[cfg(not(target_os = "android"))]
pub fn delete_pack(from: &str, to: &str) -> Result<(), String> {
    let from = norm_argos_lang(from);
    let to = norm_argos_lang(to);
    let Some(dir) = models::find_model_dir(&from, &to) else {
        return Err(format!("Pack {from}->{to} is not installed."));
    };
    let res = std::fs::remove_dir_all(dir).map_err(|e| e.to_string());
    if res.is_ok() {
        invalidate_packs_cache();
    }
    res
}

#[cfg(target_os = "android")]
pub fn delete_pack(_from: &str, _to: &str) -> Result<(), String> {
    Err("Offline CTranslate2 packs are desktop-only in this build.".to_string())
}
