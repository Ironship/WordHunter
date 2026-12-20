use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use zip::ZipArchive;

pub const ARGOS_PACKAGE_INDEX_URL: &str =
    "https://raw.githubusercontent.com/argosopentech/argospm-index/main/index.json";
const MAX_PACKAGE_DOWNLOAD: u64 = 400_000_000;

#[derive(Clone, Debug)]
pub(crate) struct ModelPackageInfo {
    pub from_code: String,
    pub to_code: String,
    pub package_type: String,
    pub links: Vec<String>,
}

pub(crate) fn package_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(dir) = crate::store::argos_packages_dir() {
        roots.push(dir);
    }
    roots
}

pub(crate) fn install_pair(from: &str, to: &str) -> Result<bool, String> {
    if from == to {
        return Ok(false);
    }
    let available = fetch_package_index()?;
    if let Some(pkg) = available
        .iter()
        .find(|p| p.package_type == "translate" && p.from_code == from && p.to_code == to)
    {
        return install_package(pkg);
    }
    if from != "en" && to != "en" {
        let p1 = available
            .iter()
            .find(|p| p.package_type == "translate" && p.from_code == from && p.to_code == "en");
        let p2 = available
            .iter()
            .find(|p| p.package_type == "translate" && p.from_code == "en" && p.to_code == to);
        if let (Some(p1), Some(p2)) = (p1, p2) {
            let a = install_package(p1)?;
            let b = install_package(p2)?;
            return Ok(a || b);
        }
    }
    Err(format!(
        "No Argos package (direct or via English pivot) found for {from}->{to}."
    ))
}

pub(crate) fn fetch_package_index() -> Result<Vec<ModelPackageInfo>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .build();
    let response = agent
        .get(ARGOS_PACKAGE_INDEX_URL)
        .set("User-Agent", "WordHunter-Native")
        .call()
        .map_err(|e| e.to_string())?;
    let body = response.into_string().map_err(|e| e.to_string())?;
    let value = serde_json::from_str::<Value>(&body).map_err(|e| e.to_string())?;
    let packages = value
        .as_array()
        .ok_or_else(|| "model package index is not a JSON array".to_string())?
        .iter()
        .filter_map(parse_package_info)
        .collect::<Vec<_>>();
    Ok(packages)
}

fn parse_package_info(value: &Value) -> Option<ModelPackageInfo> {
    let links = value
        .get("links")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some(ModelPackageInfo {
        from_code: value.get("from_code")?.as_str()?.to_string(),
        to_code: value.get("to_code")?.as_str()?.to_string(),
        package_type: value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("translate")
            .to_string(),
        links,
    })
}

fn install_package(pkg: &ModelPackageInfo) -> Result<bool, String> {
    use super::models::find_model_dir;
    if find_model_dir(&pkg.from_code, &pkg.to_code).is_some() {
        return Ok(false);
    }
    let target = crate::store::argos_packages_dir()?;
    let link = pkg.links.first().ok_or_else(|| {
        format!(
            "model package {}->{} has no download links",
            pkg.from_code, pkg.to_code
        )
    })?;
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(300))
        .build();
    let response = agent
        .get(link)
        .set("User-Agent", "WordHunter-Native")
        .call()
        .map_err(|e| format!("failed to download {link}: {e}"))?;
    let mut data = Vec::new();
    response
        .into_reader()
        .take(MAX_PACKAGE_DOWNLOAD + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > MAX_PACKAGE_DOWNLOAD {
        return Err("model package is too large (max 400 MB)".to_string());
    }
    extract_package(&data, &target)?;
    Ok(true)
}

fn extract_package(data: &[u8], target: &Path) -> Result<(), String> {
    const MAX_ENTRIES: usize = 2_000;
    const MAX_TOTAL_SIZE: u64 = 600_000_000;
    let staging = tempfile::tempdir_in(target).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(Cursor::new(data)).map_err(|e| e.to_string())?;
    if archive.len() > MAX_ENTRIES {
        return Err(format!(
            "model package contains too many files (max {MAX_ENTRIES})"
        ));
    }
    let mut total_size = 0u64;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|e| e.to_string())?;
        total_size = total_size.saturating_add(file.size());
        if total_size > MAX_TOTAL_SIZE {
            return Err("model package is too large".to_string());
        }
        let Some(relative) = file.enclosed_name() else {
            return Err(format!("invalid path in model package: {}", file.name()));
        };
        let destination = staging.path().join(relative);
        if file.is_dir() {
            fs::create_dir_all(&destination).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut output = fs::File::create(&destination).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut output).map_err(|e| e.to_string())?;
    }
    let entries = fs::read_dir(staging.path())
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect::<Vec<_>>();
    let package = match entries.as_slice() {
        [entry] if entry.path().is_dir() => entry.path(),
        _ => {
            return Err("model package must contain exactly one top-level directory".to_string());
        }
    };
    let name = package
        .file_name()
        .ok_or_else(|| "invalid model package directory".to_string())?;
    let destination = target.join(name);
    if destination.exists() {
        return Err("model package already exists".to_string());
    }
    fs::rename(package, destination).map_err(|e| e.to_string())?;
    Ok(())
}
