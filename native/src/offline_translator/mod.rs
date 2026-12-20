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
    models::native_ct2_models()
}

#[cfg(target_os = "android")]
pub fn installed_packs() -> Vec<InstalledPack> {
    Vec::new()
}

#[cfg(not(target_os = "android"))]
pub fn has_pack_or_pivot(from: &str, to: &str) -> bool {
    if models::find_model_dir(from, to).is_some() {
        return true;
    }
    from != "en"
        && to != "en"
        && models::find_model_dir(from, "en").is_some()
        && models::find_model_dir("en", to).is_some()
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
    package::install_pair(from, to)
}

#[cfg(target_os = "android")]
pub fn install_pair(_from: &str, _to: &str) -> Result<bool, String> {
    Err("Offline CTranslate2 packs are desktop-only in this build.".to_string())
}

#[cfg(not(target_os = "android"))]
pub fn delete_pack(from: &str, to: &str) -> Result<(), String> {
    let Some(dir) = models::find_model_dir(from, to) else {
        return Err(format!("Pack {from}->{to} is not installed."));
    };
    std::fs::remove_dir_all(dir).map_err(|e| e.to_string())
}

#[cfg(target_os = "android")]
pub fn delete_pack(_from: &str, _to: &str) -> Result<(), String> {
    Err("Offline CTranslate2 packs are desktop-only in this build.".to_string())
}
