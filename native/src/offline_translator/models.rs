use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::Value;

use super::package::package_roots;
use super::InstalledPack;

pub(crate) fn native_ct2_models() -> Vec<InstalledPack> {
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for root in package_roots() {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let Some((from, to)) = read_model_pair(&dir) else {
                continue;
            };
            let tokenizer = if dir.join("sentencepiece.model").is_file() {
                "sentencepiece"
            } else if dir.join("bpe.model").is_file() {
                "bpe"
            } else {
                continue;
            };
            if dir.join("model").join("model.bin").is_file() {
                let key = format!("{from}:{to}");
                if seen.insert(key) {
                    models.push(InstalledPack {
                        from,
                        to,
                        tokenizer: tokenizer.to_string(),
                        dir,
                    });
                }
            }
        }
    }
    models.sort_by(|a, b| a.from.cmp(&b.from).then_with(|| a.to.cmp(&b.to)));
    models
}

pub(crate) fn find_model_dir(from: &str, to: &str) -> Option<PathBuf> {
    for root in package_roots() {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let dir = entry.path();
            if !dir.is_dir() || !dir.join("model").join("model.bin").is_file() {
                continue;
            }
            if let Some((model_from, model_to)) = read_model_pair(&dir) {
                if model_from == from && model_to == to {
                    return Some(dir);
                }
            }
        }
    }
    None
}

fn read_model_pair(dir: &Path) -> Option<(String, String)> {
    let metadata = fs::read_to_string(dir.join("metadata.json")).ok()?;
    let value = serde_json::from_str::<Value>(&metadata).ok()?;
    Some((
        value.get("from_code")?.as_str()?.to_string(),
        value.get("to_code")?.as_str()?.to_string(),
    ))
}

pub(crate) fn clean_translation(value: String) -> String {
    let mut cleaned = value
        .replace("\\n", "\n")
        .replace("\\t", " ")
        .replace('▁', " ")
        .replace("<unk>", "");
    let patterns = [
        r"\{[A-Z]:\s*[^\{\}]{0,120}\}",
        r"\{\s*\d+\s*\}",
        r"\{\s*[A-Za-z0-9_$:;.,#@/\- ]{1,80}\s*\}",
        r"^\s*[/\\|]+\s*",
    ];
    for pattern in patterns {
        if let Ok(regex) = Regex::new(pattern) {
            cleaned = regex.replace_all(&cleaned, "").to_string();
        }
    }
    for (pattern, replacement) in [
        (r"[^\S\n]+([,.;:!?])", "$1"),
        (r"[^\S\n]+'", "'"),
        (r"[^\S\n]+", " "),
        (r" ?\n ?", "\n"),
        (r"\n{3,}", "\n\n"),
    ] {
        if let Ok(regex) = Regex::new(pattern) {
            cleaned = regex.replace_all(&cleaned, replacement).to_string();
        }
    }
    cleaned.trim().to_string()
}
