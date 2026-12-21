//! Bundled "Word Hunter Originals" starter catalog (60 books + SVG covers
//! across 12 learning languages), packed at build time from `src/web/books/`.

use crate::model::TextDoc;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::{Arc, Mutex, OnceLock};

const STARTER_BOOKS_ZIP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/starter-books.zip"));

#[derive(Debug, Clone, Deserialize)]
pub struct StarterBookMeta {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub author: String,
    pub lang: String,
    #[serde(default)]
    pub level: String,
    #[serde(default)]
    pub blurb: String,
    #[serde(default, rename = "localPath")]
    pub local_path: String,
    #[serde(default, rename = "coverPath")]
    pub cover_path: String,
    #[serde(default)]
    pub source: String,
}

fn read_zip_entry(entry_name: &str) -> Option<Vec<u8>> {
    let cursor = Cursor::new(STARTER_BOOKS_ZIP);
    let mut archive = zip::ZipArchive::new(cursor).ok()?;
    let mut file = archive.by_name(entry_name).ok()?;
    let mut out = Vec::with_capacity(file.size() as usize);
    file.read_to_end(&mut out).ok()?;
    Some(out)
}

pub fn catalog() -> &'static [StarterBookMeta] {
    static CATALOG: OnceLock<Vec<StarterBookMeta>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let Some(bytes) = read_zip_entry("index.json") else {
            return Vec::new();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    })
}

pub fn for_lang(lang: &str) -> Vec<&'static StarterBookMeta> {
    let needle = lang.trim();
    catalog()
        .iter()
        .filter(|b| b.lang.eq_ignore_ascii_case(needle))
        .collect()
}

pub fn find(id: &str) -> Option<&'static StarterBookMeta> {
    catalog().iter().find(|b| b.id == id)
}

pub fn text_for(id: &str) -> Option<Arc<str>> {
    static TEXT_CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<str>>>>> = OnceLock::new();
    let cache_lock = TEXT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let cache = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.get(id) {
            return hit.clone();
        }
    }
    let loaded = find(id)
        .and_then(|meta| read_zip_entry(&meta.local_path))
        .map(|bytes| Arc::<str>::from(String::from_utf8_lossy(&bytes).into_owned()));
    let mut cache = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
    cache.insert(id.to_string(), loaded.clone());
    loaded
}

pub fn cover_svg_bytes(cover_path: &str) -> Option<Arc<[u8]>> {
    static COVER_CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<[u8]>>>>> = OnceLock::new();
    let cache_lock = COVER_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let cache = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.get(cover_path) {
            return hit.clone();
        }
    }
    let loaded = read_zip_entry(cover_path).map(Arc::<[u8]>::from);
    let mut cache = cache_lock.lock().unwrap_or_else(|e| e.into_inner());
    cache.insert(cover_path.to_string(), loaded.clone());
    loaded
}

pub fn as_text_doc(id: &str, position_chars: usize) -> Option<TextDoc> {
    let meta = find(id)?;
    let content = text_for(id)?.to_string();
    let cover_url = if meta.cover_path.trim().is_empty() {
        String::new()
    } else {
        format!("builtin-svg:{}", meta.cover_path)
    };
    Some(TextDoc {
        id: meta.id.clone(),
        title: meta.title.clone(),
        author: if meta.author.trim().is_empty() {
            meta.source.clone()
        } else {
            meta.author.clone()
        },
        language: meta.lang.clone(),
        level: meta.level.clone(),
        tags: Vec::new(),
        cover_url,
        content,
        source_path: String::new(),
        source_url: String::new(),
        page_url: String::new(),
        blurb: meta.blurb.clone(),
        gutenberg_id: None,
        kind: "builtin".to_string(),
        created_at: String::new(),
        updated_at: String::new(),
        position_chars,
        pdf_ocr_pages: Vec::new(),
        pdf_ocr_engine: String::new(),
        source: String::new(),
        text_url: String::new(),
        experimental: false,
    })
}
