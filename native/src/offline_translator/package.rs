use std::fs;
use std::io::{Read, Write};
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
    if pkg.links.is_empty() {
        return Err(format!(
            "model package {}->{} has no download links",
            pkg.from_code, pkg.to_code
        ));
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(300))
        .timeout(Duration::from_secs(3600))
        .build();
    let mut last_err = String::new();
    let mut downloaded_tmp: Option<tempfile::NamedTempFile> = None;
    for link in &pkg.links {
        if !link.starts_with("https://") {
            last_err = format!("refusing non-HTTPS link {link}");
            continue;
        }
        let response = match agent
            .get(link)
            .set("User-Agent", "WordHunter-Native")
            .call()
        {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("failed to download {link}: {e}");
                continue;
            }
        };
        let mut tmp = tempfile::NamedTempFile::new_in(&target).map_err(|e| e.to_string())?;
        let mut reader = response.into_reader().take(MAX_PACKAGE_DOWNLOAD + 1);
        let mut written = 0u64;
        let mut buf = [0u8; 64 * 1024];
        let copy_res = (|| -> Result<(), String> {
            loop {
                let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                written = written.saturating_add(n as u64);
                if written > MAX_PACKAGE_DOWNLOAD {
                    return Err("model package is too large (max 400 MB)".to_string());
                }
                tmp.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            }
            tmp.flush().map_err(|e| e.to_string())?;
            Ok(())
        })();
        match copy_res {
            Ok(()) => {
                downloaded_tmp = Some(tmp);
                break;
            }
            Err(e) => {
                last_err = e;
            }
        }
    }
    let tmp = downloaded_tmp.ok_or_else(|| {
        if last_err.is_empty() {
            format!("failed to download package {}->{}", pkg.from_code, pkg.to_code)
        } else {
            last_err
        }
    })?;
    extract_package_from_file(tmp.path(), &target)?;
    Ok(true)
}

fn extract_package_from_file(zip_path: &Path, target: &Path) -> Result<(), String> {
    const MAX_ENTRIES: usize = 2_000;
    const MAX_TOTAL_SIZE: u64 = 600_000_000;
    let staging = tempfile::tempdir_in(target).map_err(|e| e.to_string())?;
    let zip_file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = ZipArchive::new(zip_file).map_err(|e| e.to_string())?;
    if archive.len() > MAX_ENTRIES {
        return Err(format!(
            "model package contains too many files (max {MAX_ENTRIES})"
        ));
    }
    let mut total_written = 0u64;
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|e| e.to_string())?;
        if file
            .unix_mode()
            .is_some_and(|mode| (mode & 0o170000) == 0o120000)
        {
            return Err(format!("symlink not allowed in model package: {}", file.name()));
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
        let remaining = MAX_TOTAL_SIZE.saturating_sub(total_written);
        let mut output = fs::File::create(&destination).map_err(|e| e.to_string())?;
        let copied = std::io::copy(&mut file.by_ref().take(remaining + 1), &mut output)
            .map_err(|e| e.to_string())?;
        if copied > remaining {
            return Err("model package exceeds maximum extracted size (600 MB)".to_string());
        }
        total_written = total_written.saturating_add(copied);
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
        if destination.join("model").join("model.bin").is_file() {
            return Err("model package already exists".to_string());
        }
        // Replace broken partial install missing model/model.bin.
        fs::remove_dir_all(&destination).map_err(|e| e.to_string())?;
    }
    fs::rename(package, destination).map_err(|e| e.to_string())?;
    Ok(())
}
