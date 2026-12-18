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
pub fn clean_bookmark_label(label: &str) -> String {
    let collapsed = label.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(160).collect()
}

/// One reader bookmark: a global char `offset` into the text content
/// plus the production label/color fields. The native model has no
/// page/scrollTop/wordIndex/anchor fields (see `bookmarks.ts`
/// `WhReaderBookmark`); jump resolves the offset to the containing
/// word token in the reader view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BookmarkItem {
    pub offset: usize,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_bookmark_color")]
    pub color: String,
}

impl BookmarkItem {
    /// Bookmark as created by the `b` toggle: empty label, default
    /// (amber) color — production `addReaderBookmark("", position)`
    /// semantics, minus the default-label substitution.
    pub fn new(offset: usize) -> Self {
        BookmarkItem {
            offset,
            label: String::new(),
            color: DEFAULT_BOOKMARK_COLOR.to_string(),
        }
    }
}

impl Default for BookmarkItem {
    fn default() -> Self {
        BookmarkItem::new(0)
    }
}

/// Backward-compatible bookmark wire form: pre-labels state files hold
/// bare offsets (`[1, 42]`); current files hold full objects. Serialize
/// always emits the full object (derived `Serialize` above).
#[derive(Deserialize)]
#[serde(untagged)]
enum BookmarkItemDe {
    Num(usize),
    Full {
        offset: usize,
        #[serde(default)]
        label: String,
        #[serde(default = "default_bookmark_color")]
        color: String,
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
                offset,
                label,
                color,
            } => Ok(BookmarkItem {
                offset,
                label,
                color,
            }),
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
    #[serde(default)]
    pub dictionary_url: String,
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
fn default_sound_volume() -> f32 {
    0.55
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
            dictionary_url: "https://en.wiktionary.org/wiki/{{word}}".to_string(),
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
        }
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
        cover_url: String::new(),
        content: sample_ja.to_string(),
        source_path: String::new(),
        kind: "demo".to_string(),
        created_at: now_iso(),
        updated_at: now_iso(),
        position_chars: 0,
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
        cover_url: String::new(),
        content: sample.to_string(),
        source_path: String::new(),
        kind: "demo".to_string(),
        created_at: now_iso(),
        updated_at: now_iso(),
        position_chars: 0,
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
