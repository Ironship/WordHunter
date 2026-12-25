//! Offline translation engines:
//! - Desktop: CTranslate2 / Argos (shares `<data_dir>/argos-packages` 1:1 with classic Tauri)
//! - Android: Mozilla Firefox Translations / Bergamot (`slimt-sys`, `<filesDir>/bergamot-models`)

#[cfg(target_os = "android")]
pub(crate) mod bergamot;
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

static PACKS_CACHE: std::sync::OnceLock<std::sync::Mutex<Option<Vec<InstalledPack>>>> =
    std::sync::OnceLock::new();

/// Normalize language codes for offline translation (shared across lookup, install, delete, translate).
pub fn norm_argos_lang(code: &str) -> String {
    let lower = code.trim().replace('_', "-").to_ascii_lowercase();
    match lower.as_str() {
        "zh-tw" | "zh-hant" | "zh-hk" | "zh-mo" => "zt".to_string(),
        "no" | "nb-no" => "nb".to_string(),
        _ => lower.split('-').next().unwrap_or("").to_string(),
    }
}

pub fn invalidate_packs_cache() {
    if let Some(m) = PACKS_CACHE.get() {
        *m.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Release loaded in-memory translation models (called on Android memory trim).
pub fn evict_cached_models() {
    #[cfg(target_os = "android")]
    bergamot::evict_cached_models();
}

/// Human-readable name of the active offline translation engine.
pub fn engine_display_name() -> &'static str {
    #[cfg(target_os = "android")]
    {
        "Bergamot"
    }
    #[cfg(not(target_os = "android"))]
    {
        "Argos"
    }
}

#[cfg(not(target_os = "android"))]
pub fn translate_pair(text: &str, from: &str, to: &str) -> Result<String, String> {
    ct2::translate_pair(text, from, to)
}

#[cfg(target_os = "android")]
pub fn translate_pair(text: &str, from: &str, to: &str) -> Result<String, String> {
    bergamot::translate_pair(text, from, to)
}

#[cfg(not(target_os = "android"))]
pub fn run_worker() -> i32 {
    ct2::run_worker()
}

#[cfg(target_os = "android")]
pub fn run_worker() -> i32 {
    2
}

pub fn installed_packs() -> Vec<InstalledPack> {
    let slot = PACKS_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = g.as_ref() {
        return cached.clone();
    }
    #[cfg(not(target_os = "android"))]
    let fresh = models::native_ct2_models();
    #[cfg(target_os = "android")]
    let fresh = bergamot::installed_packs();
    *g = Some(fresh.clone());
    fresh
}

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
        has(f, t)
            || (f == "pt" && has("pb", t))
            || (f == "pb" && has("pt", t))
            || (t == "pt" && has(f, "pb"))
            || (t == "pb" && has(f, "pt"))
    };
    if has_with_pb(&from, &to) {
        return true;
    }
    from != "en" && to != "en" && has_with_pb(&from, "en") && has_with_pb("en", &to)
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
    bergamot::available_packs()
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
pub fn install_pair(from: &str, to: &str) -> Result<bool, String> {
    let from = norm_argos_lang(from);
    let to = norm_argos_lang(to);
    let res = bergamot::install_pair(&from, &to);
    if matches!(res, Ok(true)) {
        invalidate_packs_cache();
    }
    res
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
pub fn delete_pack(from: &str, to: &str) -> Result<(), String> {
    let from = norm_argos_lang(from);
    let to = norm_argos_lang(to);
    bergamot::delete_pack(&from, &to)
}
