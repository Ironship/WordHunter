//! Single-file YAML persistence for the experiment.

use crate::model::{seed_data, AppData};
use std::path::PathBuf;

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
