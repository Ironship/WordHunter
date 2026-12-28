//! Flashcards (review) view.
//!
//! The due queue is recomputed every frame from the current profile
//! (`srs::is_in_review_queue` + `srs::is_due`, sorted by `(next_date, key)`).
//! Session state lives in `FlashcardState` on the app: the current card key,
//! whether the answer is revealed, reverse direction, and an optional
//! shuffled order of queue keys.
//!
//! Visual layout mirrors the production review card
//! (`docs/screenshots/pc-flashcards.png`, `vocabulary/review-card.ts`):
//! one outer panel (header row + centered ~760px card, controls, grades,
//! footer). Grades are direct qualities 1–5 (`data-sm2-grade` in
//! production), applied through the same `srs::apply_review` path.

use crate::app::WordHunterApp;
use crate::model::{now_iso, VocabStatus, WordEntry};
use crate::srs;
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Default)]
pub struct FlashcardState {
    pub current_key: Option<String>,
    pub revealed: bool,
    /// Optional shuffled order of queue keys (session-stable across midnight rollover).
    pub order: Vec<String>,
    /// Learning-language profile the current `order` session belongs to.
    pub session_profile: Option<String>,
    /// Wikipedia image picker ("Add image", production `renderImageSearch`):
    /// the worker resolves up to 3 thumbnail URLs into `candidates`; the
    /// key/lang/word snapshot keeps a late reply aimed at the right entry.
    pub image_picker_open: bool,
    pub image_picker_key: Option<String>,
    pub image_picker_lang: Option<String>,
    pub image_picker_word: String,
    pub image_picker_candidates: Vec<String>,
    pub image_picker_loading: bool,
    pub image_picker_error: bool,
    pub image_picker_receiver: Option<mpsc::Receiver<Result<Vec<String>, String>>>,
    #[cfg(target_os = "android")]
    pub image_upload_rx: Option<mpsc::Receiver<Result<String, String>>>,
    /// Completed AI explanation whose note write awaits the
    /// Append/Replace/Cancel dialog: `(key, lang, text)`.
    pub ai_note_choice: Option<(String, String, String)>,
    /// Dedupe key of the last auto-spoken flashcard presentation
    /// (`lang|key|side`, production `maybeAutoSpeakCard`).
    pub last_auto_spoken: Option<String>,
    /// True when reviewing future cards via "Practice ahead".
    pub practice_ahead: bool,
    pub session_reviewed: usize,
    pub session_remembered: usize,
    pub session_completed: bool,
    pub session_id: u64,
    pub inline_translation_draft: String,
    pub inline_translation_key: Option<String>,
    pub last_card_rect: Option<egui::Rect>,
    pub card_anim_dx: crate::anim::Tween,
    pub last_card_key: Option<String>,
    pub last_card_dir: i32,
}

/// One xorshift64* step; used as a tiny shuffle RNG (no `rand` dependency).
fn next_random(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

fn shuffled(keys: &[String]) -> Vec<String> {
    let mut out: Vec<String> = keys.to_vec();
    if out.len() < 2 {
        return out;
    }
    let mut state = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ 0x9E37_79B9_7F4A_7C15;
    if state == 0 {
        state = 0x2545_F491_4F6C_DD1D;
    }
    for i in (1..out.len()).rev() {
        let j = (next_random(&mut state) % ((i + 1) as u64)) as usize;
        out.swap(i, j);
    }
    out
}

fn chars_equal_ignore_case(a: char, b: char) -> bool {
    a.to_lowercase().eq(b.to_lowercase())
}

/// Replace case-insensitive occurrences of `word` in `sentence` with `_____`,
/// mirroring `maskWordInSentence` in the web app (word-boundary aware for
/// alphabetic scripts).
fn mask_word_in_sentence(sentence: &str, word: &str) -> String {
    let needle: Vec<char> = word.trim().chars().collect();
    if sentence.is_empty() || needle.is_empty() {
        return sentence.to_string();
    }
    let haystack: Vec<char> = sentence.chars().collect();
    let mut out = String::with_capacity(sentence.len());
    let mut i = 0usize;
    while i < haystack.len() {
        let end = i + needle.len();
        let matches = end <= haystack.len()
            && needle
                .iter()
                .zip(haystack[i..end].iter())
                .all(|(n, h)| chars_equal_ignore_case(*n, *h));
        if matches {
            let before_ok = i == 0 || !haystack[i - 1].is_alphabetic();
            let after_ok = end >= haystack.len() || !haystack[end].is_alphabetic();
            if before_ok && after_ok {
                out.push_str("_____");
                i = end;
                continue;
            }
        }
        out.push(haystack[i]);
        i += 1;
    }
    out
}

/// German separable verb prefixes (mirrored from `src/web/js/tokenizer_v2.ts`).
const GERMAN_SEPARABLE_PREFIXES: &[&str] = &[
    "ab", "an", "auf", "aus", "bei", "ein", "fest", "her", "herein", "hin", "hinaus", "los", "mit",
    "nach", "vor", "vorbei", "weg", "weiter", "zu", "zurück", "zusammen", "dran", "drauf", "raus",
    "rein", "rüber", "runter",
];

/// Mask German separable verbs stored as a two-part headword (e.g. `"sieht aus"`
/// in `"Sofort sieht alles wärmer aus."` -> `"Sofort _____ alles wärmer _____."`,
/// issue #278). Keeps the intervening words visible.
fn mask_separable_verb(sentence: &str, word: &str) -> String {
    let parts: Vec<&str> = word.split_whitespace().collect();
    if sentence.is_empty() || parts.len() != 2 {
        return sentence.to_string();
    }
    let stem: Vec<char> = parts[0].chars().collect();
    let prefix_lower = parts[1].to_lowercase();
    if !GERMAN_SEPARABLE_PREFIXES.contains(&prefix_lower.as_str()) {
        return sentence.to_string();
    }
    let prefix: Vec<char> = parts[1].chars().collect();
    let haystack: Vec<char> = sentence.chars().collect();
    let mut out = String::with_capacity(sentence.len());
    let mut i = 0usize;
    while i < haystack.len() {
        let stem_match_end = i + stem.len();
        let before_ok = i == 0 || !haystack[i - 1].is_alphabetic();
        let stem_matches = before_ok
            && stem_match_end <= haystack.len()
            && stem
                .iter()
                .zip(haystack[i..stem_match_end].iter())
                .all(|(n, h)| chars_equal_ignore_case(*n, *h));
        if stem_matches {
            let mut stem_end = stem_match_end;
            while stem_end < haystack.len() && haystack[stem_end].is_alphabetic() {
                stem_end += 1;
            }
            let max_search = (stem_end + 81).min(haystack.len());
            let mut found: Option<(usize, usize)> = None;
            let mut j = stem_end;
            while j < max_search {
                if haystack[j].is_whitespace() {
                    let pref_start = j + 1;
                    let pref_end = pref_start + prefix.len();
                    if pref_end <= haystack.len()
                        && prefix
                            .iter()
                            .zip(haystack[pref_start..pref_end].iter())
                            .all(|(n, h)| chars_equal_ignore_case(*n, *h))
                    {
                        let after_ok =
                            pref_end >= haystack.len() || !haystack[pref_end].is_alphabetic();
                        if after_ok {
                            found = Some((pref_start, pref_end));
                            break;
                        }
                    }
                }
                j += 1;
            }
            if let Some((pref_start, pref_end)) = found {
                out.push_str("_____");
                for &ch in &haystack[stem_end..pref_start] {
                    out.push(ch);
                }
                out.push_str("_____");
                i = pref_end;
                continue;
            }
        }
        out.push(haystack[i]);
        i += 1;
    }
    out
}

/// Mirror production `maskHeadwordInSentence`: mask `format_headword(word, article)`,
/// `word`, trimmed `article`, and German separable-verb pairs (issue #278).
fn mask_headword(sentence: &str, word: &str, article: &str) -> String {
    let with_article = format_headword(word, article);
    let masked = mask_word_in_sentence(sentence, &with_article);
    let masked = mask_word_in_sentence(&masked, word);
    let trimmed_article = article.trim();
    let masked = if trimmed_article.is_empty() {
        masked
    } else {
        mask_word_in_sentence(&masked, trimmed_article)
    };
    mask_separable_verb(&masked, word)
}

/// Production `formatHeadword` (`vocabulary/article.ts`): the article
/// prefixed to the word unless the word already starts with it.
pub(crate) fn format_headword(word: &str, article: &str) -> String {
    let article = article.trim();
    if article.is_empty() || word.trim().is_empty() {
        return word.to_string();
    }
    let comparable_word = word.trim().to_lowercase().replace('’', "'");
    let comparable_article = article.to_lowercase().replace('’', "'");
    let already_has_article = if comparable_article.ends_with('\'') {
        comparable_word.starts_with(&comparable_article)
    } else {
        comparable_word == comparable_article
            || comparable_word.starts_with(&format!("{comparable_article} "))
    };
    if already_has_article {
        return word.to_string();
    }
    if article.ends_with('\'') || article.ends_with('’') {
        format!("{article}{word}")
    } else {
        format!("{article} {word}")
    }
}

/// Percent-encode a query value (same tiny helper as in `reader.rs`).
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Wikipedia edition for an image search (production `image-search.ts`:
/// the learning language's base code, Ancient Greek on Greek Wikipedia,
/// English for an empty code).
fn wiki_edition(lang: &str) -> String {
    let base = lang
        .to_lowercase()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_string();
    if base.is_empty() {
        "en".to_string()
    } else if base == "grc" {
        "el".to_string()
    } else {
        base
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

/// Strip the leading `"1 — "` style prefix from a production grade label
/// (`sm2.grade*` i18n strings), like the production legend rendering.
fn grade_label_text(full: &str) -> String {
    let mut chars = full.chars().peekable();
    let mut saw_digit = false;
    while let Some(&ch) = chars.peek() {
        if ch.is_ascii_digit() {
            saw_digit = true;
            chars.next();
        } else if saw_digit && (ch == ' ' || ch == '—' || ch == '–' || ch == '-') {
            chars.next();
            // Only treat it as the prefix when a dash follows the number.
            if ch == '—' || ch == '–' {
                break;
            }
            if chars.peek() == Some(&'—') || chars.peek() == Some(&'–') {
                continue;
            }
            if !saw_digit {
                break;
            }
            // Spaces after the number without a dash: keep scanning a bit
            // is overkill; fall through to the remainder below.
            break;
        } else {
            break;
        }
    }
    let rest: String = chars.collect();
    let rest = rest.trim_start_matches(['—', '–', '-', ' ']);
    if rest.is_empty() {
        full.to_string()
    } else {
        rest.to_string()
    }
}

/// Speaker icon (1:1 production SVG via `resvg`).
fn paint_speaker_icon(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    crate::svg_assets::paint_icon_at(
        painter.ctx(),
        painter,
        rect.center(),
        16.0,
        crate::svg_assets::UiIcon::Speaker,
        color,
    );
}

/// Touch-comfortable 34x34px circular TTS speaker button with a centered 16px SVG glyph.
pub(crate) fn speaker_circle_button(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    hover_text: &str,
) -> egui::Response {
    let resp = ui
        .add(
            egui::Button::new("")
                .min_size(egui::vec2(34.0, 34.0))
                .corner_radius(egui::CornerRadius::same(17))
                .fill(tokens.panel_strong)
                .stroke(crate::app::glass_card_stroke(tokens)),
        )
        .on_hover_text(hover_text);
    paint_speaker_icon(
        ui.painter(),
        resp.rect,
        if resp.hovered() { tokens.ink } else { tokens.muted },
    );
    resp
}

/// Button with an optional icon and inline shortcut badge inside its right edge.
#[allow(clippy::too_many_arguments)]
fn action_btn_with_icon_kbd(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    icon: Option<crate::svg_assets::UiIcon>,
    label: &str,
    kbd: Option<&str>,
    accent_border: bool,
    enabled: bool,
    min_width: f32,
) -> egui::Response {
    let font = egui::FontId::proportional(13.5);
    let icon_w = if icon.is_some() { 16.0 } else { 0.0 };
    let icon_gap = if icon.is_some() && !label.is_empty() {
        6.0
    } else {
        0.0
    };
    let label_w = if label.is_empty() {
        0.0
    } else {
        ui.painter()
            .layout_no_wrap(label.to_string(), font.clone(), tokens.ink)
            .size()
            .x
    };
    let content_w = icon_w + icon_gap + label_w;
    let badge_w = kbd.map_or(0.0, |k| {
        ui.painter()
            .layout_no_wrap(
                k.to_string(),
                egui::FontId::proportional(10.0),
                tokens.muted,
            )
            .size()
            .x
            + 12.0
    });
    let width = (content_w + badge_w + if badge_w > 0.0 { 28.0 } else { 24.0 }).max(min_width);
    let stroke_color = if accent_border {
        tokens.accent
    } else {
        tokens.line
    };
    let resp = ui.add_enabled(
        enabled,
        egui::Button::new("")
            .fill(tokens.panel_strong)
            .stroke(egui::Stroke::new(
                if accent_border { 1.5 } else { 1.0 },
                stroke_color,
            ))
            .min_size(egui::vec2(width, 36.0)),
    );
    let fg = if enabled { tokens.ink } else { tokens.muted };
    let start_x = if badge_w > 0.0 {
        resp.rect.left() + 12.0
    } else {
        resp.rect.center().x - content_w * 0.5
    };
    if let Some(svg_icon) = icon {
        crate::svg_assets::paint_icon_at(
            ui.ctx(),
            ui.painter(),
            egui::pos2(start_x + icon_w * 0.5, resp.rect.center().y),
            16.0,
            svg_icon,
            fg,
        );
    }
    if !label.is_empty() {
        ui.painter().text(
            egui::pos2(start_x + icon_w + icon_gap, resp.rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            font,
            fg,
        );
    }
    if let Some(k) = kbd {
        let br = egui::Rect::from_min_max(
            egui::pos2(
                resp.rect.right() - 8.0 - badge_w,
                resp.rect.center().y - 9.0,
            ),
            egui::pos2(resp.rect.right() - 8.0, resp.rect.center().y + 9.0),
        );
        ui.painter().rect_filled(
            br,
            egui::CornerRadius::same(if tokens.glass { 4 } else { 3 }),
            crate::app::glass_keycap_fill(tokens),
        );
        ui.painter().rect_stroke(
            br,
            egui::CornerRadius::same(3),
            egui::Stroke::new(0.8, tokens.line),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            br.center(),
            egui::Align2::CENTER_CENTER,
            k,
            egui::FontId::proportional(10.0),
            tokens.muted,
        );
    }
    resp
}

fn youglish_lang_name(code: &str) -> &'static str {
    match code.trim().to_ascii_lowercase().as_str() {
        "de" => "german",
        "en" => "english",
        "es" => "spanish",
        "fr" => "french",
        "it" => "italian",
        "pl" => "polish",
        "ru" => "russian",
        "uk" => "ukrainian",
        "ja" => "japanese",
        "zh" => "chinese",
        "la" => "latin",
        "grc" => "greek",
        _ => "english",
    }
}

/// One decoded word image, produced on the worker thread (raw RGBA);
/// the egui texture is created from it on the UI thread.
struct DecodedImage {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

fn hash_url_key(url: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    h.finish()
}

const MAX_CONCURRENT_IMAGE_FETCHES: usize = 4;
const MAX_FAILED_IMAGE_KEYS: usize = 512;
static INFLIGHT_IMAGE_FETCHES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static ALLOW_ONLINE_IMAGES: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn set_allow_online_images(allowed: bool) {
    ALLOW_ONLINE_IMAGES.store(allowed, std::sync::atomic::Ordering::Relaxed);
}

/// Shared word-image cache, keyed by URL hash: egui textures (ctx-bound) plus
/// in-flight fetch receivers and failed URL hashes (capped at 512).
#[derive(Default)]
struct ImageCacheState {
    textures: HashMap<u64, egui::TextureHandle>,
    pending: HashMap<u64, mpsc::Receiver<Option<DecodedImage>>>,
    failed: HashSet<u64>,
}

fn image_cache() -> &'static Mutex<ImageCacheState> {
    static CACHE: OnceLock<Mutex<ImageCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ImageCacheState::default()))
}

/// Minimal standard-base64 decode (production uploads store images as
/// `data:image/...;base64,…` URLs in `imageUrl`).
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some((byte - b'A') as u32),
            b'a'..=b'z' => Some((byte - b'a' + 26) as u32),
            b'0'..=b'9' => Some((byte - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut out = Vec::with_capacity(cleaned.len() * 3 / 4);
    for chunk in cleaned.chunks(4) {
        if chunk.len() < 2 {
            return None;
        }
        let mut vals = [0u32; 4];
        let mut padding = 0usize;
        for (i, &byte) in chunk.iter().enumerate() {
            if byte == b'=' {
                padding += 1;
                vals[i] = 0;
            } else {
                vals[i] = value(byte)?;
            }
        }
        let triple = (vals[0] << 18) | (vals[1] << 12) | (vals[2] << 6) | vals[3];
        out.push((triple >> 16) as u8);
        if padding < 2 && chunk.len() > 2 {
            out.push((triple >> 8) as u8);
        }
        if padding < 1 && chunk.len() == 4 {
            out.push(triple as u8);
        }
    }
    Some(out)
}

fn fetch_and_decode_image(url: &str) -> Option<DecodedImage> {
    let bytes = if let Some(data_url) = url.strip_prefix("data:") {
        // Production upload data URLs (`data:image/jpeg;base64,…`).
        let comma = data_url.find(',')?;
        if !data_url[..comma].contains(";base64") {
            return None;
        }
        decode_base64(&data_url[comma + 1..])?
    } else if url.starts_with("http://") || url.starts_with("https://") {
        if !ALLOW_ONLINE_IMAGES.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(15))
            .build();
        let response = agent
            .get(url)
            .set("User-Agent", "WordHunter-Native/1.2")
            .call()
            .ok()?;
        let mut fetched = Vec::new();
        {
            use std::io::Read as _;
            response
                .into_reader()
                .take(25 * 1024 * 1024 + 1)
                .read_to_end(&mut fetched)
                .ok()?;
        }
        fetched
    } else {
        return None;
    };
    if bytes.is_empty() || bytes.len() > 25 * 1024 * 1024 {
        return None;
    }
    let decoded = image::load_from_memory(&bytes).ok()?;
    let decoded = if decoded.width().max(decoded.height()) > 1024 {
        decoded.thumbnail(1024, 1024)
    } else {
        decoded
    };
    let rgba = decoded.to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    Some(DecodedImage {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Cached texture for `url` (fetching + decoding on a worker thread the
/// first time), or None while loading / on failure.
fn image_texture(ui: &mut egui::Ui, url: &str) -> Option<egui::TextureHandle> {
    if url.is_empty() {
        return None;
    }
    let is_remote = url.starts_with("http://") || url.starts_with("https://");
    if is_remote && !ALLOW_ONLINE_IMAGES.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    let key = hash_url_key(url);
    let texture = {
        let mut cache = image_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(texture) = cache.textures.get(&key) {
            Some(texture.clone())
        } else if cache.failed.contains(&key) {
            None
        } else {
            let mut ready: Option<Option<DecodedImage>> = None;
            if let Some(rx) = cache.pending.get(&key) {
                match rx.try_recv() {
                    Ok(decoded) => ready = Some(decoded),
                    Err(mpsc::TryRecvError::Empty) => {
                        ui.ctx().request_repaint_after_secs(0.15);
                    }
                    Err(mpsc::TryRecvError::Disconnected) => ready = Some(None),
                }
            }
            match ready {
                Some(Some(decoded)) => {
                    let color_image = egui::ColorImage::from_rgba_unmultiplied(
                        [decoded.width as usize, decoded.height as usize],
                        &decoded.rgba,
                    );
                    let texture = ui.ctx().load_texture(
                        format!("word-image:{key:x}"),
                        color_image,
                        egui::TextureOptions::default(),
                    );
                    cache.pending.remove(&key);
                    if cache.textures.len() >= 128 {
                        if let Some(evict) = cache.textures.keys().next().copied() {
                            cache.textures.remove(&evict);
                        }
                    }
                    cache.textures.insert(key, texture.clone());
                    Some(texture)
                }
                Some(None) => {
                    cache.pending.remove(&key);
                    if cache.failed.len() >= MAX_FAILED_IMAGE_KEYS {
                        cache.failed.clear();
                    }
                    cache.failed.insert(key);
                    None
                }
                None => {
                    if !cache.pending.contains_key(&key)
                        && INFLIGHT_IMAGE_FETCHES.load(std::sync::atomic::Ordering::Relaxed)
                            < MAX_CONCURRENT_IMAGE_FETCHES
                    {
                        INFLIGHT_IMAGE_FETCHES
                            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                        let (tx, rx) = mpsc::channel();
                        cache.pending.insert(key, rx);
                        let worker_url = url.to_string();
                        std::thread::spawn(move || {
                            let decoded = fetch_and_decode_image(&worker_url);
                            INFLIGHT_IMAGE_FETCHES
                                .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                            let _ = tx.send(decoded);
                        });
                    }
                    ui.ctx().request_repaint_after_secs(0.15);
                    None
                }
            }
        }
    };
    texture
}

/// Show the image at `url` sized to at most `max_width` x `max_height`
/// (aspect ratio preserved), fetching + decoding on a worker thread the
/// first time. Returns the image response (its rect is the displayed
/// image) or None while loading / on failure.
fn show_word_image_sized(
    ui: &mut egui::Ui,
    url: &str,
    max_width: f32,
    max_height: f32,
    sense: egui::Sense,
) -> Option<egui::Response> {
    let texture = image_texture(ui, url)?;
    let size = texture.resolution_vec2();
    if size.x <= 0.0 || size.y <= 0.0 {
        return None;
    }
    let avail_w = ui.available_width();
    let max_w = if avail_w > 0.0 {
        max_width.min(avail_w)
    } else {
        max_width
    };
    let scale = (max_w / size.x).min(max_height / size.y).min(1.0);
    let sized = egui::load::SizedTexture::new(texture.id(), size);
    Some(
        ui.add(
            egui::Image::new(sized)
                .fit_to_exact_size(egui::vec2(size.x * scale, size.y * scale))
                .sense(sense),
        ),
    )
}

/// Show the image at `url` sized to at most `max_width` (height follows
/// the aspect ratio, capped at 480px), fetching + decoding on a worker
/// thread the first time. Returns false (renders nothing) while loading
/// or on failure. Used by the flashcard card and the reader word panel.
pub(crate) fn show_word_image(ui: &mut egui::Ui, url: &str, max_width: f32) -> bool {
    show_word_image_sized(ui, url, max_width, 480.0, egui::Sense::hover()).is_some()
}

/// Paint the image at `url` into exactly `rect` (cover/crop fit: the
/// texture is cropped centrally to the rect's aspect), without
/// allocating layout space — the caller reserves the rect (e.g. the
/// generated cover tile) and this paints over it. Returns false (paints
/// nothing) while loading or on failure. Painting into the exact rect
/// means the image can never overflow its tile into neighbouring UI.
pub(crate) fn paint_cover_image(ui: &mut egui::Ui, url: &str, rect: egui::Rect) -> bool {
    let Some(texture) = image_texture(ui, url) else {
        return false;
    };
    let size = texture.resolution_vec2();
    if size.x <= 0.0 || size.y <= 0.0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return false;
    }
    let dst_aspect = rect.width() / rect.height();
    let src_aspect = size.x / size.y;
    let uv = if src_aspect > dst_aspect {
        let visible = dst_aspect / src_aspect;
        egui::Rect::from_two_pos(
            egui::pos2((1.0 - visible) / 2.0, 0.0),
            egui::pos2((1.0 + visible) / 2.0, 1.0),
        )
    } else {
        let visible = src_aspect / dst_aspect;
        egui::Rect::from_two_pos(
            egui::pos2(0.0, (1.0 - visible) / 2.0),
            egui::pos2(1.0, (1.0 + visible) / 2.0),
        )
    };
    ui.painter()
        .image(texture.id(), rect, uv, egui::Color32::WHITE);
    true
}

/// Production `renderImageSearch` query for one Wikipedia edition:
/// `generator=search` + `prop=pageimages` + 300px thumbnails; returns
/// up to 3 pages' `thumbnail.source` in search ranking order (production
/// fetches `gsrlimit=10`, keeps the first 3 with a thumbnail).
fn search_wikipedia_thumbnails(edition: &str, word: &str) -> Result<Vec<String>, String> {
    let url = format!(
        "https://{edition}.wikipedia.org/w/api.php?action=query&generator=search\
         &gsrsearch={}&gsrlimit=10&prop=pageimages&format=json&pithumbsize=300&origin=*",
        percent_encode(word)
    );
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(15))
        .build();
    let text = agent
        .get(&url)
        .set("User-Agent", "WordHunterNative/0.1")
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let Some(pages) = value.pointer("/query/pages").and_then(|p| p.as_object()) else {
        return Ok(Vec::new());
    };
    let mut candidates: Vec<(i64, String)> = Vec::new();
    for page in pages.values() {
        if let Some(source) = page.pointer("/thumbnail/source").and_then(|s| s.as_str()) {
            if !source.is_empty() {
                let rank = page
                    .get("index")
                    .and_then(|i| i.as_i64())
                    .unwrap_or(i64::MAX);
                candidates.push((rank, source.to_string()));
            }
        }
    }
    candidates.sort_by_key(|(rank, _)| *rank);
    Ok(candidates
        .into_iter()
        .take(3)
        .map(|(_, source)| source)
        .collect())
}

/// Up to 3 Wikipedia thumbnail candidates for `word` (300px
/// `thumbnail.source` URLs, in search ranking order); on a fetch error
/// retries on the English edition, exactly like production's
/// `renderImageSearch`. Empty means no page had a thumbnail. Shared by
/// the flashcard picker and the reader word-panel picker.
pub(crate) fn fetch_wikipedia_image_candidates(
    word: &str,
    lang: &str,
) -> Result<Vec<String>, String> {
    let edition = wiki_edition(lang);
    match search_wikipedia_thumbnails(&edition, word) {
        Ok(candidates) => Ok(candidates),
        Err(error) => {
            if edition == "en" {
                Err(error)
            } else {
                match search_wikipedia_thumbnails("en", word) {
                    Ok(candidates) => Ok(candidates),
                    Err(_) => Err(error),
                }
            }
        }
    }
}

/// One frame of the shared 3-thumbnail picker window (production
/// `imageSuggestionHtml` tiles): spinner while the candidates fetch is
/// in flight, up to 3 clickable thumbnail tiles (~140px) plus Cancel.
pub(crate) enum ImagePickerOutcome {
    None,
    Cancel,
    Pick(String),
    UploadLocal,
}

/// Encode a locally picked word image (desktop `rfd` or Android SAF
/// copy) as a data URL: 16 MB input guard, raw passthrough when the
/// encoded data URL is ≤ 400 KiB, else downscaled to max 1024 px and
/// re-encoded as JPEG quality 85 (matching production
/// `global-actions.ts` `handleUploadImageInput`).
pub(crate) fn encode_uploaded_word_image(path: &std::path::Path) -> Result<String, String> {
    const MAX_BYTES: u64 = 16 * 1024 * 1024;
    const PASSTHROUGH_CHARS: usize = 400 * 1024;
    const MAX_DIM: u32 = 1024;

    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > MAX_BYTES {
        return Err("Image is too large (max 16 MB).".to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let mime = crate::import_formats::mime_from_path(&path.to_string_lossy());
    let raw_url = format!(
        "data:{mime};base64,{}",
        crate::import_formats::base64_encode(&bytes)
    );
    if raw_url.len() <= PASSTHROUGH_CHARS {
        return Ok(raw_url);
    }
    let decoded =
        image::load_from_memory(&bytes).map_err(|e| format!("Could not decode image: {e}"))?;
    let resized = if decoded.width() > MAX_DIM || decoded.height() > MAX_DIM {
        decoded.resize(MAX_DIM, MAX_DIM, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let mut jpeg = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85);
    encoder
        .encode_image(&resized.to_rgb8())
        .map_err(|e| format!("Could not encode JPEG: {e}"))?;
    Ok(format!(
        "data:image/jpeg;base64,{}",
        crate::import_formats::base64_encode(&jpeg)
    ))
}

/// Copy an Android SAF image URI off the UI thread and encode it as a
/// bounded word-image data URL, removing the temporary copy on completion.
#[cfg(target_os = "android")]
pub(crate) fn spawn_android_word_image_upload(
    uri: String,
) -> mpsc::Receiver<Result<String, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = crate::android_jni::copy_picker_uri_to_file(&uri).and_then(|path| {
            let encoded = encode_uploaded_word_image(&path);
            let _ = std::fs::remove_file(&path);
            encoded
        });
        let _ = tx.send(res);
    });
    rx
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn show_image_picker_window(
    ctx: &egui::Context,
    open: &mut bool,
    title: &str,
    cancel_label: &str,
    upload_label: &str,
    select_label: &str,
    click_to_save_tip: &str,
    loading: bool,
    error: bool,
    candidates: &[String],
) -> ImagePickerOutcome {
    if !*open {
        return ImagePickerOutcome::None;
    }
    let ctrl_pick = ctx.input(|i| {
        if !(i.modifiers.ctrl || i.modifiers.mac_cmd || i.modifiers.command) {
            return None;
        }
        if i.key_pressed(egui::Key::Num1) {
            Some(0usize)
        } else if i.key_pressed(egui::Key::Num2) {
            Some(1)
        } else if i.key_pressed(egui::Key::Num3) {
            Some(2)
        } else if i.key_pressed(egui::Key::Num4) {
            Some(3)
        } else {
            None
        }
    });
    let mut outcome = match ctrl_pick {
        Some(3) => ImagePickerOutcome::UploadLocal,
        Some(idx) => candidates
            .get(idx)
            .cloned()
            .map(ImagePickerOutcome::Pick)
            .unwrap_or(ImagePickerOutcome::None),
        None => ImagePickerOutcome::None,
    };
    let screen = ctx.content_rect();
    #[cfg(target_os = "android")]
    let (inset_top, inset_bot) = {
        let ins = crate::android_jni::get_insets_px();
        let ppp = ctx.pixels_per_point().max(1.0);
        (ins[0] as f32 / ppp, (ins[1].max(ins[4])) as f32 / ppp)
    };
    #[cfg(not(target_os = "android"))]
    let (inset_top, inset_bot) = (0.0f32, 0.0f32);
    let safe_h = (screen.height() - inset_top - inset_bot).max(200.0);
    let center_y_off = (inset_top - inset_bot) * 0.5;
    let picker_w = (screen.width() - 48.0).clamp(240.0, 520.0);
    if let Some(resp) = egui::Window::new(title.to_string())
        .id(egui::Id::unique("wh-image-picker-modal"))
        .open(open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, center_y_off))
        .default_width(picker_w + 16.0)
        .show(ctx, |ui| {
            ui.set_width(picker_w);
            egui::ScrollArea::vertical()
                .id_salt("fc-image-picker-scroll")
                .max_height((safe_h - 120.0).max(160.0))
                .show(ui, |ui| {
            if loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Searching…");
                });
            } else if error {
                ui.label("Search error.");
            } else if candidates.is_empty() {
                ui.label("No images found on Wikipedia.");
            } else {
                ui.horizontal_wrapped(|ui| {
                    for (index, url) in candidates.iter().enumerate() {
                        let mut picked = false;
                        ui.vertical(|ui| {
                            ui.set_width(150.0);
                            match show_word_image_sized(ui, url, 140.0, 140.0, egui::Sense::click())
                            {
                                Some(response) => {
                                    picked = response.clicked();
                                }
                                None => {
                                    // Texture still fetching: keep the tile
                                    // height so the Select button doesn't jump.
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(140.0, 80.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        "…",
                                        egui::FontId::proportional(20.0),
                                        ui.visuals().weak_text_color(),
                                    );
                                }
                            }
                            if ui
                                .button(format!("{select_label} {}", index + 1))
                                .on_hover_text(click_to_save_tip)
                                .clicked()
                            {
                                picked = true;
                            }
                        });
                        if picked {
                            outcome = ImagePickerOutcome::Pick(url.clone());
                        }
                    }
                });
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(upload_label).clicked() {
                    outcome = ImagePickerOutcome::UploadLocal;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(cancel_label).clicked() {
                        outcome = ImagePickerOutcome::Cancel;
                    }
                });
            });
            });
        })
    {
        crate::app::bring_modal_to_front(ctx, resp.response.layer_id);
    }
    outcome
}

/// Background flashcard AI explanation (production `review-ai.ts`
/// `runReviewCardAiExplain`); polled each frame like the reader's
/// `ai_receiver`. `for_key` keeps a stale reply off the next card.
struct FlashcardAiState {
    loading: bool,
    text: Option<String>,
    error: Option<String>,
    for_key: Option<String>,
    for_lang: Option<String>,
    receiver: Option<mpsc::Receiver<Result<crate::app::AiStreamMsg, String>>>,
}

fn flashcard_ai_state() -> &'static Mutex<FlashcardAiState> {
    static STATE: OnceLock<Mutex<FlashcardAiState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(FlashcardAiState {
            loading: false,
            text: None,
            error: None,
            for_key: None,
            for_lang: None,
            receiver: None,
        })
    })
}

/// Reset the flashcard image picker (Cancel / window × / after a pick);
/// dropping the receiver discards a still-in-flight candidates fetch.
pub(crate) fn clear_flashcard_image_picker(app: &mut WordHunterApp) {
    app.flashcards.image_picker_open = false;
    app.flashcards.image_picker_loading = false;
    app.flashcards.image_picker_error = false;
    app.flashcards.image_picker_receiver = None;
    #[cfg(target_os = "android")]
    {
        app.flashcards.image_upload_rx = None;
    }
    app.flashcards.image_picker_candidates.clear();
    app.flashcards.image_picker_key = None;
    app.flashcards.image_picker_lang = None;
    app.flashcards.image_picker_word.clear();
}

/// `app.t(key)` with a literal fallback when the key is missing.
fn tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let text = app.t(key);
    if text == key {
        fallback.to_string()
    } else {
        text
    }
}

fn bin_labels_fallback(app: &WordHunterApp, key: &str, fallback: &[&str]) -> Vec<String> {
    let parts: Vec<String> = app.t(key).split('|').map(|s| s.to_string()).collect();
    if parts.len() == fallback.len() {
        parts
    } else {
        fallback.iter().map(|s| s.to_string()).collect()
    }
}

/// Review-section chart + upcoming-reviews list (production
/// `vocabulary/review-chart.ts`): a persisted chart-type selector
/// (`reviewGraphType`), the chart itself, and the next-30 due list
/// with per-row removal back to Ignored (`removeFromSrs`), gated by
/// the persisted `reviewUpcomingVisible` toggle.
fn review_chart_section(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    queue: &[String],
) {
    use crate::model::WordEntry;
    let today_days = crate::model::days_since_epoch();
    let auto_add_learning_only = app.data.prefs.auto_add_learning_only;
    let entries: Vec<(String, WordEntry)> = app
        .data
        .profile()
        .map(|p| {
            p.vocab
                .iter()
                .map(|(k, e)| (k.clone(), e.clone()))
                .collect()
        })
        .unwrap_or_default();
    let entry_values: Vec<WordEntry> = entries.iter().map(|(_, e)| e.clone()).collect();
    let queue_entries: Vec<WordEntry> = entries
        .iter()
        .filter(|(_, e)| crate::srs::is_in_review_queue(e, auto_add_learning_only))
        .map(|(_, e)| e.clone())
        .collect();

    ui.add_space(14.0);
    ui.separator();
    ui.add_space(8.0);
    // Chart type selector (persisted in reviewGraphType).
    let chart_types: [(&str, &str); 5] = [
        ("heatmap", "settings.reviewGraphHeatmap"),
        ("dueForecast", "settings.reviewGraphDue"),
        ("intervals", "settings.reviewGraphIntervals"),
        ("easeDistribution", "settings.reviewGraphEase"),
        ("repetitions", "settings.reviewGraphReps"),
    ];
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(app.t("settings.reviewGraphType"))
                .strong()
                .color(tokens.ink),
        );
        for (code, key) in chart_types {
            let selected = app.data.prefs.review_graph_type == code;
            let btn = egui::Button::new(egui::RichText::new(app.t(key)).color(if selected {
                tokens.accent_ink
            } else {
                tokens.ink
            }))
            .fill(if selected {
                tokens.accent
            } else {
                tokens.panel_strong
            });
            if ui.add(btn).clicked() {
                app.data.prefs.review_graph_type = code.to_string();
                app.save();
            }
        }
    });
    ui.add_space(6.0);
    let month_labels: Vec<String> = app
        .t("graphs.monthLabels")
        .split('|')
        .map(|s| s.to_string())
        .collect();
    match app.data.prefs.review_graph_type.as_str() {
        "dueForecast" => {
            let (bins, _, _) = crate::views::graphs::due_forecast_bins(
                &entry_values,
                today_days,
                false,
                auto_add_learning_only,
                &app.data.prefs.srs_algorithm,
                &app.t("graphs.overdue"),
                &app.t("graphs.today"),
                &month_labels,
                tokens,
                21,
            );
            crate::views::graphs::paint_bar_chart(ui, tokens, &bins, 160.0);
        }
        "intervals" => {
            let labels = bin_labels_fallback(
                app,
                "graphs.binIntervalLabels",
                &["0", "1-3", "4-7", "8-14", "15-30", "31-90", "90+"],
            );
            let bins = crate::views::graphs::interval_bins(&queue_entries, &labels, tokens.blue);
            crate::views::graphs::paint_bar_chart(ui, tokens, &bins, 160.0);
        }
        "easeDistribution" => {
            let labels = bin_labels_fallback(
                app,
                "graphs.binEaseLabels",
                &["1.4-1.6", "1.7-2.0", "2.1-2.5", "2.6-3.0", ">3.0"],
            );
            let bins = crate::views::graphs::ease_bins(
                &queue_entries,
                &labels,
                &app.t("graphs.leeches"),
                &[
                    tokens.red,
                    tokens.blue,
                    tokens.blue,
                    tokens.blue,
                    tokens.blue,
                    tokens.green,
                ],
                tokens.blue,
            );
            crate::views::graphs::paint_bar_chart(ui, tokens, &bins, 160.0);
        }
        "repetitions" => {
            let labels = bin_labels_fallback(
                app,
                "graphs.binRepsLabels",
                &["0", "1", "2-3", "4-7", "8-15", "15+"],
            );
            let bins = crate::views::graphs::repetition_bins(&queue_entries, &labels, tokens.green);
            crate::views::graphs::paint_bar_chart(ui, tokens, &bins, 160.0);
        }
        _ => {
            // Heatmap (default): shared Graphs heatmap over the
            // recorded review days.
            const FALLBACK_MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            let months: [&str; 12] = std::array::from_fn(|i| {
                month_labels
                    .get(i)
                    .map(|s| s.as_str())
                    .unwrap_or(FALLBACK_MONTHS[i])
            });
            let reviews = app
                .data
                .profile()
                .map(crate::views::graphs::merged_activity_by_day)
                .unwrap_or_default();
            crate::views::graphs::heatmap(ui, &reviews, today_days, 364, &months, tokens.accent);
        }
    }

    // Upcoming-reviews list (persisted visibility toggle).
    ui.add_space(10.0);
    let delta_of = |e: &WordEntry| -> i64 {
        crate::model::iso_to_days(&e.next_date)
            .map(|d| d - today_days)
            .unwrap_or(0)
    };
    let in_queue = |e: &WordEntry| crate::srs::is_in_review_queue(e, auto_add_learning_only);
    let upcoming_total = entries.iter().filter(|(_, e)| in_queue(e)).count();
    let upcoming_visible = app.data.prefs.review_upcoming_visible;
    ui.horizontal(|ui| {
        let toggle_label = if upcoming_visible {
            format!("▾ {}", app.t("vocab.upcomingHeading"))
        } else {
            format!("▸ {} ({})", app.t("vocab.upcomingHeading"), upcoming_total)
        };
        if ui.button(toggle_label).clicked() {
            app.data.prefs.review_upcoming_visible = !upcoming_visible;
            app.save();
        }
    });
    if upcoming_visible {
        let mut due: Vec<&(String, WordEntry)> = entries
            .iter()
            .filter(|(_, e)| in_queue(e) && delta_of(e) <= 0)
            .collect();
        let queue_pos: HashMap<&str, usize> = queue
            .iter()
            .enumerate()
            .map(|(i, k)| (k.as_str(), i))
            .collect();
        due.sort_by_key(|(k, _)| queue_pos.get(k.as_str()).copied().unwrap_or(usize::MAX));
        let mut future: Vec<&(String, WordEntry)> = entries
            .iter()
            .filter(|(_, e)| in_queue(e) && delta_of(e) > 0)
            .collect();
        future.sort_by_key(|(_, e)| delta_of(e));
        let ordered: Vec<&(String, WordEntry)> = due.into_iter().chain(future).collect();
        let total = ordered.len();
        let mut remove_key: Option<String> = None;
        if total == 0 {
            ui.label(egui::RichText::new(app.t("vocab.upcomingEmpty")).color(tokens.muted));
        } else {
            for (key, entry) in ordered.iter().take(30) {
                let delta = delta_of(entry);
                let when = if delta < 0 {
                    app.t("vocab.upcomingOverdue")
                        .replace("{days}", &(-delta).to_string())
                } else if delta == 0 {
                    app.t("vocab.upcomingToday")
                } else if delta == 1 {
                    app.t("vocab.upcomingTomorrow")
                } else {
                    app.t("vocab.upcomingInDays")
                        .replace("{days}", &delta.to_string())
                };
                let meta =
                    if app.data.prefs.srs_algorithm == "fsrs" || entry.srs_algorithm == "fsrs" {
                        app.t("vocab.fsrsMeta")
                            .replace("{stability}", &format!("{:.2}", entry.stability))
                            .replace("{difficulty}", &format!("{:.2}", entry.difficulty))
                    } else {
                        app.t("vocab.sm2Meta")
                            .replace("{efactor}", &format!("{:.2}", entry.efactor))
                    };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(entry.word.clone())
                            .strong()
                            .color(tokens.ink),
                    );
                    let next_day_short = entry
                        .next_date
                        .split('T')
                        .next()
                        .unwrap_or(&entry.next_date);
                    ui.label(
                        egui::RichText::new(format!(
                            "{} · {} · {} · {} {}",
                            next_day_short,
                            when,
                            meta,
                            app.t("vocab.repetitionsAbbr"),
                            entry.repetition
                        ))
                        .small()
                        .color(tokens.muted),
                    );
                    if ui
                        .button("×")
                        .on_hover_text(app.t("vocab.upcomingRemoveTitle"))
                        .clicked()
                    {
                        remove_key = Some(key.clone());
                    }
                });
            }
            if total > 30 {
                ui.label(
                    egui::RichText::new(
                        app.t("vocab.upcomingMore")
                            .replace("{count}", &(total - 30).to_string()),
                    )
                    .small()
                    .color(tokens.muted),
                );
            }
        }
        if let Some(key) = remove_key {
            // Production removeFromSrs: ignore the entry (kept, but out
            // of the queue), sound if newly ignored, reset selection.
            let mut changed = false;
            {
                let profile = app.data.profile_mut();
                if let Some(entry) = profile.vocab.get_mut(&key) {
                    if entry.status != VocabStatus::Ignored {
                        entry.status = VocabStatus::Ignored;
                        entry.updated_at = crate::model::now_iso();
                        changed = true;
                    }
                }
            }
            if changed {
                app.flashcards.order.retain(|k| k != &key);
                if app.flashcards.current_key.as_deref() == Some(key.as_str()) {
                    app.flashcards.current_key = None;
                    app.flashcards.revealed = false;
                }
                app.save();
                if app.data.prefs.status_sounds_enabled {
                    crate::tts::play_status_sound(VocabStatus::Ignored);
                }
            }
        }
    }
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    ALLOW_ONLINE_IMAGES.store(
        app.data.prefs.online_auto_allowed(),
        std::sync::atomic::Ordering::Relaxed,
    );
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    // Page title/eyebrow come from the app shell header.

    // Build the due queue snapshot and maintain a session-stable shuffled order
    // (discussion #59 pt 4: same-day cards are shuffled instead of alphabetical;
    // issue #296: active card stays put across local midnight while newly due
    // cards are shuffled and appended to the end, and answer visibility resets
    // whenever the active card changes).
    let lang = app.current_lang();
    let auto_add_learning_only = app.data.prefs.auto_add_learning_only;
    let today_str = crate::model::today_iso();
    let (due_keys, total_vocab, known_count) = match app.data.profile() {
        Some(profile) => {
            let total = profile.vocab.len();
            let known = profile
                .vocab
                .values()
                .filter(|e| e.status.as_str() == "known")
                .count();
            let keys: Vec<String> = profile
                .vocab
                .iter()
                .filter(|(_, e)| {
                    srs::is_in_review_queue(e, auto_add_learning_only)
                        && srs::is_due_on(e, &today_str)
                })
                .map(|(key, _)| key.clone())
                .collect();
            (keys, total, known)
        }
        None => (Vec::new(), 0, 0),
    };
    let due_set: HashSet<&str> = due_keys.iter().map(String::as_str).collect();
    if app.flashcards.session_profile.as_deref() != Some(lang.as_str()) {
        app.flashcards.session_profile = Some(lang);
        app.flashcards.practice_ahead = false;
        app.flashcards.session_reviewed = 0;
        app.flashcards.session_remembered = 0;
        app.flashcards.session_completed = false;
        app.flashcards.order = shuffled(&due_keys);
        app.flashcards.current_key = app.flashcards.order.first().cloned();
        app.flashcards.revealed = false;
    } else if app.flashcards.practice_ahead {
        let valid_queue_keys: HashSet<String> = app
            .data
            .profile()
            .map(|profile| {
                profile
                    .vocab
                    .iter()
                    .filter(|(_, e)| srs::is_in_review_queue(e, auto_add_learning_only))
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default();
        app.flashcards
            .order
            .retain(|key| valid_queue_keys.contains(key));
        if app.flashcards.order.is_empty() {
            app.flashcards.practice_ahead = false;
        } else {
            let active_valid = app
                .flashcards
                .current_key
                .as_deref()
                .is_some_and(|key| app.flashcards.order.iter().any(|k| k == key));
            if !active_valid {
                app.flashcards.current_key = app.flashcards.order.first().cloned();
                app.flashcards.revealed = false;
            }
        }
    } else if app.flashcards.order.is_empty() {
        if !due_keys.is_empty() {
            app.flashcards.order = shuffled(&due_keys);
            app.flashcards.current_key = app.flashcards.order.first().cloned();
            app.flashcards.revealed = false;
            app.flashcards.session_completed = false;
        }
    } else {
        app.flashcards
            .order
            .retain(|key| due_set.contains(key.as_str()));
        let queued: HashSet<String> = app.flashcards.order.iter().cloned().collect();
        let newly_due: Vec<String> = due_keys
            .into_iter()
            .filter(|key| !queued.contains(key))
            .collect();
        if !newly_due.is_empty() {
            app.flashcards.order.extend(shuffled(&newly_due));
        }
        let active_valid = app
            .flashcards
            .current_key
            .as_deref()
            .is_some_and(|key| app.flashcards.order.iter().any(|k| k == key));
        if !active_valid {
            app.flashcards.current_key = app.flashcards.order.first().cloned();
            app.flashcards.revealed = false;
        }
    }
    let session_queue: Vec<String> = app.flashcards.order.clone();

    // One outer scrolling panel card containing the whole view.
    let card_horiz_swiping = app.flashcards.last_card_rect.is_some_and(|r| {
        app.gestures
            .live_horizontal_drag(r.expand2(egui::vec2(20.0, 20.0)), 1.15)
            .is_some()
    });
    let mut page_scroll = egui::ScrollArea::vertical()
        .id_salt("flashcards-page-scroll")
        .auto_shrink([false, false]);
    if card_horiz_swiping {
        page_scroll = page_scroll.scroll_source(egui::scroll_area::ScrollSource {
            drag: egui::scroll_area::DragScroll::Never,
            ..Default::default()
        });
    }
    page_scroll.show(ui, |ui| {
        let card_resp = crate::app::card_frame(&tokens, 8, egui::Margin::same(20)).show(ui, |ui| {
            show_column(app, ui, tokens, &session_queue, total_vocab, known_count);
        });
        crate::app::paint_glass_sheen(ui.painter(), card_resp.response.rect, 10, &tokens);
        crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
    });
}

fn show_column(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: crate::app::ThemeTokens,
    queue: &[String],
    total_vocab: usize,
    known_count: usize,
) {
    let mut pending_grade: Option<i32> = None;
    let mut shuffle_clicked = false;
    let mut prev_clicked = false;
    let mut next_clicked = false;
    let mut toggle_clicked = false;
    let mut speak_request: Option<(String, String)> = None;
    let mut add_image_clicked = false;
    let mut remove_image_clicked = false;
    let mut ai_explain_clicked = false;
    let mut dict_clicked = false;
    let mut youglish_clicked = false;
    let lang = app.current_lang();
    let iso_lang = crate::model::effective_learning_language(&app.data.prefs);

    // Poll the Wikipedia image-candidates worker: candidates land in
    // `FlashcardState` for the picker window rendered at the end of this
    // view; picking a tile there stores its 300px `thumbnail.source`
    // (production `setWordImage`) and persists.
    {
        let mut pick_failed = false;
        if let Some(rx) = app.flashcards.image_picker_receiver.take() {
            match rx.try_recv() {
                Ok(Ok(candidates)) => {
                    app.flashcards.image_picker_loading = false;
                    app.flashcards.image_picker_candidates = candidates;
                }
                Ok(Err(_)) => {
                    app.flashcards.image_picker_loading = false;
                    app.flashcards.image_picker_error = true;
                    app.flashcards.image_picker_candidates.clear();
                    pick_failed = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    app.flashcards.image_picker_receiver = Some(rx);
                    ui.ctx().request_repaint_after_secs(0.25);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    app.flashcards.image_picker_loading = false;
                    app.flashcards.image_picker_error = true;
                    pick_failed = true;
                }
            }
        }
        if pick_failed {
            app.set_status("No image found on Wikipedia for this word.");
        }
    }

    // Poll the flashcard AI-explain worker (reader `ai_receiver` pattern).
    {
        let mut ai_status_error: Option<String> = None;
        let mut ai_done: Option<(String, String, String)> = None;
        {
            let mut state = flashcard_ai_state()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(rx) = state.receiver.take() {
                match rx.try_recv() {
                    Ok(Ok(crate::app::AiStreamMsg::Partial(text))) => {
                        // Cumulative streaming update: show it live, stay
                        // loading until the terminal Done arrives.
                        state.text = Some(text);
                        state.receiver = Some(rx);
                        ui.ctx().request_repaint_after_secs(0.1);
                    }
                    Ok(Ok(crate::app::AiStreamMsg::Done(text))) => {
                        if let (Some(k), Some(l)) = (state.for_key.clone(), state.for_lang.clone())
                        {
                            ai_done = Some((k, l, text.clone()));
                        }
                        state.text = Some(text);
                        state.error = None;
                        state.loading = false;
                    }
                    Ok(Err(error)) => {
                        state.loading = false;
                        state.error = Some(app.t("reader.aiExplainError"));
                        ai_status_error = Some(format!("AI explain failed: {error}"));
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        state.receiver = Some(rx);
                        ui.ctx().request_repaint_after_secs(0.5);
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        state.loading = false;
                        state.error = Some(app.t("reader.aiExplainError"));
                    }
                }
            }
        }
        if let Some(message) = ai_status_error {
            app.set_status(message);
        }
        // Persist the finished explanation into the card word's note
        // (production ai-note-append) while it is still the current card;
        // a non-empty note defers to the Append/Replace/Cancel dialog.
        if let Some((k, l, text)) = ai_done {
            if app.current_lang() == l
                && app.flashcards.current_key.as_deref() == Some(k.as_str())
                && matches!(
                    app.persist_ai_explanation(&l, &k, &text),
                    crate::app::AiNotePersist::NeedsChoice
                )
            {
                app.flashcards.ai_note_choice = Some((k, l, text));
            }
        }
    }

    // Header row: eyebrow + title left; swipe mode, shuffle, and direction right
    // (stacked into two clean rows below 520px so narrow Pocket widths never overlap).
    let draw_heading = |ui: &mut egui::Ui, app: &WordHunterApp| {
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new(tr(app, "vocab.reviewEyebrow", "Review").to_uppercase())
                    .font(crate::app::semibold_font(11.5, &app.data.prefs.theme))
                    .color(tokens.muted),
            );
            ui.label(
                egui::RichText::new(tr(app, "vocab.reviewHeading", "Flashcard"))
                    .size(20.0)
                    .strong()
                    .font(crate::app::heading_font(20.0, &app.data.prefs.theme))
                    .color(tokens.ink),
            );
        });
    };
    let mut toggle_direction = false;
    let mut toggle_swipe_mode = false;
    let direction_label = if app.data.prefs.review_reverse {
        tr(app, "flashcards.dirNativeToForeign", "Native → Foreign")
    } else {
        tr(app, "flashcards.dirForeignToNative", "Foreign → Native")
    };
    let reverse_tooltip = app.t("vocab.reverseTooltip");
    let grade_mode = app.data.prefs.flashcard_swipe_mode != "navigate_only";
    let swipe_label = if grade_mode {
        tr(app, "flashcards.swipeGrade", "Swipe: Grade")
    } else {
        tr(app, "flashcards.swipeNav", "Swipe: Nav")
    };
    let shuffle_tip = tr(app, "vocab.shuffleTooltip", "Shuffle");
    let swipe_tip = tr(
        app,
        "flashcards.swipeModeTooltip",
        "Toggle swipe action when card answer is revealed",
    );
    let draw_direction_btn = |ui: &mut egui::Ui| -> bool {
        let dir_font = egui::FontId::proportional(14.0);
        let dir_tw = ui
            .painter()
            .layout_no_wrap(direction_label.clone(), dir_font.clone(), tokens.ink)
            .size()
            .x;
        let direction_resp = ui
            .add(
                egui::Button::new("")
                    .fill(tokens.panel_strong)
                    .stroke(crate::app::glass_card_stroke(&tokens))
                    .min_size(egui::vec2(dir_tw + 44.0, 34.0)),
            )
            .on_hover_text(&reverse_tooltip);
        let dstart = direction_resp.rect.center().x - (14.0 + 7.0 + dir_tw) * 0.5;
        crate::svg_assets::paint_icon_at(
            ui.ctx(),
            ui.painter(),
            egui::pos2(dstart + 7.0, direction_resp.rect.center().y),
            14.0,
            crate::svg_assets::UiIcon::Reload,
            tokens.ink,
        );
        ui.painter().text(
            egui::pos2(dstart + 21.0, direction_resp.rect.center().y),
            egui::Align2::LEFT_CENTER,
            &direction_label,
            dir_font,
            tokens.ink,
        );
        direction_resp.clicked()
    };
    let draw_shuffle_btn = |ui: &mut egui::Ui| -> bool {
        let shuf_resp = ui
            .add(
                egui::Button::new("")
                    .min_size(egui::vec2(36.0, 34.0))
                    .fill(tokens.panel_strong)
                    .stroke(crate::app::glass_card_stroke(&tokens)),
            )
            .on_hover_text(&shuffle_tip);
        crate::svg_assets::paint_icon_at(
            ui.ctx(),
            ui.painter(),
            shuf_resp.rect.center(),
            15.0,
            crate::svg_assets::UiIcon::Swap,
            tokens.ink,
        );
        shuf_resp.clicked()
    };
    let draw_swipe_btn = |ui: &mut egui::Ui| -> bool {
        ui.add(
            egui::Button::new(egui::RichText::new(&swipe_label).small().color(tokens.ink))
                .fill(if grade_mode {
                    tokens.accent.gamma_multiply(0.18)
                } else {
                    tokens.panel_strong
                })
                .stroke(crate::app::glass_card_stroke(&tokens))
                .min_size(egui::vec2(0.0, 34.0)),
        )
        .on_hover_text(&swipe_tip)
        .clicked()
    };
    let narrow_header = ui.available_width() < 520.0;
    if narrow_header {
        draw_heading(ui, app);
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
            if draw_direction_btn(ui) {
                toggle_direction = true;
            }
            if draw_shuffle_btn(ui) {
                shuffle_clicked = true;
            }
            if draw_swipe_btn(ui) {
                toggle_swipe_mode = true;
            }
        });
    } else {
        ui.horizontal(|ui| {
            draw_heading(ui, app);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if draw_direction_btn(ui) {
                    toggle_direction = true;
                }
                if draw_shuffle_btn(ui) {
                    shuffle_clicked = true;
                }
                if draw_swipe_btn(ui) {
                    toggle_swipe_mode = true;
                }
            });
        });
    }
    if toggle_direction {
        app.data.prefs.review_reverse = !app.data.prefs.review_reverse;
        app.save();
        app.flashcards.revealed = false;
    }
    if toggle_swipe_mode {
        app.data.prefs.flashcard_swipe_mode = if grade_mode {
            "navigate_only".to_string()
        } else {
            "grade_when_revealed".to_string()
        };
        app.save();
    }
    ui.separator();
    ui.add_space(8.0);

    if app.flashcards.practice_ahead && !queue.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new(tr(
                    app,
                    "vocab.practiceAheadHint",
                    "Grades update the regular schedule; cards are not made due earlier.",
                ))
                .small()
                .color(tokens.amber),
            );
            if ui
                .small_button(tr(
                    app,
                    "flashcards.exitPracticeAhead",
                    "Exit practice ahead",
                ))
                .clicked()
            {
                app.flashcards.practice_ahead = false;
                app.flashcards.order.clear();
                app.flashcards.current_key = None;
                app.flashcards.revealed = false;
            }
        });
        ui.add_space(6.0);
    }

    if queue.is_empty() {
        let today_days = crate::model::days_since_epoch();
        let auto_add_learning_only = app.data.prefs.auto_add_learning_only;
        let mut tomorrow_count = 0usize;
        let mut future_cards: Vec<(i64, String)> = Vec::new();
        if let Some(profile) = app.data.profile() {
            for (k, e) in &profile.vocab {
                if !srs::is_in_review_queue(e, auto_add_learning_only) {
                    continue;
                }
                if let Some(nd) = crate::model::iso_to_days(&e.next_date) {
                    let delta = nd - today_days;
                    if delta > 0 {
                        if delta == 1 {
                            tomorrow_count += 1;
                        }
                        future_cards.push((nd, k.clone()));
                    }
                }
            }
        }
        future_cards.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let earliest_info = future_cards.first().map(|(d, _)| {
            let count = future_cards.iter().filter(|(dd, _)| dd == d).count();
            (crate::model::days_to_iso(*d), count)
        });

        ui.vertical_centered(|ui| {
            if app.flashcards.session_completed && app.flashcards.session_reviewed > 0 {
                let pct = ((app.flashcards.session_remembered as f32
                    / app.flashcards.session_reviewed as f32)
                    * 100.0)
                    .round() as i32;
                egui::Frame::new()
                    .fill(tokens.panel_strong)
                    .stroke(egui::Stroke::new(1.0, tokens.green.gamma_multiply(0.6)))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(18))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(tr(
                                app,
                                "review.sessionSummaryTitle",
                                "Session complete",
                            ))
                            .font(crate::app::heading_font(18.0, &app.data.prefs.theme))
                            .color(tokens.green),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            tr(
                                app,
                                "flashcards.sessionStats",
                                "Reviewed: {reviewed} · Remembered: {pct}%",
                            )
                            .replace("{reviewed}", &app.flashcards.session_reviewed.to_string())
                            .replace("{pct}", &pct.to_string()),
                        );
                        ui.add_space(8.0);
                        if ui
                            .button(tr(app, "review.sessionSummaryDone", "Done"))
                            .clicked()
                        {
                            app.flashcards.session_completed = false;
                            app.flashcards.session_reviewed = 0;
                            app.flashcards.session_remembered = 0;
                        }
                    });
                ui.add_space(12.0);
            }
            ui.label(egui::RichText::new(app.t("vocab.reviewEmptyHeading")).color(tokens.muted));
            ui.label(
                egui::RichText::new(app.t("vocab.reviewEmptyHint"))
                    .small()
                    .color(tokens.muted),
            );
            ui.label(
                egui::RichText::new(format!(
                    "{total_vocab} words in vocabulary · {known_count} known"
                ))
                .small()
                .color(tokens.muted),
            );
            if tomorrow_count > 0 {
                ui.label(
                    egui::RichText::new(
                        tr(
                            app,
                            "vocab.reviewScheduledTomorrow",
                            "Scheduled for tomorrow: {n}",
                        )
                        .replace("{n}", &tomorrow_count.to_string()),
                    )
                    .small()
                    .color(tokens.blue),
                );
            } else if let Some((date, count)) = earliest_info {
                ui.label(
                    egui::RichText::new(
                        tr(
                            app,
                            "vocab.reviewScheduledLater",
                            "Scheduled for {date}: {n}",
                        )
                        .replace("{date}", &date)
                        .replace("{n}", &count.to_string()),
                    )
                    .small()
                    .color(tokens.blue),
                );
            }
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if !future_cards.is_empty()
                    && ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(tr(
                                    app,
                                    "vocab.practiceAhead",
                                    "Practice ahead",
                                ))
                                .font(crate::app::semibold_font(14.5, &app.data.prefs.theme))
                                .color(tokens.accent_ink),
                            )
                            .fill(tokens.accent),
                        )
                        .on_hover_text(tr(
                            app,
                            "vocab.practiceAheadHint",
                            "Grades update the regular schedule; cards are not made due earlier.",
                        ))
                        .clicked()
                {
                    let ahead: Vec<String> = match future_cards.first().map(|(d, _)| *d) {
                        Some(earliest_day) => future_cards
                            .into_iter()
                            .filter(|(d, _)| *d == earliest_day)
                            .map(|(_, k)| k)
                            .collect(),
                        None => Vec::new(),
                    };
                    app.flashcards.order = shuffled(&ahead);
                    app.flashcards.current_key = app.flashcards.order.first().cloned();
                    app.flashcards.revealed = false;
                    app.flashcards.practice_ahead = true;
                    app.flashcards.session_completed = false;
                    app.flashcards.session_reviewed = 0;
                    app.flashcards.session_remembered = 0;
                    app.flashcards.session_id = app.flashcards.session_id.wrapping_add(1);
                }
                if ui
                    .button(tr(app, "flashcards.openReader", "Open Reader"))
                    .clicked()
                {
                    app.goto(crate::app::View::Reader);
                }
            });
        });
        review_chart_section(app, ui, &tokens, queue);
        let mut ai_note_pending = app.flashcards.ai_note_choice.clone();
        app.show_ai_note_choice_dialog(ui.ctx(), &mut ai_note_pending);
        app.flashcards.ai_note_choice = ai_note_pending;
        return;
    }

    // Determine the current entry: keep the in-progress card if still due,
    // otherwise take the first due key in the shuffled order (if any),
    // else the first due key in queue order.
    let current_key = match &app.flashcards.current_key {
        Some(key) if queue.contains(key) => key.clone(),
        _ => app
            .flashcards
            .order
            .iter()
            .find(|key| queue.contains(*key))
            .cloned()
            .or_else(|| queue.first().cloned())
            .unwrap_or_default(),
    };
    if app.flashcards.current_key.as_deref() != Some(current_key.as_str()) {
        app.flashcards.current_key = Some(current_key.clone());
        app.flashcards.revealed = false;
    }
    let position = queue.iter().position(|k| k == &current_key).unwrap_or(0) + 1;

    // Snapshot of the current entry (no borrow held while rendering).
    let entry: WordEntry = match app.data.profile() {
        Some(profile) => match profile.vocab.get(&current_key) {
            Some(entry) => entry.clone(),
            None => {
                ui.label("This word is no longer in the vocabulary.");
                return;
            }
        },
        None => {
            ui.label("No profile available.");
            return;
        }
    };

    // Keyboard: Enter reveals/hides, Space speaks word, Ctrl+Space speaks sentence,
    // arrows navigate, 1–5 grade when revealed, Ctrl+E explains with AI, I/M/Y actions.
    let typing = ui.ctx().egui_wants_keyboard_input()
        || app.flashcards.image_picker_open
        || app.flashcards.ai_note_choice.is_some()
        || app.quick_translator.open
        || app.update_available.is_some()
        || app.show_onboarding;
    let overlay_or_transition_blocked = typing
        || app.sidebar_open
        || app.drawer_was_open_this_frame
        || app.view_switched_this_frame;
    let global_ai_req = std::mem::take(&mut app.global_ai_explain_requested);
    let (
        space_pressed,
        ctrl_space_pressed,
        enter_pressed,
        left_pressed,
        right_pressed,
        digit_grade,
        i_pressed,
        m_pressed,
        y_pressed,
    ) = ui.ctx().input(|input| {
        let grade = if input.key_pressed(egui::Key::Num1) {
            Some(1)
        } else if input.key_pressed(egui::Key::Num2) {
            Some(2)
        } else if input.key_pressed(egui::Key::Num3) {
            Some(3)
        } else if input.key_pressed(egui::Key::Num4) {
            Some(4)
        } else if input.key_pressed(egui::Key::Num5) {
            Some(5)
        } else {
            None
        };
        let m = &input.modifiers;
        let cmd = m.ctrl || m.mac_cmd || m.command;
        let plain = !cmd && !m.alt && !overlay_or_transition_blocked;
        (
            input.key_pressed(egui::Key::Space) && plain,
            input.key_pressed(egui::Key::Space) && cmd && !m.alt && !overlay_or_transition_blocked,
            input.key_pressed(egui::Key::Enter) && plain,
            input.key_pressed(egui::Key::ArrowLeft) && plain,
            input.key_pressed(egui::Key::ArrowRight) && plain,
            if plain { grade } else { None },
            plain && input.key_pressed(egui::Key::I),
            plain && input.key_pressed(egui::Key::M),
            plain && input.key_pressed(egui::Key::Y),
        )
    });
    if global_ai_req {
        if app.data.prefs.ai_explanations_configured() {
            ai_explain_clicked = true;
        } else {
            app.set_status(tr(
                app,
                "graphs.aiExplainNotConfigured",
                "AI is not configured. Add your API settings first.",
            ));
        }
    }
    if i_pressed && entry.image_url.is_empty() {
        add_image_clicked = true;
    }
    if m_pressed {
        dict_clicked = true;
    }
    if y_pressed {
        youglish_clicked = true;
    }
    if app.flashcards.revealed {
        if let Some(grade) = digit_grade {
            pending_grade = Some(grade);
            app.flashcards.last_card_dir = 1;
        }
    }
    if enter_pressed {
        toggle_clicked = true;
    }
    let queue_pos_now = queue.iter().position(|k| k == &current_key).unwrap_or(0);
    if left_pressed && queue_pos_now > 0 {
        prev_clicked = true;
        app.flashcards.last_card_dir = -1;
    }
    if right_pressed && queue_pos_now + 1 < queue.len() {
        next_clicked = true;
        app.flashcards.last_card_dir = 1;
    }

    let reverse = app.data.prefs.review_reverse;
    let revealed = app.flashcards.revealed;
    let word = if entry.word.is_empty() {
        current_key.clone()
    } else {
        entry.word.clone()
    };
    let display_headword = format_headword(&word, &entry.article);
    let context_text = entry.primary_context().to_string();
    if space_pressed && (!reverse || revealed) {
        speak_request = Some((display_headword.clone(), iso_lang.clone()));
    }
    if ctrl_space_pressed && !context_text.is_empty() && (!reverse || revealed) {
        speak_request = Some((context_text.clone(), iso_lang.clone()));
    }
    let reverse_missing_tx = reverse && entry.translation.trim().is_empty();
    let front = if reverse {
        if entry.translation.trim().is_empty() {
            String::new()
        } else {
            entry.translation.clone()
        }
    } else {
        display_headword.clone()
    };
    let back_main = if reverse {
        display_headword.clone()
    } else if entry.translation.is_empty() {
        String::new()
    } else {
        entry.translation.clone()
    };
    let next_display = if entry.next_date.is_empty() {
        "—"
    } else {
        entry
            .next_date
            .split('T')
            .next()
            .unwrap_or(entry.next_date.as_str())
    };
    let mut inline_tx_save: Option<String> = None;
    let mut card_inner_btn_clicked = false;

    // Auto-TTS on card open (production `maybeAutoSpeakCard`): normal
    // mode speaks the front immediately; reverse mode speaks the
    // learning-language side only after reveal. Deduped per
    // lang|key|side so re-renders/hide-reveal cycles stay silent.
    if app.data.prefs.auto_tts_on_flashcard_open && (!reverse || revealed) {
        let side = if reverse { "back" } else { "front" };
        let dedupe_key = format!("{}|{lang}|{current_key}|{side}", app.flashcards.session_id);
        if app.flashcards.last_auto_spoken.as_deref() != Some(dedupe_key.as_str()) {
            app.flashcards.last_auto_spoken = Some(dedupe_key);
            speak_request = Some((display_headword.clone(), iso_lang.clone()));
        }
    }

    // Centered column (~760px) holding stacked card + controls + grades + footer.
    let can_prev = queue_pos_now > 0;
    let can_next = queue_pos_now + 1 < queue.len();
    let compact_fc = ui.available_width() < 600.0;
    let avail_w = ui.available_width();
    let col_w = avail_w.min(760.0);
    let swipe_grade_active = revealed && app.data.prefs.flashcard_swipe_mode != "navigate_only";
    let allow_desktop_ptr_swipe = !cfg!(target_os = "android")
        && !ui.ctx().input(|i| i.any_touches())
        && !app.gestures.clicks_suppressed();
    let ptr_drag_dx: f32 = if !overlay_or_transition_blocked && allow_desktop_ptr_swipe {
        let drag_pair = ui.ctx().input(|i| {
            if i.pointer.primary_down() {
                i.pointer.press_origin().zip(i.pointer.latest_pos())
            } else {
                None
            }
        });
        app.flashcards
            .last_card_rect
            .zip(drag_pair)
            .and_then(|(r, (orig, cur))| {
                if r.intersect(ui.clip_rect()).contains(orig)
                    && ui.ctx().layer_id_at(orig) == Some(ui.layer_id())
                {
                    let dx = cur.x - orig.x;
                    let dy = cur.y - orig.y;
                    if dx.abs() > 10.0 && dx.abs() > dy.abs() * 1.15 {
                        return Some(dx);
                    }
                }
                None
            })
            .unwrap_or(0.0)
    } else {
        0.0
    };
    let raw_drag_dx = if !overlay_or_transition_blocked {
        let touch_dx = app
            .flashcards
            .last_card_rect
            .and_then(|r| {
                app.gestures
                    .live_horizontal_drag(r.expand2(egui::vec2(20.0, 20.0)), 1.15)
            })
            .unwrap_or(0.0);
        if touch_dx.abs() >= ptr_drag_dx.abs() {
            touch_dx
        } else {
            ptr_drag_dx
        }
    } else {
        0.0
    };
    let damped_drag_dx = {
        let factor = if !swipe_grade_active
            && ((raw_drag_dx < 0.0 && !can_next) || (raw_drag_dx > 0.0 && !can_prev))
        {
            0.15
        } else {
            0.48
        };
        (raw_drag_dx * factor).clamp(-140.0, 140.0)
    };
    let card_anim_now = ui.ctx().input(|i| i.time);
    if app.flashcards.last_card_key.as_deref() != Some(current_key.as_str()) {
        if app.flashcards.last_card_key.is_some() {
            let enter_from = if app.flashcards.last_card_dir < 0 {
                -56.0
            } else {
                56.0
            };
            app.flashcards.card_anim_dx.snap(enter_from);
            app.flashcards
                .card_anim_dx
                .set_target(0.0, card_anim_now, crate::anim::MED_DUR);
        }
        app.flashcards.last_card_key = Some(current_key.clone());
    }
    if raw_drag_dx.abs() > 0.5 {
        app.flashcards.card_anim_dx.snap(damped_drag_dx);
    } else {
        app.flashcards
            .card_anim_dx
            .set_target(0.0, card_anim_now, crate::anim::MED_DUR);
    }
    let visual_dx = app.flashcards.card_anim_dx.value(ui.ctx(), card_anim_now);
    let pad = ((avail_w - col_w) / 2.0).max(0.0);
    ui.horizontal(|ui| {
        if pad > 0.0 {
            ui.add_space(pad);
        }
        ui.allocate_ui_with_layout(
            egui::vec2(col_w, 0.0),
            egui::Layout::left_to_right(egui::Align::Min),
            |ui| {
                ui.vertical(|ui| {
                    ui.set_width(col_w);

                    // --- Stacked Flashcard (pc-flashcards.png depth effect) ---
                    let stack_slot_2 = ui.painter().add(egui::Shape::Noop);
                    let stack_slot_1 = ui.painter().add(egui::Shape::Noop);
                    let card_resp = ui.vertical_centered(|ui| {
                        let card_stroke_color = if swipe_grade_active && raw_drag_dx > 28.0 {
                            tokens.green
                        } else if swipe_grade_active && raw_drag_dx < -28.0 {
                            tokens.red
                        } else if raw_drag_dx.abs() > 28.0 {
                            let allowed = (raw_drag_dx < 0.0 && can_next)
                                || (raw_drag_dx > 0.0 && can_prev);
                            if allowed {
                                tokens.accent
                            } else {
                                tokens.line
                            }
                        } else {
                            tokens.accent
                        };
                        let base_fill = tokens.panel_strong;
                        let swipe_fill = if swipe_grade_active && raw_drag_dx.abs() > 28.0 {
                            let target_c = if raw_drag_dx > 0.0 {
                                tokens.green
                            } else {
                                tokens.red
                            };
                            let t = ((raw_drag_dx.abs() - 20.0) / 240.0).clamp(0.04, 0.22);
                            let inv = 1.0 - t;
                            egui::Color32::from_rgb(
                                (base_fill.r() as f32 * inv + target_c.r() as f32 * t).round() as u8,
                                (base_fill.g() as f32 * inv + target_c.g() as f32 * t).round() as u8,
                                (base_fill.b() as f32 * inv + target_c.b() as f32 * t).round() as u8,
                            )
                        } else {
                            base_fill
                        };
                        let fixed_card_w = (col_w - 72.0).max(200.0);
                        let card_origin = ui.cursor().min;
                        let shifted_max_rect = egui::Rect::from_min_size(
                            card_origin + egui::vec2(visual_dx, 0.0),
                            egui::vec2(col_w, ui.available_height().max(420.0)),
                        );
                        let mut card_ui =
                            ui.new_child(egui::UiBuilder::new().max_rect(shifted_max_rect));
                        let frame_resp = egui::Frame::new()
                            .fill(swipe_fill)
                            .stroke(egui::Stroke::new(
                                if raw_drag_dx.abs() > 28.0 { 2.5 } else { 1.5 },
                                card_stroke_color,
                            ))
                            .corner_radius(egui::CornerRadius::same(10))
                            .inner_margin(egui::Margin::same(28))
                            .show(&mut card_ui, |ui| {
                                ui.set_min_width(fixed_card_w);
                                ui.set_max_width(fixed_card_w);
                                ui.vertical_centered(|ui| {
                                            ui.horizontal(|ui| {
                                                if reverse_missing_tx && !revealed {
                                                    let hint_tx = tr(
                                                        app,
                                                        "vocab.addTranslationPlaceholder",
                                                        "Add translation…",
                                                    );
                                                    let missing_msg = tr(
                                                        app,
                                                        "vocab.reverseMissingTranslation",
                                                        "No translation yet — add one below before revealing:",
                                                    );
                                                    ui.vertical_centered(|ui| {
                                                        ui.label(
                                                            egui::RichText::new(missing_msg)
                                                                .small()
                                                                .color(tokens.amber),
                                                        );
                                                        ui.add_space(4.0);
                                                        if app.flashcards.inline_translation_key.as_deref()
                                                            != Some(current_key.as_str())
                                                        {
                                                            app.flashcards.inline_translation_key =
                                                                Some(current_key.clone());
                                                            app.flashcards.inline_translation_draft.clear();
                                                        }
                                                        let max_w = (ui.available_width() * 0.64).clamp(140.0, 300.0);
                                                        ui.horizontal_wrapped(|ui| {
                                                            let resp = ui.add(
                                                                egui::TextEdit::singleline(
                                                                    &mut app.flashcards.inline_translation_draft,
                                                                )
                                                                .id(egui::Id::unique("fc-reverse-inline-tx"))
                                                                .hint_text(hint_tx)
                                                                .desired_width(max_w),
                                                            );
                                                            if resp.clicked() || resp.has_focus() || resp.gained_focus() {
                                                                card_inner_btn_clicked = true;
                                                            }
                                                            let enter = resp.lost_focus()
                                                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                                            let save_btn = ui.button(tr(
                                                                app,
                                                                "editBook.save",
                                                                "Save",
                                                            ));
                                                            if save_btn.clicked() {
                                                                card_inner_btn_clicked = true;
                                                            }
                                                            if save_btn.clicked() || enter {
                                                                let val = app.flashcards.inline_translation_draft.trim().to_string();
                                                                if !val.is_empty() {
                                                                    if let Some(t) = app
                                                                        .data
                                                                        .profile_mut()
                                                                        .vocab
                                                                        .get_mut(&current_key)
                                                                    {
                                                                        t.translation = val;
                                                                        t.translation_source.clear();
                                                                        t.translation_language.clear();
                                                                        t.translation_auto_rejected = false;
                                                                        t.updated_at = now_iso();
                                                                    }
                                                                    app.flashcards.inline_translation_draft.clear();
                                                                    app.save();
                                                                    app.set_status("Translation saved.");
                                                                }
                                                            }
                                                        });
                                                    });
                                                } else {
                                            let word_w = ui
                                                .painter()
                                                .layout_no_wrap(
                                                    front.clone(),
                                                    crate::app::heading_font(
                                                        34.0,
                                                        &app.data.prefs.theme,
                                                    ),
                                                    tokens.ink,
                                                )
                                                .size()
                                                .x;
                                            let row_w = word_w + ui.spacing().item_spacing.x + 34.0;
                                            let avail_front = ui.available_width();
                                            let show_front = |ui: &mut egui::Ui,
                                                              card_inner_btn_clicked: &mut bool,
                                                              speak_request: &mut Option<(String, String)>| {
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(front.clone())
                                                            .size(if row_w > avail_front { 26.0 } else { 34.0 })
                                                            .strong()
                                                            .font(crate::app::heading_font(
                                                                if row_w > avail_front { 26.0 } else { 34.0 },
                                                                &app.data.prefs.theme,
                                                            ))
                                                            .color(tokens.ink),
                                                    )
                                                    .wrap(),
                                                );
                                                let speak_tip =
                                                    tr(app, "reader.phraseSpeak", "Speak");
                                                if !reverse {
                                                    if speaker_circle_button(
                                                        ui,
                                                        &tokens,
                                                        &speak_tip,
                                                    )
                                                    .clicked()
                                                    {
                                                        *card_inner_btn_clicked = true;
                                                        *speak_request = Some((
                                                            display_headword.clone(),
                                                            iso_lang.clone(),
                                                        ));
                                                    }
                                                }
                                            };
                                            if row_w > avail_front {
                                                ui.horizontal_wrapped(|ui| {
                                                    show_front(ui, &mut card_inner_btn_clicked, &mut speak_request);
                                                });
                                            } else {
                                                let lead = ((avail_front - row_w) / 2.0).max(0.0);
                                                ui.add_space(lead);
                                                show_front(ui, &mut card_inner_btn_clicked, &mut speak_request);
                                            }
                                        }
                                    });

                                    // Context (unified primary_context), masked when reversed,
                                    // with its own small circular speaker button.
                                    if !context_text.is_empty() {
                                        let shown = if reverse {
                                            mask_headword(&context_text, &word, &entry.article)
                                        } else {
                                            context_text.clone()
                                        };
                                        ui.add_space(6.0);
                                        ui.horizontal_wrapped(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(format!(
                                                        "„{}”",
                                                        truncate_chars(&shown, 160)
                                                    ))
                                                    .italics()
                                                    .color(tokens.muted),
                                                )
                                                .wrap(),
                                            );
                                            let read_sentence_tip = tr(
                                                app,
                                                "flashcards.readSentence",
                                                "Read sentence",
                                            );
                                            if !reverse {
                                                if speaker_circle_button(
                                                    ui,
                                                    &tokens,
                                                    &read_sentence_tip,
                                                )
                                                .clicked()
                                                {
                                                    card_inner_btn_clicked = true;
                                                    speak_request = Some((
                                                        context_text.clone(),
                                                        iso_lang.clone(),
                                                    ));
                                                }
                                            }
                                        });
                                    }

                                    // Word image or "Add image [I]" button.
                                    if entry.image_url.is_empty() {
                                        ui.add_space(8.0);
                                        let add_label = tr(app, "vocab.addImage", "Add image");
                                        if action_btn_with_icon_kbd(
                                            ui,
                                            &tokens,
                                            Some(crate::svg_assets::UiIcon::Image),
                                            &add_label,
                                            if compact_fc { None } else { Some("I") },
                                            false,
                                            !app.flashcards.image_picker_loading
                                                && !app.flashcards.image_picker_open,
                                            120.0,
                                        )
                                        .clicked()
                                        {
                                            card_inner_btn_clicked = true;
                                            add_image_clicked = true;
                                        }
                                    } else {
                                        ui.add_space(8.0);
                                        if let Some(response) = show_word_image_sized(
                                            ui,
                                            &entry.image_url,
                                            320.0,
                                            480.0,
                                            egui::Sense::hover(),
                                        ) {
                                            let remove_rect = egui::Rect::from_min_size(
                                                egui::pos2(
                                                    response.rect.max.x - 26.0,
                                                    response.rect.min.y + 2.0,
                                                ),
                                                egui::vec2(24.0, 24.0),
                                            );
                                            if ui
                                                .put(
                                                    remove_rect,
                                                    egui::Button::new("×").small(),
                                                )
                                                .on_hover_text(tr(
                                                    app,
                                                    "reader.removeImage",
                                                    "Remove image",
                                                ))
                                                .clicked()
                                            {
                                                card_inner_btn_clicked = true;
                                                remove_image_clicked = true;
                                            }
                                        }
                                    }

                                    if revealed {
                                        ui.add_space(10.0);
                                        if reverse {
                                            let word_w = ui
                                                .painter()
                                                .layout_no_wrap(
                                                    display_headword.clone(),
                                                    crate::app::heading_font(
                                                        22.0,
                                                        &app.data.prefs.theme,
                                                    ),
                                                    tokens.ink,
                                                )
                                                .size()
                                                .x;
                                            let back_row_w =
                                                word_w + ui.spacing().item_spacing.x + 34.0;
                                            let avail_back = ui.available_width();
                                            ui.horizontal_wrapped(|ui| {
                                                if back_row_w < avail_back {
                                                    let lead = ((avail_back - back_row_w) / 2.0).max(0.0);
                                                    ui.add_space(lead);
                                                }
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(display_headword.clone())
                                                            .size(22.0)
                                                            .strong()
                                                            .font(crate::app::heading_font(
                                                                22.0,
                                                                &app.data.prefs.theme,
                                                            ))
                                                            .color(tokens.ink),
                                                    )
                                                    .wrap(),
                                                );
                                                let speak_tip =
                                                    tr(app, "reader.phraseSpeak", "Speak");
                                                if speaker_circle_button(ui, &tokens, &speak_tip)
                                                    .clicked()
                                                {
                                                    card_inner_btn_clicked = true;
                                                    speak_request = Some((
                                                        display_headword.clone(),
                                                        iso_lang.clone(),
                                                    ));
                                                }
                                            });
                                            if !context_text.is_empty() {
                                                ui.add_space(4.0);
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(format!(
                                                                "„{}”",
                                                                truncate_chars(&context_text, 160)
                                                            ))
                                                            .italics()
                                                            .color(tokens.ink),
                                                        )
                                                        .wrap(),
                                                    );
                                                    let read_sentence_tip = tr(
                                                        app,
                                                        "flashcards.readSentence",
                                                        "Read sentence",
                                                    );
                                                    if speaker_circle_button(
                                                        ui,
                                                        &tokens,
                                                        &read_sentence_tip,
                                                    )
                                                    .clicked()
                                                    {
                                                        card_inner_btn_clicked = true;
                                                        speak_request = Some((
                                                            context_text.clone(),
                                                            iso_lang.clone(),
                                                        ));
                                                    }
                                                });
                                            }
                                        } else if !back_main.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(back_main.clone())
                                                        .size(20.0)
                                                        .strong()
                                                        .font(crate::app::heading_font(
                                                            20.0,
                                                            &app.data.prefs.theme,
                                                        ))
                                                        .color(tokens.ink),
                                                )
                                                .wrap(),
                                            );
                                        } else {
                                            if app.flashcards.inline_translation_key.as_deref()
                                                != Some(current_key.as_str())
                                            {
                                                app.flashcards.inline_translation_key =
                                                    Some(current_key.clone());
                                                app.flashcards.inline_translation_draft.clear();
                                            }
                                            let tx_hint = tr(
                                                app,
                                                "vocab.addTranslationPlaceholder",
                                                "Add translation…",
                                            );
                                            ui.horizontal_wrapped(|ui| {
                                                let edit_w =
                                                    (ui.available_width() - 78.0).clamp(110.0, 220.0);
                                                let resp = ui.add(
                                                    egui::TextEdit::singleline(
                                                        &mut app.flashcards.inline_translation_draft,
                                                    )
                                                    .id(egui::Id::unique("fc-back-inline-tx"))
                                                    .desired_width(edit_w)
                                                    .hint_text(tx_hint),
                                                );
                                                if resp.clicked() || resp.has_focus() || resp.gained_focus() {
                                                    card_inner_btn_clicked = true;
                                                }
                                                let enter = resp.lost_focus()
                                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                                let save_btn =
                                                    ui.button(tr(app, "editBook.save", "Save"));
                                                if save_btn.clicked() {
                                                    card_inner_btn_clicked = true;
                                                }
                                                if save_btn.clicked() || enter {
                                                    let t = app
                                                        .flashcards
                                                        .inline_translation_draft
                                                        .trim()
                                                        .to_string();
                                                    if !t.is_empty() {
                                                        inline_tx_save = Some(t);
                                                    }
                                                }
                                            });
                                        }
                                        if !entry.note.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(format!(
                                                        "Note: {}",
                                                        entry.note
                                                    ))
                                                    .color(tokens.muted),
                                                )
                                                .wrap(),
                                            );
                                        }
                                    }
                                });
                            });
                        let card_h = frame_resp.response.rect.height();
                        let (base_card_rect, _) = ui.allocate_exact_size(
                            egui::vec2(col_w, card_h),
                            egui::Sense::hover(),
                        );
                        (frame_resp.response, base_card_rect)
                    });
                    // Paint 2 offset stacked card outlines behind the main card.
                    let card_rect = card_resp.inner.0.rect;
                    let base_card_rect = card_resp.inner.1;
                    app.flashcards.last_card_rect = Some(base_card_rect);
                    if raw_drag_dx.abs() > 28.0 {
                        let (label, pill_color, align, pos) = if swipe_grade_active {
                            if raw_drag_dx > 0.0 {
                                (
                                    tr(app, "flashcards.swipeGood", "✓ Good (4)"),
                                    tokens.green,
                                    egui::Align2::LEFT_TOP,
                                    egui::pos2(card_rect.min.x + 12.0, card_rect.min.y + 10.0),
                                )
                            } else {
                                (
                                    tr(app, "flashcards.swipeAgain", "✗ Again (1)"),
                                    tokens.red,
                                    egui::Align2::RIGHT_TOP,
                                    egui::pos2(card_rect.max.x - 12.0, card_rect.min.y + 10.0),
                                )
                            }
                        } else if raw_drag_dx < 0.0 {
                            (
                                format!("{} ›", tr(app, "vocab.reviewNext", "Next")),
                                if can_next { tokens.accent } else { tokens.muted },
                                egui::Align2::RIGHT_TOP,
                                egui::pos2(card_rect.max.x - 10.0, card_rect.min.y + 8.0),
                            )
                        } else {
                            (
                                format!("‹ {}", tr(app, "vocab.reviewPrev", "Previous")),
                                if can_prev { tokens.accent } else { tokens.muted },
                                egui::Align2::LEFT_TOP,
                                egui::pos2(card_rect.min.x + 10.0, card_rect.min.y + 8.0),
                            )
                        };
                        ui.painter().text(
                            pos,
                            align,
                            &label,
                            egui::FontId::proportional(if swipe_grade_active { 14.0 } else { 12.0 }),
                            pill_color,
                        );
                    }
                    let visible_card_rect = base_card_rect.intersect(ui.clip_rect());
                    if !overlay_or_transition_blocked {
                        let ptr_release_dx = if allow_desktop_ptr_swipe {
                            let release_pair = ui.ctx().input(|i| {
                                if i.pointer.primary_released() {
                                    i.pointer.press_origin().zip(i.pointer.latest_pos())
                                } else {
                                    None
                                }
                            });
                            release_pair.and_then(|(orig, cur)| {
                                if visible_card_rect.contains(orig)
                                    && ui.ctx().layer_id_at(orig) == Some(ui.layer_id())
                                {
                                    let dx = cur.x - orig.x;
                                    let dy = cur.y - orig.y;
                                    if dy.abs() <= 90.0 && dx.abs() > 72.0 && dx.abs() > dy.abs() * 1.25 {
                                        return Some(dx);
                                    }
                                }
                                None
                            })
                        } else {
                            None
                        };
                        if let Some(dir) = app.gestures.horizontal_swipe_dir(
                            base_card_rect.expand2(egui::vec2(20.0, 20.0)),
                            44.0,
                            1.15,
                            150.0,
                        ) {
                            app.gestures.take_completed();
                            app.gestures.suppress_clicks(0.35);
                            if swipe_grade_active {
                                // `dir > 0` = swiped left (negative dx) => Again (1); `dir < 0` = swiped right => Good (4).
                                pending_grade = Some(if dir > 0 { 1 } else { 4 });
                                app.flashcards.last_card_dir = if dir > 0 { 1 } else { -1 };
                            } else if dir > 0 && can_next {
                                next_clicked = true;
                                app.flashcards.last_card_dir = 1;
                            } else if dir < 0 && can_prev {
                                prev_clicked = true;
                                app.flashcards.last_card_dir = -1;
                            }
                            ui.ctx().request_repaint();
                        } else if let Some(dx) = ptr_release_dx {
                            app.gestures.suppress_clicks(0.25);
                            if swipe_grade_active {
                                pending_grade = Some(if dx > 0.0 { 4 } else { 1 });
                                app.flashcards.last_card_dir = if dx > 0.0 { -1 } else { 1 };
                            } else if dx < 0.0 && can_next {
                                next_clicked = true;
                                app.flashcards.last_card_dir = 1;
                            } else if dx > 0.0 && can_prev {
                                prev_clicked = true;
                                app.flashcards.last_card_dir = -1;
                            }
                            ui.ctx().request_repaint();
                        }
                    }
                    let swipe_or_drag_completed = app
                        .gestures
                        .completed()
                        .is_some_and(|c| c.max_travel > 14.0);
                    let tap_event = ui.input(|i| {
                        if i.pointer.primary_clicked() {
                            Some((i.pointer.interact_pos(), i.pointer.press_origin()))
                        } else {
                            None
                        }
                    });
                    let tapped_card = tap_event.is_some_and(|(pos_opt, orig_opt)| {
                        pos_opt.is_some_and(|pos| {
                            visible_card_rect.contains(pos)
                                && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
                        }) && orig_opt.is_none_or(|orig| visible_card_rect.contains(orig))
                    });
                    if !revealed
                        && !reverse_missing_tx
                        && !overlay_or_transition_blocked
                        && !card_inner_btn_clicked
                        && !app.gestures.clicks_suppressed()
                        && !swipe_or_drag_completed
                        && !egui::Popup::is_any_open(ui.ctx())
                        && tapped_card
                    {
                        toggle_clicked = true;
                    }
                    if let Some(new_tx) = inline_tx_save {
                        if let Some(target) = app
                            .data
                            .profile_mut()
                            .vocab
                            .get_mut(&current_key)
                        {
                            target.translation = new_tx;
                            target.translation_source.clear();
                            target.translation_language.clear();
                            target.translation_auto_rejected = false;
                            target.updated_at = now_iso();
                        }
                        app.flashcards.inline_translation_draft.clear();
                        app.save();
                    }
                    ui.painter().set(
                        stack_slot_1,
                        egui::epaint::RectShape::new(
                            card_rect.translate(egui::vec2(6.0, 6.0)),
                            egui::CornerRadius::same(10),
                            tokens.panel,
                            crate::app::glass_card_stroke(&tokens),
                            egui::StrokeKind::Inside,
                        ),
                    );
                    ui.painter().set(
                        stack_slot_2,
                        egui::epaint::RectShape::new(
                            card_rect.translate(egui::vec2(12.0, 12.0)),
                            egui::CornerRadius::same(10),
                            tokens.panel.gamma_multiply(0.65),
                            egui::Stroke::new(1.0, tokens.line.gamma_multiply(0.7)),
                            egui::StrokeKind::Inside,
                        ),
                    );
                    ui.add_space(18.0);

                    // --- Controls row with inline keycap chips inside buttons ---
                    let prev_label = tr(app, "vocab.reviewPrev", "Previous");
                    let next_label = tr(app, "vocab.reviewNext", "Next");
                    let dict_tip = tr(app, "vocab.openDictionary", "Open dictionary");
                    let ai_disabled_tip = tr(
                        app,
                        "graphs.aiExplainNotConfigured",
                        "AI is not configured. Add your API settings first.",
                    );
                    let toggle_label = if app.flashcards.revealed {
                        app.t("vocab.reviewHide")
                    } else {
                        app.t("vocab.reviewShow")
                    };
                    let ai_configured = app.data.prefs.ai_explanations_configured();
                    let ai_loading_now = flashcard_ai_state()
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .loading;
                    let ai_label = tr(app, "reader.aiExplain", "Explain with AI");
                    let mut ai_disabled_tapped = false;
                    let ai_tap_blocked = overlay_or_transition_blocked
                        || app.gestures.clicks_suppressed();
                    let toggle_icon = if app.flashcards.revealed {
                        crate::svg_assets::UiIcon::EyeOff
                    } else {
                        crate::svg_assets::UiIcon::Eye
                    };
                    if compact_fc {
                        let half = ((ui.available_width() - 18.0) / 2.0).max(90.0);
                        let dict_short = tr(app, "settings.wordPanelItems.dictionary", "Dictionary");
                        let video_short = tr(app, "settings.wordPanelItems.youglish", "YouGlish");
                        ui.horizontal_wrapped(|ui| {
                            if action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(crate::svg_assets::UiIcon::Book),
                                &dict_short,
                                None,
                                false,
                                true,
                                half,
                            )
                            .clicked()
                            {
                                dict_clicked = true;
                            }
                            if action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(crate::svg_assets::UiIcon::Video),
                                &video_short,
                                None,
                                false,
                                true,
                                half,
                            )
                            .clicked()
                            {
                                youglish_clicked = true;
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            let ai_resp = action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(crate::svg_assets::UiIcon::Sparkles),
                                &ai_label,
                                None,
                                false,
                                ai_configured && !ai_loading_now,
                                half,
                            );
                            if !ai_configured {
                                let ai_rect = ai_resp.rect;
                                ai_resp.on_disabled_hover_text(&ai_disabled_tip);
                                if crate::views::graphs::disabled_button_tapped(
                                    ui,
                                    ai_tap_blocked,
                                    ai_rect,
                                ) {
                                    ai_disabled_tapped = true;
                                }
                            } else if ai_resp.clicked() {
                                ai_explain_clicked = true;
                            }
                            if action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(toggle_icon),
                                &toggle_label,
                                None,
                                true,
                                true,
                                half,
                            )
                            .clicked()
                            {
                                toggle_clicked = true;
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            if action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(crate::svg_assets::UiIcon::ChevronLeft),
                                &prev_label,
                                None,
                                false,
                                can_prev,
                                half,
                            )
                            .clicked()
                            {
                                prev_clicked = true;
                                app.flashcards.last_card_dir = -1;
                            }
                            if action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(crate::svg_assets::UiIcon::ChevronRight),
                                &next_label,
                                None,
                                false,
                                can_next,
                                half,
                            )
                            .clicked()
                            {
                                next_clicked = true;
                                app.flashcards.last_card_dir = 1;
                            }
                        });
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(crate::svg_assets::UiIcon::Book),
                                "",
                                Some("M"),
                                false,
                                true,
                                56.0,
                            )
                            .on_hover_text(&dict_tip)
                            .clicked()
                            {
                                dict_clicked = true;
                            }
                            if action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(crate::svg_assets::UiIcon::Video),
                                "",
                                Some("Y"),
                                false,
                                true,
                                56.0,
                            )
                            .on_hover_text("YouGlish")
                            .clicked()
                            {
                                youglish_clicked = true;
                            }
                            let ai_resp = action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(crate::svg_assets::UiIcon::Sparkles),
                                &ai_label,
                                Some("Ctrl+E"),
                                false,
                                ai_configured && !ai_loading_now,
                                120.0,
                            );
                            if !ai_configured {
                                let ai_rect = ai_resp.rect;
                                ai_resp.on_disabled_hover_text(&ai_disabled_tip);
                                if crate::views::graphs::disabled_button_tapped(
                                    ui,
                                    ai_tap_blocked,
                                    ai_rect,
                                ) {
                                    ai_disabled_tapped = true;
                                }
                            } else if ai_resp.clicked() {
                                ai_explain_clicked = true;
                            }
                            if action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(toggle_icon),
                                &toggle_label,
                                Some("Enter"),
                                true,
                                true,
                                100.0,
                            )
                            .clicked()
                            {
                                toggle_clicked = true;
                            }
                            if action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(crate::svg_assets::UiIcon::ChevronLeft),
                                &prev_label,
                                Some("←"),
                                false,
                                can_prev,
                                100.0,
                            )
                            .clicked()
                            {
                                prev_clicked = true;
                                app.flashcards.last_card_dir = -1;
                            }
                            if action_btn_with_icon_kbd(
                                ui,
                                &tokens,
                                Some(crate::svg_assets::UiIcon::ChevronRight),
                                &next_label,
                                Some("→"),
                                false,
                                can_next,
                                80.0,
                            )
                            .clicked()
                            {
                                next_clicked = true;
                                app.flashcards.last_card_dir = 1;
                            }
                        });
                    }
                    if ai_disabled_tapped {
                        app.set_status(ai_disabled_tip);
                    }
                    if dict_clicked {
                        if app.data.prefs.offline_translator
                            && app.data.prefs.argos_as_dict
                            && matches!(
                                app.data.prefs.translation_provider.as_str(),
                                "offline" | "argos"
                            )
                        {
                            app.open_quick_translator(Some(word.clone()));
                        } else {
                            let tpl = if app.data.prefs.dictionary_url.is_empty() {
                                crate::model::default_dictionary_url(&iso_lang).to_string()
                            } else {
                                app.data.prefs.dictionary_url.clone()
                            };
                            crate::views::reader::open_url(
                                &tpl.replace("{{word}}", &percent_encode(&word)),
                            );
                        }
                    }
                    if youglish_clicked {
                        crate::views::reader::open_url(&format!(
                            "https://youglish.com/pronounce/{}/{}",
                            percent_encode(&word),
                            youglish_lang_name(&iso_lang)
                        ));
                    }

                    // --- AI explanation reply (below the controls) ---
                    {
                        let snapshot = {
                            let state = flashcard_ai_state()
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            if state.for_key.as_deref() == Some(current_key.as_str())
                                && state.for_lang.as_deref() == Some(lang.as_str())
                            {
                                Some((state.loading, state.error.clone(), state.text.clone()))
                            } else {
                                None
                            }
                        };
                        if let Some((loading, error, text)) = snapshot {
                            let asking_lbl = tr(app, "reader.aiAsking", "Asking AI…");
                            let cancel_lbl = tr(app, "dialog.cancel", "Cancel");
                            let regen_lbl = tr(app, "reader.aiRegenerate", "Regenerate");
                            let reject_lbl = tr(app, "reader.aiDismiss", "Dismiss");
                            let mut cancel_fc_ai = false;
                            let mut reject_fc_ai = false;
                            if loading {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(&asking_lbl);
                                    if ui.small_button(&cancel_lbl).clicked() {
                                        cancel_fc_ai = true;
                                    }
                                });
                            }
                            if let Some(text_ref) = &text {
                                ui.add_space(4.0);
                                crate::views::reader::render_simple_markdown(ui, text_ref, &tokens);
                                if !loading {
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(&regen_lbl)
                                                        .small()
                                                        .color(tokens.ink),
                                                )
                                                .fill(crate::app::glass_control_fill(
                                                    &tokens, false, false,
                                                ))
                                                .stroke(crate::app::glass_control_stroke(
                                                    &tokens, false, false,
                                                ))
                                                .corner_radius(egui::CornerRadius::same(6))
                                                .min_size(egui::vec2(
                                                    0.0,
                                                    if compact_fc { 32.0 } else { 26.0 },
                                                )),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text("Ctrl+E")
                                            .clicked()
                                        {
                                            ai_explain_clicked = true;
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new(&reject_lbl)
                                                        .small()
                                                        .color(tokens.red),
                                                )
                                                .fill(tokens.red.gamma_multiply(0.12))
                                                .stroke(egui::Stroke::new(
                                                    1.0,
                                                    tokens.red.gamma_multiply(0.55),
                                                ))
                                                .corner_radius(egui::CornerRadius::same(6))
                                                .min_size(egui::vec2(
                                                    0.0,
                                                    if compact_fc { 32.0 } else { 26.0 },
                                                )),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            reject_fc_ai = true;
                                        }
                                    });
                                }
                            } else if !loading {
                                if let Some(error) = error {
                                    ui.label(
                                        egui::RichText::new(error).small().color(tokens.muted),
                                    );
                                }
                            }
                            if cancel_fc_ai {
                                let mut state = flashcard_ai_state()
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                state.receiver = None;
                                state.loading = false;
                                let msg = tr(app, "reader.aiCancelled", "AI explanation cancelled.");
                                app.set_status(msg);
                            } else if reject_fc_ai {
                                let dismissed = {
                                    let mut state = flashcard_ai_state()
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                                    state.receiver = None;
                                    state.loading = false;
                                    state.error = None;
                                    state.text.take()
                                };
                                app.flashcards.ai_note_choice = None;
                                if let Some(d_text) = dismissed.as_deref() {
                                    app.dismiss_ai_explanation_from_note(&lang, &current_key, d_text);
                                }
                                let msg = tr(app, "reader.aiRejected", "AI explanation dismissed.");
                                app.set_status(msg);
                            }
                        }
                    }

                    // Thumb ×: clear the stored image (production
                    // `removeWordImage` deletes `imageUrl`).
                    if remove_image_clicked {
                        let mut removed = false;
                        if let Some(target) = app
                            .data
                            .profiles
                            .get_mut(&lang)
                            .and_then(|profile| profile.vocab.get_mut(&current_key))
                        {
                            if !target.image_url.is_empty() {
                                target.image_url.clear();
                                target.updated_at = now_iso();
                                removed = true;
                            }
                        }
                        if removed {
                            app.save();
                            app.set_status(format!("Image removed for {word}."));
                        }
                    }

                    // "Add image": open the picker window and search
                    // Wikipedia for up to 3 thumbnails on a worker thread
                    // (production `renderImageSearch`; the picked tile's
                    // URL is stored like `setWordImage`).
                    if add_image_clicked
                        && !app.flashcards.image_picker_loading
                        && !app.flashcards.image_picker_open
                    {
                        app.flashcards.image_picker_error = false;
                        app.flashcards.image_picker_candidates.clear();
                        app.flashcards.image_picker_key = Some(current_key.clone());
                        app.flashcards.image_picker_lang = Some(lang.clone());
                        app.flashcards.image_picker_word = word.clone();
                        app.flashcards.image_picker_open = true;
                        if app.data.prefs.online_auto_allowed() {
                            let (tx, rx) = mpsc::channel();
                            app.flashcards.image_picker_receiver = Some(rx);
                            app.flashcards.image_picker_loading = true;
                            let pick_word = word.clone();
                            let pick_lang = iso_lang.clone();
                            std::thread::spawn(move || {
                                let _ = tx.send(fetch_wikipedia_image_candidates(
                                    &pick_word,
                                    &pick_lang,
                                ));
                            });
                            ui.ctx().request_repaint_after_secs(0.25);
                        } else {
                            app.flashcards.image_picker_receiver = None;
                            app.flashcards.image_picker_loading = false;
                            app.set_status(
                                "Offline-only mode: Wikipedia image search is disabled. You can still upload a local image.",
                            );
                        }
                    }

                    // "Explain with AI" (production `review-ai.ts`):
                    // same request pattern as the reader word panel,
                    // with the production explainer's system/user prompt
                    // (`src-tauri/src/ai_explainer.rs`) ported verbatim.
                    // Hard gate (production review-ai.ts): configured
                    // check + not already loading, so Ctrl+E can never
                    // fire a request while disabled/loading.
                    let ai_busy = flashcard_ai_state()
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .loading;
                    if ai_explain_clicked
                        && app.data.prefs.ai_explanations_configured()
                        && !ai_busy
                    {
                        let endpoint = app.data.prefs.ai_endpoint.clone();
                        let model = {
                            let model = app.data.prefs.ai_model.clone();
                            if model.trim().is_empty() {
                                "gpt-4o-mini".to_string()
                            } else {
                                model
                            }
                        };
                        let api_key = app.data.prefs.ai_api_key.clone();
                        let effort = app.data.prefs.ai_explanation_effort.clone();
                        let to_lang = app.data.prefs.locale.clone();
                        let _from_lang = lang.clone();
                        let context = if !context_text.is_empty() {
                            context_text.clone()
                        } else {
                            word.clone()
                        };
                        let (system, prompt) = crate::model::build_ai_explanation_prompts(
                            &app.data.prefs,
                            &word,
                            &context,
                            &iso_lang,
                            &to_lang,
                        );
                        let (tx, rx) = mpsc::channel();
                        {
                            let mut state = flashcard_ai_state()
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            state.receiver = Some(rx);
                            state.loading = true;
                            state.text = None;
                            state.error = None;
                            state.for_key = Some(current_key.clone());
                            state.for_lang = Some(lang.clone());
                        }
                        std::thread::spawn(move || {
                            crate::app::ai_explain_worker(
                                &endpoint,
                                &model,
                                &api_key,
                                &effort,
                                &system,
                                &prompt,
                                &tx,
                            );
                        });
                        ui.ctx().request_repaint_after_secs(0.5);
                    }

                    let queue_idx = queue.iter().position(|k| k == &current_key).unwrap_or(0);
                    if prev_clicked && queue_idx > 0 {
                        app.flashcards.current_key = Some(queue[queue_idx - 1].clone());
                        app.flashcards.revealed = false;
                        app.flashcards.ai_note_choice = None;
                    }
                    if next_clicked && queue_idx + 1 < queue.len() {
                        app.flashcards.current_key = Some(queue[queue_idx + 1].clone());
                        app.flashcards.revealed = false;
                        app.flashcards.ai_note_choice = None;
                    }
                    if toggle_clicked {
                        app.flashcards.revealed = !app.flashcards.revealed;
                        if !app.flashcards.revealed {
                            // Hiding again simply returns to the front side; any digit
                            // grade collected this frame is discarded with the reveal.
                            pending_grade = None;
                        }
                    }
                    if shuffle_clicked {
                        app.flashcards.order = shuffled(queue);
                        app.flashcards.current_key = app.flashcards.order.first().cloned();
                        app.flashcards.revealed = false;
                        app.flashcards.ai_note_choice = None;
                    }

                    // --- Grades (production 1–5 with legend labels, shown when revealed) --
                    if app.flashcards.revealed {
                        if swipe_grade_active {
                            ui.add_space(4.0);
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    egui::RichText::new("← Again (1)   |   Good (4) →")
                                        .small()
                                        .color(tokens.muted),
                                );
                            });
                        }
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(app.t("sm2.prompt"))
                                .font(crate::app::semibold_font(13.0, &app.data.prefs.theme))
                                .color(tokens.muted),
                        );
                        ui.add_space(4.0);
                        let gap = ui.spacing().item_spacing.x;
                        let avail = ui.available_width();
                        // (fill, text color) per production grade tint.
                        let grades: [(egui::Color32, egui::Color32); 5] = [
                            (tokens.red.gamma_multiply(0.22), tokens.red),
                            (tokens.red.gamma_multiply(0.22), tokens.red),
                            (tokens.amber.gamma_multiply(0.22), tokens.amber),
                            (tokens.green.gamma_multiply(0.20), tokens.green),
                            (tokens.green.gamma_multiply(0.20), tokens.green),
                        ];
                        let grade_legends: Vec<String> = (1..=5)
                            .map(|q| grade_label_text(&app.t(&format!("sm2.grade{q}"))))
                            .collect();
                        let theme_name = app.data.prefs.theme.clone();
                        let render_grade_cell = |col: &mut egui::Ui,
                                                 idx: usize,
                                                 btn_w: f32,
                                                 pending_grade: &mut Option<i32>,
                                                 last_card_dir: &mut i32| {
                            let quality = (idx + 1) as i32;
                            let (fill, fg) = grades[idx];
                            let legend = &grade_legends[idx];
                            col.vertical_centered(|col| {
                                if col
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(quality.to_string())
                                                .size(16.0)
                                                .strong()
                                                .font(crate::app::heading_font(16.0, &theme_name))
                                                .color(fg),
                                        )
                                        .min_size(egui::vec2(btn_w, 40.0))
                                        .fill(fill)
                                        .stroke(egui::Stroke::new(1.0, fg.gamma_multiply(0.55))),
                                    )
                                    .clicked()
                                {
                                    *pending_grade = Some(quality);
                                    *last_card_dir = 1;
                                }
                                col.add_space(2.0);
                                col.add(
                                    egui::Label::new(
                                        egui::RichText::new(format!("{quality} {legend}"))
                                            .small()
                                            .color(tokens.muted),
                                    )
                                    .wrap(),
                                );
                            });
                        };
                        if avail < 420.0 {
                            let btn_w3 = ((avail - gap * 2.0) / 3.0).max(52.0);
                            ui.columns(3, |cols| {
                                for (i, col) in cols.iter_mut().enumerate() {
                                    render_grade_cell(
                                        col,
                                        i,
                                        btn_w3,
                                        &mut pending_grade,
                                        &mut app.flashcards.last_card_dir,
                                    );
                                }
                            });
                            ui.add_space(6.0);
                            let btn_w2 = ((avail - gap) / 2.0).max(64.0);
                            ui.columns(2, |cols| {
                                for (i, col) in cols.iter_mut().enumerate() {
                                    render_grade_cell(
                                        col,
                                        i + 3,
                                        btn_w2,
                                        &mut pending_grade,
                                        &mut app.flashcards.last_card_dir,
                                    );
                                }
                            });
                        } else {
                            let btn_w = ((avail - gap * 4.0) / 5.0).max(44.0);
                            ui.columns(5, |cols| {
                                for (i, col) in cols.iter_mut().enumerate() {
                                    render_grade_cell(
                                        col,
                                        i,
                                        btn_w,
                                        &mut pending_grade,
                                        &mut app.flashcards.last_card_dir,
                                    );
                                }
                            });
                        }
                    }

                    // Footer line under the grades: position · next review · algorithm.
                    ui.add_space(6.0);
                    let algorithm = app.data.prefs.srs_algorithm.as_str();
                    let algo_meta = if algorithm == "fsrs" {
                        format!(
                            "FSRS · S {:.2} · D {:.2}",
                            entry.stability, entry.difficulty
                        )
                    } else {
                        format!("SM-2 · EF {:.2}", entry.efactor)
                    };
                    ui.label(
                        egui::RichText::new(format!(
                            "{position} / {} · next review: {} · {}",
                            queue.len(),
                            next_display,
                            algo_meta
                        ))
                        .small()
                        .color(tokens.muted),
                    );
                });
            },
        );
    });

    // Apply a grade: schedule, record the review day, persist, advance.
    if let Some(quality) = pending_grade {
        let algorithm = app.data.prefs.srs_algorithm.clone();
        let key = current_key.clone();
        let mut next_date = String::new();
        let mut found = false;
        {
            let profile = app.data.profile_mut();
            if let Some(target) = profile.vocab.get_mut(&key) {
                let prev_next_date = target.next_date.clone();
                srs::apply_review_with_status(target, quality, &algorithm);
                if app.flashcards.practice_ahead
                    && !prev_next_date.is_empty()
                    && (target.next_date.is_empty() || target.next_date < prev_next_date)
                {
                    target.next_date = prev_next_date;
                }
                target.updated_at = now_iso();
                next_date = target.next_date.clone();
                found = true;
            }
            if found {
                srs::record_review_day(profile);
            }
        }
        if found {
            app.flashcards.session_reviewed += 1;
            if quality >= 4 {
                app.flashcards.session_remembered += 1;
            }
            app.flashcards.order.retain(|k| k != &key);
            if app.flashcards.order.is_empty() {
                app.flashcards.session_completed = true;
                app.flashcards.practice_ahead = false;
                app.flashcards.session_id = app.flashcards.session_id.wrapping_add(1);
            }
            app.flashcards.current_key = None;
            app.flashcards.revealed = false;
            app.flashcards.ai_note_choice = None;
            app.save();
            if app.data.prefs.status_sounds_enabled {
                crate::tts::play_review_grade_sound(quality);
            }
            let recorded = app.t("sm2.inTextRecorded");
            let next_due = app.t("sm2.nextDue").replace("{date}", &next_date);
            app.set_status(format!("{recorded} {word} — {next_due}"));
        }
    }

    // Review chart + upcoming reviews (production review-chart.ts).
    review_chart_section(app, ui, &tokens, queue);

    // Speaker button: same desktop TTS thread pattern as vocab.rs.
    if let Some((word, speak_lang)) = speak_request {
        #[cfg(not(target_os = "android"))]
        {
            let tts_cfg = crate::tts::TtsConfig::from_prefs(&app.data.prefs);
            crate::tts::speak_word_with_config(word, speak_lang, tts_cfg);
        }
        #[cfg(target_os = "android")]
        {
            if let Err(e) = crate::tts::speak_android(&word, &speak_lang, &app.data.prefs.tts_rate)
            {
                app.set_status(format!("Text-to-speech failed: {e}"));
            }
        }
    }

    // Image picker window (rendered last so an "Add image" click this
    // frame opens it immediately): picking a tile stores its thumbnail
    // URL into the snapshotted entry, like production `setWordImage`.
    if app.flashcards.image_picker_open {
        let title = tr(app, "vocab.addImage", "Add image");
        let cancel_label = tr(app, "editBook.cancel", "Cancel");
        let upload_label = tr(app, "vocab.uploadOwnImage", "Upload own image");
        let loading = app.flashcards.image_picker_loading;
        let error = app.flashcards.image_picker_error;
        let candidates = app.flashcards.image_picker_candidates.clone();
        let pick_key = app.flashcards.image_picker_key.clone();
        let pick_lang = app.flashcards.image_picker_lang.clone();
        let apply_word_image = |app: &mut WordHunterApp, url: String| {
            clear_flashcard_image_picker(app);
            let mut applied: Option<String> = None;
            if let (Some(key), Some(pick_lang)) = (&pick_key, &pick_lang) {
                if let Some(entry) = app
                    .data
                    .profiles
                    .get_mut(pick_lang)
                    .and_then(|profile| profile.vocab.get_mut(key))
                {
                    entry.image_url = url;
                    entry.updated_at = now_iso();
                    applied = Some(if entry.word.is_empty() {
                        key.clone()
                    } else {
                        entry.word.clone()
                    });
                }
            }
            if let Some(word_display) = applied {
                app.save();
                app.set_status(format!("Image added for {word_display}."));
            }
        };
        #[cfg(target_os = "android")]
        {
            if let Some(rx) = app.flashcards.image_upload_rx.take() {
                match rx.try_recv() {
                    Ok(Ok(url)) => apply_word_image(app, url),
                    Ok(Err(e)) => app.set_status(e),
                    Err(mpsc::TryRecvError::Empty) => {
                        app.flashcards.image_upload_rx = Some(rx);
                        ui.ctx().request_repaint_after_secs(0.15);
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        app.set_status("Image upload disconnected.");
                    }
                }
            }
            if let Some(picked) =
                crate::android_jni::poll_document_picker_for("flashcards-word-image")
            {
                if let Ok(uri) = picked {
                    app.flashcards.image_upload_rx = Some(spawn_android_word_image_upload(uri));
                    ui.ctx().request_repaint_after_secs(0.15);
                }
            }
        }
        let select_lbl = tr(app, "flashcards.selectImage", "Select");
        let save_tip = tr(app, "flashcards.clickToSave", "Click to save");
        let outcome = show_image_picker_window(
            ui.ctx(),
            &mut app.flashcards.image_picker_open,
            &title,
            &cancel_label,
            &upload_label,
            &select_lbl,
            &save_tip,
            loading,
            error,
            &candidates,
        );
        match outcome {
            ImagePickerOutcome::Pick(url) => apply_word_image(app, url),
            ImagePickerOutcome::UploadLocal => {
                #[cfg(not(target_os = "android"))]
                {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("Image", &["jpg", "jpeg", "png", "webp", "gif"])
                        .pick_file()
                    {
                        match encode_uploaded_word_image(&path) {
                            Ok(url) => apply_word_image(app, url),
                            Err(e) => app.set_status(e),
                        }
                    }
                }
                #[cfg(target_os = "android")]
                {
                    if !crate::android_jni::open_document_picker_for(
                        "flashcards-word-image",
                        "image/*",
                    ) {
                        app.set_status("Could not open the file picker.");
                    }
                }
            }
            ImagePickerOutcome::Cancel => clear_flashcard_image_picker(app),
            ImagePickerOutcome::None => {
                // Window × closed it (`.open` flipped the flag).
                if !app.flashcards.image_picker_open {
                    clear_flashcard_image_picker(app);
                }
            }
        }
    }

    // AI-note Append/Replace/Cancel choice (production ai-note-append).
    let mut ai_note_pending = app.flashcards.ai_note_choice.clone();
    app.show_ai_note_choice_dialog(ui.ctx(), &mut ai_note_pending);
    app.flashcards.ai_note_choice = ai_note_pending;
}
