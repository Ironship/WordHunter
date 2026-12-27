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
    let clamped = days.clamp(-365_000, 365_000);
    days_to_iso(days_since_epoch().saturating_add(clamped))
}

pub fn days_since_epoch() -> i64 {
    use chrono::Datelike as _;
    let local = chrono::Local::now().date_naive();
    let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1);
    if let Some(ep) = epoch {
        return (local - ep).num_days();
    }
    let _ = local.year();
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    secs.div_euclid(86_400)
}

/// Howard Hinnant's civil-from-days algorithm (public domain formula).
pub fn days_to_iso(z_in: i64) -> String {
    let z = z_in.clamp(-719_162, 2_932_896).saturating_add(719_468);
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
    let iso = iso.split('T').next().unwrap_or(iso).trim();
    let mut parts = iso.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some()
        || !(1..=9999).contains(&y)
        || !(1..=12).contains(&m)
        || !(1..=31).contains(&d)
    {
        return None;
    }
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    if days_to_iso(days) == format!("{y:04}-{m:02}-{d:02}") {
        Some(days)
    } else {
        None
    }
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
    /// Additional example sentences (`examples[1..]`) preserved across live Tauri sync.
    #[serde(default)]
    pub extra_examples: Vec<String>,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub source_title: String,
    /// Timestamp when the word was marked Known (Tauri `knownAt`).
    #[serde(default)]
    pub known_at: String,
    /// Timestamp when the word's status last changed (Tauri `statusUpdatedAt`).
    #[serde(default)]
    pub status_updated_at: String,
    /// WoW addon last encounter timestamp (production `lastSeenAt`).
    #[serde(default)]
    pub last_seen_at: String,
    /// WoW addon encounter count (production `encounterCount`).
    #[serde(default)]
    pub encounter_count: u32,
    /// German article (der/die/das) when known (production `article`).
    #[serde(default)]
    pub article: String,
    /// Remote image URL attached to the word (production `imageUrl`).
    #[serde(default)]
    pub image_url: String,
    /// Engine name that produced an automatic translation (`""` for manual/imported;
    /// issue #289: automatic translations re-translate on native language switch).
    #[serde(default)]
    pub translation_source: String,
    /// Target language code of an automatic translation (issue #289).
    #[serde(default)]
    pub translation_language: String,
    /// True after a user manually clears an automatic translation so it is not
    /// silently refilled.
    #[serde(default)]
    pub translation_auto_rejected: bool,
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
            extra_examples: Vec::new(),
            context: String::new(),
            source_title: String::new(),
            known_at: String::new(),
            status_updated_at: String::new(),
            last_seen_at: String::new(),
            encounter_count: 0,
            article: String::new(),
            image_url: String::new(),
            translation_source: String::new(),
            translation_language: String::new(),
            translation_auto_rejected: false,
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
    /// External source URL (e.g. MediaWiki article URL).
    #[serde(default)]
    pub source_url: String,
    /// External catalog page URL (e.g. Project Gutenberg page URL).
    #[serde(default)]
    pub page_url: String,
    /// Short description/blurb shown on Library & Discover cards.
    #[serde(default)]
    pub blurb: String,
    /// Project Gutenberg book ID when added from Gutendex/Gutenberg.
    #[serde(default)]
    pub gutenberg_id: Option<u64>,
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
    /// Optional Classic Tauri metadata preserved across live-sync round-trips.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub text_url: String,
    #[serde(default)]
    pub experimental: bool,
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
    /// Embedded form-feed characters (`\u{C}`) are replaced with newlines so
    /// page text can never split into extra segments when joined with
    /// `PDF_PAGE_SEPARATOR`.
    pub fn effective_text(&self) -> String {
        let raw = if let Some(corrected) = &self.corrected_text {
            corrected.trim().to_string()
        } else {
            let text = self.text.trim();
            if !text.is_empty() {
                text.to_string()
            } else {
                let lines: Vec<&str> = self
                    .lines
                    .iter()
                    .map(|line| line.text.trim())
                    .filter(|text| !text.is_empty())
                    .collect();
                if !lines.is_empty() {
                    lines.join("\n")
                } else {
                    self.words
                        .iter()
                        .map(|word| word.text.trim())
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ")
                }
            }
        };
        if raw.contains('\u{C}') {
            raw.replace('\u{C}', "\n")
        } else {
            raw
        }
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
    /// Built-in starter book ids hidden by the user (production
    /// `profile.hiddenBuiltInBooks`).
    #[serde(default)]
    pub hidden_built_in_books: Vec<String>,
    /// Per-profile dictionary/translation preferences preserved across live Tauri sync.
    #[serde(default)]
    pub dictionary_url: String,
    #[serde(default)]
    pub dictionary_mode: String,
    #[serde(default)]
    pub translation_source_language: String,
    #[serde(default)]
    pub translation_target_language: String,
    #[serde(default)]
    pub youglish_mode: String,
}

impl Profile {
    pub fn new(code: &str, name: &str) -> Self {
        Profile {
            name: name.to_string(),
            code: code.to_string(),
            vocab: BTreeMap::new(),
            reviews_by_day: BTreeMap::new(),
            archived_book_ids: Vec::new(),
            hidden_built_in_books: Vec::new(),
            dictionary_url: String::new(),
            dictionary_mode: String::new(),
            translation_source_language: String::new(),
            translation_target_language: String::new(),
            youglish_mode: String::new(),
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
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("bookmark-{nanos:x}-{seq:x}-{offset:x}")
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

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AiExplanationProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_ai_explanation_effort")]
    pub effort: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AiExplanationStyle {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub builtin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prefs {
    /// glass | familiar | alt | classic-auto | classic-light | classic-dark | pixel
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
    #[serde(default = "default_highlight_new")]
    pub highlight_new: bool,
    /// Color/underline word tokens by status in the reader
    /// (production `highlightTokens`, default on).
    #[serde(default = "default_true")]
    pub highlight_tokens: bool,
    /// Word status underline style in the reader:
    /// `"boat"` (classic curved cradle), `"pill"` (default, thick rounded bottom bar),
    /// `"thin"`, `"thick"`, `"dashed"`, `"wavy"`, or `"highlight"` (soft word background pill).
    #[serde(default = "default_reader_underline_style")]
    pub reader_underline_style: String,
    /// Vertical offset (in logical px, -2.0..=8.0, default 0.0) shifting
    /// reader word underlines up (negative) or down below descenders (positive).
    #[serde(default = "default_reader_underline_offset")]
    pub reader_underline_offset: f32,
    /// KDE Glass theme panel opacity (`0.35..=0.90`, default `0.62`).
    #[serde(default = "default_glass_opacity")]
    pub glass_opacity: f32,
    /// KDE Glass theme desktop whole-window opacity (`0.70..=1.00`, default `1.0`).
    #[serde(default = "default_glass_window_opacity")]
    pub glass_window_opacity: f32,
    /// KDE Glass theme ambient backdrop (`"aurora"`, `"ocean"`, or `"dusk"`).
    #[serde(default = "default_glass_backdrop")]
    pub glass_backdrop: String,
    /// Outline thickness for OCR word boxes on PDF pages (`"thin"` / `"medium"` / `"thick"`,
    /// discussion #59 pt 1).
    #[serde(default = "default_pdf_highlight_thickness")]
    pub pdf_highlight_thickness: String,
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
    /// high/max (production `aiExplanationEffort`, default "minimal").
    #[serde(default = "default_ai_explanation_effort")]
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
    /// Saved AI explanation profiles (endpoint, model, API key, reasoning effort)
    /// so users can switch providers without overwriting credentials.
    #[serde(default)]
    pub ai_profiles: Vec<AiExplanationProfile>,
    /// Active profile ID inside `ai_profiles`.
    #[serde(default)]
    pub ai_active_profile_id: String,
    /// Saved AI explanation prompt styles (built-in presets + custom user styles).
    #[serde(default)]
    pub ai_explanation_styles: Vec<AiExplanationStyle>,
    /// Active style ID inside `ai_explanation_styles`.
    #[serde(default = "default_ai_explanation_style_id")]
    pub ai_active_style_id: String,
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
    /// Disable word pagination in favor of virtualized continuous scrolling.
    #[serde(default)]
    pub reader_continuous_scroll: bool,
    /// Saved reading position (char offset) per built-in starter book id,
    /// avoiding duplicating bundled book text into `state.yaml`.
    #[serde(default)]
    pub builtin_positions: BTreeMap<String, usize>,
    /// YouGlish open mode: "internal" | "external" (production `youglishMode`).
    #[serde(default = "default_youglish_mode")]
    pub youglish_mode: String,
    /// Flashcards swipe mode: "grade_when_revealed" | "navigate_only".
    #[serde(default = "default_flashcard_swipe_mode")]
    pub flashcard_swipe_mode: String,
    /// Desktop TTS engine: "edge" | "system" | "piper" | "openai_compat".
    #[serde(default = "default_tts_engine")]
    pub tts_engine: String,
    /// Per-language voice overrides (Edge voice id, WinRT voice name, macOS/Linux voice).
    #[serde(default)]
    pub tts_voice_overrides: BTreeMap<String, String>,
    /// Optional Piper CLI executable path (empty = auto-discover on PATH).
    #[serde(default)]
    pub tts_piper_path: String,
    /// Optional Piper ONNX voice model path.
    #[serde(default)]
    pub tts_piper_model_path: String,
    /// Optional OpenAI-compatible TTS endpoint (e.g. Kokoro-FastAPI / Speaches).
    #[serde(default)]
    pub tts_custom_endpoint: String,
    #[serde(default)]
    pub tts_custom_api_key: String,
    #[serde(default)]
    pub tts_custom_model: String,
    #[serde(default)]
    pub tts_custom_voice: String,
    /// Explicit offline-only consent flag (true when user chose "Stay offline").
    #[serde(default)]
    pub offline_only: bool,
    /// OCR model tier:
    /// - Desktop: `"small"` (default, bundled PP-OCRv6_small) | `"medium"` (optional PP-OCRv6_medium)
    /// - Android: `"small"` (default, compact PP-OCRv5 Mobile FP16) | `"v6_small"` (universal PP-OCRv6_small) | `"medium"` (PP-OCRv6_medium)
    #[serde(default = "default_ocr_model_tier")]
    pub ocr_model_tier: String,
    /// OCR resolution/quality preset: `"fast"` | `"balanced"` (default) | `"high"`.
    #[serde(default = "default_ocr_quality")]
    pub ocr_quality: String,
    /// Desktop OCR compute device: `"auto"` (default, GPU + CPU fallback) | `"cpu"` | `"gpu"`.
    #[serde(default = "default_ocr_device")]
    pub ocr_device: String,
    /// Desktop OCR text-line orientation classification (`--angle`, default off).
    #[serde(default)]
    pub ocr_angle: bool,
    /// Desktop OCR optional PP-DocLayoutV4 layout analysis (default off; active when downloaded).
    #[serde(default)]
    pub ocr_layout: bool,
    /// Desktop OCR engine preference: `"auto"` (default, bundled PP-OCRv6) | `"tesseract"`.
    #[serde(default = "default_ocr_engine")]
    pub ocr_engine: String,
    /// Android on-device OCR: auto-download missing pack on first scanned PDF/image import
    /// (default on; still gated by `offline_only`).
    #[serde(default = "default_true")]
    pub ocr_auto_download: bool,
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

/// Whether the given panel item is visible in `items` without allocating.
pub fn word_panel_item_visible(items: &[WordPanelItemSetting], id: &str) -> bool {
    if let Some(found) = items.iter().find(|item| item.id == id) {
        return found.visible;
    }
    matches!(
        id,
        "status"
            | "dictionary"
            | "speech"
            | "youglish"
            | "remove"
            | "suggestion"
            | "translation"
            | "context"
            | "edit"
    )
}

fn default_anki_statuses() -> Vec<String> {
    vec!["learning".to_string()]
}
fn default_pdf_highlight_thickness() -> String {
    "medium".to_string()
}
fn default_highlight_new() -> bool {
    cfg!(target_os = "android")
}
fn default_reader_underline_style() -> String {
    "pill".to_string()
}
pub fn normalize_reader_underline_style(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "boat" => "boat",
        "thin" => "thin",
        "thick" => "thick",
        "dashed" => "dashed",
        "wavy" => "wavy",
        "highlight" => "highlight",
        _ => "pill",
    }
}
fn default_reader_underline_offset() -> f32 {
    0.0
}
pub fn clamp_reader_underline_offset(val: f32) -> f32 {
    if !val.is_finite() {
        0.0
    } else {
        val.clamp(-2.0, 8.0)
    }
}
fn default_glass_opacity() -> f32 {
    0.62
}
fn default_glass_window_opacity() -> f32 {
    0.55
}
fn default_glass_backdrop() -> String {
    "aurora".to_string()
}
pub fn normalize_glass_backdrop(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ocean" => "ocean",
        "dusk" => "dusk",
        _ => "aurora",
    }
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
    "glass".to_string()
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
fn default_youglish_mode() -> String {
    "external".to_string()
}
fn default_flashcard_swipe_mode() -> String {
    "grade_when_revealed".to_string()
}
fn default_tts_engine() -> String {
    "edge".to_string()
}
fn default_ocr_model_tier() -> String {
    "small".to_string()
}
fn default_ocr_quality() -> String {
    "balanced".to_string()
}
fn default_ocr_device() -> String {
    "auto".to_string()
}
fn default_ocr_engine() -> String {
    "auto".to_string()
}

pub fn normalize_ocr_model_tier(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "medium" | "v6_medium" => "medium",
        "v6_small" => "v6_small",
        _ => "small",
    }
}

pub fn normalize_ocr_quality(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fast" => "fast",
        "high" => "high",
        _ => "balanced",
    }
}

pub fn normalize_ocr_device(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cpu" => "cpu",
        "gpu" | "directml" | "webgpu" | "coreml" => "gpu",
        _ => "auto",
    }
}

pub fn normalize_ocr_engine(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "tesseract" => "tesseract",
        _ => "auto",
    }
}
pub fn default_ai_explanation_effort() -> String {
    "minimal".to_string()
}

pub fn default_ai_explanation_style_id() -> String {
    "balanced".to_string()
}

pub const BUILTIN_AI_STYLE_IDS: [&str; 5] =
    ["balanced", "grammar", "etymology", "usage", "brief"];

pub fn default_ai_explanation_style_prompt(id: &str) -> Option<&'static str> {
    match id {
        "balanced" => Some(
            "Explain what \"{word}\" means in this exact context, which part of speech it is, \
             any nuance or idiom it carries here, and give one short example sentence of your own. \
             Keep the explanation under 120 words and learner-friendly.",
        ),
        "grammar" => Some(
            "Focus on the grammar of \"{word}\" in this exact context: part of speech, base form \
             (lemma), grammatical form (case, gender, number, tense, mood, conjugation or \
             declension), why this form is used here, and its role in word order. Add one short \
             contrasting grammatical example. Keep it clear and under 140 words.",
        ),
        "etymology" => Some(
            "Briefly state what \"{word}\" means in this context, then focus on its etymology, \
             word roots, literal breakdown of parts or compounds, interesting cognates in related \
             languages, and a memorable cultural fact or mnemonic that helps remember it. Keep it \
             engaging and under 140 words.",
        ),
        "usage" => Some(
            "Briefly state what \"{word}\" means here, then focus on practical usage: register \
             (formal, everyday, or colloquial), common collocations or fixed expressions, close \
             synonyms or false friends to watch out for, and 2-3 short natural example sentences \
             with translations. Keep it concise (under 150 words).",
        ),
        "brief" => Some(
            "Give a very brief, plain-language explanation (2-3 short sentences, under 60 words) \
             of what \"{word}\" means in this sentence and one quick usage tip so I can keep \
             reading without interruption.",
        ),
        _ => None,
    }
}

pub fn default_ai_explanation_styles() -> Vec<AiExplanationStyle> {
    BUILTIN_AI_STYLE_IDS
        .iter()
        .map(|&id| AiExplanationStyle {
            id: id.to_string(),
            name: String::new(),
            prompt: default_ai_explanation_style_prompt(id)
                .unwrap_or_default()
                .to_string(),
            builtin: true,
        })
        .collect()
}

pub fn active_ai_style_signature(prefs: &Prefs) -> (String, String) {
    let style = prefs.active_ai_explanation_style();
    (style.id, style.prompt)
}

/// Build `(system, user)` prompt strings for AI word explanations using the
/// active explanation style (built-in preset or user-edited/custom prompt).
pub fn build_ai_explanation_prompts(
    prefs: &Prefs,
    word: &str,
    context: &str,
    word_lang: &str,
    reply_lang: &str,
) -> (String, String) {
    let style = prefs.active_ai_explanation_style();
    let raw_template = if style.prompt.trim().is_empty() {
        default_ai_explanation_style_prompt("balanced").unwrap_or("")
    } else {
        style.prompt.trim()
    };
    let resolved = raw_template
        .replace("{word}", word)
        .replace("{context}", context)
        .replace("{language}", word_lang)
        .replace("{word_lang}", word_lang)
        .replace("{reply_lang}", reply_lang);
    let system = format!(
        "You are an expert language-learning assistant. Explain the requested word or phrase \
         as it is used in the given context in clear language a learner can understand. \
         Always reply in {reply_lang}. Never repeat the prompt instructions.\n\n\
         Style instructions:\n{resolved}"
    );
    let user = format!(
        "Word or phrase: {word}\n\
         Context sentence: {context}\n\
         Word language: {word_lang}\n\
         Explanation language: {reply_lang}"
    );
    (system, user)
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
/// (340..=720 so status buttons and action badges never cramp; falsy/NaN → 380).
pub fn clamp_reader_sidebar_width(value: i64) -> i64 {
    if value <= 0 {
        380
    } else {
        value.clamp(340, 720)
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
            highlight_new: default_highlight_new(),
            highlight_tokens: true,
            reader_underline_style: default_reader_underline_style(),
            reader_underline_offset: default_reader_underline_offset(),
            glass_opacity: default_glass_opacity(),
            glass_window_opacity: default_glass_window_opacity(),
            glass_backdrop: default_glass_backdrop(),
            pdf_highlight_thickness: default_pdf_highlight_thickness(),
            auto_learn_on_click: false,
            tts_word_highlight: true,
            tts_word_highlight_default_version: 1,
            removal_behavior: "ignored".to_string(),
            review_reverse: false,
            review_graph_type: "heatmap".to_string(),
            review_upcoming_visible: false,
            translation_source_language: String::new(),
            translation_target_language: String::new(),
            ai_explanation_effort: default_ai_explanation_effort(),
            ai_explanation_models_cache: None,
            word_detection_algorithm: "modern".to_string(),
            ui_scale: 100.0,
            last_read_text_ids: BTreeMap::new(),
            graph_range: "recent".to_string(),
            dictionary_url: default_dictionary_url("de").to_string(),
            ai_explanations_enabled: false,
            ai_explanations_enabled_migrated: false,
            ai_endpoint: "https://opencode.ai/zen/go/v1/chat/completions".to_string(),
            ai_model: "deepseek-v4-flash".to_string(),
            ai_api_key: String::new(),
            ai_profiles: Vec::new(),
            ai_active_profile_id: String::new(),
            ai_explanation_styles: default_ai_explanation_styles(),
            ai_active_style_id: default_ai_explanation_style_id(),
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
            reader_continuous_scroll: false,
            builtin_positions: BTreeMap::new(),
            youglish_mode: default_youglish_mode(),
            flashcard_swipe_mode: default_flashcard_swipe_mode(),
            tts_engine: default_tts_engine(),
            tts_voice_overrides: BTreeMap::new(),
            tts_piper_path: String::new(),
            tts_piper_model_path: String::new(),
            tts_custom_endpoint: String::new(),
            tts_custom_api_key: String::new(),
            tts_custom_model: String::new(),
            tts_custom_voice: String::new(),
            offline_only: false,
            ocr_model_tier: default_ocr_model_tier(),
            ocr_quality: default_ocr_quality(),
            ocr_device: default_ocr_device(),
            ocr_angle: false,
            ocr_layout: false,
            ocr_engine: default_ocr_engine(),
            ocr_auto_download: true,
        }
    }
}

impl WordEntry {
    /// Canonical primary example sentence across both classic (`examples[0]` ->
    /// `example`) and native Reader (`context`) representations.
    pub fn primary_context(&self) -> &str {
        let ex = self.example.trim();
        if !ex.is_empty() {
            ex
        } else {
            self.context.trim()
        }
    }

    /// Prepend a context sentence (deduplicated, capped at 3 total) matching
    /// classic `getOrCreateEntry` (`[context, ...examples].slice(0, 3)`), and
    /// keep `example` and `context` in sync. Returns `true` if modified.
    pub fn record_context(&mut self, sentence: &str) -> bool {
        let s = sentence.trim();
        if s.is_empty() {
            let sync_needed = !self.example.trim().is_empty() && self.context != self.example;
            if sync_needed {
                self.context = self.example.clone();
            }
            return sync_needed;
        }
        let mut changed = false;
        let existing_primary = self.primary_context().to_string();
        let already_stored = existing_primary == s
            || self.extra_examples.iter().any(|x| x.trim() == s);
        if !already_stored {
            let mut list: Vec<String> = Vec::with_capacity(3);
            list.push(s.to_string());
            if !existing_primary.is_empty() {
                list.push(existing_primary);
            }
            for extra in &self.extra_examples {
                let t = extra.trim();
                if !t.is_empty() && !list.iter().any(|x| x == t) {
                    list.push(t.to_string());
                }
                if list.len() >= 3 {
                    break;
                }
            }
            self.example = list[0].clone();
            self.extra_examples = list.into_iter().skip(1).collect();
            self.context = self.example.clone();
            changed = true;
        } else if !existing_primary.is_empty()
            && (self.example.trim().is_empty() || self.context.trim().is_empty())
        {
            self.example = existing_primary.clone();
            self.context = existing_primary;
            changed = true;
        }
        changed
    }

    /// Set the primary example sentence from an editor while keeping `context`
    /// synced and `extra_examples` deduplicated (max 2 extras).
    pub fn set_primary_example(&mut self, value: String) {
        let trimmed = value.trim().to_string();
        self.example = trimmed.clone();
        self.context = trimmed.clone();
        self.extra_examples.retain(|ex| {
            let t = ex.trim();
            !t.is_empty() && t != trimmed
        });
        self.extra_examples.truncate(2);
    }
}

/// Language-appropriate default dictionary template matching classic
/// `getDefaultDictionaryUrl` (`src/web/js/state/defaults.ts`).
pub fn default_dictionary_url(lang: &str) -> &'static str {
    let base = lang.trim().to_ascii_lowercase();
    let code = base.split(['-', '_']).next().unwrap_or("");
    match code {
        "en" => "https://en.wiktionary.org/wiki/{{word}}",
        "de" => "https://de.wiktionary.org/wiki/{{word}}",
        "es" => "https://es.wiktionary.org/wiki/{{word}}",
        "it" => "https://it.wiktionary.org/wiki/{{word}}",
        "fr" => "https://fr.wiktionary.org/wiki/{{word}}",
        "pl" => "https://pl.wiktionary.org/wiki/{{word}}",
        "uk" => "https://uk.wiktionary.org/wiki/{{word}}",
        "ru" => "https://ru.wiktionary.org/wiki/{{word}}",
        "ja" => "https://jisho.org/search/{{word}}",
        "zh" => "https://www.mdbg.net/chinese/dictionary?page=worddict&wdrst=0&wdqb={{word}}",
        "la" | "grc" => "https://logeion.uchicago.edu/{{word}}",
        _ => "https://en.wiktionary.org/wiki/{{word}}",
    }
}

/// Resolve `"other"` custom profile to its configured source language code.
pub fn effective_learning_language(prefs: &Prefs) -> String {
    let lang = prefs.learning_language.trim();
    if lang.eq_ignore_ascii_case("other") {
        let src = prefs.translation_source_language.trim();
        if !src.is_empty() {
            return src.to_ascii_lowercase();
        }
        return "en".to_string();
    }
    if lang.is_empty() {
        "de".to_string()
    } else {
        lang.to_ascii_lowercase()
    }
}

impl Prefs {
    /// Reset visual/reader/TTS/SRS/translator/AI preferences to defaults while
    /// preserving user data pointers, bookmarks, onboarding, and privacy choice.
    pub fn reset_to_defaults_preserving_user_state(&mut self) {
        let mut next = Prefs::default();
        next.learning_language = self.learning_language.clone();
        next.dictionary_url = default_dictionary_url(&self.learning_language).to_string();
        next.reader_bookmarks = std::mem::take(&mut self.reader_bookmarks);
        next.last_read_text_ids = std::mem::take(&mut self.last_read_text_ids);
        next.builtin_positions = std::mem::take(&mut self.builtin_positions);
        next.language_onboarding_done = self.language_onboarding_done;
        next.privacy_choice_made = self.privacy_choice_made;
        next.offline_only = self.offline_only;
        *self = next;
    }

    /// Whether AI explanations may fire: enabled flag + endpoint.
    /// Production's `aiExplanationConfigured` also requires a
    /// non-empty model, but native dispatchers fall back to a
    /// default model when it is empty, so the model clause is
    /// deliberately omitted here (endpoint-only configs keep
    /// working).
    pub fn ai_explanations_configured(&self) -> bool {
        self.ai_explanations_enabled && !self.ai_endpoint.trim().is_empty()
    }

    /// True once the user has allowed online features (not in offline-only mode).
    pub fn online_auto_allowed(&self) -> bool {
        self.privacy_choice_made && !self.offline_only
    }

    /// Ensure `ai_profiles` has at least one entry and `ai_active_profile_id`
    /// points to a valid index, seeding from legacy flat `ai_*` fields when empty.
    pub fn ensure_ai_profiles(&mut self) -> usize {
        if self.ai_profiles.is_empty() {
            let id = "ai-profile-1".to_string();
            let name = infer_ai_profile_name(&self.ai_endpoint);
            self.ai_profiles.push(AiExplanationProfile {
                id: id.clone(),
                name,
                endpoint: self.ai_endpoint.clone(),
                model: self.ai_model.clone(),
                api_key: self.ai_api_key.clone(),
                effort: self.ai_explanation_effort.clone(),
            });
            self.ai_active_profile_id = id;
            return 0;
        }
        if let Some(idx) = self
            .ai_profiles
            .iter()
            .position(|p| p.id == self.ai_active_profile_id)
        {
            return idx;
        }
        self.ai_active_profile_id = self.ai_profiles[0].id.clone();
        0
    }

    /// Mirror the active AI profile back into the flat `ai_*` preference fields
    /// so Reader, Translator, Flashcards, Graphs, and classic live-mirror stay in sync.
    pub fn sync_active_ai_profile_to_prefs(&mut self) {
        if let Some(profile) = self
            .ai_profiles
            .iter()
            .find(|p| p.id == self.ai_active_profile_id)
            .or_else(|| self.ai_profiles.first())
        {
            self.ai_active_profile_id = profile.id.clone();
            self.ai_endpoint = profile.endpoint.clone();
            self.ai_model = profile.model.clone();
            self.ai_api_key = profile.api_key.clone();
            self.ai_explanation_effort = profile.effort.clone();
        }
    }

    pub fn next_ai_profile_id(&self) -> String {
        let mut n = 1usize;
        loop {
            let candidate = format!("ai-profile-{n}");
            if !self.ai_profiles.iter().any(|p| p.id == candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    pub fn unique_ai_profile_name(&self, base: &str) -> String {
        let trimmed = base.trim();
        let root = if trimmed.is_empty() {
            "Profile"
        } else {
            trimmed
        };
        let exists = |name: &str| {
            self.ai_profiles
                .iter()
                .any(|p| p.name.trim().eq_ignore_ascii_case(name))
        };
        if !exists(root) {
            return root.to_string();
        }
        let mut n = 2usize;
        loop {
            let candidate = format!("{root} {n}");
            if !exists(&candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    pub fn add_ai_profile(
        &mut self,
        name: String,
        endpoint: String,
        model: String,
        api_key: String,
        effort: String,
    ) -> usize {
        let id = self.next_ai_profile_id();
        let unique_name = self.unique_ai_profile_name(&name);
        self.ai_profiles.push(AiExplanationProfile {
            id: id.clone(),
            name: unique_name,
            endpoint,
            model,
            api_key,
            effort,
        });
        self.ai_active_profile_id = id;
        self.sync_active_ai_profile_to_prefs();
        self.ai_profiles.len() - 1
    }

    pub fn select_ai_profile(&mut self, id: &str) -> bool {
        if self.ai_profiles.iter().any(|p| p.id == id) {
            self.ai_active_profile_id = id.to_string();
            self.sync_active_ai_profile_to_prefs();
            true
        } else {
            false
        }
    }

    pub fn delete_ai_profile(&mut self, id: &str) -> bool {
        if self.ai_profiles.len() <= 1 {
            return false;
        }
        let Some(idx) = self.ai_profiles.iter().position(|p| p.id == id) else {
            return false;
        };
        self.ai_profiles.remove(idx);
        let next_idx = idx.min(self.ai_profiles.len() - 1);
        self.ai_active_profile_id = self.ai_profiles[next_idx].id.clone();
        self.sync_active_ai_profile_to_prefs();
        true
    }

    pub fn find_ai_profile_by_endpoint(&self, endpoint: &str) -> Option<String> {
        let key = normalize_ai_endpoint_key(endpoint);
        if key.is_empty() {
            return None;
        }
        self.ai_profiles
            .iter()
            .find(|p| normalize_ai_endpoint_key(&p.endpoint) == key)
            .map(|p| p.id.clone())
    }

    /// Ensure all built-in AI explanation styles exist (preserving user edits
    /// and custom styles) and return the active style's index.
    pub fn ensure_ai_explanation_styles(&mut self) -> usize {
        for &id in &BUILTIN_AI_STYLE_IDS {
            if !self.ai_explanation_styles.iter().any(|s| s.id == id) {
                self.ai_explanation_styles.push(AiExplanationStyle {
                    id: id.to_string(),
                    name: String::new(),
                    prompt: default_ai_explanation_style_prompt(id)
                        .unwrap_or_default()
                        .to_string(),
                    builtin: true,
                });
            }
        }
        for s in &mut self.ai_explanation_styles {
            if BUILTIN_AI_STYLE_IDS.contains(&s.id.as_str()) {
                s.builtin = true;
            }
        }
        // Keep built-in presets in canonical order at the front, followed by custom styles.
        let mut ordered: Vec<AiExplanationStyle> = Vec::with_capacity(self.ai_explanation_styles.len());
        for &id in &BUILTIN_AI_STYLE_IDS {
            if let Some(pos) = self.ai_explanation_styles.iter().position(|s| s.id == id) {
                ordered.push(self.ai_explanation_styles.remove(pos));
            }
        }
        ordered.append(&mut self.ai_explanation_styles);
        self.ai_explanation_styles = ordered;

        if let Some(idx) = self
            .ai_explanation_styles
            .iter()
            .position(|s| s.id == self.ai_active_style_id)
        {
            return idx;
        }
        self.ai_active_style_id = self.ai_explanation_styles[0].id.clone();
        0
    }

    pub fn active_ai_explanation_style(&self) -> AiExplanationStyle {
        if let Some(s) = self
            .ai_explanation_styles
            .iter()
            .find(|s| s.id == self.ai_active_style_id)
        {
            return s.clone();
        }
        if let Some(prompt) = default_ai_explanation_style_prompt(&self.ai_active_style_id) {
            return AiExplanationStyle {
                id: self.ai_active_style_id.clone(),
                name: String::new(),
                prompt: prompt.to_string(),
                builtin: true,
            };
        }
        AiExplanationStyle {
            id: default_ai_explanation_style_id(),
            name: String::new(),
            prompt: default_ai_explanation_style_prompt("balanced")
                .unwrap_or_default()
                .to_string(),
            builtin: true,
        }
    }

    pub fn next_ai_style_id(&self) -> String {
        let mut n = 1usize;
        loop {
            let candidate = format!("ai-style-{n}");
            if !self.ai_explanation_styles.iter().any(|s| s.id == candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    pub fn unique_ai_style_name(&self, base: &str) -> String {
        let trimmed = base.trim();
        let root = if trimmed.is_empty() { "Style" } else { trimmed };
        let exists = |name: &str| {
            self.ai_explanation_styles
                .iter()
                .any(|s| s.name.trim().eq_ignore_ascii_case(name))
        };
        if !exists(root) {
            return root.to_string();
        }
        let mut n = 2usize;
        loop {
            let candidate = format!("{root} {n}");
            if !exists(&candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    pub fn add_ai_explanation_style(&mut self, name: String, prompt: String) -> usize {
        self.ensure_ai_explanation_styles();
        let id = self.next_ai_style_id();
        let unique_name = self.unique_ai_style_name(&name);
        self.ai_explanation_styles.push(AiExplanationStyle {
            id: id.clone(),
            name: unique_name,
            prompt,
            builtin: false,
        });
        self.ai_active_style_id = id;
        self.ai_explanation_styles.len() - 1
    }

    pub fn select_ai_explanation_style(&mut self, id: &str) -> bool {
        if self.ai_explanation_styles.iter().any(|s| s.id == id) {
            self.ai_active_style_id = id.to_string();
            true
        } else {
            false
        }
    }

    pub fn delete_ai_explanation_style(&mut self, id: &str) -> bool {
        let Some(idx) = self.ai_explanation_styles.iter().position(|s| s.id == id) else {
            return false;
        };
        if self.ai_explanation_styles[idx].builtin || self.ai_explanation_styles.len() <= 1 {
            return false;
        }
        self.ai_explanation_styles.remove(idx);
        let next_idx = idx.min(self.ai_explanation_styles.len() - 1);
        self.ai_active_style_id = self.ai_explanation_styles[next_idx].id.clone();
        true
    }

    pub fn reset_ai_explanation_style_to_default(&mut self, id: &str) -> bool {
        let Some(default_prompt) = default_ai_explanation_style_prompt(id) else {
            return false;
        };
        if let Some(style) = self.ai_explanation_styles.iter_mut().find(|s| s.id == id) {
            style.name.clear();
            style.prompt = default_prompt.to_string();
            style.builtin = true;
            return true;
        }
        false
    }
}

fn split_ai_endpoint_parts(endpoint: &str) -> (String, String, Option<u16>, String) {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return (String::new(), String::new(), None, String::new());
    }
    let (scheme, rest) = if let Some((s, r)) = trimmed.split_once("://") {
        (s.to_ascii_lowercase(), r)
    } else {
        (String::new(), trimmed)
    };
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = if let Some(after_bracket) = host_port.strip_prefix('[') {
        if let Some((h, tail)) = after_bracket.split_once(']') {
            let p = tail.strip_prefix(':').and_then(|s| s.parse::<u16>().ok());
            (format!("[{}]", h.to_ascii_lowercase()), p)
        } else {
            (host_port.to_ascii_lowercase(), None)
        }
    } else if let Some((h, p_str)) = host_port.rsplit_once(':') {
        if let Ok(p) = p_str.parse::<u16>() {
            (h.to_ascii_lowercase(), Some(p))
        } else {
            (host_port.to_ascii_lowercase(), None)
        }
    } else {
        (host_port.to_ascii_lowercase(), None)
    };
    (scheme, host, port, path.to_string())
}

pub fn normalize_ai_endpoint_key(endpoint: &str) -> String {
    let (scheme, mut host, port, path) = split_ai_endpoint_parts(endpoint);
    if host.is_empty() {
        return String::new();
    }
    if host == "localhost" {
        host = "127.0.0.1".to_string();
    }
    let port_part = match port {
        Some(p) => format!(":{p}"),
        None => String::new(),
    };
    if scheme.is_empty() {
        format!("{host}{port_part}{path}")
    } else {
        format!("{scheme}://{host}{port_part}{path}")
    }
}

pub fn infer_ai_profile_name(endpoint: &str) -> String {
    let (_, host, port, _) = split_ai_endpoint_parts(endpoint);
    if host.is_empty() {
        return "Default".to_string();
    }
    let is_local = matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "0.0.0.0");
    if is_local {
        return match port {
            Some(8888) => "Unsloth Studio".to_string(),
            Some(11434) => "Ollama".to_string(),
            Some(1234) => "LM Studio".to_string(),
            Some(8001 | 8080) => "llama-server".to_string(),
            Some(8000) => "vLLM / LocalAI".to_string(),
            Some(5001) => "KoboldCpp".to_string(),
            Some(1337) => "Jan".to_string(),
            Some(4891) => "GPT4All".to_string(),
            Some(30000) => "SGLang / llama-server".to_string(),
            _ => host,
        };
    }
    let matches_domain = |domain: &str| {
        host == domain || host.ends_with(&format!(".{domain}"))
    };
    if matches_domain("opencode.ai") {
        "OpenCode".to_string()
    } else if host == "api.openai.com" {
        "OpenAI".to_string()
    } else if host == "api.deepseek.com" {
        "DeepSeek".to_string()
    } else if matches_domain("openrouter.ai") {
        "OpenRouter".to_string()
    } else if host == "api.anthropic.com" {
        "Anthropic".to_string()
    } else if host == "generativelanguage.googleapis.com" {
        "Gemini".to_string()
    } else if host == "api.groq.com" {
        "Groq".to_string()
    } else if host == "api.mistral.ai" {
        "Mistral".to_string()
    } else if host == "api.x.ai" {
        "xAI".to_string()
    } else {
        host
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
    let norm_text = trimmed_text.replace("\r\n", "\n");
    if norm_text.is_empty() {
        return false;
    }
    let lines: Vec<&str> = note.lines().collect();
    let text_lines = norm_text.lines().count();
    for i in 0..lines.len() {
        if !lines[i].ends_with(':') {
            continue;
        }
        if i + 1 + text_lines > lines.len() {
            continue;
        }
        if lines[i + 1..=i + text_lines].join("\n") == norm_text {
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

/// Remove a previously persisted AI explanation block (`<marker>:\n<text>`)
/// from `note`, preserving any surrounding user note text. Returns `Some`
/// when a matching block was found and removed.
pub fn remove_ai_note_block(note: &str, text: &str) -> Option<String> {
    let norm_text = text.replace("\r\n", "\n").replace('\r', "\n");
    let norm_text = norm_text.trim();
    if norm_text.is_empty() {
        return None;
    }
    let norm_note = note.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = norm_note.lines().collect();
    let text_lines = norm_text.lines().count();
    for i in 0..lines.len() {
        if !lines[i].ends_with(':') {
            continue;
        }
        if i + 1 + text_lines > lines.len() {
            continue;
        }
        if lines[i + 1..=i + text_lines].join("\n") == norm_text {
            let mut before: Vec<&str> = lines[..i].to_vec();
            while before.last().is_some_and(|l| l.trim().is_empty()) {
                before.pop();
            }
            let after: Vec<&str> = lines[i + 1 + text_lines..].to_vec();
            let mut start = 0usize;
            while start < after.len() && after[start].trim().is_empty() {
                start += 1;
            }
            let after = &after[start..];
            let mut out = String::new();
            if !before.is_empty() {
                out.push_str(&before.join("\n"));
            }
            if !after.is_empty() {
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                out.push_str(&after.join("\n"));
            }
            return Some(out);
        }
    }
    None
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
        self.prefs.reader_bookmarks.remove(id);
        self.prefs.last_read_text_ids.retain(|_, v| v != id);
        for profile in self.profiles.values_mut() {
            profile.archived_book_ids.retain(|aid| aid != id);
        }
    }

    pub fn is_builtin_text(id: &str) -> bool {
        crate::starter_books::find(id).is_some()
    }

    /// Update the reading position for either a user text or a built-in book.
    pub fn update_text_position(&mut self, id: &str, position_chars: usize) {
        if let Some(doc) = self.text_mut(id) {
            doc.position_chars = position_chars;
        } else if Self::is_builtin_text(id) {
            self.prefs
                .builtin_positions
                .insert(id.to_string(), position_chars);
        }
    }

    /// Language code of a user text or built-in book without decompressing text.
    pub fn text_language_hint(&self, id: &str) -> Option<String> {
        if let Some(doc) = self.text(id) {
            return Some(if doc.language.trim().is_empty() {
                self.current_lang()
            } else {
                doc.language.clone()
            });
        }
        crate::starter_books::find(id).map(|meta| meta.lang.clone())
    }
}

/// Clean initial state for first launch: profiles are created on demand, and
/// Library shows the bundled "Word Hunter Originals" starter books for the
/// selected learning language.
pub fn seed_data() -> AppData {
    let mut data = AppData::default();
    let default_lang = data.current_lang();
    data.ensure_profile(&default_lang, "German");
    data.ensure_profile("en", "English");
    data
}
