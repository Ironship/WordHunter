//! Discover view: Project Gutenberg catalog search via the Gutendex API,
//! plus Wikipedia/Wikinews search via the MediaWiki API.
//!
//! Mirrors production (`src/web/js/discover/gutendex.ts` +
//! `src/web/js/views/discover.ts`): `GET https://gutendex.com/books/` with
//! `search`, `languages` (production always passes the current learning
//! language, `effectiveLearningLanguage(...).split("-")[0]`) and `page`
//! parameters. The sort select carries production's options (default
//! `popular`; Gutendex `sort` param mapping in `search_url`, with the
//! author-year sorts reordered client-side). Book text comes from the
//! formats map (`text/plain; charset=utf-8`, else any `text/plain*` key),
//! falling back to the Gutenberg cache URL as in production
//! `book-actions/sources.ts`.
//!
//! The wiki sources port `src/web/js/discover/mediawiki.ts`
//! (`searchMediaWiki`) and article import from
//! `src/web/js/book-actions/sources.ts` (`mediaWikiArticleTextUrl`,
//! `mediaWikiBookId`). The sort select is disabled for Wikipedia
//! (production rule); for Wikinews its value passes through the same
//! `mediawiki_search_url` sort branches, so an empty wiki query hits the
//! production `generator=random` branch unless the sort is `newest`.
//!
//! Pagination is a native "Load more" button (production uses Prev/Next
//! page replacement): the next Gutendex page / MediaWiki offset page is
//! appended, deduped by book/page id preserving order.
//!
//! Network work runs on a background `std::thread` per request; results are
//! handed back over an `mpsc` channel stored in the view state and polled
//! each frame (with `request_repaint` while pending).

use crate::app::{tokens_for, View, WordHunterApp};
use crate::model::{now_iso, TextDoc};
use eframe::egui;
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::Read;
use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// Upper bound for a downloaded book text (production streams lazily; the
/// native experiment adds the whole text to the library, so cap it).
const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;
const GUTENDEX_URL: &str = "https://gutendex.com/books/";
/// Gutendex's fixed page size (no `page_size` param is sent); a full page
/// means another page may follow.
const GUTENDEX_PAGE_SIZE: usize = 32;
/// MediaWiki `gsrlimit`/`grclimit`/`grnlimit` in `mediawiki_search_url`.
const MEDIAWIKI_PAGE_SIZE: usize = 10;

#[derive(Debug, Clone, Default, Deserialize)]
struct GutendexAuthor {
    #[serde(default)]
    name: String,
    #[serde(default)]
    birth_year: Option<i64>,
    #[serde(default)]
    death_year: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct GutendexBook {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    authors: Vec<GutendexAuthor>,
    #[serde(default)]
    formats: BTreeMap<String, String>,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default)]
    summaries: Vec<String>,
    #[serde(default)]
    download_count: i64,
}

#[derive(Debug, Default, Deserialize)]
struct GutendexResponse {
    #[serde(default)]
    results: Vec<GutendexBook>,
    #[serde(default)]
    count: Option<usize>,
    /// Next-page URL (null on the last page) — production's `next`.
    #[serde(default)]
    next: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DiscoverSource {
    #[default]
    Gutenberg,
    Wikipedia,
    Wikinews,
}

/// Production `#discover-sort` options (`index.html`, default `popular`).
/// Author-year sorts map to Gutendex `sort=popular` plus a client-side
/// reorder of the current page (production `gutendex.ts`); every value
/// passes through to the MediaWiki sort branches unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DiscoverSort {
    #[default]
    Popular,
    Ascending,
    Descending,
    YearAsc,
    YearDesc,
}

impl DiscoverSort {
    const ALL: [DiscoverSort; 5] = [
        DiscoverSort::Popular,
        DiscoverSort::Ascending,
        DiscoverSort::Descending,
        DiscoverSort::YearAsc,
        DiscoverSort::YearDesc,
    ];

    fn as_str(self) -> &'static str {
        match self {
            DiscoverSort::Popular => "popular",
            DiscoverSort::Ascending => "ascending",
            DiscoverSort::Descending => "descending",
            DiscoverSort::YearAsc => "year-asc",
            DiscoverSort::YearDesc => "year-desc",
        }
    }

    fn mediawiki_sort(self) -> &'static str {
        match self {
            DiscoverSort::Descending => "newest",
            DiscoverSort::Ascending => "oldest",
            _ => "relevance",
        }
    }

    /// Gutendex `sort` param (production `apiSort`): author-year sorts
    /// request `popular` and reorder the page client-side instead.
    fn gutendex_api_sort(self) -> &'static str {
        match self {
            DiscoverSort::YearAsc | DiscoverSort::YearDesc => "popular",
            other => other.as_str(),
        }
    }

    fn is_year(self) -> bool {
        matches!(self, DiscoverSort::YearAsc | DiscoverSort::YearDesc)
    }

    /// `(i18n key, fallback)` for the sort label (`en.json` `discover.sort*`).
    fn label(self) -> (&'static str, &'static str) {
        match self {
            DiscoverSort::Popular => ("discover.sortPopular", "Popular"),
            DiscoverSort::Ascending => ("discover.sortAsc", "Oldest ID"),
            DiscoverSort::Descending => ("discover.sortDesc", "Newest ID"),
            DiscoverSort::YearAsc => ("discover.sortYearAsc", "Author year ↑"),
            DiscoverSort::YearDesc => ("discover.sortYearDesc", "Author year ↓"),
        }
    }
}

/// Production `MediaWikiSource` (`discover/mediawiki.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaWikiSource {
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

    fn discover(self) -> DiscoverSource {
        match self {
            MediaWikiSource::Wikipedia => DiscoverSource::Wikipedia,
            MediaWikiSource::Wikinews => DiscoverSource::Wikinews,
        }
    }
}

/// One Wikipedia/Wikinews search result (production `mapPage` in
/// `searchMediaWiki`): `id` is the profile-less `mediaWikiBookId`,
/// `summary` is `extract[..200] + "..."` and `cover_url` is the
/// `thumbnail.source` URL from the `pageimages` prop (production
/// `coverDataUrl`), stored onto the added `TextDoc`.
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

#[derive(Deserialize)]
struct MediaWikiQuery {
    #[serde(default)]
    pages: Option<BTreeMap<String, MediaWikiRawPage>>,
}

#[derive(Deserialize)]
struct MediaWikiResponse {
    #[serde(default)]
    query: Option<MediaWikiQuery>,
    /// Continuation state: `grccontinue` (recentchanges generator) is the
    /// token the next page needs; search-generator paging uses offsets.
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

enum SearchOutcome {
    Gutendex {
        count: usize,
        results: Vec<GutendexBook>,
        page: u32,
        has_more: bool,
    },
    MediaWiki {
        results: Vec<MediaWikiBook>,
        page: u32,
        has_more: bool,
        continue_token: Option<String>,
    },
}

enum DownloadOutcome {
    Gutendex {
        book: GutendexBook,
        content: String,
        learning_language: String,
    },
    MediaWiki {
        book: MediaWikiBook,
        content: String,
        /// Learning language captured when the download started
        /// (production `importMediaWikiArticle` profiles the stored id).
        learning_language: String,
    },
}

#[derive(Default)]
struct DiscoverState {
    query: String,
    source: DiscoverSource,
    sort: DiscoverSort,
    /// CEFR level filter ("" = any); Gutenberg topic heuristic only.
    level: String,
    results: Vec<GutendexBook>,
    mw_results: Vec<MediaWikiBook>,
    mw_results_source: Option<MediaWikiSource>,
    searched: bool,
    mw_searched: bool,
    search_is_mediawiki: bool,
    status: String,
    /// Last fetched page per source (1-based; 0 = none yet) and whether
    /// another full page may follow ("Load more" visibility).
    gut_page: u32,
    mw_page: u32,
    has_more: bool,
    /// MediaWiki recentchanges continuation for the next page.
    mw_continue_token: Option<String>,
    /// The pending search is a "Load more" append (vs. a page-1 replace).
    pending_append: bool,
    pending_search: Option<Receiver<Result<SearchOutcome, String>>>,
    pending_download: Option<Receiver<Result<DownloadOutcome, String>>>,
    downloading_id: Option<i64>,
    mw_downloading_id: Option<String>,
    /// Bulk-add selection (`gut:<id>` / `mw:<id>` keys; production
    /// keeps selected ids across searches, resolving them against
    /// the current results at add time).
    selected: HashSet<String>,
    /// Pending bulk-add downloads (sequential, production
    /// `addSelected`); `bulk_total > 0` marks an active run.
    bulk_queue: VecDeque<BulkDownload>,
    bulk_total: usize,
    bulk_added: usize,
    bulk_failed: usize,
    /// A bulk download failed; the next `show()` frame advances the
    /// queue (poll runs under an immutable borrow).
    bulk_failed_pending: bool,
    last_lang: String,
    error_message: String,
    last_failed_append: bool,
    retry_requested: bool,
    confirm_remove_id: Option<String>,
}

/// One queued bulk-add download (book snapshot + learning lang).
#[derive(Clone)]
enum BulkDownload {
    Gutendex(GutendexBook, String),
    MediaWiki(MediaWikiBook, String),
}

/// Reset paging (new search, source change, sort change).
fn reset_paging(st: &mut DiscoverState) {
    st.gut_page = 1;
    st.mw_page = 1;
    st.has_more = false;
    st.mw_continue_token = None;
    st.pending_append = false;
}

static STATE: OnceLock<Mutex<DiscoverState>> = OnceLock::new();

fn state_lock() -> MutexGuard<'static, DiscoverState> {
    STATE
        .get_or_init(|| Mutex::new(DiscoverState::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// `app.t(key)` with a literal fallback when the key is missing.
fn tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let s = app.t(key);
    if s == key {
        fallback.to_string()
    } else {
        s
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

/// Strip Project Gutenberg header/footer boilerplate markers.
fn clean_gutenberg_text(raw: &str) -> String {
    let text = raw.replace("\r\n", "\n").replace('\r', "\n");
    let start_idx = text
        .lines()
        .scan(0usize, |pos, line| {
            let start = *pos;
            *pos += line.len() + 1;
            Some((start, line))
        })
        .find(|(_, line)| {
            let u = line.trim().to_ascii_uppercase();
            u.starts_with("*** START OF") && u.contains("PROJECT GUTENBERG")
        })
        .map(|(start, line)| (start + line.len() + 1).min(text.len()))
        .unwrap_or(0);
    let after_start = &text[start_idx..];
    let end_idx = after_start
        .lines()
        .scan(0usize, |pos, line| {
            let start = *pos;
            *pos += line.len() + 1;
            Some((start, line))
        })
        .find(|(_, line)| {
            let u = line.trim().to_ascii_uppercase();
            u.starts_with("*** END OF") && u.contains("PROJECT GUTENBERG")
        })
        .map(|(start, _)| start)
        .unwrap_or(after_start.len());
    after_start[..end_idx].trim().to_string()
}

/// Normalize catalog titles (collapse whitespace, strip trailing punctuation).
fn clean_catalog_title(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim().trim_end_matches(';').trim().to_string()
}

fn author_display_with_years(book: &GutendexBook) -> String {
    book.authors
        .iter()
        .filter_map(|a| {
            let name = a.name.trim();
            if name.is_empty() {
                return None;
            }
            let years = match (a.birth_year, a.death_year) {
                (Some(b), Some(d)) => format!(" ({b}–{d})"),
                (Some(b), None) => format!(" ({b}–)"),
                (None, Some(d)) => format!(" (–{d})"),
                (None, None) => String::new(),
            };
            Some(format!("{name}{years}"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn book_blurb(book: &GutendexBook) -> String {
    let raw = book.summaries.first().map(|s| s.trim()).unwrap_or("");
    if raw.is_empty() {
        return String::new();
    }
    if raw.chars().count() > 200 {
        let mut s: String = raw.chars().take(200).collect();
        s.push('…');
        s
    } else {
        raw.to_string()
    }
}

/// Gutendex language code for the current effective learning language.
fn gutendex_language(app: &WordHunterApp) -> String {
    crate::model::effective_learning_language(&app.data.prefs)
        .split('-')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase()
}

/// Production CEFR level → Gutendex topic heuristic
/// (`LEVEL_TOPICS` in `discover/gutendex.ts`); empty/unknown level
/// omits the `topic` param entirely.
/// Localized label for a CEFR level filter value ("" = any).
fn level_label(app: &WordHunterApp, level: &str) -> String {
    match level {
        "" => tr(app, "discover.levelAny", "Any"),
        "A1" => tr(app, "discover.levelA1", "A1 — children's tales"),
        "A2" => tr(app, "discover.levelA2", "A2 — children's stories"),
        "B1" => tr(app, "discover.levelB1", "B1 — fiction"),
        "B2" => tr(app, "discover.levelB2", "B2 — drama / novellas"),
        "C1" => tr(app, "discover.levelC1", "C1 — philosophy"),
        "C2" => tr(app, "discover.levelC2", "C2 — essays / criticism"),
        other => other.to_string(),
    }
}

fn level_topic(level: &str) -> Option<&'static str> {
    match level {
        "A1" => Some("children"),
        "A2" => Some("fairy"),
        "B1" => Some("fiction"),
        "B2" => Some("drama"),
        "C1" => Some("philosophy"),
        "C2" => Some("essays"),
        _ => None,
    }
}

fn search_url(query: &str, language: &str, sort: DiscoverSort, level: &str, page: u32) -> String {
    let mut params: Vec<String> = Vec::new();
    let query = query.trim();
    if !query.is_empty() {
        params.push(format!("search={}", percent_encode(query)));
    }
    if !language.is_empty() {
        params.push(format!("languages={}", percent_encode(language)));
    }
    // Production `apiSort` (author-year sorts request `popular`); with no
    // query the default yields the top books.
    params.push(format!("sort={}", sort.gutendex_api_sort()));
    if let Some(topic) = level_topic(level) {
        params.push(format!("topic={topic}"));
    }
    params.push(format!("page={page}"));
    format!("{GUTENDEX_URL}?{}", params.join("&"))
}

/// Production `mediaWikiDomain`.
fn mediawiki_domain(source: MediaWikiSource) -> &'static str {
    match source {
        MediaWikiSource::Wikinews => "wikinews.org",
        MediaWikiSource::Wikipedia => "wikipedia.org",
    }
}

/// Production `mediaWikiLang(source, lang)`: `lang || "en"`. Callers pass
/// the base learning language (`split("-")[0]`, as in `gutendex_language`);
/// missing editions are handled by `mediawiki_edition_exists` in the UI.
fn mediawiki_lang(lang: &str) -> String {
    if lang.is_empty() {
        "en".to_string()
    } else {
        lang.to_string()
    }
}

/// Production `mediaWikiEditionExists` + `MISSING_EDITIONS`: there is no
/// Ancient Greek Wikipedia and no Latin/Ancient Greek Wikinews.
fn mediawiki_edition_exists(source: MediaWikiSource, lang: &str) -> bool {
    match source {
        MediaWikiSource::Wikipedia => lang != "grc",
        MediaWikiSource::Wikinews => lang != "la" && lang != "grc",
    }
}

/// Production `mediaWikiSourceName` (localized).
fn mediawiki_source_name(app: &WordHunterApp, source: MediaWikiSource) -> String {
    match source {
        MediaWikiSource::Wikipedia => tr(app, "discover.sourceWikipedia", "Wikipedia"),
        MediaWikiSource::Wikinews => tr(app, "discover.sourceWikinews", "Wikinews"),
    }
}

/// JS `replace(/[^...]+/g, "-")`: each maximal run of excluded characters
/// becomes one `-`; kept characters (including `-`) do not merge with runs.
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

/// Production `mediaWikiBookId` verbatim.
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

/// Production `searchMediaWiki` URL. `page` maps to `gsroffset` for the
/// search generator; the `newest` (recentchanges) branch pages via
/// `continue_token` (ignored on page 1, as in production).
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
        let offset = page.saturating_sub(1) * 10;
        format!(
            "{base}?action=query&generator=search&gsrsearch={}&gsroffset={offset}&gsrlimit=10{sort_param}&prop=pageimages|extracts&exintro=1&explaintext=1&pithumbsize=300&utf8=&format=json&origin=*",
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
            "{base}?action=query&generator=recentchanges&grctype=new&grcnamespace=0&grclimit=10{continue_param}&prop=pageimages|extracts&exintro=1&explaintext=1&pithumbsize=300&format=json&origin=*"
        )
    } else {
        format!(
            "{base}?action=query&generator=random&grnnamespace=0&grnlimit=10&prop=pageimages|extracts&exintro=1&explaintext=1&pithumbsize=300&format=json&origin=*"
        )
    }
}

/// Production `mediaWikiArticleTextUrl` (plain-text extracts API request).
fn mediawiki_article_text_url(source: MediaWikiSource, api_lang: &str, page_id: &str) -> String {
    let lang = if api_lang.is_empty() { "en" } else { api_lang };
    format!(
        "https://{lang}.{}/w/api.php?action=query&prop=extracts&explaintext=1&exsectionformat=plain&pageids={}&format=json&origin=*",
        mediawiki_domain(source),
        percent_encode(page_id)
    )
}

/// Cover URL for a Gutendex result (production `views/discover.ts` /
/// `book-actions/sources.ts`): the `image/jpeg` format when present,
/// else the Gutenberg cache cover URL.
fn gutendex_cover_url(book: &GutendexBook) -> String {
    if let Some(url) = book.formats.get("image/jpeg") {
        if !url.trim().is_empty() {
            return url.clone();
        }
    }
    format!(
        "https://www.gutenberg.org/cache/epub/{}/pg{}.cover.medium.jpg",
        book.id, book.id
    )
}

fn pick_text_url(book: &GutendexBook) -> String {
    if let Some(url) = book.formats.get("text/plain; charset=utf-8") {
        return url.clone();
    }
    if let Some((_, url)) = book
        .formats
        .iter()
        .find(|(key, _)| key.starts_with("text/plain"))
    {
        return url.clone();
    }
    // Production fallback (book-actions/sources.ts).
    format!(
        "https://www.gutenberg.org/cache/epub/{}/pg{}.txt",
        book.id, book.id
    )
}

fn author_names(book: &GutendexBook) -> String {
    book.authors
        .iter()
        .map(|a| a.name.trim())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Cover tile (64×88): renders a real cover image only when covers are enabled
/// and a URL is present (no fake colored initial placeholders).
fn draw_cover_tile(
    ui: &mut egui::Ui,
    _seed: &str,
    _title: &str,
    cover_url: &str,
    show_covers: bool,
) {
    if !show_covers || cover_url.trim().is_empty() {
        return;
    }
    let (cover_rect, _) = ui.allocate_exact_size(egui::vec2(64.0, 88.0), egui::Sense::hover());
    crate::views::flashcards::paint_cover_image(ui, cover_url, cover_rect);
    ui.add_space(12.0);
}

/// Production client-side author-year sort (`gutendex.ts` `yearOf`): by
/// each book's minimum author birth year; books without one sort last in
/// either direction.
fn sort_by_author_year(books: &mut [GutendexBook], desc: bool) {
    let year_of = |book: &GutendexBook| {
        book.authors
            .iter()
            .filter_map(|author| author.birth_year)
            .min()
    };
    books.sort_by(|a, b| match (year_of(a), year_of(b)) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(ya), Some(yb)) => {
            if desc {
                yb.cmp(&ya)
            } else {
                ya.cmp(&yb)
            }
        }
    });
}

const GUTENBERG_ALLOWED_HOSTS: &[&str] = &["gutendex.com", "gutenberg.org"];
const MEDIAWIKI_ALLOWED_HOSTS: &[&str] = &["wikipedia.org", "wikinews.org", "wikimedia.org"];

fn url_host_allowed(url: &str, allowed_suffixes: &[&str]) -> bool {
    let trimmed = url.trim();
    if trimmed.contains(['\\', '\r', '\n', '\0']) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = if authority.starts_with('[') {
        authority
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return false;
    }
    allowed_suffixes
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

fn resolve_redirect_url(current: &str, location: &str) -> Option<String> {
    let loc = location.trim();
    if loc.is_empty() || loc.contains(['\\', '\r', '\n', '\0']) {
        return None;
    }
    if loc.starts_with("//") {
        return Some(format!("https:{loc}"));
    }
    let loc_lower = loc.to_ascii_lowercase();
    if loc_lower.starts_with("https://") {
        return Some(loc.to_string());
    }
    if loc_lower.starts_with("http://") {
        return Some(format!("https://{}", &loc["http://".len()..]));
    }
    let (scheme, rest) = current.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if loc.starts_with('/') {
        return Some(format!("{scheme}://{authority}{loc}"));
    }
    let path_end = rest.find(['?', '#']).unwrap_or(rest.len());
    let base_path = &rest[..path_end];
    let dir = match base_path.rfind('/') {
        Some(idx) => &base_path[..=idx],
        None => "/",
    };
    let rel = if dir.starts_with(authority) {
        &dir[authority.len()..]
    } else {
        "/"
    };
    Some(format!("{scheme}://{authority}{rel}{loc}"))
}

/// Bounded HTTP GET validating every redirect hop against an explicit host
/// allowlist (issue #103) with connect/read timeouts.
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
            current = resolve_redirect_url(&current, loc)
                .ok_or_else(|| "Invalid redirect Location URL.".to_string())?;
            continue;
        }
        return Ok(resp);
    }
    Err("Too many redirects.".to_string())
}

/// Runs on a background thread: GET the Gutendex search page and parse it.
/// No explicit headers, mirroring the existing native requests (production
/// browser fetches likewise set no User-Agent).
fn fetch_search(url: String, sort: DiscoverSort, page: u32) -> Result<SearchOutcome, String> {
    let mut last_err = String::new();
    for attempt in 0..2 {
        match discover_http_get(&url, GUTENBERG_ALLOWED_HOSTS) {
            Ok(resp) => {
                let body = resp.into_string().map_err(|e| e.to_string())?;
                let parsed: GutendexResponse = serde_json::from_str(&body)
                    .map_err(|e| format!("Invalid Gutendex response: {e}"))?;
                let count = parsed.count.unwrap_or_else(|| parsed.results.len());
                let GutendexResponse {
                    results: mut books,
                    next,
                    ..
                } = parsed;
                if sort.is_year() {
                    sort_by_author_year(&mut books, sort == DiscoverSort::YearDesc);
                }
                let has_more =
                    !sort.is_year() && (next.is_some() || books.len() >= GUTENDEX_PAGE_SIZE);
                return Ok(SearchOutcome::Gutendex {
                    count,
                    results: books,
                    page,
                    has_more,
                });
            }
            Err(e) => {
                last_err = e;
                if attempt == 0 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
        }
    }
    Err(last_err)
}

/// Runs on a background thread: GET one MediaWiki search page and map it
/// (production `searchMediaWiki` + `mapPage`).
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
            let summary = match p.extract.as_deref() {
                Some(extract) if !extract.is_empty() => {
                    format!("{}...", extract.chars().take(200).collect::<String>())
                }
                _ => String::new(),
            };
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
    let uses_recentchanges = query_empty && sort.mediawiki_sort() == "newest";
    let has_more = if uses_recentchanges {
        continue_token.is_some()
    } else if !query_empty {
        has_gsr_continue || count >= MEDIAWIKI_PAGE_SIZE
    } else {
        count >= MEDIAWIKI_PAGE_SIZE
    };
    Ok(SearchOutcome::MediaWiki {
        results,
        page,
        has_more,
        continue_token,
    })
}

/// Runs on a background thread: download a book's plain text (capped).
/// `into_reader` + `take` bounds the read instead of loading unbounded text.
fn fetch_book_text(
    book: GutendexBook,
    url: String,
    learning_language: String,
) -> Result<DownloadOutcome, String> {
    let resp = discover_http_get(&url, GUTENBERG_ALLOWED_HOSTS)?;
    let reader = resp.into_reader();
    let mut bytes = Vec::new();
    reader
        .take(MAX_TEXT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_TEXT_BYTES {
        bytes.truncate(MAX_TEXT_BYTES as usize);
    }
    let raw_content = String::from_utf8_lossy(&bytes).into_owned();
    let content = clean_gutenberg_text(&raw_content);
    if content.trim().is_empty() {
        return Err("Downloaded text is empty.".to_string());
    }
    Ok(DownloadOutcome::Gutendex {
        book,
        content,
        learning_language,
    })
}

/// Runs on a background thread: fetch one article's plain text via the
/// extracts API (`mediaWikiArticleTextUrl`), capped at `MAX_TEXT_BYTES`.
fn fetch_mediawiki_text(
    book: MediaWikiBook,
    learning_language: String,
    url: String,
) -> Result<DownloadOutcome, String> {
    let resp = discover_http_get(&url, MEDIAWIKI_ALLOWED_HOSTS)?;
    let reader = resp.into_reader();
    let mut bytes = Vec::new();
    reader
        .take(MAX_TEXT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let body = String::from_utf8_lossy(&bytes).into_owned();
    let data: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid MediaWiki response: {e}"))?;
    // Production: query.pages[pageId].extract, trimmed; empty is an error.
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
    Ok(DownloadOutcome::MediaWiki {
        book,
        content,
        learning_language,
    })
}

fn start_search(
    query: String,
    language: String,
    sort: DiscoverSort,
    level: String,
    page: u32,
    append: bool,
) {
    let url = search_url(&query, &language, sort, &level, page);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_search(url, sort, page));
    });
    let mut st = state_lock();
    st.pending_search = Some(rx);
    st.search_is_mediawiki = false;
    st.pending_append = append;
    if append {
        // Keep the shown results and paging state; the outcome appends
        // deduped by book id and advances the page on success.
    } else {
        reset_paging(&mut st);
        st.results.clear();
        st.searched = false;
    }
    st.status.clear();
    st.error_message.clear();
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
    // `api_lang` is already `mediaWikiLang`-derived; `page` maps to the
    // search generator's offset, recentchanges pages use the token.
    let url = mediawiki_search_url(
        source,
        &api_lang,
        &query,
        page,
        sort.mediawiki_sort(),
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
    st.search_is_mediawiki = true;
    st.pending_append = append;
    if append {
        // Keep the shown results and paging state (see `start_search`).
    } else {
        reset_paging(&mut st);
        st.mw_results.clear();
        st.mw_results_source = Some(source);
        st.mw_searched = false;
    }
    st.status.clear();
    st.error_message.clear();
}

fn start_download(book: GutendexBook, learning_language: String) {
    let url = pick_text_url(&book);
    let downloading_id = book.id;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_book_text(book, url, learning_language));
    });
    let mut st = state_lock();
    st.pending_download = Some(rx);
    st.downloading_id = Some(downloading_id);
    st.status = "Downloading…".to_string();
}

fn start_mediawiki_download(book: MediaWikiBook, learning_language: String) {
    let url = mediawiki_article_text_url(book.source, &book.api_lang, &book.mw_id);
    let downloading_id = book.id.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(fetch_mediawiki_text(book, learning_language, url));
    });
    let mut st = state_lock();
    st.pending_download = Some(rx);
    st.mw_downloading_id = Some(downloading_id);
    st.status = "Downloading…".to_string();
}

/// Stored text id for a queued bulk item (dedupe check).
fn bulk_item_book_id(item: &BulkDownload) -> String {
    match item {
        BulkDownload::Gutendex(book, _) => format!("user-{}", book.id),
        BulkDownload::MediaWiki(book, learning_language) => {
            mediawiki_book_id(book.source, &book.api_lang, &book.mw_id, learning_language)
        }
    }
}

/// Selection key for a result book (production selects by String(id)).
fn bulk_selection_key_gut(book_id: i64) -> String {
    format!("gut:{book_id}")
}

fn bulk_selection_key_mw(book_id: &str) -> String {
    format!("mw:{book_id}")
}

/// Start a bulk-add run over the current selection (production
/// `addSelected`): resolve keys against the current results (stale
/// ids count as skipped), then download sequentially.
fn start_bulk(app: &mut WordHunterApp) {
    let (selected, results, mw_results) = {
        let st = state_lock();
        (
            st.selected.clone(),
            st.results.clone(),
            st.mw_results.clone(),
        )
    };
    if selected.is_empty() {
        return;
    }
    let mut queue: VecDeque<BulkDownload> = VecDeque::new();
    let learning_language = crate::model::effective_learning_language(&app.data.prefs);
    let active_source = state_lock().source;
    for key in &selected {
        if active_source == DiscoverSource::Gutenberg {
            if let Some(id) = key.strip_prefix("gut:") {
                if let Ok(n) = id.parse::<i64>() {
                    if let Some(book) = results.iter().find(|b| b.id == n) {
                        queue.push_back(BulkDownload::Gutendex(
                            book.clone(),
                            learning_language.clone(),
                        ));
                    }
                }
            }
        } else if let Some(id) = key.strip_prefix("mw:") {
            if let Some(book) = mw_results.iter().find(|b| b.id == id) {
                queue.push_back(BulkDownload::MediaWiki(
                    book.clone(),
                    learning_language.clone(),
                ));
            }
        }
    }
    {
        let mut st = state_lock();
        st.bulk_queue = queue;
        st.bulk_total = selected.len();
        st.bulk_added = 0;
        st.bulk_failed = 0;
        st.bulk_failed_pending = false;
    }
    process_next_bulk(app);
}

/// Advance the bulk queue: skip already-in-library books (counted
/// as skipped via total-added at finish), start the next download,
/// or finish with the production outcome toast.
fn process_next_bulk(app: &mut WordHunterApp) {
    loop {
        let item = state_lock().bulk_queue.pop_front();
        let Some(item) = item else {
            finish_bulk(app);
            return;
        };
        let book_id = bulk_item_book_id(&item);
        let already = match &item {
            BulkDownload::Gutendex(b, item_lang) => app.data.texts.iter().any(|t| {
                (t.language.trim().is_empty() || t.language.eq_ignore_ascii_case(item_lang))
                    && (t.id == book_id
                        || t.id == format!("gutendex-{}", b.id)
                        || t.gutenberg_id == Some(b.id as u64))
            }),
            BulkDownload::MediaWiki(b, item_lang) => {
                let src_url = format!(
                    "https://{}.{}/?curid={}",
                    b.api_lang,
                    mediawiki_domain(b.source),
                    b.mw_id
                );
                app.data.texts.iter().any(|t| {
                    (t.language.trim().is_empty() || t.language.eq_ignore_ascii_case(item_lang))
                        && (t.id == book_id
                            || t.id == b.id
                            || (!t.source_url.is_empty() && t.source_url == src_url))
                })
            }
        };
        if already {
            continue;
        }
        match item {
            BulkDownload::Gutendex(book, learning_language) => {
                start_download(book, learning_language)
            }
            BulkDownload::MediaWiki(book, learning_language) => {
                start_mediawiki_download(book, learning_language)
            }
        }
        return;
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
        format!("Failed to add {failed} book(s).")
    } else if added == 0 {
        tr(app, "toast.addedNone", "No new books selected.")
    } else if failed > 0 {
        format!("Added {added} book(s). Failed: {failed}. Skipped (already in library): {skipped}.")
    } else if skipped == 0 {
        tr(app, "toast.addedMany", "Added {n} books.").replace("{n}", &added.to_string())
    } else {
        tr(
            app,
            "toast.addedManyWithSkipped",
            "Added {added} books. Skipped {skipped} (already in library).",
        )
        .replace("{added}", &added.to_string())
        .replace("{skipped}", &skipped.to_string())
    };
    app.set_status(message);
}

/// Polls pending receivers; returns a finished download for the caller to
/// insert into `app.data` outside the state lock.
fn poll_pending(app: &WordHunterApp) -> Option<DownloadOutcome> {
    let mut downloaded = None;

    let search_rx = state_lock().pending_search.take();
    if let Some(rx) = search_rx {
        match rx.try_recv() {
            Ok(Ok(outcome)) => {
                let mut st = state_lock();
                let append = st.pending_append;
                st.pending_append = false;
                let display_count = match outcome {
                    SearchOutcome::Gutendex {
                        count,
                        results: fresh,
                        page,
                        has_more,
                    } => {
                        if append {
                            // Append deduped by Gutendex id, order preserved.
                            let mut seen: HashSet<i64> =
                                st.results.iter().map(|book| book.id).collect();
                            for book in fresh {
                                if seen.insert(book.id) {
                                    st.results.push(book);
                                }
                            }
                        } else {
                            st.results = fresh;
                        }
                        st.gut_page = page;
                        st.has_more = has_more;
                        st.searched = true;
                        count
                    }
                    SearchOutcome::MediaWiki {
                        results: fresh,
                        page,
                        has_more,
                        continue_token,
                        ..
                    } => {
                        if append {
                            // Append deduped by MediaWiki page id.
                            let mut seen: HashSet<String> = st
                                .mw_results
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
                                    st.mw_results.push(book);
                                }
                            }
                        } else {
                            st.mw_results = fresh;
                        }
                        st.mw_page = page;
                        st.has_more = has_more;
                        st.mw_continue_token = continue_token;
                        st.mw_searched = true;
                        st.mw_results.len()
                    }
                };
                let query = st.query.trim().to_string();
                let (sort_key, sort_fallback) = st.sort.label();
                let sort_label = tr(app, sort_key, sort_fallback).to_lowercase();
                st.status = if query.is_empty() {
                    format!("{display_count} · ({sort_label})")
                } else {
                    format!("{display_count} · „{query}”")
                };
            }
            Ok(Err(e)) => {
                let mut st = state_lock();
                st.last_failed_append = st.pending_append;
                if st.pending_append {
                    // A failed "Load more" keeps the shown results.
                    st.pending_append = false;
                } else if st.search_is_mediawiki {
                    st.mw_results.clear();
                    st.mw_searched = true;
                } else {
                    st.results.clear();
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
                if st.search_is_mediawiki {
                    st.mw_searched = true;
                } else {
                    st.searched = true;
                }
                st.status = tr(app, "discover.error", "Could not fetch results. Try again.");
            }
        }
    }

    let download_rx = state_lock().pending_download.take();
    if let Some(rx) = download_rx {
        match rx.try_recv() {
            Ok(Ok(outcome)) => {
                let mut st = state_lock();
                st.downloading_id = None;
                st.mw_downloading_id = None;
                st.status.clear();
                downloaded = Some(outcome);
            }
            Ok(Err(e)) => {
                let mut st = state_lock();
                st.downloading_id = None;
                st.mw_downloading_id = None;
                if st.bulk_total > 0 {
                    st.bulk_failed += 1;
                    st.bulk_failed_pending = true;
                } else {
                    st.status = format!("Download failed: {e}");
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                state_lock().pending_download = Some(rx);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let mut st = state_lock();
                st.downloading_id = None;
                st.mw_downloading_id = None;
                if st.bulk_total > 0 {
                    st.bulk_failed += 1;
                    st.bulk_failed_pending = true;
                } else {
                    st.status = "Download failed: worker stopped.".to_string();
                }
            }
        }
    }

    downloaded
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let tokens = tokens_for(&app.data.prefs.theme);
    let language = gutendex_language(app);
    let wiki_api_lang = mediawiki_lang(&language);
    {
        let mut st = state_lock();
        if st.last_lang != language {
            st.last_lang = language.clone();
            st.selected.clear();
            st.results.clear();
            st.mw_results.clear();
            st.searched = false;
            st.mw_searched = false;
            st.status.clear();
            st.error_message.clear();
            st.pending_search = None;
            st.last_failed_append = false;
            reset_paging(&mut st);
        }
    }

    // Production `syncDiscoverSources`: a wiki source with no edition for
    // the learning language falls back to Gutenberg.
    {
        let mut st = state_lock();
        let missing = match st.source {
            DiscoverSource::Wikipedia => {
                !mediawiki_edition_exists(MediaWikiSource::Wikipedia, &language)
            }
            DiscoverSource::Wikinews => {
                !mediawiki_edition_exists(MediaWikiSource::Wikinews, &language)
            }
            DiscoverSource::Gutenberg => false,
        };
        if missing {
            st.source = DiscoverSource::Gutenberg;
            reset_paging(&mut st);
        }
    }
    let active_source = state_lock().source;

    // --- Poll background workers -------------------------------------------
    let mut bulk_inserted = false;
    let mut bulk_sel_key: Option<String> = None;
    if let Some(outcome) = poll_pending(app) {
        match outcome {
            DownloadOutcome::Gutendex {
                book,
                content,
                learning_language,
            } => {
                bulk_sel_key = Some(bulk_selection_key_gut(book.id));
                let lang = learning_language;
                let book_id = format!("user-{}", book.id);
                let legacy_id = format!("gutendex-{}", book.id);
                let gid_u64 = book.id.max(0) as u64;
                if app.data.texts.iter().any(|t| {
                    (t.language.trim().is_empty() || t.language.eq_ignore_ascii_case(&lang))
                        && (t.id == book_id || t.id == legacy_id || t.gutenberg_id == Some(gid_u64))
                }) {
                    state_lock().status = tr(app, "discover.added", "In library");
                } else {
                    let title = clean_catalog_title(&book.title);
                    let cover_url = gutendex_cover_url(&book);
                    let page_url = format!("https://www.gutenberg.org/ebooks/{}", book.id);
                    let blurb = book_blurb(&book);
                    let now = now_iso();
                    let profile_key = app.current_lang();
                    app.data.ensure_profile(&profile_key, &profile_key);
                    app.data.texts.push(TextDoc {
                        id: book_id,
                        title: title.clone(),
                        author: author_names(&book),
                        language: profile_key,
                        level: "custom".to_string(),
                        tags: Vec::new(),
                        cover_url,
                        content,
                        kind: "gutenberg".to_string(),
                        created_at: now.clone(),
                        updated_at: now,
                        position_chars: 0,
                        source_path: String::new(),
                        source_url: String::new(),
                        page_url,
                        blurb,
                        gutenberg_id: Some(gid_u64),
                        pdf_ocr_pages: Vec::new(),
                        pdf_ocr_engine: String::new(),
                        source: "gutenberg".to_string(),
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
            DownloadOutcome::MediaWiki {
                book,
                content,
                learning_language,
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
                if app.data.texts.iter().any(|t| {
                    (t.language.trim().is_empty()
                        || t.language.eq_ignore_ascii_case(&learning_language))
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
        }
    }

    // Bulk-add continuation (production addSelected loop): count
    // the insertion, drop its selection key, and advance the queue; stay
    // on Discover instead of navigating into the Reader.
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

    let (is_searching, is_downloading) = {
        let st = state_lock();
        (st.pending_search.is_some(), st.pending_download.is_some())
    };
    if is_searching || is_downloading {
        ui.ctx().request_repaint_after_secs(0.1);
    }

    // --- Top card: intro, Gutendex note, search row ---------------------------
    let avail_discover = ui.available_width();
    let max_discover_w = avail_discover.min(1260.0);
    let discover_pad = ((avail_discover - max_discover_w) / 2.0).max(0.0);
    let mut search_clicked = false;
    let mut download_request: Option<GutendexBook> = None;
    let mut mw_download_request: Option<(MediaWikiBook, String)> = None;
    let mut load_more_clicked = false;
    let learning_language_now = crate::model::effective_learning_language(&app.data.prefs);
    let show_added_sidebar = avail_discover >= 980.0;
    let sidebar_w = if show_added_sidebar { 276.0 } else { 0.0 };
    let main_w = if show_added_sidebar {
        (max_discover_w - sidebar_w - 14.0).max(400.0)
    } else {
        max_discover_w
    };
    let mut open_added_id: Option<String> = None;
    let mut remove_added_id: Option<String> = None;
    let error_banner = state_lock().error_message.clone();
    ui.horizontal(|ui| {
        if discover_pad > 0.0 {
            ui.add_space(discover_pad);
        }
        ui.vertical(|ui| {
            ui.set_min_width(main_w);
            ui.set_max_width(main_w);
            let inner_w = (main_w - 30.0).max(200.0);
            egui::Frame::new()
        .fill(tokens.panel)
        .stroke(crate::app::glass_card_stroke(&tokens))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            let heading = match active_source {
                DiscoverSource::Gutenberg => tr(app, "discover.heading", "Book search"),
                DiscoverSource::Wikipedia => {
                    format!(
                        "{} search",
                        mediawiki_source_name(app, MediaWikiSource::Wikipedia)
                    )
                }
                DiscoverSource::Wikinews => {
                    format!(
                        "{} search",
                        mediawiki_source_name(app, MediaWikiSource::Wikinews)
                    )
                }
            };
            ui.label(
                egui::RichText::new(heading)
                    .strong()
                    .font(crate::app::heading_font(17.0, &app.data.prefs.theme))
                    .size(17.0)
                    .color(tokens.ink),
            );
            let info_text = match active_source {
                DiscoverSource::Gutenberg => tr(
                    app,
                    "discover.infoBody",
                    "Search uses the open gutendex.com API. Once added, metadata is stored locally and the text is fetched from Project Gutenberg on demand.",
                )
                .replace("<code>", "")
                .replace("</code>", ""),
                DiscoverSource::Wikipedia => {
                    "Search Wikipedia articles in your learning language. Once added, articles are saved locally for offline reading.".to_string()
                }
                DiscoverSource::Wikinews => {
                    "Search Wikinews articles in your learning language. Once added, articles are saved locally for offline reading.".to_string()
                }
            };
            ui.label(egui::RichText::new(info_text).small().color(tokens.muted));
            ui.add_space(8.0);
            {
                let clicked_source = std::cell::Cell::new(None::<DiscoverSource>);
                let current_sort = state_lock().sort;
                let picked_sort = std::cell::Cell::new(None::<DiscoverSort>);
                let current_level = state_lock().level.clone();
                let picked_level = std::cell::Cell::new(None::<String>);
                let active_source_label = match active_source {
                    DiscoverSource::Gutenberg => tr(app, "discover.sourceGutenberg", "Gutenberg"),
                    DiscoverSource::Wikipedia => {
                        mediawiki_source_name(app, MediaWikiSource::Wikipedia)
                    }
                    DiscoverSource::Wikinews => {
                        mediawiki_source_name(app, MediaWikiSource::Wikinews)
                    }
                };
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
                                if ui
                                    .selectable_label(
                                        active_source == DiscoverSource::Gutenberg,
                                        tr(app, "discover.sourceGutenberg", "Gutenberg"),
                                    )
                                    .clicked()
                                {
                                    clicked_source.set(Some(DiscoverSource::Gutenberg));
                                }
                                for (source, key, fallback) in [
                                    (
                                        MediaWikiSource::Wikipedia,
                                        "discover.sourceWikipedia",
                                        "Wikipedia",
                                    ),
                                    (
                                        MediaWikiSource::Wikinews,
                                        "discover.sourceWikinews",
                                        "Wikinews",
                                    ),
                                ] {
                                    let exists = mediawiki_edition_exists(source, &language);
                                    let resp = ui.add_enabled_ui(exists, |ui| {
                                        ui.selectable_label(
                                            active_source == source.discover(),
                                            tr(app, key, fallback),
                                        )
                                    });
                                    if exists && resp.inner.clicked() {
                                        clicked_source.set(Some(source.discover()));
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
                        let sort_label = if active_source == DiscoverSource::Wikinews {
                            match current_sort {
                                DiscoverSort::Descending => "Newest",
                                DiscoverSort::Ascending => "Oldest",
                                _ => "Relevance",
                            }
                            .to_string()
                        } else {
                            let (key, fallback) = current_sort.label();
                            tr(app, key, fallback)
                        };
                        egui::ComboBox::from_id_salt("discover-sort")
                            .selected_text(sort_label)
                            .width(width)
                            .show_ui(ui, |ui| {
                                if active_source == DiscoverSource::Wikinews {
                                    for (opt, lbl) in [
                                        (DiscoverSort::Popular, "Relevance"),
                                        (DiscoverSort::Descending, "Newest"),
                                        (DiscoverSort::Ascending, "Oldest"),
                                    ] {
                                        if ui
                                            .selectable_label(current_sort == opt, lbl)
                                            .clicked()
                                        {
                                            picked_sort.set(Some(opt));
                                        }
                                    }
                                } else {
                                    for option in DiscoverSort::ALL {
                                        let (opt_key, opt_fallback) = option.label();
                                        if ui
                                            .selectable_label(
                                                current_sort == option,
                                                tr(app, opt_key, opt_fallback),
                                            )
                                            .clicked()
                                        {
                                            picked_sort.set(Some(option));
                                        }
                                    }
                                }
                            });
                    });
                };
                let show_level_picker = |ui: &mut egui::Ui, width: f32| {
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(tr(app, "discover.level", "Level"))
                                .small()
                                .strong()
                                .color(tokens.muted),
                        );
                        egui::ComboBox::from_id_salt("discover-level")
                            .selected_text(level_label(app, &current_level))
                            .width(width)
                            .show_ui(ui, |ui| {
                                for option in ["", "A1", "A2", "B1", "B2", "C1", "C2"] {
                                    if ui
                                        .selectable_label(
                                            current_level == option,
                                            level_label(app, option),
                                        )
                                        .clicked()
                                    {
                                        picked_level.set(Some(option.to_string()));
                                    }
                                }
                            });
                    });
                };
                // Progressive disclosure: hide Sort on Wikipedia (relevance-only)
                // and hide Gutenberg-only CEFR topic Level on MediaWiki sources.
                if inner_w >= 430.0 {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(10.0, 6.0);
                        show_source_picker(ui, 126.0);
                        if active_source != DiscoverSource::Wikipedia {
                            show_sort_picker(ui, 116.0);
                        }
                        if active_source == DiscoverSource::Gutenberg {
                            show_level_picker(ui, 136.0);
                        }
                    });
                } else {
                    let col_w = ((inner_w - 10.0) / 2.0).max(96.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        show_source_picker(
                            ui,
                            if active_source == DiscoverSource::Wikipedia {
                                inner_w
                            } else {
                                col_w
                            },
                        );
                        if active_source != DiscoverSource::Wikipedia {
                            show_sort_picker(ui, col_w);
                        }
                    });
                    if active_source == DiscoverSource::Gutenberg {
                        ui.add_space(6.0);
                        show_level_picker(ui, col_w);
                    }
                }
                if active_source == DiscoverSource::Gutenberg {
                    ui.label(
                        egui::RichText::new(tr(
                            app,
                            "discover.levelHint",
                            "Heuristic: filters Project Gutenberg by topic",
                        ))
                        .small()
                        .color(tokens.muted),
                    );
                }
                // Production source/sort changes reset to page 1 and search.
                if let Some(source) = clicked_source.take() {
                    if source != active_source {
                        {
                            let mut st = state_lock();
                            st.source = source;
                            st.selected.clear();
                            reset_paging(&mut st);
                        }
                        search_clicked = true;
                    }
                }
                if let Some(sort) = picked_sort.take() {
                    if sort != current_sort {
                        {
                            let mut st = state_lock();
                            st.sort = sort;
                            reset_paging(&mut st);
                        }
                        search_clicked = true;
                    }
                }
                if let Some(level) = picked_level.take() {
                    if level != current_level {
                        {
                            let mut st = state_lock();
                            st.level = level;
                            reset_paging(&mut st);
                        }
                        search_clicked = true;
                    }
                }
            }
            match active_source {
                DiscoverSource::Gutenberg => {
                    let level_suffix = {
                        let level = state_lock().level.clone();
                        if level.is_empty() {
                            String::new()
                        } else {
                            format!(" · level {level}")
                        }
                    };
                    if language.is_empty() {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!(
                                    "Searching Project Gutenberg (gutendex.com) — no language filter{level_suffix}."
                                ))
                                .small()
                                .color(tokens.muted),
                            )
                            .wrap(),
                        );
                    } else {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!(
                                    "Searching Project Gutenberg (gutendex.com) · language filter: {language}{level_suffix}"
                                ))
                                .small()
                                .color(tokens.muted),
                            )
                            .wrap(),
                        );
                    }
                }
                DiscoverSource::Wikipedia | DiscoverSource::Wikinews => {
                    let source = if active_source == DiscoverSource::Wikipedia {
                        MediaWikiSource::Wikipedia
                    } else {
                        MediaWikiSource::Wikinews
                    };
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!(
                                "Searching {} · language filter: {}",
                                mediawiki_source_name(app, source),
                                wiki_api_lang
                            ))
                            .small()
                            .color(tokens.muted),
                        )
                        .wrap(),
                    );
                }
            }
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(tr(
                    app,
                    "discover.queryLabel",
                    "Search by author, title, topic",
                ))
                .small()
                .color(tokens.muted),
            );
            ui.add_space(4.0);
            {
                let mut st = state_lock();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let search_label = tr(app, "discover.submit", "Search");
                    let sfont = egui::FontId::proportional(14.5);
                    let stw = ui
                        .painter()
                        .layout_no_wrap(search_label.clone(), sfont.clone(), tokens.accent_ink)
                        .size()
                        .x;
                    let btn_w = (stw + 46.0).max(96.0);
                    let input_width = (inner_w - btn_w - 8.0).max(100.0);
                    let search_id = ui.make_persistent_id("discover-search-input");
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut st.query)
                            .id(search_id)
                            .hint_text(tr(
                                app,
                                "discover.queryPlaceholder",
                                "e.g. Goethe, Märchen, Schiller...",
                            ))
                            .margin(egui::Margin {
                                left: 8,
                                right: 24,
                                top: 5,
                                bottom: 5,
                            })
                            .desired_width(input_width),
                    );
                    if !ui.ctx().egui_wants_keyboard_input()
                        && ui.input(|i| {
                            i.key_pressed(egui::Key::Slash)
                                && !i.modifiers.ctrl
                                && !i.modifiers.command
                                && !i.modifiers.alt
                        })
                    {
                        resp.request_focus();
                    }
                    crate::app::paint_search_slash_badge(ui, resp.rect, &tokens);
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        search_clicked = true;
                    }
                    let sresp = ui.add_enabled(
                        !is_searching,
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
            }

            if is_searching {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    let loading_text = match active_source {
                        DiscoverSource::Gutenberg => tr(
                            app,
                            "discover.loading",
                            "Searching the Project Gutenberg catalog…",
                        ),
                        DiscoverSource::Wikipedia => format!(
                            "Searching {}…",
                            mediawiki_source_name(app, MediaWikiSource::Wikipedia)
                        ),
                        DiscoverSource::Wikinews => format!(
                            "Searching {}…",
                            mediawiki_source_name(app, MediaWikiSource::Wikinews)
                        ),
                    };
                    ui.label(loading_text);
                });
            }
            if is_downloading {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    ui.label("Downloading…");
                });
            }
            {
                let status = state_lock().status.clone();
                if !status.is_empty() {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(status).small().color(tokens.muted));
                }
            }
            // Bulk-add toolbar (production discover-select-all /
            // -clear / -add-selected): select-all covers the current
            // results page only, like production toggleAll.
            let (sel_count, bulk_running, has_any_results) = {
                let st = state_lock();
                let prefix = if active_source == DiscoverSource::Gutenberg {
                    "gut:"
                } else {
                    "mw:"
                };
                let scoped_sel = st.selected.iter().filter(|k| k.starts_with(prefix)).count();
                let has_res = if active_source == DiscoverSource::Gutenberg {
                    !st.results.is_empty()
                } else {
                    !st.mw_results.is_empty()
                };
                (scoped_sel, st.bulk_total > 0, has_res)
            };
            if has_any_results {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !bulk_running,
                            egui::Button::new(tr(app, "discover.selectAll", "Select all")),
                        )
                        .clicked()
                    {
                        let mut st = state_lock();
                        if st.source == DiscoverSource::Gutenberg {
                            for book in &st.results.clone() {
                                st.selected.insert(bulk_selection_key_gut(book.id));
                            }
                        } else {
                            for book in &st.mw_results.clone() {
                                st.selected.insert(bulk_selection_key_mw(&book.id));
                            }
                        }
                    }
                    if ui
                        .add_enabled(
                            !bulk_running && sel_count > 0,
                            egui::Button::new(tr(app, "discover.clearSelection", "Clear")),
                        )
                        .clicked()
                    {
                        state_lock().selected.clear();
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
                    if sel_count == 0 {
                        ui.label(
                            egui::RichText::new(tr(
                                app,
                                "discover.selectionHint",
                                "Tick books to add several at once.",
                            ))
                            .small()
                            .color(tokens.muted),
                        );
                    }
                });
            }
        });
    let retry_append = {
        let mut st = state_lock();
        if st.retry_requested {
            st.retry_requested = false;
            Some(st.last_failed_append)
        } else {
            None
        }
    };
    if let Some(append) = retry_append {
        let (query, source, sort, gut_page, mw_page, mw_token, level) = {
            let st = state_lock();
            (
                st.query.clone(),
                st.source,
                st.sort,
                if append { st.gut_page } else { 1 },
                if append { st.mw_page } else { 1 },
                if append { st.mw_continue_token.clone() } else { None },
                st.level.clone(),
            )
        };
        match source {
            DiscoverSource::Gutenberg => {
                start_search(query, language.clone(), sort, level, gut_page, append)
            }
            DiscoverSource::Wikipedia => start_mediawiki_search(
                query,
                wiki_api_lang.clone(),
                MediaWikiSource::Wikipedia,
                DiscoverSort::Popular,
                mw_page,
                mw_token,
                append,
            ),
            DiscoverSource::Wikinews => start_mediawiki_search(
                query,
                wiki_api_lang.clone(),
                MediaWikiSource::Wikinews,
                sort,
                mw_page,
                mw_token,
                append,
            ),
        }
    } else if search_clicked {
        let (query, source, sort, level) = {
            let st = state_lock();
            (st.query.clone(), st.source, st.sort, st.level.clone())
        };
        match source {
            DiscoverSource::Gutenberg => {
                start_search(query, language.clone(), sort, level, 1, false)
            }
            DiscoverSource::Wikipedia => start_mediawiki_search(
                query,
                wiki_api_lang.clone(),
                MediaWikiSource::Wikipedia,
                DiscoverSort::Popular,
                1,
                None,
                false,
            ),
            DiscoverSource::Wikinews => start_mediawiki_search(
                query,
                wiki_api_lang.clone(),
                MediaWikiSource::Wikinews,
                sort,
                1,
                None,
                false,
            ),
        }
    }
    ui.add_space(10.0);

    // --- Results -------------------------------------------------------------
    let (
        current_source,
        results,
        searched,
        mw_results,
        mw_searched,
        mw_results_source,
        has_more,
        selected_snapshot,
    ) = {
        let st = state_lock();
        (
            st.source,
            st.results.clone(),
            st.searched,
            st.mw_results.clone(),
            st.mw_searched,
            st.mw_results_source,
            st.has_more,
            st.selected.clone(),
        )
    };
    let downloading_id = state_lock().downloading_id;
    let mw_downloading_id = state_lock().mw_downloading_id.clone();

    egui::ScrollArea::vertical()
        .id_salt("discover-results-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if !error_banner.is_empty() && !is_searching {
                egui::Frame::new()
                    .fill(tokens.red.gamma_multiply(0.14))
                    .stroke(egui::Stroke::new(1.0, tokens.red.gamma_multiply(0.6)))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&error_banner).color(tokens.ink));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button(tr(app, "discover.retry", "Retry")).clicked() {
                                    state_lock().retry_requested = true;
                                    ui.ctx().request_repaint();
                                }
                            });
                        });
                    });
                ui.add_space(10.0);
            }
            if current_source != DiscoverSource::Gutenberg {
                let source = if current_source == DiscoverSource::Wikipedia {
                    MediaWikiSource::Wikipedia
                } else {
                    MediaWikiSource::Wikinews
                };
                if mw_results_source != Some(source) || !mw_searched {
                    if !is_searching {
                        ui.label(tr(
                            app,
                            "discover.emptyPromptMediaWiki",
                            &format!(
                                "Enter a phrase and click “Search” to query {}.",
                                mediawiki_source_name(app, source)
                            ),
                        ));
                    }
                    return;
                }
                if mw_results.is_empty() {
                    if !is_searching {
                        ui.label(tr(app, "discover.noResults", "No results for the given phrase."));
                    }
                    return;
                }
                for book in &mw_results {
                    // Native TextDoc has no source_url, so id equality is the
                    // proxy for production's id-or-sourceUrl library check;
                    // accept both the stored profiled id and the
                    // profile-less search-result id (`book.id`).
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
                    let in_library = app.data.texts.iter().any(|t| {
                        (t.language.trim().is_empty()
                            || t.language.eq_ignore_ascii_case(&learning_language_now))
                            && (t.id == stored_id
                                || t.id == book.id
                                || (!t.source_url.is_empty() && t.source_url == src_url))
                    });
                    let this_downloading =
                        mw_downloading_id.as_deref() == Some(book.id.as_str());
                    let source_name = mediawiki_source_name(app, book.source);
                    let sel_key = bulk_selection_key_mw(&book.id);
                    let mut checked = selected_snapshot.contains(&sel_key);

                    let card_inner_w = (ui.available_width() - 32.0).max(220.0);
                    let cb_size = if cfg!(target_os = "android") {
                        42.0
                    } else {
                        30.0
                    };
                    egui::Frame::new()
                        .fill(tokens.panel)
                        .stroke(crate::app::glass_card_stroke(&tokens))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(14))
                        .show(ui, |ui| {
                            ui.set_width(card_inner_w);
                            ui.horizontal(|ui| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(cb_size, cb_size),
                                    egui::Layout::centered_and_justified(
                                        egui::Direction::LeftToRight,
                                    ),
                                    |ui| {
                                        if ui.checkbox(&mut checked, "").changed() {
                                            let mut st = state_lock();
                                            if checked {
                                                st.selected.insert(sel_key.clone());
                                            } else {
                                                st.selected.remove(&sel_key);
                                            }
                                        }
                                    },
                                );
                                draw_cover_tile(
                                    ui,
                                    &book.id,
                                    &book.title,
                                    &book.cover_url,
                                    app.data.prefs.show_covers,
                                );
                                ui.add_space(6.0);
                                ui.vertical(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(if book.title.trim().is_empty() {
                                                "—".to_string()
                                            } else {
                                                book.title.clone()
                                            })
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
                                    let meta = format!("{source_name} · {}", book.api_lang);
                                    ui.label(
                                        egui::RichText::new(meta).small().color(tokens.muted),
                                    );
                                    if !book.summary.is_empty() {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(book.summary.clone())
                                                    .small()
                                                    .color(tokens.muted),
                                            )
                                            .wrap(),
                                        );
                                    }
                                    ui.add_space(6.0);
                                    if in_library {
                                        ui.add_enabled(
                                            false,
                                            egui::Button::new(tr(
                                                app,
                                                "discover.added",
                                                "In library",
                                            )),
                                        );
                                    } else if this_downloading {
                                        ui.add_enabled(
                                            false,
                                            egui::Button::new("Downloading…"),
                                        );
                                    } else {
                                        let add_label = tr(app, "discover.add", "Add");
                                        let afont = egui::FontId::proportional(14.0);
                                        let atw = ui
                                            .painter()
                                            .layout_no_wrap(
                                                add_label.clone(),
                                                afont.clone(),
                                                tokens.accent_ink,
                                            )
                                            .size()
                                            .x;
                                        let aresp = ui.add_enabled(
                                            !is_downloading,
                                            egui::Button::new("")
                                                .fill(tokens.accent)
                                                .min_size(egui::vec2(96.0, 34.0)),
                                        );
                                        let astart =
                                            aresp.rect.center().x - (14.0 + 6.0 + atw) * 0.5;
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
                                            afont,
                                            tokens.accent_ink,
                                        );
                                        if aresp.clicked() {
                                            mw_download_request = Some((
                                                book.clone(),
                                                learning_language_now.clone(),
                                            ));
                                        }
                                    }
                                });
                            });
                        });
                    ui.add_space(10.0);
                }
                if has_more {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !is_searching,
                                egui::Button::new(tr(app, "discover.loadMore", "Load more")),
                            )
                            .clicked()
                        {
                            load_more_clicked = true;
                        }
                    });
                }
                return;
            }
            if results.is_empty() {
                if !is_searching {
                    if searched {
                        ui.label(tr(app, "discover.noResults", "No results for the given phrase."));
                    } else {
                        ui.label(tr(
                            app,
                            "discover.emptyPrompt",
                            "Enter a phrase and click “Search” to query the Project Gutenberg catalog.",
                        ));
                    }
                }
                return;
            }
            for book in &results {
                let user_id = format!("user-{}", book.id);
                let gutendex_id = format!("gutendex-{}", book.id);
                let sel_key = bulk_selection_key_gut(book.id);
                let mut checked = selected_snapshot.contains(&sel_key);
                let in_library = app.data.texts.iter().any(|t| {
                    (t.language.trim().is_empty()
                        || t.language.eq_ignore_ascii_case(&learning_language_now))
                        && (t.id == user_id
                            || t.id == gutendex_id
                            || t.gutenberg_id == Some(book.id.max(0) as u64))
                });
                let this_downloading = downloading_id == Some(book.id);
                let authors = author_display_with_years(book);
                let blurb = book_blurb(book);
                let display_title = clean_catalog_title(&book.title);
                let downloads_text = tr(app, "discover.downloads", "{n} downloads")
                    .replace("{n}", &book.download_count.to_string());
                let languages = book.languages.join(", ");

                let card_inner_w = (ui.available_width() - 32.0).max(220.0);
                let cb_size = if cfg!(target_os = "android") {
                    42.0
                } else {
                    30.0
                };
                egui::Frame::new()
                    .fill(tokens.panel)
                    .stroke(crate::app::glass_card_stroke(&tokens))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(card_inner_w);
                        ui.horizontal(|ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(cb_size, cb_size),
                                egui::Layout::centered_and_justified(
                                    egui::Direction::LeftToRight,
                                ),
                                |ui| {
                                    if ui.checkbox(&mut checked, "").changed() {
                                        let mut st = state_lock();
                                        if checked {
                                            st.selected.insert(sel_key.clone());
                                        } else {
                                            st.selected.remove(&sel_key);
                                        }
                                    }
                                },
                            );
                            draw_cover_tile(
                                ui,
                                &gutendex_id,
                                &book.title,
                                &gutendex_cover_url(book),
                                app.data.prefs.show_covers,
                            );
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(if display_title.is_empty() {
                                            "—".to_string()
                                        } else {
                                            display_title.clone()
                                        })
                                        .strong()
                                        .font(crate::app::heading_font(16.0, &app.data.prefs.theme))
                                        .size(16.0)
                                        .color(tokens.ink),
                                    )
                                    .wrap(),
                                );
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(if authors.is_empty() {
                                            "—".to_string()
                                        } else {
                                            authors
                                        })
                                        .size(13.0)
                                        .color(tokens.muted),
                                    )
                                    .wrap(),
                                );
                                let gutenberg_tag = format!("Gutenberg #{}", book.id);
                                let mut meta = format!("{downloads_text} · {gutenberg_tag}");
                                if !languages.is_empty() {
                                    meta = format!("{meta} · {languages}");
                                }
                                ui.label(
                                    egui::RichText::new(meta).small().color(tokens.muted),
                                );
                                if !blurb.is_empty() {
                                    ui.add_space(2.0);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&blurb)
                                                .small()
                                                .color(tokens.muted),
                                        )
                                        .wrap(),
                                    );
                                }
                                ui.add_space(6.0);
                                if in_library {
                                    ui.add_enabled(
                                        false,
                                        egui::Button::new(tr(
                                            app,
                                            "discover.added",
                                            "In library",
                                        )),
                                    );
                                } else if this_downloading {
                                    ui.add_enabled(
                                        false,
                                        egui::Button::new("Downloading…"),
                                    );
                                } else {
                                    let dl_label = "Download".to_string();
                                    let dfont = egui::FontId::proportional(14.0);
                                    let dtw = ui
                                        .painter()
                                        .layout_no_wrap(
                                            dl_label.clone(),
                                            dfont.clone(),
                                            tokens.accent_ink,
                                        )
                                        .size()
                                        .x;
                                    let dresp = ui.add_enabled(
                                        !is_downloading,
                                        egui::Button::new("")
                                            .fill(tokens.accent)
                                            .min_size(egui::vec2((dtw + 40.0).max(96.0), 34.0)),
                                    );
                                    let dstart = dresp.rect.center().x - (14.0 + 6.0 + dtw) * 0.5;
                                    crate::svg_assets::paint_icon_at(
                                        ui.ctx(),
                                        ui.painter(),
                                        egui::pos2(dstart + 7.0, dresp.rect.center().y),
                                        14.0,
                                        crate::svg_assets::UiIcon::Plus,
                                        tokens.accent_ink,
                                    );
                                    ui.painter().text(
                                        egui::pos2(dstart + 20.0, dresp.rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        dl_label,
                                        dfont,
                                        tokens.accent_ink,
                                    );
                                    if dresp.clicked() {
                                        download_request = Some(book.clone());
                                    }
                                }
                            });
                        });
                    });
                ui.add_space(10.0);
            }
            if has_more {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !is_searching,
                            egui::Button::new(tr(app, "discover.loadMore", "Load more")),
                        )
                        .clicked()
                    {
                        load_more_clicked = true;
                    }
                });
            }
            if !show_added_sidebar {
                ui.add_space(12.0);
                show_added_books_sidebar(
                    app,
                    ui,
                    &tokens,
                    &learning_language_now,
                    &mut open_added_id,
                    &mut remove_added_id,
                );
            }
        });
        });
        if show_added_sidebar {
            ui.add_space(14.0);
            ui.vertical(|ui| {
                ui.set_width(sidebar_w);
                show_added_books_sidebar(
                    app,
                    ui,
                    &tokens,
                    &learning_language_now,
                    &mut open_added_id,
                    &mut remove_added_id,
                );
            });
        }
    });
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
        if app.selected_text_id.as_deref() == Some(id.as_str()) {
            app.selected_text_id = None;
        }
        state_lock().confirm_remove_id = None;
        app.save();
        app.set_status(tr(app, "toast.userBookRemoved", "Book removed."));
    }

    if load_more_clicked {
        let (query, source, sort, gut_page, mw_page, mw_token, level) = {
            let st = state_lock();
            (
                st.query.clone(),
                st.source,
                st.sort,
                st.gut_page,
                st.mw_page,
                st.mw_continue_token.clone(),
                st.level.clone(),
            )
        };
        match source {
            DiscoverSource::Gutenberg => start_search(
                query,
                language.clone(),
                sort,
                level,
                gut_page.saturating_add(1),
                true,
            ),
            DiscoverSource::Wikipedia => start_mediawiki_search(
                query,
                wiki_api_lang.clone(),
                MediaWikiSource::Wikipedia,
                sort,
                mw_page.saturating_add(1),
                mw_token,
                true,
            ),
            DiscoverSource::Wikinews => start_mediawiki_search(
                query,
                wiki_api_lang.clone(),
                MediaWikiSource::Wikinews,
                sort,
                mw_page.saturating_add(1),
                mw_token,
                true,
            ),
        }
    }
    if let Some(book) = download_request {
        start_download(book, learning_language_now.clone());
    }
    if let Some((book, learning_language)) = mw_download_request {
        start_mediawiki_download(book, learning_language);
    }
}

fn show_added_books_sidebar(
    app: &WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    learning_language: &str,
    open_id: &mut Option<String>,
    remove_id: &mut Option<String>,
) {
    let added: Vec<&TextDoc> = app
        .data
        .texts
        .iter()
        .filter(|t| {
            let lang_ok = t.language.trim().is_empty()
                || t.language.eq_ignore_ascii_case(learning_language);
            let is_discover = t.gutenberg_id.is_some()
                || matches!(
                    t.kind.to_ascii_lowercase().as_str(),
                    "gutenberg" | "wikipedia" | "wikinews"
                );
            lang_ok && is_discover
        })
        .collect();
    let confirm_id = state_lock().confirm_remove_id.clone();
    egui::Frame::new()
        .fill(tokens.panel)
        .stroke(crate::app::glass_card_stroke(&tokens))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new(tr(app, "discover.infoHeading", "HOW IT WORKS"))
                    .size(10.5)
                    .strong()
                    .color(tokens.muted),
            );
            ui.label(
                egui::RichText::new(tr(app, "discover.addedHeading", "Your added books"))
                    .size(16.0)
                    .strong()
                    .font(crate::app::heading_font(16.0, &app.data.prefs.theme))
                    .color(tokens.ink),
            );
            ui.add_space(6.0);
            if added.is_empty() {
                ui.label(
                    egui::RichText::new(tr(
                        app,
                        "discover.addedEmpty",
                        "Books and articles you add appear here.",
                    ))
                    .small()
                    .color(tokens.muted),
                );
                return;
            }
            egui::ScrollArea::vertical()
                .id_salt("discover-added-sidebar-scroll")
                .max_height(460.0)
                .show(ui, |ui| {
                    for doc in &added {
                        let armed = confirm_id.as_deref() == Some(doc.id.as_str());
                        egui::Frame::new()
                            .fill(tokens.panel_strong)
                            .stroke(crate::app::glass_card_stroke(&tokens))
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if app.data.prefs.show_covers
                                        && !doc.cover_url.trim().is_empty()
                                    {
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
                                            ui.label(
                                                egui::RichText::new(&doc.author)
                                                    .size(11.0)
                                                    .color(tokens.muted),
                                            );
                                        }
                                        ui.horizontal(|ui| {
                                            if armed {
                                                if ui
                                                    .small_button(
                                                        egui::RichText::new("Confirm")
                                                            .color(tokens.red),
                                                    )
                                                    .clicked()
                                                {
                                                    *remove_id = Some(doc.id.clone());
                                                }
                                                if ui.small_button("Cancel").clicked() {
                                                    state_lock().confirm_remove_id = None;
                                                }
                                            } else {
                                                if ui.small_button("Open").clicked() {
                                                    *open_id = Some(doc.id.clone());
                                                }
                                                if ui
                                                    .small_button(
                                                        egui::RichText::new("Remove")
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
                        ui.add_space(6.0);
                    }
                });
        });
}
