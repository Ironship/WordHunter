//! Import formats for the native build: EPUB, PDF (text layer, with an OCR
//! fallback for scanned PDFs on desktop), SRT/VTT subtitles, YouTube
//! captions (watch-page scrape with yt-dlp fallback on desktop),
//! MOBI/AZW via Calibre (desktop) and
//! WordHunterWoW SavedVariables (.lua) vocabulary exports.
//!
//! Mirrors the production implementations in `src-tauri` (`ebook/`,
//! `subtitles.rs`, `youtube_captions.rs`, `pdf_text_layer.rs`, `pdf_ocr/`)
//! with simplifications noted where they occur: no watch-page scraping
//! for YouTube. Desktop OCR prefers the system tesseract + pdftoppm
//! pair and otherwise falls back to the production PaddleOCR runner
//! binary (`wordhunter-paddleocr`) when one is found; both paths capture
//! per-page word boxes (`PdfOcrPage`) for the reader overlay.

use crate::model::{OcrWordBox, PdfOcrPage};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
#[cfg(not(target_os = "android"))]
use std::path::PathBuf;
#[cfg(not(target_os = "android"))]
use std::process::{Command, Stdio};
use zip::ZipArchive;

// ---------------------------------------------------------------------------
// EPUB
// ---------------------------------------------------------------------------

/// Extract plain text from an EPUB file.
///
/// Chapter order follows the OPF spine when it can be read cheaply
/// (container.xml -> rootfile -> manifest/spine); otherwise entries are
/// sorted by filename with a numeric-aware (natural) key. Limitation: the
/// fallback order is only as good as the producer's filenames.
pub fn epub_text(path: &Path) -> Result<String, String> {
    epub_text_and_cover(path).map(|(text, _cover, _author)| text)
}

/// Like [`epub_text`], also extracting the cover image as a `data:` URL
/// when the EPUB declares one (production `cover_data_url` rules; see
/// [`epub_cover_data_url`]) and the first `dc:creator` from the OPF
/// metadata (production `find_xml_text(opf, "creator")`; empty when the
/// EPUB declares none). Cover failures yield `None`, never an error,
/// mirroring production's `unwrap_or_default` at its call site.
pub fn epub_text_and_cover(path: &Path) -> Result<(String, Option<String>, String), String> {
    let file = File::open(path).map_err(|e| format!("Could not open EPUB file: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("Invalid EPUB file: {e}"))?;

    let spine = spine_order(&mut archive);
    let mut ordered = if spine.is_empty() {
        html_entries_natural(&mut archive)
    } else {
        spine.clone()
    };

    let mut chapters = Vec::new();
    let mut total_bytes: u64 = 0;
    let mut seen_entries = 0usize;
    for name in &ordered {
        seen_entries += 1;
        if seen_entries > EPUB_MAX_ENTRIES {
            break;
        }
        if let Some(bytes) = read_zip_entry_capped(&mut archive, name, &mut total_bytes) {
            let markup = String::from_utf8_lossy(&bytes);
            let text = extract_xhtml_text(&markup);
            if !text.is_empty() {
                chapters.push(text);
            }
        }
    }

    if chapters.is_empty() && !spine.is_empty() {
        // Mirror production: when the spine yields no text, fall back to an
        // archive scan (natural order here instead of archive order).
        ordered = html_entries_natural(&mut archive)
            .into_iter()
            .filter(|name| !spine.contains(name))
            .collect();
        for name in &ordered {
            seen_entries += 1;
            if seen_entries > EPUB_MAX_ENTRIES {
                break;
            }
            if let Some(bytes) = read_zip_entry_capped(&mut archive, name, &mut total_bytes) {
                let markup = String::from_utf8_lossy(&bytes);
                let text = extract_xhtml_text(&markup);
                if !text.is_empty() {
                    chapters.push(text);
                }
            }
        }
    }

    if chapters.is_empty() {
        return Err("No readable text found in EPUB".to_string());
    }
    let cover = epub_cover_data_url(&mut archive);
    let author = epub_creator(&mut archive);
    Ok((chapters.join("\n\n"), cover, author))
}

/// Decode text bytes using `encoding_rs`: BOM (UTF-8 / UTF-16LE / UTF-16BE),
/// strict UTF-8, and Windows-1252 / heuristic fallback for legacy files.
pub(crate) fn decode_text_bytes(bytes: &[u8]) -> String {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (cow, _, _) = enc.decode(&bytes[bom_len..]);
        return cow.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    // Try Windows-1252 (also covers ISO-8859-1 cleanly via HTML spec).
    let (cow, _, _) = encoding_rs::WINDOWS_1252.decode(bytes);
    cow.into_owned()
}

/// Extract OPF `<dc:title>` from an EPUB (empty if missing/unreadable).
pub fn epub_title(path: &Path) -> String {
    let Ok(file) = File::open(path) else {
        return String::new();
    };
    let Ok(mut archive) = ZipArchive::new(file) else {
        return String::new();
    };
    let Some(container) = read_zip_text(&mut archive, "META-INF/container.xml") else {
        return String::new();
    };
    let Ok(container_doc) = roxmltree::Document::parse(&container) else {
        return String::new();
    };
    let Some(rootfile) = container_doc
        .descendants()
        .find(|node| node.has_tag_name("rootfile"))
        .and_then(|node| node.attribute("full-path"))
        .filter(|path| !path.trim().is_empty())
    else {
        return String::new();
    };
    let Some(rootfile_path) = normalize_zip_path("", rootfile) else {
        return String::new();
    };
    let Some(opf) = read_zip_text(&mut archive, &rootfile_path) else {
        return String::new();
    };
    let Ok(opf_doc) = roxmltree::Document::parse(&opf) else {
        return String::new();
    };
    opf_doc
        .descendants()
        .find(|node| node.has_tag_name("title") && node.text().is_some())
        .and_then(|node| node.text())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// First non-empty `dc:creator` text in the OPF metadata (production
/// `find_xml_text(&opf_doc, "creator")`), or empty when the container/OPF
/// cannot be followed or declares no creator. Failures are never fatal.
fn epub_creator(archive: &mut ZipArchive<File>) -> String {
    let Some(container) = read_zip_text(archive, "META-INF/container.xml") else {
        return String::new();
    };
    let Ok(container_doc) = roxmltree::Document::parse(&container) else {
        return String::new();
    };
    let Some(rootfile) = container_doc
        .descendants()
        .find(|node| node.has_tag_name("rootfile"))
        .and_then(|node| node.attribute("full-path"))
        .filter(|path| !path.trim().is_empty())
    else {
        return String::new();
    };
    let Some(rootfile_path) = normalize_zip_path("", rootfile) else {
        return String::new();
    };
    let Some(opf) = read_zip_text(archive, &rootfile_path) else {
        return String::new();
    };
    let Ok(opf_doc) = roxmltree::Document::parse(&opf) else {
        return String::new();
    };
    opf_doc
        .descendants()
        .find(|node| node.has_tag_name("creator") && node.text().is_some())
        .and_then(|node| node.text())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// Production cover size cap (`read_zip_bytes(..., 1_500_000, ...)` in
/// `cover_data_url`): covers larger than this are skipped, not fatal.
pub(crate) const EPUB_COVER_MAX_BYTES: u64 = 1_500_000;

struct EpubManifestItem {
    id: String,
    href: String,
    media_type: String,
    properties: String,
}

/// Extract the EPUB cover as a `data:` URL, following production's
/// `cover_data_url` (`src-tauri/src/ebook/epub.rs`) exactly:
///
/// 1. The OPF `<meta name="cover" content="id">` (name matched
///    case-insensitively) resolved through the manifest by id.
/// 2. Otherwise the first manifest item (in manifest order here;
///    production scans a hash map) whose `properties` contain
///    `cover-image`, or whose media type starts with `image/` and whose
///    id or href (lowercased) contains `cover`.
///
/// The href is resolved against the OPF directory with the same
/// escape-the-root guard as production's `epub_href`, the entry is capped
/// at 1.5 MB, and the content type is the manifest media type when it
/// starts with `image/`, else guessed from the path extension (mirroring
/// `mime_guess::from_path`, falling back to `application/octet-stream`).
/// Any failure yields `None`.
fn epub_cover_data_url(archive: &mut ZipArchive<File>) -> Option<String> {
    let container = read_zip_text(archive, "META-INF/container.xml")?;
    let container_doc = roxmltree::Document::parse(&container).ok()?;
    let rootfile = container_doc
        .descendants()
        .find(|node| node.has_tag_name("rootfile"))
        .and_then(|node| node.attribute("full-path"))
        .filter(|path| !path.trim().is_empty())?;
    let rootfile_path = normalize_zip_path("", rootfile)?;
    let opf = read_zip_text(archive, &rootfile_path)?;
    let opf_doc = roxmltree::Document::parse(&opf).ok()?;
    let opf_dir = rootfile_path
        .rsplit_once('/')
        .map(|(parent, _)| parent.to_string())
        .unwrap_or_default();

    let cover_id = opf_doc
        .descendants()
        .find(|node| {
            node.has_tag_name("meta")
                && node
                    .attribute("name")
                    .is_some_and(|name| name.eq_ignore_ascii_case("cover"))
        })
        .and_then(|node| node.attribute("content"))
        .map(ToString::to_string);

    let mut items: Vec<EpubManifestItem> = Vec::new();
    for node in opf_doc.descendants().filter(|node| node.is_element()) {
        if node.has_tag_name("item") {
            if let (Some(id), Some(href)) = (node.attribute("id"), node.attribute("href")) {
                items.push(EpubManifestItem {
                    id: id.to_string(),
                    href: href.to_string(),
                    media_type: node.attribute("media-type").unwrap_or("").to_string(),
                    properties: node.attribute("properties").unwrap_or("").to_string(),
                });
            }
        }
    }

    let item = cover_id
        .as_deref()
        .and_then(|id| items.iter().find(|item| item.id == id))
        .or_else(|| {
            items.iter().find(|item| {
                item.properties.contains("cover-image")
                    || (item.media_type.starts_with("image/")
                        && (item.id.to_ascii_lowercase().contains("cover")
                            || item.href.to_ascii_lowercase().contains("cover")))
            })
        })?;
    let cover_path = normalize_zip_path(opf_dir.as_str(), &item.href)?;
    let mut entry = archive.by_name(&cover_path).ok()?;
    if entry.size() > EPUB_COVER_MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    entry
        .by_ref()
        .take(EPUB_COVER_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() as u64 > EPUB_COVER_MAX_BYTES {
        return None;
    }
    let content_type = if item.media_type.starts_with("image/") {
        item.media_type.clone()
    } else {
        mime_from_path(&cover_path).to_string()
    };
    Some(format!(
        "data:{content_type};base64,{}",
        base64_encode(&bytes)
    ))
}

/// Extension-based MIME guess for cover entries whose manifest media type
/// is not an `image/*` type (the subset `mime_guess` would return for
/// cover-like extensions, plus production's octet-stream fallback).
pub(crate) fn mime_from_path(path: &str) -> &'static str {
    let extension = path
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

/// Standard-alphabet base64 encoding with padding (no new dependency).
pub(crate) fn base64_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(triple >> 18) as usize & 63] as char);
        out.push(ALPHABET[(triple >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(triple >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[triple as usize & 63] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn is_html_path(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm")
}

fn html_entries_natural(archive: &mut ZipArchive<File>) -> Vec<String> {
    let mut names: Vec<String> = (0..archive.len())
        .filter_map(|index| archive.by_index(index).ok().map(|f| f.name().to_string()))
        .filter(|name| is_html_path(name) && !name.to_ascii_lowercase().starts_with("meta-inf/"))
        .collect();
    names.sort_by(|a, b| natural_key(a).cmp(&natural_key(b)).then_with(|| a.cmp(b)));
    names
}

/// Numeric-aware sort key: every run of digits is zero-padded so that
/// "chapter2" sorts before "chapter10".
fn natural_key(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut key = String::with_capacity(name.len() + 16);
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let run: String = chars[start..i].iter().collect();
            key.push_str(&format!("{:0>12}", run));
        } else {
            key.extend(chars[i].to_lowercase());
            i += 1;
        }
    }
    key
}

const EPUB_MAX_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
const EPUB_MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
const EPUB_MAX_ENTRIES: usize = 10_000;
const PDF_MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;
const SUBTITLE_MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
#[cfg(not(target_os = "android"))]
const MAX_OCR_PAGES: usize = 2_000;

fn read_zip_entry_capped(
    archive: &mut ZipArchive<File>,
    name: &str,
    total_bytes: &mut u64,
) -> Option<Vec<u8>> {
    if *total_bytes >= EPUB_MAX_TOTAL_BYTES {
        return None;
    }
    let remaining = EPUB_MAX_TOTAL_BYTES - *total_bytes;
    let limit = EPUB_MAX_ENTRY_BYTES.min(remaining);
    let mut entry = archive.by_name(name).ok()?;
    let mut bytes = Vec::new();
    entry
        .by_ref()
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    *total_bytes = total_bytes.saturating_add(bytes.len() as u64);
    Some(bytes)
}

fn read_zip_entry(archive: &mut ZipArchive<File>, name: &str) -> Option<Vec<u8>> {
    let mut total = 0u64;
    read_zip_entry_capped(archive, name, &mut total)
}

fn read_zip_text(archive: &mut ZipArchive<File>, name: &str) -> Option<String> {
    let bytes = read_zip_entry(archive, name)?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Chapter paths in spine order, or an empty vec when the container/OPF
/// cannot be followed (the caller then falls back to a natural sort).
fn spine_order(archive: &mut ZipArchive<File>) -> Vec<String> {
    let Some(container) = read_zip_text(archive, "META-INF/container.xml") else {
        return Vec::new();
    };
    let Ok(container_doc) = roxmltree::Document::parse(&container) else {
        return Vec::new();
    };
    let Some(rootfile) = container_doc
        .descendants()
        .find(|node| node.has_tag_name("rootfile"))
        .and_then(|node| node.attribute("full-path"))
        .filter(|path| !path.trim().is_empty())
        .map(str::to_string)
    else {
        return Vec::new();
    };
    let Some(rootfile_path) = normalize_zip_path("", &rootfile) else {
        return Vec::new();
    };
    let Some(opf) = read_zip_text(archive, &rootfile_path) else {
        return Vec::new();
    };
    let Ok(opf_doc) = roxmltree::Document::parse(&opf) else {
        return Vec::new();
    };
    let opf_dir = rootfile_path
        .rsplit_once('/')
        .map(|(parent, _)| parent.to_string())
        .unwrap_or_default();

    let mut manifest: HashMap<String, String> = HashMap::new();
    let mut spine_ids: Vec<String> = Vec::new();
    for node in opf_doc.descendants().filter(|node| node.is_element()) {
        if node.has_tag_name("item") {
            if let (Some(id), Some(href)) = (node.attribute("id"), node.attribute("href")) {
                manifest.insert(id.to_string(), href.to_string());
            }
        } else if node.has_tag_name("itemref") {
            if let Some(idref) = node.attribute("idref") {
                spine_ids.push(idref.to_string());
            }
        }
    }

    let mut order: Vec<String> = Vec::new();
    for idref in spine_ids {
        let Some(href) = manifest.get(&idref) else {
            continue;
        };
        let Some(path) = normalize_zip_path(&opf_dir, href) else {
            continue;
        };
        if is_html_path(&path) && !order.contains(&path) {
            order.push(path);
        }
    }
    order
}

/// Join `href` onto `base_dir` inside the archive, rejecting paths that
/// escape the archive root (same guard as production's `epub_href`).
fn normalize_zip_path(base_dir: &str, href: &str) -> Option<String> {
    let href = href.split('#').next().unwrap_or(href);
    let decoded = percent_decode(href);
    let joined = if base_dir.is_empty() {
        decoded
    } else {
        format!("{}/{}", base_dir.trim_end_matches('/'), decoded)
    };
    let normalized = joined.replace('\\', "/");
    if normalized.starts_with('/') {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            item => parts.push(item.to_string()),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = if bytes[i] == b'%' && i + 2 < bytes.len() {
            match (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                (Some(hi), Some(lo)) => Some((hi * 16 + lo) as u8),
                _ => None,
            }
        } else {
            None
        };
        if let Some(byte) = hex {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Text of one XHTML document: block elements become separate paragraphs,
/// inline markup is flattened with whitespace collapsed per block.
fn extract_xhtml_text(markup: &str) -> String {
    match roxmltree::Document::parse(markup) {
        Ok(doc) => {
            let mut blocks: Vec<String> = Vec::new();
            let mut current = String::new();
            walk_node(doc.root(), &mut current, &mut blocks);
            flush_block(&mut current, &mut blocks);
            blocks.join("\n\n")
        }
        Err(_) => strip_tags_manual(markup),
    }
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "p" | "div"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "section"
            | "article"
            | "blockquote"
            | "pre"
            | "ul"
            | "ol"
            | "tr"
            | "header"
            | "footer"
            | "main"
            | "figure"
            | "figcaption"
    )
}

fn is_skip_tag(tag: &str) -> bool {
    matches!(tag, "script" | "style" | "head" | "svg" | "math")
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn flush_block(current: &mut String, blocks: &mut Vec<String>) {
    let normalized = collapse_whitespace(current);
    current.clear();
    if !normalized.is_empty() {
        blocks.push(normalized);
    }
}

fn walk_node(node: roxmltree::Node, current: &mut String, blocks: &mut Vec<String>) {
    if node.is_text() {
        current.push_str(node.text().unwrap_or(""));
        return;
    }
    if node.is_element() {
        let tag = node.tag_name().name().to_ascii_lowercase();
        if is_skip_tag(&tag) {
            return;
        }
        if tag == "br" {
            current.push(' ');
            return;
        }
        if is_block_tag(&tag) {
            flush_block(current, blocks);
            for child in node.children() {
                walk_node(child, current, blocks);
            }
            flush_block(current, blocks);
            return;
        }
        // Inline or transparent container (html/body/span/a/...).
        for child in node.children() {
            walk_node(child, current, blocks);
        }
        return;
    }
    // Document node and anything else: walk children.
    for child in node.children() {
        walk_node(child, current, blocks);
    }
}

/// Fallback for XHTML that roxmltree rejects (e.g. undefined entities such
/// as `&nbsp;`): strip tags by hand, turn block boundaries into paragraph
/// breaks, then decode common entities.
fn strip_tags_manual(markup: &str) -> String {
    let chars: Vec<char> = markup.chars().collect();
    let mut out = String::with_capacity(markup.len());
    let mut skip_tag: Option<String> = None;
    let mut skip_depth = 0usize;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            let Some(end) = (i + 1..chars.len()).find(|&j| chars[j] == '>') else {
                break;
            };
            let inside: String = chars[i + 1..end].iter().collect();
            let trimmed = inside.trim();
            let closing = trimmed.starts_with('/');
            let name_raw: String = trimmed
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'))
                .collect();
            let name = name_raw
                .rsplit(':')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let self_closing = trimmed.ends_with('/');
            if let Some(skip) = &skip_tag {
                if !closing && name == *skip && !self_closing {
                    skip_depth += 1;
                } else if closing && name == *skip {
                    if skip_depth == 0 {
                        skip_tag = None;
                    } else {
                        skip_depth -= 1;
                    }
                }
            } else if !closing && is_skip_tag(&name) && !self_closing {
                skip_tag = Some(name);
            } else if is_block_tag(&name) || name == "br" {
                out.push('\u{E000}');
            }
            i = end + 1;
            continue;
        }
        if skip_tag.is_none() {
            out.push(chars[i]);
        }
        i += 1;
    }
    let decoded = decode_entities(&out);
    decoded
        .split('\u{E000}')
        .map(collapse_whitespace)
        .filter(|block| !block.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Decode the common named entities plus decimal/hex numeric references.
/// Unknown entities are left untouched.
pub(crate) fn decode_entities(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' {
            // Find a plausible terminator close by.
            let mut end = None;
            let mut j = i + 1;
            while j < chars.len() && j - i <= 34 {
                if chars[j] == ';' {
                    end = Some(j);
                    break;
                }
                if chars[j].is_whitespace() || chars[j] == '<' || chars[j] == '&' {
                    break;
                }
                j += 1;
            }
            if let Some(end) = end {
                let entity: String = chars[i + 1..end].iter().collect();
                if let Some(replacement) = decode_entity(&entity) {
                    out.push_str(&replacement);
                    i = end + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    if let Some(hex) = entity
        .strip_prefix("#x")
        .or_else(|| entity.strip_prefix("#X"))
    {
        return u32::from_str_radix(hex, 16)
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string());
    }
    if let Some(dec) = entity.strip_prefix('#') {
        return dec
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string());
    }
    let replacement = match entity {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{00A0}",
        "ensp" => " ",
        "emsp" => " ",
        "thinsp" => " ",
        "shy" => "",
        "bdquo" => "„",
        "sbquo" => "‚",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        "hellip" => "…",
        "mdash" => "—",
        "ndash" => "–",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "laquo" => "«",
        "raquo" => "»",
        "deg" => "°",
        "middot" => "·",
        "bull" => "•",
        "dagger" => "†",
        "permil" => "‰",
        "euro" => "€",
        "pound" => "£",
        "yen" => "¥",
        "cent" => "¢",
        "sect" => "§",
        "para" => "¶",
        "szlig" => "ß",
        "agrave" => "à",
        "aacute" => "á",
        "acirc" => "â",
        "atilde" => "ã",
        "auml" => "ä",
        "aring" => "å",
        "aelig" => "æ",
        "ccedil" => "ç",
        "egrave" => "è",
        "eacute" => "é",
        "ecirc" => "ê",
        "euml" => "ë",
        "igrave" => "ì",
        "iacute" => "í",
        "icirc" => "î",
        "iuml" => "ï",
        "ntilde" => "ñ",
        "ograve" => "ò",
        "oacute" => "ó",
        "ocirc" => "ô",
        "otilde" => "õ",
        "ouml" => "ö",
        "oslash" => "ø",
        "ugrave" => "ù",
        "uacute" => "ú",
        "ucirc" => "û",
        "uuml" => "ü",
        "yacute" => "ý",
        "yuml" => "ÿ",
        "Agrave" => "À",
        "Aacute" => "Á",
        "Acirc" => "Â",
        "Atilde" => "Ã",
        "Auml" => "Ä",
        "Aring" => "Å",
        "AElig" => "Æ",
        "Ccedil" => "Ç",
        "Egrave" => "È",
        "Eacute" => "É",
        "Ecirc" => "Ê",
        "Euml" => "Ë",
        "Igrave" => "Ì",
        "Iacute" => "Í",
        "Icirc" => "Î",
        "Iuml" => "Ï",
        "Ntilde" => "Ñ",
        "Ograve" => "Ò",
        "Oacute" => "Ó",
        "Ocirc" => "Ô",
        "Otilde" => "Õ",
        "Ouml" => "Ö",
        "Oslash" => "Ø",
        "Ugrave" => "Ù",
        "Uacute" => "Ú",
        "Ucirc" => "Û",
        "Uuml" => "Ü",
        "Yacute" => "Ý",
        _ => return None,
    };
    Some(replacement.to_string())
}

// ---------------------------------------------------------------------------
// PDF
// ---------------------------------------------------------------------------

/// Page separator in extracted PDF content: pages are joined with
/// `"\n\u{C}\n"` (newline, form feed, newline) so the reader can map a
/// character position to its PDF page (1 + the number of form feeds
/// before it) and show the matching page image.
pub const PDF_PAGE_SEPARATOR: &str = "\n\u{C}\n";

/// Strip embedded form-feed characters (`\u{C}`) from a single page's text so
/// joining pages with [`PDF_PAGE_SEPARATOR`] always preserves a strict 1-to-1
/// page-to-segment count.
pub(crate) fn sanitize_pdf_page_text(text: &str) -> String {
    if text.contains('\u{C}') {
        text.replace('\u{C}', "\n")
    } else {
        text.to_string()
    }
}

/// Extract the embedded text layer of a PDF with pdf-extract, per page.
/// Scanned/image PDFs have no text layer and fail with
/// [`NO_TEXT_LAYER_ERROR`]; use [`pdf_text_or_ocr`] to fall back to OCR on
/// desktop. Pages (including empty ones, so page numbers stay aligned with
/// the PDF) are joined with [`PDF_PAGE_SEPARATOR`].
pub fn pdf_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not read PDF metadata: {e}"))?;
    if meta.len() > PDF_MAX_FILE_BYTES {
        return Err("PDF file exceeds the 128 MiB limit.".to_string());
    }
    let pages = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_by_pages(path)
    }))
    .map_err(|_| "PDF parser panicked while reading this file.".to_string())?
    .map_err(|e| e.to_string())?;
    if pages.iter().all(|page| page.trim().is_empty()) {
        return Err(no_text_layer_error());
    }
    let cleaned: Vec<String> = pages
        .iter()
        .map(|page| {
            sanitize_pdf_page_text(page)
                .lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string()
        })
        .collect();
    Ok(cleaned.join(PDF_PAGE_SEPARATOR))
}

const NO_TEXT_LAYER_ERROR: &str = "No embedded text layer found in this PDF \
     (scanned/image PDF?). Install poppler-utils (pdftoppm) and tesseract-ocr, \
     or bundle the PaddleOCR runner, to OCR it — or import it with the \
     desktop app first.";

fn no_text_layer_error() -> String {
    NO_TEXT_LAYER_ERROR.to_string()
}

// ---------------------------------------------------------------------------
// Text-layer overlay pages: per-page word boxes from the PDF text
// layer itself (port of the core of production
// `src-tauri/src/pdf_text_layer.rs::extract_overlay_pages`):
// pdf-extract OutputDev collects glyph boxes, groups them into
// words/lines with the plain-text merge/split alignment, and flips
// the y axis into top-origin page points. Best-effort: any failure
// yields `None` and the import keeps the plain text only.
// ---------------------------------------------------------------------------

const TEXT_LAYER_BOUNDS_VERSION: &str = "text-glyph-v2";
const TL_MAX_CHARS: usize = 2_000_000;

/// Per-page OCR records from a PDF's embedded text layer: page size
/// in points, plain page text, and word/line boxes with
/// `boundsVersion = "text-glyph-v2"` (production naming).
pub fn pdf_text_layer_pages(path: &Path) -> Option<Vec<PdfOcrPage>> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > PDF_MAX_FILE_BYTES {
        return None;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_text_layer_pages_inner(path)
    }))
    .ok()
    .flatten()
}

fn pdf_text_layer_pages_inner(path: &Path) -> Option<Vec<PdfOcrPage>> {
    use pdf_extract::PlainTextOutput;
    let data = std::fs::read(path).ok()?;
    let mut document = pdf_extract::Document::load_mem(&data).ok()?;
    if document.is_encrypted() {
        document.decrypt("").ok()?;
    }
    expand_cid_width_ranges(&mut document);
    let mut page_numbers: Vec<u32> = document.get_pages().keys().copied().collect();
    page_numbers.sort_unstable();
    if page_numbers.is_empty() {
        return None;
    }
    let mut plain_text_by_page = Vec::with_capacity(page_numbers.len());
    for page_num in &page_numbers {
        let mut text = String::new();
        {
            let mut output = PlainTextOutput::new(&mut text);
            pdf_extract::output_doc_page(&document, &mut output, *page_num).ok()?;
        }
        plain_text_by_page.push(text);
    }
    let mut output = TlPositionedOutput {
        pages: Vec::new(),
        current: None,
        plain_text_by_page,
        total_chars: 0,
    };
    for page_num in &page_numbers {
        pdf_extract::output_doc_page(&document, &mut output, *page_num).ok()?;
    }
    Some(output.pages)
}

/// Port of production `expand_cid_width_ranges`: rewrite CID /W
/// range entries into list form so pdf-extract positions glyphs
/// correctly (range form otherwise falls back to default widths).
fn expand_cid_width_ranges(document: &mut pdf_extract::Document) {
    use pdf_extract::{Object, ObjectId};

    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum Widths {
        InFont(ObjectId),
        Shared(ObjectId),
    }
    let mut targets = document
        .objects
        .iter()
        .filter_map(|(id, object)| {
            let font = object.as_dict().ok()?;
            let subtype = font.get(b"Subtype").ok()?.as_name().ok()?;
            if !matches!(subtype, b"CIDFontType0" | b"CIDFontType2") {
                return None;
            }
            Some(match font.get(b"W").ok()? {
                Object::Reference(target) => Widths::Shared(*target),
                _ => Widths::InFont(*id),
            })
        })
        .collect::<Vec<_>>();
    targets.sort();
    targets.dedup();

    let mut budget = 4 * 0x1_0000usize;
    for target in targets {
        let widths = match target {
            Widths::Shared(target) => document
                .objects
                .get(&target)
                .and_then(|object| object.as_array().ok()),
            Widths::InFont(id) => document
                .objects
                .get(&id)
                .and_then(|font| font.as_dict().ok())
                .and_then(|font| font.get(b"W").ok())
                .and_then(|widths| widths.as_array().ok()),
        };
        let Some(expanded) = widths.and_then(|widths| expand_width_ranges(widths, &mut budget))
        else {
            continue;
        };
        match target {
            Widths::InFont(id) => {
                if let Some(Object::Dictionary(font)) = document.objects.get_mut(&id) {
                    font.set("W", Object::Array(expanded));
                }
            }
            Widths::Shared(id) => {
                document.objects.insert(id, Object::Array(expanded));
            }
        }
    }
}

fn expand_width_ranges(
    widths: &[pdf_extract::Object],
    budget: &mut usize,
) -> Option<Vec<pdf_extract::Object>> {
    use pdf_extract::Object;

    let code = |object: &Object| match object {
        Object::Integer(value) => Some(*value),
        Object::Real(value) => Some(*value as i64),
        _ => None,
    };
    const MAX_WIDTHS: usize = 0x1_0000;
    let limit = MAX_WIDTHS.min(*budget);
    let mut expanded = Vec::with_capacity(widths.len());
    let mut expanded_widths = 0usize;
    let mut has_ranges = false;
    let mut index = 0;
    while index < widths.len() {
        let first = code(&widths[index])?;
        match widths.get(index + 1)? {
            list @ Object::Array(_) => {
                expanded.extend([Object::Integer(first), list.clone()]);
                index += 2;
            }
            last => {
                let span = code(last)?.checked_sub(first)?;
                let width = widths.get(index + 2)?;
                code(width)?;
                let count = usize::try_from(span).ok()?.checked_add(1)?;
                expanded_widths = expanded_widths.checked_add(count)?;
                if expanded_widths > limit {
                    return None;
                }
                expanded.extend([
                    Object::Integer(first),
                    Object::Array(vec![width.clone(); count]),
                ]);
                has_ranges = true;
                index += 3;
            }
        }
    }
    if has_ranges {
        *budget -= expanded_widths;
    }
    has_ranges.then_some(expanded)
}

#[derive(Clone, Copy, Debug)]
struct TlBounds {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl TlBounds {
    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
    fn width(self) -> f32 {
        (self.right - self.left).max(1.0)
    }
    fn height(self) -> f32 {
        (self.bottom - self.top).max(1.0)
    }
}

#[derive(Clone)]
struct TlBox {
    text: String,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    confidence: f32,
}

struct TlWorkingPage {
    page_num: u32,
    width: f32,
    height: f32,
    chars: Vec<(String, TlBounds)>,
    flip_ctm: pdf_extract::Transform,
}

struct TlPositionedOutput {
    pages: Vec<PdfOcrPage>,
    current: Option<TlWorkingPage>,
    plain_text_by_page: Vec<String>,
    total_chars: usize,
}

impl TlPositionedOutput {
    fn plain_text_for_page(&self, page_num: u32) -> &str {
        page_num
            .checked_sub(1)
            .and_then(|index| self.plain_text_by_page.get(index as usize))
            .map(String::as_str)
            .unwrap_or("")
    }
}

impl pdf_extract::OutputDev for TlPositionedOutput {
    fn begin_page(
        &mut self,
        page_num: u32,
        media_box: &pdf_extract::MediaBox,
        _art_box: Option<(f64, f64, f64, f64)>,
    ) -> Result<(), pdf_extract::OutputError> {
        let width = (media_box.urx - media_box.llx).max(1.0) as f32;
        let height = (media_box.ury - media_box.lly).max(1.0) as f32;
        self.current = Some(TlWorkingPage {
            page_num,
            width,
            height,
            chars: Vec::new(),
            flip_ctm: pdf_extract::Transform::row_major(
                1.0,
                0.0,
                0.0,
                -1.0,
                -media_box.llx,
                media_box.ury,
            ),
        });
        Ok(())
    }

    fn end_page(&mut self) -> Result<(), pdf_extract::OutputError> {
        let Some(page) = self.current.take() else {
            return Ok(());
        };
        let plain_text = self.plain_text_for_page(page.page_num).to_string();
        let words = tl_split_words_using_plain_text(
            tl_merge_words_using_plain_text(
                tl_words_from_chars(&page.chars, page.width, page.height),
                &plain_text,
            ),
            &plain_text,
        );
        let lines = tl_lines_from_words(&words);
        let text = sanitize_pdf_page_text(&tl_clean_plain_page_text(&plain_text).unwrap_or_else(
            || {
                lines
                    .iter()
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            },
        ));
        let to_box = |b: &TlBox| OcrWordBox {
            text: b.text.clone(),
            x: f64::from(b.x),
            y: f64::from(b.y),
            width: f64::from(b.width),
            height: f64::from(b.height),
            confidence: Some(f64::from(b.confidence)),
        };
        self.pages.push(PdfOcrPage {
            image_name: format!("pdf-page-{:04}.png", page.page_num),
            width: f64::from(page.width),
            height: f64::from(page.height),
            text,
            corrected_text: None,
            words: words.iter().map(&to_box).collect(),
            lines: lines.iter().map(&to_box).collect(),
            bounds_version: TEXT_LAYER_BOUNDS_VERSION.to_string(),
        });
        Ok(())
    }

    fn output_character(
        &mut self,
        trm: &pdf_extract::Transform,
        width: f64,
        _spacing: f64,
        font_size: f64,
        text: &str,
    ) -> Result<(), pdf_extract::OutputError> {
        let Some(page) = self.current.as_mut() else {
            return Ok(());
        };
        let char_count = text.chars().count();
        if self.total_chars.saturating_add(char_count) > TL_MAX_CHARS {
            return Ok(());
        }
        self.total_chars += char_count;
        let position = trm.post_transform(&page.flip_ctm);
        let font_height = tl_transformed_font_size(trm, font_size).max(1.0) as f32;
        let glyph_width = (width * f64::from(font_height)).max(0.5) as f32;
        let x = position.m31 as f32;
        let baseline_y = position.m32 as f32;
        let bounds = TlBounds {
            left: x.clamp(0.0, page.width),
            top: (baseline_y - font_height * 0.82).clamp(0.0, page.height),
            right: (x + glyph_width).clamp(0.0, page.width),
            bottom: (baseline_y + font_height * 0.22).clamp(0.0, page.height),
        };
        if bounds.right > bounds.left && bounds.bottom > bounds.top {
            page.chars.push((text.to_string(), bounds));
        }
        Ok(())
    }

    fn begin_word(&mut self) -> Result<(), pdf_extract::OutputError> {
        Ok(())
    }

    fn end_word(&mut self) -> Result<(), pdf_extract::OutputError> {
        Ok(())
    }

    fn end_line(&mut self) -> Result<(), pdf_extract::OutputError> {
        Ok(())
    }
}

fn tl_transformed_font_size(transform: &pdf_extract::Transform, font_size: f64) -> f64 {
    let sx = (transform.m11.powi(2) + transform.m12.powi(2)).sqrt();
    let sy = (transform.m21.powi(2) + transform.m22.powi(2)).sqrt();
    (font_size * ((sx + sy) / 2.0)).abs()
}

fn tl_word_bounds(word: &TlBox) -> TlBounds {
    TlBounds {
        left: word.x,
        top: word.y,
        right: word.x + word.width,
        bottom: word.y + word.height,
    }
}

fn tl_words_from_chars(
    chars: &[(String, TlBounds)],
    page_width: f32,
    page_height: f32,
) -> Vec<TlBox> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut current_bounds: Option<TlBounds> = None;
    let mut last_bounds: Option<TlBounds> = None;
    let mut pending_space = false;

    for (text, bounds) in chars {
        if text.chars().all(char::is_whitespace) {
            if !current.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if let Some(previous) = last_bounds {
            let should_break = if pending_space {
                tl_text_space_is_word_break(&current, previous, text, *bounds)
            } else {
                tl_text_gap_is_word_break(&current, previous, *bounds)
            };
            if should_break {
                tl_push_word(
                    &mut words,
                    &mut current,
                    &mut current_bounds,
                    page_width,
                    page_height,
                );
            }
        }
        pending_space = false;
        current.push_str(text);
        current_bounds = Some(match current_bounds {
            Some(existing) => existing.union(*bounds),
            None => *bounds,
        });
        last_bounds = Some(*bounds);
    }
    tl_push_word(
        &mut words,
        &mut current,
        &mut current_bounds,
        page_width,
        page_height,
    );
    words
}

fn tl_push_word(
    words: &mut Vec<TlBox>,
    current: &mut String,
    current_bounds: &mut Option<TlBounds>,
    page_width: f32,
    page_height: f32,
) {
    let text = current.trim().to_string();
    current.clear();
    let Some(bounds) = current_bounds.take() else {
        return;
    };
    if text.is_empty() {
        return;
    }
    let side_room = (bounds.width() * 0.015).clamp(0.25, 2.0);
    let bounds = TlBounds {
        left: (bounds.left - side_room).max(0.0),
        top: bounds.top.max(0.0),
        right: (bounds.right + side_room).min(page_width),
        bottom: bounds.bottom.min(page_height),
    };
    words.push(TlBox {
        text,
        x: bounds.left,
        y: bounds.top,
        width: bounds.width(),
        height: bounds.height(),
        confidence: 1.0,
    });
}

fn tl_lines_from_words(words: &[TlBox]) -> Vec<TlBox> {
    let mut lines = Vec::new();
    let mut current_words: Vec<TlBox> = Vec::new();
    for word in words {
        let same_line = current_words
            .last()
            .map(|previous| {
                tl_word_bounds_same_line(tl_word_bounds(previous), tl_word_bounds(word))
            })
            .unwrap_or(true);
        if !same_line {
            tl_push_line(&mut lines, &mut current_words);
        }
        current_words.push(word.clone());
    }
    tl_push_line(&mut lines, &mut current_words);
    lines
}

fn tl_push_line(lines: &mut Vec<TlBox>, current_words: &mut Vec<TlBox>) {
    if current_words.is_empty() {
        return;
    }
    let mut bounds = tl_word_bounds(&current_words[0]);
    let text = current_words
        .iter()
        .map(|word| {
            bounds = bounds.union(tl_word_bounds(word));
            word.text.as_str()
        })
        .collect::<Vec<_>>()
        .join(" ");
    lines.push(TlBox {
        text,
        x: bounds.left,
        y: bounds.top,
        width: bounds.width(),
        height: bounds.height(),
        confidence: 1.0,
    });
    current_words.clear();
}

fn tl_bounds_different_lines(previous: TlBounds, next: TlBounds) -> bool {
    let overlap = (previous.bottom.min(next.bottom) - previous.top.max(next.top)).max(0.0);
    let min_height = previous.height().min(next.height()).max(1.0);
    let top_delta = (next.top - previous.top).abs();
    overlap / min_height < 0.45 && top_delta > min_height * 0.55
}

fn tl_word_bounds_same_line(previous: TlBounds, next: TlBounds) -> bool {
    !tl_bounds_different_lines(previous, next)
}

fn tl_horizontal_gap(previous: TlBounds, next: TlBounds) -> f32 {
    (next.left - previous.right).max(0.0)
}

fn tl_text_space_is_word_break(
    current: &str,
    previous: TlBounds,
    next_text: &str,
    next: TlBounds,
) -> bool {
    if tl_bounds_different_lines(previous, next) {
        return true;
    }
    let gap = tl_horizontal_gap(previous, next);
    let false_space_gap = previous.height().min(next.height()).clamp(1.0, 48.0) * 0.16;
    !(gap <= false_space_gap && tl_chars_can_merge_across_space(current, next_text))
}

fn tl_text_gap_is_word_break(current: &str, previous: TlBounds, next: TlBounds) -> bool {
    if tl_bounds_different_lines(previous, next) {
        return true;
    }
    let Some(previous_char) = current.chars().last() else {
        return false;
    };
    let missing_space_gap = previous.height().min(next.height()).clamp(1.0, 48.0) * 0.28;
    tl_horizontal_gap(previous, next) > missing_space_gap
        && (previous_char.is_alphanumeric() || matches!(previous_char, '\'' | '-'))
}

fn tl_chars_can_merge_across_space(current: &str, next_text: &str) -> bool {
    let Some(previous_char) = current.chars().last() else {
        return false;
    };
    let Some(next_char) = next_text.chars().next() else {
        return false;
    };
    previous_char.is_alphabetic() && next_char.is_alphabetic()
}

fn tl_clean_plain_page_text(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let cleaned = normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (!cleaned.is_empty()).then_some(cleaned)
}

fn tl_alignment_key(text: &str) -> String {
    text.chars()
        .filter(|ch| !matches!(ch, '\u{00ad}' | '\u{200b}') && ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn tl_normalize_for_lookup(text: &str) -> String {
    let cleaned = text
        .chars()
        .filter(|ch| !matches!(ch, '\u{00ad}' | '\u{200b}'))
        .collect::<String>();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tl_alphanumeric_len(text: &str) -> usize {
    text.chars().filter(|ch| ch.is_alphanumeric()).count()
}

fn tl_starts_with_lowercase(text: &str) -> bool {
    text.chars().next().is_some_and(char::is_lowercase)
}

fn tl_ends_with_lowercase(text: &str) -> bool {
    text.chars().last().is_some_and(char::is_lowercase)
}

fn tl_ends_with_joining_hyphen(text: &str) -> bool {
    text.chars()
        .last()
        .is_some_and(|ch| matches!(ch, '-' | '\u{2010}' | '\u{2011}'))
}

fn tl_merge_words_using_plain_text(words: Vec<TlBox>, plain_text: &str) -> Vec<TlBox> {
    let lookup_text = tl_normalize_for_lookup(plain_text);
    if lookup_text.is_empty() || words.len() < 2 {
        return words;
    }
    let mut merged: Vec<TlBox> = Vec::with_capacity(words.len());
    for word in words {
        if let Some(previous) = merged.last_mut() {
            let previous_bounds = tl_word_bounds(previous);
            let word_bounds = tl_word_bounds(&word);
            if tl_word_bounds_same_line(previous_bounds, word_bounds)
                && tl_should_merge(
                    &previous.text,
                    &word.text,
                    previous_bounds,
                    word_bounds,
                    &lookup_text,
                )
            {
                let bounds = previous_bounds.union(word_bounds);
                previous.text.push_str(&word.text);
                previous.x = bounds.left;
                previous.y = bounds.top;
                previous.width = bounds.width();
                previous.height = bounds.height();
                previous.confidence = previous.confidence.min(word.confidence);
                continue;
            }
        }
        merged.push(word);
    }
    merged
}

fn tl_should_merge(
    left: &str,
    right: &str,
    previous: TlBounds,
    next: TlBounds,
    lookup_text: &str,
) -> bool {
    let left = left.trim();
    let right = right.trim();
    if left.is_empty() || right.is_empty() {
        return false;
    }
    let left_char = left.chars().last().unwrap();
    let right_char = right.chars().next().unwrap();
    if !((left_char.is_alphanumeric() || matches!(left_char, '-' | '\u{2010}' | '\u{2011}'))
        && right_char.is_alphanumeric())
    {
        return false;
    }
    let fragment_gap = tl_horizontal_gap(previous, next)
        <= previous.height().min(next.height()).clamp(1.0, 48.0) * 0.35;
    let can_merge = tl_ends_with_joining_hyphen(left)
        || (fragment_gap
            && ((tl_alphanumeric_len(left) <= 2
                && tl_alphanumeric_len(right) >= 3
                && tl_starts_with_lowercase(right))
                || (tl_alphanumeric_len(right) <= 2
                    && tl_alphanumeric_len(left) >= 3
                    && tl_ends_with_lowercase(left))));
    if !can_merge {
        return false;
    }
    let joined = format!("{left}{right}");
    let spaced = format!("{left} {right}");
    let capital_initial_fragment = left.chars().count() == 1
        && left.chars().next().is_some_and(char::is_uppercase)
        && tl_starts_with_lowercase(right);
    if capital_initial_fragment && lookup_text.contains(&spaced) {
        return true;
    }
    lookup_text.contains(&joined) && !lookup_text.contains(&spaced)
}

struct TlPlainToken {
    text: String,
    key: String,
}

const TL_PLAIN_SCAN_WINDOW: usize = 64;
const TL_PLAIN_JOIN_LIMIT: usize = 128;

fn tl_plain_tokens(plain_text: &str) -> Vec<TlPlainToken> {
    plain_text
        .split_whitespace()
        .filter_map(|text| {
            let key = tl_alignment_key(text);
            (!key.is_empty()).then(|| TlPlainToken {
                text: text.to_string(),
                key,
            })
        })
        .collect()
}

fn tl_match_word_at(word_key: &str, tokens: &[TlPlainToken], start: usize) -> Option<Vec<String>> {
    let mut joined = String::new();
    let mut parts = Vec::new();
    let end = tokens.len().min(start.saturating_add(TL_PLAIN_JOIN_LIMIT));
    for token in &tokens[start..end] {
        joined.push_str(&token.key);
        parts.push(token.text.clone());
        if joined == word_key {
            return Some(parts);
        }
        if !word_key.starts_with(&joined) {
            return None;
        }
    }
    None
}

fn tl_split_words_using_plain_text(words: Vec<TlBox>, plain_text: &str) -> Vec<TlBox> {
    let tokens = tl_plain_tokens(plain_text);
    if tokens.is_empty() || words.is_empty() {
        return words;
    }
    let mut cursor = 0usize;
    let mut split = Vec::with_capacity(words.len());
    for word in words {
        let word_key = tl_alignment_key(&word.text);
        let mut matched: Option<(usize, Vec<String>)> = None;
        if !word_key.is_empty() {
            let end = tokens
                .len()
                .min(cursor.saturating_add(TL_PLAIN_SCAN_WINDOW));
            for start in cursor..end {
                if let Some(parts) = tl_match_word_at(&word_key, &tokens, start) {
                    matched = Some((start, parts));
                    break;
                }
            }
        }
        if let Some((start, parts)) = matched {
            cursor = start + parts.len();
            if parts.len() <= 1 {
                split.push(word);
                continue;
            }
            let weights: Vec<f32> = parts
                .iter()
                .map(|part| tl_alignment_key(part).chars().count().max(1) as f32)
                .collect();
            let total: f32 = weights.iter().sum();
            if total <= 0.0 {
                split.push(word);
                continue;
            }
            let mut x = word.x;
            let right = word.x + word.width;
            for (index, part) in parts.iter().enumerate() {
                let width = if index + 1 == parts.len() {
                    (right - x).max(1.0)
                } else {
                    (word.width * (weights[index] / total)).max(1.0)
                };
                split.push(TlBox {
                    text: part.clone(),
                    x,
                    y: word.y,
                    width,
                    height: word.height,
                    confidence: word.confidence,
                });
                x += width;
            }
        } else {
            split.push(word);
        }
    }
    split
}

/// Text layer first (with best-effort text-layer word-box pages),
/// OCR fallback with word-box pages when the PDF has no text layer.
/// Returns `(content, pdf_ocr_pages, pdf_ocr_engine)`.
pub fn pdf_import(path: &Path, lang: &str) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    match pdf_text(path) {
        Ok(text) => {
            // Attach per-page word boxes from the text layer itself
            // (production `extract_overlay_pages`), best-effort: only
            // when the page count aligns with the extracted segments.
            let segment_count = text.split(PDF_PAGE_SEPARATOR).count();
            let pages = pdf_text_layer_pages(path).filter(|pages| pages.len() == segment_count);
            match pages {
                Some(pages) if !pages.is_empty() => {
                    Ok((text, pages, "pdf-text-layer+pdftoppm".to_string()))
                }
                _ => Ok((text, Vec::new(), String::new())),
            }
        }
        Err(e) if e == NO_TEXT_LAYER_ERROR => pdf_ocr_import(path, lang),
        Err(e) => Err(e),
    }
}

/// Text layer first; when the PDF has none, fall back to OCR (desktop only,
/// see [`pdf_ocr_text`]). Other extraction errors are returned unchanged.
pub fn pdf_text_or_ocr(path: &Path, lang: &str) -> Result<String, String> {
    match pdf_text(path) {
        Ok(text) => Ok(text),
        Err(e) if e == NO_TEXT_LAYER_ERROR => match pdf_ocr_text(path, lang) {
            Ok(text) if !text.trim().is_empty() => Ok(text),
            Ok(_) => Err(e),
            Err(ocr_error) => Err(ocr_error),
        },
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// OCR (desktop only): tesseract + pdftoppm, else the PaddleOCR runner
// ---------------------------------------------------------------------------
//
// Production OCR (`src-tauri/src/pdf_ocr/`) spawns the bundled
// `wordhunter-paddleocr` runner (`src-tauri/ocr-runner`) with
// `--input/--output-dir/--json/--lang/--max-pages/--device` and reads the
// per-page `text` back from the JSON. The native build has no bundled
// runtime, so it first tries a system tesseract (images directly, PDFs via
// pdftoppm page renders) and otherwise looks for that same runner binary
// (env `WORDHUNTER_PADDLEOCR_RUNNER`, next to the executable under
// `ocr-runtime/bin/`, or in this repo's `src-tauri/ocr-runtime/bin/`) and
// speaks the identical protocol to it. Simplifications vs production: no
// job state/cancellation/deadlines; per-page word boxes are captured
// (Paddle JSON words/lines, tesseract TSV) for the reader overlay.

#[cfg(not(target_os = "android"))]
const OCR_TOOLS_NOT_FOUND: &str = "OCR runtime not found: bundled PaddleOCR v6 (oar-ocr) \
     runner is missing and fallback system tools (tesseract-ocr, poppler-utils) were not found";

/// OCR a scanned/image-only PDF to plain text (pages joined with
/// [`PDF_PAGE_SEPARATOR`], blank pages kept empty so page numbers align).
///
/// Desktop only: prefers system pdftoppm + tesseract, falls back to the
/// PaddleOCR runner binary. `lang` is the profile language of the text
/// being imported (the `WORDHUNTER_OCR_LANG` env var, when set, overrides
/// it for both tools). Errors with [`OCR_TOOLS_NOT_FOUND`] when neither
/// is available.
/// Cancel flag polled by active OCR child processes every 50 ms.
static OCR_CANCEL_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn cancel_active_ocr() {
    OCR_CANCEL_REQUESTED.store(true, std::sync::atomic::Ordering::Release);
}

pub(crate) fn is_ocr_cancelled() -> bool {
    OCR_CANCEL_REQUESTED.load(std::sync::atomic::Ordering::Acquire)
}

fn reset_ocr_cancel() {
    OCR_CANCEL_REQUESTED.store(false, std::sync::atomic::Ordering::Release);
}

/// Runtime configuration for desktop OCR (mirrored from `Prefs` so background
/// OCR import workers always read the latest user settings).
#[derive(Clone, Debug)]
pub struct DesktopOcrRuntimeConfig {
    pub model_tier: String,
    pub quality: String,
    pub device: String,
    pub angle: bool,
    pub layout: bool,
    pub engine: String,
}

impl Default for DesktopOcrRuntimeConfig {
    fn default() -> Self {
        Self {
            model_tier: "small".to_string(),
            quality: "balanced".to_string(),
            device: "auto".to_string(),
            angle: false,
            layout: false,
            engine: "auto".to_string(),
        }
    }
}

#[cfg(not(target_os = "android"))]
static DESKTOP_OCR_CONFIG: std::sync::OnceLock<std::sync::Mutex<DesktopOcrRuntimeConfig>> =
    std::sync::OnceLock::new();

#[cfg(not(target_os = "android"))]
fn desktop_ocr_config() -> DesktopOcrRuntimeConfig {
    DESKTOP_OCR_CONFIG
        .get_or_init(|| std::sync::Mutex::new(DesktopOcrRuntimeConfig::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Update the active desktop OCR runtime settings (no-op on Android).
pub fn set_desktop_ocr_config(cfg: DesktopOcrRuntimeConfig) {
    #[cfg(not(target_os = "android"))]
    {
        let normalized = DesktopOcrRuntimeConfig {
            model_tier: crate::model::normalize_ocr_model_tier(&cfg.model_tier).to_string(),
            quality: crate::model::normalize_ocr_quality(&cfg.quality).to_string(),
            device: crate::model::normalize_ocr_device(&cfg.device).to_string(),
            angle: cfg.angle,
            layout: cfg.layout,
            engine: crate::model::normalize_ocr_engine(&cfg.engine).to_string(),
        };
        let slot = DESKTOP_OCR_CONFIG
            .get_or_init(|| std::sync::Mutex::new(DesktopOcrRuntimeConfig::default()));
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = normalized;
    }
    #[cfg(target_os = "android")]
    {
        let _ = cfg;
    }
}

/// Human-readable status of the detected OCR engine(s).
pub fn detected_ocr_status() -> String {
    #[cfg(target_os = "android")]
    {
        return crate::android_ocr::status_label();
    }
    #[cfg(not(target_os = "android"))]
    {
        let cfg = desktop_ocr_config();
        static HAS_TESSERACT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        static HAS_PDFTOPPM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let has_tesseract = || *HAS_TESSERACT.get_or_init(tesseract_available);
        let has_pdftoppm = || *HAS_PDFTOPPM.get_or_init(pdftoppm_available);

        if cfg.engine == "tesseract" && has_tesseract() {
            return if has_pdftoppm() {
                "Tesseract + pdftoppm (system PATH)".to_string()
            } else {
                "Tesseract (system PATH)".to_string()
            };
        }
        if find_paddle_runner().is_some() {
            let use_medium = cfg.model_tier == "medium"
                && crate::desktop_ocr_models::is_pack_installed("v6_medium");
            let tier_label = if use_medium {
                "PP-OCRv6 Medium"
            } else {
                "PP-OCRv6 Small"
            };
            let has_layout =
                cfg.layout && crate::desktop_ocr_models::is_pack_installed("doclayout_v4");
            return if has_layout {
                format!("{tier_label} + DocLayoutV4")
            } else {
                tier_label.to_string()
            };
        }
        if has_tesseract() && has_pdftoppm() {
            return "Tesseract + pdftoppm (system PATH)".to_string();
        }
        if has_tesseract() {
            return "Tesseract (system PATH)".to_string();
        }
        "No OCR engine found".to_string()
    }
}

struct OcrCancelGuard;
impl Drop for OcrCancelGuard {
    fn drop(&mut self) {
        reset_ocr_cancel();
    }
}

#[cfg(not(target_os = "android"))]
fn run_tesseract_pdf_import(
    path: &Path,
    lang: &str,
    dpi: u32,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    let mut pages = tesseract_pdf_pages_with_dpi(path, lang, dpi)?;
    for page in &mut pages {
        page.text = sanitize_pdf_page_text(&page.text);
    }
    let text = pages
        .iter()
        .map(|page| page.text.clone())
        .collect::<Vec<_>>()
        .join(PDF_PAGE_SEPARATOR);
    if text.trim().is_empty() {
        return Err("OCR did not find readable text in this PDF".to_string());
    }
    Ok((text, pages, "tesseract".to_string()))
}

#[cfg(not(target_os = "android"))]
fn run_tesseract_image_import(
    path: &Path,
    lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    let bin = tesseract_bin();
    let text = tesseract_image_text(&bin, path, lang)?;
    if OCR_CANCEL_REQUESTED.load(std::sync::atomic::Ordering::Acquire) {
        return Err("OCR cancelled.".to_string());
    }
    let (words, width, height) =
        tesseract_image_geometry(&bin, path, lang).unwrap_or_else(|| (Vec::new(), 0.0, 0.0));
    if OCR_CANCEL_REQUESTED.load(std::sync::atomic::Ordering::Acquire) {
        return Err("OCR cancelled.".to_string());
    }
    let page = PdfOcrPage {
        image_name: String::new(),
        width,
        height,
        text: text.clone(),
        corrected_text: None,
        words,
        lines: Vec::new(),
        bounds_version: String::new(),
    };
    Ok((text, vec![page], "tesseract".to_string()))
}

/// Optional per-job overrides for OCR regeneration (leave fields `None` to inherit
/// the user's current OCR settings).
#[derive(Clone, Debug, Default)]
pub struct OcrRegenOverrides {
    pub quality: Option<String>,
    pub model_tier: Option<String>,
    pub angle: Option<bool>,
    pub layout: Option<bool>,
}

#[cfg(not(target_os = "android"))]
fn effective_desktop_ocr_cfg(overrides: &OcrRegenOverrides) -> DesktopOcrRuntimeConfig {
    let mut cfg = desktop_ocr_config();
    if let Some(q) = overrides.quality.as_deref() {
        cfg.quality = crate::model::normalize_ocr_quality(q).to_string();
    }
    if let Some(tier) = overrides.model_tier.as_deref() {
        cfg.model_tier = crate::model::normalize_ocr_model_tier(tier).to_string();
    }
    if let Some(angle) = overrides.angle {
        cfg.angle = angle;
    }
    if let Some(layout) = overrides.layout {
        cfg.layout = layout;
    }
    cfg
}

#[cfg(not(target_os = "android"))]
fn pdf_ocr_dpi_for_quality(quality: &str) -> u32 {
    match crate::model::normalize_ocr_quality(quality) {
        "fast" => 140,
        "high" => 240,
        _ => 180,
    }
}

#[cfg(not(target_os = "android"))]
fn pdf_ocr_import_with_cfg(
    path: &Path,
    lang: &str,
    cfg: &DesktopOcrRuntimeConfig,
    force_ocr: bool,
    cached_page_images: &[Option<PathBuf>],
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    let prefer_tesseract = cfg.engine == "tesseract";
    let tess_dpi = pdf_ocr_dpi_for_quality(&cfg.quality);
    let mut primary_err: Option<String> = None;

    if prefer_tesseract && tesseract_available() && pdftoppm_available() {
        match run_tesseract_pdf_import(path, lang, tess_dpi) {
            Ok(result) => return Ok(result),
            Err(e) if e == "OCR cancelled." => return Err(e),
            Err(e) => primary_err = Some(e),
        }
    }

    if let Some(runner) = find_paddle_runner() {
        match run_paddle_runner_with_cfg(
            &runner,
            path,
            0,
            lang,
            cfg,
            force_ocr,
            cached_page_images,
        ) {
            Ok(mut pages) => {
                for page in &mut pages {
                    page.text = sanitize_pdf_page_text(&page.text);
                }
                let text = pages
                    .iter()
                    .map(|page| page.text.clone())
                    .collect::<Vec<_>>()
                    .join(PDF_PAGE_SEPARATOR);
                if text.trim().is_empty() {
                    return Err("OCR did not find readable text in this PDF".to_string());
                }
                return Ok((text, pages, "paddleocr".to_string()));
            }
            Err(e) if e == "OCR cancelled." => return Err(e),
            Err(e) => {
                if primary_err.is_none() {
                    primary_err = Some(e);
                }
            }
        }
    }

    if !prefer_tesseract && tesseract_available() && pdftoppm_available() {
        return run_tesseract_pdf_import(path, lang, tess_dpi);
    }

    Err(primary_err.unwrap_or_else(|| OCR_TOOLS_NOT_FOUND.to_string()))
}

#[cfg(not(target_os = "android"))]
fn image_ocr_import_with_cfg(
    path: &Path,
    lang: &str,
    cfg: &DesktopOcrRuntimeConfig,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    let prefer_tesseract = cfg.engine == "tesseract";
    let mut primary_err: Option<String> = None;

    if prefer_tesseract && tesseract_available() {
        match run_tesseract_image_import(path, lang) {
            Ok(result) => return Ok(result),
            Err(e) if e == "OCR cancelled." => return Err(e),
            Err(e) => primary_err = Some(e),
        }
    }

    if let Some(runner) = find_paddle_runner() {
        match run_paddle_runner_with_cfg(&runner, path, 1, lang, cfg, false, &[]) {
            Ok(mut pages) => {
                for page in &mut pages {
                    page.text = sanitize_pdf_page_text(&page.text);
                }
                let text = pages
                    .iter()
                    .map(|page| page.text.clone())
                    .collect::<Vec<_>>()
                    .join(PDF_PAGE_SEPARATOR);
                if text.trim().is_empty() {
                    return Err("OCR did not find readable text in this image".to_string());
                }
                return Ok((text, pages, "paddleocr".to_string()));
            }
            Err(e) if e == "OCR cancelled." => return Err(e),
            Err(e) => {
                if primary_err.is_none() {
                    primary_err = Some(e);
                }
            }
        }
    }

    if !prefer_tesseract && tesseract_available() {
        return run_tesseract_image_import(path, lang);
    }

    Err(primary_err.unwrap_or_else(|| OCR_TOOLS_NOT_FOUND.to_string()))
}

/// Desktop only: prefers bundled PaddleOCR runner (`wordhunter-paddleocr`),
/// falling back to system pdftoppm + tesseract on non-cancel errors (or trying
/// Tesseract first when `cfg.engine == "tesseract"`).
#[cfg(not(target_os = "android"))]
pub fn pdf_ocr_import(
    path: &Path,
    lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    reset_ocr_cancel();
    let _guard = OcrCancelGuard;
    let cfg = desktop_ocr_config();
    pdf_ocr_import_with_cfg(path, lang, &cfg, false, &[])
}

#[cfg(not(target_os = "android"))]
pub fn pdf_ocr_text(path: &Path, lang: &str) -> Result<String, String> {
    pdf_ocr_import(path, lang).map(|(text, _pages, _engine)| text)
}

/// OCR a single image (JPG/PNG/WebP) to plain text plus its word-box
/// page. Prefers PaddleOCR runner, falling back to Tesseract on non-cancel error
/// (or trying Tesseract first when `cfg.engine == "tesseract"`).
#[cfg(not(target_os = "android"))]
pub fn image_ocr_import(
    path: &Path,
    lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    reset_ocr_cancel();
    let _guard = OcrCancelGuard;
    let cfg = desktop_ocr_config();
    image_ocr_import_with_cfg(path, lang, &cfg)
}

/// OCR a single image (JPG/PNG/WebP) to plain text. Desktop only; see
/// [`pdf_ocr_text`] for the tool chain.
#[cfg(not(target_os = "android"))]
pub fn image_ocr_text(path: &Path, lang: &str) -> Result<String, String> {
    image_ocr_import(path, lang).map(|(text, _pages, _engine)| text)
}

/// Regenerate OCR for a single page of an already-imported PDF or image book,
/// applying optional per-job quality / model-tier / angle / layout overrides.
#[cfg(not(target_os = "android"))]
pub fn pdf_ocr_single_page_with_overrides(
    pdf_path: Option<&Path>,
    fallback_image_path: Option<&Path>,
    page_1based: u32,
    lang: &str,
    overrides: &OcrRegenOverrides,
) -> Result<(PdfOcrPage, String), String> {
    reset_ocr_cancel();
    let _guard = OcrCancelGuard;
    let cfg = effective_desktop_ocr_cfg(overrides);
    pdf_ocr_single_page_desktop_inner(pdf_path, fallback_image_path, page_1based, lang, &cfg)
}

#[cfg(not(target_os = "android"))]
fn pdf_ocr_single_page_desktop_inner(
    pdf_path: Option<&Path>,
    fallback_image_path: Option<&Path>,
    page_1based: u32,
    lang: &str,
    cfg: &DesktopOcrRuntimeConfig,
) -> Result<(PdfOcrPage, String), String> {
    if is_ocr_cancelled() {
        return Err("OCR cancelled.".to_string());
    }
    let dpi = pdf_ocr_dpi_for_quality(&cfg.quality);
    if let Some(pdf) = pdf_path.filter(|p| p.is_file()) {
        let pdf_str = pdf.to_string_lossy();
        let png_bytes = render_pdf_page_png(&pdf_str, page_1based.max(1), dpi)?;
        if is_ocr_cancelled() {
            return Err("OCR cancelled.".to_string());
        }
        let tmp = TempDir::new("ocr-single-page")?;
        let png_path = tmp.path().join("page.png");
        std::fs::write(&png_path, &png_bytes)
            .map_err(|e| format!("Could not write temporary page image: {e}"))?;
        if let Some(cached) = fallback_image_path {
            refresh_cached_page_image_if_mismatched(cached, &png_path);
        }
        let (_text, mut pages, engine) = image_ocr_import_with_cfg(&png_path, lang, cfg)?;
        let page = pages
            .drain(..)
            .next()
            .ok_or_else(|| "OCR did not return page data".to_string())?;
        return Ok((page, engine));
    }
    if let Some(img) = fallback_image_path.filter(|p| p.is_file()) {
        let (_text, mut pages, engine) = image_ocr_import_with_cfg(img, lang, cfg)?;
        let page = pages
            .drain(..)
            .next()
            .ok_or_else(|| "OCR did not return page data".to_string())?;
        return Ok((page, engine));
    }
    Err(
        "Source PDF file and cached page image are unavailable for OCR regeneration."
            .to_string(),
    )
}

/// Regenerate OCR for an entire already-imported PDF or image book. Uses the
/// original `.pdf` file when available, or falls back to cached page images on
/// disk (synced books or photo-imported books).
#[cfg(not(target_os = "android"))]
pub fn pdf_ocr_regenerate_book_with_overrides(
    pdf_path: Option<&Path>,
    fallback_page_images: &[Option<PathBuf>],
    lang: &str,
    overrides: &OcrRegenOverrides,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    reset_ocr_cancel();
    let _guard = OcrCancelGuard;
    let cfg = effective_desktop_ocr_cfg(overrides);
    if let Some(pdf) = pdf_path.filter(|p| {
        p.is_file()
            && p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    }) {
        // Explicit OCR regeneration must bypass any broken embedded PDF text layer
        // (`--force-ocr`) and refresh cached page images whose aspect ratio changed.
        return pdf_ocr_import_with_cfg(pdf, lang, &cfg, true, fallback_page_images);
    }
    if fallback_page_images
        .iter()
        .any(|p| p.as_deref().is_some_and(Path::is_file))
    {
        let mut out_pages = Vec::with_capacity(fallback_page_images.len());
        let mut last_engine = String::new();
        for (idx, img_opt) in fallback_page_images.iter().enumerate() {
            if is_ocr_cancelled() {
                return Err("OCR cancelled.".to_string());
            }
            if let Some(img_path) = img_opt.as_deref().filter(|p| p.is_file()) {
                match image_ocr_import_with_cfg(img_path, lang, &cfg) {
                    Ok((_text, mut pages, engine)) => {
                        if let Some(page) = pages.drain(..).next() {
                            out_pages.push(page);
                        } else {
                            out_pages.push(PdfOcrPage {
                                image_name: String::new(),
                                width: 0.0,
                                height: 0.0,
                                text: String::new(),
                                corrected_text: None,
                                words: Vec::new(),
                                lines: Vec::new(),
                                bounds_version: String::new(),
                            });
                        }
                        last_engine = engine;
                    }
                    Err(e) if e == "OCR cancelled." => return Err(e),
                    Err(e) if e.contains("did not find readable text") => {
                        out_pages.push(PdfOcrPage {
                            image_name: String::new(),
                            width: 0.0,
                            height: 0.0,
                            text: String::new(),
                            corrected_text: None,
                            words: Vec::new(),
                            lines: Vec::new(),
                            bounds_version: String::new(),
                        });
                    }
                    Err(e) => return Err(format!("Page {}: {e}", idx + 1)),
                }
            } else {
                out_pages.push(PdfOcrPage {
                    image_name: String::new(),
                    width: 0.0,
                    height: 0.0,
                    text: String::new(),
                    corrected_text: None,
                    words: Vec::new(),
                    lines: Vec::new(),
                    bounds_version: String::new(),
                });
            }
        }
        let full_text = out_pages
            .iter()
            .map(|p| sanitize_pdf_page_text(&p.text))
            .collect::<Vec<_>>()
            .join(PDF_PAGE_SEPARATOR);
        if full_text.trim().is_empty() {
            return Err("OCR did not find readable text in this book".to_string());
        }
        return Ok((full_text, out_pages, last_engine));
    }
    Err(
        "Source PDF file and cached page images are unavailable for OCR regeneration."
            .to_string(),
    )
}

/// On-device Android PDF OCR via `PdfRenderer` + MNN PP-OCRv5 Mobile FP16.
#[cfg(target_os = "android")]
pub fn pdf_ocr_import(
    path: &Path,
    lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    reset_ocr_cancel();
    let _guard = OcrCancelGuard;
    crate::android_ocr::pdf_ocr_import_android(path, lang)
}

/// On-device Android PDF OCR returning plain text.
#[cfg(target_os = "android")]
pub fn pdf_ocr_text(path: &Path, lang: &str) -> Result<String, String> {
    pdf_ocr_import(path, lang).map(|(text, _pages, _engine)| text)
}

/// On-device Android image OCR via MNN PP-OCRv5 Mobile FP16.
#[cfg(target_os = "android")]
pub fn image_ocr_import(
    path: &Path,
    lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    reset_ocr_cancel();
    let _guard = OcrCancelGuard;
    crate::android_ocr::image_ocr_import_android(path, lang)
}

/// On-device Android image OCR returning plain text.
#[cfg(target_os = "android")]
pub fn image_ocr_text(path: &Path, lang: &str) -> Result<String, String> {
    image_ocr_import(path, lang).map(|(text, _pages, _engine)| text)
}

/// Regenerate OCR for a single page of an already-imported PDF or image book on Android.
#[cfg(target_os = "android")]
pub fn pdf_ocr_single_page_with_overrides(
    pdf_path: Option<&Path>,
    fallback_image_path: Option<&Path>,
    page_1based: u32,
    lang: &str,
    overrides: &OcrRegenOverrides,
) -> Result<(PdfOcrPage, String), String> {
    reset_ocr_cancel();
    let _guard = OcrCancelGuard;
    crate::android_ocr::pdf_ocr_single_page_android_with_options(
        pdf_path,
        fallback_image_path,
        page_1based,
        lang,
        overrides.quality.as_deref(),
        overrides.model_tier.as_deref(),
    )
}

/// Regenerate OCR for an entire already-imported PDF or image book on Android.
#[cfg(target_os = "android")]
pub fn pdf_ocr_regenerate_book_with_overrides(
    pdf_path: Option<&Path>,
    fallback_page_images: &[Option<std::path::PathBuf>],
    lang: &str,
    overrides: &OcrRegenOverrides,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    reset_ocr_cancel();
    let _guard = OcrCancelGuard;
    if let Some(pdf) = pdf_path.filter(|p| {
        p.is_file()
            && p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    }) {
        return crate::android_ocr::pdf_ocr_import_android_with_options(
            pdf,
            lang,
            overrides.quality.as_deref(),
            overrides.model_tier.as_deref(),
        );
    }
    if fallback_page_images
        .iter()
        .any(|p| p.as_deref().is_some_and(Path::is_file))
    {
        let mut out_pages = Vec::with_capacity(fallback_page_images.len());
        let mut last_engine = String::new();
        for (idx, img_opt) in fallback_page_images.iter().enumerate() {
            if is_ocr_cancelled() {
                return Err("OCR cancelled.".to_string());
            }
            if let Some(img_path) = img_opt.as_deref().filter(|p| p.is_file()) {
                match crate::android_ocr::image_ocr_import_android_with_options(
                    img_path,
                    lang,
                    overrides.quality.as_deref(),
                    overrides.model_tier.as_deref(),
                ) {
                    Ok((_text, mut pages, engine)) => {
                        if let Some(page) = pages.drain(..).next() {
                            out_pages.push(page);
                        } else {
                            out_pages.push(PdfOcrPage {
                                image_name: String::new(),
                                width: 0.0,
                                height: 0.0,
                                text: String::new(),
                                corrected_text: None,
                                words: Vec::new(),
                                lines: Vec::new(),
                                bounds_version: String::new(),
                            });
                        }
                        last_engine = engine;
                    }
                    Err(e) if e == "OCR cancelled." => return Err(e),
                    Err(e) if e.contains("did not find readable text") => {
                        out_pages.push(PdfOcrPage {
                            image_name: String::new(),
                            width: 0.0,
                            height: 0.0,
                            text: String::new(),
                            corrected_text: None,
                            words: Vec::new(),
                            lines: Vec::new(),
                            bounds_version: String::new(),
                        });
                    }
                    Err(e) => return Err(format!("Page {}: {e}", idx + 1)),
                }
            } else {
                out_pages.push(PdfOcrPage {
                    image_name: String::new(),
                    width: 0.0,
                    height: 0.0,
                    text: String::new(),
                    corrected_text: None,
                    words: Vec::new(),
                    lines: Vec::new(),
                    bounds_version: String::new(),
                });
            }
        }
        let full_text = out_pages
            .iter()
            .map(|p| sanitize_pdf_page_text(&p.text))
            .collect::<Vec<_>>()
            .join(PDF_PAGE_SEPARATOR);
        if full_text.trim().is_empty() {
            return Err("OCR did not find readable text in this book".to_string());
        }
        return Ok((full_text, out_pages, last_engine));
    }
    Err(
        "Source PDF file and cached page images are unavailable for OCR regeneration."
            .to_string(),
    )
}

/// Render one PDF page (`page_1based`) to PNG bytes at `dpi`.
/// Desktop prefers the bundled OCR runner's built-in PDFium `--render-page`
/// fast path (zero `pdftoppm` dependency), falling back to system `pdftoppm`
/// only when no runner exists or PDFium rendering fails.
#[cfg(not(target_os = "android"))]
pub fn render_pdf_page_png(pdf_path: &str, page_1based: u32, dpi: u32) -> Result<Vec<u8>, String> {
    let tmp = TempDir::new("pdf-page")?;
    let mut runner_err: Option<String> = None;
    if let Some(runner) = find_paddle_runner() {
        let out_png = tmp.path().join("page.png");
        match render_pdf_page_png_via_runner(&runner, pdf_path, page_1based, dpi, &out_png) {
            Ok(bytes) => return Ok(bytes),
            Err(err) => runner_err = Some(err),
        }
    }
    if pdftoppm_available() {
        return render_pdf_page_png_inner(pdf_path, page_1based, dpi, tmp.path());
    }
    Err(runner_err.unwrap_or_else(|| OCR_TOOLS_NOT_FOUND.to_string()))
}

#[cfg(not(target_os = "android"))]
fn render_pdf_page_png_via_runner(
    runner: &Path,
    pdf_path: &str,
    page_1based: u32,
    dpi: u32,
    out_png: &Path,
) -> Result<Vec<u8>, String> {
    let mut command = Command::new(runner);
    command
        .arg("--render-page")
        .arg(page_1based.to_string())
        .arg("--dpi")
        .arg(dpi.to_string())
        .arg("--input")
        .arg(pdf_path)
        .arg("--out-png")
        .arg(out_png);
    if let Some(parent) = runner.parent() {
        command.current_dir(parent);
    }
    let output = run_command_with_timeout(
        &mut command,
        "PaddleOCR PDF renderer",
        60,
        4 * 1024 * 1024,
        None,
    )
    .map_err(|(_, msg)| msg)?;
    if output.status != 0 {
        return Err(tool_failure_buf("PaddleOCR PDF renderer", &output));
    }
    let bytes = std::fs::read(out_png).map_err(|e| {
        format!(
            "PaddleOCR PDF renderer did not produce {}: {e}",
            out_png.display()
        )
    })?;
    if bytes.is_empty() {
        return Err("PaddleOCR PDF renderer wrote an empty PNG".to_string());
    }
    Ok(bytes)
}

/// Android page rendering via the platform `PdfRenderer` (JNI
/// bridge in `android_jni`), mirroring production's Android path.
#[cfg(target_os = "android")]
pub fn render_pdf_page_png(pdf_path: &str, page_1based: u32, dpi: u32) -> Result<Vec<u8>, String> {
    crate::android_jni::render_pdf_page_png_android(pdf_path, page_1based, dpi)
}

#[cfg(not(target_os = "android"))]
fn render_pdf_page_png_inner(
    pdf_path: &str,
    page_1based: u32,
    dpi: u32,
    tmp: &Path,
) -> Result<Vec<u8>, String> {
    let prefix = tmp.join("page");
    let mut command = Command::new(pdftoppm_bin());
    command
        .arg("-png")
        .arg("-r")
        .arg(dpi.to_string())
        .arg("-f")
        .arg(page_1based.to_string())
        .arg("-l")
        .arg(page_1based.to_string())
        .arg("--")
        .arg(pdf_path)
        .arg(&prefix);
    let output = run_command_with_timeout(&mut command, "pdftoppm", 60, 4 * 1024 * 1024, None)
        .map_err(|(not_found, msg)| {
            if not_found {
                OCR_TOOLS_NOT_FOUND.to_string()
            } else {
                msg
            }
        })?;
    if output.status != 0 {
        return Err(tool_failure_buf("pdftoppm", &output));
    }
    // pdftoppm zero-pads the page number to the document's page-count
    // width, so scan for the single rendered PNG instead of guessing.
    let png = std::fs::read_dir(tmp)
        .map_err(|e| e.to_string())?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .find(|page| {
            page.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        })
        .ok_or_else(|| "pdftoppm rendered no page image".to_string())?;
    std::fs::read(&png).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "android"))]
fn env_bin(var: &str, fallback: &str) -> std::ffi::OsString {
    std::env::var_os(var)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| fallback.into())
}

#[cfg(not(target_os = "android"))]
fn tesseract_bin() -> std::ffi::OsString {
    env_bin("WORDHUNTER_TESSERACT", "tesseract")
}

#[cfg(not(target_os = "android"))]
fn pdftoppm_bin() -> std::ffi::OsString {
    env_bin("WORDHUNTER_PDFTOPPM", "pdftoppm")
}

/// Production probes pdftoppm the same way (`-v` must exit successfully).
#[cfg(not(target_os = "android"))]
fn binary_works(bin: &std::ffi::OsStr, arg: &str) -> bool {
    let mut command = Command::new(bin);
    command
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    no_window(&mut command);
    command.status().is_ok_and(|status| status.success())
}

#[cfg(not(target_os = "android"))]
fn tesseract_available() -> bool {
    binary_works(&tesseract_bin(), "--version")
}

#[cfg(not(target_os = "android"))]
fn pdftoppm_available() -> bool {
    binary_works(&pdftoppm_bin(), "-v")
}

/// Never pop a visible console window on Windows when spawning helpers.
#[cfg(not(target_os = "android"))]
fn no_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

/// Last ~600 chars of a tool's output, for error messages.
#[cfg(not(target_os = "android"))]
fn excerpt(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= 600 {
        return text.to_string();
    }
    let start = text.char_indices().nth_back(599).map_or(0, |(i, _)| i);
    format!("...{}", &text[start..])
}

#[cfg(not(target_os = "android"))]
struct CmdOutput {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    status: i32,
}

#[cfg(not(target_os = "android"))]
fn read_pipe_capped<R: Read>(mut pipe: R, cap: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.len() < cap {
                    let take = n.min(cap - out.len());
                    out.extend_from_slice(&buf[..take]);
                }
            }
        }
    }
    out
}

/// Run a child process with timeout and capped stdout/stderr buffers so hung
/// external helpers cannot freeze a worker thread or exhaust memory.
#[cfg(not(target_os = "android"))]
fn run_command_with_timeout(
    command: &mut Command,
    tool: &str,
    budget_secs: u64,
    max_output_bytes: usize,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<CmdOutput, (bool, String)> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err((true, format!("{tool} not found")));
        }
        Err(e) => return Err((false, format!("Could not start {tool}: {e}"))),
    };
    let out_pipe = child.stdout.take().expect("stdout piped");
    let err_pipe = child.stderr.take().expect("stderr piped");
    let err_cap = (max_output_bytes / 4).max(256 * 1024).min(max_output_bytes);
    let out_thread = std::thread::spawn(move || read_pipe_capped(out_pipe, max_output_bytes));
    let err_thread = std::thread::spawn(move || read_pipe_capped(err_pipe, err_cap));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(budget_secs);
    let status = loop {
        if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_thread.join();
            let _ = err_thread.join();
            return Err((false, "OCR cancelled.".to_string()));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err((
                        false,
                        format!("{tool} timed out after {budget_secs} seconds"),
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err((false, format!("{tool} failed to run: {e}")));
            }
        }
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(CmdOutput {
        stdout,
        stderr,
        status: status.code().unwrap_or(-1),
    })
}

#[cfg(not(target_os = "android"))]
fn tool_failure_buf(tool: &str, output: &CmdOutput) -> String {
    let mut message = String::from_utf8_lossy(&output.stderr).into_owned();
    if message.trim().is_empty() {
        message = String::from_utf8_lossy(&output.stdout).into_owned();
    }
    if message.trim().is_empty() {
        format!("{tool} failed with exit code {}", output.status)
    } else {
        format!(
            "{tool} failed with exit code {}: {}",
            output.status,
            excerpt(&message)
        )
    }
}

#[cfg(not(target_os = "android"))]
struct TempDir(PathBuf);

#[cfg(not(target_os = "android"))]
impl TempDir {
    fn new(tag: &str) -> Result<Self, String> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "wordhunter-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(TempDir(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

#[cfg(not(target_os = "android"))]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A failed tesseract attempt; `language_load_failure` marks the
/// missing-tessdata failures that are worth one retry without `-l`.
#[cfg(not(target_os = "android"))]
struct TesseractFailure {
    message: String,
    language_load_failure: bool,
}

#[cfg(not(target_os = "android"))]
fn tesseract_image_text(bin: &std::ffi::OsStr, path: &Path, lang: &str) -> Result<String, String> {
    let code = tesseract_lang(&ocr_lang_base(lang));
    match tesseract_once(bin, path, Some(code)) {
        Ok(text) => Ok(text),
        Err(failure) if failure.language_load_failure => {
            // The requested tessdata is not installed: retry once with
            // tesseract's `-l`-less default (`eng`) before giving up.
            // Other failures are returned unchanged, without a retry.
            match tesseract_once(bin, path, None) {
                Ok(text) => Ok(text),
                Err(retry) => Err(retry.message),
            }
        }
        Err(failure) => Err(failure.message),
    }
}

#[cfg(not(target_os = "android"))]
fn tesseract_once(
    bin: &std::ffi::OsStr,
    path: &Path,
    lang_code: Option<&str>,
) -> Result<String, TesseractFailure> {
    let mut command = Command::new(bin);
    command.arg(path).arg("stdout").arg("--psm").arg("6");
    if let Some(code) = lang_code {
        command.arg("-l").arg(code);
    }
    let output = match run_command_with_timeout(&mut command, "tesseract", 120, 16 * 1024 * 1024, Some(&OCR_CANCEL_REQUESTED)) {
        Ok(output) => output,
        Err((true, _)) => {
            return Err(TesseractFailure {
                message: OCR_TOOLS_NOT_FOUND.to_string(),
                language_load_failure: false,
            });
        }
        Err((false, msg)) => {
            return Err(TesseractFailure {
                message: msg,
                language_load_failure: false,
            });
        }
    };
    if output.status != 0 {
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        let language_load_failure = combined.contains("Failed loading language")
            || combined.contains("Error opening data file")
            || combined.contains("specified language");
        return Err(TesseractFailure {
            message: tool_failure_buf("tesseract", &output),
            language_load_failure,
        });
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        return Err(TesseractFailure {
            message: "OCR did not find readable text in this image".to_string(),
            language_load_failure: false,
        });
    }
    Ok(text)
}

#[cfg(not(target_os = "android"))]
fn tesseract_pdf_pages_with_dpi(
    path: &Path,
    lang: &str,
    dpi: u32,
) -> Result<Vec<PdfOcrPage>, String> {
    let tmp = TempDir::new("ocr-pdf")?;
    tesseract_pdf_pages_inner(path, tmp.path(), lang, dpi)
}

#[cfg(not(target_os = "android"))]
fn tesseract_pdf_pages_inner(
    path: &Path,
    tmp: &Path,
    lang: &str,
    dpi: u32,
) -> Result<Vec<PdfOcrPage>, String> {
    let prefix = tmp.join("page");
    let mut command = Command::new(pdftoppm_bin());
    command
        .arg("-png")
        .arg("-r")
        .arg(dpi.to_string())
        .arg("-l")
        .arg(MAX_OCR_PAGES.to_string())
        .arg("--")
        .arg(path)
        .arg(&prefix);
    let output = run_command_with_timeout(&mut command, "pdftoppm", 180, 4 * 1024 * 1024, Some(&OCR_CANCEL_REQUESTED))
        .map_err(|(not_found, msg)| {
            if not_found {
                OCR_TOOLS_NOT_FOUND.to_string()
            } else {
                msg
            }
        })?;
    if output.status != 0 {
        return Err(tool_failure_buf("pdftoppm", &output));
    }

    let mut pages: Vec<PathBuf> = std::fs::read_dir(tmp)
        .map_err(|e| e.to_string())?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|page| {
            page.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        })
        .collect();
    pages.sort();
    if pages.is_empty() {
        return Err("pdftoppm rendered no pages from this PDF".to_string());
    }

    let bin = tesseract_bin();
    let mut ocr_pages = Vec::new();
    for page_path in &pages {
        let text = match tesseract_image_text(&bin, page_path, lang) {
            Ok(text) => text,
            // A blank page is not a failed import; keep an empty entry so
            // later pages keep their PDF page numbers.
            Err(e) if e == "OCR did not find readable text in this image" => String::new(),
            Err(e) => return Err(e),
        };
        let (words, width, height) = tesseract_image_geometry(&bin, page_path, lang)
            .unwrap_or_else(|| (Vec::new(), 0.0, 0.0));
        if OCR_CANCEL_REQUESTED.load(std::sync::atomic::Ordering::Acquire) {
            return Err("OCR cancelled.".to_string());
        }
        ocr_pages.push(PdfOcrPage {
            image_name: String::new(),
            width,
            height,
            text,
            corrected_text: None,
            words,
            lines: Vec::new(),
            bounds_version: String::new(),
        });
    }
    if ocr_pages.iter().all(|page| page.text.trim().is_empty()) {
        return Err("OCR did not find readable text in this PDF".to_string());
    }
    Ok(ocr_pages)
}

/// Word boxes for one image via tesseract TSV output (level-5 word
/// rows), plus PNG pixel dimensions when readable. Best-effort: any
/// failure yields `None` and the plain-text import still stands.
#[cfg(not(target_os = "android"))]
fn tesseract_image_geometry(
    bin: &std::ffi::OsStr,
    path: &Path,
    lang: &str,
) -> Option<(Vec<OcrWordBox>, f64, f64)> {
    let code = tesseract_lang(&ocr_lang_base(lang));
    let words = tesseract_tsv_once(bin, path, Some(code))
        .or_else(|failure| {
            if failure.language_load_failure {
                tesseract_tsv_once(bin, path, None)
            } else {
                Err(failure)
            }
        })
        .ok()?;
    let (width, height) = png_size(path).unwrap_or((0.0, 0.0));
    Some((words, width, height))
}

#[cfg(not(target_os = "android"))]
fn tesseract_tsv_once(
    bin: &std::ffi::OsStr,
    path: &Path,
    lang_code: Option<&str>,
) -> Result<Vec<OcrWordBox>, TesseractFailure> {
    let mut command = Command::new(bin);
    command
        .arg(path)
        .arg("stdout")
        .arg("--psm")
        .arg("6")
        .arg("tsv");
    if let Some(code) = lang_code {
        command.arg("-l").arg(code);
    }
    let output = match run_command_with_timeout(&mut command, "tesseract", 120, 16 * 1024 * 1024, Some(&OCR_CANCEL_REQUESTED)) {
        Ok(output) => output,
        Err((true, _)) => {
            return Err(TesseractFailure {
                message: OCR_TOOLS_NOT_FOUND.to_string(),
                language_load_failure: false,
            });
        }
        Err((false, msg)) => {
            return Err(TesseractFailure {
                message: msg,
                language_load_failure: false,
            });
        }
    };
    if output.status != 0 {
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        let language_load_failure = combined.contains("Failed loading language")
            || combined.contains("Error opening data file")
            || combined.contains("specified language");
        return Err(TesseractFailure {
            message: tool_failure_buf("tesseract", &output),
            language_load_failure,
        });
    }
    // TSV columns: level, page_num, block_num, par_num, line_num,
    // word_num, left, top, width, height, conf, text.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut words = Vec::new();
    for line in stdout.lines().skip(1) {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 12 || cols[0] != "5" {
            continue;
        }
        let text = cols[11].trim();
        if text.is_empty() {
            continue;
        }
        let num = |index: usize| cols[index].parse::<f64>().unwrap_or(0.0);
        let conf = cols[10].parse::<f64>().unwrap_or(-1.0);
        words.push(OcrWordBox {
            text: text.to_string(),
            x: num(6),
            y: num(7),
            width: num(8),
            height: num(9),
            confidence: (conf >= 0.0).then(|| conf / 100.0),
        });
    }
    Ok(words)
}

/// `(width, height)` from an image file header via `image::image_dimensions`.
#[cfg(not(target_os = "android"))]
fn png_size(path: &Path) -> Option<(f64, f64)> {
    let (width, height) = image::image_dimensions(path).ok()?;
    (width > 0 && height > 0).then_some((f64::from(width), f64::from(height)))
}

/// Effective OCR language base: `WORDHUNTER_OCR_LANG` (trimmed, non-empty)
/// overrides the passed profile `lang`; the result is normalized to its
/// base subtag (`split('-')[0].split('_')[0]`, lowercased), e.g. `de-DE`
/// and `pt_BR` become `de` / `pt`.
#[cfg(not(target_os = "android"))]
fn ocr_lang_base(lang: &str) -> String {
    let env_lang = std::env::var("WORDHUNTER_OCR_LANG").unwrap_or_default();
    let raw = if env_lang.trim().is_empty() {
        lang
    } else {
        env_lang.trim()
    };
    raw.trim()
        .split('-')
        .next()
        .unwrap_or_default()
        .split('_')
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

/// Language passed to the PaddleOCR runner (`--lang`), mirroring
/// production: there is no translation table in
/// `src-tauri/src/pdf_ocr/mod.rs` — `requested_lang` sanitizes/defaults
/// (`"en"` when empty) and passes the profile language through verbatim
/// (`en`->`en`, `ja`->`ja`, `zh`->`zh`, `de`->`de`, …), and the runner
/// itself derives the recognizer from that base (`ocr-runner`'s
/// `recognizer_family`: de/pl/fr/es/it/pt/…->latin, ru/uk/be->eslav,
/// bg/mk/sr/…->cyrillic, el/grc->el, ar/fa/ur/ug->arabic,
/// hi/mr/ne/sa->devanagari, ko->korean, th->th, otherwise a `{base}_rec`
/// model if present else the bundled Chinese/English model). So the
/// runner code here is the normalized base unchanged, with production's
/// empty->`en` fallback.
#[cfg(not(target_os = "android"))]
fn paddle_runner_lang(base: &str) -> String {
    let cleaned: String = base
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_' || *c == '-')
        .take(16)
        .collect();
    if cleaned.is_empty() {
        "en".to_string()
    } else {
        cleaned
    }
}

/// tesseract `-l` code for a normalized language base. Anything not
/// listed falls back to `eng` (tesseract's own default).
#[cfg(not(target_os = "android"))]
fn tesseract_lang(base: &str) -> &'static str {
    match base {
        "en" => "eng",
        "de" => "deu",
        "es" => "spa",
        "fr" => "fra",
        "it" => "ita",
        "pl" => "pol",
        "pt" => "por",
        "ru" => "rus",
        "uk" => "ukr",
        "ja" => "jpn",
        "zh" => "chi_sim",
        "la" => "lat",
        "grc" => "grc",
        _ => "eng",
    }
}

#[cfg(not(target_os = "android"))]
fn paddle_runner_name() -> &'static str {
    if cfg!(windows) {
        "wordhunter-paddleocr.exe"
    } else {
        "wordhunter-paddleocr"
    }
}

/// Where a usable PaddleOCR runner may live, best first (production's
/// `runner_candidates`, minus Tauri's resource dir which the native build
/// does not have, plus this repo's `src-tauri/ocr-runtime/bin/` for running
/// from a checkout).
#[cfg(not(target_os = "android"))]
fn find_paddle_runner() -> Option<PathBuf> {
    let name = paddle_runner_name();
    let mut candidates = Vec::new();
    if let Ok(path) = std::env::var("WORDHUNTER_PADDLEOCR_RUNNER") {
        if !path.trim().is_empty() {
            candidates.push(PathBuf::from(path));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("ocr-runtime").join("bin").join(name));
            candidates.push(
                dir.join("resources")
                    .join("ocr-runtime")
                    .join("bin")
                    .join(name),
            );
            candidates.push(
                dir.join("..")
                    .join("lib")
                    .join("wordhunter-native")
                    .join("ocr-runtime")
                    .join("bin")
                    .join(name),
            );
            candidates.push(
                dir.join("..")
                    .join("Resources")
                    .join("ocr-runtime")
                    .join("bin")
                    .join(name),
            );
            candidates.push(dir.join("ocr-runtime").join(name));
        }
    }
    #[cfg(target_os = "linux")]
    candidates.push(
        PathBuf::from("/usr/lib/wordhunter-native/ocr-runtime/bin").join(name),
    );
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("src-tauri")
            .join("ocr-runtime")
            .join("bin")
            .join(name),
    );
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            candidates.push(
                ancestor
                    .join("src-tauri")
                    .join("ocr-runtime")
                    .join("bin")
                    .join(name),
            );
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// The runner resolves its models as `<runtime>/models` from its own
/// location (`.../ocr-runtime/bin/<runner>` -> `.../ocr-runtime/models`);
/// pass that directory explicitly when it exists (production relies on the
/// default by running the runner with the bin dir as working directory).
#[cfg(not(target_os = "android"))]
fn paddle_models_dir(runner: &Path) -> Option<PathBuf> {
    let parent = runner.parent()?;
    let models = if parent.file_name().and_then(|n| n.to_str()) == Some("bin") {
        parent.parent()?.join("models")
    } else {
        parent.join("models")
    };
    models.is_dir().then_some(models)
}

/// Overwrite a cached book page PNG when its aspect ratio differs from the
/// newly rendered PDFium page image (e.g. legacy padded/cropped renders), so
/// offline overlay coordinates stay aligned with the displayed image.
#[cfg(not(target_os = "android"))]
fn refresh_cached_page_image_if_mismatched(cached_path: &Path, fresh_png_path: &Path) {
    if !cached_path.is_file() || !fresh_png_path.is_file() {
        return;
    }
    let Ok((old_w, old_h)) = image::image_dimensions(cached_path) else {
        return;
    };
    let Ok((new_w, new_h)) = image::image_dimensions(fresh_png_path) else {
        return;
    };
    if old_w == 0 || old_h == 0 || new_w == 0 || new_h == 0 {
        return;
    }
    let old_ratio = f64::from(old_w) / f64::from(old_h);
    let new_ratio = f64::from(new_w) / f64::from(new_h);
    if ((old_ratio - new_ratio).abs() / new_ratio.max(0.001)) > 0.02 {
        // Atomic replace via sibling temp file so the UI image loader never
        // observes a half-written PNG while regenerating in the background.
        let tmp_name = format!(
            ".{}.tmp.{}.png",
            cached_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("page"),
            std::process::id()
        );
        let tmp_path = cached_path.with_file_name(tmp_name);
        if std::fs::copy(fresh_png_path, &tmp_path).is_ok() {
            if std::fs::rename(&tmp_path, cached_path).is_err() {
                let _ = std::fs::remove_file(cached_path);
                if std::fs::rename(&tmp_path, cached_path).is_err() {
                    let _ = std::fs::remove_file(&tmp_path);
                }
            }
        }
    }
}

/// Run the PaddleOCR runner over `input` (`max_pages` 0 = all pages, the
/// runner's convention) and return the joined page texts, possibly empty.
/// Tries `--device auto` first and retries on the CPU like production does
/// (without production's job deadlines/cancellation).
#[cfg(not(target_os = "android"))]
fn run_paddle_runner_with_cfg(
    runner: &Path,
    input: &Path,
    max_pages: u64,
    lang: &str,
    cfg: &DesktopOcrRuntimeConfig,
    force_ocr: bool,
    cached_page_images: &[Option<PathBuf>],
) -> Result<Vec<PdfOcrPage>, String> {
    let tmp = TempDir::new("paddleocr")?;
    let capped_pages = if max_pages == 0 {
        MAX_OCR_PAGES as u64
    } else {
        max_pages.min(MAX_OCR_PAGES as u64)
    };
    run_paddle_runner_inner(
        runner,
        input,
        capped_pages,
        lang,
        tmp.path(),
        cfg,
        force_ocr,
        cached_page_images,
    )
}

#[cfg(not(target_os = "android"))]
fn platform_gpu_provider() -> Option<&'static str> {
    #[cfg(windows)]
    {
        Some("directml")
    }
    #[cfg(target_os = "linux")]
    {
        Some("webgpu")
    }
    #[cfg(target_os = "macos")]
    {
        Some("coreml")
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// Probe hardware OCR acceleration via `wordhunter-paddleocr --gpu-status`.
/// Returns `(status, provider)` parsed from its JSON stdout.
#[cfg(not(target_os = "android"))]
pub(crate) fn probe_paddle_gpu_status() -> Result<(String, String), String> {
    let runner = find_paddle_runner().ok_or_else(|| OCR_TOOLS_NOT_FOUND.to_string())?;
    let mut command = Command::new(&runner);
    command.arg("--gpu-status");
    if let Some(models_dir) = paddle_models_dir(&runner) {
        command.arg("--models-dir").arg(models_dir);
    }
    if let Some(parent) = runner.parent() {
        command.current_dir(parent);
    }
    let output = run_command_with_timeout(
        &mut command,
        "PaddleOCR GPU check",
        30,
        1024 * 1024,
        None,
    )
    .map_err(|(not_found, msg)| {
        if not_found {
            format!("PaddleOCR runner not found: {}", runner.display())
        } else {
            msg
        }
    })?;
    if output.status != 0 {
        return Err(tool_failure_buf("PaddleOCR GPU check", &output));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let json_line = stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with('{'))
        .unwrap_or_else(|| stdout.trim());
    let parsed: serde_json::Value = serde_json::from_str(json_line)
        .map_err(|e| format!("PaddleOCR GPU check returned invalid JSON: {e}"))?;
    let status = parsed
        .get("status")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unavailable")
        .to_string();
    let provider = parsed
        .get("provider")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("cpu")
        .to_string();
    Ok((status, provider))
}

#[cfg(not(target_os = "android"))]
#[allow(clippy::too_many_arguments)]
fn run_paddle_runner_inner(
    runner: &Path,
    input: &Path,
    max_pages: u64,
    lang: &str,
    tmp: &Path,
    cfg: &DesktopOcrRuntimeConfig,
    force_ocr: bool,
    cached_page_images: &[Option<PathBuf>],
) -> Result<Vec<PdfOcrPage>, String> {
    let pages_dir = tmp.join("pages");
    std::fs::create_dir_all(&pages_dir).map_err(|e| e.to_string())?;
    let json_path = tmp.join("ocr.json");
    let runner_lang = paddle_runner_lang(&ocr_lang_base(lang));
    let models_dir = paddle_models_dir(runner);
    let extra_models_dir = crate::store::desktop_ocr_models_dir().ok();

    let (render_width, ocr_max_side) = match cfg.quality.as_str() {
        "fast" => (1280, 1280),
        "high" => (2400, 2400),
        _ => (1800, 1800),
    };
    let model_tier = if cfg.model_tier == "medium" {
        "medium"
    } else {
        "small"
    };
    let devices: Vec<&'static str> = match cfg.device.as_str() {
        "cpu" => vec!["cpu"],
        "gpu" => {
            let provider = platform_gpu_provider().ok_or_else(|| {
                "GPU OCR acceleration is not available on this platform (switch OCR device to Auto or CPU)."
                    .to_string()
            })?;
            vec![provider]
        }
        _ => vec!["auto", "cpu"],
    };
    // Whole-book OCR on 100+ page scans with Medium + Layout can take >5 minutes
    // (especially on CPU fallback); match Tauri's 60-minute budget for multi-page
    // PDFs while keeping single-page calls bounded to 3 minutes. Cancellation is
    // polled every 50 ms via `OCR_CANCEL_REQUESTED`.
    let timeout_secs = if max_pages == 1 { 180 } else { 3600 };

    let mut try_force_ocr = force_ocr;
    let mut accelerated_error = None;
    for (attempt_idx, &device) in devices.iter().enumerate() {
        if attempt_idx > 0 {
            // Clear the failed accelerated attempt's partial output, like
            // production's `reset_attempt_output`.
            let _ = std::fs::remove_file(&json_path);
            let _ = std::fs::remove_dir_all(&pages_dir);
            std::fs::create_dir_all(&pages_dir).map_err(|e| e.to_string())?;
        }
        let output = loop {
            let mut command = Command::new(runner);
            command
                .arg("--input")
                .arg(input)
                .arg("--output-dir")
                .arg(&pages_dir)
                .arg("--json")
                .arg(&json_path)
                .arg("--lang")
                .arg(&runner_lang)
                .arg("--max-pages")
                .arg(max_pages.to_string())
                .arg("--render-width")
                .arg(render_width.to_string())
                .arg("--ocr-max-side")
                .arg(ocr_max_side.to_string())
                .arg("--model-tier")
                .arg(model_tier)
                .arg("--device")
                .arg(device);
            if let Some(models_dir) = &models_dir {
                command.arg("--models-dir").arg(models_dir);
            }
            if let Some(extra_dir) = &extra_models_dir {
                command.arg("--extra-models-dir").arg(extra_dir);
            }
            if cfg.angle {
                command.arg("--angle");
            }
            if !cfg.layout {
                command.arg("--no-layout");
            }
            if try_force_ocr {
                command.arg("--force-ocr");
            }
            if let Some(parent) = runner.parent() {
                command.current_dir(parent);
            }
            let out = match run_command_with_timeout(
                &mut command,
                "PaddleOCR runner",
                timeout_secs,
                16 * 1024 * 1024,
                Some(&OCR_CANCEL_REQUESTED),
            ) {
                Ok(output) => output,
                Err((true, _)) => {
                    return Err(format!("PaddleOCR runner not found: {}", runner.display()));
                }
                Err((false, msg)) => return Err(msg),
            };
            if try_force_ocr
                && out.status != 0
                && String::from_utf8_lossy(&out.stderr).contains("unknown argument: --force-ocr")
            {
                try_force_ocr = false;
                continue;
            }
            break out;
        };
        if output.status != 0 {
            let error = if cfg.device == "gpu" {
                format!(
                    "GPU OCR ({device}) is unavailable or failed (switch OCR device to Auto or CPU to fall back to CPU): {}",
                    tool_failure_buf("runner", &output)
                )
            } else {
                format!(
                    "PaddleOCR runner failed (device {device}): {}",
                    tool_failure_buf("runner", &output)
                )
            };
            if attempt_idx + 1 < devices.len() {
                accelerated_error = Some(error);
                continue;
            }
            return Err(match accelerated_error {
                Some(accelerated) => format!(
                    "Accelerated OCR failed; the CPU fallback also failed.\n\nAccelerated attempt:\n{accelerated}\n\nCPU fallback:\n{error}"
                ),
                None => error,
            });
        }
        let pages = paddle_runner_pages(&json_path)?;
        if !cached_page_images.is_empty() {
            for (idx, cached_opt) in cached_page_images.iter().enumerate() {
                if let Some(cached_path) = cached_opt.as_deref() {
                    let fresh_path = pages_dir.join(format!("pdf-page-{:04}.png", idx + 1));
                    refresh_cached_page_image_if_mismatched(cached_path, &fresh_path);
                }
            }
        }
        return Ok(pages);
    }
    Err(accelerated_error.unwrap_or_else(|| OCR_TOOLS_NOT_FOUND.to_string()))
}

/// Per-page OCR records from the runner's JSON: page text (extracted
/// the way production's `extract_page_text` does: `text`, else joined
/// `words`, else joined `lines`), page size, and word/line boxes.
/// Empty pages keep an entry so page numbers stay aligned with
/// [`PDF_PAGE_SEPARATOR`] positions in the joined text.
#[cfg(not(target_os = "android"))]
fn paddle_runner_pages(json_path: &Path) -> Result<Vec<PdfOcrPage>, String> {
    let raw = std::fs::read_to_string(json_path)
        .map_err(|e| format!("PaddleOCR runner did not write OCR JSON: {e}"))?;
    let output: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| format!("PaddleOCR runner wrote invalid JSON: {e}"))?;
    let pages = output
        .get("pages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "PaddleOCR runner did not return a pages array".to_string())?;
    Ok(pages
        .iter()
        .map(|page| PdfOcrPage {
            // Do not keep dangling temp PNG filenames after TempDir drops;
            // library::add_text persists real book images into books/<id>/images/.
            image_name: String::new(),
            width: page
                .get("width")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0),
            height: page
                .get("height")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(0.0),
            text: paddle_page_text(page),
            corrected_text: None,
            words: paddle_boxes(page.get("words")),
            lines: paddle_boxes(page.get("lines")),
            bounds_version: page
                .get("boundsVersion")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
        .collect())
}

/// Word/line boxes from one runner JSON array: objects carry
/// `text/x/y/width/height/confidence`; bare strings become text-only
/// boxes (zero rect, skipped by the overlay painter but still counted
/// as source words for reconciliation anchors).
#[cfg(not(target_os = "android"))]
fn paddle_boxes(value: Option<&serde_json::Value>) -> Vec<OcrWordBox> {
    let Some(serde_json::Value::Array(items)) = value else {
        return Vec::new();
    };
    let num = |item: &serde_json::Value, key: &str| {
        item.get(key)
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0)
    };
    items
        .iter()
        .filter_map(|item| match item {
            serde_json::Value::String(text) if !text.trim().is_empty() => Some(OcrWordBox {
                text: text.clone(),
                ..OcrWordBox::default()
            }),
            serde_json::Value::Object(_) => {
                let text = item
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                if text.trim().is_empty() {
                    None
                } else {
                    Some(OcrWordBox {
                        text: text.to_string(),
                        x: num(item, "x"),
                        y: num(item, "y"),
                        width: num(item, "width"),
                        height: num(item, "height"),
                        confidence: item.get("confidence").and_then(serde_json::Value::as_f64),
                    })
                }
            }
            _ => None,
        })
        .collect()
}

#[cfg(not(target_os = "android"))]
fn paddle_page_text(page: &serde_json::Value) -> String {
    if let Some(text) = page
        .get("text")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        return sanitize_pdf_page_text(text);
    }
    let words = page
        .get("words")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("text").and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>();
    if !words.is_empty() {
        return sanitize_pdf_page_text(&words.join(" "));
    }
    sanitize_pdf_page_text(
        &page
            .get("lines")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| {
                item.as_str()
                    .or_else(|| item.get("text").and_then(serde_json::Value::as_str))
            })
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

// ---------------------------------------------------------------------------
// MOBI/AZW via Calibre (desktop only)
// ---------------------------------------------------------------------------

#[cfg(not(target_os = "android"))]
const CALIBRE_NOT_FOUND: &str = "MOBI/AZW import requires Calibre \
     (ebook-convert) — install Calibre or set WORDHUNTER_EBOOK_CONVERT \
     to its ebook-convert binary.";

/// Extract text from a MOBI/AZW/AZW3 ebook by converting it to EPUB with
/// Calibre's `ebook-convert` and running the result through [`epub_text`].
/// Production converts to plain text instead; converting to EPUB reuses
/// this build's own EPUB extractor. Desktop only.
#[cfg(not(target_os = "android"))]
pub fn mobi_text(path: &Path) -> Result<String, String> {
    mobi_text_and_cover(path).map(|(text, _cover, _author)| text)
}

/// Like [`mobi_text`], also extracting the converted EPUB's cover as a
/// `data:` URL and its first `dc:creator` (Calibre carries both the
/// MOBI/AZW cover and metadata into the EPUB).
#[cfg(not(target_os = "android"))]
pub fn mobi_text_and_cover(path: &Path) -> Result<(String, Option<String>, String), String> {
    let tmp = TempDir::new("mobi")?;
    mobi_text_inner(path, tmp.path())
}

/// MOBI/AZW conversion needs a Calibre subprocess the Android build has no
/// way to provide.
#[cfg(target_os = "android")]
pub fn mobi_text(_path: &Path) -> Result<String, String> {
    Err("MOBI/AZW import is desktop-only in this build.".to_string())
}

/// MOBI/AZW conversion needs a Calibre subprocess the Android build has no
/// way to provide.
#[cfg(target_os = "android")]
pub fn mobi_text_and_cover(_path: &Path) -> Result<(String, Option<String>, String), String> {
    Err("MOBI/AZW import is desktop-only in this build.".to_string())
}

#[cfg(not(target_os = "android"))]
fn ebook_convert_candidates() -> Vec<std::ffi::OsString> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("WORDHUNTER_EBOOK_CONVERT") {
        if !path.is_empty() {
            candidates.push(path);
        }
    }
    candidates.push("ebook-convert".into());
    // Production also checks Calibre's Windows install dir, whose tools are
    // not always on PATH.
    #[cfg(windows)]
    for key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(key) {
            let candidate = PathBuf::from(base)
                .join("Calibre2")
                .join("ebook-convert.exe");
            if candidate.is_file() {
                candidates.push(candidate.into_os_string());
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let p = PathBuf::from("/Applications/calibre.app/Contents/MacOS/ebook-convert");
        if p.is_file() {
            candidates.push(p.into_os_string());
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for p in ["/run/host/usr/bin/ebook-convert", "/usr/bin/ebook-convert", "/snap/bin/calibre.ebook-convert"] {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                candidates.push(pb.into_os_string());
            }
        }
    }
    candidates
}

#[cfg(not(target_os = "android"))]
fn mobi_text_inner(path: &Path, tmp: &Path) -> Result<(String, Option<String>, String), String> {
    let target = tmp.join("converted.epub");
    for bin in ebook_convert_candidates() {
        let mut command = Command::new(&bin);
        command.arg("--").arg(path).arg(&target);
        let output =
            match run_command_with_timeout(&mut command, "ebook-convert", 180, 4 * 1024 * 1024, None) {
                Ok(output) => output,
                Err((true, _)) => continue,
                Err((false, msg)) => return Err(msg),
            };
        if output.status != 0 {
            return Err(tool_failure_buf("ebook-convert", &output));
        }
        return epub_text_and_cover(&target);
    }
    Err(CALIBRE_NOT_FOUND.to_string())
}

// ---------------------------------------------------------------------------
// Subtitles (SRT / VTT)
// ---------------------------------------------------------------------------

/// Read an SRT or VTT file and return its cue texts (one cue per line).
///
/// Timing lines, sequence numbers and WEBVTT/STYLE/NOTE/REGION blocks are
/// dropped, inline tags are stripped, consecutive duplicate lines/cues
/// (rolling auto-captions) are collapsed, the lines of one cue are joined
/// with a space and cues are separated by "\n". Mirrors production's
/// `subtitles::parse_vtt` normalization (tag/ASS/bracket stripping,
/// duplicate collapsing) with cue-level joining.
pub fn subtitle_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > SUBTITLE_MAX_FILE_BYTES {
        return Err("Subtitle file exceeds the 32 MiB limit.".to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let raw = decode_text_bytes(&bytes);
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let text = if matches!(ext.as_str(), "ass" | "ssa") {
        parse_ass_subtitle_text(&raw)
    } else {
        parse_subtitle_text(&raw)
    };
    if text.is_empty() {
        return Err("No readable text found in subtitle file".to_string());
    }
    Ok(text)
}

fn parse_ass_subtitle_text(raw: &str) -> String {
    let body = raw
        .trim_start_matches('\u{FEFF}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut lines: Vec<String> = Vec::new();
    let mut in_events = false;
    let mut text_col_idx: Option<usize> = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_events = trimmed.eq_ignore_ascii_case("[events]");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("Format:")
            .or_else(|| trimmed.strip_prefix("format:"))
        {
            text_col_idx = rest
                .split(',')
                .position(|c| c.trim().eq_ignore_ascii_case("text"));
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("Dialogue:")
            .or_else(|| trimmed.strip_prefix("dialogue:"))
        {
            let col = text_col_idx.unwrap_or(9);
            let mut parts = rest.splitn(col + 1, ',');
            let payload = parts.nth(col).unwrap_or("");
            let cleaned = normalize_subtitle_line(payload);
            if !cleaned.is_empty() && lines.last() != Some(&cleaned) {
                lines.push(cleaned);
            }
        }
    }
    lines.join("\n")
}

fn parse_subtitle_text(raw: &str) -> String {
    let body = raw
        .trim_start_matches('\u{FEFF}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let is_vtt = body.trim_start().to_ascii_lowercase().starts_with("webvtt");

    // Split into blank-line-separated blocks.
    let mut blocks: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push(line.to_string());
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }

    let mut cues: Vec<String> = Vec::new();
    for block in &blocks {
        let first_lower = block[0].to_ascii_lowercase();
        if is_block_header_line(&first_lower) {
            continue;
        }
        let timing_pos = block.iter().position(|line| line.contains("-->"));
        if is_vtt && first_lower.starts_with("webvtt") && timing_pos.is_none() {
            continue;
        }
        let payload_lines: Vec<&str> = match timing_pos {
            Some(index) => block[index + 1..].iter().map(String::as_str).collect(),
            None => block
                .iter()
                .map(String::as_str)
                .filter(|line| !is_non_payload_line(line))
                .collect(),
        };

        let mut normalized_lines: Vec<String> = Vec::new();
        for line in payload_lines {
            let normalized = normalize_subtitle_line(line);
            if normalized.is_empty() {
                continue;
            }
            if normalized_lines.last() == Some(&normalized) {
                continue;
            }
            normalized_lines.push(normalized);
        }
        if normalized_lines.is_empty() {
            continue;
        }
        let cue = normalized_lines.join(" ");
        if cues.last() == Some(&cue) {
            continue;
        }
        cues.push(cue);
    }
    cues.join("\n")
}

fn is_block_header_line(lower_line: &str) -> bool {
    ["note", "style", "region"].iter().any(|name| {
        lower_line == *name
            || lower_line
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with([':', ' ', '\t']))
    })
}

fn is_non_payload_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        return true; // SRT sequence number
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("webvtt")
        || lower.starts_with("kind:")
        || lower.starts_with("language:")
        || lower.starts_with("::cue")
        || trimmed == "}"
        || is_block_header_line(&lower)
}

fn normalize_subtitle_line(line: &str) -> String {
    // Drop zero-width characters (production parity).
    let visible: String = line
        .chars()
        .filter(|ch| {
            !matches!(
                ch,
                '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}'
            )
        })
        .collect();
    let chars: Vec<char> = visible.chars().collect();
    let mut out = String::with_capacity(visible.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // ASS hard breaks become spaces.
        if c == '\\' && i + 1 < chars.len() && matches!(chars[i + 1], 'N' | 'n' | 'h') {
            out.push(' ');
            i += 2;
            continue;
        }
        // Inline tags <...>, ASS overrides {...} and bracketed notes [...]
        // are removed when properly terminated; otherwise kept literally.
        let closer = match c {
            '<' => Some('>'),
            '{' => Some('}'),
            '[' => Some(']'),
            _ => None,
        };
        if let Some(closer) = closer {
            if let Some(pos) = (i + 1..chars.len()).find(|&j| chars[j] == closer) {
                i = pos + 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    collapse_whitespace(&decode_entities(&out))
}

// ---------------------------------------------------------------------------
// YouTube captions (desktop only: watch-page scrape first, yt-dlp fallback)
// ---------------------------------------------------------------------------

/// One caption track from `yt-dlp -J` output (production
/// `tracks_from_ytdlp_json`): manual tracks first, then automatic ones,
/// each group sorted by language and deduped (`en`/`en-orig`).
#[derive(Debug, Clone)]
pub struct YtTrack {
    /// Language code as passed to `--sub-langs` (`-orig` stripped).
    pub language: String,
    /// Display name from yt-dlp's format list (falls back to the code).
    pub name: String,
    /// True for automatic (ASR) captions.
    pub auto: bool,
    /// Direct timedtext URL from the watch page (scraped tracks
    /// only); `None` for yt-dlp-listed tracks.
    pub base_url: Option<String>,
}

/// One timestamped subtitle cue (VTT / SRT / grouped transcript paragraph).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SubtitleCue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// Video metadata + caption tracks for the track-picker dialog.
#[derive(Debug, Clone, Default)]
pub struct YtVideoInfo {
    pub title: String,
    pub author: String,
    pub thumbnail_url: String,
    pub duration_secs: Option<u64>,
    pub tracks: Vec<YtTrack>,
}

/// Fully fetched YouTube video with pre-selected captions and grouped cues.
#[derive(Debug, Clone)]
pub struct YtFetchedVideo {
    pub video_id: String,
    pub watch_url: String,
    pub title: String,
    pub author: String,
    pub thumbnail_url: String,
    pub duration_secs: Option<u64>,
    pub track_label: String,
    pub content: String,
    pub cues: Vec<SubtitleCue>,
}

/// Lightweight entry returned by YouTube channel / playlist / search listing.
#[derive(Debug, Clone)]
pub struct YtSearchEntry {
    pub video_id: String,
    pub title: String,
    pub author: String,
    pub duration_secs: Option<u64>,
    pub thumbnail_url: String,
    pub watch_url: String,
}

/// Direct media stream URLs resolved via `yt-dlp` for inline playback.
#[derive(Debug, Clone)]
pub struct YtStreamInfo {
    pub video_url: String,
    pub audio_url: String,
    pub video_headers: Vec<(String, String)>,
    pub audio_headers: Vec<(String, String)>,
    pub video_is_hls: bool,
    pub audio_is_hls: bool,
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
}

fn parse_timestamp_ms(raw: &str) -> Option<u64> {
    let token = raw.trim().split_whitespace().next()?;
    let (hms, ms_str) = match token.split_once(['.', ',']) {
        Some((l, r)) => (l, r),
        None => (token, "0"),
    };
    let parts: Vec<u64> = hms
        .split(':')
        .map(|p| p.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let base_secs = match parts.as_slice() {
        [h, m, s] => h * 3600 + m * 60 + s,
        [m, s] => m * 60 + s,
        [s] => *s,
        _ => return None,
    };
    let mut digits: String = ms_str
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .take(3)
        .collect();
    while digits.len() < 3 {
        digits.push('0');
    }
    let ms = digits.parse::<u64>().unwrap_or(0);
    Some(base_secs * 1000 + ms)
}

/// Parse VTT/SRT content into timestamped cues, deduplicating YouTube's
/// rolling ASR caption lines where each cue repeats the previous cue's tail.
pub fn parse_subtitle_cues(raw: &str) -> Vec<SubtitleCue> {
    let body = raw
        .trim_start_matches('\u{FEFF}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let is_vtt = body.trim_start().to_ascii_lowercase().starts_with("webvtt");

    let mut blocks: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push(line.to_string());
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }

    let mut cues: Vec<SubtitleCue> = Vec::new();
    let mut last_emitted_line = String::new();
    for block in &blocks {
        let first_lower = block[0].to_ascii_lowercase();
        if is_block_header_line(&first_lower) {
            continue;
        }
        let Some(timing_pos) = block.iter().position(|line| line.contains("-->")) else {
            if is_vtt && first_lower.starts_with("webvtt") {
                continue;
            }
            continue;
        };
        let timing_line = &block[timing_pos];
        let Some((lhs, rhs)) = timing_line.split_once("-->") else {
            continue;
        };
        let Some(start_ms) = parse_timestamp_ms(lhs) else {
            continue;
        };
        let end_ms = parse_timestamp_ms(rhs).unwrap_or(start_ms + 2_000).max(start_ms);

        let mut normalized_lines: Vec<String> = Vec::new();
        for line in &block[timing_pos + 1..] {
            let norm = normalize_subtitle_line(line);
            if norm.is_empty() {
                continue;
            }
            if normalized_lines.last() == Some(&norm) {
                continue;
            }
            normalized_lines.push(norm);
        }
        if normalized_lines.is_empty() {
            continue;
        }

        // Rolling ASR dedupe: drop leading lines identical to the previous cue's tail
        // or strip matching prefix word run.
        if !last_emitted_line.is_empty() {
            while normalized_lines.first() == Some(&last_emitted_line) {
                normalized_lines.remove(0);
            }
            if let Some(first) = normalized_lines.first_mut() {
                let prefix = format!("{last_emitted_line} ");
                if first.starts_with(&prefix) {
                    let trimmed = first[prefix.len()..].trim().to_string();
                    *first = trimmed;
                }
            }
            normalized_lines.retain(|l| !l.is_empty());
        }
        if normalized_lines.is_empty() {
            continue;
        }
        if let Some(last) = normalized_lines.last() {
            last_emitted_line = last.clone();
        }
        let text = normalized_lines.join(" ");
        if cues.last().is_some_and(|c| c.text == text) {
            continue;
        }
        cues.push(SubtitleCue {
            start_ms,
            end_ms,
            text,
        });
    }
    cues
}

/// Merge short subtitle cues into readable timed paragraphs so paragraph index
/// `p_idx` in Reader maps 1-to-1 with `grouped[p_idx]`.
pub fn group_subtitle_cues_into_paragraphs(cues: Vec<SubtitleCue>) -> (String, Vec<SubtitleCue>) {
    if cues.is_empty() {
        return (String::new(), Vec::new());
    }
    let mut grouped: Vec<SubtitleCue> = Vec::new();
    let mut cur_start = cues[0].start_ms;
    let mut cur_end = cues[0].end_ms;
    let mut cur_text = cues[0].text.clone();
    let mut cur_chars = cur_text.chars().count();

    for cue in cues.into_iter().skip(1) {
        let gap_break = cue.start_ms > cur_end.saturating_add(2_500);
        let span_ms = cur_end.saturating_sub(cur_start);
        let ends_sentence = cur_text
            .trim_end()
            .ends_with(['.', '!', '?', '。', '！', '？']);
        let flush = gap_break
            || (ends_sentence && (cur_chars >= 110 || span_ms >= 8_000))
            || cur_chars >= 260
            || span_ms >= 18_000;
        if flush {
            grouped.push(SubtitleCue {
                start_ms: cur_start,
                end_ms: cur_end,
                text: std::mem::take(&mut cur_text),
            });
            cur_start = cue.start_ms;
            cur_end = cue.end_ms;
            cur_text = cue.text;
            cur_chars = cur_text.chars().count();
        } else {
            if !cur_text.is_empty() {
                cur_text.push(' ');
                cur_chars += 1;
            }
            cur_chars += cue.text.chars().count();
            cur_text.push_str(&cue.text);
            cur_end = cur_end.max(cue.end_ms);
        }
    }
    if !cur_text.trim().is_empty() {
        grouped.push(SubtitleCue {
            start_ms: cur_start,
            end_ms: cur_end,
            text: cur_text,
        });
    }
    let content = grouped
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    (content, grouped)
}

/// Canonical YouTube watch URL for a validated 11-character video ID.
pub fn canonical_youtube_watch_url(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
}

/// True when `url` points to a YouTube host (video, Shorts, channel, playlist, etc.).
pub fn is_youtube_url(url: &str) -> bool {
    let raw = url.trim();
    let without_scheme = raw.split("://").nth(1).unwrap_or(raw);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        host.as_str(),
        "youtube.com"
            | "www.youtube.com"
            | "m.youtube.com"
            | "music.youtube.com"
            | "youtu.be"
            | "youtube-nocookie.com"
            | "www.youtube-nocookie.com"
    )
}

/// Extract a validated 11-character YouTube video ID from a direct URL, ID,
/// or arbitrary text containing a YouTube link (e.g. legacy fallback notes).
pub fn extract_youtube_video_id(text: &str) -> Option<String> {
    let raw = text.trim();
    if yt_is_video_id(raw) {
        return Some(raw.to_string());
    }
    if let Ok(id) = yt_video_id_strict(raw) {
        return Some(id);
    }
    for token in raw.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| {
            matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';')
        });
        let cleaned = cleaned.trim_end_matches('.');
        if is_youtube_url(cleaned) {
            if let Ok(id) = yt_video_id_strict(cleaned) {
                return Some(id);
            }
        }
        if let Some(pos) = cleaned.find("https://").or_else(|| cleaned.find("http://")) {
            let sub = &cleaned[pos..];
            if is_youtube_url(sub) {
                if let Ok(id) = yt_video_id_strict(sub) {
                    return Some(id);
                }
            }
        }
    }
    None
}

/// Choose the best caption track for `preferred_lang`:
/// manual exact -> manual base-prefix -> auto exact -> auto base-prefix ->
/// any manual track -> first track.
pub fn pick_best_youtube_track<'a>(
    tracks: &'a [YtTrack],
    preferred_lang: &str,
) -> Option<&'a YtTrack> {
    if tracks.is_empty() {
        return None;
    }
    let want = preferred_lang.trim().to_ascii_lowercase();
    let want_base = want.split(['-', '_']).next().unwrap_or("");
    let base_match = |lang: &str| {
        let l = lang.trim().to_ascii_lowercase();
        let lb = l.split(['-', '_']).next().unwrap_or("");
        !want_base.is_empty() && lb == want_base
    };
    let exact_match = |lang: &str| {
        !want.is_empty() && lang.trim().to_ascii_lowercase() == want
    };
    tracks
        .iter()
        .find(|t| !t.auto && exact_match(&t.language))
        .or_else(|| tracks.iter().find(|t| !t.auto && base_match(&t.language)))
        .or_else(|| tracks.iter().find(|t| t.auto && exact_match(&t.language)))
        .or_else(|| tracks.iter().find(|t| t.auto && base_match(&t.language)))
        .or_else(|| tracks.iter().find(|t| !t.auto))
        .or_else(|| tracks.first())
}

#[cfg(not(target_os = "android"))]
fn yt_dlp_bin() -> std::ffi::OsString {
    if let Some(v) = std::env::var_os("WORDHUNTER_YTDLP").filter(|value| !value.is_empty()) {
        return v;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
            let local = dir.join(name);
            if local.is_file() {
                return local.into_os_string();
            }
        }
    }
    "yt-dlp".into()
}

/// Run yt-dlp with a deadline budget, capturing stdout/stderr on reader
/// threads (a `-J` JSON dump can exceed the pipe buffer while we poll
/// `try_wait`). Returns (stdout, stderr, exit code). Production shares
/// one 110s download budget; track listing uses 60s (`LIST_BUDGET`).
#[cfg(not(target_os = "android"))]
fn run_ytdlp(
    bin: &std::ffi::OsStr,
    args: &[String],
    budget_secs: u64,
) -> Result<(Vec<u8>, Vec<u8>, i32), String> {
    let mut command = Command::new(bin);
    command.args(args);
    match run_command_with_timeout(&mut command, "yt-dlp", budget_secs, 32 * 1024 * 1024, None) {
        Ok(out) => Ok((out.stdout, out.stderr, out.status)),
        Err((true, _)) => {
            Err("yt-dlp not found — install yt-dlp or set WORDHUNTER_YTDLP".to_string())
        }
        Err((false, msg)) => {
            if msg.contains("timed out") {
                Err(format!("{msg} — check the URL and your connection."))
            } else {
                Err(msg)
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
fn ytdlp_error_message(stderr: &[u8], code: i32) -> String {
    let mut message = String::from_utf8_lossy(stderr).trim().to_string();
    if message.len() > 600 {
        let mut end = 600;
        while !message.is_char_boundary(end) {
            end -= 1;
        }
        message.truncate(end);
        message.push_str("...");
    }
    if message.is_empty() {
        format!("yt-dlp failed with exit code {code}")
    } else {
        format!("yt-dlp failed with exit code {code}: {message}")
    }
}

/// Video id from common YouTube URL shapes (for the thumbnail fallback).
#[cfg(not(target_os = "android"))]
fn yt_video_id(url: &str) -> Option<String> {
    let take = |s: &str| -> Option<String> {
        let id: String = s
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if id.len() >= 6 {
            Some(id)
        } else {
            None
        }
    };
    if let Some(i) = url.find("youtu.be/") {
        take(&url[i + "youtu.be/".len()..])
    } else if let Some(i) = url.find("v=") {
        take(&url[i + 2..])
    } else if let Some(i) = url.find("/shorts/") {
        take(&url[i + "/shorts/".len()..])
    } else {
        None
    }
}

#[cfg(not(target_os = "android"))]
fn yt_group(json: &serde_json::Value, key: &str, auto: bool) -> Vec<YtTrack> {
    let Some(obj) = json.get(key).and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let mut tracks: Vec<YtTrack> = obj
        .iter()
        .filter_map(|(language, formats)| {
            // "live_chat" is a stream's chat replay, not subtitles.
            if language.is_empty() || language == "live_chat" {
                return None;
            }
            let formats = formats.as_array()?;
            if formats.is_empty() {
                return None;
            }
            // Machine translations carry a `tlang` parameter; skip them
            // (production lists only the track's own languages).
            let is_translation = formats.iter().any(|f| {
                f.get("url")
                    .and_then(|u| u.as_str())
                    .is_some_and(|u| u.contains("tlang="))
            });
            if is_translation {
                return None;
            }
            let name = formats
                .iter()
                .find_map(|f| f.get("name").and_then(|n| n.as_str()))
                .unwrap_or(language.as_str());
            Some(YtTrack {
                // yt-dlp lists an automatic track twice, as "en" and
                // "en-orig"; production strips the suffix and dedupes.
                language: language
                    .strip_suffix("-orig")
                    .unwrap_or(language)
                    .to_string(),
                name: name.to_string(),
                auto,
                base_url: None,
            })
        })
        .collect();
    tracks.sort_by(|a, b| a.language.cmp(&b.language));
    tracks.dedup_by(|a, b| a.language == b.language);
    tracks
}

// Watch-page scraping (production `fetch_video_info` +
// `player_response_from_html`): the page's ytInitialPlayerResponse
// carries caption tracks with direct timedtext baseUrls. Used first,
// with yt-dlp as the fallback when the page lists no captions
// (consent/bot-check pages), mirroring production `video_tracks`.
const YT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126 Safari/537.36";
const YT_MAX_WATCH_BODY: u64 = 8 * 1024 * 1024;
const YT_MAX_CAPTION_BODY: u64 = 5 * 1024 * 1024;

fn yt_is_video_id(value: &str) -> bool {
    value.len() == 11
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn yt_video_id_strict(url: &str) -> Result<String, String> {
    let raw = url.trim();
    if yt_is_video_id(raw) {
        return Ok(raw.to_string());
    }
    let (hostpath, query) = match raw.split_once('?') {
        Some((h, q)) => (h, q),
        None => (raw, ""),
    };
    let without_scheme = hostpath.split("://").nth(1).unwrap_or(hostpath);
    let (host, path) = match without_scheme.split_once('/') {
        Some((h, p)) => (h.to_ascii_lowercase(), p),
        None => (without_scheme.to_ascii_lowercase(), ""),
    };
    let id_from = |s: &str| -> Option<String> {
        let id: String = s
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        yt_is_video_id(&id).then_some(id)
    };
    if host == "youtu.be" {
        return id_from(path).ok_or_else(|| "invalid YouTube video id".to_string());
    }
    // The env override (local mirror/fixtures) may use a non-YouTube host.
    let host_ok = matches!(
        host.as_str(),
        "youtube.com"
            | "www.youtube.com"
            | "m.youtube.com"
            | "music.youtube.com"
            | "www.youtube-nocookie.com"
    ) || std::env::var_os("WORDHUNTER_YOUTUBE_WATCH_BASE")
        .is_some_and(|v| !v.is_empty());
    if !host_ok {
        return Err("URL is not a supported YouTube link".to_string());
    }
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("v=") {
            if let Some(id) = id_from(value) {
                return Ok(id);
            }
        }
    }
    let mut segments = path.split('/');
    let first = segments.next().unwrap_or("");
    if matches!(first, "shorts" | "embed" | "live") {
        return id_from(segments.next().unwrap_or(""))
            .ok_or_else(|| "invalid YouTube video id".to_string());
    }
    Err("could not find YouTube video id".to_string())
}

/// Watch-page URL with the production consent-cookie parameters.
/// `WORDHUNTER_YOUTUBE_WATCH_BASE` (a prefix ending where the video
/// id goes, e.g. a local mirror) overrides it for tests/fixtures.
fn yt_watch_url(id: &str) -> String {
    match std::env::var("WORDHUNTER_YOUTUBE_WATCH_BASE") {
        Ok(base) if !base.trim().is_empty() => format!("{}{id}", base.trim()),
        _ => format!("https://www.youtube.com/watch?v={id}&hl=en"),
    }
}

fn yt_fetch_text(url: &str, max_bytes: u64) -> Result<String, String> {
    use std::io::Read as _;
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(30))
        .build();
    let response = agent
        .get(url)
        .set("User-Agent", YT_USER_AGENT)
        .set("Accept-Language", "en-US,en;q=0.8")
        // SOCS is the consent cookie YouTube checks today (yt-dlp sends
        // the same); CONSENT is its older form.
        .set("Cookie", "CONSENT=YES+1; SOCS=CAI")
        .call()
        .map_err(|e| e.to_string())?;
    let mut text = String::new();
    response
        .into_reader()
        .take(max_bytes + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > max_bytes {
        return Err("YouTube response is too large".to_string());
    }
    Ok(text)
}

fn yt_clean_text(value: &str) -> String {
    decode_entities(value).trim().to_string()
}

fn yt_extract_json_object(input: &str) -> Result<&str, String> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (index, ch) in input.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(&input[..index + ch.len_utf8()]);
                }
            }
            _ => {}
        }
    }
    Err("YouTube player response JSON is incomplete".to_string())
}

fn yt_player_response_from_html(html: &str) -> Result<serde_json::Value, String> {
    let marker = "ytInitialPlayerResponse";
    let start = html
        .find(marker)
        .ok_or_else(|| "YouTube player response not found".to_string())?;
    let rest = &html[start + marker.len()..];
    let brace = rest
        .find('{')
        .ok_or_else(|| "YouTube player response is malformed".to_string())?;
    let json_text = yt_extract_json_object(&rest[brace..])?;
    serde_json::from_str(json_text).map_err(|e| e.to_string())
}

fn yt_track_name(track: &serde_json::Value) -> Option<String> {
    let value = track.get("name")?;
    if let Some(text) = value.get("simpleText").and_then(|v| v.as_str()) {
        return Some(yt_clean_text(text));
    }
    let text = value
        .get("runs")
        .and_then(|v| v.as_array())?
        .iter()
        .filter_map(|run| run.get("text").and_then(|v| v.as_str()))
        .collect::<String>();
    let text = yt_clean_text(&text);
    (!text.is_empty()).then_some(text)
}

fn yt_thumbnail_url(player: &serde_json::Value) -> Option<String> {
    player
        .pointer("/videoDetails/thumbnail/thumbnails")
        .and_then(|v| v.as_array())?
        .iter()
        .filter_map(|thumb| {
            let url = thumb.get("url").and_then(|v| v.as_str())?;
            let width = thumb.get("width").and_then(|v| v.as_u64()).unwrap_or(0);
            let height = thumb.get("height").and_then(|v| v.as_u64()).unwrap_or(0);
            Some((width * height, url.to_string()))
        })
        .max_by_key(|(area, _)| *area)
        .map(|(_, url)| url)
}

fn yt_video_info_from_player_json(id: &str, player: &serde_json::Value) -> YtVideoInfo {
    let title = player
        .pointer("/videoDetails/title")
        .and_then(|v| v.as_str())
        .map(yt_clean_text)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "YouTube video".to_string());
    let author = player
        .pointer("/videoDetails/author")
        .and_then(|v| v.as_str())
        .map(yt_clean_text)
        .unwrap_or_default();
    let thumbnail_url = yt_thumbnail_url(player)
        .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));
    let duration_secs = player
        .pointer("/videoDetails/lengthSeconds")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| v.as_u64())
        });
    let tracks = player
        .pointer("/captions/playerCaptionsTracklistRenderer/captionTracks")
        .and_then(|v| v.as_array())
        .map(|tracks| {
            tracks
                .iter()
                .filter_map(|track| {
                    let base_url = track.get("baseUrl").and_then(|v| v.as_str())?;
                    let language = track
                        .get("languageCode")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    Some(YtTrack {
                        name: yt_track_name(track).unwrap_or_else(|| language.clone()),
                        language,
                        auto: track.get("kind").and_then(|v| v.as_str()) == Some("asr"),
                        base_url: Some(base_url.to_string()),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    YtVideoInfo {
        title,
        author,
        thumbnail_url,
        duration_secs,
        tracks,
    }
}

/// Video details + caption tracks from the watch page (production
/// `fetch_video_info` + `page_tracks`): tracks with a direct
/// `baseUrl`, in page order.
fn yt_scrape_video_info(id: &str) -> Result<YtVideoInfo, String> {
    let html = yt_fetch_text(&yt_watch_url(id), YT_MAX_WATCH_BODY)?;
    let player = yt_player_response_from_html(&html)?;
    Ok(yt_video_info_from_player_json(id, &player))
}

struct YtInnertubeClient {
    name: &'static str,
    version: &'static str,
    client_id_header: &'static str,
    user_agent: &'static str,
    android_sdk: Option<u32>,
    device_make: Option<&'static str>,
    device_model: Option<&'static str>,
    os_name: Option<&'static str>,
    os_version: Option<&'static str>,
}

/// Active Innertube mobile clients that return directly downloadable timedtext
/// caption URLs without the desktop `WEB` `exp=xpe` PO-token gate (which
/// returns HTTP 200 with an empty body to unauthenticated GET requests).
const YT_INNERTUBE_CLIENTS: &[YtInnertubeClient] = &[
    YtInnertubeClient {
        name: "ANDROID",
        version: "20.10.38",
        client_id_header: "3",
        user_agent: "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip",
        android_sdk: Some(34),
        device_make: None,
        device_model: None,
        os_name: None,
        os_version: None,
    },
    YtInnertubeClient {
        name: "IOS",
        version: "20.10.4",
        client_id_header: "5",
        user_agent: "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
        android_sdk: None,
        device_make: Some("Apple"),
        device_model: Some("iPhone16,2"),
        os_name: Some("iPhone"),
        os_version: Some("18.3.2.22D82"),
    },
];

fn yt_innertube_client_video_info(
    id: &str,
    client: &YtInnertubeClient,
) -> Result<YtVideoInfo, String> {
    use std::io::Read as _;
    let mut client_obj = serde_json::Map::new();
    client_obj.insert("clientName".into(), serde_json::json!(client.name));
    client_obj.insert("clientVersion".into(), serde_json::json!(client.version));
    client_obj.insert("hl".into(), serde_json::json!("en"));
    client_obj.insert("gl".into(), serde_json::json!("US"));
    if let Some(sdk) = client.android_sdk {
        client_obj.insert("androidSdkVersion".into(), serde_json::json!(sdk));
    }
    if let Some(make) = client.device_make {
        client_obj.insert("deviceMake".into(), serde_json::json!(make));
    }
    if let Some(model) = client.device_model {
        client_obj.insert("deviceModel".into(), serde_json::json!(model));
    }
    if let Some(os) = client.os_name {
        client_obj.insert("osName".into(), serde_json::json!(os));
    }
    if let Some(os_ver) = client.os_version {
        client_obj.insert("osVersion".into(), serde_json::json!(os_ver));
    }
    let payload = serde_json::json!({
        "context": { "client": serde_json::Value::Object(client_obj) },
        "videoId": id
    })
    .to_string();
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(30))
        .build();
    let response = agent
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .set("Content-Type", "application/json")
        .set("User-Agent", client.user_agent)
        .set("Accept-Language", "en-US,en;q=0.8")
        .set("X-YouTube-Client-Name", client.client_id_header)
        .set("X-YouTube-Client-Version", client.version)
        .send_string(&payload)
        .map_err(|e| e.to_string())?;
    let mut text = String::new();
    response
        .into_reader()
        .take(YT_MAX_WATCH_BODY + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > YT_MAX_WATCH_BODY {
        return Err("YouTube Innertube response is too large".to_string());
    }
    let player: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let info = yt_video_info_from_player_json(id, &player);
    let has_video_id = player
        .pointer("/videoDetails/videoId")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    let playability_status = player
        .pointer("/playabilityStatus/status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !has_video_id || (playability_status != "OK" && info.tracks.is_empty()) {
        let reason = player
            .pointer("/playabilityStatus/reason")
            .and_then(|v| v.as_str())
            .or_else(|| {
                player
                    .pointer("/playabilityStatus/messages/0")
                    .and_then(|v| v.as_str())
            })
            .or_else(|| player.pointer("/error/message").and_then(|v| v.as_str()))
            .map(yt_clean_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Video is unavailable".to_string());
        return Err(reason);
    }
    Ok(info)
}

/// Pure-Rust Innertube `/youtubei/v1/player` query cycling through supported
/// mobile clients (`ANDROID`, `IOS`) until one returns caption tracks.
fn yt_innertube_video_info(id: &str) -> Result<YtVideoInfo, String> {
    let mut fallback_info: Option<YtVideoInfo> = None;
    let mut last_err: Option<String> = None;
    for client in YT_INNERTUBE_CLIENTS {
        match yt_innertube_client_video_info(id, client) {
            Ok(info) if !info.tracks.is_empty() => return Ok(info),
            Ok(info) => {
                if fallback_info.is_none() {
                    fallback_info = Some(info);
                }
            }
            Err(err) => {
                last_err = Some(format!("{}: {err}", client.name));
            }
        }
    }
    if let Some(info) = fallback_info {
        Ok(info)
    } else {
        Err(last_err.unwrap_or_else(|| "Video is unavailable".to_string()))
    }
}

/// Caption URL with `fmt=vtt` (production `format_caption_url`):
/// an existing `fmt` parameter is replaced, otherwise appended.
fn yt_format_caption_url(base_url: &str) -> String {
    for marker in ["?fmt=", "&fmt="] {
        if let Some(pos) = base_url.find(marker) {
            let value_start = pos + marker.len();
            let value_end = base_url[value_start..]
                .find('&')
                .map(|i| value_start + i)
                .unwrap_or(base_url.len());
            return format!("{}vtt{}", &base_url[..value_start], &base_url[value_end..]);
        }
    }
    let separator = if base_url.contains('?') { '&' } else { '?' };
    format!("{base_url}{separator}fmt=vtt")
}

/// Timedtext XML (`<transcript><text>…</text></transcript>` or srv3)
/// → cue lines through the shared subtitle parser (production
/// `xml_caption_to_text` with a lightweight tag scan instead of a
/// full XML parser).
fn yt_xml_caption_to_text(raw: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut rest = raw;
    while let Some(start) = rest.find("<text") {
        let after = &rest[start + 5..];
        let Some(gt) = after.find('>') else { break };
        let content = &after[gt + 1..];
        let Some(end) = content.find("</text>") else {
            break;
        };
        lines.push(decode_entities(&content[..end]));
        rest = &content[end + 7..];
    }
    parse_subtitle_text(&lines.join("\n"))
}

/// Parse YouTube timedtext XML (`<transcript><text start dur>` or srv3
/// `<timedtext><p t d>`) with `roxmltree`, preserving timestamps as cues.
fn yt_xml_caption_to_text_and_cues(raw: &str) -> (String, Vec<SubtitleCue>) {
    let Ok(doc) = roxmltree::Document::parse(raw) else {
        return (yt_xml_caption_to_text(raw), Vec::new());
    };
    let mut cues: Vec<SubtitleCue> = Vec::new();
    for node in doc.descendants().filter(|n| n.is_element()) {
        let tag = node.tag_name().name();
        let (start_ms, end_ms, raw_text) = if tag == "text" {
            let start = node
                .attribute("start")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| (f * 1000.0).round() as u64)
                .unwrap_or(0);
            let dur = node
                .attribute("dur")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| (f * 1000.0).round() as u64)
                .unwrap_or(2000);
            let txt: String = node
                .descendants()
                .filter(|n| n.is_text())
                .filter_map(|n| n.text())
                .collect();
            (start, start.saturating_add(dur), txt)
        } else if tag == "p" && (node.attribute("t").is_some() || node.attribute("d").is_some()) {
            let start = node
                .attribute("t")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let dur = node
                .attribute("d")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(2000);
            let txt: String = node
                .descendants()
                .filter(|n| n.is_text())
                .filter_map(|n| n.text())
                .collect();
            (start, start.saturating_add(dur), txt)
        } else {
            continue;
        };
        let cleaned = normalize_subtitle_line(&raw_text);
        if cleaned.is_empty() {
            continue;
        }
        if cues.last().is_some_and(|c| c.text == cleaned) {
            continue;
        }
        cues.push(SubtitleCue {
            start_ms,
            end_ms: end_ms.max(start_ms),
            text: cleaned,
        });
    }
    if !cues.is_empty() {
        return group_subtitle_cues_into_paragraphs(cues);
    }
    (yt_xml_caption_to_text(raw), Vec::new())
}

fn yt_caption_body_to_text_and_cues(raw: &str) -> (String, Vec<SubtitleCue>) {
    let trimmed = raw.trim_start();
    if trimmed.starts_with("<?xml")
        || trimmed.starts_with("<transcript")
        || trimmed.starts_with("<timedtext")
    {
        return yt_xml_caption_to_text_and_cues(raw);
    }
    let cues = parse_subtitle_cues(raw);
    if !cues.is_empty() {
        return group_subtitle_cues_into_paragraphs(cues);
    }
    (parse_subtitle_text(raw), Vec::new())
}

fn is_safe_yt_caption_url(url: &str) -> bool {
    let Some(rest) = url.trim().strip_prefix("https://") else {
        return false;
    };
    if rest.contains(['\\', '\r', '\n', '\0']) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host == "youtube.com"
        || host.ends_with(".youtube.com")
        || host == "youtube-nocookie.com"
        || host.ends_with(".youtube-nocookie.com")
        || host.ends_with(".googlevideo.com")
        || host.ends_with(".ytimg.com")
}

#[cfg_attr(target_os = "android", allow(dead_code))]
fn is_safe_yt_track_lang(lang: &str) -> bool {
    !lang.is_empty()
        && lang.len() <= 24
        && lang
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Direct caption download returning grouped text and timestamped cues.
/// Tries `fmt=vtt` first, then falls back to the raw `base_url` (some mobile
/// Innertube endpoints serve srv3/xml directly when `fmt=vtt` returns empty).
fn yt_download_caption_direct(base_url: &str) -> Result<(String, Vec<SubtitleCue>), String> {
    if !is_safe_yt_caption_url(base_url) {
        return Err("Rejected unexpected YouTube caption URL host.".to_string());
    }
    let formatted = yt_format_caption_url(base_url);
    let raw = yt_fetch_text(&formatted, YT_MAX_CAPTION_BODY)?;
    let parsed = yt_caption_body_to_text_and_cues(&raw);
    if !parsed.0.trim().is_empty() || formatted == base_url {
        return Ok(parsed);
    }
    if let Ok(raw_orig) = yt_fetch_text(base_url, YT_MAX_CAPTION_BODY) {
        let parsed_orig = yt_caption_body_to_text_and_cues(&raw_orig);
        if !parsed_orig.0.trim().is_empty() {
            return Ok(parsed_orig);
        }
    }
    Ok(parsed)
}

/// List the caption tracks for a YouTube URL: pure-Rust Innertube mobile
/// clients (`ANDROID`, `IOS`) first (their timedtext URLs bypass the desktop
/// `WEB` `exp=xpe` empty-body gate), then the watch page, and finally
/// `yt-dlp -J` on desktop.
pub fn youtube_video_tracks(url: &str) -> Result<YtVideoInfo, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Paste a YouTube URL first.".to_string());
    }
    let video_id = yt_video_id_strict(url)
        .map_err(|_| "Enter a valid YouTube video URL or 11-character video ID.".to_string())?;
    let using_watch_override =
        std::env::var_os("WORDHUNTER_YOUTUBE_WATCH_BASE").is_some_and(|v| !v.is_empty());

    let mut fallback_info: Option<YtVideoInfo> = None;
    let mut last_error = String::new();

    if !using_watch_override {
        match yt_innertube_video_info(&video_id) {
            Ok(info) if !info.tracks.is_empty() => return Ok(info),
            Ok(info) => {
                fallback_info = Some(info);
                last_error = "no captions listed for this video".to_string();
            }
            Err(err) => {
                last_error = format!("innertube: {err}");
            }
        }
    }

    match yt_scrape_video_info(&video_id) {
        Ok(mut info) if !info.tracks.is_empty() => {
            if let Some(prev) = &fallback_info {
                if info.title == "YouTube video" && prev.title != "YouTube video" {
                    info.title = prev.title.clone();
                }
                if info.author.is_empty() && !prev.author.is_empty() {
                    info.author = prev.author.clone();
                }
                if info.duration_secs.is_none() {
                    info.duration_secs = prev.duration_secs;
                }
            }
            return Ok(info);
        }
        Ok(info) => {
            if fallback_info.is_none() {
                fallback_info = Some(info);
            }
            if last_error.is_empty() {
                last_error = "the watch page lists no captions".to_string();
            }
        }
        Err(error) => {
            if last_error.is_empty() {
                last_error = error;
            } else {
                last_error = format!("{last_error}; watch page: {error}");
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    {
        let canonical_url = yt_watch_url(&video_id);
        return match (
            ytdlp_video_tracks(&canonical_url, Some(&video_id)),
            fallback_info,
        ) {
            (Ok(Some(found)), _) => Ok(found),
            (Ok(None), Some(info)) => Ok(info),
            (Ok(None), None) => Err(last_error),
            (Err(error), _) => Err(format!("{last_error}; yt-dlp: {error}")),
        };
    }
    #[cfg(target_os = "android")]
    {
        match fallback_info {
            Some(p) => Ok(p),
            None => Err(format!(
                "Could not fetch YouTube captions directly: {last_error}"
            )),
        }
    }
}

/// Tracks via `yt-dlp -J` (60s budget, production `LIST_BUDGET`):
/// manual tracks first, then automatic ones. `Ok(None)` when no
/// yt-dlp binary is available at all.
#[cfg(not(target_os = "android"))]
fn ytdlp_video_tracks(url: &str, strict_id: Option<&str>) -> Result<Option<YtVideoInfo>, String> {
    let bin = yt_dlp_bin();
    let args: Vec<String> = [
        "-J",
        "--skip-download",
        "--no-playlist",
        "--no-warnings",
        "--",
        url,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (stdout, stderr, code) = match run_ytdlp(&bin, &args, 60) {
        Ok(out) => out,
        Err(e) if e.starts_with("yt-dlp not found") => return Ok(None),
        Err(e) => return Err(e),
    };
    if code != 0 {
        return Err(ytdlp_error_message(&stderr, code));
    }
    let json: serde_json::Value = serde_json::from_slice(&stdout)
        .map_err(|e| format!("yt-dlp printed no video JSON: {e}"))?;
    let clean = |key: &str| -> String {
        json.get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    };
    let title = clean("title");
    let thumbnail = clean("thumbnail");
    let thumbnail_url = if thumbnail.is_empty() {
        match strict_id.map(str::to_string).or_else(|| yt_video_id(url)) {
            Some(id) => format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"),
            None => String::new(),
        }
    } else {
        thumbnail
    };
    let duration_secs = json
        .get("duration")
        .and_then(|v| v.as_f64().filter(|f| f.is_finite() && *f >= 0.0))
        .map(|f| f.round() as u64);
    let mut tracks = yt_group(&json, "subtitles", false);
    tracks.extend(yt_group(&json, "automatic_captions", true));
    Ok(Some(YtVideoInfo {
        title: if title.is_empty() {
            "YouTube video".to_string()
        } else {
            title
        },
        author: clean("uploader"),
        thumbnail_url,
        duration_secs,
        tracks,
    }))
}

/// Download one chosen caption track returning `(grouped_text, paragraph_cues)`.
pub fn youtube_captions_with_cues(
    url: &str,
    track: &YtTrack,
) -> Result<(String, Vec<SubtitleCue>), String> {
    let mut direct_error = if let Some(base_url) = &track.base_url {
        match yt_download_caption_direct(base_url) {
            Ok((text, cues)) if !text.trim().is_empty() => return Ok((text, cues)),
            Ok(_) => "caption track is empty".to_string(),
            Err(err) => err,
        }
    } else {
        "the track is only available through yt-dlp".to_string()
    };

    // If the initial baseUrl came from an expired/exp=xpe WEB track or failed,
    // retry via fresh Innertube mobile clients (`ANDROID`, `IOS`) before
    // falling back to yt-dlp (desktop) or failing (Android).
    let using_watch_override =
        std::env::var_os("WORDHUNTER_YOUTUBE_WATCH_BASE").is_some_and(|v| !v.is_empty());
    if !using_watch_override {
        if let Some(video_id) = extract_youtube_video_id(url) {
            for client in YT_INNERTUBE_CLIENTS {
                let Ok(fresh_info) = yt_innertube_client_video_info(&video_id, client) else {
                    continue;
                };
                if fresh_info.tracks.is_empty() {
                    continue;
                }
                let matched = fresh_info
                    .tracks
                    .iter()
                    .find(|t| {
                        t.language.eq_ignore_ascii_case(&track.language) && t.auto == track.auto
                    })
                    .or_else(|| pick_best_youtube_track(&fresh_info.tracks, &track.language));
                if let Some(fresh_url) = matched.and_then(|t| t.base_url.as_deref()) {
                    if track.base_url.as_deref() == Some(fresh_url) {
                        continue;
                    }
                    match yt_download_caption_direct(fresh_url) {
                        Ok((text, cues)) if !text.trim().is_empty() => return Ok((text, cues)),
                        Ok(_) => direct_error = "caption track is empty".to_string(),
                        Err(err) => direct_error = err,
                    }
                }
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    {
        return youtube_captions_for_track_via_ytdlp(url, track).map_err(|fallback_error| {
            format!(
                "Could not download YouTube captions. Direct captions failed: {direct_error}. yt-dlp fallback failed: {fallback_error}"
            )
        });
    }
    #[cfg(target_os = "android")]
    {
        Err(format!(
            "Could not download YouTube captions directly: {direct_error}"
        ))
    }
}

/// Download one chosen caption track's text (compat wrapper over `youtube_captions_with_cues`).
#[allow(dead_code)]
pub fn youtube_captions_for_track(url: &str, track: &YtTrack) -> Result<String, String> {
    youtube_captions_with_cues(url, track).map(|(text, _)| text)
}

/// One-shot helper for Discover / Reader recovery: list tracks, pick the best
/// match for `preferred_lang`, and download grouped captions + cues.
pub fn fetch_youtube_video_with_captions(
    url: &str,
    preferred_lang: &str,
) -> Result<YtFetchedVideo, String> {
    let video_id = extract_youtube_video_id(url)
        .ok_or_else(|| "Enter a valid YouTube video URL or 11-character video ID.".to_string())?;
    let watch_url = canonical_youtube_watch_url(&video_id);
    let info = youtube_video_tracks(&watch_url)?;
    let track = pick_best_youtube_track(&info.tracks, preferred_lang)
        .ok_or_else(|| "No captions found for this video.".to_string())?;
    let (content, cues) = youtube_captions_with_cues(&watch_url, track)?;
    if content.trim().is_empty() {
        return Err("No captions found for this video.".to_string());
    }
    let track_label = if track.auto {
        format!("{} (auto)", track.language)
    } else {
        track.language.clone()
    };
    Ok(YtFetchedVideo {
        video_id,
        watch_url,
        title: info.title,
        author: info.author,
        thumbnail_url: info.thumbnail_url,
        duration_secs: info.duration_secs,
        track_label,
        content,
        cues,
    })
}

fn yt_percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn yt_extract_query_param(url: &str, key: &str) -> Option<String> {
    let (_, query_and_frag) = url.split_once('?')?;
    let query = query_and_frag.split('#').next().unwrap_or(query_and_frag);
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key && !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn yt_is_channel_id(value: &str) -> bool {
    value.len() == 24
        && value.starts_with("UC")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn yt_is_playlist_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn yt_initial_data_from_html(html: &str) -> Result<serde_json::Value, String> {
    let markers = [
        "var ytInitialData",
        "window[\"ytInitialData\"]",
        "window['ytInitialData']",
        "ytInitialData",
    ];
    for marker in markers {
        let mut search_from = 0usize;
        while let Some(rel) = html[search_from..].find(marker) {
            let after_marker = search_from + rel + marker.len();
            let rest = html[after_marker..].trim_start();
            if let Some(after_eq) = rest.strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                if after_eq.starts_with('{') {
                    if let Ok(json_text) = yt_extract_json_object(after_eq) {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(json_text) {
                            return Ok(val);
                        }
                    }
                }
            }
            search_from = after_marker;
        }
    }
    Err("YouTube initial page data not found.".to_string())
}

fn yt_json_text(val: Option<&serde_json::Value>) -> String {
    let Some(val) = val else {
        return String::new();
    };
    if let Some(s) = val.as_str() {
        return collapse_whitespace(&yt_clean_text(s));
    }
    if let Some(s) = val.get("simpleText").and_then(|v| v.as_str()) {
        return collapse_whitespace(&yt_clean_text(s));
    }
    if let Some(runs) = val.get("runs").and_then(|v| v.as_array()) {
        let joined: String = runs
            .iter()
            .filter_map(|r| r.get("text").and_then(|v| v.as_str()))
            .collect();
        return collapse_whitespace(&yt_clean_text(&joined));
    }
    String::new()
}

fn yt_parse_duration_secs(raw: &str) -> Option<u64> {
    let token = raw.trim();
    if token.is_empty() || !token.contains(':') {
        return None;
    }
    let parts: Vec<u64> = token
        .split(':')
        .map(|p| {
            let p = p.trim();
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse::<u64>().ok()
        })
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [m, s] => Some(m.saturating_mul(60).saturating_add(*s)),
        [h, m, s] => Some(
            h.saturating_mul(3600)
                .saturating_add(m.saturating_mul(60))
                .saturating_add(*s),
        ),
        _ => None,
    }
}

fn yt_best_thumbnail(val: Option<&serde_json::Value>, video_id: &str) -> String {
    let picked = val
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .filter_map(|thumb| {
                    let url = thumb.get("url").and_then(|v| v.as_str())?.trim();
                    if url.is_empty() {
                        return None;
                    }
                    let width = thumb.get("width").and_then(|v| v.as_u64()).unwrap_or(0);
                    let height = thumb.get("height").and_then(|v| v.as_u64()).unwrap_or(0);
                    Some((width.saturating_mul(height), url.to_string()))
                })
                .max_by_key(|(area, _)| *area)
                .map(|(_, url)| url)
        });
    match picked {
        Some(url) if url.starts_with("//") => format!("https:{url}"),
        Some(url) if url.starts_with("https://") || url.starts_with("http://") => url,
        _ => format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg"),
    }
}

fn yt_entry_from_renderer(obj: &serde_json::Value, default_author: &str) -> Option<YtSearchEntry> {
    let video_id = obj
        .get("videoId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| yt_is_video_id(s))?
        .to_string();
    let title = {
        let primary = yt_json_text(obj.get("title"));
        if !primary.is_empty() {
            primary
        } else {
            let fallback = yt_json_text(obj.get("headline"));
            if !fallback.is_empty() {
                fallback
            } else {
                video_id.clone()
            }
        }
    };
    let author = ["ownerText", "shortBylineText", "longBylineText"]
        .iter()
        .map(|k| yt_json_text(obj.get(*k)))
        .find(|s| !s.is_empty())
        .unwrap_or_else(|| default_author.to_string());
    let duration_secs = obj
        .get("lengthSeconds")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| v.as_u64())
        })
        .or_else(|| yt_parse_duration_secs(&yt_json_text(obj.get("lengthText"))))
        .or_else(|| {
            obj.get("thumbnailOverlays")
                .and_then(|v| v.as_array())
                .and_then(|arr| {
                    arr.iter().find_map(|ov| {
                        let txt = yt_json_text(
                            ov.pointer("/thumbnailOverlayTimeStatusRenderer/text"),
                        );
                        yt_parse_duration_secs(&txt)
                    })
                })
        });
    let thumbnail_url = yt_best_thumbnail(obj.pointer("/thumbnail/thumbnails"), &video_id);
    Some(YtSearchEntry {
        watch_url: canonical_youtube_watch_url(&video_id),
        video_id,
        title,
        author,
        duration_secs,
        thumbnail_url,
    })
}

fn yt_walk_initial_data(
    val: &serde_json::Value,
    default_author: &str,
    limit: usize,
    depth: usize,
    seen: &mut std::collections::HashSet<String>,
    out: &mut Vec<YtSearchEntry>,
) {
    if out.len() >= limit || depth > 64 {
        return;
    }
    match val {
        serde_json::Value::Array(items) => {
            for item in items {
                yt_walk_initial_data(item, default_author, limit, depth + 1, seen, out);
                if out.len() >= limit {
                    break;
                }
            }
        }
        serde_json::Value::Object(map) => {
            for renderer_key in [
                "videoRenderer",
                "playlistVideoRenderer",
                "gridVideoRenderer",
            ] {
                if let Some(renderer) = map.get(renderer_key) {
                    if let Some(entry) = yt_entry_from_renderer(renderer, default_author) {
                        if seen.insert(entry.video_id.clone()) {
                            out.push(entry);
                        }
                    }
                    return;
                }
            }
            if let Some(primary) = map.get("primaryContents") {
                yt_walk_initial_data(primary, default_author, limit, depth + 1, seen, out);
                if out.len() >= limit {
                    return;
                }
            }
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "primaryContents"
                        | "secondaryContents"
                        | "adSlotRenderer"
                        | "promotedSparklesWebRenderer"
                        | "promotedVideoRenderer"
                ) {
                    continue;
                }
                yt_walk_initial_data(v, default_author, limit, depth + 1, seen, out);
                if out.len() >= limit {
                    break;
                }
            }
        }
        _ => {}
    }
}

fn yt_collect_entries_from_initial_data(
    root: &serde_json::Value,
    default_author: &str,
    limit: usize,
) -> Vec<YtSearchEntry> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    yt_walk_initial_data(root, default_author, limit, 0, &mut seen, &mut out);
    out
}

fn yt_channel_author_from_initial_data(root: &serde_json::Value) -> String {
    for ptr in [
        "/metadata/channelMetadataRenderer/title",
        "/header/pageHeaderRenderer/pageTitle",
        "/header/c4TabbedHeaderRenderer/title",
        "/header/playlistHeaderRenderer/ownerText",
        "/metadata/playlistMetadataRenderer/title",
    ] {
        let txt = yt_json_text(root.pointer(ptr));
        if !txt.is_empty() {
            return txt;
        }
    }
    String::new()
}

fn yt_extract_channel_id_from_html(
    html: &str,
    initial_data: Option<&serde_json::Value>,
) -> Option<String> {
    if let Some(data) = initial_data {
        for ptr in [
            "/metadata/channelMetadataRenderer/externalId",
            "/header/c4TabbedHeaderRenderer/channelId",
            "/microformat/microformatDataRenderer/urlCanonical",
        ] {
            if let Some(raw) = data.pointer(ptr).and_then(|v| v.as_str()) {
                let candidate = raw.rsplit('/').next().unwrap_or(raw).trim();
                if yt_is_channel_id(candidate) {
                    return Some(candidate.to_string());
                }
            }
        }
    }
    for prefix in [
        "rel=\"canonical\" href=\"https://www.youtube.com/channel/",
        "itemprop=\"channelId\" content=\"",
        "\"externalId\":\"",
        "\"channelId\":\"",
        "youtube.com/channel/",
    ] {
        let mut from = 0usize;
        while let Some(rel) = html[from..].find(prefix) {
            let start = from + rel + prefix.len();
            let candidate: String = html[start..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if yt_is_channel_id(&candidate) {
                return Some(candidate);
            }
            from = start;
        }
    }
    None
}

fn yt_list_channel_atom_feed(channel_id: &str, limit: usize) -> Result<Vec<YtSearchEntry>, String> {
    let feed_url = format!("https://www.youtube.com/feeds/videos.xml?channel_id={channel_id}");
    let xml = yt_fetch_text(&feed_url, YT_MAX_WATCH_BODY)?;
    let doc = roxmltree::Document::parse(&xml)
        .map_err(|e| format!("Invalid YouTube Atom feed XML: {e}"))?;
    let root = doc.root_element();
    let feed_author = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "author")
        .and_then(|a| {
            a.children()
                .find(|n| n.is_element() && n.tag_name().name() == "name")
                .and_then(|n| n.text())
        })
        .or_else(|| {
            root.children()
                .find(|n| n.is_element() && n.tag_name().name() == "title")
                .and_then(|n| n.text())
        })
        .map(|s| collapse_whitespace(&yt_clean_text(s)))
        .unwrap_or_default();

    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for entry in root
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "entry")
    {
        if out.len() >= limit {
            break;
        }
        let video_id = entry
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "videoId")
            .and_then(|n| n.text())
            .map(str::trim)
            .filter(|s| yt_is_video_id(s))
            .map(str::to_string)
            .or_else(|| {
                entry
                    .children()
                    .find(|n| n.is_element() && n.tag_name().name() == "id")
                    .and_then(|n| n.text())
                    .and_then(|s| s.trim().strip_prefix("yt:video:"))
                    .filter(|s| yt_is_video_id(s))
                    .map(str::to_string)
            })
            .or_else(|| {
                entry
                    .children()
                    .find(|n| n.is_element() && n.tag_name().name() == "link")
                    .and_then(|n| n.attribute("href"))
                    .and_then(extract_youtube_video_id)
            });
        let Some(video_id) = video_id else {
            continue;
        };
        if !seen.insert(video_id.clone()) {
            continue;
        }
        let title = entry
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "title")
            .and_then(|n| n.text())
            .map(|s| collapse_whitespace(&yt_clean_text(s)))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| video_id.clone());
        let author = entry
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "author")
            .and_then(|a| {
                a.children()
                    .find(|n| n.is_element() && n.tag_name().name() == "name")
                    .and_then(|n| n.text())
            })
            .map(|s| collapse_whitespace(&yt_clean_text(s)))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| feed_author.clone());
        let thumbnail_url = entry
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "thumbnail")
            .and_then(|n| n.attribute("url"))
            .map(str::trim)
            .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg"));
        out.push(YtSearchEntry {
            watch_url: canonical_youtube_watch_url(&video_id),
            video_id,
            title,
            author,
            duration_secs: None,
            thumbnail_url,
        });
    }
    Ok(out)
}

fn yt_list_search(query: &str, limit: usize) -> Result<Vec<YtSearchEntry>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("Enter a search phrase first.".to_string());
    }
    let url = format!(
        "https://www.youtube.com/results?search_query={}&hl=en",
        yt_percent_encode(q)
    );
    let html = yt_fetch_text(&url, YT_MAX_WATCH_BODY)?;
    let data = yt_initial_data_from_html(&html)?;
    Ok(yt_collect_entries_from_initial_data(&data, "", limit))
}

fn yt_list_playlist(list_id: &str, limit: usize) -> Result<Vec<YtSearchEntry>, String> {
    let url = format!("https://www.youtube.com/playlist?list={list_id}&hl=en");
    let html = yt_fetch_text(&url, YT_MAX_WATCH_BODY)?;
    let data = yt_initial_data_from_html(&html)?;
    let author = yt_channel_author_from_initial_data(&data);
    Ok(yt_collect_entries_from_initial_data(&data, &author, limit))
}

fn yt_list_channel_from_url(url: &str, limit: usize) -> Result<Vec<YtSearchEntry>, String> {
    let without_scheme = url.split("://").nth(1).unwrap_or(url);
    let path_and_query = without_scheme
        .split_once('/')
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let raw_path = path_and_query
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_matches('/');

    // Direct `/channel/UC...` or `channel_id=UC...` -> try fast Atom RSS first,
    // then fall back to `/channel/UC.../videos` ytInitialData.
    let direct_channel_id = yt_extract_query_param(url, "channel_id")
        .filter(|id| yt_is_channel_id(id))
        .or_else(|| {
            let mut segs = raw_path.split('/');
            if segs.next().is_some_and(|s| s.eq_ignore_ascii_case("channel")) {
                segs.next()
                    .filter(|id| yt_is_channel_id(id))
                    .map(str::to_string)
            } else {
                None
            }
        });
    if let Some(channel_id) = direct_channel_id {
        if let Ok(entries) = yt_list_channel_atom_feed(&channel_id, limit) {
            if !entries.is_empty() {
                return Ok(entries);
            }
        }
        let videos_url = format!("https://www.youtube.com/channel/{channel_id}/videos?hl=en");
        let html = yt_fetch_text(&videos_url, YT_MAX_WATCH_BODY)?;
        let data = yt_initial_data_from_html(&html)?;
        let author = yt_channel_author_from_initial_data(&data);
        return Ok(yt_collect_entries_from_initial_data(&data, &author, limit));
    }

    if raw_path.is_empty()
        || raw_path.contains(['\\', '\r', '\n', '\0'])
        || raw_path.chars().any(char::is_whitespace)
    {
        return Err("Enter a valid YouTube channel, playlist, or video URL.".to_string());
    }
    let encoded_path: String = {
        let mut out = String::with_capacity(raw_path.len());
        for byte in raw_path.bytes() {
            if byte.is_ascii_alphanumeric()
                || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/' | b'@' | b'%')
            {
                out.push(byte as char);
            } else {
                use std::fmt::Write as _;
                let _ = write!(out, "%{byte:02X}");
            }
        }
        out
    };
    let last_seg = encoded_path.rsplit('/').next().unwrap_or("");
    let has_tab = matches!(
        last_seg.to_ascii_lowercase().as_str(),
        "videos" | "shorts" | "streams" | "playlists" | "featured"
    );
    let primary_url = if has_tab {
        format!("https://www.youtube.com/{encoded_path}?hl=en")
    } else {
        format!("https://www.youtube.com/{encoded_path}/videos?hl=en")
    };
    let html = match yt_fetch_text(&primary_url, YT_MAX_WATCH_BODY) {
        Ok(h) => h,
        Err(first_err) if !has_tab => {
            let fallback_url = format!("https://www.youtube.com/{encoded_path}?hl=en");
            yt_fetch_text(&fallback_url, YT_MAX_WATCH_BODY).map_err(|_| first_err)?
        }
        Err(err) => return Err(err),
    };
    match yt_initial_data_from_html(&html) {
        Ok(data) => {
            let author = yt_channel_author_from_initial_data(&data);
            let entries = yt_collect_entries_from_initial_data(&data, &author, limit);
            if !entries.is_empty() {
                return Ok(entries);
            }
            if let Some(channel_id) = yt_extract_channel_id_from_html(&html, Some(&data)) {
                return yt_list_channel_atom_feed(&channel_id, limit);
            }
            Ok(Vec::new())
        }
        Err(data_err) => {
            if let Some(channel_id) = yt_extract_channel_id_from_html(&html, None) {
                yt_list_channel_atom_feed(&channel_id, limit)
            } else {
                Err(data_err)
            }
        }
    }
}

/// Pure-Rust YouTube search, playlist, and channel video lister over `ureq`
/// (used directly on Android and as a desktop fallback when `yt-dlp` is absent).
fn yt_list_videos_pure_rust(target: &str, limit: usize) -> Result<Vec<YtSearchEntry>, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("Enter a YouTube link, channel, playlist, or search phrase.".to_string());
    }
    let cap = limit.clamp(1, 50);

    // `ytsearchN:<query>` form (used by Discover).
    if trimmed
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("ytsearch"))
    {
        if let Some((prefix, query)) = trimmed.split_once(':') {
            let n_str = &prefix[8..];
            let search_cap = n_str
                .parse::<usize>()
                .ok()
                .filter(|&n| n > 0)
                .map_or(cap, |n| n.clamp(1, 50).min(cap));
            return yt_list_search(query, search_cap);
        }
    }

    let looks_like_url = trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || is_youtube_url(trimmed);
    if !looks_like_url {
        if trimmed.starts_with('@') && !trimmed.chars().any(char::is_whitespace) {
            if let Ok(entries) =
                yt_list_channel_from_url(&format!("https://www.youtube.com/{trimmed}"), cap)
            {
                if !entries.is_empty() {
                    return Ok(entries);
                }
            }
        }
        return yt_list_search(trimmed, cap);
    }

    if !is_youtube_url(trimmed) {
        return Err("URL is not a supported YouTube link.".to_string());
    }
    if let Some(list_id) = yt_extract_query_param(trimmed, "list").filter(|id| yt_is_playlist_id(id))
    {
        return yt_list_playlist(&list_id, cap);
    }
    if let Some(video_id) = extract_youtube_video_id(trimmed) {
        let info = yt_innertube_video_info(&video_id)
            .or_else(|_| yt_scrape_video_info(&video_id))?;
        return Ok(vec![YtSearchEntry {
            watch_url: canonical_youtube_watch_url(&video_id),
            video_id,
            title: info.title,
            author: info.author,
            duration_secs: info.duration_secs,
            thumbnail_url: info.thumbnail_url,
        }]);
    }
    yt_list_channel_from_url(trimmed, cap)
}

/// List videos from a YouTube channel URL, playlist URL, or `ytsearchN:` query.
pub fn ytdlp_list_videos(target: &str, limit: usize) -> Result<Vec<YtSearchEntry>, String> {
    #[cfg(target_os = "android")]
    {
        yt_list_videos_pure_rust(target, limit)
    }
    #[cfg(not(target_os = "android"))]
    {
        let bin = yt_dlp_bin();
        let cap = limit.clamp(1, 50).to_string();
        let args: Vec<String> = [
            "--flat-playlist",
            "-J",
            "--no-warnings",
            "--playlist-end",
            &cap,
            "--",
            target.trim(),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (stdout, stderr, code) = match run_ytdlp(&bin, &args, 60) {
            Ok(out) => out,
            Err(e) if e.starts_with("yt-dlp not found") => {
                return yt_list_videos_pure_rust(target, limit);
            }
            Err(e) => return Err(e),
        };
        if code != 0 {
            return Err(ytdlp_error_message(&stderr, code));
        }
        let json: serde_json::Value = serde_json::from_slice(&stdout)
            .map_err(|e| format!("yt-dlp printed invalid JSON: {e}"))?;
        let root_uploader = json
            .get("uploader")
            .or_else(|| json.get("channel"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let raw_entries: Vec<&serde_json::Value> =
            if let Some(arr) = json.get("entries").and_then(|v| v.as_array()) {
                arr.iter().collect()
            } else {
                vec![&json]
            };
        let mut out = Vec::new();
        for entry in raw_entries {
            let vid = entry
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| yt_is_video_id(s))
                .map(str::to_string)
                .or_else(|| {
                    entry
                        .get("url")
                        .and_then(|v| v.as_str())
                        .and_then(extract_youtube_video_id)
                });
            let Some(video_id) = vid else {
                continue;
            };
            let title = entry
                .get("title")
                .and_then(|v| v.as_str())
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| video_id.clone());
            let author = entry
                .get("uploader")
                .or_else(|| entry.get("channel"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| root_uploader.clone());
            let duration_secs = entry
                .get("duration")
                .and_then(|v| v.as_f64().filter(|f| f.is_finite() && *f >= 0.0))
                .map(|f| f.round() as u64);
            let thumbnail_url = entry
                .get("thumbnails")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.last())
                .and_then(|t| t.get("url"))
                .and_then(|u| u.as_str())
                .or_else(|| entry.get("thumbnail").and_then(|v| v.as_str()))
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg"));
            out.push(YtSearchEntry {
                watch_url: canonical_youtube_watch_url(&video_id),
                video_id,
                title,
                author,
                duration_secs,
                thumbnail_url,
            });
        }
        Ok(out)
    }
}

#[cfg(not(target_os = "android"))]
fn ytdlp_js_runtime_arg() -> Option<&'static str> {
    static JS_RT: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *JS_RT.get_or_init(|| {
        for candidate in ["deno", "node", "bun"] {
            let mut cmd = Command::new(candidate);
            cmd.arg("--version")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt as _;
                cmd.creation_flags(0x0800_0000);
            }
            if cmd.status().is_ok_and(|s| s.success()) {
                return Some(candidate);
            }
        }
        None
    })
}

#[cfg(not(target_os = "android"))]
fn extract_yt_headers(
    format_val: &serde_json::Value,
    root_val: &serde_json::Value,
) -> Vec<(String, String)> {
    let map = format_val
        .get("http_headers")
        .or_else(|| root_val.get("http_headers"))
        .and_then(serde_json::Value::as_object);
    let Some(map) = map else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(k, v)| {
            let kl = k.to_ascii_lowercase();
            if matches!(kl.as_str(), "host" | "range" | "content-length") {
                return None;
            }
            let val = v.as_str()?.trim();
            if val.is_empty() {
                return None;
            }
            Some((k.clone(), val.to_string()))
        })
        .collect()
}

#[cfg(not(target_os = "android"))]
fn is_yt_hls(format_val: &serde_json::Value, url: &str) -> bool {
    let proto = format_val
        .get("protocol")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    proto.contains("m3u8") || url.contains(".m3u8")
}

/// Resolve direct stream URLs for inline playback using `yt-dlp`.
pub fn ytdlp_resolve_stream(url: &str) -> Result<YtStreamInfo, String> {
    #[cfg(target_os = "android")]
    {
        let _ = url;
        Err("Inline video playback is desktop-only in this build.".to_string())
    }
    #[cfg(not(target_os = "android"))]
    {
        let video_id = extract_youtube_video_id(url)
            .ok_or_else(|| "Enter a valid YouTube video URL or 11-character video ID.".to_string())?;
        let canonical = canonical_youtube_watch_url(&video_id);
        let bin = yt_dlp_bin();
        let fmt_selector = "bv*[protocol*=m3u8][height<=480][vcodec^=avc1]+ba[protocol*=m3u8]/bv*[protocol*=m3u8][height<=480]+ba[protocol*=m3u8]/18/b[height<=480][ext=mp4]/b[height<=480]/bv*[height<=480]+ba/b";
        let mut args: Vec<String> = vec![
            "--no-playlist".to_string(),
            "--no-warnings".to_string(),
            "--no-update".to_string(),
            "-J".to_string(),
            "-f".to_string(),
            fmt_selector.to_string(),
        ];
        if let Some(rt) = ytdlp_js_runtime_arg() {
            args.push("--js-runtimes".to_string());
            args.push(rt.to_string());
        }
        args.push("--".to_string());
        args.push(canonical.clone());

        let (mut stdout, mut stderr, mut code) = run_ytdlp(&bin, &args, 60)?;
        if code != 0 {
            let err_l = String::from_utf8_lossy(&stderr).to_ascii_lowercase();
            if err_l.contains("no such option")
                && (err_l.contains("js-runtimes") || err_l.contains("no-update"))
            {
                let fallback_args = vec![
                    "--no-playlist".to_string(),
                    "--no-warnings".to_string(),
                    "-J".to_string(),
                    "-f".to_string(),
                    fmt_selector.to_string(),
                    "--".to_string(),
                    canonical,
                ];
                let res = run_ytdlp(&bin, &fallback_args, 60)?;
                stdout = res.0;
                stderr = res.1;
                code = res.2;
            }
        }
        if code != 0 {
            return Err(ytdlp_error_message(&stderr, code));
        }
        let json: serde_json::Value = serde_json::from_slice(&stdout)
            .map_err(|e| format!("yt-dlp printed invalid stream JSON: {e}"))?;
        let duration_secs = json
            .get("duration")
            .and_then(serde_json::Value::as_f64)
            .filter(|f| f.is_finite() && *f >= 0.0)
            .unwrap_or(0.0);
        let (vf, af) = match json
            .get("requested_formats")
            .and_then(serde_json::Value::as_array)
        {
            Some(arr) if !arr.is_empty() => (&arr[0], arr.get(1).unwrap_or(&arr[0])),
            _ => (&json, &json),
        };
        let width = vf
            .get("width")
            .or_else(|| json.get("width"))
            .and_then(serde_json::Value::as_u64)
            .filter(|&w| w > 0)
            .unwrap_or(854) as u32;
        let height = vf
            .get("height")
            .or_else(|| json.get("height"))
            .and_then(serde_json::Value::as_u64)
            .filter(|&h| h > 0)
            .unwrap_or(480) as u32;
        let video_url = vf
            .get("url")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with("http"))
            .ok_or_else(|| "yt-dlp did not return a playable video URL.".to_string())?
            .to_string();
        let audio_url = af
            .get("url")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with("http"))
            .map(str::to_string)
            .unwrap_or_else(|| video_url.clone());
        let video_headers = extract_yt_headers(vf, &json);
        let audio_headers = extract_yt_headers(af, &json);
        let video_is_hls = is_yt_hls(vf, &video_url);
        let audio_is_hls = is_yt_hls(af, &audio_url);
        Ok(YtStreamInfo {
            video_url,
            audio_url,
            video_headers,
            audio_headers,
            video_is_hls,
            audio_is_hls,
            duration_secs,
            width,
            height,
        })
    }
}

/// Download one chosen caption track's text + cues via yt-dlp (110s budget).
#[cfg(not(target_os = "android"))]
fn youtube_captions_for_track_via_ytdlp(
    url: &str,
    track: &YtTrack,
) -> Result<(String, Vec<SubtitleCue>), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Paste a YouTube URL first.".to_string());
    }
    let video_id = yt_video_id_strict(url)
        .map_err(|_| "Enter a valid YouTube video URL or 11-character video ID.".to_string())?;
    if !is_safe_yt_track_lang(&track.language) {
        return Err("Invalid caption language code.".to_string());
    }
    let canonical_url = yt_watch_url(&video_id);
    let bin = yt_dlp_bin();
    let tmp = TempDir::new("yt")?;
    let template = tmp.path().join("cap.%(ext)s");
    let write_flag = if track.auto {
        "--write-auto-subs"
    } else {
        "--write-subs"
    };
    let args: Vec<String> = [
        "--skip-download".to_string(),
        write_flag.to_string(),
        "--sub-langs".to_string(),
        track.language.clone(),
        "--sub-format".to_string(),
        "vtt".to_string(),
        "--no-playlist".to_string(),
        "--no-progress".to_string(),
        "--no-warnings".to_string(),
        "-o".to_string(),
        template.to_string_lossy().to_string(),
        "--".to_string(),
        canonical_url,
    ]
    .to_vec();
    run_ytdlp(&bin, &args, 110)
        .and_then(|(_stdout, stderr, code)| {
            if code != 0 {
                Err(ytdlp_error_message(&stderr, code))
            } else {
                Ok(())
            }
        })
        .and_then(|()| {
            let mut vtt_files: Vec<std::path::PathBuf> = std::fs::read_dir(tmp.path())
                .map_err(|e| e.to_string())?
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| {
                    path.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("vtt"))
                })
                .collect();
            vtt_files.sort();
            let Some(vtt_path) = vtt_files.into_iter().next() else {
                return Err("no captions found".to_string());
            };
            let raw_bytes = std::fs::read(&vtt_path).map_err(|e| e.to_string())?;
            let raw = decode_text_bytes(&raw_bytes);
            let (text, cues) = yt_caption_body_to_text_and_cues(&raw);
            if text.trim().is_empty() {
                return Err("no captions found".to_string());
            }
            Ok((text, cues))
        })
}

// ---------------------------------------------------------------------------
// WordHunterWoW SavedVariables (.lua) vocabulary import
// ---------------------------------------------------------------------------

/// Production cap (`wow-addon-import.ts`): larger files are rejected before
/// parsing.
pub const MAX_WOW_IMPORT_BYTES: usize = 8 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Anki TSV vocabulary import (production `parse_anki_tsv`, tsv.rs)
// ---------------------------------------------------------------------------

/// Production cap (`sync-actions.ts` MAX_ANKI_IMPORT_BYTES): larger
/// files are rejected before reading/parsing.
pub const MAX_ANKI_IMPORT_BYTES: usize = 32 * 1024 * 1024;

/// One Anki TSV row (production `AnkiRow`): word, translation,
/// context, article. No status/SRS/note columns exist in the format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnkiRow {
    pub word: String,
    pub translation: String,
    pub context: String,
    pub article: String,
}

const LOCALIZED_ANKI_WORD_HEADERS: &[&str] = &[
    "word",
    "słowo",
    "wort",
    "palabra",
    "mot",
    "parola",
    "単語",
    "单词",
    "слово",
];
const LOCALIZED_ANKI_TRANSLATION_HEADERS: &[&str] = &[
    "translation",
    "tłumaczenie",
    "übersetzung",
    "traducción",
    "traduction",
    "traduzione",
    "翻訳",
    "翻译",
    "перевод",
    "переклад",
];
const LOCALIZED_ANKI_CONTEXT_HEADERS: &[&str] = &[
    "context",
    "kontekst",
    "kontext",
    "contexto",
    "contexte",
    "contesto",
    "文脈",
    "上下文",
    "контекст",
];

fn is_localized_anki_header(parts: &[&str]) -> bool {
    if parts.len() < 3 {
        return false;
    }
    let word = parts[0].trim().to_lowercase();
    let translation = parts[1].trim().to_lowercase();
    let context = parts[2].trim().to_lowercase();
    LOCALIZED_ANKI_WORD_HEADERS.contains(&word.as_str())
        && LOCALIZED_ANKI_TRANSLATION_HEADERS.contains(&translation.as_str())
        && LOCALIZED_ANKI_CONTEXT_HEADERS.contains(&context.as_str())
}

/// Parse an Anki TSV export into rows, mirroring production
/// `parse_anki_tsv` exactly: tab split only (no quoting/escaping),
/// `#…` directive lines skipped before the first row with
/// `#columns:` unwrapped as a header candidate, positional
/// localized header detection on the first non-empty line, blank
/// lines/words skipped. Returns `(header_found, rows)`.
pub fn parse_anki_tsv(tsv: &str) -> (bool, Vec<AnkiRow>) {
    let mut rows = Vec::new();
    let mut header_found = false;
    let mut is_first_non_empty_line = true;
    for raw_line in tsv.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let line = if is_first_non_empty_line && line.starts_with('#') {
            match line.strip_prefix("#columns:") {
                Some(columns) => columns,
                None => continue,
            }
        } else {
            line
        };
        let parts: Vec<&str> = line.split('\t').collect();
        let first = parts.first().copied().unwrap_or("").trim();
        if is_first_non_empty_line && is_localized_anki_header(&parts) {
            is_first_non_empty_line = false;
            header_found = true;
            continue;
        }
        is_first_non_empty_line = false;
        let word = first.to_string();
        if word.is_empty() {
            continue;
        }
        let translation = parts.get(1).copied().unwrap_or("").trim().to_string();
        let context = parts.get(2).copied().unwrap_or("").trim().to_string();
        let article = parts.get(3).copied().unwrap_or("").trim().to_string();
        rows.push(AnkiRow {
            word,
            translation,
            context,
            article,
        });
    }
    (header_found, rows)
}

/// One record of a WordHunterWoW export (production's `WordHunterWowRow`);
/// timestamps/counts are unix seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WowAddonRow {
    pub word: String,
    pub status: crate::model::VocabStatus,
    pub status_changed_at: i64,
    pub updated_at: i64,
    pub translation: String,
    pub note: String,
    pub note_updated_at: i64,
    pub context: String,
    pub quest_id: String,
    pub quest_title: String,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub encounter_count: i64,
}

/// Parse a WordHunterWoW SavedVariables file into vocabulary rows, mirroring
/// production's `parseWordHunterWowSavedVariables` (`wow-addon-format.ts`):
/// the `WordHunterWoWExport = "WHWn|..."` payload (V1: 8 fields, V2: 10
/// with note fields, V3: 13 with first/last-seen and encounter count;
/// V1 also tolerates a legacy 9th timestamp field, validated then ignored),
/// percent-encoded fields (`decodeURIComponent` + NFC), trimmed; empty
/// words are skipped. Pure text parsing, so no platform gating.
pub fn wow_addon_entries(source: &str) -> Result<Vec<WowAddonRow>, String> {
    if source.len() > MAX_WOW_IMPORT_BYTES {
        return Err("The WordHunterWoW file is too large.".to_string());
    }
    let Some(payload) = wow_export_payload(source) else {
        return Err("WordHunterWoWExport was not found".to_string());
    };
    // Production's SAFE_PAYLOAD charset gate.
    let safe = payload.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'_' | b'.' | b'~' | b'%' | b'|' | b',' | b';' | b':' | b'-'
            )
    });
    let (expected, is_v1, is_v3) = if payload.starts_with("WHW3|") {
        (13, false, true)
    } else if payload.starts_with("WHW2|") {
        (10, false, false)
    } else if payload.starts_with("WHW1|") {
        (8, true, false)
    } else {
        (0, false, false)
    };
    if expected == 0 || !safe {
        return Err("WordHunterWoW export has an unsupported format".to_string());
    }

    let records = &payload[5..];
    let mut rows = Vec::new();
    if records.is_empty() {
        return Ok(rows);
    }
    for record in records.split(';') {
        let fields: Vec<&str> = record.split(',').collect();
        let legacy_v1 = is_v1 && fields.len() == 9;
        if fields.len() != expected && !legacy_v1 {
            return Err("WordHunterWoW export contains an invalid record".to_string());
        }
        if legacy_v1 {
            wow_timestamp(fields[8])?;
        }
        let status = match fields[1] {
            "new" => crate::model::VocabStatus::New,
            "learning" => crate::model::VocabStatus::Learning,
            "known" => crate::model::VocabStatus::Known,
            "ignored" => crate::model::VocabStatus::Ignored,
            _ => return Err("WordHunterWoW export contains an invalid status".to_string()),
        };
        let word = wow_decode_field(fields[0])?.trim().to_string();
        if word.is_empty() {
            continue;
        }
        let has_notes = !is_v1;
        rows.push(WowAddonRow {
            word,
            status,
            status_changed_at: wow_timestamp(fields[2])?,
            updated_at: wow_timestamp(fields[3])?,
            translation: wow_decode_field(fields[4])?.trim().to_string(),
            note: if has_notes {
                wow_decode_field(fields[5])?.trim().to_string()
            } else {
                String::new()
            },
            note_updated_at: if has_notes {
                wow_timestamp(fields[6])?
            } else {
                0
            },
            context: wow_decode_field(fields[if has_notes { 7 } else { 5 }])?
                .trim()
                .to_string(),
            quest_id: wow_decode_field(fields[if has_notes { 8 } else { 6 }])?
                .trim()
                .to_string(),
            quest_title: wow_decode_field(fields[if has_notes { 9 } else { 7 }])?
                .trim()
                .to_string(),
            first_seen_at: if is_v3 { wow_timestamp(fields[10])? } else { 0 },
            last_seen_at: if is_v3 { wow_timestamp(fields[11])? } else { 0 },
            encounter_count: if is_v3 { wow_count(fields[12])? } else { 0 },
        });
    }
    Ok(rows)
}

/// The quoted payload of a line-start `WordHunterWoWExport = "..."`
/// assignment (production's regex), tolerant of whitespace layout.
fn wow_export_payload(source: &str) -> Option<String> {
    let chars: Vec<char> = source.chars().collect();
    let name: Vec<char> = "WordHunterWoWExport".chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if i == 0 || chars[i - 1] == '\n' {
            let mut j = i;
            while j < chars.len() && matches!(chars[j], ' ' | '\t' | '\r') {
                j += 1;
            }
            if chars[j..].starts_with(&name[..]) {
                let mut k = j + name.len();
                while k < chars.len() && chars[k].is_whitespace() {
                    k += 1;
                }
                if k < chars.len() && chars[k] == '=' {
                    k += 1;
                    while k < chars.len() && chars[k].is_whitespace() {
                        k += 1;
                    }
                    if k < chars.len() && chars[k] == '"' {
                        let start = k + 1;
                        let mut end = start;
                        while end < chars.len() && chars[end] != '"' {
                            end += 1;
                        }
                        if end < chars.len() {
                            return Some(chars[start..end].iter().collect());
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

const WOW_DECODE_ERROR: &str = "WordHunterWoW export contains an invalid percent-encoded field";

/// Production's `decodeField`: strict percent-decoding (malformed `%XX` or
/// non-UTF-8 bytes are an error, like `decodeURIComponent`), NFC-normalized.
fn wow_decode_field(value: &str) -> Result<String, String> {
    use unicode_normalization::UnicodeNormalization;
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = bytes
                .get(i + 1)
                .and_then(|b| (*b as char).to_digit(16))
                .ok_or_else(|| WOW_DECODE_ERROR.to_string())?;
            let lo = bytes
                .get(i + 2)
                .and_then(|b| (*b as char).to_digit(16))
                .ok_or_else(|| WOW_DECODE_ERROR.to_string())?;
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    let decoded = String::from_utf8(out).map_err(|_| WOW_DECODE_ERROR.to_string())?;
    Ok(decoded.nfc().collect())
}

fn wow_timestamp(value: &str) -> Result<i64, String> {
    wow_number(
        value,
        10_000_000_000,
        "WordHunterWoW export contains an invalid timestamp",
    )
}

fn wow_count(value: &str) -> Result<i64, String> {
    wow_number(
        value,
        1_000_000_000,
        "WordHunterWoW export contains an invalid encounter count",
    )
}

/// JS `Number(value)` integer check within the payload charset (decimal,
/// also tolerates exponents like `1e3`); empty means 0, as in JS.
fn wow_number(value: &str, max: i64, message: &str) -> Result<i64, String> {
    let parsed = if value.is_empty() {
        0.0
    } else {
        value.parse::<f64>().map_err(|_| message.to_string())?
    };
    if !parsed.is_finite() || parsed.fract() != 0.0 || parsed < 0.0 || parsed > max as f64 {
        return Err(message.to_string());
    }
    Ok(parsed as i64)
}
