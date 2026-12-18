//! Domain model for the native experiment.
//!
//! Deliberately simpler than the web/Tauri state: one YAML file for the whole
//! experiment. Compatibility with the production `records/v1` store is a
//! follow-up integration step (the Tauri store modules are private to
//! `src-tauri`); field names and semantics mirror the TS state where it
//! matters for the ported logic (SRS fields, vocab statuses).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub fn today_iso() -> String {
    days_to_iso(days_since_epoch())
}

pub fn add_days_iso(days: i64) -> String {
    days_to_iso(days_since_epoch() + days)
}

pub fn days_since_epoch() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    secs.div_euclid(86_400)
}

/// Howard Hinnant's civil-from-days algorithm (public domain formula).
pub fn days_to_iso(z_in: i64) -> String {
    let z = z_in + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days-from-civil for a `YYYY-MM-DD` string; `None` when malformed.
pub fn iso_to_days(iso: &str) -> Option<i64> {
    let mut parts = iso.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// Current UTC timestamp as `YYYY-MM-DDTHH:MM:SSZ` (second precision).
pub fn now_iso() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        days_to_iso(days),
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VocabStatus {
    New,
    Learning,
    Known,
    Ignored,
}

impl VocabStatus {
    pub fn all() -> [VocabStatus; 4] {
        [
            VocabStatus::New,
            VocabStatus::Learning,
            VocabStatus::Known,
            VocabStatus::Ignored,
        ]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            VocabStatus::New => "new",
            VocabStatus::Learning => "learning",
            VocabStatus::Known => "known",
            VocabStatus::Ignored => "ignored",
        }
    }

    pub fn from_str_lossy(value: &str) -> VocabStatus {
        match value {
            "learning" => VocabStatus::Learning,
            "known" => VocabStatus::Known,
            "ignored" => VocabStatus::Ignored,
            _ => VocabStatus::New,
        }
    }
}

impl Default for VocabStatus {
    fn default() -> Self {
        VocabStatus::New
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WordEntry {
    #[serde(default)]
    pub word: String,
    #[serde(default)]
    pub status: VocabStatus,
    #[serde(default)]
    pub translation: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub example: String,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub source_title: String,
    /// German article (der/die/das) when known (production `article`).
    #[serde(default)]
    pub article: String,
    /// Remote image URL attached to the word (production `imageUrl`).
    #[serde(default)]
    pub image_url: String,
    // SRS scheduling fields (mirror sm2.ts SrsEntry).
    #[serde(default)]
    pub repetition: i64,
    #[serde(default)]
    pub interval: i64,
    #[serde(default = "default_efactor")]
    pub efactor: f64,
    #[serde(default)]
    pub stability: f64,
    #[serde(default = "default_difficulty")]
    pub difficulty: f64,
    #[serde(default)]
    pub next_date: String,
    #[serde(default)]
    pub last_reviewed_at: String,
    #[serde(default)]
    pub added_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub learning_started_at: String,
    #[serde(default = "default_algorithm")]
    pub srs_algorithm: String,
}

fn default_efactor() -> f64 {
    2.5
}
fn default_difficulty() -> f64 {
    5.0
}
fn default_algorithm() -> String {
    "sm2".to_string()
}

impl Default for WordEntry {
    fn default() -> Self {
        WordEntry {
            word: String::new(),
            status: VocabStatus::New,
            translation: String::new(),
            note: String::new(),
            example: String::new(),
            context: String::new(),
            source_title: String::new(),
            article: String::new(),
            image_url: String::new(),
            repetition: 0,
            interval: 0,
            efactor: 2.5,
            stability: 0.0,
            difficulty: 5.0,
            next_date: today_iso(),
            last_reviewed_at: String::new(),
            added_at: now_iso(),
            updated_at: now_iso(),
            learning_started_at: String::new(),
            srs_algorithm: "sm2".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TextDoc {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub language: String,
    /// Optional CEFR level badge (e.g. "A1"), mirrors the production library.
    #[serde(default)]
    pub level: String,
    /// Free-form tags (production `tags`, edited via the book dialog).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Cover image: `data:` URL for extracted covers or http(s) URL for
    /// catalog covers.
    #[serde(default)]
    pub cover_url: String,
    #[serde(default)]
    pub content: String,
    /// Local source file path (PDF imports only; "" otherwise). The
    /// desktop reader renders the matching page image above the text.
    #[serde(default)]
    pub source_path: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    /// Reading position as a character offset into `content`.
    #[serde(default)]
    pub position_chars: usize,
    /// Per-page OCR data (production `pdfOcrPages`) for scanned-PDF /
    /// image OCR imports and production imports: each page's size,
    /// OCR text, corrected text, and word boxes for the reader
    /// page-image overlay. Empty for non-OCR texts.
    #[serde(default)]
    pub pdf_ocr_pages: Vec<PdfOcrPage>,
    /// OCR engine that produced `pdf_ocr_pages` (production
    /// `pdfOcrEngine`), e.g. "paddleocr" / "tesseract".
    #[serde(default)]
    pub pdf_ocr_engine: String,
}

/// One OCR word (or line) box in page-image pixels (production
/// `PdfOcrWord` in `pdf-page-text.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrWordBox {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default)]
    pub width: f64,
    #[serde(default)]
    pub height: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
}

/// One scanned page's OCR record (production `PdfOcrPage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfOcrPage {
    #[serde(
        rename = "imageName",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub image_name: String,
    /// Page image width in pixels (0 when unknown).
    #[serde(default)]
    pub width: f64,
    /// Page image height in pixels (0 when unknown).
    #[serde(default)]
    pub height: f64,
    /// Raw OCR text for the page.
    #[serde(default)]
    pub text: String,
    /// User-corrected page text (production `correctedText`); `None`
    /// means never corrected (production checks property presence).
    #[serde(
        rename = "correctedText",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub corrected_text: Option<String>,
    /// Source OCR word boxes.
    #[serde(default)]
    pub words: Vec<OcrWordBox>,
    /// Source OCR line boxes (fallback when `words` is empty).
    #[serde(default)]
    pub lines: Vec<OcrWordBox>,
    #[serde(
        rename = "boundsVersion",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub bounds_version: String,
}

impl PdfOcrPage {
    /// Production `effectivePdfPageText`: corrected text when present,
    /// else the OCR text, else joined lines, else joined words.
    pub fn effective_text(&self) -> String {
        if let Some(corrected) = &self.corrected_text {
            return corrected.trim().to_string();
        }
        let text = self.text.trim();
        if !text.is_empty() {
            return text.to_string();
        }
        let lines: Vec<&str> = self
            .lines
            .iter()
            .map(|line| line.text.trim())
            .filter(|text| !text.is_empty())
            .collect();
        if !lines.is_empty() {
            return lines.join("\n");
        }
        self.words
            .iter()
            .map(|word| word.text.trim())
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Production `getPdfOcrPageWords`: the stored words, or word
    /// boxes estimated from the line boxes when there are none.
    pub fn source_words(&self) -> Vec<OcrWordBox> {
        let words: Vec<OcrWordBox> = self
            .words
            .iter()
            .filter(|word| !word.text.trim().is_empty())
            .cloned()
            .collect();
        if !words.is_empty() {
            return words;
        }
        self.lines.iter().flat_map(estimate_line_words).collect()
    }
}

/// Estimate word boxes from a line box by splitting its text on
/// whitespace and distributing the line width proportionally to
/// normalized word lengths (the native stand-in for production's
/// canvas-measured `layoutPdfOcrLineWords`).
fn estimate_line_words(line: &OcrWordBox) -> Vec<OcrWordBox> {
    let texts: Vec<&str> = line.text.split_whitespace().collect();
    if texts.is_empty() {
        return Vec::new();
    }
    if finite_rect(line).is_none() || texts.len() == 1 {
        return texts
            .iter()
            .map(|text| OcrWordBox {
                text: (*text).to_string(),
                ..line.clone()
            })
            .collect();
    }
    let weights: Vec<f64> = texts
        .iter()
        .map(|text| normalize_overlay_word(text).chars().count().max(1) as f64)
        .collect();
    let total: f64 = weights.iter().sum();
    let mut offset = 0.0;
    texts
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let width = if index + 1 == texts.len() {
                line.width - offset
            } else {
                line.width * (weights[index] / total)
            };
            let word = OcrWordBox {
                text: (*text).to_string(),
                x: line.x + offset,
                y: line.y,
                width: width.max(0.5),
                height: line.height,
                confidence: line.confidence,
            };
            offset += width;
            word
        })
        .collect()
}

/// Production `normalizedOverlayWord`: lowercase, keeping only
/// letters, numbers, apostrophes and hyphens.
pub fn normalize_overlay_word(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'' || *c == '\u{2019}' || *c == '-')
        .collect()
}

fn finite_rect(word: &OcrWordBox) -> Option<(f64, f64, f64, f64)> {
    if word.x.is_finite()
        && word.y.is_finite()
        && word.width.is_finite()
        && word.height.is_finite()
        && word.width > 0.0
        && word.height > 0.0
    {
        Some((word.x, word.y, word.width, word.height))
    } else {
        None
    }
}

fn merged_overlay_word(source_words: &[OcrWordBox], text: String) -> OcrWordBox {
    let mut next = source_words.first().cloned().unwrap_or_default();
    next.text = text;
    let rects: Option<Vec<(f64, f64, f64, f64)>> = source_words.iter().map(finite_rect).collect();
    if let Some(rects) = rects.filter(|rects| !rects.is_empty()) {
        let x = rects
            .iter()
            .map(|rect| rect.0)
            .fold(f64::INFINITY, f64::min);
        let y = rects
            .iter()
            .map(|rect| rect.1)
            .fold(f64::INFINITY, f64::min);
        let right = rects
            .iter()
            .map(|rect| rect.0 + rect.2)
            .fold(f64::NEG_INFINITY, f64::max);
        let bottom = rects
            .iter()
            .map(|rect| rect.1 + rect.3)
            .fold(f64::NEG_INFINITY, f64::max);
        next.x = x;
        next.y = y;
        next.width = right - x;
        next.height = bottom - y;
    }
    next
}

fn split_overlay_word(source_word: &OcrWordBox, target_words: &[String]) -> Vec<OcrWordBox> {
    let Some((x, y, width, height)) = finite_rect(source_word) else {
        return target_words
            .iter()
            .map(|text| OcrWordBox {
                text: text.clone(),
                ..source_word.clone()
            })
            .collect();
    };
    if target_words.len() < 2 {
        return target_words
            .iter()
            .map(|text| OcrWordBox {
                text: text.clone(),
                ..source_word.clone()
            })
            .collect();
    }
    let weights: Vec<f64> = target_words
        .iter()
        .map(|text| normalize_overlay_word(text).chars().count().max(1) as f64)
        .collect();
    let total: f64 = weights.iter().sum();
    let mut offset = 0.0;
    target_words
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let word_width = if index + 1 == target_words.len() {
                width - offset
            } else {
                width * (weights[index] / total)
            };
            let word = OcrWordBox {
                text: text.clone(),
                x: x + offset,
                y,
                width: word_width.max(0.5),
                height,
                confidence: source_word.confidence,
            };
            offset += word_width;
            word
        })
        .collect()
}

fn reconcile_word_span(source_words: &[OcrWordBox], target_words: &[String]) -> Vec<OcrWordBox> {
    if target_words.is_empty() || source_words.is_empty() {
        return Vec::new();
    }
    if source_words.len() == target_words.len() {
        return target_words
            .iter()
            .enumerate()
            .map(|(index, text)| OcrWordBox {
                text: text.clone(),
                ..source_words[index].clone()
            })
            .collect();
    }
    if target_words.len() < source_words.len() {
        return target_words
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let start = index * source_words.len() / target_words.len();
                let end = ((index + 1) * source_words.len() / target_words.len()).max(start + 1);
                merged_overlay_word(&source_words[start..end], text.clone())
            })
            .collect();
    }
    source_words
        .iter()
        .enumerate()
        .flat_map(|(index, source_word)| {
            let start = index * target_words.len() / source_words.len();
            let end = ((index + 1) * target_words.len() / source_words.len()).max(start + 1);
            split_overlay_word(source_word, &target_words[start..end])
        })
        .collect()
}

/// LCS anchor pairs between normalized source and target words
/// (production `matchingWordAnchors`).
fn matching_word_anchors(
    source_words: &[OcrWordBox],
    target_words: &[String],
) -> Vec<(usize, usize)> {
    let left: Vec<String> = source_words
        .iter()
        .map(|word| normalize_overlay_word(&word.text))
        .collect();
    let right: Vec<String> = target_words
        .iter()
        .map(|word| normalize_overlay_word(word))
        .collect();
    let columns = right.len() + 1;
    let cells = (left.len() + 1) * columns;
    if cells > 4_000_000 {
        return Vec::new();
    }
    let mut lengths = vec![0u32; cells];
    for l in (0..left.len()).rev() {
        for r in (0..right.len()).rev() {
            let index = l * columns + r;
            lengths[index] = if !left[l].is_empty() && left[l] == right[r] {
                lengths[(l + 1) * columns + r + 1] + 1
            } else {
                lengths[(l + 1) * columns + r].max(lengths[index + 1])
            };
        }
    }
    let mut anchors = Vec::new();
    let (mut l, mut r) = (0usize, 0usize);
    while l < left.len() && r < right.len() {
        if !left[l].is_empty() && left[l] == right[r] {
            anchors.push((l, r));
            l += 1;
            r += 1;
        } else if lengths[(l + 1) * columns + r] >= lengths[l * columns + r + 1] {
            l += 1;
        } else {
            r += 1;
        }
    }
    anchors
}

/// Port of production `reconcilePdfPageWords`: align source OCR word
/// boxes to the (possibly corrected) target word sequence, merging
/// or splitting boxes between LCS anchors so every target word gets
/// a box. `target_words` are token texts with trailing punctuation
/// attached, as the reader's tokenizer produces them.
pub fn reconcile_ocr_words(
    source_words: &[OcrWordBox],
    target_words: &[String],
) -> Vec<OcrWordBox> {
    let source: Vec<OcrWordBox> = source_words
        .iter()
        .filter(|word| !word.text.trim().is_empty())
        .cloned()
        .collect();
    if source.is_empty() || target_words.is_empty() {
        return Vec::new();
    }
    let anchors = matching_word_anchors(&source, target_words);
    let mut result: Vec<OcrWordBox> = Vec::new();
    let (mut source_start, mut target_start) = (0usize, 0usize);
    for (source_index, target_index) in anchors
        .into_iter()
        .chain(std::iter::once((source.len(), target_words.len())))
    {
        result.extend(reconcile_word_span(
            &source[source_start..source_index],
            &target_words[target_start..target_index],
        ));
        if source_index < source.len() && target_index < target_words.len() {
            result.push(OcrWordBox {
                text: target_words[target_index].clone(),
                ..source[source_index].clone()
            });
        }
        source_start = source_index + 1;
        target_start = target_index + 1;
    }
    result
}

impl Default for OcrWordBox {
    fn default() -> Self {
        OcrWordBox {
            text: String::new(),
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            confidence: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub code: String,
    /// Keyed by `tokenizer::vocabulary_word_key`.
    #[serde(default)]
    pub vocab: BTreeMap<String, WordEntry>,
    #[serde(default)]
    pub reviews_by_day: BTreeMap<String, i64>,
    /// Archived book ids for this profile (production
    /// `profile.archivedBookIds`): texts listed here are hidden under
    /// the library's default "Active" status filter.
    #[serde(default)]
    pub archived_book_ids: Vec<String>,
}

impl Profile {
    pub fn new(code: &str, name: &str) -> Self {
        Profile {
            name: name.to_string(),
            code: code.to_string(),
            vocab: BTreeMap::new(),
            reviews_by_day: BTreeMap::new(),
            archived_book_ids: Vec::new(),
        }
    }
}

/// Production bookmark palette (`src/web/js/reader/bookmarks.ts`
/// `BOOKMARK_COLORS`): stored verbatim as names. There is no "none" —
/// every bookmark carries one of these colors.
pub const BOOKMARK_COLORS: [&str; 5] = ["amber", "red", "green", "blue", "purple"];
/// Production default bookmark color (`cleanColor` fallback / dialog
/// pre-check / `addReaderBookmark` default parameter).
pub const DEFAULT_BOOKMARK_COLOR: &str = "amber";

pub fn default_bookmark_color() -> String {
    DEFAULT_BOOKMARK_COLOR.to_string()
}

/// Production `cleanColor`: known palette names pass through verbatim,
/// anything else (including "") becomes amber.
pub fn clean_bookmark_color(color: &str) -> &'static str {
    match color {
        "red" => "red",
        "green" => "green",
        "blue" => "blue",
        "purple" => "purple",
        _ => "amber",
    }
}

/// Next palette color after `current` (the reader menu's color-dot
/// cycle); unknown values are treated as amber first.
pub fn next_bookmark_color(current: &str) -> String {
    let current = clean_bookmark_color(current);
    let index = BOOKMARK_COLORS
        .iter()
        .position(|&color| color == current)
        .unwrap_or(0);
    BOOKMARK_COLORS[(index + 1) % BOOKMARK_COLORS.len()].to_string()
}

/// Production `cleanLabel` cleaning (trim, collapse whitespace, cap at
/// 160 chars) *without* the "Bookmark {n}" fallback substitution: the
/// native `b` toggle stores an empty label and the menu TextEdit shows
/// the text snippet as its hint instead.
/// Production `parseTagList` (utils.ts): trim + collapse whitespace
/// per tag, drop empties, case-insensitive dedupe keeping the first
/// spelling. Accepts both the comma-joined edit-dialog form and an
/// already-split list (production records store arrays).
pub fn clean_tag_list(items: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    for raw in items {
        let tag: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if tag.is_empty() {
            continue;
        }
        let key = tag.to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        tags.push(tag);
    }
    tags
}

pub fn parse_tag_list_str(value: &str) -> Vec<String> {
    let parts: Vec<String> = value.split(',').map(|s| s.to_string()).collect();
    clean_tag_list(&parts)
}

pub fn clean_bookmark_label(label: &str) -> String {
    let collapsed = label.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(160).collect()
}

/// One reader bookmark. Native identity/sort key stays the global
/// char `offset` (jump resolves it to the containing word token);
/// the remaining fields mirror production's `WhReaderBookmark`
/// (`src/web/js/reader/bookmarks.ts`) so records interop both ways:
/// `word_index` is the global word ordinal, `anchor_offset` the
/// global char offset of the anchor token (same value as `offset`
/// for natively created bookmarks).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BookmarkItem {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_bookmark_color")]
    pub color: String,
    #[serde(default = "default_bookmark_page")]
    pub page: usize,
    #[serde(default, rename = "scrollTop")]
    pub scroll_top: usize,
    #[serde(default, rename = "wordIndex")]
    pub word_index: Option<usize>,
    pub offset: usize,
    #[serde(default, rename = "anchorOffset")]
    pub anchor_offset: Option<usize>,
    #[serde(default, rename = "anchorWord")]
    pub anchor_word: Option<String>,
    #[serde(default, rename = "anchorBefore")]
    pub anchor_before: Option<String>,
    #[serde(default, rename = "anchorAfter")]
    pub anchor_after: Option<String>,
    #[serde(default, rename = "wordAlgorithm")]
    pub word_algorithm: Option<String>,
    #[serde(default, rename = "createdAt")]
    pub created_at: String,
}

fn default_bookmark_page() -> usize {
    1
}

/// Production bookmark ids are `crypto.randomUUID()` (fallback
/// `bookmark-<base36>-<rand>`); native has no uuid dependency, so
/// mint from the clock plus the char offset.
pub fn new_bookmark_id(offset: usize) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("bookmark-{nanos:x}-{offset:x}")
}

impl BookmarkItem {
    /// Bookmark as created by the `b` toggle: empty label, default
    /// (amber) color — production `addReaderBookmark("", position)`
    /// semantics, minus the default-label substitution.
    pub fn new(offset: usize) -> Self {
        BookmarkItem {
            id: new_bookmark_id(offset),
            label: String::new(),
            color: DEFAULT_BOOKMARK_COLOR.to_string(),
            page: 1,
            scroll_top: 0,
            word_index: None,
            offset,
            anchor_offset: Some(offset),
            anchor_word: None,
            anchor_before: None,
            anchor_after: None,
            word_algorithm: None,
            created_at: String::new(),
        }
    }
}

impl Default for BookmarkItem {
    fn default() -> Self {
        BookmarkItem::new(0)
    }
}

/// Backward-compatible bookmark wire form: pre-labels state files hold
/// bare offsets (`[1, 42]`); current files hold full objects; production
/// records hold objects without `offset` (char offset lives in
/// `anchorOffset` there). Serialize always emits the full object
/// (derived `Serialize` above).
#[derive(Deserialize)]
#[serde(untagged)]
enum BookmarkItemDe {
    Num(usize),
    Full {
        #[serde(default)]
        id: String,
        #[serde(default)]
        label: String,
        #[serde(default = "default_bookmark_color")]
        color: String,
        #[serde(default = "default_bookmark_page")]
        page: usize,
        #[serde(default, rename = "scrollTop")]
        scroll_top: usize,
        #[serde(default, rename = "wordIndex")]
        word_index: Option<usize>,
        #[serde(default)]
        offset: usize,
        #[serde(default, rename = "anchorOffset")]
        anchor_offset: Option<usize>,
        #[serde(default, rename = "anchorWord")]
        anchor_word: Option<String>,
        #[serde(default, rename = "anchorBefore")]
        anchor_before: Option<String>,
        #[serde(default, rename = "anchorAfter")]
        anchor_after: Option<String>,
        #[serde(default, rename = "wordAlgorithm")]
        word_algorithm: Option<String>,
        #[serde(default, rename = "createdAt")]
        created_at: String,
    },
}

impl<'de> Deserialize<'de> for BookmarkItem {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match BookmarkItemDe::deserialize(deserializer)? {
            BookmarkItemDe::Num(offset) => Ok(BookmarkItem::new(offset)),
            BookmarkItemDe::Full {
                id,
                label,
                color,
                page,
                scroll_top,
                word_index,
                offset,
                anchor_offset,
                anchor_word,
                anchor_before,
                anchor_after,
                word_algorithm,
                created_at,
            } => {
                // Production-shaped rows carry the char offset only as
                // `anchorOffset`; native identity keys on `offset`.
                let offset = if offset != 0 {
                    offset
                } else {
                    anchor_offset.unwrap_or(0)
                };
                Ok(BookmarkItem {
                    id: if id.trim().is_empty() {
                        new_bookmark_id(offset)
                    } else {
                        id
                    },
                    label,
                    color,
                    page: page.max(1),
                    scroll_top,
                    word_index,
                    offset,
                    anchor_offset: Some(anchor_offset.unwrap_or(offset)),
                    anchor_word,
                    anchor_before,
                    anchor_after,
                    word_algorithm,
                    created_at,
                })
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prefs {
    /// familiar | alt | classic-light | classic-dark | pixel
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_locale")]
    pub locale: String,
    #[serde(default = "default_lang")]
    pub learning_language: String,
    #[serde(default = "default_font_size")]
    pub reader_font_size: f32,
    #[serde(default = "default_pref_algorithm")]
    pub srs_algorithm: String,
    #[serde(default = "default_true")]
    pub auto_add_learning_only: bool,
    #[serde(default = "default_true")]
    pub hide_known_ignored: bool,
    #[serde(default)]
    pub highlight_new: bool,
    /// Color/underline word tokens by status in the reader
    /// (production `highlightTokens`, default on).
    #[serde(default = "default_true")]
    pub highlight_tokens: bool,
    /// Mark a freshly clicked unknown word as Learning right away
    /// (production `autoLearnOnClick`, default off).
    #[serde(default)]
    pub auto_learn_on_click: bool,
    /// Highlight the currently spoken word during TTS read-along
    /// (production `ttsWordHighlight`, default on).
    #[serde(default = "default_true")]
    pub tts_word_highlight: bool,
    /// Migration marker for the ttsWordHighlight default
    /// (production `ttsWordHighlightDefaultVersion`, always 1).
    #[serde(default = "default_tts_highlight_version")]
    pub tts_word_highlight_default_version: i64,
    /// Word removal behavior: "ignored" (keep entry) or "delete"
    /// (production `removalBehavior`, preserved verbatim).
    #[serde(default = "default_removal_behavior")]
    pub removal_behavior: String,
    /// Persisted flashcards reverse direction (production
    /// `reviewReverse`, default off).
    #[serde(default)]
    pub review_reverse: bool,
    /// Flashcards review chart type: "heatmap" (default),
    /// "dueForecast", "intervals", "easeDistribution" or
    /// "repetitions" (production `reviewGraphType`).
    #[serde(default = "default_review_graph_type")]
    pub review_graph_type: String,
    /// Show the upcoming-reviews list in Flashcards (production
    /// `reviewUpcomingVisible`, default off).
    #[serde(default)]
    pub review_upcoming_visible: bool,
    /// Translator view source/target languages (production
    /// `translationSourceLanguage`/`translationTargetLanguage`;
    /// empty = derive from learning/UI language at use).
    #[serde(default)]
    pub translation_source_language: String,
    #[serde(default)]
    pub translation_target_language: String,
    /// AI reasoning effort: "" (do not send) or minimal/low/medium/
    /// high/max (production `aiExplanationEffort`).
    #[serde(default)]
    pub ai_explanation_effort: String,
    /// Cached AI model list from endpoint discovery (production
    /// `aiExplanationModelsCache`), preserved opaquely.
    #[serde(default)]
    pub ai_explanation_models_cache: Option<serde_yaml_ng::Value>,
    /// Word detection algorithm: "modern" (default) or "classic"
    /// (production `wordDetectionAlgorithm`).
    #[serde(default = "default_word_detection_algorithm")]
    pub word_detection_algorithm: String,
    /// Interface zoom scale percent 80-150 (production `uiScale`).
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f64,
    /// Last opened text per learning language (production
    /// `lastReadTextIds`).
    #[serde(default)]
    pub last_read_text_ids: BTreeMap<String, String>,
    /// Graphs heatmap range: "recent" (default) or "all"
    /// (production `graphRange`).
    #[serde(default = "default_graph_range")]
    pub graph_range: String,
    #[serde(default)]
    pub dictionary_url: String,
    /// AI explanations enabled (production `aiExplanationsEnabled`,
    /// default off). Endpoint/model/key are preserved dormant while
    /// disabled; see `ai_explanations_configured`.
    #[serde(default)]
    pub ai_explanations_enabled: bool,
    /// One-shot migration marker: pre-field state files had no
    /// enabled flag, so `Store::load` seeds the flag from a
    /// non-empty endpoint exactly once (then this is true).
    #[serde(default)]
    pub ai_explanations_enabled_migrated: bool,
    /// Full chat-completions URL for the reader's "Explain with AI" button;
    /// empty disables AI explanations.
    #[serde(default)]
    pub ai_endpoint: String,
    #[serde(default)]
    pub ai_model: String,
    #[serde(default)]
    pub ai_api_key: String,
    /// Word auto-translation provider: "google" (default), "deepl", or
    /// "lmstudio" (mirrors production `translationProvider`).
    #[serde(default = "default_translation_provider")]
    pub translation_provider: String,
    #[serde(default)]
    pub deepl_api_key: String,
    #[serde(default = "default_lmstudio_endpoint")]
    pub lmstudio_endpoint: String,
    #[serde(default)]
    pub lmstudio_model: String,
    /// Auto-translate words with an empty translation on selection
    /// (production `autoTranslateWords`, default on).
    #[serde(default = "default_true")]
    pub auto_translate_words: bool,
    /// Reader bookmarks: text id -> bookmarks sorted by char offset
    /// (mirrors production `preferences.readerBookmarks`; legacy bare
    /// offsets deserialize via `BookmarkItem`'s custom `Deserialize`).
    #[serde(default)]
    pub reader_bookmarks: BTreeMap<String, Vec<BookmarkItem>>,
    /// Statuses included in Anki TSV export (production default: learning).
    #[serde(default = "default_anki_statuses")]
    pub anki_export_statuses: Vec<String>,
    /// Reader body font family: "serif" (default), "sans", or "dyslexia".
    #[serde(default = "default_reader_font")]
    pub reader_font_family: String,
    /// First-run language onboarding already dismissed (production
    /// `languageOnboardingDone`). The Pocket dialog shows at startup on
    /// Android while this is false; desktop never shows it.
    #[serde(default)]
    pub language_onboarding_done: bool,
    /// Short feedback sounds after rating a flashcard or changing a word
    /// status (production `statusSoundsEnabled`, default on). Desktop-only
    /// playback; see `tts::play_status_sound` / `play_review_grade_sound`.
    #[serde(default = "default_true")]
    pub status_sounds_enabled: bool,
    /// Update-check opt-out (production `disableUpdateCheck`).
    #[serde(default)]
    pub disable_update_check: bool,
    /// Last skipped app version (production `skippedVersion`).
    #[serde(default)]
    pub skipped_version: String,
    /// First-run privacy choice made (production `privacyChoiceMade`);
    /// gates the startup update check exactly like production.
    #[serde(default)]
    pub privacy_choice_made: bool,
    /// Feedback-sound volume 0..=1 (production `statusSoundVolume`,
    /// slider 0–100% in steps of 5). Stored raw; clamped at use.
    #[serde(default = "default_sound_volume")]
    pub status_sound_volume: f32,
    /// Completed in-text review guesses (production
    /// `inTextReviewCompletedGuesses`): the "What does this word mean?"
    /// prompt is shown only while this is below
    /// `IN_TEXT_REVIEW_PROMPT_COMPLETION_LIMIT` (3).
    #[serde(default)]
    pub in_text_review_completed_guesses: i64,
    /// In-text review while reading (production `inTextReview`, default
    /// on): due Learning words mask their translation behind the
    /// Show-answer reveal in the reader panel.
    #[serde(default = "default_true")]
    pub in_text_review: bool,
    /// Book-card statistics values (production `cardStatsMode`):
    /// "percentages" | "counts" | "both".
    #[serde(default = "default_card_stats_mode")]
    pub card_stats_mode: String,
    /// Show per-book statistics on library cards (production
    /// `showCardStats`, default on).
    #[serde(default = "default_true")]
    pub show_card_stats: bool,
    /// Show book cover thumbnails when available (production
    /// `showCovers`, default on).
    #[serde(default = "default_true")]
    pub show_covers: bool,
    /// Selected-word panel items (production `selectedWordPanelItems`):
    /// which sections/actions the reader word panel shows, in order.
    #[serde(default = "default_word_panel_items")]
    pub selected_word_panel_items: Vec<WordPanelItemSetting>,
    /// Fetch an AI explanation automatically when a word without one
    /// is opened (production `aiExplanationAutoTrigger`, default off).
    #[serde(default)]
    pub ai_explanation_auto_trigger: bool,
    /// Reader line height preset: "compact" | "normal" | "loose"
    /// (production `readerLineHeight`, default "normal").
    #[serde(default = "default_reader_line_height")]
    pub reader_line_height: String,
    /// Reader text alignment: "left" | "justify"
    /// (production `readerTextAlign`, default "left").
    #[serde(default = "default_reader_text_align")]
    pub reader_text_align: String,
    /// Reader content max width preset: "narrow" | "medium" | "wide" |
    /// "full" (production `readerMaxWidth`, default "wide").
    #[serde(default = "default_reader_max_width")]
    pub reader_max_width: String,
    /// Reader focus mode (production `readerFocusMode`, default off):
    /// hides the app sidebar while reading.
    #[serde(default)]
    pub reader_focus_mode: bool,
    /// Word panel visible in the reader (production
    /// `readerWordPanelVisible`, default on).
    #[serde(default = "default_true")]
    pub reader_word_panel_visible: bool,
    /// Reader word-panel width px, clamped 300..=720 at use/import
    /// (production `readerSidebarWidth`, default 380).
    #[serde(default = "default_reader_sidebar_width")]
    pub reader_sidebar_width: i64,
    /// Library import-panel width px, clamped 280..=600 at use/import
    /// (production `librarySidebarWidth`, default 360).
    #[serde(default = "default_library_sidebar_width")]
    pub library_sidebar_width: i64,
    /// Larger touch targets (production `touchControls`, default off).
    #[serde(default)]
    pub touch_controls: bool,
    /// Color Learning tokens by SRS level palette (production
    /// `dynamicLearningColors`, default on).
    #[serde(default = "default_true")]
    pub dynamic_learning_colors: bool,
    /// SRS-level learning colors hex[5] (production `learningColors`).
    #[serde(default = "default_learning_colors")]
    pub learning_colors: Vec<String>,
    /// Status token colors (production `colorNew` etc.).
    #[serde(default = "default_color_new")]
    pub color_new: String,
    #[serde(default = "default_color_learning")]
    pub color_learning: String,
    #[serde(default = "default_color_known")]
    pub color_known: String,
    #[serde(default = "default_color_ignored")]
    pub color_ignored: String,
    /// Dictionary open mode: "internal" | "external" (production
    /// `dictionaryMode`, default "internal"). Native has no internal
    /// webview window, so both modes open the OS browser for now.
    #[serde(default = "default_dictionary_mode")]
    pub dictionary_mode: String,
    /// TTS rate preset: "slow" | "normal" | "fast" (production
    /// `ttsRate`, default "normal").
    #[serde(default = "default_tts_rate")]
    pub tts_rate: String,
    /// Speak the focused word automatically (production
    /// `autoTtsOnWordFocus`, default on).
    #[serde(default = "default_true")]
    pub auto_tts_on_word_focus: bool,
    /// Speak flashcards automatically on open/reveal (production
    /// `autoTtsOnFlashcardOpen`, default on).
    #[serde(default = "default_true")]
    pub auto_tts_on_flashcard_open: bool,
    /// Use Edge Neural TTS (production `useEdgeTts`, default on).
    /// Native desktop TTS is always Edge; the flag round-trips and
    /// is honored by gating the desktop synth path when off is not
    /// yet meaningful (no local fallback engine exists natively).
    #[serde(default = "default_true")]
    pub use_edge_tts: bool,
    /// Words per reader page (production `wordsPerPage`, default
    /// 1000; 999999 in the select means "All"). Mapped and stored;
    /// word pagination rendering is a separate reader feature.
    #[serde(default = "default_words_per_page")]
    pub words_per_page: i64,
    /// Offline (Argos) translator enabled (production
    /// `offlineTranslator`, default off). No native Argos engine;
    /// preserved for round-trip fidelity.
    #[serde(default)]
    pub offline_translator: bool,
    /// Dictionary button opens the translator instead (production
    /// `argosAsDict`, default off). Preserved; native has no Argos UI.
    #[serde(default)]
    pub argos_as_dict: bool,
}

/// One row of the selected-word panel customization (production
/// `WhSelectedWordPanelItem`): an item id (`"status"`, `"article"`,
/// `"dictionary"`, `"speech"`, `"youglish"`, `"remove"`, `"suggestion"`,
/// `"translation"`, `"note"`, `"image"`, `"context"`, `"ai"`, `"copy"`,
/// `"edit"`) plus whether it is shown in the reader word panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordPanelItemSetting {
    pub id: String,
    #[serde(default = "default_true")]
    pub visible: bool,
}

/// All selected-word panel item ids in production's canonical order
/// (`SELECTED_WORD_PANEL_ITEM_IDS` in `constants.ts`).
pub const WORD_PANEL_ITEM_IDS: [&str; 14] = [
    "status",
    "article",
    "dictionary",
    "speech",
    "youglish",
    "remove",
    "suggestion",
    "translation",
    "note",
    "image",
    "context",
    "ai",
    "copy",
    "edit",
];

/// Production `DEFAULT_SELECTED_WORD_PANEL_ITEMS` (article, note,
/// image, ai and copy start hidden).
pub fn default_word_panel_items() -> Vec<WordPanelItemSetting> {
    [
        ("status", true),
        ("article", false),
        ("dictionary", true),
        ("speech", true),
        ("youglish", true),
        ("remove", true),
        ("suggestion", true),
        ("translation", true),
        ("note", false),
        ("image", false),
        ("context", true),
        ("ai", false),
        ("copy", false),
        ("edit", true),
    ]
    .iter()
    .map(|(id, visible)| WordPanelItemSetting {
        id: (*id).to_string(),
        visible: *visible,
    })
    .collect()
}

/// Port of production `normalizeSelectedWordPanelItems`: keep known
/// ids in the given order (first occurrence wins), then append any
/// missing defaults. A non-array/empty input yields the defaults.
pub fn normalize_word_panel_items(items: &[WordPanelItemSetting]) -> Vec<WordPanelItemSetting> {
    let mut normalized: Vec<WordPanelItemSetting> = Vec::new();
    for item in items {
        if !WORD_PANEL_ITEM_IDS.contains(&item.id.as_str()) {
            continue;
        }
        if normalized.iter().any(|existing| existing.id == item.id) {
            continue;
        }
        normalized.push(item.clone());
    }
    for item in default_word_panel_items() {
        if !normalized.iter().any(|existing| existing.id == item.id) {
            normalized.push(item);
        }
    }
    normalized
}

/// Whether the given panel item is visible in `items` (after
/// normalization, so a missing id falls back to its default).
pub fn word_panel_item_visible(items: &[WordPanelItemSetting], id: &str) -> bool {
    normalize_word_panel_items(items)
        .iter()
        .find(|item| item.id == id)
        .map(|item| item.visible)
        .unwrap_or(false)
}

fn default_anki_statuses() -> Vec<String> {
    vec!["learning".to_string()]
}
fn default_reader_font() -> String {
    "serif".to_string()
}
fn default_translation_provider() -> String {
    "google".to_string()
}
fn default_lmstudio_endpoint() -> String {
    "http://127.0.0.1:1234/v1/chat/completions".to_string()
}

fn default_theme() -> String {
    "familiar".to_string()
}
fn default_locale() -> String {
    "en".to_string()
}
fn default_lang() -> String {
    "de".to_string()
}
fn default_font_size() -> f32 {
    18.0
}
fn default_pref_algorithm() -> String {
    "fsrs".to_string()
}
fn default_true() -> bool {
    true
}
fn default_card_stats_mode() -> String {
    "percentages".to_string()
}
fn default_review_graph_type() -> String {
    "heatmap".to_string()
}
fn default_tts_highlight_version() -> i64 {
    1
}
fn default_removal_behavior() -> String {
    "ignored".to_string()
}
fn default_word_detection_algorithm() -> String {
    "modern".to_string()
}
fn default_ui_scale() -> f64 {
    100.0
}
fn default_graph_range() -> String {
    "recent".to_string()
}
fn default_sound_volume() -> f32 {
    0.55
}
fn default_reader_line_height() -> String {
    "normal".to_string()
}
fn default_reader_text_align() -> String {
    "left".to_string()
}
fn default_reader_max_width() -> String {
    "wide".to_string()
}
fn default_reader_sidebar_width() -> i64 {
    380
}
fn default_library_sidebar_width() -> i64 {
    360
}
fn default_dictionary_mode() -> String {
    "internal".to_string()
}
fn default_tts_rate() -> String {
    "normal".to_string()
}
fn default_words_per_page() -> i64 {
    1000
}
fn default_color_new() -> String {
    "#ff6b6b".to_string()
}
fn default_color_learning() -> String {
    "#ffb84d".to_string()
}
fn default_color_known() -> String {
    "#8ce99a".to_string()
}
fn default_color_ignored() -> String {
    "#ced4da".to_string()
}

/// Production `DEFAULT_LEARNING_COLORS` (reader-colors.ts): SRS
/// level 1 orange → level 5 green.
pub const DEFAULT_LEARNING_COLORS: [&str; 5] =
    ["#ffb84d", "#f5cc4b", "#d4d84f", "#a8d35a", "#7cc96b"];

fn default_learning_colors() -> Vec<String> {
    DEFAULT_LEARNING_COLORS
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// Whether `s` is a `#rrggbb` hex color (production validation).
pub fn is_valid_hex_color(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// Port of production `normalizeLearningColors`: per-slot validation
/// (kept lower-cased when valid, per-index default otherwise),
/// padded to 5, extras ignored.
pub fn normalize_learning_colors(input: &[String]) -> Vec<String> {
    (0..5)
        .map(|i| match input.get(i) {
            Some(c) if is_valid_hex_color(c) => c.to_lowercase(),
            _ => DEFAULT_LEARNING_COLORS[i].to_string(),
        })
        .collect()
}

/// Port of production `getSrsLevel`: repetition 0→1 … ≥4→5.
pub fn get_srs_level(repetition: i64) -> usize {
    (repetition.max(0) + 1).min(5) as usize
}

/// Port of production `effectiveWordsPerPage`: clamp to 1..=10000
/// (the 999999 "All" select sentinel therefore acts as 10000).
pub fn effective_words_per_page(preferred: i64) -> i64 {
    preferred.clamp(1, 10_000)
}

/// Production line-height preset factors (constants.ts):
/// compact 1.5 / normal 1.82 / loose 2.1; unknown → normal.
pub fn reader_line_height_factor(preset: &str) -> f32 {
    match preset {
        "compact" => 1.5,
        "loose" => 2.1,
        _ => 1.82,
    }
}

/// Production reader max-width presets in px (styles.css);
/// "full"/unknown → unconstrained.
pub fn reader_max_width_px(preset: &str) -> Option<f32> {
    match preset {
        "narrow" => Some(600.0),
        "medium" => Some(800.0),
        "wide" => Some(1200.0),
        _ => None,
    }
}

/// Production apply-time clamp for `readerSidebarWidth`
/// (300..=720, falsy/NaN → 380).
pub fn clamp_reader_sidebar_width(value: i64) -> i64 {
    if value <= 0 {
        380
    } else {
        value.clamp(300, 720)
    }
}

/// Production apply-time clamp for `librarySidebarWidth`
/// (280..=600, falsy/NaN → 360).
pub fn clamp_library_sidebar_width(value: i64) -> i64 {
    if value <= 0 {
        360
    } else {
        value.clamp(280, 600)
    }
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            theme: default_theme(),
            locale: default_locale(),
            learning_language: default_lang(),
            reader_font_size: default_font_size(),
            srs_algorithm: default_pref_algorithm(),
            auto_add_learning_only: true,
            hide_known_ignored: true,
            highlight_new: false,
            highlight_tokens: true,
            auto_learn_on_click: false,
            tts_word_highlight: true,
            tts_word_highlight_default_version: 1,
            removal_behavior: "ignored".to_string(),
            review_reverse: false,
            review_graph_type: "heatmap".to_string(),
            review_upcoming_visible: false,
            translation_source_language: String::new(),
            translation_target_language: String::new(),
            ai_explanation_effort: String::new(),
            ai_explanation_models_cache: None,
            word_detection_algorithm: "modern".to_string(),
            ui_scale: 100.0,
            last_read_text_ids: BTreeMap::new(),
            graph_range: "recent".to_string(),
            dictionary_url: "https://en.wiktionary.org/wiki/{{word}}".to_string(),
            ai_explanations_enabled: false,
            ai_explanations_enabled_migrated: false,
            ai_endpoint: String::new(),
            ai_model: String::new(),
            ai_api_key: String::new(),
            translation_provider: default_translation_provider(),
            deepl_api_key: String::new(),
            lmstudio_endpoint: default_lmstudio_endpoint(),
            lmstudio_model: String::new(),
            auto_translate_words: true,
            reader_bookmarks: BTreeMap::new(),
            anki_export_statuses: default_anki_statuses(),
            reader_font_family: default_reader_font(),
            language_onboarding_done: false,
            status_sounds_enabled: true,
            disable_update_check: false,
            skipped_version: String::new(),
            privacy_choice_made: false,
            status_sound_volume: default_sound_volume(),
            in_text_review_completed_guesses: 0,
            in_text_review: true,
            card_stats_mode: default_card_stats_mode(),
            show_card_stats: true,
            show_covers: true,
            selected_word_panel_items: default_word_panel_items(),
            ai_explanation_auto_trigger: false,
            reader_line_height: default_reader_line_height(),
            reader_text_align: default_reader_text_align(),
            reader_max_width: default_reader_max_width(),
            reader_focus_mode: false,
            reader_word_panel_visible: true,
            reader_sidebar_width: default_reader_sidebar_width(),
            library_sidebar_width: default_library_sidebar_width(),
            touch_controls: false,
            dynamic_learning_colors: true,
            learning_colors: default_learning_colors(),
            color_new: default_color_new(),
            color_learning: default_color_learning(),
            color_known: default_color_known(),
            color_ignored: default_color_ignored(),
            dictionary_mode: default_dictionary_mode(),
            tts_rate: default_tts_rate(),
            auto_tts_on_word_focus: true,
            auto_tts_on_flashcard_open: true,
            use_edge_tts: true,
            words_per_page: default_words_per_page(),
            offline_translator: false,
            argos_as_dict: false,
        }
    }
}

impl Prefs {
    /// Whether AI explanations may fire: enabled flag + endpoint.
    /// Production's `aiExplanationConfigured` also requires a
    /// non-empty model, but native dispatchers fall back to a
    /// default model when it is empty, so the model clause is
    /// deliberately omitted here (endpoint-only configs keep
    /// working).
    pub fn ai_explanations_configured(&self) -> bool {
        self.ai_explanations_enabled && !self.ai_endpoint.trim().is_empty()
    }
}

/// One persisted AI-explanation block: `"<marker>:\n<trimmed text>"`
/// (production `ai-note-append.ts` `writeAiNote`).
pub fn ai_note_block(marker: &str, text: &str) -> String {
    format!("{marker}:\n{}", text.trim())
}

/// Whether `note` already contains an AI-explanation block with exactly
/// this (trimmed) text: any label line ending in ':' immediately followed
/// by the text (production's dedupe regex, which also survives UI-language
/// switches and user text appended after the block).
pub fn note_has_ai_block(note: &str, trimmed_text: &str) -> bool {
    if trimmed_text.is_empty() {
        return false;
    }
    let lines: Vec<&str> = note.lines().collect();
    let text_lines = trimmed_text.lines().count();
    for i in 0..lines.len() {
        if !lines[i].ends_with(':') {
            continue;
        }
        if i + 1 + text_lines > lines.len() {
            continue;
        }
        if lines[i + 1..=i + text_lines].join("\n") == trimmed_text {
            return true;
        }
    }
    false
}

/// The note produced by persisting an AI explanation: replace the whole
/// note, or append the block after a blank line (production append mode).
pub fn apply_ai_note(note: &str, marker: &str, text: &str, replace: bool) -> String {
    let block = ai_note_block(marker, text);
    if replace || note.trim().is_empty() {
        block
    } else {
        format!("{note}\n\n{block}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppData {
    #[serde(default = "default_schema")]
    pub schema_version: u32,
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    #[serde(default)]
    pub texts: Vec<TextDoc>,
    #[serde(default)]
    pub prefs: Prefs,
}

fn default_schema() -> u32 {
    1
}

impl Default for AppData {
    fn default() -> Self {
        AppData {
            schema_version: 1,
            profiles: BTreeMap::new(),
            texts: Vec::new(),
            prefs: Prefs::default(),
        }
    }
}

impl AppData {
    pub fn current_lang(&self) -> String {
        let lang = self.prefs.learning_language.trim();
        if lang.is_empty() {
            "de".to_string()
        } else {
            lang.to_string()
        }
    }

    pub fn profile(&self) -> Option<&Profile> {
        self.profiles.get(&self.current_lang())
    }

    pub fn profile_mut(&mut self) -> &mut Profile {
        let lang = self.current_lang();
        self.profiles
            .entry(lang.clone())
            .or_insert_with(|| Profile::new(&lang, &lang))
    }

    pub fn ensure_profile(&mut self, code: &str, name: &str) {
        self.profiles
            .entry(code.to_string())
            .or_insert_with(|| Profile::new(code, name));
    }

    pub fn text(&self, id: &str) -> Option<&TextDoc> {
        self.texts.iter().find(|t| t.id == id)
    }

    pub fn text_mut(&mut self, id: &str) -> Option<&mut TextDoc> {
        self.texts.iter_mut().find(|t| t.id == id)
    }

    pub fn remove_text(&mut self, id: &str) {
        self.texts.retain(|t| t.id != id);
    }
}

/// Demo data so the experiment is usable on first launch without any import.
pub fn seed_data() -> AppData {
    let mut data = AppData::default();
    data.ensure_profile("de", "German");
    data.ensure_profile("en", "English");
    data.ensure_profile("ja", "Japanese");

    let sample = "Guten Morgen! Lisa steht früh auf, weil sie gern zu Fuß zur Arbeit geht. \
Der Weg durch den Park ist schön: Die Vögel singen, die Sonne scheint, und irgendwo \
duftet es nach frischem Brot. Lisa kauft unterwegs eine Zeitung und trinkt einen Kaffee. \
Heute hat sie ein wichtiges Gespräch mit ihrer Chefin. Sie fühlt sich ruhig, denn sie \
hat gut geschlafen und alles vorbereitet. Am Abend möchte sie ihre Freunde besuchen \
und gemeinsam kochen. Morgen fährt sie mit dem Zug zu ihrer Schwester nach Hamburg. \
Die Fahrt dauert drei Stunden, aber die Landschaft ist wunderschön. Sie freut sich \
schon auf das Wiedersehen und auf lange Gespräche am Küchentisch.";

    let sample_ja = "猫は私の友達です。毎日、猫と一緒に過ごします。猫は魚が好きで、 \
窓のそばでよく眠ります。私も本を読むことが好きです。静かな部屋で、 \
お茶を飲みながら本を読むと、時間がゆっくり流れます。週末は図書館へ行って、 \
新しい本を借ります。";

    data.texts.push(TextDoc {
        id: "seed-ja-1".to_string(),
        title: "猫と本 (Demo)".to_string(),
        author: "Word Hunter seed".to_string(),
        language: "ja".to_string(),
        level: String::new(),
        tags: Vec::new(),
        cover_url: String::new(),
        content: sample_ja.to_string(),
        source_path: String::new(),
        kind: "demo".to_string(),
        created_at: now_iso(),
        updated_at: now_iso(),
        position_chars: 0,
        pdf_ocr_pages: Vec::new(),
        pdf_ocr_engine: String::new(),
    });

    if let Some(profile) = data.profiles.get_mut("ja") {
        let today = today_iso();
        let yesterday = add_days_iso(-1);
        let mut add_ja =
            |word: &str, status: VocabStatus, translation: &str, example: &str, next_date: &str| {
                let mut entry = WordEntry {
                    word: word.to_string(),
                    status,
                    translation: translation.to_string(),
                    example: example.to_string(),
                    next_date: next_date.to_string(),
                    added_at: now_iso(),
                    updated_at: now_iso(),
                    ..WordEntry::default()
                };
                if status == VocabStatus::Learning {
                    entry.learning_started_at = yesterday.clone();
                    entry.repetition = 1;
                    entry.interval = 1;
                }
                profile.vocab.insert(word.to_string(), entry);
            };
        add_ja(
            "猫",
            VocabStatus::Learning,
            "cat",
            "猫は窓のそばでよく眠ります。",
            &today,
        );
        add_ja(
            "好き",
            VocabStatus::Learning,
            "to like",
            "猫は魚が好きです。",
            &today,
        );
        add_ja(
            "本",
            VocabStatus::Known,
            "book",
            "私も本を読むことが好きです。",
            &add_days_iso(12),
        );
        add_ja(
            "友達",
            VocabStatus::New,
            "friend",
            "猫は私の友達です。",
            &today,
        );
        profile.reviews_by_day.insert(yesterday, 3);
        profile.reviews_by_day.insert(today.clone(), 1);
    }

    data.texts.push(TextDoc {
        id: "seed-de-1".to_string(),
        title: "Ein schöner Morgen (Demo)".to_string(),
        author: "Word Hunter seed".to_string(),
        language: "de".to_string(),
        level: "A1".to_string(),
        tags: Vec::new(),
        cover_url: String::new(),
        content: sample.to_string(),
        source_path: String::new(),
        kind: "demo".to_string(),
        created_at: now_iso(),
        updated_at: now_iso(),
        position_chars: 0,
        pdf_ocr_pages: Vec::new(),
        pdf_ocr_engine: String::new(),
    });

    if let Some(profile) = data.profiles.get_mut("de") {
        let today = today_iso();
        let yesterday = add_days_iso(-1);
        let mut add = |word: &str,
                       status: VocabStatus,
                       translation: &str,
                       example: &str,
                       next_date: &str,
                       repetition: i64,
                       interval: i64| {
            let mut entry = WordEntry {
                word: word.to_string(),
                status,
                translation: translation.to_string(),
                example: example.to_string(),
                next_date: next_date.to_string(),
                repetition,
                interval,
                added_at: now_iso(),
                updated_at: now_iso(),
                ..WordEntry::default()
            };
            if status == VocabStatus::Learning {
                entry.learning_started_at = yesterday.clone();
            }
            profile.vocab.insert(word.to_string(), entry);
        };
        add(
            "morgen",
            VocabStatus::Learning,
            "morning / tomorrow",
            "Guten Morgen! Lisa steht früh auf, weil sie gern zu Fuß zur Arbeit geht.",
            &today,
            1,
            1,
        );
        add(
            "schön",
            VocabStatus::Learning,
            "beautiful",
            "Der Weg durch den Park ist schön: Die Vögel singen, die Sonne scheint.",
            &today,
            2,
            6,
        );
        add(
            "freut",
            VocabStatus::New,
            "is pleased / looks forward",
            "Sie freut sich schon auf das Wiedersehen und auf lange Gespräche.",
            &today,
            0,
            0,
        );
        add(
            "gespräch",
            VocabStatus::Known,
            "conversation",
            "Heute hat sie ein wichtiges Gespräch mit ihrer Chefin.",
            &add_days_iso(9),
            3,
            16,
        );
        profile.reviews_by_day.insert(yesterday, 4);
        profile.reviews_by_day.insert(today.clone(), 2);
    }

    data
}
