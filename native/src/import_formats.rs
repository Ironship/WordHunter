//! Import formats for the native build: EPUB, PDF (text layer, with an OCR
//! fallback for scanned PDFs on desktop), SRT/VTT subtitles, YouTube
//! captions (via yt-dlp on desktop), MOBI/AZW via Calibre (desktop) and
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
    for name in &ordered {
        if let Some(bytes) = read_zip_entry(&mut archive, name) {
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
            if let Some(bytes) = read_zip_entry(&mut archive, name) {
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
const EPUB_COVER_MAX_BYTES: u64 = 1_500_000;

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
fn mime_from_path(path: &str) -> &'static str {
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
fn base64_encode(data: &[u8]) -> String {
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

fn read_zip_entry(archive: &mut ZipArchive<File>, name: &str) -> Option<Vec<u8>> {
    let mut entry = archive.by_name(name).ok()?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).ok()?;
    Some(bytes)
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
fn decode_entities(text: &str) -> String {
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

/// Extract the embedded text layer of a PDF with pdf-extract, per page.
/// Scanned/image PDFs have no text layer and fail with
/// [`NO_TEXT_LAYER_ERROR`]; use [`pdf_text_or_ocr`] to fall back to OCR on
/// desktop. Pages (including empty ones, so page numbers stay aligned with
/// the PDF) are joined with [`PDF_PAGE_SEPARATOR`].
pub fn pdf_text(path: &Path) -> Result<String, String> {
    let pages = pdf_extract::extract_text_by_pages(path).map_err(|e| e.to_string())?;
    if pages.iter().all(|page| page.trim().is_empty()) {
        return Err(no_text_layer_error());
    }
    let cleaned: Vec<String> = pages
        .iter()
        .map(|page| {
            page.lines()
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

/// Text layer first (no OCR pages), OCR fallback with word-box pages
/// when the PDF has no text layer. Returns
/// `(content, pdf_ocr_pages, pdf_ocr_engine)`.
pub fn pdf_import(path: &Path, lang: &str) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    match pdf_text(path) {
        Ok(text) => Ok((text, Vec::new(), String::new())),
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
const OCR_TOOLS_NOT_FOUND: &str = "OCR tools not found: install poppler-utils \
     (pdftoppm) and tesseract-ocr (desktop app bundles its own OCR)";

/// OCR a scanned/image-only PDF to plain text (pages joined with
/// [`PDF_PAGE_SEPARATOR`], blank pages kept empty so page numbers align).
///
/// Desktop only: prefers system pdftoppm + tesseract, falls back to the
/// PaddleOCR runner binary. `lang` is the profile language of the text
/// being imported (the `WORDHUNTER_OCR_LANG` env var, when set, overrides
/// it for both tools). Errors with [`OCR_TOOLS_NOT_FOUND`] when neither
/// is available.
#[cfg(not(target_os = "android"))]
pub fn pdf_ocr_import(
    path: &Path,
    lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    if tesseract_available() && pdftoppm_available() {
        let pages = tesseract_pdf_pages(path, lang)?;
        let text = pages
            .iter()
            .map(|page| page.text.clone())
            .collect::<Vec<_>>()
            .join(PDF_PAGE_SEPARATOR);
        if text.trim().is_empty() {
            return Err("OCR did not find readable text in this PDF".to_string());
        }
        return Ok((text, pages, "tesseract".to_string()));
    }
    if let Some(runner) = find_paddle_runner() {
        let pages = run_paddle_runner(&runner, path, 0, lang)?;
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
    Err(OCR_TOOLS_NOT_FOUND.to_string())
}

#[cfg(not(target_os = "android"))]
pub fn pdf_ocr_text(path: &Path, lang: &str) -> Result<String, String> {
    pdf_ocr_import(path, lang).map(|(text, _pages, _engine)| text)
}

/// OCR a single image (JPG/PNG/WebP) to plain text plus its word-box
/// page. Desktop only; see [`pdf_ocr_text`] for the tool chain.
#[cfg(not(target_os = "android"))]
pub fn image_ocr_import(
    path: &Path,
    lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    if tesseract_available() {
        let bin = tesseract_bin();
        let text = tesseract_image_text(&bin, path, lang)?;
        let (words, width, height) =
            tesseract_image_geometry(&bin, path, lang).unwrap_or_else(|| (Vec::new(), 0.0, 0.0));
        let page = PdfOcrPage {
            image_name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            width,
            height,
            text: text.clone(),
            corrected_text: None,
            words,
            lines: Vec::new(),
            bounds_version: String::new(),
        };
        return Ok((text, vec![page], "tesseract".to_string()));
    }
    if let Some(runner) = find_paddle_runner() {
        let pages = run_paddle_runner(&runner, path, 1, lang)?;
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
    Err(OCR_TOOLS_NOT_FOUND.to_string())
}

/// OCR a single image (JPG/PNG/WebP) to plain text. Desktop only; see
/// [`pdf_ocr_text`] for the tool chain.
#[cfg(not(target_os = "android"))]
pub fn image_ocr_text(path: &Path, lang: &str) -> Result<String, String> {
    image_ocr_import(path, lang).map(|(text, _pages, _engine)| text)
}

/// OCR needs external desktop binaries the Android build cannot provide.
#[cfg(target_os = "android")]
pub fn pdf_ocr_import(
    _path: &Path,
    _lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    Err("OCR is desktop-only in this build.".to_string())
}

/// OCR needs external desktop binaries the Android build cannot provide.
#[cfg(target_os = "android")]
pub fn pdf_ocr_text(_path: &Path, _lang: &str) -> Result<String, String> {
    Err("OCR is desktop-only in this build.".to_string())
}

/// OCR needs external desktop binaries the Android build cannot provide.
#[cfg(target_os = "android")]
pub fn image_ocr_import(
    _path: &Path,
    _lang: &str,
) -> Result<(String, Vec<PdfOcrPage>, String), String> {
    Err("OCR is desktop-only in this build.".to_string())
}

/// OCR needs external desktop binaries the Android build cannot provide.
#[cfg(target_os = "android")]
pub fn image_ocr_text(_path: &Path, _lang: &str) -> Result<String, String> {
    Err("OCR is desktop-only in this build.".to_string())
}

/// Render one PDF page (`page_1based`) to PNG bytes at `dpi` via pdftoppm
/// (desktop only; the reader shows it above the extracted text). The temp
/// render directory (PNG, and any stray PPM) is deleted before returning.
#[cfg(not(target_os = "android"))]
pub fn render_pdf_page_png(pdf_path: &str, page_1based: u32, dpi: u32) -> Result<Vec<u8>, String> {
    if !pdftoppm_available() {
        return Err(OCR_TOOLS_NOT_FOUND.to_string());
    }
    let tmp = make_temp_dir("pdf-page")?;
    let result = render_pdf_page_png_inner(pdf_path, page_1based, dpi, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// Page rendering needs the system pdftoppm the Android build cannot provide.
#[cfg(target_os = "android")]
pub fn render_pdf_page_png(
    _pdf_path: &str,
    _page_1based: u32,
    _dpi: u32,
) -> Result<Vec<u8>, String> {
    Err("PDF page rendering is desktop-only in this build.".to_string())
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
        .arg(pdf_path)
        .arg(&prefix)
        .stdin(Stdio::null());
    no_window(&mut command);
    let output = match command.output() {
        Ok(output) => output,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(OCR_TOOLS_NOT_FOUND.to_string());
        }
        Err(e) => return Err(format!("Could not start pdftoppm: {e}")),
    };
    if !output.status.success() {
        return Err(tool_failure("pdftoppm", &output));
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
    let skip = text.len() - text.char_indices().nth_back(600).map_or(0, |(i, _)| i);
    format!("...{}", &text[skip..])
}

#[cfg(not(target_os = "android"))]
fn tool_failure(tool: &str, output: &std::process::Output) -> String {
    let mut message = String::from_utf8_lossy(&output.stderr).into_owned();
    if message.trim().is_empty() {
        message = String::from_utf8_lossy(&output.stdout).into_owned();
    }
    let code = output
        .status
        .code()
        .map(|code| code.to_string())
        .unwrap_or_else(|| output.status.to_string());
    if message.trim().is_empty() {
        format!("{tool} failed with exit code {code}")
    } else {
        format!("{tool} failed with exit code {code}: {}", excerpt(&message))
    }
}

#[cfg(not(target_os = "android"))]
fn make_temp_dir(tag: &str) -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("wordhunter-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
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
    command.stdin(Stdio::null());
    no_window(&mut command);
    let output = match command.output() {
        Ok(output) => output,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(TesseractFailure {
                message: OCR_TOOLS_NOT_FOUND.to_string(),
                language_load_failure: false,
            });
        }
        Err(e) => {
            return Err(TesseractFailure {
                message: format!("Could not start tesseract: {e}"),
                language_load_failure: false,
            });
        }
    };
    if !output.status.success() {
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        let language_load_failure = combined.contains("Failed loading language")
            || combined.contains("Error opening data file")
            || combined.contains("specified language");
        return Err(TesseractFailure {
            message: tool_failure("tesseract", &output),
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
fn tesseract_pdf_pages(path: &Path, lang: &str) -> Result<Vec<PdfOcrPage>, String> {
    let tmp = make_temp_dir("ocr-pdf")?;
    let result = tesseract_pdf_pages_inner(path, &tmp, lang);
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

#[cfg(not(target_os = "android"))]
fn tesseract_pdf_pages_inner(
    path: &Path,
    tmp: &Path,
    lang: &str,
) -> Result<Vec<PdfOcrPage>, String> {
    let prefix = tmp.join("page");
    let mut command = Command::new(pdftoppm_bin());
    command
        .arg("-png")
        .arg("-r")
        .arg("200")
        .arg(path)
        .arg(&prefix)
        .stdin(Stdio::null());
    no_window(&mut command);
    let output = match command.output() {
        Ok(output) => output,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(OCR_TOOLS_NOT_FOUND.to_string());
        }
        Err(e) => return Err(format!("Could not start pdftoppm: {e}")),
    };
    if !output.status.success() {
        return Err(tool_failure("pdftoppm", &output));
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
    command.stdin(Stdio::null());
    no_window(&mut command);
    let output = match command.output() {
        Ok(output) => output,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(TesseractFailure {
                message: OCR_TOOLS_NOT_FOUND.to_string(),
                language_load_failure: false,
            });
        }
        Err(e) => {
            return Err(TesseractFailure {
                message: format!("Could not start tesseract: {e}"),
                language_load_failure: false,
            });
        }
    };
    if !output.status.success() {
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        let language_load_failure = combined.contains("Failed loading language")
            || combined.contains("Error opening data file")
            || combined.contains("specified language");
        return Err(TesseractFailure {
            message: tool_failure("tesseract", &output),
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

/// `(width, height)` from a PNG file's IHDR chunk; `None` otherwise.
#[cfg(not(target_os = "android"))]
fn png_size(path: &Path) -> Option<(f64, f64)> {
    let mut header = [0u8; 24];
    File::open(path).ok()?.read_exact(&mut header).ok()?;
    if header[..8] != [137, 80, 78, 71, 13, 10, 26, 10] || &header[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(header[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(header[20..24].try_into().ok()?);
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
    if base.is_empty() {
        "en".to_string()
    } else {
        base.to_string()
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
            candidates.push(dir.join("ocr-runtime").join(name));
        }
    }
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

/// Run the PaddleOCR runner over `input` (`max_pages` 0 = all pages, the
/// runner's convention) and return the joined page texts, possibly empty.
/// Tries `--device auto` first and retries on the CPU like production does
/// (without production's job deadlines/cancellation).
#[cfg(not(target_os = "android"))]
fn run_paddle_runner(
    runner: &Path,
    input: &Path,
    max_pages: u64,
    lang: &str,
) -> Result<Vec<PdfOcrPage>, String> {
    let tmp = make_temp_dir("paddleocr")?;
    let result = run_paddle_runner_inner(runner, input, max_pages, lang, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

#[cfg(not(target_os = "android"))]
fn run_paddle_runner_inner(
    runner: &Path,
    input: &Path,
    max_pages: u64,
    lang: &str,
    tmp: &Path,
) -> Result<Vec<PdfOcrPage>, String> {
    let pages_dir = tmp.join("pages");
    std::fs::create_dir_all(&pages_dir).map_err(|e| e.to_string())?;
    let json_path = tmp.join("ocr.json");
    let runner_lang = paddle_runner_lang(&ocr_lang_base(lang));
    let models_dir = paddle_models_dir(runner);

    let mut accelerated_error = None;
    for device in ["auto", "cpu"] {
        if device == "cpu" {
            // Clear the failed accelerated attempt's partial output, like
            // production's `reset_attempt_output`.
            let _ = std::fs::remove_file(&json_path);
            let _ = std::fs::remove_dir_all(&pages_dir);
            std::fs::create_dir_all(&pages_dir).map_err(|e| e.to_string())?;
        }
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
            .arg("--device")
            .arg(device)
            .stdin(Stdio::null());
        if let Some(models_dir) = &models_dir {
            command.arg("--models-dir").arg(models_dir);
        }
        if let Some(parent) = runner.parent() {
            command.current_dir(parent);
        }
        no_window(&mut command);
        let output = match command.output() {
            Ok(output) => output,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("PaddleOCR runner not found: {}", runner.display()));
            }
            Err(e) => return Err(format!("Could not start PaddleOCR runner: {e}")),
        };
        if !output.status.success() {
            let error = format!(
                "PaddleOCR runner failed (device {device}): {}",
                tool_failure("runner", &output)
            );
            if device == "auto" {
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
        return paddle_runner_pages(&json_path);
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
            image_name: page
                .get("imageName")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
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
        return text.to_string();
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
        return words.join(" ");
    }
    page.get("lines")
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
        .join("\n")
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
    let tmp = make_temp_dir("mobi")?;
    let result = mobi_text_inner(path, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    result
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
    candidates
}

#[cfg(not(target_os = "android"))]
fn mobi_text_inner(path: &Path, tmp: &Path) -> Result<(String, Option<String>, String), String> {
    let target = tmp.join("converted.epub");
    for bin in ebook_convert_candidates() {
        let mut command = Command::new(&bin);
        command.arg(path).arg(&target).stdin(Stdio::null());
        no_window(&mut command);
        let output = match command.output() {
            Ok(output) => output,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Could not start ebook-convert: {e}")),
        };
        if !output.status.success() {
            return Err(tool_failure("ebook-convert", &output));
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
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    let text = parse_subtitle_text(&raw);
    if text.is_empty() {
        return Err("No readable text found in subtitle file".to_string());
    }
    Ok(text)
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
// YouTube captions (desktop only, via yt-dlp)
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
}

/// Video details + caption tracks for the track-picker dialog.
#[derive(Debug, Clone, Default)]
pub struct YtVideoInfo {
    pub title: String,
    pub author: String,
    pub thumbnail_url: String,
    pub tracks: Vec<YtTrack>,
}

#[cfg(not(target_os = "android"))]
fn yt_dlp_bin() -> std::ffi::OsString {
    std::env::var_os("WORDHUNTER_YTDLP")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "yt-dlp".into())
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
    use std::io::Read as _;
    let mut command = Command::new(bin);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("yt-dlp not found — install yt-dlp or set WORDHUNTER_YTDLP".to_string());
        }
        Err(e) => return Err(format!("Could not start yt-dlp: {e}")),
    };
    let mut out_pipe = child.stdout.take().expect("stdout piped");
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out_pipe.read_to_end(&mut buf);
        buf
    });
    let mut err_pipe = child.stderr.take().expect("stderr piped");
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = err_pipe.read_to_end(&mut buf);
        buf
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(budget_secs);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(format!(
                        "yt-dlp timed out after {budget_secs} seconds — check the URL and your connection."
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => return Err(format!("yt-dlp failed to run: {e}")),
        }
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok((stdout, stderr, status.code().unwrap_or(-1)))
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
            })
        })
        .collect();
    tracks.sort_by(|a, b| a.language.cmp(&b.language));
    tracks.dedup_by(|a, b| a.language == b.language);
    tracks
}

/// List the caption tracks for a YouTube URL via `yt-dlp -J` (60s budget,
/// production `LIST_BUDGET`): manual tracks first, then automatic ones.
/// Production additionally scrapes the watch page first; the native build
/// relies on yt-dlp alone.
#[cfg(not(target_os = "android"))]
pub fn youtube_video_tracks(url: &str) -> Result<YtVideoInfo, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Paste a YouTube URL first.".to_string());
    }
    let bin = yt_dlp_bin();
    let args: Vec<String> = [
        "-J",
        "--skip-download",
        "--no-playlist",
        "--no-warnings",
        url,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (stdout, stderr, code) = run_ytdlp(&bin, &args, 60)?;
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
        match yt_video_id(url) {
            Some(id) => format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"),
            None => String::new(),
        }
    } else {
        thumbnail
    };
    let mut tracks = yt_group(&json, "subtitles", false);
    tracks.extend(yt_group(&json, "automatic_captions", true));
    Ok(YtVideoInfo {
        title: if title.is_empty() {
            "YouTube video".to_string()
        } else {
            title
        },
        author: clean("uploader"),
        thumbnail_url,
        tracks,
    })
}

/// Download one chosen caption track's text via yt-dlp (110s budget,
/// production `download_caption_text_with_ytdlp` flags): exact language
/// code from `--sub-langs`, `--write-auto-subs` for ASR tracks.
#[cfg(not(target_os = "android"))]
pub fn youtube_captions_for_track(url: &str, track: &YtTrack) -> Result<String, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Paste a YouTube URL first.".to_string());
    }
    let bin = yt_dlp_bin();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!("wordhunter-yt-{}-{stamp}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let template = tmp.join("cap.%(ext)s");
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
        url.to_string(),
    ]
    .to_vec();
    let result = run_ytdlp(&bin, &args, 110)
        .and_then(|(_stdout, stderr, code)| {
            if code != 0 {
                Err(ytdlp_error_message(&stderr, code))
            } else {
                Ok(())
            }
        })
        .and_then(|()| {
            let mut vtt_files: Vec<std::path::PathBuf> = std::fs::read_dir(&tmp)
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
            let text = subtitle_text(&vtt_path)?;
            if text.trim().is_empty() {
                return Err("no captions found".to_string());
            }
            Ok(text)
        });
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// YouTube captions need a yt-dlp subprocess, which the Android build has
/// no way to provide.
#[cfg(target_os = "android")]
pub fn youtube_video_tracks(_url: &str) -> Result<YtVideoInfo, String> {
    Err("YouTube captions are desktop-only in this build.".to_string())
}

/// YouTube captions need a yt-dlp subprocess, which the Android build has
/// no way to provide.
#[cfg(target_os = "android")]
pub fn youtube_captions_for_track(_url: &str, _track: &YtTrack) -> Result<String, String> {
    Err("YouTube captions are desktop-only in this build.".to_string())
}

// ---------------------------------------------------------------------------
// WordHunterWoW SavedVariables (.lua) vocabulary import
// ---------------------------------------------------------------------------

/// Production cap (`wow-addon-import.ts`): larger files are rejected before
/// parsing.
pub const MAX_WOW_IMPORT_BYTES: usize = 8 * 1024 * 1024;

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
