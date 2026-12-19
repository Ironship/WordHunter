//! Tokenizer ported 1:1 from `src-tauri/src/tokenizer.rs` (production code
//! only; the original `#[cfg(test)]` module is not ported).

use regex::Regex;
use std::borrow::Cow;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    Word,
    Text,
    Image,
}

const STRIP_PUNCTUATION: &str =
    "\u{201e}\u{201c}\u{201d}\"\u{2018}\u{2019}.,!?;:()*[]{}<>\u{00ab}\u{00bb}";

static CLASSIC_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{L}\p{N}]+(?:[-'’][\p{L}\p{N}]+)*").expect("classic word pattern compiles")
});

static IMAGE_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[IMG:[^\]]+\]").expect("image pattern compiles"));

/// Inline format kinds (production `WhFormatSpanKind`): `**bold**`
/// and `*italic*` markdown-lite markers in book texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatKind {
    Bold,
    Italic,
}

/// A format span in stripped-plain char coordinates
/// (`start <= idx < end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatSpan {
    pub start: usize,
    pub end: usize,
    pub kind: FormatKind,
}

/// Result of [`strip_format_markers`]: the marker-free text, the
/// spans in its coordinates, and a per-char map from plain char
/// index back to the original char index (native keeps original
/// coordinates for offsets/bookmarks, unlike production's stripped
/// session model).
#[derive(Debug, Clone)]
pub struct StrippedFormat {
    pub plain: String,
    pub spans: Vec<FormatSpan>,
    pub char_map: Vec<usize>,
}

/// Strip `**bold**` / `*italic*` markers, mirroring production
/// `stripFormatMarkers` (format-markers.ts): bold rule first
/// (`\*\*([^*\n]+)\*\*`), then italic (`(?<!\*)\*([^*\n]+)\*(?!\*)`),
/// line-scoped; unmatched/stray `*` stays verbatim; overlapping
/// bold+italic edits resolve first-rule-wins. Implemented as a
/// manual scan (the regex crate has no lookaround).
pub fn strip_format_markers(text: &str) -> StrippedFormat {
    if !text.contains('*') {
        let n = text.chars().count();
        return StrippedFormat {
            plain: text.to_string(),
            spans: Vec::new(),
            char_map: (0..n).collect(),
        };
    }
    let chars: Vec<char> = text.chars().collect();
    #[derive(Clone, Copy)]
    struct Edit {
        start: usize,
        end: usize,
        kind: FormatKind,
    }
    let mut edits: Vec<Edit> = Vec::new();
    // Bold rule.
    {
        let mut i = 0usize;
        while i + 1 < chars.len() {
            if chars[i] == '*' && chars[i + 1] == '*' {
                let mut j = i + 2;
                let mut found: Option<usize> = None;
                while j < chars.len() {
                    if chars[j] == '\n' {
                        break;
                    }
                    if chars[j] == '*' {
                        if j + 1 < chars.len() && chars[j + 1] == '*' && j > i + 2 {
                            found = Some(j);
                        }
                        break;
                    }
                    j += 1;
                }
                match found {
                    Some(end) => {
                        edits.push(Edit {
                            start: i,
                            end: end + 2,
                            kind: FormatKind::Bold,
                        });
                        i = end + 2;
                    }
                    None => i += 1,
                }
            } else {
                i += 1;
            }
        }
    }
    // Italic rule.
    {
        let mut i = 0usize;
        while i < chars.len() {
            if chars[i] == '*' && (i == 0 || chars[i - 1] != '*') {
                let mut j = i + 1;
                let mut found: Option<usize> = None;
                while j < chars.len() {
                    if chars[j] == '\n' {
                        break;
                    }
                    if chars[j] == '*' {
                        if j > i + 1 && (j + 1 >= chars.len() || chars[j + 1] != '*') {
                            found = Some(j);
                        }
                        break;
                    }
                    j += 1;
                }
                match found {
                    Some(end) => {
                        edits.push(Edit {
                            start: i,
                            end: end + 1,
                            kind: FormatKind::Italic,
                        });
                        i = end + 1;
                    }
                    None => i += 1,
                }
            } else {
                i += 1;
            }
        }
    }
    if edits.is_empty() {
        return StrippedFormat {
            plain: text.to_string(),
            spans: Vec::new(),
            char_map: (0..chars.len()).collect(),
        };
    }
    edits.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
    let mut accepted: Vec<Edit> = Vec::new();
    let mut last_end: i64 = -1;
    for edit in edits {
        if (edit.start as i64) >= last_end {
            last_end = edit.end as i64;
            accepted.push(edit);
        }
    }
    let mut plain = String::with_capacity(text.len());
    let mut char_map: Vec<usize> = Vec::with_capacity(chars.len());
    let mut spans: Vec<FormatSpan> = Vec::new();
    let mut cursor = 0usize;
    // Marker width in chars per kind (both markers are 2 chars for
    // bold, 1 for italic on each side).
    let marker = |kind: FormatKind| match kind {
        FormatKind::Bold => 2usize,
        FormatKind::Italic => 1usize,
    };
    for edit in &accepted {
        for (off, &ch) in chars[cursor..edit.start].iter().enumerate() {
            plain.push(ch);
            char_map.push(cursor + off);
        }
        let span_start = char_map.len();
        let m = marker(edit.kind);
        for (off, &ch) in chars[(edit.start + m)..(edit.end - m)].iter().enumerate() {
            plain.push(ch);
            char_map.push(edit.start + m + off);
        }
        spans.push(FormatSpan {
            start: span_start,
            end: char_map.len(),
            kind: edit.kind,
        });
        cursor = edit.end;
    }
    for (off, &ch) in chars[cursor..].iter().enumerate() {
        plain.push(ch);
        char_map.push(cursor + off);
    }
    StrippedFormat {
        plain,
        spans,
        char_map,
    }
}

/// Whether `[start, end)` (plain char coords) overlaps a span of
/// `kind` (production `spanCovers`; linear scan — spans are few
/// and sorted/non-overlapping per paragraph).
pub fn format_span_covers(
    spans: &[FormatSpan],
    start: usize,
    end: usize,
    kind: FormatKind,
) -> bool {
    spans
        .iter()
        .any(|span| span.kind == kind && span.start < end && start < span.end)
}

pub fn resolve_algorithm(value: Option<&str>) -> &'static str {
    match value {
        Some("classic") => "classic",
        _ => "modern",
    }
}

pub fn for_each_token(
    text: &str,
    _lang: &str,
    algorithm: Option<&str>,
    mut visit: impl FnMut(TokenKind, &str),
) {
    if text.is_empty() {
        return;
    }
    let mode = resolve_algorithm(algorithm);
    let mut last = 0usize;
    for image_match in IMAGE_PATTERN.find_iter(text) {
        if image_match.start() > last {
            visit_tokens_in_block(&text[last..image_match.start()], mode, &mut visit);
        }
        let raw = image_match.as_str();
        visit(
            TokenKind::Image,
            raw.strip_prefix("[IMG:")
                .and_then(|value| value.strip_suffix(']'))
                .unwrap_or(raw),
        );
        last = image_match.end();
    }
    if last < text.len() {
        visit_tokens_in_block(&text[last..], mode, &mut visit);
    }
}

/// Visits the same word tokens as `tokenize` without allocating text/image tokens.
fn visit_tokens_in_block(block: &str, mode: &str, visit: &mut impl FnMut(TokenKind, &str)) {
    if mode == "classic" {
        let mut last = 0;
        for word in CLASSIC_PATTERN.find_iter(block) {
            if word.start() > last {
                visit(TokenKind::Text, &block[last..word.start()]);
            }
            visit(TokenKind::Word, word.as_str());
            last = word.end();
        }
        if last < block.len() {
            visit(TokenKind::Text, &block[last..]);
        }
        return;
    }
    for segment in block.split_word_bounds() {
        visit(
            if segment.chars().any(char::is_alphanumeric) {
                TokenKind::Word
            } else {
                TokenKind::Text
            },
            segment,
        );
    }
}

pub fn normalize_word(value: &str) -> String {
    normalize_word_folding(value, true)
}

fn normalize_word_folding(value: &str, fold_modifier_apostrophe: bool) -> String {
    let compatible: String = value.nfc().collect();
    let mut folded = String::new();
    for c in compatible.to_lowercase().chars() {
        match c {
            '‘' | '’' => folded.push('\''),
            // U+02BC is the apostrophe Ukrainian orthography recommends.
            'ʼ' if fold_modifier_apostrophe => folded.push('\''),
            _ => folded.push(c),
        }
    }
    let stripped: String = folded
        .chars()
        .filter(|c| !STRIP_PUNCTUATION.contains(*c))
        .collect();
    stripped.trim().nfc().collect()
}

/// Articles and other elided words written onto the next one ("l'homme",
/// "d'amour", "dell'acqua"): the vocabulary key is the word after the
/// apostrophe. Longest prefixes come first. Keep in sync with
/// ELIDED_PREFIXES in src/web/js/vocabulary/article.ts.
fn elided_prefixes(language: &str) -> &'static [&'static str] {
    match language {
        "fr" => &[
            "lorsqu'", "puisqu'", "jusqu'", "qu'", "l'", "d'", "j'", "m'", "t'", "s'", "n'", "c'",
        ],
        "it" => &[
            "dell'", "dall'", "nell'", "sull'", "coll'", "degl'", "dagl'", "negl'", "sugl'",
            "quest'", "quell'", "all'", "agl'", "gl'", "un'", "l'", "c'", "d'", "m'", "t'", "s'",
            "v'",
        ],
        _ => &[],
    }
}

fn case_fold_vocabulary_word(value: String) -> String {
    value.replace('ß', "ss").replace('ς', "σ")
}

pub fn vocabulary_word_key(value: &str, lang: &str) -> String {
    let primary = lang.split(['-', '_']).next().unwrap_or("");
    let language = if primary.bytes().all(|value| !value.is_ascii_uppercase()) {
        Cow::Borrowed(primary)
    } else {
        Cow::Owned(primary.to_lowercase())
    };
    let compatible: String = value.nfkc().collect();
    let locale_adjusted = match language.as_ref() {
        "tr" | "az" => compatible.replace('I', "ı").replace('İ', "i"),
        // Greek writes a final acute as grave before the next word (θεὰ,
        // θεά): one word, one key. Keep in sync with normalizeVocabularyWord.
        "grc" | "el" => compatible
            .nfd()
            .map(|c| if c == '\u{300}' { '\u{301}' } else { c })
            .nfc()
            .collect(),
        _ => compatible,
    };
    // Normalized first (apostrophes folded, punctuation and spaces
    // stripped), then the elision: the order normalizeVocabularyWord uses.
    let normalized = normalize_word(&locale_adjusted);
    for prefix in elided_prefixes(&language) {
        if let Some(remainder) = normalized.strip_prefix(prefix) {
            let word = normalize_word(remainder);
            if !word.is_empty() {
                return case_fold_vocabulary_word(word);
            }
        }
    }
    case_fold_vocabulary_word(normalized)
}

/// The vocabulary key before 1.1.2: only French l' and Italian un'/l' were
/// split off, and neither ʼ nor Greek grave accents were folded. The store
/// uses it to tell which words a deletion made before then was about.
pub fn legacy_vocabulary_word_key(value: &str, lang: &str) -> String {
    let language = lang.split(['-', '_']).next().unwrap_or("").to_lowercase();
    let compatible: String = value.nfkc().collect();
    let locale_adjusted = if matches!(language.as_str(), "tr" | "az") {
        compatible.replace('I', "ı").replace('İ', "i")
    } else {
        compatible
    }
    .replace(['‘', '’'], "'");
    let prefixes: &[&str] = match language.as_str() {
        "fr" => &["l'"],
        "it" => &["un'", "l'"],
        _ => &[],
    };
    let lowered = locale_adjusted.to_lowercase();
    for prefix in prefixes {
        if let Some(remainder) = lowered.strip_prefix(prefix) {
            let word = normalize_word_folding(remainder, false);
            if !word.is_empty() {
                return case_fold_vocabulary_word(word);
            }
        }
    }
    case_fold_vocabulary_word(normalize_word_folding(&locale_adjusted, false))
}

pub fn normalize_search_variants(value: &str) -> Vec<String> {
    let raw = normalize_word(value);
    let german: String = raw
        .replace('\u{00e4}', "ae")
        .replace('\u{00f6}', "oe")
        .replace('\u{00fc}', "ue")
        .replace('\u{00df}', "ss");
    let ascii: String = raw.nfd().filter(|c| !is_combining_mark(*c)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for variant in [raw, german, ascii] {
        if !variant.is_empty() && seen.insert(variant.clone()) {
            out.push(variant);
        }
    }
    out
}

fn is_combining_mark(c: char) -> bool {
    let cp = c as u32;
    (0x0300..=0x036F).contains(&cp)
}
