//! Discover view: Wikipedia & Wikinews search via MediaWiki API, plus custom
//! web article, plain-text, and RSS/Atom feed URL import and saved sources.
//!
//! Wikipedia is the default source and auto-loads articles on open unless
//! `offline_only` is enabled. Network work runs on background `std::thread`
//! workers and hands results back via `mpsc` channels polled each frame.

use crate::app::{tokens_for, View, WordHunterApp};
use crate::model::{now_iso, TextDoc};
use crate::store::CustomDiscoverSource;
use eframe::egui;
use regex::Regex;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Read;
use std::net::IpAddr;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// Upper bound for a downloaded MediaWiki article's plain text.
const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_WIKI_INLINE_IMAGES: usize = 16;
const MAX_WIKI_IMAGE_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound for a fetched custom HTML/XML/plain-text URL response.
const MAX_CUSTOM_BYTES: usize = 4 * 1024 * 1024;
/// Maximum RSS/Atom items shown per feed fetch.
const MAX_FEED_ITEMS: usize = 30;
/// MediaWiki `gsrlimit`/`grclimit`/`grnlimit`.
const MEDIAWIKI_PAGE_SIZE: usize = 10;
const MEDIAWIKI_ALLOWED_HOSTS: &[&str] = &["wikipedia.org", "wikinews.org", "wikimedia.org"];

/// Supported MediaWiki sources in Discover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum MediaWikiSource {
    #[default]
    Wikipedia,
    Wikinews,
}

impl MediaWikiSource {
    fn as_str(self) -> &'static str {
        match self {
            MediaWikiSource::Wikipedia => "wikipedia",
            MediaWikiSource::Wikinews => "wikinews",
        }
    }
}

/// Active source selected in the Discover source dropdown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum ActiveSource {
    #[default]
    Wikipedia,
    Wikinews,
    YouTube,
    CustomUrl,
    SavedCustom(String),
}

impl ActiveSource {
    fn mediawiki(&self) -> Option<MediaWikiSource> {
        match self {
            ActiveSource::Wikipedia => Some(MediaWikiSource::Wikipedia),
            ActiveSource::Wikinews => Some(MediaWikiSource::Wikinews),
            ActiveSource::YouTube | ActiveSource::CustomUrl | ActiveSource::SavedCustom(_) => None,
        }
    }
}

/// MediaWiki sort options (Wikipedia always uses `Relevance`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DiscoverSort {
    #[default]
    Relevance,
    Newest,
    Oldest,
}

impl DiscoverSort {
    const ALL: [DiscoverSort; 3] = [
        DiscoverSort::Relevance,
        DiscoverSort::Newest,
        DiscoverSort::Oldest,
    ];

    fn as_api_str(self) -> &'static str {
        match self {
            DiscoverSort::Relevance => "relevance",
            DiscoverSort::Newest => "newest",
            DiscoverSort::Oldest => "oldest",
        }
    }

    fn label(self, app: &WordHunterApp) -> String {
        match self {
            DiscoverSort::Relevance => tr(app, "discover.sortRelevance", "Relevance"),
            DiscoverSort::Newest => tr(app, "discover.sortNewest", "Newest"),
            DiscoverSort::Oldest => tr(app, "discover.sortOldest", "Oldest"),
        }
    }
}

/// One Wikipedia/Wikinews search result.
#[derive(Debug, Clone)]
struct MediaWikiBook {
    id: String,
    mw_id: String,
    api_lang: String,
    title: String,
    source: MediaWikiSource,
    summary: String,
    cover_url: String,
}

/// One inline image downloaded alongside a Wikipedia/Wikinews article,
/// persisted into `<data_dir>/books/<id>/images/<name>` on import.
#[derive(Debug, Clone)]
struct DownloadedBookImage {
    name: String,
    bytes: Vec<u8>,
}

/// One fetched web page or RSS/Atom feed item.
#[derive(Debug, Clone)]
struct WebArticleItem {
    id: String,
    title: String,
    url: String,
    source_label: String,
    summary: String,
    cover_url: String,
    /// Pre-extracted full article text (present for direct single-page fetches).
    full_text: Option<String>,
    /// Fallback text from RSS/Atom description/content if fetching the page fails.
    fallback_content: String,
    word_count: usize,
    is_feed_item: bool,
    is_youtube: bool,
    video_id: String,
    duration_secs: Option<u64>,
    cues: Vec<crate::import_formats::SubtitleCue>,
    images: Vec<DownloadedBookImage>,
}

#[derive(Deserialize)]
struct MediaWikiQuery {
    #[serde(default)]
    pages: Option<BTreeMap<String, MediaWikiRawPage>>,
}

#[derive(Deserialize)]
struct MediaWikiResponse {
    #[serde(default)]
    query: Option<MediaWikiQuery>,
    #[serde(default, rename = "continue")]
    cont: Option<MediaWikiContinue>,
}

#[derive(Deserialize)]
struct MediaWikiContinue {
    #[serde(default)]
    grccontinue: Option<String>,
    #[serde(default)]
    gsroffset: Option<u32>,
}

#[derive(Deserialize)]
struct MediaWikiRawPage {
    #[serde(default)]
    pageid: Option<serde_json::Value>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    extract: Option<String>,
    #[serde(default)]
    index: Option<i64>,
    #[serde(default)]
    thumbnail: Option<MediaWikiThumbnail>,
}

#[derive(Deserialize)]
struct MediaWikiThumbnail {
    #[serde(default)]
    source: Option<String>,
}

struct SearchOutcome {
    results: Vec<MediaWikiBook>,
    page: u32,
    has_more: bool,
    continue_token: Option<String>,
}

struct CustomFetchOutcome {
    is_feed: bool,
    source_label: String,
    discovered_feed_url: Option<String>,
    items: Vec<WebArticleItem>,
}

enum DownloadPayload {
    MediaWiki {
        book: MediaWikiBook,
        content: String,
        images: Vec<DownloadedBookImage>,
    },
    Web {
        item: WebArticleItem,
        content: String,
        images: Vec<DownloadedBookImage>,
    },
}

struct DownloadOutcome {
    payload: DownloadPayload,
    learning_language: String,
}

#[derive(Clone)]
enum BulkDownload {
    MediaWiki {
        book: MediaWikiBook,
        learning_language: String,
    },
    Web {
        item: WebArticleItem,
        learning_language: String,
    },
}

#[derive(Default)]
struct DiscoverState {
    query: String,
    active_source: ActiveSource,
    sort: DiscoverSort,
    // MediaWiki search state
    results: Arc<Vec<MediaWikiBook>>,
    results_source: Option<MediaWikiSource>,
    searched: bool,
    status: String,
    page: u32,
    has_more: bool,
    continue_token: Option<String>,
    pending_append: bool,
    pending_search: Option<Receiver<Result<SearchOutcome, String>>>,
    last_lang: String,
    error_message: String,
    last_failed_append: bool,
    retry_requested: bool,
    // Custom URL / RSS / saved source state
    youtube_query: String,
    custom_url: String,
    custom_name: String,
    custom_filter: String,
    custom_results: Arc<Vec<WebArticleItem>>,
    custom_loaded_for: Option<ActiveSource>,
    custom_is_feed: bool,
    custom_feed_url: Option<String>,
    custom_source_label: String,
    custom_searched: bool,
    custom_error: String,
    pending_custom_fetch: Option<Receiver<Result<CustomFetchOutcome, String>>>,
    confirm_remove_source_id: Option<String>,
    // Shared download & bulk queue
    pending_download: Option<Receiver<Result<DownloadOutcome, String>>>,
    downloading_id: Option<String>,
    selected: HashSet<String>,
    bulk_queue: VecDeque<BulkDownload>,
    bulk_total: usize,
    bulk_added: usize,
    bulk_failed: usize,
    bulk_failed_pending: bool,
    confirm_remove_id: Option<String>,
    card_heights: HashMap<String, f32>,
    card_heights_sig: (i32, bool),
}

fn reset_paging(st: &mut DiscoverState) {
    st.page = 1;
    st.has_more = false;
    st.continue_token = None;
    st.pending_append = false;
}

static STATE: OnceLock<Mutex<DiscoverState>> = OnceLock::new();

fn state_lock() -> MutexGuard<'static, DiscoverState> {
    STATE
        .get_or_init(|| Mutex::new(DiscoverState::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let s = app.t(key);
    if s == key {
        fallback.to_string()
    } else {
        s
    }
}

fn tr_fmt(app: &WordHunterApp, key: &str, fallback: &str, pairs: &[(&str, &str)]) -> String {
    let mut s = tr(app, key, fallback);
    for (k, v) in pairs {
        s = s.replace(&format!("{{{k}}}"), v);
    }
    s
}

fn is_pl(app: &WordHunterApp) -> bool {
    app.data.prefs.locale.to_ascii_lowercase().starts_with("pl")
}

fn tr_confirm(app: &WordHunterApp) -> String {
    if is_pl(app) {
        "Potwierdź".to_string()
    } else {
        "Confirm".to_string()
    }
}

fn tr_cancel(app: &WordHunterApp) -> String {
    if is_pl(app) {
        "Anuluj".to_string()
    } else {
        "Cancel".to_string()
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn clean_catalog_title(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim().trim_end_matches(';').trim().to_string()
}

fn discover_language(app: &WordHunterApp) -> String {
    crate::model::effective_learning_language(&app.data.prefs)
        .split('-')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase()
}

fn mediawiki_domain(source: MediaWikiSource) -> &'static str {
    match source {
        MediaWikiSource::Wikinews => "wikinews.org",
        MediaWikiSource::Wikipedia => "wikipedia.org",
    }
}

fn mediawiki_lang(lang: &str) -> String {
    if lang.is_empty() {
        "en".to_string()
    } else {
        lang.to_string()
    }
}

fn mediawiki_edition_exists(source: MediaWikiSource, lang: &str) -> bool {
    match source {
        MediaWikiSource::Wikipedia => lang != "grc",
        MediaWikiSource::Wikinews => lang != "la" && lang != "grc",
    }
}

fn mediawiki_source_name(app: &WordHunterApp, source: MediaWikiSource) -> String {
    match source {
        MediaWikiSource::Wikipedia => tr(app, "discover.sourceWikipedia", "Wikipedia"),
        MediaWikiSource::Wikinews => tr(app, "discover.sourceWikinews", "Wikinews"),
    }
}

fn sanitize_id_part(input: &str, lower: bool, keep_upper: bool) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for ch in input.chars() {
        let c = if lower { ch.to_ascii_lowercase() } else { ch };
        let valid = c.is_ascii_lowercase()
            || c.is_ascii_digit()
            || c == '-'
            || (keep_upper && c.is_ascii_uppercase());
        if valid {
            in_run = false;
            out.push(c);
        } else if !in_run {
            in_run = true;
            out.push('-');
        }
    }
    out
}

fn mediawiki_book_id(
    source: MediaWikiSource,
    api_lang: &str,
    page_id: &str,
    profile_id: &str,
) -> String {
    let lang_src = if api_lang.is_empty() { "en" } else { api_lang };
    let language = sanitize_id_part(lang_src, true, false);
    let id = sanitize_id_part(page_id, false, true);
    let profile = sanitize_id_part(profile_id, true, false);
    let profile_namespace = if profile.is_empty() {
        String::new()
    } else {
        format!("{profile}-")
    };
    format!("mw-{profile_namespace}{}-{language}-{id}", source.as_str())
}

fn short_hash_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

fn web_article_book_id(url: &str, profile_id: &str) -> String {
    let profile = sanitize_id_part(profile_id, true, false);
    let h = short_hash_hex(url.trim());
    if profile.is_empty() {
        format!("web-{h}")
    } else {
        format!("web-{profile}-{h}")
    }
}

fn custom_source_id(url: &str) -> String {
    format!("src-{}", short_hash_hex(url.trim()))
}

fn host_display_label(url: &str) -> String {
    let Some((host, _)) = extract_host_and_port(url) else {
        return "Web".to_string();
    };
    host.strip_prefix("www.").unwrap_or(&host).to_string()
}

fn mediawiki_search_url(
    source: MediaWikiSource,
    api_lang: &str,
    query: &str,
    page: u32,
    sort: &str,
    continue_token: Option<&str>,
) -> String {
    let base = format!("https://{api_lang}.{}/w/api.php", mediawiki_domain(source));
    let query = query.trim();
    if !query.is_empty() {
        let sort_param = match sort {
            "newest" => "&gsrsort=create_timestamp_desc",
            "oldest" => "&gsrsort=create_timestamp_asc",
            _ => "",
        };
        let offset = page.saturating_sub(1) * MEDIAWIKI_PAGE_SIZE as u32;
        format!(
            "{base}?action=query&generator=search&gsrsearch={}&gsroffset={offset}&gsrlimit={MEDIAWIKI_PAGE_SIZE}{sort_param}&prop=pageimages|extracts&exintro=1&explaintext=1&exlimit=max&exchars=260&pilimit=max&pithumbsize=300&utf8=&format=json&origin=*",
            percent_encode(query)
        )
    } else if sort == "newest" {
        let current_continue = if page == 1 { None } else { continue_token };
        let continue_param = match current_continue {
            Some(token) if !token.is_empty() => {
                format!("&grccontinue={}", percent_encode(token))
            }
            _ => String::new(),
        };
        format!(
            "{base}?action=query&generator=recentchanges&grctype=new|edit&grctoponly=1&grcnamespace=0&grclimit={MEDIAWIKI_PAGE_SIZE}{continue_param}&prop=pageimages|extracts&exintro=1&explaintext=1&exlimit=max&exchars=260&pilimit=max&pithumbsize=300&format=json&origin=*"
        )
    } else {
        format!(
            "{base}?action=query&generator=random&grnnamespace=0&grnlimit={MEDIAWIKI_PAGE_SIZE}&prop=pageimages|extracts&exintro=1&explaintext=1&exlimit=max&exchars=260&pilimit=max&pithumbsize=300&format=json&origin=*"
        )
    }
}

fn mediawiki_article_text_url(source: MediaWikiSource, api_lang: &str, page_id: &str) -> String {
    let lang = if api_lang.is_empty() { "en" } else { api_lang };
    format!(
        "https://{lang}.{}/w/api.php?action=query&prop=extracts&explaintext=1&exsectionformat=plain&pageids={}&format=json&origin=*",
        mediawiki_domain(source),
        percent_encode(page_id)
    )
}

fn mediawiki_parse_html_url_by_pageid(
    source: MediaWikiSource,
    api_lang: &str,
    page_id: &str,
) -> String {
    let lang = if api_lang.is_empty() { "en" } else { api_lang };
    format!(
        "https://{lang}.{}/w/api.php?action=parse&pageid={}&prop=text&disableeditsection=1&disabletoc=1&formatversion=2&format=json&origin=*",
        mediawiki_domain(source),
        percent_encode(page_id)
    )
}

fn mediawiki_parse_html_url_by_title(
    source: MediaWikiSource,
    api_lang: &str,
    title: &str,
) -> String {
    let lang = if api_lang.is_empty() { "en" } else { api_lang };
    format!(
        "https://{lang}.{}/w/api.php?action=parse&page={}&redirects=1&prop=text&disableeditsection=1&disabletoc=1&formatversion=2&format=json&origin=*",
        mediawiki_domain(source),
        percent_encode(title)
    )
}

/// Extract an HTML attribute value (quoted or unquoted) from inside an opening tag.
fn wiki_attr_value(tag_inside: &str, attr_name: &str) -> Option<String> {
    let bytes = tag_inside.as_bytes();
    let lower = tag_inside.to_ascii_lowercase();
    let needle = attr_name.to_ascii_lowercase();
    let mut pos = 0usize;
    while pos < lower.len() {
        let Some(found) = lower[pos..].find(&needle) else {
            return None;
        };
        let start = pos + found;
        let before_ok = start == 0
            || bytes[start - 1].is_ascii_whitespace()
            || matches!(bytes[start - 1], b'/' | b'<');
        let mut after = start + needle.len();
        while after < bytes.len() && bytes[after].is_ascii_whitespace() {
            after += 1;
        }
        if !before_ok || after >= bytes.len() || bytes[after] != b'=' {
            pos = start + needle.len();
            continue;
        }
        after += 1;
        while after < bytes.len() && bytes[after].is_ascii_whitespace() {
            after += 1;
        }
        if after >= bytes.len() {
            return None;
        }
        let raw = if bytes[after] == b'"' || bytes[after] == b'\'' {
            let quote = bytes[after];
            let val_start = after + 1;
            let val_end = tag_inside[val_start..]
                .find(quote as char)
                .map(|rel| val_start + rel)
                .unwrap_or(tag_inside.len());
            &tag_inside[val_start..val_end]
        } else {
            let val_start = after;
            let val_end = tag_inside[val_start..]
                .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
                .map(|rel| val_start + rel)
                .unwrap_or(tag_inside.len());
            &tag_inside[val_start..val_end]
        };
        return Some(crate::import_formats::decode_entities(raw).trim().to_string());
    }
    None
}

fn wiki_class_has_any(tag_inside: &str, needles: &[&str]) -> bool {
    let Some(cls) = wiki_attr_value(tag_inside, "class") else {
        return false;
    };
    let lower = cls.to_ascii_lowercase();
    lower.split_whitespace().any(|tok| {
        needles
            .iter()
            .any(|n| tok == *n || (n.ends_with('-') && tok.starts_with(n)))
    })
}

/// Find the end byte offset (exclusive of closing `</tag>`) of a balanced HTML
/// element starting at `open_start` (which points at `<tag...>`).
fn wiki_find_balanced_element<'a>(
    html: &'a str,
    open_start: usize,
    tag_name: &str,
) -> Option<(usize, &'a str)> {
    let bytes = html.as_bytes();
    let open_end = html[open_start..].find('>')? + open_start;
    if bytes.get(open_end.saturating_sub(1)) == Some(&b'/') {
        return Some((open_end + 1, &html[open_start..=open_end]));
    }
    let mut depth = 1usize;
    let mut i = open_end + 1;
    while i < bytes.len() {
        let Some(rel_lt) = html[i..].find('<') else {
            break;
        };
        let lt = i + rel_lt;
        let Some(rel_gt) = html[lt + 1..].find('>') else {
            break;
        };
        let gt = lt + 1 + rel_gt;
        let inside = html[lt + 1..gt].trim();
        if !inside.starts_with('!') && !inside.starts_with('?') {
            let closing = inside.starts_with('/');
            let name: String = inside
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == ':' || *c == '-' || *c == '_')
                .collect::<String>()
                .to_ascii_lowercase();
            let self_closing = inside.ends_with('/') || is_html_void_tag(&name);
            if name == tag_name {
                if closing {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some((gt + 1, &html[open_start..=gt]));
                    }
                } else if !self_closing {
                    depth += 1;
                }
            }
        }
        i = gt + 1;
    }
    None
}

fn wiki_normalize_img_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let url = if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else if trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        return None;
    };
    if !url_host_allowed(&url, MEDIAWIKI_ALLOWED_HOSTS) {
        return None;
    }
    Some(url)
}

fn wiki_img_url_is_ui_icon(url: &str) -> bool {
    let path_only = url.split(['?', '#']).next().unwrap_or(url);
    let lower = path_only.to_ascii_lowercase();
    const SKIP_SUBSTRS: &[&str] = &[
        "commons-logo",
        "wikisource-logo",
        "wikinews-logo",
        "wiktionary-logo",
        "wikimedia-logo",
        "wikidata-logo",
        "wikibooks-logo",
        "wikiquote-logo",
        "wikiversity-logo",
        "wikivoyage-logo",
        "ambox_",
        "red_pog",
        "blue_pog",
        "green_pog",
        "yellow_pog",
        "edit-clear",
        "question_book",
        "crystal_clear_",
        "disambig",
        "padlock",
        "loudspeaker",
        "speaker_icon",
        "nuvola_",
        "gnome-",
        "oojs_ui_icon",
        "semi-protection",
        "merge-arrows",
        "split-arrows",
        "text_document_with_shapes",
        "folder_hexagonal",
        "symbol_support",
        "symbol_question",
        "lock-green",
        "lock-gray",
    ];
    SKIP_SUBSTRS.iter().any(|s| lower.contains(s))
}

fn wiki_thumb_pixel_width(url: &str) -> Option<u32> {
    let path_only = url.split(['?', '#']).next().unwrap_or(url);
    let file = path_only.rsplit('/').next()?;
    let (prefix, _) = file.split_once("px-")?;
    let digits: String = prefix
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse::<u32>().ok()
}

fn pick_best_wiki_img_url(img_inside: &str) -> Option<String> {
    let w = wiki_attr_value(img_inside, "width")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let h = wiki_attr_value(img_inside, "height")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    if (w > 0 && w < 80) || (h > 0 && h < 60) {
        return None;
    }
    let src_url = wiki_attr_value(img_inside, "src").and_then(|s| wiki_normalize_img_url(&s));
    let mut best = src_url.clone();
    let mut best_px = src_url.as_deref().and_then(wiki_thumb_pixel_width).unwrap_or(w);

    if let Some(srcset) = wiki_attr_value(img_inside, "srcset") {
        for candidate in srcset.split(',') {
            let url_part = candidate.trim().split_whitespace().next().unwrap_or("");
            if let Some(norm) = wiki_normalize_img_url(url_part) {
                let px = wiki_thumb_pixel_width(&norm).unwrap_or(0);
                // Prefer crisp 400..=960px thumbs over small 220px ones.
                if px > best_px && px <= 960 {
                    best_px = px;
                    best = Some(norm);
                }
            }
        }
    }
    let url = best?;
    if wiki_img_url_is_ui_icon(&url) {
        return None;
    }
    Some(url)
}

fn wiki_is_filename_like(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    if !lower.contains(' ')
        && (lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".png")
            || lower.ends_with(".svg")
            || lower.ends_with(".webp")
            || lower.ends_with(".gif"))
    {
        return true;
    }
    false
}

fn wiki_strip_inline_noise_to_text(html_fragment: &str) -> String {
    let mut cleaned = String::with_capacity(html_fragment.len());
    let bytes = html_fragment.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let Some(rel_gt) = html_fragment[i + 1..].find('>') else {
                break;
            };
            let gt = i + 1 + rel_gt;
            let inside = html_fragment[i + 1..gt].trim();
            if inside.starts_with('!') || inside.starts_with('?') {
                i = gt + 1;
                continue;
            }
            let closing = inside.starts_with('/');
            let name: String = inside
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == ':' || *c == '-' || *c == '_')
                .collect::<String>()
                .to_ascii_lowercase();
            let skip_el = !closing
                && (matches!(name.as_str(), "script" | "style" | "noscript")
                    || (name == "sup" && wiki_class_has_any(inside, &["reference", "noprint"]))
                    || (name == "div" && wiki_class_has_any(inside, &["magnify", "noprint"]))
                    || (name == "span"
                        && wiki_class_has_any(inside, &["mw-editsection", "noprint"])));
            if skip_el {
                if let Some((end_pos, _)) = wiki_find_balanced_element(html_fragment, i, &name) {
                    i = end_pos;
                    continue;
                }
            }
            if matches!(name.as_str(), "br" | "p" | "div" | "li") {
                cleaned.push(' ');
            }
            i = gt + 1;
            continue;
        }
        if let Some(ch) = html_fragment[i..].chars().next() {
            cleaned.push(ch);
            i += ch.len_utf8();
        } else {
            i += 1;
        }
    }
    let decoded = crate::import_formats::decode_entities(&cleaned);
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn wiki_extract_first_img_and_alt(block_html: &str) -> Option<(String, String)> {
    let bytes = block_html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel_lt) = block_html[i..].find('<') else {
            break;
        };
        let lt = i + rel_lt;
        let Some(rel_gt) = block_html[lt + 1..].find('>') else {
            break;
        };
        let gt = lt + 1 + rel_gt;
        let inside = block_html[lt + 1..gt].trim();
        let lower_head: String = inside
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        if lower_head == "img" {
            if let Some(url) = pick_best_wiki_img_url(inside) {
                let alt = wiki_attr_value(inside, "alt").unwrap_or_default();
                let alt = if wiki_is_filename_like(&alt) {
                    String::new()
                } else {
                    alt.split_whitespace().collect::<Vec<_>>().join(" ")
                };
                return Some((url, alt));
            }
        }
        i = gt + 1;
    }
    None
}

fn wiki_extract_caption_from_block(block_html: &str) -> String {
    let bytes = block_html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel_lt) = block_html[i..].find('<') else {
            break;
        };
        let lt = i + rel_lt;
        let Some(rel_gt) = block_html[lt + 1..].find('>') else {
            break;
        };
        let gt = lt + 1 + rel_gt;
        let inside = block_html[lt + 1..gt].trim();
        if !inside.starts_with('/') && !inside.starts_with('!') {
            let name: String = inside
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect::<String>()
                .to_ascii_lowercase();
            let is_caption = name == "figcaption"
                || (name == "div"
                    && wiki_class_has_any(
                        inside,
                        &["thumbcaption", "gallerytext", "infobox-caption"],
                    ));
            if is_caption {
                if let Some((_, elem)) = wiki_find_balanced_element(block_html, lt, &name) {
                    let cap = wiki_strip_inline_noise_to_text(elem);
                    if !cap.is_empty() {
                        return cap;
                    }
                }
            }
        }
        i = gt + 1;
    }
    String::new()
}

fn wiki_extract_figure_image(block_html: &str) -> Option<(String, String)> {
    let (url, alt) = wiki_extract_first_img_and_alt(block_html)?;
    let caption = wiki_extract_caption_from_block(block_html);
    let final_caption = if !caption.is_empty() { caption } else { alt };
    Some((url, final_caption))
}

/// Extract the lead photo and its caption from a Wikipedia infobox `<table>`.
fn wiki_extract_infobox_lead_image(table_html: &str) -> Option<(String, String)> {
    let mut rows: Vec<&str> = Vec::new();
    let bytes = table_html.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel_lt) = table_html[i..].find('<') else {
            break;
        };
        let lt = i + rel_lt;
        let Some(rel_gt) = table_html[lt + 1..].find('>') else {
            break;
        };
        let gt = lt + 1 + rel_gt;
        let inside = table_html[lt + 1..gt].trim();
        if !inside.starts_with('/') && !inside.starts_with('!') {
            let name: String = inside
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();
            if name == "tr" {
                if let Some((end_pos, row_html)) = wiki_find_balanced_element(table_html, lt, "tr")
                {
                    rows.push(row_html);
                    i = end_pos;
                    continue;
                }
            }
        }
        i = gt + 1;
    }

    for (row_idx, row_html) in rows.iter().enumerate() {
        let lower_row = row_html.to_ascii_lowercase();
        if lower_row.contains("positionskarte") || lower_row.contains("location_map") {
            continue;
        }
        if let Some((url, alt)) = wiki_extract_first_img_and_alt(row_html) {
            let mut caption = wiki_extract_caption_from_block(row_html);
            if caption.is_empty() {
                let same_row_text = wiki_strip_inline_noise_to_text(row_html);
                if (3..=240).contains(&same_row_text.chars().count()) {
                    caption = same_row_text;
                }
            }
            if caption.is_empty() {
                if let Some(next_row) = rows.get(row_idx + 1) {
                    let nl = next_row.to_ascii_lowercase();
                    if !nl.contains("<th") && !nl.contains("<img") && !nl.contains("<table") {
                        let next_text = wiki_strip_inline_noise_to_text(next_row);
                        if (3..=240).contains(&next_text.chars().count()) {
                            caption = next_text;
                        }
                    }
                }
            }
            if caption.is_empty() {
                caption = alt;
            }
            return Some((url, caption));
        }
    }
    None
}

fn wiki_canonical_img_key(url: &str) -> String {
    url.split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase()
}

/// Parse MediaWiki `action=parse` HTML into clean readable paragraphs with
/// inline `\u{E001}WIKIIMG:<idx>\u{E002}` placeholders at the exact locations
/// of article figures, thumbnails, galleries, and the infobox lead photo.
fn parse_wikipedia_html_with_images(raw_html: &str) -> (String, Vec<(String, String)>) {
    let html = strip_html_comments(raw_html);
    let mut planned: Vec<(String, String)> = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    let mut out = String::with_capacity(html.len() / 2);

    let mut push_image = |url: String, caption: String, out_buf: &mut String| {
        if planned.len() >= MAX_WIKI_INLINE_IMAGES {
            return;
        }
        let key = wiki_canonical_img_key(&url);
        if !seen_urls.insert(key) {
            return;
        }
        let idx = planned.len();
        planned.push((url, caption));
        out_buf.push('\u{E000}');
        out_buf.push_str(&format!("\u{E001}WIKIIMG:{idx}\u{E002}"));
        out_buf.push('\u{E000}');
    };

    const SKIP_DIV_CLASSES: &[&str] = &[
        "reflist",
        "references",
        "mw-references-wrap",
        "navbox",
        "vertical-navbox",
        "sisterproject",
        "sistersitebox",
        "catlinks",
        "printfooter",
        "noprint",
        "hatnote",
        "shortdescription",
        "toc",
        "ambox",
        "mbox-",
        "dablink",
        "rellink",
        "portal",
        "authority-control",
        "normdaten",
        "metadata",
        "mw-empty-elt",
        "magnify",
        "sidebar",
        "infobox",
    ];

    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut infobox_captured = false;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let Some(rel_gt) = html[i + 1..].find('>') else {
                break;
            };
            let gt = i + 1 + rel_gt;
            let inside = html[i + 1..gt].trim();
            if inside.starts_with('!') || inside.starts_with('?') {
                i = gt + 1;
                continue;
            }
            let closing = inside.starts_with('/');
            let name: String = inside
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == ':' || *c == '-' || *c == '_')
                .collect::<String>()
                .to_ascii_lowercase();
            let self_closing = inside.ends_with('/') || is_html_void_tag(&name);

            if !closing && !self_closing {
                if matches!(
                    name.as_str(),
                    "script" | "style" | "noscript" | "svg" | "template" | "form" | "nav"
                ) {
                    if let Some((end_pos, _)) = wiki_find_balanced_element(&html, i, &name) {
                        i = end_pos;
                        continue;
                    }
                }
                if name == "table" {
                    if let Some((end_pos, table_html)) = wiki_find_balanced_element(&html, i, "table")
                    {
                        if !infobox_captured && wiki_class_has_any(inside, &["infobox"]) {
                            if let Some((url, caption)) = wiki_extract_infobox_lead_image(table_html)
                            {
                                infobox_captured = true;
                                push_image(url, caption, &mut out);
                            }
                        }
                        i = end_pos;
                        continue;
                    }
                }
                if name == "figure" {
                    if let Some((end_pos, fig_html)) = wiki_find_balanced_element(&html, i, "figure")
                    {
                        if let Some((url, caption)) = wiki_extract_figure_image(fig_html) {
                            push_image(url, caption, &mut out);
                        }
                        i = end_pos;
                        continue;
                    }
                }
                if name == "div" && wiki_class_has_any(inside, &["thumb"]) {
                    if let Some((end_pos, div_html)) = wiki_find_balanced_element(&html, i, "div") {
                        if let Some((url, caption)) = wiki_extract_figure_image(div_html) {
                            push_image(url, caption, &mut out);
                        }
                        i = end_pos;
                        continue;
                    }
                }
                if name == "li" && wiki_class_has_any(inside, &["gallerybox"]) {
                    if let Some((end_pos, li_html)) = wiki_find_balanced_element(&html, i, "li") {
                        if let Some((url, caption)) = wiki_extract_figure_image(li_html) {
                            push_image(url, caption, &mut out);
                        }
                        i = end_pos;
                        continue;
                    }
                }
                let is_clutter = (name == "div" && wiki_class_has_any(inside, SKIP_DIV_CLASSES))
                    || (name == "ol" && wiki_class_has_any(inside, &["references"]))
                    || (name == "ul" && wiki_class_has_any(inside, &["portal", "noprint"]))
                    || (name == "sup" && wiki_class_has_any(inside, &["reference", "noprint"]))
                    || (name == "span"
                        && (wiki_class_has_any(
                            inside,
                            &["mw-editsection", "geo", "coordinates", "noprint"],
                        ) || wiki_attr_value(inside, "id").as_deref() == Some("coordinates")));
                if is_clutter {
                    if let Some((end_pos, _)) = wiki_find_balanced_element(&html, i, &name) {
                        i = end_pos;
                        continue;
                    }
                }
                if matches!(name.as_str(), "h2" | "h3" | "h4") {
                    if let Some((end_pos, heading_html)) =
                        wiki_find_balanced_element(&html, i, &name)
                    {
                        let heading_text = wiki_strip_inline_noise_to_text(heading_html);
                        if !heading_text.is_empty() {
                            out.push('\u{E000}');
                            out.push_str(&heading_text);
                            out.push('\u{E000}');
                        }
                        i = end_pos;
                        continue;
                    }
                }
            }

            if is_html_block_tag(&name) {
                out.push('\u{E000}');
            } else if name == "br" {
                out.push(' ');
            }
            i = gt + 1;
            continue;
        }
        if let Some(ch) = html[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            i += 1;
        }
    }

    let decoded = crate::import_formats::decode_entities(&out);
    let mut blocks: Vec<String> = Vec::new();
    for raw_block in decoded.split('\u{E000}') {
        let trimmed = raw_block.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("\u{E001}WIKIIMG:") && trimmed.ends_with('\u{E002}') {
            blocks.push(trimmed.to_string());
            continue;
        }
        let norm = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
        if norm.is_empty() {
            continue;
        }
        if blocks.last().map(String::as_str) == Some(norm.as_str()) {
            continue;
        }
        blocks.push(norm);
    }
    (blocks.join("\n\n"), planned)
}

fn wiki_image_ext(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Jpeg => Some("jpg"),
        image::ImageFormat::Png => Some("png"),
        image::ImageFormat::WebP => Some("webp"),
        image::ImageFormat::Gif => Some("gif"),
        _ => None,
    }
}

fn download_wiki_images(
    raw_content: String,
    planned: Vec<(String, String)>,
) -> (String, Vec<DownloadedBookImage>) {
    if planned.is_empty() {
        return (raw_content, Vec::new());
    }
    let mut downloaded: Vec<DownloadedBookImage> = Vec::new();
    let mut replacements: Vec<(String, Option<String>)> = Vec::with_capacity(planned.len());

    for (idx, (url, caption)) in planned.into_iter().enumerate() {
        let token = format!("\u{E001}WIKIIMG:{idx}\u{E002}");
        let fetched = discover_http_get(&url, MEDIAWIKI_ALLOWED_HOSTS).ok().and_then(|resp| {
            let mut buf = Vec::new();
            resp.into_reader()
                .take((MAX_WIKI_IMAGE_BYTES + 1) as u64)
                .read_to_end(&mut buf)
                .ok()?;
            if buf.is_empty() || buf.len() > MAX_WIKI_IMAGE_BYTES {
                return None;
            }
            let ext = wiki_image_ext(&buf)?;
            Some((buf, ext))
        });
        if let Some((bytes, ext)) = fetched {
            let img_num = downloaded.len() + 1;
            let name = format!("wiki-img-{img_num:02}.{ext}");
            downloaded.push(DownloadedBookImage {
                name: name.clone(),
                bytes,
            });
            let clean_cap = caption.trim().replace('*', "·");
            let block = if clean_cap.is_empty() {
                format!("[IMG:{name}]")
            } else {
                format!("[IMG:{name}]\n\n*{clean_cap}*")
            };
            replacements.push((token, Some(block)));
        } else {
            replacements.push((token, None));
        }
    }

    let mut out_blocks: Vec<String> = Vec::new();
    for block in raw_content.split("\n\n") {
        let trimmed = block.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((_, rep)) = replacements.iter().find(|(tok, _)| tok == trimmed) {
            if let Some(img_block) = rep {
                out_blocks.push(img_block.clone());
            }
            continue;
        }
        out_blocks.push(trimmed.to_string());
    }
    (out_blocks.join("\n\n"), downloaded)
}

fn fetch_mediawiki_parsed_html(parse_url: &str) -> Option<(String, Vec<DownloadedBookImage>)> {
    let resp = discover_http_get(parse_url, MEDIAWIKI_ALLOWED_HOSTS).ok()?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take((MAX_TEXT_BYTES * 2) + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let body = String::from_utf8_lossy(&bytes);
    let data: serde_json::Value = serde_json::from_str(&body).ok()?;
    let html = data
        .get("parse")
        .and_then(|p| p.get("text"))
        .and_then(|v| v.as_str())?;
    let (raw_content, planned) = parse_wikipedia_html_with_images(html);
    let plain_chars: usize = raw_content
        .split("\n\n")
        .filter(|b| !b.starts_with("\u{E001}WIKIIMG:"))
        .map(|b| b.chars().count())
        .sum();
    if plain_chars < 40 {
        return None;
    }
    Some(download_wiki_images(raw_content, planned))
}

fn clean_extract_summary(extract: &str) -> String {
    let clean = extract.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return String::new();
    }
    if clean.chars().count() > 240 {
        let mut s: String = clean.chars().take(240).collect();
        s.push('…');
        s
    } else {
        clean
    }
}

fn draw_cover_tile(ui: &mut egui::Ui, cover_url: &str, show_covers: bool) {
    if !show_covers || cover_url.trim().is_empty() {
        return;
    }
    let (cover_rect, _) = ui.allocate_exact_size(egui::vec2(64.0, 84.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(cover_rect, egui::CornerRadius::same(6), egui::Color32::from_white_alpha(12));
    crate::views::flashcards::paint_cover_image(ui, cover_url, cover_rect);
    ui.add_space(12.0);
}

// --- URL validation & SSRF protection ---------------------------------------

fn extract_host_and_port(url: &str) -> Option<(String, String)> {
    let lower = url.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    if let Some(after_open) = authority.strip_prefix('[') {
        let (ipv6, tail) = after_open.split_once(']')?;
        if ipv6.is_empty() {
            return None;
        }
        let port = tail.strip_prefix(':').unwrap_or("").to_string();
        return Some((ipv6.to_string(), port));
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, p),
        None => (authority, ""),
    };
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), port.to_string()))
}

fn url_host_allowed(url: &str, allowed_suffixes: &[&str]) -> bool {
    let trimmed = url.trim();
    if trimmed.contains(['\\', '\r', '\n', '\0']) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("https://") {
        return false;
    }
    let Some((host, _)) = extract_host_and_port(trimmed) else {
        return false;
    };
    allowed_suffixes
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

fn normalize_custom_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter a URL first.".to_string());
    }
    if trimmed.contains(['\\', '\r', '\n', '\0', ' ', '\t']) {
        return Err("URL contains invalid characters.".to_string());
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let lower = candidate.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("Only http:// and https:// URLs are supported.".to_string());
    }
    custom_url_allowed(&candidate)?;
    Ok(candidate)
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            let cgnat = oct[0] == 100 && (64..=127).contains(&oct[1]);
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || cgnat
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            let unique_local = (seg0 & 0xfe00) == 0xfc00;
            let link_local = (seg0 & 0xffc0) == 0xfe80;
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || unique_local
                || link_local
        }
    }
}

fn custom_url_allowed(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.contains(['\\', '\r', '\n', '\0']) {
        return Err("URL contains invalid characters.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("Only http:// and https:// URLs are allowed.".to_string());
    }
    let Some((raw_host, _)) = extract_host_and_port(trimmed) else {
        return Err("Invalid URL host.".to_string());
    };
    let host = raw_host.trim_end_matches('.');
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return Err("Local and private network URLs are blocked.".to_string());
    }
    if host.parse::<u128>().is_ok() || host.starts_with("0x") {
        return Err("Numeric host literals are blocked.".to_string());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err("Private, loopback, and link-local addresses are blocked.".to_string());
        }
    }
    Ok(())
}

fn resolve_relative_url(base: &str, target: &str, force_https: bool) -> Option<String> {
    let loc = target.trim();
    if loc.is_empty() || loc.contains(['\\', '\r', '\n', '\0']) {
        return None;
    }
    let (base_scheme, rest) = base.split_once("://")?;
    let scheme = if force_https { "https" } else { base_scheme };
    if loc.starts_with("//") {
        return Some(format!("{scheme}:{loc}"));
    }
    let loc_lower = loc.to_ascii_lowercase();
    if loc_lower.starts_with("https://") {
        return Some(loc.to_string());
    }
    if loc_lower.starts_with("http://") {
        return if force_https {
            Some(format!("https://{}", &loc["http://".len()..]))
        } else {
            Some(loc.to_string())
        };
    }
    if loc_lower.starts_with("javascript:")
        || loc_lower.starts_with("mailto:")
        || loc_lower.starts_with("data:")
    {
        return None;
    }
    let (authority, path_and_query) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest.split(['?', '#']).next()?, "/".to_string()),
    };
    if authority.is_empty() {
        return None;
    }
    if loc.starts_with('/') {
        return Some(format!("{scheme}://{authority}{loc}"));
    }
    let path_end = path_and_query
        .find(['?', '#'])
        .unwrap_or(path_and_query.len());
    let base_path = &path_and_query[..path_end];
    if loc.starts_with('?') {
        return Some(format!("{scheme}://{authority}{base_path}{loc}"));
    }
    let dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    Some(format!("{scheme}://{authority}{dir}{loc}"))
}

/// Bounded HTTP GET for MediaWiki endpoints with strict host allowlist.
fn discover_http_get(url: &str, allowed_suffixes: &[&str]) -> Result<ureq::Response, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(15))
        .timeout_read(std::time::Duration::from_secs(30))
        .redirects(0)
        .build();
    let mut current = url.to_string();
    for _ in 0..=5 {
        if !url_host_allowed(&current, allowed_suffixes) {
            return Err("Blocked redirect to disallowed host.".to_string());
        }
        let resp = agent
            .get(&current)
            .set("User-Agent", "WordHunter-Native/1.2")
            .call()
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = resp
                .header("location")
                .ok_or_else(|| "Redirect missing Location header.".to_string())?;
            current = resolve_relative_url(&current, loc, true)
                .ok_or_else(|| "Invalid redirect Location URL.".to_string())?;
            continue;
        }
        return Ok(resp);
    }
    Err("Too many redirects.".to_string())
}

/// Bounded HTTP GET for custom public URLs (redirects re-validated per hop).
fn custom_http_get(url: &str) -> Result<(String, String, Vec<u8>), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(15))
        .timeout_read(std::time::Duration::from_secs(30))
        .redirects(0)
        .build();
    let mut current = url.to_string();
    for _ in 0..=5 {
        custom_url_allowed(&current)?;
        let resp = agent
            .get(&current)
            .set("User-Agent", "WordHunter-Native/1.2")
            .set(
                "Accept",
                "text/html,application/xhtml+xml,application/rss+xml,application/atom+xml,application/xml,text/plain;q=0.9,*/*;q=0.5",
            )
            .call()
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = resp
                .header("location")
                .ok_or_else(|| "Redirect missing Location header.".to_string())?;
            current = resolve_relative_url(&current, loc, false)
                .ok_or_else(|| "Invalid redirect Location URL.".to_string())?;
            continue;
        }
        let ct = resp.header("content-type").unwrap_or("").to_ascii_lowercase();
        if is_binary_content_type(&ct) {
            return Err(format!("Unsupported binary content type: {ct}"));
        }
        let mut bytes = Vec::new();
        resp.into_reader()
            .take((MAX_CUSTOM_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > MAX_CUSTOM_BYTES {
            bytes.truncate(MAX_CUSTOM_BYTES);
        }
        return Ok((current, ct, bytes));
    }
    Err("Too many redirects.".to_string())
}

fn is_binary_content_type(ct: &str) -> bool {
    let base = ct.split(';').next().unwrap_or("").trim();
    base.starts_with("image/")
        || base.starts_with("video/")
        || base.starts_with("audio/")
        || base.starts_with("font/")
        || matches!(
            base,
            "application/pdf"
                | "application/zip"
                | "application/gzip"
                | "application/x-gzip"
                | "application/octet-stream"
                | "application/wasm"
        )
}

fn decode_response_bytes(bytes: &[u8], content_type: &str) -> String {
    static META_CHARSET_RE: OnceLock<Regex> = OnceLock::new();
    let header_charset = content_type.split(';').find_map(|part| {
        let p = part.trim();
        let lower = p.to_ascii_lowercase();
        lower.strip_prefix("charset=").map(|rest| {
            rest.trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_string()
        })
    });
    let charset = header_charset.or_else(|| {
        let re = META_CHARSET_RE
            .get_or_init(|| Regex::new(r#"(?i)charset\s*=\s*["']?([A-Za-z0-9._-]+)"#).unwrap());
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]);
        re.captures(&head)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
    });
    if let Some(label) = charset {
        if let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes()) {
            let (cow, _, _) = enc.decode(bytes);
            return cow.into_owned();
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

// --- Wikipedia/Wikinews URL fast path ---------------------------------------

fn parse_mediawiki_article_url(url: &str) -> Option<(MediaWikiSource, String, String)> {
    let lower = url.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    let (authority, path_raw) = rest.split_once('/')?;
    let host = authority.split(':').next()?;
    let (sub, source) = if let Some(s) = host.strip_suffix(".wikipedia.org") {
        (s, MediaWikiSource::Wikipedia)
    } else {
        let s = host.strip_suffix(".wikinews.org")?;
        (s, MediaWikiSource::Wikinews)
    };
    let lang = sub.strip_suffix(".m").unwrap_or(sub);
    if lang.is_empty() || lang.contains('.') {
        return None;
    }
    let orig_rest = url
        .trim()
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or("");
    let (_, orig_path) = orig_rest.split_once('/')?;
    let wiki_tail = orig_path
        .strip_prefix("wiki/")
        .or_else(|| orig_path.strip_prefix("Wiki/"))?;
    let title_part = wiki_tail.split(['?', '#']).next()?;
    if title_part.is_empty() {
        return None;
    }
    let _ = path_raw;
    let decoded = percent_decode(title_part).replace('_', " ");
    let title = decoded.trim().to_string();
    if title.is_empty() {
        return None;
    }
    Some((source, lang.to_string(), title))
}

fn fetch_mediawiki_by_title(
    source: MediaWikiSource,
    api_lang: String,
    title: String,
    original_url: String,
) -> Result<CustomFetchOutcome, String> {
    let url = format!(
        "https://{api_lang}.{}/w/api.php?action=query&prop=extracts|pageimages&explaintext=1&exsectionformat=plain&pithumbsize=300&redirects=1&titles={}&format=json&origin=*",
        mediawiki_domain(source),
        percent_encode(&title)
    );
    let resp = discover_http_get(&url, MEDIAWIKI_ALLOWED_HOSTS)?;
    let body = resp.into_string().map_err(|e| e.to_string())?;
    let data: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid MediaWiki response: {e}"))?;
    let page = data
        .get("query")
        .and_then(|q| q.get("pages"))
        .and_then(|p| p.as_object())
        .and_then(|m| m.values().next())
        .ok_or_else(|| "Article not found on MediaWiki.".to_string())?;
    if page.get("missing").is_some() {
        return Err("Article not found.".to_string());
    }
    let resolved_title = page
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or(&title)
        .to_string();
    let plain_extract = page
        .get("extract")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let parse_url = mediawiki_parse_html_url_by_title(source, &api_lang, &resolved_title);
    let (extract, images) = match fetch_mediawiki_parsed_html(&parse_url) {
        Some((rich, imgs)) => (rich, imgs),
        None => (plain_extract.clone(), Vec::new()),
    };
    if extract.trim().is_empty() {
        return Err("Article has no extractable text.".to_string());
    }
    let cover_url = page
        .get("thumbnail")
        .and_then(|t| t.get("source"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let src_label = format!(
        "{} · {}",
        if source == MediaWikiSource::Wikipedia {
            "Wikipedia"
        } else {
            "Wikinews"
        },
        api_lang
    );
    let summary_src = if !plain_extract.is_empty() {
        plain_extract.as_str()
    } else {
        extract.as_str()
    };
    let word_count = extract.split_whitespace().count();
    let summary = clean_extract_summary(summary_src);
    let item = WebArticleItem {
        id: web_article_book_id(&original_url, ""),
        title: resolved_title,
        url: original_url.clone(),
        source_label: src_label.clone(),
        summary,
        cover_url,
        full_text: Some(extract),
        fallback_content: String::new(),
        word_count,
        is_feed_item: false,
        is_youtube: false,
        video_id: String::new(),
        duration_secs: None,
        cues: Vec::new(),
        images,
    };
    Ok(CustomFetchOutcome {
        is_feed: false,
        source_label: src_label,
        discovered_feed_url: None,
        items: vec![item],
    })
}

// --- HTML / RSS / Atom parsing ----------------------------------------------

fn is_feed_payload(content_type: &str, text: &str) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("rss")
        || ct.contains("atom")
        || ct.contains("application/xml")
        || ct.contains("text/xml")
    {
        return true;
    }
    let start = text
        .trim_start_matches('\u{FEFF}')
        .trim_start()
        .to_ascii_lowercase();
    start.starts_with("<?xml")
        || start.starts_with("<rss")
        || start.starts_with("<feed")
        || start.starts_with("<rdf:rdf")
}

fn escape_bare_ampersands(xml: &str) -> String {
    static BARE_AMP_RE: OnceLock<Regex> = OnceLock::new();
    let re = BARE_AMP_RE.get_or_init(|| {
        Regex::new(r"&(?:amp|lt|gt|quot|apos|#[0-9]+|#x[0-9a-fA-F]+);|&").unwrap()
    });
    re.replace_all(xml, |caps: &regex::Captures| {
        if caps.get(0).map(|m| m.as_str()) == Some("&") {
            "&amp;".to_string()
        } else {
            caps[0].to_string()
        }
    })
    .into_owned()
}

fn extract_first_img_src(html_fragment: &str, base_url: &str) -> String {
    static IMG_SRC_RE: OnceLock<Regex> = OnceLock::new();
    let re = IMG_SRC_RE.get_or_init(|| {
        Regex::new(r#"(?is)<img\b[^>]*?\bsrc\s*=\s*(?:"([^"]+)"|'([^']+)'|([^\s>]+))"#).unwrap()
    });
    let Some(caps) = re.captures(html_fragment) else {
        return String::new();
    };
    let raw = caps
        .get(1)
        .or_else(|| caps.get(2))
        .or_else(|| caps.get(3))
        .map(|m| crate::import_formats::decode_entities(m.as_str()))
        .unwrap_or_default();
    resolve_relative_url(base_url, &raw, false).unwrap_or_default()
}

fn parse_rss_or_atom(xml: &str, feed_url: &str) -> Option<CustomFetchOutcome> {
    let cleaned = xml.trim_start_matches('\u{FEFF}').trim();
    let escaped;
    let doc = match roxmltree::Document::parse(cleaned) {
        Ok(d) => d,
        Err(_) => {
            escaped = escape_bare_ampersands(cleaned);
            roxmltree::Document::parse(&escaped).ok()?
        }
    };
    let root = doc.root_element();
    let root_name = root.tag_name().name().to_ascii_lowercase();
    if !matches!(root_name.as_str(), "rss" | "feed" | "rdf") {
        return None;
    }
    let fallback_host = host_display_label(feed_url);
    let source_label = root
        .descendants()
        .find(|n| {
            n.is_element()
                && n.tag_name().name().eq_ignore_ascii_case("title")
                && n.parent()
                    .map(|p| {
                        let pn = p.tag_name().name().to_ascii_lowercase();
                        pn == "channel" || pn == "feed"
                    })
                    .unwrap_or(false)
        })
        .and_then(|n| n.text())
        .map(clean_catalog_title)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_host);

    let mut items = Vec::new();
    for node in root.descendants() {
        if !node.is_element() {
            continue;
        }
        let name = node.tag_name().name().to_ascii_lowercase();
        if name != "item" && name != "entry" {
            continue;
        }
        let mut title = String::new();
        let mut link = String::new();
        let mut summary_raw = String::new();
        let mut content_raw = String::new();
        let mut cover_url = String::new();
        for child in node.children().filter(|c| c.is_element()) {
            let cname = child.tag_name().name().to_ascii_lowercase();
            match cname.as_str() {
                "title" if title.is_empty() => {
                    if let Some(t) = child.text() {
                        title = clean_catalog_title(&html_to_paragraphs(t, false));
                    }
                }
                "link" => {
                    if let Some(href) = child.attribute("href") {
                        let rel = child.attribute("rel").unwrap_or("alternate");
                        if rel.eq_ignore_ascii_case("alternate") || link.is_empty() {
                            if let Some(abs) = resolve_relative_url(feed_url, href, false) {
                                link = abs;
                            }
                        }
                    } else if link.is_empty() {
                        if let Some(t) = child.text() {
                            if let Some(abs) = resolve_relative_url(feed_url, t, false) {
                                link = abs;
                            }
                        }
                    }
                }
                "guid" if link.is_empty() => {
                    if let Some(t) = child.text() {
                        let tt = t.trim();
                        if tt.starts_with("http://") || tt.starts_with("https://") {
                            link = tt.to_string();
                        }
                    }
                }
                "description" | "summary" if summary_raw.is_empty() => {
                    summary_raw = child.text().unwrap_or("").to_string();
                }
                "encoded" | "content" if content_raw.is_empty() => {
                    content_raw = child.text().unwrap_or("").to_string();
                }
                "enclosure" if cover_url.is_empty() => {
                    let ty = child.attribute("type").unwrap_or("").to_ascii_lowercase();
                    if ty.starts_with("image/") {
                        if let Some(u) = child.attribute("url") {
                            cover_url = resolve_relative_url(feed_url, u, false).unwrap_or_default();
                        }
                    }
                }
                "thumbnail" if cover_url.is_empty() => {
                    if let Some(u) = child.attribute("url") {
                        cover_url = resolve_relative_url(feed_url, u, false).unwrap_or_default();
                    }
                }
                _ => {}
            }
        }
        if title.is_empty() && link.is_empty() {
            continue;
        }
        if title.is_empty() {
            title = host_display_label(&link);
        }
        let desc_source = if !summary_raw.is_empty() {
            &summary_raw
        } else {
            &content_raw
        };
        if cover_url.is_empty() {
            cover_url = extract_first_img_src(desc_source, if link.is_empty() { feed_url } else { &link });
            if cover_url.is_empty() && !content_raw.is_empty() {
                cover_url = extract_first_img_src(&content_raw, if link.is_empty() { feed_url } else { &link });
            }
        }
        let fallback_src = if !content_raw.is_empty() {
            &content_raw
        } else {
            &summary_raw
        };
        let fallback_content = html_to_paragraphs(fallback_src, false);
        let summary_plain = html_to_paragraphs(desc_source, false);
        let summary = clean_extract_summary(if !summary_plain.is_empty() {
            &summary_plain
        } else {
            &fallback_content
        });
        let word_count = fallback_content.split_whitespace().count();
        let id_seed = if !link.is_empty() { &link } else { &title };
            let is_yt = crate::import_formats::is_youtube_url(&link)
                && crate::import_formats::extract_youtube_video_id(&link).is_some();
            let yt_vid = if is_yt {
                crate::import_formats::extract_youtube_video_id(&link).unwrap_or_default()
            } else {
                String::new()
            };
            items.push(WebArticleItem {
                id: web_article_book_id(id_seed, ""),
                title,
                url: link,
                source_label: source_label.clone(),
                summary,
                cover_url,
                full_text: None,
                fallback_content,
                word_count,
                is_feed_item: true,
                is_youtube: is_yt,
                video_id: yt_vid,
                duration_secs: None,
                cues: Vec::new(),
                images: Vec::new(),
            });
        if items.len() >= MAX_FEED_ITEMS {
            break;
        }
    }

    Some(CustomFetchOutcome {
        is_feed: true,
        source_label,
        discovered_feed_url: None,
        items,
    })
}

fn strip_html_comments(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find("-->") {
            rest = &after[end + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn extract_meta_attr(html: &str, key_names: &[&str]) -> Option<String> {
    static META_TAG_RE: OnceLock<Regex> = OnceLock::new();
    static ATTR_RE: OnceLock<Regex> = OnceLock::new();
    let tag_re = META_TAG_RE.get_or_init(|| Regex::new(r"(?is)<meta\b[^>]*>").unwrap());
    let attr_re = ATTR_RE.get_or_init(|| {
        Regex::new(r#"(?is)\b([a-zA-Z_:][a-zA-Z0-9_.:-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#)
            .unwrap()
    });
    for m in tag_re.find_iter(html) {
        let mut matched_key = false;
        let mut content = None;
        for cap in attr_re.captures_iter(m.as_str()) {
            let name = cap[1].to_ascii_lowercase();
            let val = cap
                .get(2)
                .or_else(|| cap.get(3))
                .or_else(|| cap.get(4))
                .map(|v| v.as_str())
                .unwrap_or("");
            if name == "property" || name == "name" {
                let vl = val.trim().to_ascii_lowercase();
                if key_names.iter().any(|k| vl == *k) {
                    matched_key = true;
                }
            } else if name == "content" {
                content = Some(crate::import_formats::decode_entities(val).trim().to_string());
            }
        }
        if matched_key {
            if let Some(c) = content.filter(|s| !s.is_empty()) {
                return Some(c);
            }
        }
    }
    None
}

fn discover_alternate_feed_url(html: &str, base_url: &str) -> Option<String> {
    static LINK_TAG_RE: OnceLock<Regex> = OnceLock::new();
    static ATTR_RE: OnceLock<Regex> = OnceLock::new();
    let tag_re = LINK_TAG_RE.get_or_init(|| Regex::new(r"(?is)<link\b[^>]*>").unwrap());
    let attr_re = ATTR_RE.get_or_init(|| {
        Regex::new(r#"(?is)\b([a-zA-Z_:][a-zA-Z0-9_.:-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#)
            .unwrap()
    });
    for m in tag_re.find_iter(html) {
        let mut is_alt = false;
        let mut is_feed = false;
        let mut href = None;
        for cap in attr_re.captures_iter(m.as_str()) {
            let name = cap[1].to_ascii_lowercase();
            let val = cap
                .get(2)
                .or_else(|| cap.get(3))
                .or_else(|| cap.get(4))
                .map(|v| v.as_str())
                .unwrap_or("");
            match name.as_str() {
                "rel" => {
                    is_alt = val
                        .split_whitespace()
                        .any(|tok| tok.eq_ignore_ascii_case("alternate"));
                }
                "type" => {
                    let tl = val.trim().to_ascii_lowercase();
                    is_feed = tl.contains("rss+xml") || tl.contains("atom+xml");
                }
                "href" => {
                    let decoded = crate::import_formats::decode_entities(val);
                    href = resolve_relative_url(base_url, &decoded, false);
                }
                _ => {}
            }
        }
        if is_alt && is_feed {
            if let Some(url) = href {
                return Some(url);
            }
        }
    }
    None
}

fn extract_tag_blocks<'a>(html: &'a str, target_tag: &str) -> Vec<&'a str> {
    let bytes = html.as_bytes();
    let mut blocks = Vec::new();
    let mut i = 0;
    let mut depth = 0usize;
    let mut content_start = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let Some(rel_end) = bytes[i + 1..].iter().position(|&b| b == b'>') else {
            break;
        };
        let end = i + 1 + rel_end;
        let inside = &html[i + 1..end];
        let trimmed = inside.trim();
        let closing = trimmed.starts_with('/');
        let name: String = trimmed
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect::<String>()
            .to_ascii_lowercase();
        let self_closing = trimmed.ends_with('/');
        if name == target_tag {
            if !closing && !self_closing {
                if depth == 0 {
                    content_start = end + 1;
                }
                depth += 1;
            } else if closing && depth > 0 {
                depth -= 1;
                if depth == 0 && content_start <= i {
                    blocks.push(&html[content_start..i]);
                }
            }
        }
        i = end + 1;
    }
    blocks
}

fn is_html_skip_tag(tag: &str, skip_header: bool) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "head"
            | "svg"
            | "math"
            | "template"
            | "iframe"
            | "nav"
            | "footer"
            | "aside"
            | "form"
            | "button"
            | "select"
            | "textarea"
            | "menu"
            | "dialog"
    ) || (skip_header && tag == "header")
}

fn is_html_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta"
            | "param" | "source" | "track" | "wbr"
    )
}

fn is_html_block_tag(tag: &str) -> bool {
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
            | "td"
            | "th"
            | "header"
            | "footer"
            | "main"
            | "figure"
            | "figcaption"
            | "dt"
            | "dd"
    )
}

fn html_to_paragraphs(markup: &str, skip_header: bool) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut skip_tag: Option<String> = None;
    let mut skip_depth = 0usize;
    let bytes = markup.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let Some(rel_end) = bytes[i + 1..].iter().position(|&b| b == b'>') else {
                break;
            };
            let end = i + 1 + rel_end;
            let inside = &markup[i + 1..end];
            let trimmed = inside.trim();
            if trimmed.starts_with('!') || trimmed.starts_with('?') {
                i = end + 1;
                continue;
            }
            let closing = trimmed.starts_with('/');
            let name: String = trimmed
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == ':' || *c == '-' || *c == '_')
                .collect::<String>()
                .rsplit(':')
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let self_closing = trimmed.ends_with('/') || is_html_void_tag(&name);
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
            } else if !closing && !self_closing && is_html_skip_tag(&name, skip_header) {
                skip_tag = Some(name);
            } else if is_html_block_tag(&name) {
                out.push('\u{E000}');
            } else if name == "br" {
                out.push(' ');
            }
            i = end + 1;
            continue;
        }
        if skip_tag.is_none() {
            // Advance one UTF-8 char safely.
            let rest = &markup[i..];
            if let Some(ch) = rest.chars().next() {
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
        }
        i += 1;
    }
    let decoded = crate::import_formats::decode_entities(&out);
    let mut lines: Vec<String> = Vec::new();
    for block in decoded.split('\u{E000}') {
        let norm = block.split_whitespace().collect::<Vec<_>>().join(" ");
        if norm.is_empty() {
            continue;
        }
        if lines.last().map(String::as_str) == Some(norm.as_str()) {
            continue;
        }
        lines.push(norm);
    }
    lines.join("\n\n")
}

fn plain_text_to_paragraphs(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    normalized
        .split("\n\n")
        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn extract_html_article(raw_html: &str, final_url: &str) -> CustomFetchOutcome {
    static TITLE_RE: OnceLock<Regex> = OnceLock::new();
    static H1_RE: OnceLock<Regex> = OnceLock::new();
    let html = strip_html_comments(raw_html);
    let discovered_feed_url = discover_alternate_feed_url(&html, final_url);

    let og_title = extract_meta_attr(&html, &["og:title", "twitter:title"]);
    let h1_title = H1_RE
        .get_or_init(|| Regex::new(r"(?is)<h1\b[^>]*>(.*?)</h1>").unwrap())
        .captures(&html)
        .and_then(|c| c.get(1))
        .map(|m| clean_catalog_title(&html_to_paragraphs(m.as_str(), false)))
        .filter(|s| !s.is_empty());
    let doc_title = TITLE_RE
        .get_or_init(|| Regex::new(r"(?is)<title\b[^>]*>(.*?)</title>").unwrap())
        .captures(&html)
        .and_then(|c| c.get(1))
        .map(|m| clean_catalog_title(&crate::import_formats::decode_entities(m.as_str())))
        .filter(|s| !s.is_empty());
    let source_label = host_display_label(final_url);
    let title = og_title
        .or(h1_title)
        .or(doc_title)
        .unwrap_or_else(|| source_label.clone());

    let cover_url = extract_meta_attr(&html, &["og:image", "twitter:image"])
        .and_then(|u| resolve_relative_url(final_url, &u, false))
        .unwrap_or_default();

    let best_article = extract_tag_blocks(&html, "article")
        .into_iter()
        .map(|b| html_to_paragraphs(b, false))
        .max_by_key(|s| s.len())
        .filter(|s| s.chars().count() >= 250);
    let best_main = extract_tag_blocks(&html, "main")
        .into_iter()
        .map(|b| html_to_paragraphs(b, true))
        .max_by_key(|s| s.len())
        .filter(|s| s.chars().count() >= 250);
    let full_text = best_article.or(best_main).unwrap_or_else(|| {
        let body = extract_tag_blocks(&html, "body").into_iter().next().unwrap_or(&html);
        html_to_paragraphs(body, true)
    });

    let meta_desc = extract_meta_attr(&html, &["og:description", "description"]);
    let summary = clean_extract_summary(
        meta_desc
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&full_text),
    );
    let word_count = full_text.split_whitespace().count();
    let items = if full_text.trim().is_empty() {
        Vec::new()
    } else {
        vec![WebArticleItem {
            id: web_article_book_id(final_url, ""),
            title,
            url: final_url.to_string(),
            source_label: source_label.clone(),
            summary,
            cover_url,
            full_text: Some(full_text),
            fallback_content: String::new(),
            word_count,
            is_feed_item: false,
            is_youtube: false,
            video_id: String::new(),
            duration_secs: None,
            cues: Vec::new(),
            images: Vec::new(),
        }]
    };
    CustomFetchOutcome {
        is_feed: false,
        source_label,
        discovered_feed_url,
        items,
    }
}

// --- Background workers -----------------------------------------------------

fn fetch_mediawiki_search(
    url: String,
    source: MediaWikiSource,
    api_lang: String,
    sort: DiscoverSort,
    page: u32,
    query_empty: bool,
) -> Result<SearchOutcome, String> {
    let mut last_err = String::new();
    let mut parsed_opt = None;
    for attempt in 0..2 {
        match discover_http_get(&url, MEDIAWIKI_ALLOWED_HOSTS) {
            Ok(resp) => {
                let body = resp.into_string().map_err(|e| e.to_string())?;
                let parsed: MediaWikiResponse = serde_json::from_str(&body)
                    .map_err(|e| format!("Invalid MediaWiki response: {e}"))?;
                parsed_opt = Some(parsed);
                break;
            }
            Err(e) => {
                last_err = e;
                if attempt == 0 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
        }
    }
    let parsed = parsed_opt.ok_or(last_err)?;
    let continue_token = parsed
        .cont
        .as_ref()
        .and_then(|cont| cont.grccontinue.as_deref())
        .filter(|token| !token.is_empty())
        .map(str::to_string);
    let has_gsr_continue = parsed
        .cont
        .as_ref()
        .and_then(|cont| cont.gsroffset)
        .is_some();
    let mut pages: Vec<MediaWikiRawPage> = parsed
        .query
        .and_then(|q| q.pages)
        .map(|map| map.into_values().collect())
        .unwrap_or_default();
    pages.sort_by_key(|p| p.index.unwrap_or(i64::MAX));
    let results = pages
        .into_iter()
        .map(|p| {
            let mw_id = match &p.pageid {
                Some(serde_json::Value::Number(n)) => n.to_string(),
                Some(serde_json::Value::String(s)) => s.clone(),
                _ => String::new(),
            };
            let summary = p
                .extract
                .as_deref()
                .map(clean_extract_summary)
                .unwrap_or_default();
            let cover_url = p
                .thumbnail
                .and_then(|thumbnail| thumbnail.source)
                .filter(|source| !source.trim().is_empty())
                .unwrap_or_default();
            MediaWikiBook {
                id: mediawiki_book_id(source, &api_lang, &mw_id, ""),
                mw_id,
                api_lang: api_lang.clone(),
                title: p.title.unwrap_or_default(),
                source,
                summary,
                cover_url,
            }
        })
        .collect::<Vec<_>>();
    let count = results.len();
    let uses_recentchanges = query_empty && sort == DiscoverSort::Newest;
    let has_more = if uses_recentchanges {
        continue_token.is_some()
    } else if !query_empty {
        has_gsr_continue || count >= MEDIAWIKI_PAGE_SIZE
    } else {
        count >= MEDIAWIKI_PAGE_SIZE
    };
    Ok(SearchOutcome {
        results,
        page,
        has_more,
        continue_token,
    })
}

fn format_yt_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn youtube_video_to_item(video: crate::import_formats::YtFetchedVideo) -> WebArticleItem {
    let word_count = video.content.split_whitespace().count();
    let summary = if video.track_label.is_empty() {
        clean_extract_summary(&video.content)
    } else {
        format!(
            "[{}] {}",
            video.track_label,
            clean_extract_summary(&video.content)
        )
    };
    let source_label = if video.author.trim().is_empty() {
        "YouTube".to_string()
    } else {
        video.author.clone()
    };
    WebArticleItem {
        id: web_article_book_id(&video.watch_url, ""),
        title: video.title,
        url: video.watch_url,
        source_label,
        summary,
        cover_url: video.thumbnail_url,
        full_text: Some(video.content),
        fallback_content: String::new(),
        word_count,
        is_feed_item: false,
        is_youtube: true,
        video_id: video.video_id,
        duration_secs: video.duration_secs,
        cues: video.cues,
        images: Vec::new(),
    }
}

fn youtube_entry_to_item(entry: crate::import_formats::YtSearchEntry) -> WebArticleItem {
    let source_label = if entry.author.trim().is_empty() {
        "YouTube".to_string()
    } else {
        entry.author
    };
    WebArticleItem {
        id: web_article_book_id(&entry.watch_url, ""),
        title: entry.title,
        url: entry.watch_url,
        source_label,
        summary: String::new(),
        cover_url: entry.thumbnail_url,
        full_text: None,
        fallback_content: String::new(),
        word_count: 0,
        is_feed_item: true,
        is_youtube: true,
        video_id: entry.video_id,
        duration_secs: entry.duration_secs,
        cues: Vec::new(),
        images: Vec::new(),
    }
}

fn fetch_youtube_discover_target(
    raw_input: String,
    learning_language: String,
) -> Result<CustomFetchOutcome, String> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Err("Enter a YouTube link, channel, playlist, or search phrase.".to_string());
    }
    if crate::import_formats::extract_youtube_video_id(trimmed).is_some()
        && (crate::import_formats::is_youtube_url(trimmed) || trimmed.len() == 11)
    {
        let video =
            crate::import_formats::fetch_youtube_video_with_captions(trimmed, &learning_language)?;
        let label = if video.author.trim().is_empty() {
            "YouTube".to_string()
        } else {
            video.author.clone()
        };
        return Ok(CustomFetchOutcome {
            is_feed: false,
            source_label: label,
            discovered_feed_url: None,
            items: vec![youtube_video_to_item(video)],
        });
    }
    let is_yt_link = crate::import_formats::is_youtube_url(trimmed)
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://");
    let is_handle = trimmed.starts_with('@')
        && trimmed.len() > 1
        && !trimmed.chars().any(char::is_whitespace);
    let target = if is_yt_link {
        trimmed.to_string()
    } else if is_handle {
        format!("https://www.youtube.com/{trimmed}")
    } else {
        format!("ytsearch12:{trimmed}")
    };
    let limit = if is_yt_link || is_handle { 20 } else { 12 };
    let entries = crate::import_formats::ytdlp_list_videos(&target, limit)?;
    let source_label = entries
        .first()
        .map(|e| e.author.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "YouTube".to_string());
    let items: Vec<WebArticleItem> = entries.into_iter().map(youtube_entry_to_item).collect();
    Ok(CustomFetchOutcome {
        is_feed: items.len() > 1,
        source_label,
        discovered_feed_url: None,
        items,
    })
}

fn fetch_custom_url(
    raw_url: String,
    learning_language: String,
) -> Result<CustomFetchOutcome, String> {
    let url = normalize_custom_url(&raw_url)?;
    if crate::import_formats::is_youtube_url(&url) && !url.contains("/feeds/videos.xml") {
        return fetch_youtube_discover_target(url, learning_language);
    }
    if let Some((mw_source, lang, title)) = parse_mediawiki_article_url(&url) {
        return fetch_mediawiki_by_title(mw_source, lang, title, url);
    }
    let (final_url, content_type, bytes) = custom_http_get(&url)?;
    if crate::import_formats::is_youtube_url(&final_url) && !final_url.contains("/feeds/videos.xml")
    {
        return fetch_youtube_discover_target(final_url, learning_language);
    }
    if let Some((mw_source, lang, title)) = parse_mediawiki_article_url(&final_url) {
        return fetch_mediawiki_by_title(mw_source, lang, title, final_url);
    }
    let text = decode_response_bytes(&bytes, &content_type);
    if is_feed_payload(&content_type, &text) {
        if let Some(feed_outcome) = parse_rss_or_atom(&text, &final_url) {
            return Ok(feed_outcome);
        }
    }
    let base_ct = content_type.split(';').next().unwrap_or("").trim();
    if base_ct == "text/plain" || base_ct == "text/markdown" {
        let content = plain_text_to_paragraphs(&text);
        if content.is_empty() {
            return Err("No readable text found at this URL.".to_string());
        }
        let source_label = host_display_label(&final_url);
        let title = final_url
            .split(['?', '#'])
            .next()
            .and_then(|p| p.rsplit('/').next())
            .filter(|s| !s.is_empty())
            .map(percent_decode)
            .unwrap_or_else(|| source_label.clone());
        let word_count = content.split_whitespace().count();
        let summary = clean_extract_summary(&content);
        return Ok(CustomFetchOutcome {
            is_feed: false,
            source_label: source_label.clone(),
            discovered_feed_url: None,
            items: vec![WebArticleItem {
                id: web_article_book_id(&final_url, ""),
                title,
                url: final_url,
                source_label,
                summary,
                cover_url: String::new(),
                full_text: Some(content),
                fallback_content: String::new(),
                word_count,
                is_feed_item: false,
                is_youtube: false,
                video_id: String::new(),
                duration_secs: None,
                cues: Vec::new(),
                images: Vec::new(),
            }],
        });
    }
    Ok(extract_html_article(&text, &final_url))
}

fn fetch_mediawiki_text(
    book: MediaWikiBook,
    learning_language: String,
    url: String,
) -> Result<DownloadOutcome, String> {
    // Prefer full parsed HTML so Wikipedia/Wikinews photos and their captions
    // are embedded inline in reading order; fall back cleanly to plain extract.
    let parse_url = mediawiki_parse_html_url_by_pageid(book.source, &book.api_lang, &book.mw_id);
    if let Some((mut content, images)) = fetch_mediawiki_parsed_html(&parse_url) {
        if content.len() as u64 > MAX_TEXT_BYTES {
            let mut end = MAX_TEXT_BYTES as usize;
            while end > 0 && !content.is_char_boundary(end) {
                end -= 1;
            }
            content.truncate(end);
        }
        return Ok(DownloadOutcome {
            payload: DownloadPayload::MediaWiki {
                book,
                content,
                images,
            },
            learning_language,
        });
    }

    let resp = discover_http_get(&url, MEDIAWIKI_ALLOWED_HOSTS)?;
    let mut bytes = Vec::new();
    resp.into_reader()
        .take(MAX_TEXT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let data: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid MediaWiki response: {e}"))?;
    let extract = data
        .get("query")
        .and_then(|q| q.get("pages"))
        .and_then(|pages| pages.get(&book.mw_id))
        .and_then(|page| page.get("extract"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let mut content = extract.trim().to_string();
    if content.is_empty() {
        return Err(format!(
            "No text for {} page {}",
            book.source.as_str(),
            book.mw_id
        ));
    }
    if content.len() as u64 > MAX_TEXT_BYTES {
        content =
            String::from_utf8_lossy(&content.as_bytes()[..MAX_TEXT_BYTES as usize]).into_owned();
    }
    Ok(DownloadOutcome {
        payload: DownloadPayload::MediaWiki {
            book,
            content,
            images: Vec::new(),
        },
        learning_language,
    })
}

fn fetch_web_article_text(
    mut item: WebArticleItem,
    learning_language: String,
) -> Result<DownloadOutcome, String> {
    let is_yt = item.is_youtube
        || crate::import_formats::extract_youtube_video_id(&item.url).is_some();
    if is_yt {
        if let Some(pre) = item.full_text.clone().filter(|s| !s.trim().is_empty()) {
            return Ok(DownloadOutcome {
                payload: DownloadPayload::Web {
                    item,
                    content: pre,
                    images: Vec::new(),
                },
                learning_language,
            });
        }
        let video = crate::import_formats::fetch_youtube_video_with_captions(
            &item.url,
            &learning_language,
        )?;
        let content = video.content;
        item.is_youtube = true;
        item.video_id = video.video_id;
        item.url = video.watch_url;
        if item.title.trim().is_empty() && !video.title.trim().is_empty() {
            item.title = video.title;
        }
        if !video.author.trim().is_empty() {
            item.source_label = video.author;
        }
        if item.cover_url.trim().is_empty() && !video.thumbnail_url.trim().is_empty() {
            item.cover_url = video.thumbnail_url;
        }
        if item.duration_secs.is_none() {
            item.duration_secs = video.duration_secs;
        }
        item.cues = video.cues;
        return Ok(DownloadOutcome {
            payload: DownloadPayload::Web {
                item,
                content,
                images: Vec::new(),
            },
            learning_language,
        });
    }
    if let Some(pre) = item.full_text.clone().filter(|s| !s.trim().is_empty()) {
        let images = std::mem::take(&mut item.images);
        return Ok(DownloadOutcome {
            payload: DownloadPayload::Web {
                item,
                content: pre,
                images,
            },
            learning_language,
        });
    }
    let fetched_item = if !item.url.trim().is_empty() {
        fetch_custom_url(item.url.clone(), learning_language.clone())
            .ok()
            .and_then(|out| out.items.into_iter().next())
    } else {
        None
    };
    let fetched_images = fetched_item
        .as_ref()
        .map(|a| a.images.clone())
        .unwrap_or_default();
    let fetched = fetched_item.and_then(|a| a.full_text);
    let content = match fetched {
        Some(text) if text.chars().count() >= 120 => text,
        Some(text) if text.chars().count() > item.fallback_content.chars().count() => text,
        _ if !item.fallback_content.trim().is_empty() => item.fallback_content.clone(),
        Some(text) if !text.trim().is_empty() => text,
        _ => return Err("Could not extract readable text from this article URL.".to_string()),
    };
    Ok(DownloadOutcome {
        payload: DownloadPayload::Web {
            item,
            content,
            images: fetched_images,
        },
        learning_language,
    })
}

fn start_mediawiki_search(
    query: String,
    api_lang: String,
    source: MediaWikiSource,
    sort: DiscoverSort,
    page: u32,
    continue_token: Option<String>,
    append: bool,
) {
    let url = mediawiki_search_url(
        source,
        &api_lang,
        &query,
        page,
        sort.as_api_str(),
        continue_token.as_deref(),
    );
    let query_empty = query.trim().is_empty();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_mediawiki_search(
            url,
            source,
            api_lang,
            sort,
            page,
            query_empty,
        ));
    });
    let mut st = state_lock();
    st.pending_search = Some(rx);
    st.pending_append = append;
    if !append {
        reset_paging(&mut st);
        st.results = Arc::new(Vec::new());
        st.results_source = Some(source);
        st.searched = false;
    }
    st.status.clear();
    st.error_message.clear();
}

fn start_custom_fetch(url: String, target: ActiveSource, learning_language: String) {
    let is_yt = target == ActiveSource::YouTube;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let res = if is_yt {
            fetch_youtube_discover_target(url, learning_language)
        } else {
            fetch_custom_url(url, learning_language)
        };
        let _ = tx.send(res);
    });
    let mut st = state_lock();
    st.pending_custom_fetch = Some(rx);
    st.custom_loaded_for = Some(target);
    st.custom_results = Arc::new(Vec::new());
    st.custom_is_feed = false;
    st.custom_feed_url = None;
    st.custom_searched = false;
    st.custom_error.clear();
    st.status.clear();
    st.selected.retain(|k| !k.starts_with("web:"));
}

fn start_mediawiki_download(book: MediaWikiBook, learning_language: String, status_text: String) {
    let url = mediawiki_article_text_url(book.source, &book.api_lang, &book.mw_id);
    let downloading_id = book.id.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_mediawiki_text(book, learning_language, url));
    });
    let mut st = state_lock();
    st.pending_download = Some(rx);
    st.downloading_id = Some(downloading_id);
    st.status = status_text;
}

fn start_web_download(item: WebArticleItem, learning_language: String, status_text: String) {
    let downloading_id = item.id.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_web_article_text(item, learning_language));
    });
    let mut st = state_lock();
    st.pending_download = Some(rx);
    st.downloading_id = Some(downloading_id);
    st.status = status_text;
}

fn bulk_selection_key_mw(book_id: &str) -> String {
    format!("mw:{book_id}")
}

fn bulk_selection_key_web(item_id: &str) -> String {
    format!("web:{item_id}")
}

fn start_bulk(app: &mut WordHunterApp) {
    let (selected, results, web_results) = {
        let st = state_lock();
        (
            st.selected.clone(),
            Arc::clone(&st.results),
            Arc::clone(&st.custom_results),
        )
    };
    if selected.is_empty() {
        return;
    }
    let mut queue: VecDeque<BulkDownload> = VecDeque::new();
    let learning_language = crate::model::effective_learning_language(&app.data.prefs);
    for key in &selected {
        if let Some(id) = key.strip_prefix("mw:") {
            if let Some(book) = results.iter().find(|b| b.id == id) {
                queue.push_back(BulkDownload::MediaWiki {
                    book: book.clone(),
                    learning_language: learning_language.clone(),
                });
            }
        } else if let Some(id) = key.strip_prefix("web:") {
            if let Some(item) = web_results.iter().find(|b| b.id == id) {
                queue.push_back(BulkDownload::Web {
                    item: item.clone(),
                    learning_language: learning_language.clone(),
                });
            }
        }
    }
    if queue.is_empty() {
        return;
    }
    let total = queue.len();
    {
        let mut st = state_lock();
        st.bulk_queue = queue;
        st.bulk_total = total;
        st.bulk_added = 0;
        st.bulk_failed = 0;
        st.bulk_failed_pending = false;
    }
    process_next_bulk(app);
}

fn process_next_bulk(app: &mut WordHunterApp) {
    let downloading_label = tr(app, "discover.downloading", "Downloading…");
    loop {
        let item = state_lock().bulk_queue.pop_front();
        let Some(item) = item else {
            finish_bulk(app);
            return;
        };
        match item {
            BulkDownload::MediaWiki {
                book,
                learning_language,
            } => {
                let book_id = mediawiki_book_id(
                    book.source,
                    &book.api_lang,
                    &book.mw_id,
                    &learning_language,
                );
                let src_url = format!(
                    "https://{}.{}/?curid={}",
                    book.api_lang,
                    mediawiki_domain(book.source),
                    book.mw_id
                );
                let profile_key = app.current_lang();
                let already = app.data.texts.iter().any(|t| {
                    text_matches_discover_lang(&t.language, &learning_language, &profile_key)
                        && (t.id == book_id
                            || t.id == book.id
                            || (!t.source_url.is_empty() && t.source_url == src_url))
                });
                if already {
                    continue;
                }
                start_mediawiki_download(book, learning_language, downloading_label);
                return;
            }
            BulkDownload::Web {
                item,
                learning_language,
            } => {
                let canonical_url = canonical_web_url(&item);
                let book_id = web_article_book_id(&canonical_url, &learning_language);
                let profile_key = app.current_lang();
                let already = app.data.texts.iter().any(|t| {
                    text_matches_discover_lang(&t.language, &learning_language, &profile_key)
                        && (t.id == book_id
                            || (!canonical_url.is_empty()
                                && !t.source_url.is_empty()
                                && t.source_url == canonical_url))
                });
                if already {
                    continue;
                }
                start_web_download(item, learning_language, downloading_label);
                return;
            }
        }
    }
}

fn finish_bulk(app: &mut WordHunterApp) {
    let (total, added, failed) = {
        let mut st = state_lock();
        let totals = (st.bulk_total, st.bulk_added, st.bulk_failed);
        st.bulk_total = 0;
        st.bulk_added = 0;
        st.bulk_failed = 0;
        if totals.1 > 0 && totals.2 == 0 {
            st.selected.clear();
        }
        totals
    };
    if total == 0 {
        return;
    }
    let skipped = total.saturating_sub(added).saturating_sub(failed);
    let message = if added == 0 && failed > 0 {
        format!("Failed to add {failed} article(s).")
    } else if added == 0 {
        tr(app, "toast.addedNone", "No new books selected.")
    } else if failed > 0 {
        format!("Added {added} article(s). Failed: {failed}. Skipped: {skipped}.")
    } else if skipped == 0 {
        tr_fmt(
            app,
            "toast.addedMany",
            "Added {n} books.",
            &[("n", &added.to_string())],
        )
    } else {
        tr_fmt(
            app,
            "toast.addedManyWithSkipped",
            "Added {added} books. Skipped {skipped} (already in library).",
            &[
                ("added", &added.to_string()),
                ("skipped", &skipped.to_string()),
            ],
        )
    };
    app.set_status(message);
}

fn text_matches_discover_lang(
    text_lang: &str,
    learning_language: &str,
    profile_key: &str,
) -> bool {
    text_lang.trim().is_empty()
        || text_lang.eq_ignore_ascii_case(learning_language)
        || text_lang.eq_ignore_ascii_case(profile_key)
}

fn canonical_web_url(item: &WebArticleItem) -> String {
    let yt_vid = if !item.video_id.trim().is_empty() {
        Some(item.video_id.clone())
    } else {
        crate::import_formats::extract_youtube_video_id(&item.url)
    };
    yt_vid
        .as_deref()
        .map(crate::import_formats::canonical_youtube_watch_url)
        .unwrap_or_else(|| item.url.clone())
}

fn insert_web_article(
    app: &mut WordHunterApp,
    item: &WebArticleItem,
    content: String,
    images: &[DownloadedBookImage],
    learning_language: &str,
) -> Option<String> {
    let yt_vid = if !item.video_id.trim().is_empty() {
        Some(item.video_id.clone())
    } else {
        crate::import_formats::extract_youtube_video_id(&item.url)
    };
    let canonical_url = canonical_web_url(item);
    let book_id = web_article_book_id(&canonical_url, learning_language);
    let profile_key = app.current_lang();
    if app.data.texts.iter().any(|t| {
        text_matches_discover_lang(&t.language, learning_language, &profile_key)
            && (t.id == book_id
                || (!canonical_url.is_empty()
                    && !t.source_url.is_empty()
                    && t.source_url == canonical_url))
    }) {
        state_lock().status = tr(app, "discover.added", "In library");
        return None;
    }
    let title = if item.title.trim().is_empty() {
        tr(app, "library.untitled", "Untitled")
    } else {
        clean_catalog_title(&item.title)
    };
    let now = now_iso();
    app.data.ensure_profile(&profile_key, &profile_key);
    let is_yt = yt_vid.is_some();
    if !images.is_empty() {
        for img in images {
            let _ = app.store.write_book_image(&book_id, &img.name, &img.bytes);
        }
        crate::views::reader::invalidate_book_images(&book_id);
    }
    app.data.texts.push(TextDoc {
        id: book_id.clone(),
        title: title.clone(),
        author: item.source_label.clone(),
        language: profile_key,
        level: "custom".to_string(),
        tags: Vec::new(),
        cover_url: item.cover_url.clone(),
        content,
        kind: if is_yt {
            "youtube".to_string()
        } else {
            "web".to_string()
        },
        created_at: now.clone(),
        updated_at: now,
        position_chars: 0,
        source_path: String::new(),
        source_url: canonical_url.clone(),
        page_url: canonical_url,
        blurb: item.summary.clone(),
        gutenberg_id: None,
        pdf_ocr_pages: Vec::new(),
        pdf_ocr_engine: String::new(),
        source: if is_yt {
            "youtube".to_string()
        } else {
            "url".to_string()
        },
        text_url: String::new(),
        experimental: false,
    });
    if !item.cues.is_empty() {
        app.ui_state.video_cues.insert(
            book_id,
            item.cues
                .iter()
                .map(|c| crate::store::PersistedVideoCue {
                    start_ms: c.start_ms,
                    end_ms: c.end_ms,
                })
                .collect(),
        );
        app.store.save_ui_state(&app.ui_state);
    }
    app.save();
    Some(title)
}

fn poll_pending(app: &WordHunterApp) -> Option<DownloadOutcome> {
    let mut downloaded = None;

    let search_rx = state_lock().pending_search.take();
    if let Some(rx) = search_rx {
        match rx.try_recv() {
            Ok(Ok(outcome)) => {
                let mut st = state_lock();
                let append = st.pending_append;
                st.pending_append = false;
                let SearchOutcome {
                    results: fresh,
                    page,
                    has_more,
                    continue_token,
                } = outcome;
                if append {
                    let results_mut = Arc::make_mut(&mut st.results);
                    let mut seen: HashSet<String> = results_mut
                        .iter()
                        .map(|book| {
                            if book.mw_id.is_empty() {
                                book.id.clone()
                            } else {
                                book.mw_id.clone()
                            }
                        })
                        .collect();
                    for book in fresh {
                        let key = if book.mw_id.is_empty() {
                            book.id.clone()
                        } else {
                            book.mw_id.clone()
                        };
                        if seen.insert(key) {
                            results_mut.push(book);
                        }
                    }
                } else {
                    st.results = Arc::new(fresh);
                }
                st.page = page;
                st.has_more = has_more;
                st.continue_token = continue_token;
                st.searched = true;
                let display_count = st.results.len();
                let query = st.query.trim().to_string();
                st.status = if query.is_empty() {
                    let mode_label = if st.active_source == ActiveSource::Wikinews
                        && st.sort == DiscoverSort::Newest
                    {
                        tr(app, "discover.sortNewest", "Newest")
                    } else {
                        tr(app, "discover.sourceWikipedia", "Wikipedia")
                    };
                    format!("{display_count} · ({mode_label})")
                } else {
                    format!("{display_count} · “{query}”")
                };
            }
            Ok(Err(e)) => {
                let mut st = state_lock();
                st.last_failed_append = st.pending_append;
                if st.pending_append {
                    st.pending_append = false;
                } else {
                    st.results = Arc::new(Vec::new());
                    st.searched = true;
                }
                let msg = format!(
                    "{} {e}",
                    tr(app, "discover.error", "Could not fetch results. Try again.")
                );
                st.error_message = msg.clone();
                st.status = msg;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                state_lock().pending_search = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let mut st = state_lock();
                st.pending_append = false;
                st.searched = true;
                st.status = tr(app, "discover.error", "Could not fetch results. Try again.");
            }
        }
    }

    let custom_rx = state_lock().pending_custom_fetch.take();
    if let Some(rx) = custom_rx {
        match rx.try_recv() {
            Ok(Ok(outcome)) => {
                let mut st = state_lock();
                st.custom_is_feed = outcome.is_feed;
                st.custom_feed_url = outcome.discovered_feed_url;
                st.custom_source_label = outcome.source_label;
                if st.custom_name.trim().is_empty() && !st.custom_source_label.is_empty() {
                    st.custom_name = st.custom_source_label.clone();
                }
                st.custom_results = Arc::new(outcome.items);
                st.custom_searched = true;
                st.custom_error.clear();
                st.status = format!("{} · {}", st.custom_results.len(), st.custom_source_label);
            }
            Ok(Err(e)) => {
                let mut st = state_lock();
                st.custom_results = Arc::new(Vec::new());
                st.custom_searched = true;
                let msg = format!(
                    "{} {e}",
                    tr(app, "discover.error", "Could not fetch results. Try again.")
                );
                st.custom_error = msg.clone();
                st.status = msg;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                state_lock().pending_custom_fetch = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let mut st = state_lock();
                st.custom_searched = true;
                st.custom_error = tr(app, "discover.error", "Could not fetch results. Try again.");
            }
        }
    }

    let download_rx = state_lock().pending_download.take();
    if let Some(rx) = download_rx {
        match rx.try_recv() {
            Ok(Ok(outcome)) => {
                let mut st = state_lock();
                st.downloading_id = None;
                st.status.clear();
                downloaded = Some(outcome);
            }
            Ok(Err(e)) => {
                let mut st = state_lock();
                st.downloading_id = None;
                if st.bulk_total > 0 {
                    st.bulk_failed += 1;
                    st.bulk_failed_pending = true;
                } else {
                    st.status = e;
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                state_lock().pending_download = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let mut st = state_lock();
                st.downloading_id = None;
                if st.bulk_total > 0 {
                    st.bulk_failed += 1;
                    st.bulk_failed_pending = true;
                } else {
                    st.status = tr(app, "discover.error", "Could not fetch results. Try again.");
                }
            }
        }
    }

    downloaded
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let tokens = tokens_for(&app.data.prefs.theme);
    let language = discover_language(app);
    let wiki_api_lang = mediawiki_lang(&language);
    let offline_only = app.data.prefs.offline_only;
    let saved_sources = app.ui_state.custom_discover_sources.clone();

    {
        let mut st = state_lock();
        if st.last_lang != language {
            st.last_lang = language.clone();
            st.selected.clear();
            st.results = Arc::new(Vec::new());
            st.results_source = None;
            st.searched = false;
            st.status.clear();
            st.error_message.clear();
            st.pending_search = None;
            st.pending_custom_fetch = None;
            st.pending_download = None;
            st.custom_results = Arc::new(Vec::new());
            st.custom_loaded_for = None;
            st.custom_searched = false;
            st.custom_error.clear();
            st.last_failed_append = false;
            reset_paging(&mut st);
        }
        // If a saved custom source was deleted externally, fall back to Wikipedia.
        if let ActiveSource::SavedCustom(id) = &st.active_source {
            if !saved_sources.iter().any(|s| &s.id == id) {
                st.active_source = ActiveSource::Wikipedia;
            }
        }
        // Fall back from Wikinews to Wikipedia when the language lacks a Wikinews edition.
        if st.active_source == ActiveSource::Wikinews
            && !mediawiki_edition_exists(MediaWikiSource::Wikinews, &language)
            && mediawiki_edition_exists(MediaWikiSource::Wikipedia, &language)
        {
            st.active_source = ActiveSource::Wikipedia;
            reset_paging(&mut st);
        }
    }

    if let Some(raw_shared) = app.pending_shared_url.take() {
        let shared = crate::app::extract_shared_url(&raw_shared)
            .unwrap_or_else(|| raw_shared.trim().to_string());
        if !shared.is_empty() {
            let learning_language = crate::model::effective_learning_language(&app.data.prefs);
            let is_yt = crate::import_formats::is_youtube_url(&shared)
                && !shared.contains("/feeds/videos.xml");
            if is_yt {
                {
                    let mut st = state_lock();
                    st.active_source = ActiveSource::YouTube;
                    st.youtube_query = shared.clone();
                    st.custom_name.clear();
                    st.custom_filter.clear();
                    st.custom_error.clear();
                }
                if !offline_only {
                    start_custom_fetch(shared, ActiveSource::YouTube, learning_language);
                }
            } else {
                {
                    let mut st = state_lock();
                    st.active_source = ActiveSource::CustomUrl;
                    st.custom_url = shared.clone();
                    st.custom_name.clear();
                    st.custom_filter.clear();
                    st.custom_error.clear();
                }
                if !offline_only {
                    match normalize_custom_url(&shared) {
                        Ok(norm_url) => {
                            start_custom_fetch(norm_url, ActiveSource::CustomUrl, learning_language);
                        }
                        Err(e) => {
                            let mut st = state_lock();
                            st.custom_loaded_for = Some(ActiveSource::CustomUrl);
                            st.custom_searched = true;
                            st.custom_results = Arc::new(Vec::new());
                            st.custom_error = e;
                        }
                    }
                }
            }
        }
    }

    // --- Poll background workers -------------------------------------------
    let mut bulk_inserted = false;
    let mut bulk_sel_key: Option<String> = None;
    if let Some(outcome) = poll_pending(app) {
        let learning_language = outcome.learning_language;
        match outcome.payload {
            DownloadPayload::MediaWiki {
                book,
                content,
                images,
            } => {
                bulk_sel_key = Some(bulk_selection_key_mw(&book.id));
                let source_name = mediawiki_source_name(app, book.source);
                let book_id =
                    mediawiki_book_id(book.source, &book.api_lang, &book.mw_id, &learning_language);
                let src_url = format!(
                    "https://{}.{}/?curid={}",
                    book.api_lang,
                    mediawiki_domain(book.source),
                    book.mw_id
                );
                let profile_key = app.current_lang();
                if app.data.texts.iter().any(|t| {
                    text_matches_discover_lang(&t.language, &learning_language, &profile_key)
                        && (t.id == book_id
                            || t.id == book.id
                            || (!t.source_url.is_empty() && t.source_url == src_url))
                }) {
                    state_lock().status = tr(app, "discover.added", "In library");
                } else {
                    let title = if book.title.trim().is_empty() {
                        tr(app, "library.untitled", "Untitled")
                    } else {
                        clean_catalog_title(&book.title)
                    };
                    let now = now_iso();
                    let profile_key = app.current_lang();
                    let canonical_kind = match book.source {
                        MediaWikiSource::Wikipedia => "wikipedia".to_string(),
                        MediaWikiSource::Wikinews => "wikinews".to_string(),
                    };
                    if !images.is_empty() {
                        for img in &images {
                            let _ = app.store.write_book_image(&book_id, &img.name, &img.bytes);
                        }
                        crate::views::reader::invalidate_book_images(&book_id);
                    }
                    app.data.ensure_profile(&profile_key, &profile_key);
                    app.data.texts.push(TextDoc {
                        id: book_id,
                        title: title.clone(),
                        author: source_name,
                        language: profile_key,
                        level: "custom".to_string(),
                        tags: Vec::new(),
                        cover_url: book.cover_url.clone(),
                        content,
                        kind: canonical_kind,
                        created_at: now.clone(),
                        updated_at: now,
                        position_chars: 0,
                        source_path: String::new(),
                        source_url: src_url.clone(),
                        page_url: src_url,
                        blurb: book.summary.clone(),
                        gutenberg_id: None,
                        pdf_ocr_pages: Vec::new(),
                        pdf_ocr_engine: String::new(),
                        source: book.source.as_str().to_string(),
                        text_url: String::new(),
                        experimental: false,
                    });
                    bulk_inserted = true;
                    app.save();
                    if state_lock().bulk_total == 0 {
                        app.set_status(format!(
                            "{}: {}",
                            tr(app, "toast.textAdded", "Text added to library")
                                .trim_end_matches('.'),
                            title
                        ));
                    }
                }
            }
            DownloadPayload::Web {
                item,
                content,
                images,
            } => {
                bulk_sel_key = Some(bulk_selection_key_web(&item.id));
                if let Some(title) =
                    insert_web_article(app, &item, content, &images, &learning_language)
                {
                    bulk_inserted = true;
                    if state_lock().bulk_total == 0 {
                        app.set_status(format!(
                            "{}: {}",
                            tr(app, "toast.textAdded", "Text added to library")
                                .trim_end_matches('.'),
                            title
                        ));
                    }
                }
            }
        }
    }

    if state_lock().bulk_total > 0 {
        let mut st = state_lock();
        if bulk_inserted {
            st.bulk_added += 1;
            if let Some(key) = &bulk_sel_key {
                st.selected.remove(key);
            }
        }
        let failed = st.bulk_failed_pending;
        st.bulk_failed_pending = false;
        drop(st);
        if bulk_sel_key.is_some() || failed {
            process_next_bulk(app);
        }
    }

    let (is_searching, is_fetching_custom, is_downloading) = {
        let st = state_lock();
        (
            st.pending_search.is_some(),
            st.pending_custom_fetch.is_some(),
            st.pending_download.is_some(),
        )
    };
    if is_searching || is_fetching_custom || is_downloading {
        ui.ctx().request_repaint_after_secs(0.1);
    }

    let active_source = state_lock().active_source.clone();
    let active_mw = active_source.mediawiki();
    let edition_available = active_mw
        .map(|mw| mediawiki_edition_exists(mw, &language))
        .unwrap_or(true);
    let active_saved = match &active_source {
        ActiveSource::SavedCustom(id) => saved_sources.iter().find(|s| &s.id == id).cloned(),
        _ => None,
    };
    let active_source_label = match &active_source {
        ActiveSource::Wikipedia => mediawiki_source_name(app, MediaWikiSource::Wikipedia),
        ActiveSource::Wikinews => mediawiki_source_name(app, MediaWikiSource::Wikinews),
        ActiveSource::YouTube => tr(app, "discover.sourceYouTube", "YouTube video"),
        ActiveSource::CustomUrl => tr(app, "discover.sourceCustomUrl", "Web URL / Custom"),
        ActiveSource::SavedCustom(_) => active_saved
            .as_ref()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| tr(app, "discover.sourceCustomUrl", "Web URL / Custom")),
    };

    // Auto-load Wikipedia articles on open when online and empty.
    let mut auto_wiki_search = false;
    {
        let st = state_lock();
        if active_source == ActiveSource::Wikipedia
            && !st.searched
            && st.pending_search.is_none()
            && st.error_message.is_empty()
            && edition_available
            && !offline_only
        {
            auto_wiki_search = true;
        }
    }

    // --- Layout geometry ----------------------------------------------------
    let avail_discover = ui.available_width().max(240.0);
    let avail_h = ui.available_height().max(260.0);
    let max_discover_w = avail_discover.min(1380.0);
    let discover_pad = ((avail_discover - max_discover_w) * 0.5).max(0.0);
    let show_added_sidebar = avail_discover >= 960.0;
    let sidebar_gap = if show_added_sidebar { 14.0 } else { 0.0 };
    let sidebar_w = if show_added_sidebar { 290.0 } else { 0.0 };
    let main_w = (max_discover_w - sidebar_w - sidebar_gap)
        .max(320.0)
        .min(avail_discover);

    let mut search_clicked = auto_wiki_search;
    let mut custom_fetch_url: Option<(String, ActiveSource)> = None;
    let mut save_custom_source: Option<(String, String)> = None;
    let mut remove_custom_source_id: Option<String> = None;
    let mut download_mw_request: Option<(MediaWikiBook, String)> = None;
    let mut download_web_request: Option<(WebArticleItem, String)> = None;
    let mut add_inline_web: Option<(WebArticleItem, String, String)> = None;
    let mut load_more_clicked = false;
    let mut open_added_id: Option<String> = None;
    let mut remove_added_id: Option<String> = None;
    let learning_language_now = crate::model::effective_learning_language(&app.data.prefs);

    let (
        results,
        searched,
        results_source,
        has_more,
        error_banner,
        custom_results,
        custom_searched,
        custom_is_feed,
        custom_feed_url,
        custom_error,
        custom_filter_val,
        selected_snapshot,
        downloading_id,
        mut card_heights,
        mut card_heights_sig,
    ) = {
        let mut st = state_lock();
        (
            Arc::clone(&st.results),
            st.searched,
            st.results_source,
            st.has_more,
            st.error_message.clone(),
            Arc::clone(&st.custom_results),
            st.custom_searched,
            st.custom_is_feed,
            st.custom_feed_url.clone(),
            st.custom_error.clone(),
            st.custom_filter.clone(),
            st.selected.clone(),
            st.downloading_id.clone(),
            std::mem::take(&mut st.card_heights),
            st.card_heights_sig,
        )
    };
    let h_sig = ((main_w / 16.0).round() as i32, app.data.prefs.show_covers);
    if h_sig != card_heights_sig {
        card_heights.clear();
        card_heights_sig = h_sig;
    }
    let add_label_cached = tr(app, "discover.add", "Add");
    let add_label_font = egui::FontId::proportional(14.0);
    let add_label_w = ui
        .painter()
        .layout_no_wrap(
            add_label_cached.clone(),
            add_label_font.clone(),
            tokens.accent_ink,
        )
        .size()
        .x;

    ui.allocate_ui_with_layout(
        egui::vec2(avail_discover, avail_h),
        egui::Layout::left_to_right(egui::Align::Min),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if discover_pad > 0.0 {
                ui.add_space(discover_pad);
            }
            let compact_discover = app.compact_layout && !show_added_sidebar;
            let has_loaded_results = (active_mw.is_some() && !results.is_empty())
                || (active_mw.is_none() && !custom_results.is_empty());
            let mut render_main_column =
                |ui: &mut egui::Ui,
                 col_w: f32,
                 wrap_results_in_scroll: bool,
                 outer_viewport: Option<(egui::Rect, f32)>| {
                    let card_margin = if compact_discover {
                        egui::Margin::symmetric(10, 8)
                    } else {
                        egui::Margin::same(14)
                    };
                    let inner_w = (col_w - if compact_discover { 22.0 } else { 30.0 }).max(200.0);
                    egui::Frame::new()
                        .fill(tokens.panel)
                        .stroke(crate::app::glass_card_stroke(&tokens))
                        .corner_radius(egui::CornerRadius::same(if tokens.glass { 10 } else { 8 }))
                        .inner_margin(card_margin)
                        .show(ui, |ui| {
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);

                            let heading = match &active_source {
                                ActiveSource::Wikipedia | ActiveSource::Wikinews => tr_fmt(
                                    app,
                                    "discover.wikiHeading",
                                    "{source} search",
                                    &[("source", &active_source_label)],
                                ),
                                ActiveSource::YouTube => tr(
                                    app,
                                    "discover.youtubeHeading",
                                    "YouTube videos & subtitles",
                                ),
                                ActiveSource::CustomUrl => tr(
                                    app,
                                    "discover.customHeading",
                                    "Import from URL & custom sources",
                                ),
                                ActiveSource::SavedCustom(_) => active_source_label.clone(),
                            };
                            ui.label(
                                egui::RichText::new(heading)
                                    .strong()
                                    .font(crate::app::heading_font(
                                        if compact_discover { 15.5 } else { 17.0 },
                                        &app.data.prefs.theme,
                                    ))
                                    .size(if compact_discover { 15.5 } else { 17.0 })
                                    .color(tokens.ink),
                            );
                            let info_text = match &active_source {
                                ActiveSource::Wikipedia | ActiveSource::Wikinews => tr_fmt(
                                    app,
                                    "discover.wikiDescription",
                                    "Search {source} articles in your learning language. Once added, articles are saved locally for offline reading.",
                                    &[("source", &active_source_label)],
                                ),
                                ActiveSource::YouTube => tr(
                                    app,
                                    "discover.youtubeDescription",
                                    "Paste a YouTube video, channel, playlist link, or search phrase. Subtitles are fetched automatically and synced with the built-in player.",
                                ),
                                ActiveSource::CustomUrl => tr(
                                    app,
                                    "discover.customDescription",
                                    "Paste any web article, plain-text, YouTube, or RSS/Atom feed URL to read offline, or save favorite sites as reusable sources.",
                                ),
                                ActiveSource::SavedCustom(_) => active_saved
                                    .as_ref()
                                    .map(|s| s.url.clone())
                                    .unwrap_or_default(),
                            };
                            if !info_text.is_empty() && !(compact_discover && has_loaded_results) {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(info_text).small().color(tokens.muted),
                                    )
                                    .wrap(),
                                );
                            }
                            if offline_only {
                                ui.add_space(6.0);
                                egui::Frame::new()
                                    .fill(tokens.amber.gamma_multiply(0.14))
                                    .stroke(egui::Stroke::new(1.0, tokens.amber.gamma_multiply(0.5)))
                                    .corner_radius(egui::CornerRadius::same(6))
                                    .inner_margin(egui::Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(tr(
                                                    app,
                                                    "discover.offlineNotice",
                                                    "Offline-only mode is enabled in Settings. Disable it to search online or fetch URLs.",
                                                ))
                                                .small()
                                                .color(tokens.ink),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                            ui.add_space(8.0);

                            // Source (+ optional Wikinews Sort) selector row.
                            {
                                let clicked_source = std::cell::RefCell::new(None::<ActiveSource>);
                                let current_sort = state_lock().sort;
                                let picked_sort = std::cell::Cell::new(None::<DiscoverSort>);
                                let show_source_picker = |ui: &mut egui::Ui, width: f32| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            egui::RichText::new(tr(app, "discover.source", "Source"))
                                                .small()
                                                .strong()
                                                .color(tokens.muted),
                                        );
                                        egui::ComboBox::from_id_salt("discover-source")
                                            .selected_text(active_source_label.clone())
                                            .width(width)
                                            .show_ui(ui, |ui| {
                                                for (source, mw, key, fallback) in [
                                                    (
                                                        ActiveSource::Wikipedia,
                                                        MediaWikiSource::Wikipedia,
                                                        "discover.sourceWikipedia",
                                                        "Wikipedia",
                                                    ),
                                                    (
                                                        ActiveSource::Wikinews,
                                                        MediaWikiSource::Wikinews,
                                                        "discover.sourceWikinews",
                                                        "Wikinews",
                                                    ),
                                                ] {
                                                    let exists =
                                                        mediawiki_edition_exists(mw, &language);
                                                    let resp = ui.add_enabled_ui(exists, |ui| {
                                                        ui.selectable_label(
                                                            active_source == source,
                                                            tr(app, key, fallback),
                                                        )
                                                    });
                                                    if exists && resp.inner.clicked() {
                                                        *clicked_source.borrow_mut() = Some(source);
                                                    }
                                                }
                                                if ui
                                                    .selectable_label(
                                                        active_source == ActiveSource::YouTube,
                                                        tr(
                                                            app,
                                                            "discover.sourceYouTube",
                                                            "YouTube video",
                                                        ),
                                                    )
                                                    .clicked()
                                                {
                                                    *clicked_source.borrow_mut() =
                                                        Some(ActiveSource::YouTube);
                                                }
                                                if ui
                                                    .selectable_label(
                                                        active_source == ActiveSource::CustomUrl,
                                                        tr(
                                                            app,
                                                            "discover.sourceCustomUrl",
                                                            "Web URL / Custom",
                                                        ),
                                                    )
                                                    .clicked()
                                                {
                                                    *clicked_source.borrow_mut() =
                                                        Some(ActiveSource::CustomUrl);
                                                }
                                                if !saved_sources.is_empty() {
                                                    ui.separator();
                                                    for src in &saved_sources {
                                                        let target = ActiveSource::SavedCustom(
                                                            src.id.clone(),
                                                        );
                                                        if ui
                                                            .selectable_label(
                                                                active_source == target,
                                                                &src.name,
                                                            )
                                                            .on_hover_text(&src.url)
                                                            .clicked()
                                                        {
                                                            *clicked_source.borrow_mut() =
                                                                Some(target);
                                                        }
                                                    }
                                                }
                                            });
                                    });
                                };
                                let show_sort_picker = |ui: &mut egui::Ui, width: f32| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            egui::RichText::new(tr(app, "discover.sort", "Sort"))
                                                .small()
                                                .strong()
                                                .color(tokens.muted),
                                        );
                                        egui::ComboBox::from_id_salt("discover-sort")
                                            .selected_text(current_sort.label(app))
                                            .width(width)
                                            .show_ui(ui, |ui| {
                                                for opt in DiscoverSort::ALL {
                                                    if ui
                                                        .selectable_label(
                                                            current_sort == opt,
                                                            opt.label(app),
                                                        )
                                                        .clicked()
                                                    {
                                                        picked_sort.set(Some(opt));
                                                    }
                                                }
                                            });
                                    });
                                };
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(10.0, 6.0);
                                    let picker_w = inner_w.min(210.0);
                                    show_source_picker(ui, picker_w);
                                    if active_source == ActiveSource::Wikinews {
                                        show_sort_picker(ui, 136.0);
                                    }
                                });
                                if let Some(next_source) = clicked_source.into_inner() {
                                    if next_source != active_source {
                                        let saved_target_url = match &next_source {
                                            ActiveSource::SavedCustom(id) => saved_sources
                                                .iter()
                                                .find(|s| &s.id == id)
                                                .map(|s| s.url.clone()),
                                            _ => None,
                                        };
                                        {
                                            let mut st = state_lock();
                                            st.active_source = next_source.clone();
                                            if next_source == ActiveSource::Wikipedia {
                                                st.sort = DiscoverSort::Relevance;
                                            }
                                            st.selected.clear();
                                            st.status.clear();
                                            st.error_message.clear();
                                            st.custom_error.clear();
                                            st.custom_filter.clear();
                                            st.confirm_remove_source_id = None;
                                            if next_source.mediawiki().is_some() {
                                                reset_paging(&mut st);
                                            }
                                        }
                                        if let Some(url) = saved_target_url {
                                            if !offline_only {
                                                custom_fetch_url = Some((url, next_source));
                                            }
                                        } else if next_source.mediawiki().is_some() && !offline_only
                                        {
                                            search_clicked = true;
                                        }
                                    }
                                }
                                if let Some(sort) = picked_sort.take() {
                                    if sort != current_sort {
                                        {
                                            let mut st = state_lock();
                                            st.sort = sort;
                                            reset_paging(&mut st);
                                        }
                                        if !offline_only {
                                            search_clicked = true;
                                        }
                                    }
                                }
                            }

                            // --- Mode-specific controls --------------------
                            if let Some(_mw) = active_mw {
                                ui.add_space(4.0);
                                let filter_line = tr_fmt(
                                    app,
                                    "discover.wikiFilterLine",
                                    "Source: {source} · language: {lang}",
                                    &[("source", &active_source_label), ("lang", &wiki_api_lang)],
                                );
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(filter_line).small().color(tokens.muted),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(tr(
                                        app,
                                        "discover.wikiQueryLabel",
                                        "Search by title or topic",
                                    ))
                                    .small()
                                    .color(tokens.muted),
                                );
                                ui.add_space(4.0);
                                let mut st = state_lock();
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let search_label = tr(app, "discover.submit", "Search");
                                    let sfont = egui::FontId::proportional(14.5);
                                    let stw = ui
                                        .painter()
                                        .layout_no_wrap(
                                            search_label.clone(),
                                            sfont.clone(),
                                            tokens.accent_ink,
                                        )
                                        .size()
                                        .x;
                                    let btn_w = (stw + 46.0).max(96.0);
                                    let input_width = (inner_w - btn_w - 8.0).max(100.0);
                                    let search_id =
                                        ui.make_persistent_id("discover-search-input");
                                    let resp = ui.add_enabled(
                                        edition_available && !offline_only,
                                        egui::TextEdit::singleline(&mut st.query)
                                            .id(search_id)
                                            .hint_text(tr(
                                                app,
                                                "discover.wikiQueryPlaceholder",
                                                "e.g. Berlin, history, science…",
                                            ))
                                            .margin(egui::Margin {
                                                left: 8,
                                                right: 24,
                                                top: 5,
                                                bottom: 5,
                                            })
                                            .desired_width(input_width),
                                    );
                                    if edition_available
                                        && !offline_only
                                        && !app.sidebar_open
                                        && !app.quick_translator.open
                                        && !ui.ctx().egui_wants_keyboard_input()
                                        && ui.input(|i| {
                                            i.key_pressed(egui::Key::Slash)
                                                && !i.modifiers.shift
                                                && !i.modifiers.ctrl
                                                && !i.modifiers.command
                                                && !i.modifiers.alt
                                        })
                                    {
                                        resp.request_focus();
                                    }
                                    crate::app::paint_search_slash_badge(ui, resp.rect, &tokens);
                                    if edition_available
                                        && !offline_only
                                        && resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                    {
                                        search_clicked = true;
                                    }
                                    let sresp = ui.add_enabled(
                                        edition_available && !offline_only && !is_searching,
                                        egui::Button::new("")
                                            .fill(tokens.accent)
                                            .min_size(egui::vec2(btn_w, 34.0)),
                                    );
                                    let sstart = sresp.rect.center().x - (15.0 + 6.0 + stw) * 0.5;
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        egui::pos2(sstart + 7.5, sresp.rect.center().y),
                                        15.0,
                                        crate::svg_assets::UiIcon::Search,
                                        tokens.accent_ink,
                                    );
                                    ui.painter().text(
                                        egui::pos2(sstart + 21.0, sresp.rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        search_label,
                                        sfont,
                                        tokens.accent_ink,
                                    );
                                    if sresp.clicked() {
                                        search_clicked = true;
                                    }
                                });
                            } else if active_source == ActiveSource::YouTube {
                                ui.add_space(8.0);
                                let (yt_fetch_opt, yt_save_opt) = {
                                    let mut st = state_lock();
                                    let mut do_fetch = None;
                                    let mut do_save = None;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        let fetch_label = tr(
                                            app,
                                            "discover.youtubeSearchBtn",
                                            "Search / Fetch",
                                        );
                                        let ffont = egui::FontId::proportional(14.5);
                                        let ftw = ui
                                            .painter()
                                            .layout_no_wrap(
                                                fetch_label.clone(),
                                                ffont,
                                                tokens.accent_ink,
                                            )
                                            .size()
                                            .x;
                                        let btn_w = (ftw + 32.0).clamp(96.0, (inner_w * 0.48).max(96.0));
                                        let input_w = (inner_w - btn_w - 8.0).max(80.0);
                                        let yt_hint = tr(
                                            app,
                                            "discover.youtubePlaceholder",
                                            "YouTube URL, @channel, playlist, or search…",
                                        );
                                        let resp = ui.add_enabled(
                                            !offline_only,
                                            egui::TextEdit::singleline(&mut st.youtube_query)
                                                .id(egui::Id::unique("discover-youtube-input"))
                                                .hint_text(yt_hint)
                                                .desired_width(input_w),
                                        );
                                        if !offline_only
                                            && resp.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                        {
                                            do_fetch = Some(st.youtube_query.clone());
                                        }
                                        if ui
                                            .add_enabled(
                                                !offline_only && !is_fetching_custom,
                                                egui::Button::new(
                                                    egui::RichText::new(fetch_label)
                                                        .strong()
                                                        .color(tokens.accent_ink),
                                                )
                                                .fill(tokens.accent)
                                                .min_size(egui::vec2(btn_w, 34.0)),
                                            )
                                            .clicked()
                                        {
                                            do_fetch = Some(st.youtube_query.clone());
                                        }
                                    });
                                    let trimmed_yt = st.youtube_query.trim().to_string();
                                    let is_handle = trimmed_yt.starts_with('@')
                                        && trimmed_yt.len() > 1
                                        && !trimmed_yt.chars().any(char::is_whitespace);
                                    let is_channel_or_playlist = is_handle
                                        || (crate::import_formats::is_youtube_url(&trimmed_yt)
                                            && crate::import_formats::extract_youtube_video_id(
                                                &trimmed_yt,
                                            )
                                            .is_none());
                                    if is_channel_or_playlist {
                                        ui.add_space(6.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                                            let name_w = (inner_w - 170.0).clamp(140.0, 280.0);
                                            ui.add(
                                                egui::TextEdit::singleline(&mut st.custom_name)
                                                    .id(egui::Id::unique("discover-yt-source-name"))
                                                    .hint_text(tr(
                                                        app,
                                                        "discover.customSourceNamePlaceholder",
                                                        "Source name (optional)",
                                                    ))
                                                    .desired_width(name_w),
                                            );
                                            if ui
                                                .button(tr(
                                                    app,
                                                    "discover.customSaveSource",
                                                    "Save source",
                                                ))
                                                .clicked()
                                            {
                                                let save_url = if is_handle {
                                                    format!("https://www.youtube.com/{trimmed_yt}")
                                                } else {
                                                    st.youtube_query.clone()
                                                };
                                                do_save = Some((save_url, st.custom_name.clone()));
                                            }
                                        });
                                    }
                                    if custom_is_feed && custom_results.len() > 1 {
                                        ui.add_space(6.0);
                                        ui.add(
                                            egui::TextEdit::singleline(&mut st.custom_filter)
                                                .id(egui::Id::unique("discover-yt-filter"))
                                                .hint_text(tr(
                                                    app,
                                                    "discover.customFilterPlaceholder",
                                                    "Filter loaded articles…",
                                                ))
                                                .desired_width(inner_w.min(360.0)),
                                        );
                                    }
                                    (do_fetch, do_save)
                                };
                                if let Some(q) = yt_fetch_opt {
                                    custom_fetch_url = Some((q, ActiveSource::YouTube));
                                }
                                if let Some(pair) = yt_save_opt {
                                    save_custom_source = Some(pair);
                                }
                            } else if active_source == ActiveSource::CustomUrl {
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(tr(
                                        app,
                                        "discover.customUrlLabel",
                                        "Website or RSS/Atom feed URL",
                                    ))
                                    .small()
                                    .color(tokens.muted),
                                );
                                ui.add_space(4.0);
                                let (fetch_url_opt, save_opt) = {
                                    let mut st = state_lock();
                                    let mut do_fetch = None;
                                    let mut do_save = None;
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        let fetch_label = tr(app, "discover.customFetch", "Fetch");
                                        let ffont = egui::FontId::proportional(14.5);
                                        let ftw = ui
                                            .painter()
                                            .layout_no_wrap(
                                                fetch_label.clone(),
                                                ffont.clone(),
                                                tokens.accent_ink,
                                            )
                                            .size()
                                            .x;
                                        let btn_w = (ftw + 36.0).clamp(84.0, (inner_w * 0.45).max(84.0));
                                        let input_w = (inner_w - btn_w - 8.0).max(80.0);
                                        let resp = ui.add_enabled(
                                            !offline_only,
                                            egui::TextEdit::singleline(&mut st.custom_url)
                                                .id(egui::Id::unique("discover-custom-url-input"))
                                                .hint_text(tr(
                                                    app,
                                                    "discover.customUrlPlaceholder",
                                                    "https://example.com/article or RSS feed URL…",
                                                ))
                                                .desired_width(input_w),
                                        );
                                        if !offline_only
                                            && resp.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                        {
                                            do_fetch = Some(st.custom_url.clone());
                                        }
                                        let bresp = ui.add_enabled(
                                            !offline_only && !is_fetching_custom,
                                            egui::Button::new(
                                                egui::RichText::new(fetch_label)
                                                    .strong()
                                                    .color(tokens.accent_ink),
                                            )
                                            .fill(tokens.accent)
                                            .min_size(egui::vec2(btn_w, 34.0)),
                                        );
                                        if bresp.clicked() {
                                            do_fetch = Some(st.custom_url.clone());
                                        }
                                    });
                                    ui.add_space(6.0);
                                    let url_valid = normalize_custom_url(&st.custom_url).is_ok();
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                                        let name_w = (inner_w - 160.0).clamp(140.0, 280.0);
                                        ui.add(
                                            egui::TextEdit::singleline(&mut st.custom_name)
                                                .id(egui::Id::unique("discover-custom-source-name"))
                                                .hint_text(tr(
                                                    app,
                                                    "discover.customSourceNamePlaceholder",
                                                    "Source name (optional)",
                                                ))
                                                .desired_width(name_w),
                                        );
                                        if ui
                                            .add_enabled(
                                                url_valid,
                                                egui::Button::new(tr(
                                                    app,
                                                    "discover.customSaveSource",
                                                    "Save source",
                                                )),
                                            )
                                            .clicked()
                                        {
                                            do_save =
                                                Some((st.custom_url.clone(), st.custom_name.clone()));
                                        }
                                    });
                                    if custom_is_feed && custom_results.len() > 1 {
                                        ui.add_space(6.0);
                                        ui.add(
                                            egui::TextEdit::singleline(&mut st.custom_filter)
                                                .id(egui::Id::unique("discover-custom-filter"))
                                                .hint_text(tr(
                                                    app,
                                                    "discover.customFilterPlaceholder",
                                                    "Filter loaded articles…",
                                                ))
                                                .desired_width(inner_w.min(360.0)),
                                        );
                                    }
                                    (do_fetch, do_save)
                                };
                                if let Some(u) = fetch_url_opt {
                                    custom_fetch_url = Some((u, ActiveSource::CustomUrl));
                                }
                                if let Some(pair) = save_opt {
                                    save_custom_source = Some(pair);
                                }
                                if let Some(feed_url) = &custom_feed_url {
                                    ui.add_space(8.0);
                                    egui::Frame::new()
                                        .fill(tokens.accent.gamma_multiply(0.14))
                                        .stroke(egui::Stroke::new(
                                            1.0,
                                            tokens.accent.gamma_multiply(0.45),
                                        ))
                                        .corner_radius(egui::CornerRadius::same(6))
                                        .inner_margin(egui::Margin::symmetric(10, 6))
                                        .show(ui, |ui| {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.label(
                                                    egui::RichText::new(tr(
                                                        app,
                                                        "discover.customFeedDetected",
                                                        "RSS/Atom feed detected on this site",
                                                    ))
                                                    .small()
                                                    .color(tokens.ink),
                                                );
                                                if ui
                                                    .add_enabled(
                                                        !offline_only && !is_fetching_custom,
                                                        egui::Button::new(tr(
                                                            app,
                                                            "discover.customBrowseFeed",
                                                            "Browse feed articles",
                                                        )),
                                                    )
                                                    .clicked()
                                                {
                                                    state_lock().custom_url = feed_url.clone();
                                                    custom_fetch_url = Some((
                                                        feed_url.clone(),
                                                        ActiveSource::CustomUrl,
                                                    ));
                                                }
                                            });
                                        });
                                }
                            } else if let Some(saved) = &active_saved {
                                ui.add_space(6.0);
                                let armed_id = state_lock().confirm_remove_source_id.clone();
                                let armed = armed_id.as_deref() == Some(saved.id.as_str());
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                                    if custom_is_feed && custom_results.len() > 1 {
                                        let mut st = state_lock();
                                        ui.add(
                                            egui::TextEdit::singleline(&mut st.custom_filter)
                                                .id(egui::Id::unique("discover-saved-filter"))
                                                .hint_text(tr(
                                                    app,
                                                    "discover.customFilterPlaceholder",
                                                    "Filter loaded articles…",
                                                ))
                                                .desired_width(inner_w.min(280.0)),
                                        );
                                    }
                                    if ui
                                        .add_enabled(
                                            !offline_only && !is_fetching_custom,
                                            egui::Button::new(tr(
                                                app,
                                                "discover.customRefresh",
                                                "Refresh",
                                            )),
                                        )
                                        .clicked()
                                    {
                                        custom_fetch_url =
                                            Some((saved.url.clone(), active_source.clone()));
                                    }
                                    if armed {
                                        if ui
                                            .button(
                                                egui::RichText::new(tr_confirm(app))
                                                    .color(tokens.red),
                                            )
                                            .clicked()
                                        {
                                            remove_custom_source_id = Some(saved.id.clone());
                                        }
                                        if ui.button(tr_cancel(app)).clicked() {
                                            state_lock().confirm_remove_source_id = None;
                                        }
                                    } else if ui
                                        .button(
                                            egui::RichText::new(tr(
                                                app,
                                                "discover.customRemoveSource",
                                                "Remove source",
                                            ))
                                            .color(tokens.red),
                                        )
                                        .clicked()
                                    {
                                        state_lock().confirm_remove_source_id =
                                            Some(saved.id.clone());
                                    }
                                });
                            }

                            // Spinners / status line
                            if is_searching {
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new());
                                    ui.label(tr_fmt(
                                        app,
                                        "discover.wikiSearching",
                                        "Searching {source}…",
                                        &[("source", &active_source_label)],
                                    ));
                                });
                            }
                            if is_fetching_custom {
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new());
                                    ui.label(tr(app, "discover.downloading", "Downloading…"));
                                });
                            }
                            if is_downloading {
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new());
                                    ui.label(tr(app, "discover.downloading", "Downloading…"));
                                });
                            }
                            {
                                let status = state_lock().status.clone();
                                if !status.is_empty() {
                                    ui.add_space(6.0);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(status).small().color(tokens.muted),
                                        )
                                        .wrap(),
                                    );
                                }
                            }

                            // Bulk selection controls (MediaWiki results or RSS/Atom feed).
                            let (sel_prefix, has_bulk_list) = if active_mw.is_some() {
                                ("mw:", !results.is_empty())
                            } else {
                                ("web:", custom_is_feed && custom_results.len() > 1)
                            };
                            if has_bulk_list {
                                let (sel_count, bulk_running) = {
                                    let st = state_lock();
                                    let cnt = st
                                        .selected
                                        .iter()
                                        .filter(|k| k.starts_with(sel_prefix))
                                        .count();
                                    (cnt, st.bulk_total > 0)
                                };
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                                    if ui
                                        .add_enabled(
                                            !bulk_running,
                                            egui::Button::new(tr(
                                                app,
                                                "discover.selectAll",
                                                "Select all",
                                            )),
                                        )
                                        .clicked()
                                    {
                                        let mut st = state_lock();
                                        if sel_prefix == "mw:" {
                                            let ids: Vec<String> = st
                                                .results
                                                .iter()
                                                .map(|b| bulk_selection_key_mw(&b.id))
                                                .collect();
                                            st.selected.extend(ids);
                                        } else {
                                            let ids: Vec<String> = st
                                                .custom_results
                                                .iter()
                                                .map(|b| bulk_selection_key_web(&b.id))
                                                .collect();
                                            st.selected.extend(ids);
                                        }
                                    }
                                    if ui
                                        .add_enabled(
                                            !bulk_running && sel_count > 0,
                                            egui::Button::new(tr(
                                                app,
                                                "discover.clearSelection",
                                                "Clear",
                                            )),
                                        )
                                        .clicked()
                                    {
                                        state_lock()
                                            .selected
                                            .retain(|k| !k.starts_with(sel_prefix));
                                    }
                                    if ui
                                        .add_enabled(
                                            !bulk_running && sel_count > 0 && !is_downloading,
                                            egui::Button::new(
                                                egui::RichText::new(tr(
                                                    app,
                                                    "discover.addSelected",
                                                    "Add selected",
                                                ))
                                                .strong()
                                                .color(tokens.accent_ink),
                                            )
                                            .fill(tokens.accent),
                                        )
                                        .clicked()
                                    {
                                        start_bulk(app);
                                    }
                                    if sel_count == 0 && !compact_discover {
                                        ui.label(
                                            egui::RichText::new(tr(
                                                app,
                                                "discover.wikiSelectionHint",
                                                "Tick articles to add several at once.",
                                            ))
                                            .small()
                                            .color(tokens.muted),
                                        );
                                    }
                                });
                            }
                        });

                    ui.add_space(if compact_discover { 8.0 } else { 10.0 });

                    // --- Results body (inner ScrollArea on desktop; outer ScrollArea on mobile) ---
                    let mut render_results_inner =
                        |ui: &mut egui::Ui, viewport: egui::Rect, scroll_origin_y: f32| {
                            const CARD_GAP: f32 = 10.0;
                            const OVERSCAN: f32 = 280.0;
                            let card_inner_w = if compact_discover {
                                (col_w - 26.0)
                                    .min((ui.available_width() - 22.0).max(200.0))
                                    .max(200.0)
                            } else {
                                (col_w - 44.0)
                                    .min((ui.available_width() - 32.0).max(200.0))
                                    .max(200.0)
                            };
                            if let Some(current_mw) = active_mw {
                                if !error_banner.is_empty() && !is_searching {
                                    egui::Frame::new()
                                        .fill(tokens.red.gamma_multiply(0.14))
                                        .stroke(egui::Stroke::new(
                                            1.0,
                                            tokens.red.gamma_multiply(0.6),
                                        ))
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .inner_margin(egui::Margin::same(12))
                                        .show(ui, |ui| {
                                            ui.set_width(card_inner_w);
                                            ui.horizontal_wrapped(|ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&error_banner)
                                                            .color(tokens.ink),
                                                    )
                                                    .wrap(),
                                                );
                                                if edition_available
                                                    && !offline_only
                                                    && ui
                                                        .button(tr(app, "discover.retry", "Retry"))
                                                        .clicked()
                                                {
                                                    state_lock().retry_requested = true;
                                                    ui.ctx().request_repaint();
                                                }
                                            });
                                        });
                                    ui.add_space(10.0);
                                }

                                if !edition_available {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "No Wikipedia or Wikinews edition is available for “{language}”."
                                        ))
                                        .color(tokens.muted),
                                    );
                                } else if results_source != Some(current_mw) || !searched {
                                    if !is_searching && !offline_only {
                                        let prompt = tr_fmt(
                                            app,
                                            "discover.wikiEmptyPrompt",
                                            "Enter a phrase and click “Search” (or leave empty for random articles) to query {source}.",
                                            &[("source", &active_source_label)],
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(prompt).color(tokens.muted),
                                            )
                                            .wrap(),
                                        );
                                    }
                                } else if results.is_empty() {
                                    if !is_searching {
                                        ui.label(tr(
                                            app,
                                            "discover.noResults",
                                            "No results for the given phrase.",
                                        ));
                                    }
                                } else {
                                    let profile_key_now = app.current_lang();
                                    ui.scope(|ui| {
                                        let orig_spacing = ui.spacing().item_spacing;
                                        ui.spacing_mut().item_spacing.y = 0.0;
                                        for book in results.iter() {
                                            let cache_key = format!("mw:{}", book.id);
                                            let est_h = card_heights
                                                .get(&cache_key)
                                                .copied()
                                                .unwrap_or(176.0);
                                            let row_top = ui.cursor().top() - scroll_origin_y;
                                            let visible = row_top + est_h >= viewport.top() - OVERSCAN
                                                && row_top <= viewport.bottom() + OVERSCAN;
                                            if !visible {
                                                ui.add_space(est_h + CARD_GAP);
                                                continue;
                                            }
                                            let stored_id = mediawiki_book_id(
                                                book.source,
                                                &book.api_lang,
                                                &book.mw_id,
                                                &learning_language_now,
                                            );
                                            let src_url = format!(
                                                "https://{}.{}/?curid={}",
                                                book.api_lang,
                                                mediawiki_domain(book.source),
                                                book.mw_id
                                            );
                                            let existing_doc_id = app
                                                .data
                                                .texts
                                                .iter()
                                                .find(|t| {
                                                    text_matches_discover_lang(
                                                        &t.language,
                                                        &learning_language_now,
                                                        &profile_key_now,
                                                    ) && (t.id == stored_id
                                                        || t.id == book.id
                                                        || (!t.source_url.is_empty()
                                                            && t.source_url == src_url))
                                                })
                                                .map(|t| t.id.clone());
                                            let this_downloading =
                                                downloading_id.as_deref() == Some(book.id.as_str());
                                            let source_name = mediawiki_source_name(app, book.source);
                                            let sel_key = bulk_selection_key_mw(&book.id);
                                            let mut checked = selected_snapshot.contains(&sel_key);
                                            let has_cover = app.data.prefs.show_covers
                                                && !book.cover_url.trim().is_empty();
                                            let cb_size = if cfg!(target_os = "android") {
                                                42.0
                                            } else {
                                                26.0
                                            };
                                            let badge_text = format!("{source_name} · {}", book.api_lang);
                                            let actual_h = ui
                                                .push_id(&cache_key, |ui| {
                                                    ui.spacing_mut().item_spacing = orig_spacing;
                                                    let resp = egui::Frame::new()
                                                        .fill(tokens.panel)
                                                        .stroke(crate::app::glass_card_stroke(&tokens))
                                                        .corner_radius(egui::CornerRadius::same(
                                                            if tokens.glass { 10 } else { 8 },
                                                        ))
                                                        .inner_margin(egui::Margin::same(14))
                                                        .show(ui, |ui| {
                                                            ui.set_width(card_inner_w);
                                                            ui.set_max_width(card_inner_w);
                                                            ui.horizontal_top(|ui| {
                                                                let item_gap = ui.spacing().item_spacing.x;
                                                                let left_w = cb_size
                                                                    + item_gap
                                                                    + if has_cover {
                                                                        64.0 + 12.0 + item_gap
                                                                    } else {
                                                                        0.0
                                                                    }
                                                                    + 6.0;
                                                                let text_w = (card_inner_w - left_w).max(96.0);
                                                                ui.allocate_ui_with_layout(
                                                                    egui::vec2(cb_size, cb_size),
                                                                    egui::Layout::centered_and_justified(
                                                                        egui::Direction::LeftToRight,
                                                                    ),
                                                                    |ui| {
                                                                        if ui.checkbox(&mut checked, "").changed()
                                                                        {
                                                                            let mut st = state_lock();
                                                                            if checked {
                                                                                st.selected
                                                                                    .insert(sel_key.clone());
                                                                            } else {
                                                                                st.selected.remove(&sel_key);
                                                                            }
                                                                        }
                                                                    },
                                                                );
                                                                draw_cover_tile(
                                                                    ui,
                                                                    &book.cover_url,
                                                                    app.data.prefs.show_covers,
                                                                );
                                                                ui.add_space(6.0);
                                                                ui.vertical(|ui| {
                                                                    ui.set_width(text_w);
                                                                    ui.set_max_width(text_w);
                                                                    ui.add(
                                                                        egui::Label::new(
                                                                            egui::RichText::new(
                                                                                if book.title.trim().is_empty() {
                                                                                    "—"
                                                                                } else {
                                                                                    book.title.as_str()
                                                                                },
                                                                            )
                                                                            .strong()
                                                                            .font(crate::app::heading_font(
                                                                                16.0,
                                                                                &app.data.prefs.theme,
                                                                            ))
                                                                            .size(16.0)
                                                                            .color(tokens.ink),
                                                                        )
                                                                        .wrap(),
                                                                    );
                                                                    ui.add_space(3.0);
                                                                    paint_meta_badge(ui, &tokens, &badge_text);
                                                                    if !book.summary.is_empty() {
                                                                        ui.add_space(5.0);
                                                                        ui.add(
                                                                            egui::Label::new(
                                                                                egui::RichText::new(
                                                                                    &book.summary,
                                                                                )
                                                                                .small()
                                                                                .color(tokens.muted),
                                                                            )
                                                                            .wrap(),
                                                                        );
                                                                    }
                                                                    ui.add_space(8.0);
                                                                    ui.horizontal_wrapped(|ui| {
                                                                        if let Some(doc_id) = existing_doc_id {
                                                                            ui.add_enabled(
                                                                                false,
                                                                                egui::Button::new(tr(
                                                                                    app,
                                                                                    "discover.added",
                                                                                    "In library",
                                                                                )),
                                                                            );
                                                                            if ui
                                                                                .button(tr(
                                                                                    app,
                                                                                    "discover.open",
                                                                                    "Open",
                                                                                ))
                                                                                .clicked()
                                                                            {
                                                                                open_added_id = Some(doc_id);
                                                                            }
                                                                        } else if this_downloading {
                                                                            ui.add_enabled(
                                                                                false,
                                                                                egui::Button::new(tr(
                                                                                    app,
                                                                                    "discover.downloading",
                                                                                    "Downloading…",
                                                                                )),
                                                                            );
                                                                        } else if paint_add_button(
                                                                            ui,
                                                                            &tokens,
                                                                            &add_label_cached,
                                                                            &add_label_font,
                                                                            add_label_w,
                                                                            !is_downloading && !offline_only,
                                                                        ) {
                                                                            download_mw_request = Some((
                                                                                book.clone(),
                                                                                learning_language_now.clone(),
                                                                            ));
                                                                        }
                                                                    });
                                                                });
                                                            });
                                                        });
                                                    resp.response.rect.height()
                                                })
                                                .inner;
                                            card_heights.insert(cache_key, actual_h.max(48.0));
                                            ui.add_space(CARD_GAP);
                                        }
                                    });
                                    if has_more {
                                        if ui
                                            .add_enabled(
                                                !is_searching && !offline_only,
                                                egui::Button::new(tr(
                                                    app,
                                                    "discover.loadMore",
                                                    "Load more",
                                                )),
                                            )
                                            .clicked()
                                        {
                                            load_more_clicked = true;
                                        }
                                        ui.add_space(10.0);
                                    }
                                }
                            } else {
                                // Custom URL / RSS feed / Saved custom source results.
                                if !custom_error.is_empty() && !is_fetching_custom {
                                    egui::Frame::new()
                                        .fill(tokens.red.gamma_multiply(0.14))
                                        .stroke(egui::Stroke::new(
                                            1.0,
                                            tokens.red.gamma_multiply(0.6),
                                        ))
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .inner_margin(egui::Margin::same(12))
                                        .show(ui, |ui| {
                                            ui.set_width(card_inner_w);
                                            ui.horizontal_wrapped(|ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&custom_error)
                                                            .color(tokens.ink),
                                                    )
                                                    .wrap(),
                                                );
                                                let retry_url = match &active_saved {
                                                    Some(s) => s.url.clone(),
                                                    None if active_source
                                                        == ActiveSource::YouTube =>
                                                    {
                                                        state_lock().youtube_query.clone()
                                                    }
                                                    None => state_lock().custom_url.clone(),
                                                };
                                                if !offline_only
                                                    && !retry_url.trim().is_empty()
                                                    && ui
                                                        .button(tr(app, "discover.retry", "Retry"))
                                                        .clicked()
                                                {
                                                    custom_fetch_url =
                                                        Some((retry_url, active_source.clone()));
                                                }
                                            });
                                        });
                                    ui.add_space(10.0);
                                }
                                let loaded_matches =
                                    state_lock().custom_loaded_for.as_ref() == Some(&active_source);
                                if !loaded_matches || !custom_searched {
                                    if !is_fetching_custom {
                                        let empty_desc = if active_source == ActiveSource::YouTube {
                                            tr(
                                                app,
                                                "discover.youtubeDescription",
                                                "Paste a YouTube video, @channel, or playlist URL, or search videos to read their captions.",
                                            )
                                        } else {
                                            tr(
                                                app,
                                                "discover.customDescription",
                                                "Paste any web article, plain-text, or RSS/Atom feed URL to read offline, or save favorite sites as reusable sources.",
                                            )
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(empty_desc).color(tokens.muted),
                                            )
                                            .wrap(),
                                        );
                                    }
                                } else if custom_results.is_empty() {
                                    if !is_fetching_custom && custom_error.is_empty() {
                                        ui.label(tr(
                                            app,
                                            "discover.noResults",
                                            "No results for the given phrase.",
                                        ));
                                    }
                                } else {
                                    let filter_q = custom_filter_val.trim().to_lowercase();
                                    let filtered: Vec<&WebArticleItem> = custom_results
                                        .iter()
                                        .filter(|it| {
                                            filter_q.is_empty()
                                                || it.title.to_lowercase().contains(&filter_q)
                                                || it.summary.to_lowercase().contains(&filter_q)
                                        })
                                        .collect();
                                    if filtered.is_empty() {
                                        ui.label(tr(
                                            app,
                                            "discover.noResults",
                                            "No results for the given phrase.",
                                        ));
                                    }
                                    let show_checkbox = custom_is_feed && custom_results.len() > 1;
                                    let profile_key_now = app.current_lang();
                                    ui.scope(|ui| {
                                        let orig_spacing = ui.spacing().item_spacing;
                                        ui.spacing_mut().item_spacing.y = 0.0;
                                        for item in filtered {
                                            let cache_key = format!("web:{}", item.id);
                                            let est_h = card_heights
                                                .get(&cache_key)
                                                .copied()
                                                .unwrap_or(176.0);
                                            let row_top = ui.cursor().top() - scroll_origin_y;
                                            let visible = row_top + est_h >= viewport.top() - OVERSCAN
                                                && row_top <= viewport.bottom() + OVERSCAN;
                                            if !visible {
                                                ui.add_space(est_h + CARD_GAP);
                                                continue;
                                            }
                                            let canonical_url = canonical_web_url(item);
                                            let book_id = web_article_book_id(
                                                &canonical_url,
                                                &learning_language_now,
                                            );
                                            let existing_doc_id = app
                                                .data
                                                .texts
                                                .iter()
                                                .find(|t| {
                                                    text_matches_discover_lang(
                                                        &t.language,
                                                        &learning_language_now,
                                                        &profile_key_now,
                                                    ) && (t.id == book_id
                                                        || (!canonical_url.is_empty()
                                                            && !t.source_url.is_empty()
                                                            && t.source_url == canonical_url))
                                                })
                                                .map(|t| t.id.clone());
                                            let this_downloading =
                                                downloading_id.as_deref() == Some(item.id.as_str());
                                            let sel_key = bulk_selection_key_web(&item.id);
                                            let mut checked = selected_snapshot.contains(&sel_key);
                                            let has_cover = app.data.prefs.show_covers
                                                && !item.cover_url.trim().is_empty();
                                            let cb_size = if cfg!(target_os = "android") {
                                                42.0
                                            } else {
                                                26.0
                                            };
                                            let actual_h = ui
                                                .push_id(&cache_key, |ui| {
                                                    ui.spacing_mut().item_spacing = orig_spacing;
                                                    let resp = egui::Frame::new()
                                                        .fill(tokens.panel)
                                                        .stroke(crate::app::glass_card_stroke(&tokens))
                                                        .corner_radius(egui::CornerRadius::same(
                                                            if tokens.glass { 10 } else { 8 },
                                                        ))
                                                        .inner_margin(egui::Margin::same(14))
                                                        .show(ui, |ui| {
                                                            ui.set_width(card_inner_w);
                                                            ui.set_max_width(card_inner_w);
                                                            ui.horizontal_top(|ui| {
                                                                let item_gap = ui.spacing().item_spacing.x;
                                                                let cover_w: f32 = if item.is_youtube {
                                                                    if card_inner_w < 340.0 {
                                                                        80.0
                                                                    } else {
                                                                        108.0
                                                                    }
                                                                } else {
                                                                    64.0
                                                                };
                                                                let cover_h = (cover_w * 62.0 / 108.0).round();
                                                                let left_w = if show_checkbox {
                                                                    cb_size + item_gap
                                                                } else {
                                                                    0.0
                                                                } + if has_cover {
                                                                    cover_w + 12.0 + item_gap
                                                                } else {
                                                                    0.0
                                                                } + 6.0;
                                                                let text_w = (card_inner_w - left_w).max(96.0);
                                                                if show_checkbox {
                                                                    ui.allocate_ui_with_layout(
                                                                        egui::vec2(cb_size, cb_size),
                                                                        egui::Layout::centered_and_justified(
                                                                            egui::Direction::LeftToRight,
                                                                        ),
                                                                        |ui| {
                                                                            if ui
                                                                                .checkbox(&mut checked, "")
                                                                                .changed()
                                                                            {
                                                                                let mut st = state_lock();
                                                                                if checked {
                                                                                    st.selected.insert(
                                                                                        sel_key.clone(),
                                                                                    );
                                                                                } else {
                                                                                    st.selected
                                                                                        .remove(&sel_key);
                                                                                }
                                                                            }
                                                                        },
                                                                    );
                                                                }
                                                                if item.is_youtube
                                                                    && app.data.prefs.show_covers
                                                                    && !item.cover_url.trim().is_empty()
                                                                {
                                                                    let (rect, _) = ui.allocate_exact_size(
                                                                        egui::vec2(cover_w, cover_h),
                                                                        egui::Sense::hover(),
                                                                    );
                                                                    ui.painter().rect_filled(
                                                                        rect,
                                                                        egui::CornerRadius::same(6),
                                                                        egui::Color32::from_white_alpha(12),
                                                                    );
                                                                    crate::views::flashcards::paint_cover_image(
                                                                        ui,
                                                                        &item.cover_url,
                                                                        rect,
                                                                    );
                                                                    ui.add_space(12.0);
                                                                } else {
                                                                    draw_cover_tile(
                                                                        ui,
                                                                        &item.cover_url,
                                                                        app.data.prefs.show_covers,
                                                                    );
                                                                }
                                                                ui.add_space(6.0);
                                                                ui.vertical(|ui| {
                                                                    ui.set_width(text_w);
                                                                    ui.set_max_width(text_w);
                                                                    ui.add(
                                                                        egui::Label::new(
                                                                            egui::RichText::new(&item.title)
                                                                                .strong()
                                                                                .font(crate::app::heading_font(
                                                                                    16.0,
                                                                                    &app.data.prefs.theme,
                                                                                ))
                                                                                .size(16.0)
                                                                                .color(tokens.ink),
                                                                        )
                                                                        .wrap(),
                                                                    );
                                                                    ui.add_space(3.0);
                                                                    ui.horizontal_wrapped(|ui| {
                                                                        ui.spacing_mut().item_spacing.x = 6.0;
                                                                        if item.is_youtube {
                                                                            paint_meta_badge(
                                                                                ui, &tokens, "YouTube",
                                                                            );
                                                                        }
                                                                        paint_meta_badge(
                                                                            ui,
                                                                            &tokens,
                                                                            &item.source_label,
                                                                        );
                                                                        if let Some(dur) = item.duration_secs {
                                                                            paint_meta_badge(
                                                                                ui,
                                                                                &tokens,
                                                                                &format_yt_duration(dur),
                                                                            );
                                                                        }
                                                                        if item.word_count > 0 {
                                                                            let wc_txt = tr_fmt(
                                                                                app,
                                                                                "discover.customWords",
                                                                                "{n} words",
                                                                                &[(
                                                                                    "n",
                                                                                    &item.word_count.to_string(),
                                                                                )],
                                                                            );
                                                                            paint_meta_badge(
                                                                                ui, &tokens, &wc_txt,
                                                                            );
                                                                        }
                                                                    });
                                                                    if !item.summary.is_empty() {
                                                                        ui.add_space(5.0);
                                                                        ui.add(
                                                                            egui::Label::new(
                                                                                egui::RichText::new(
                                                                                    &item.summary,
                                                                                )
                                                                                .small()
                                                                                .color(tokens.muted),
                                                                            )
                                                                            .wrap(),
                                                                        );
                                                                    }
                                                                    ui.add_space(8.0);
                                                                    ui.horizontal_wrapped(|ui| {
                                                                        if let Some(doc_id) = existing_doc_id {
                                                                            ui.add_enabled(
                                                                                false,
                                                                                egui::Button::new(tr(
                                                                                    app,
                                                                                    "discover.added",
                                                                                    "In library",
                                                                                )),
                                                                            );
                                                                            if ui
                                                                                .button(tr(
                                                                                    app,
                                                                                    "discover.open",
                                                                                    "Open",
                                                                                ))
                                                                                .clicked()
                                                                            {
                                                                                open_added_id = Some(doc_id);
                                                                            }
                                                                        } else if this_downloading {
                                                                            ui.add_enabled(
                                                                                false,
                                                                                egui::Button::new(tr(
                                                                                    app,
                                                                                    "discover.downloading",
                                                                                    "Downloading…",
                                                                                )),
                                                                            );
                                                                        } else if !item.is_feed_item {
                                                                            if let Some(full) =
                                                                                item.full_text.clone()
                                                                            {
                                                                                if paint_add_button(
                                                                                    ui,
                                                                                    &tokens,
                                                                                    &add_label_cached,
                                                                                    &add_label_font,
                                                                                    add_label_w,
                                                                                    true,
                                                                                ) {
                                                                                    add_inline_web = Some((
                                                                                        item.clone(),
                                                                                        full,
                                                                                        learning_language_now
                                                                                            .clone(),
                                                                                    ));
                                                                                }
                                                                            }
                                                                        } else if paint_add_button(
                                                                            ui,
                                                                            &tokens,
                                                                            &add_label_cached,
                                                                            &add_label_font,
                                                                            add_label_w,
                                                                            !is_downloading && !offline_only,
                                                                        ) {
                                                                            download_web_request = Some((
                                                                                item.clone(),
                                                                                learning_language_now.clone(),
                                                                            ));
                                                                        }
                                                                    });
                                                                });
                                                            });
                                                        });
                                                    resp.response.rect.height()
                                                })
                                                .inner;
                                            card_heights.insert(cache_key, actual_h.max(48.0));
                                            ui.add_space(CARD_GAP);
                                        }
                                    });
                                }
                            }

                            if !show_added_sidebar {
                                ui.add_space(10.0);
                                let narrow_w = if compact_discover {
                                    (col_w - 2.0).max(200.0)
                                } else {
                                    (ui.available_width() - 12.0).max(200.0)
                                };
                                show_added_books_sidebar(
                                    app,
                                    ui,
                                    &tokens,
                                    narrow_w,
                                    0.0,
                                    false,
                                    Some((viewport, scroll_origin_y)),
                                    &mut card_heights,
                                    &learning_language_now,
                                    &mut open_added_id,
                                    &mut remove_added_id,
                                );
                            }
                            crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
                    };
                    if wrap_results_in_scroll {
                        let results_h = ui.available_height().max(180.0);
                        egui::ScrollArea::vertical()
                            .id_salt("discover-results-scroll")
                            .min_scrolled_height(results_h)
                            .max_height(results_h)
                            .auto_shrink([false, false])
                            .show_viewport(ui, |ui, viewport| {
                                let scroll_origin_y = ui.cursor().top();
                                render_results_inner(ui, viewport, scroll_origin_y);
                            });
                    } else if let Some((viewport, scroll_origin_y)) = outer_viewport {
                        render_results_inner(ui, viewport, scroll_origin_y);
                    }
                };
            if compact_discover {
                egui::ScrollArea::vertical()
                    .id_salt("discover-mobile-scroll")
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport| {
                        let scroll_origin_y = ui.cursor().top();
                        let mobile_w = (main_w - 4.0).max(240.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(mobile_w, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_max_width(mobile_w);
                                render_main_column(
                                    ui,
                                    mobile_w,
                                    false,
                                    Some((viewport, scroll_origin_y)),
                                );
                            },
                        );
                    });
            } else {
                ui.allocate_ui_with_layout(
                    egui::vec2(main_w, avail_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        render_main_column(ui, main_w, true, None);
                    },
                );
            }

            if show_added_sidebar {
                ui.add_space(sidebar_gap);
                ui.allocate_ui_with_layout(
                    egui::vec2(sidebar_w, avail_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        show_added_books_sidebar(
                            app,
                            ui,
                            &tokens,
                            sidebar_w,
                            avail_h,
                            true,
                            None,
                            &mut card_heights,
                            &learning_language_now,
                            &mut open_added_id,
                            &mut remove_added_id,
                        );
                    },
                );
            }
        },
    );

    {
        let mut st = state_lock();
        st.card_heights = card_heights;
        st.card_heights_sig = card_heights_sig;
    }

    // --- Deferred actions outside UI closures ------------------------------
    let retry_append = {
        let mut st = state_lock();
        if st.retry_requested {
            st.retry_requested = false;
            Some(st.last_failed_append)
        } else {
            None
        }
    };
    if let Some(mw_source) = active_mw.filter(|_| !offline_only && edition_available) {
        if let Some(append) = retry_append {
            let (query, sort, page, token) = {
                let st = state_lock();
                (
                    st.query.clone(),
                    if mw_source == MediaWikiSource::Wikipedia {
                        DiscoverSort::Relevance
                    } else {
                        st.sort
                    },
                    if append {
                        st.page.saturating_add(1)
                    } else {
                        1
                    },
                    if append {
                        st.continue_token.clone()
                    } else {
                        None
                    },
                )
            };
            start_mediawiki_search(
                query,
                wiki_api_lang.clone(),
                mw_source,
                sort,
                page,
                token,
                append,
            );
        } else if search_clicked {
            let (query, sort) = {
                let st = state_lock();
                (
                    st.query.clone(),
                    if mw_source == MediaWikiSource::Wikipedia {
                        DiscoverSort::Relevance
                    } else {
                        st.sort
                    },
                )
            };
            start_mediawiki_search(query, wiki_api_lang.clone(), mw_source, sort, 1, None, false);
        } else if load_more_clicked {
            let (query, sort, page, token) = {
                let st = state_lock();
                (
                    st.query.clone(),
                    if mw_source == MediaWikiSource::Wikipedia {
                        DiscoverSort::Relevance
                    } else {
                        st.sort
                    },
                    st.page,
                    st.continue_token.clone(),
                )
            };
            start_mediawiki_search(
                query,
                wiki_api_lang.clone(),
                mw_source,
                sort,
                page.saturating_add(1),
                token,
                true,
            );
        }
    }

    if let Some((raw_url, name)) = save_custom_source {
        match normalize_custom_url(&raw_url) {
            Ok(norm_url) => {
                let id = custom_source_id(&norm_url);
                let final_name = if name.trim().is_empty() {
                    host_display_label(&norm_url)
                } else {
                    name.trim().to_string()
                };
                if let Some(existing) = app
                    .ui_state
                    .custom_discover_sources
                    .iter_mut()
                    .find(|s| s.id == id)
                {
                    existing.name = final_name;
                    existing.url = norm_url.clone();
                } else {
                    app.ui_state.custom_discover_sources.push(CustomDiscoverSource {
                        id: id.clone(),
                        name: final_name,
                        url: norm_url.clone(),
                        language: language.clone(),
                    });
                }
                app.store.save_ui_state(&app.ui_state);
                let target = ActiveSource::SavedCustom(id);
                {
                    let mut st = state_lock();
                    st.active_source = target.clone();
                    if matches!(
                        st.custom_loaded_for,
                        Some(ActiveSource::CustomUrl | ActiveSource::YouTube)
                    ) {
                        st.custom_loaded_for = Some(target.clone());
                    }
                    st.custom_name.clear();
                }
                app.set_status(tr(app, "discover.customSourceSaved", "Custom source saved."));
                if !offline_only && state_lock().custom_loaded_for.as_ref() != Some(&target) {
                    custom_fetch_url = Some((norm_url, target));
                }
            }
            Err(e) => {
                state_lock().custom_error = e;
            }
        }
    }

    if let Some(rem_id) = remove_custom_source_id {
        app.ui_state
            .custom_discover_sources
            .retain(|s| s.id != rem_id);
        app.store.save_ui_state(&app.ui_state);
        {
            let mut st = state_lock();
            st.confirm_remove_source_id = None;
            st.active_source = ActiveSource::Wikipedia;
            st.custom_results = Arc::new(Vec::new());
            st.custom_loaded_for = None;
            st.custom_searched = false;
            st.custom_error.clear();
            st.selected.retain(|k| !k.starts_with("web:"));
        }
        app.set_status(tr(
            app,
            "discover.customSourceRemoved",
            "Custom source removed.",
        ));
    }

    if let Some((raw_url, target)) = custom_fetch_url {
        if !offline_only {
            if target == ActiveSource::YouTube {
                let q = raw_url.trim().to_string();
                if !q.is_empty() {
                    start_custom_fetch(q, target, learning_language_now.clone());
                }
            } else {
                match normalize_custom_url(&raw_url) {
                    Ok(norm_url) => {
                        start_custom_fetch(norm_url, target, learning_language_now.clone())
                    }
                    Err(e) => {
                        let mut st = state_lock();
                        st.custom_loaded_for = Some(target);
                        st.custom_searched = true;
                        st.custom_results = Arc::new(Vec::new());
                        st.custom_error = e;
                    }
                }
            }
        }
    }

    if let Some((item, content, learning_language)) = add_inline_web {
        if let Some(title) =
            insert_web_article(app, &item, content, &item.images, &learning_language)
        {
            app.set_status(format!(
                "{}: {}",
                tr(app, "toast.textAdded", "Text added to library").trim_end_matches('.'),
                title
            ));
        }
    }

    if let Some(id) = open_added_id {
        app.selected_text_id = Some(id);
        app.goto(View::Reader);
        return;
    }
    if let Some(id) = remove_added_id {
        app.data.prefs.last_read_text_ids.retain(|_, v| v != &id);
        app.store.remove_book_images(&id);
        crate::views::reader::invalidate_book_images(&id);
        app.data.remove_text(&id);
        let removed_cues = app.ui_state.video_cues.remove(&id).is_some();
        let removed_pos = app.ui_state.video_positions.remove(&id).is_some();
        if removed_cues || removed_pos {
            app.store.save_ui_state(&app.ui_state);
        }
        if app.selected_text_id.as_deref() == Some(id.as_str()) {
            app.selected_text_id = None;
        }
        state_lock().confirm_remove_id = None;
        app.save();
        app.set_status(tr(app, "toast.userBookRemoved", "Book removed."));
    }
    if let Some((book, learning_language)) = download_mw_request {
        let downloading_label = tr(app, "discover.downloading", "Downloading…");
        start_mediawiki_download(book, learning_language, downloading_label);
    }
    if let Some((item, learning_language)) = download_web_request {
        let downloading_label = tr(app, "discover.downloading", "Downloading…");
        start_web_download(item, learning_language, downloading_label);
    }
    let any_pending_after = {
        let st = state_lock();
        st.pending_search.is_some()
            || st.pending_custom_fetch.is_some()
            || st.pending_download.is_some()
    };
    if any_pending_after {
        ui.ctx().request_repaint_after_secs(0.1);
    }
}

fn paint_meta_badge(ui: &mut egui::Ui, tokens: &crate::app::ThemeTokens, text: &str) {
    egui::Frame::new()
        .fill(tokens.accent.gamma_multiply(0.14))
        .stroke(egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.35)))
        .corner_radius(egui::CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.0).color(tokens.accent));
        });
}

fn paint_add_button(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    add_label: &str,
    afont: &egui::FontId,
    atw: f32,
    enabled: bool,
) -> bool {
    let btn_w = (atw + 40.0).max(96.0);
    let aresp = ui.add_enabled(
        enabled,
        egui::Button::new("")
            .fill(tokens.accent)
            .min_size(egui::vec2(btn_w, 34.0)),
    );
    let astart = aresp.rect.center().x - (14.0 + 6.0 + atw) * 0.5;
    crate::svg_assets::paint_icon_at(
        ui.ctx(),
        ui.painter(),
        egui::pos2(astart + 7.0, aresp.rect.center().y),
        14.0,
        crate::svg_assets::UiIcon::Plus,
        tokens.accent_ink,
    );
    ui.painter().text(
        egui::pos2(astart + 20.0, aresp.rect.center().y),
        egui::Align2::LEFT_CENTER,
        add_label,
        afont.clone(),
        tokens.accent_ink,
    );
    aresp.clicked()
}

#[allow(clippy::too_many_arguments)]
fn show_added_books_sidebar(
    app: &WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    container_w: f32,
    max_h: f32,
    scrollable: bool,
    outer_viewport: Option<(egui::Rect, f32)>,
    card_heights: &mut HashMap<String, f32>,
    learning_language: &str,
    open_id: &mut Option<String>,
    remove_id: &mut Option<String>,
) {
    let profile_key = app.current_lang();
    let added: Vec<&TextDoc> = app
        .data
        .texts
        .iter()
        .filter(|t| {
            let lang_ok = text_matches_discover_lang(&t.language, learning_language, &profile_key);
            let is_discover = t.gutenberg_id.is_some()
                || matches!(
                    t.kind.to_ascii_lowercase().as_str(),
                    "gutenberg" | "wikipedia" | "wikinews" | "web" | "youtube"
                );
            lang_ok && is_discover
        })
        .collect();
    let confirm_id = state_lock().confirm_remove_id.clone();
    let inner_w = (container_w - 30.0).max(160.0);
    egui::Frame::new()
        .fill(tokens.panel)
        .stroke(crate::app::glass_card_stroke(tokens))
        .corner_radius(egui::CornerRadius::same(if tokens.glass { 10 } else { 8 }))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.label(
                egui::RichText::new(tr(app, "discover.infoEyebrow", "How it works").to_uppercase())
                    .size(10.5)
                    .strong()
                    .color(tokens.muted),
            );
            ui.label(
                egui::RichText::new(tr(app, "discover.infoHeading", "Your added books"))
                    .size(16.0)
                    .strong()
                    .font(crate::app::heading_font(16.0, &app.data.prefs.theme))
                    .color(tokens.ink),
            );
            ui.add_space(6.0);
            if added.is_empty() {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(tr(
                            app,
                            "discover.addedEmpty",
                            "Articles and books you add appear here.",
                        ))
                        .small()
                        .color(tokens.muted),
                    )
                    .wrap(),
                );
                return;
            }
            let item_outer_w = if scrollable {
                (inner_w - 12.0).max(140.0)
            } else {
                inner_w
            };
            let item_inner_w = (item_outer_w - 18.0).max(120.0);
            let open_lbl = tr(app, "discover.open", "Open");
            let remove_lbl = tr(app, "discover.remove", "Remove");
            let mut render_items =
                |ui: &mut egui::Ui, viewport: egui::Rect, scroll_origin_y: f32| {
                    const ITEM_GAP: f32 = 6.0;
                    const OVERSCAN: f32 = 220.0;
                    ui.scope(|ui| {
                        let orig_spacing = ui.spacing().item_spacing;
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for doc in &added {
                            let cache_key = format!("added:{}", doc.id);
                            let est_h = card_heights.get(&cache_key).copied().unwrap_or(82.0);
                            let row_top = ui.cursor().top() - scroll_origin_y;
                            let visible = row_top + est_h >= viewport.top() - OVERSCAN
                                && row_top <= viewport.bottom() + OVERSCAN;
                            if !visible {
                                ui.add_space(est_h + ITEM_GAP);
                                continue;
                            }
                            let armed = confirm_id.as_deref() == Some(doc.id.as_str());
                            let has_cover =
                                app.data.prefs.show_covers && !doc.cover_url.trim().is_empty();
                            let actual_h = ui
                                .push_id(&cache_key, |ui| {
                                    ui.spacing_mut().item_spacing = orig_spacing;
                                    let resp = egui::Frame::new()
                                        .fill(tokens.panel_strong)
                                        .stroke(crate::app::glass_card_stroke(tokens))
                                        .corner_radius(egui::CornerRadius::same(6))
                                        .inner_margin(egui::Margin::same(8))
                                        .show(ui, |ui| {
                                            ui.set_width(item_inner_w);
                                            ui.set_max_width(item_inner_w);
                                            ui.horizontal_top(|ui| {
                                                let gap = ui.spacing().item_spacing.x;
                                                let cover_space = if has_cover {
                                                    34.0 + 6.0 + gap
                                                } else {
                                                    0.0
                                                };
                                                let text_w = (item_inner_w - cover_space).max(80.0);
                                                if has_cover {
                                                    let (rect, _) = ui.allocate_exact_size(
                                                        egui::vec2(34.0, 48.0),
                                                        egui::Sense::hover(),
                                                    );
                                                    crate::views::flashcards::paint_cover_image(
                                                        ui,
                                                        &doc.cover_url,
                                                        rect,
                                                    );
                                                    ui.add_space(6.0);
                                                }
                                                ui.vertical(|ui| {
                                                    ui.set_width(text_w);
                                                    ui.set_max_width(text_w);
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(&doc.title)
                                                                .strong()
                                                                .small()
                                                                .color(tokens.ink),
                                                        )
                                                        .truncate(),
                                                    );
                                                    if !doc.author.trim().is_empty() {
                                                        ui.add(
                                                            egui::Label::new(
                                                                egui::RichText::new(&doc.author)
                                                                    .size(11.0)
                                                                    .color(tokens.muted),
                                                            )
                                                            .truncate(),
                                                        );
                                                    }
                                                    ui.add_space(4.0);
                                                    ui.horizontal_wrapped(|ui| {
                                                        if armed {
                                                            if ui
                                                                .small_button(
                                                                    egui::RichText::new(tr_confirm(
                                                                        app,
                                                                    ))
                                                                    .color(tokens.red),
                                                                )
                                                                .clicked()
                                                            {
                                                                *remove_id = Some(doc.id.clone());
                                                            }
                                                            if ui
                                                                .small_button(tr_cancel(app))
                                                                .clicked()
                                                            {
                                                                state_lock().confirm_remove_id =
                                                                    None;
                                                            }
                                                        } else {
                                                            if ui.small_button(&open_lbl).clicked()
                                                            {
                                                                *open_id = Some(doc.id.clone());
                                                            }
                                                            if ui
                                                                .small_button(
                                                                    egui::RichText::new(
                                                                        &remove_lbl,
                                                                    )
                                                                    .color(tokens.red),
                                                                )
                                                                .clicked()
                                                            {
                                                                state_lock().confirm_remove_id =
                                                                    Some(doc.id.clone());
                                                            }
                                                        }
                                                    });
                                                });
                                            });
                                        });
                                    resp.response.rect.height()
                                })
                                .inner;
                            card_heights.insert(cache_key, actual_h.max(40.0));
                            ui.add_space(ITEM_GAP);
                        }
                    });
                };
            if scrollable {
                egui::ScrollArea::vertical()
                    .id_salt("discover-added-sidebar-scroll")
                    .max_height((max_h - 110.0).max(160.0))
                    .show_viewport(ui, |ui, viewport| {
                        let origin = ui.cursor().top();
                        render_items(ui, viewport, origin);
                    });
            } else if let Some((viewport, origin)) = outer_viewport {
                render_items(ui, viewport, origin);
            }
        });
}
