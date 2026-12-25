use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipWriter};

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let books_root = manifest_dir
        .join("..")
        .join("src")
        .join("web")
        .join("books");
    let index_path = books_root.join("index.json");
    let starter_dir = books_root.join("starter");

    println!("cargo:rerun-if-changed={}", index_path.display());
    println!("cargo:rerun-if-changed={}", starter_dir.display());

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let zip_path = out_dir.join("starter-books.zip");
    let file = File::create(&zip_path).expect("failed to create starter-books.zip");
    let mut writer = ZipWriter::new(file);

    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(6))
        .last_modified_time(DateTime::default());

    let index_bytes = fs::read(&index_path).expect("failed to read src/web/books/index.json");
    writer
        .start_file("index.json", options)
        .expect("start index.json");
    writer.write_all(&index_bytes).expect("write index.json");

    let mut entries: Vec<(String, PathBuf)> = fs::read_dir(&starter_dir)
        .expect("failed to read src/web/books/starter")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter_map(|p| {
            let ext = p.extension().and_then(|e| e.to_str())?;
            if !matches!(ext, "txt" | "svg") {
                return None;
            }
            let name = p.file_name()?.to_str()?.to_string();
            Some((name, p))
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, path) in entries {
        println!("cargo:rerun-if-changed={}", path.display());
        let bytes =
            fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let archive_name = format!("books/starter/{name}");
        writer
            .start_file(&archive_name, options)
            .unwrap_or_else(|e| panic!("start {archive_name}: {e}"));
        writer
            .write_all(&bytes)
            .unwrap_or_else(|e| panic!("write {archive_name}: {e}"));
    }

    writer.finish().expect("finish starter-books.zip");
    let _ = Path::new(&zip_path);

    embed_windows_resources(&manifest_dir);

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-z,max-page-size=16384");
        println!("cargo:rustc-cdylib-link-arg=-Wl,-z,common-page-size=16384");
    }
}

#[cfg(windows)]
fn embed_windows_resources(manifest_dir: &Path) {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon_path = manifest_dir
        .join("assets")
        .join("icons")
        .join("icon.ico");
    println!("cargo:rerun-if-changed={}", icon_path.display());
    if icon_path.exists() {
        let mut res = winresource::WindowsResource::new();
        res.set_icon(icon_path.to_str().expect("utf-8 icon path"));
        res.set("ProductName", "Word Hunter");
        res.set("FileDescription", "Word Hunter (Native)");
        res.set("CompanyName", "Ironship");
        res.set("LegalCopyright", "Copyright (c) 2026 Word Hunter contributors");
        res.compile().expect("failed to compile Windows resources");
    }
}

#[cfg(not(windows))]
fn embed_windows_resources(_manifest_dir: &Path) {}
