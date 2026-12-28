//! Smart linguistic suggestions (German/Romance articles, German separable verbs).

use super::*;

/// Production smart suggestion (smart-suggest.ts `getSmartSuggestion`):
/// an article suggestion (sets the entry's article) or a German
/// separable-verb suggestion (selects `word particle` as one entry).
/// `getSmartSuggestion` returns null for multi-word selections and
/// empty contexts; the article check runs first and shadows the
/// separable one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SmartSuggestion {
    Article { article: String, word: String },
    Separable { word: String },
}

pub(super) fn selected_smart_suggestion(app: &WordHunterApp, lang: &str) -> Option<SmartSuggestion> {
    let entry = selected_entry_snapshot(app, lang)?;
    smart_suggestion(app, lang, &entry.word, entry.primary_context())
}

pub(super) fn smart_suggestion(
    app: &WordHunterApp,
    lang: &str,
    word: &str,
    context: &str,
) -> Option<SmartSuggestion> {
    if context.trim().is_empty() || word.trim().is_empty() || word.contains(' ') {
        return None;
    }
    // Article subset (production `detectArticle`): suggested only when
    // the target entry still has no article; accepted via
    // apply_article_suggestion (sets entry.article). Its presence
    // shadows the separable suggestion, exactly like production.
    if let Some((article, target)) = detect_article_suggestion(context, word, lang) {
        let target_key = tokenizer::vocabulary_word_key(&target, lang);
        let target_has_article = app
            .data
            .profiles
            .get(lang)
            .and_then(|profile| profile.vocab.get(&target_key))
            .map_or(false, |entry| !entry.article.trim().is_empty());
        if !target_has_article {
            return Some(SmartSuggestion::Article {
                article,
                word: target,
            });
        }
    }
    let base = lang
        .to_lowercase()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_string();
    if base == "de" {
        let vocab = &app.data.profiles.get(lang)?.vocab;
        if let Some(suggested) = detect_separable_verb(word, context, vocab) {
            return Some(SmartSuggestion::Separable { word: suggested });
        }
    }
    None
}

/// Port of production `detectArticle` (smart-suggest.ts); the
/// `state.vocab[word]?.article` emptiness checks live in
/// `smart_suggestion`. Boundaries: production uses `\p{L}\p{M}` classes;
/// native approximates with `char::is_alphabetic` (covers letters in
/// the supported languages de/fr/es/it). Matching runs on a
/// whitespace-collapsed lowercase copy of the context, so `\s+` in the
/// production patterns becomes a single space.
pub(super) fn detect_article_suggestion(context: &str, word: &str, lang: &str) -> Option<(String, String)> {
    let base = lang
        .to_lowercase()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_string();
    // SUGGESTIBLE_ARTICLES: for de only the unambiguous der/die/das
    // (inflected dem/den/… do not identify one dictionary article).
    let articles: &[&str] = match base.as_str() {
        "de" => &["der", "die", "das"],
        "fr" => &["le", "la", "les", "un", "une", "l'"],
        "es" => &["el", "la", "los", "las", "un", "una", "unos", "unas"],
        "it" => &[
            "il", "lo", "la", "i", "gli", "le", "un", "uno", "una", "l'", "un'",
        ],
        _ => return None,
    };
    let ctx = context
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let word_lower = word.to_lowercase();
    let boundary_ok = |start: usize, end: usize| -> bool {
        let before_ok = ctx[..start]
            .chars()
            .next_back()
            .map_or(true, |c| !c.is_alphabetic());
        let after_ok = ctx[end..]
            .chars()
            .next()
            .map_or(true, |c| !c.is_alphabetic());
        before_ok && after_ok
    };
    let find_bounded = |needle: &str| -> bool {
        let mut from = 0usize;
        while let Some(found) = ctx[from..].find(needle) {
            let at = from + found;
            if boundary_ok(at, at + needle.len()) {
                return true;
            }
            from = at + 1;
        }
        false
    };
    let spaced: Vec<&str> = articles
        .iter()
        .filter(|a| !a.ends_with('\''))
        .copied()
        .collect();
    let attached: Vec<&str> = articles
        .iter()
        .filter(|a| a.ends_with('\''))
        .copied()
        .collect();
    for article in &spaced {
        let needle = format!("{article} {word_lower}");
        if find_bounded(&needle) {
            return Some(((*article).to_string(), word.to_string()));
        }
    }
    for article in &attached {
        let head = article.trim_end_matches('\'');
        for quote in ['\'', '\u{2019}'] {
            let needle = format!("{head}{quote}{word_lower}");
            if find_bounded(&needle) {
                return Some((format!("{head}'"), word.to_string()));
            }
        }
    }
    // The selected word IS an article: the next token is its noun.
    if spaced.contains(&word_lower.as_str()) {
        let tokens: Vec<&str> = ctx.split(' ').collect();
        if let Some(pos) = tokens.iter().position(|token| *token == word_lower) {
            if let Some(next) = tokens.get(pos + 1) {
                let target = next.trim_matches(|c: char| !c.is_alphabetic());
                if !target.is_empty() {
                    return Some((word_lower, target.to_string()));
                }
            }
        }
    }
    None
}

pub(super) fn split_context_words(text: &str) -> Vec<&str> {
    // Production splits on /[\s.,!?;:"'(){}\[\]„”«»\-]+/.
    text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '.' | ','
                    | '!'
                    | '?'
                    | ';'
                    | ':'
                    | '"'
                    | '\''
                    | '('
                    | ')'
                    | '{'
                    | '}'
                    | '['
                    | ']'
                    | '\u{201e}'
                    | '\u{201d}'
                    | '\u{ab}'
                    | '\u{bb}'
                    | '-'
            )
    })
    .filter(|word| !word.is_empty())
    .collect()
}

/// Port of production `checkGermanSeparableVerb` (smart-suggest.ts):
/// if the clause containing the selected verb ends with a separable
/// prefix (and no saved `verb prefix` entry already consumes it),
/// suggest the combined entry word. Lists copied verbatim from
/// production. The vocab scan mirrors its prefix index: entries are
/// multi-word keys ending in the prefix word, status != New, compared
/// in the folded vocabulary key form for German.
pub(super) fn detect_separable_verb(
    word: &str,
    context: &str,
    vocab: &std::collections::BTreeMap<String, WordEntry>,
) -> Option<String> {
    const DE_PREFIXES: &[&str] = &[
        "ab", "an", "auf", "aus", "bei", "ein", "fest", "her", "herein", "hin", "hinaus", "los",
        "mit", "nach", "vor", "vorbei", "weg", "weiter", "zu", "zurück", "zusammen", "dran",
        "drauf", "raus", "rein", "rüber", "runter",
    ];
    const PRONOUNS: &[&str] = &[
        "ich", "du", "er", "sie", "es", "wir", "ihr", "mich", "dich", "ihn", "uns", "euch",
        "ihnen", "mir", "dir", "ihm",
    ];
    const DE_ARTICLES: &[&str] = &[
        "der", "die", "das", "ein", "eine", "einen", "einem", "einer", "eines", "dem", "den", "des",
    ];
    const DE_PREPOSITIONS: &[&str] = &[
        "um", "in", "auf", "unter", "über", "vor", "nach", "für", "mit", "ohne", "aus", "bei",
        "von", "zu", "durch", "gegen", "wider", "entlang", "bis", "ab", "seit", "wegen", "während",
        "trotz", "statt",
    ];
    const DE_CONJUNCTIONS: &[&str] = &[
        "und", "oder", "aber", "weil", "dass", "wenn", "als", "denn", "ob", "obwohl", "da",
        "damit", "sodass",
    ];
    const DE_ADVERBS: &[&str] = &[
        "nicht",
        "auch",
        "so",
        "nur",
        "noch",
        "schon",
        "sehr",
        "immer",
        "oft",
        "hier",
        "da",
        "dort",
        "heute",
        "morgen",
        "gestern",
        "jetzt",
        "dann",
        "danach",
        "vorher",
        "wieder",
        "gerne",
        "vielleicht",
        "wohl",
        "ja",
        "nein",
        "doch",
        "mal",
        "eben",
        "einfach",
        "halt",
        "ganz",
        "gar",
    ];
    const DE_OTHERS: &[&str] = &[
        "sich", "mein", "dein", "sein", "unser", "euer", "ihr", "meine", "deine", "seine",
        "unsere", "eure", "ihre", "meinen", "deinen", "seinen", "unseren", "euren", "ihren",
        "jeden", "jede", "was", "wer", "wie", "wo", "wann", "warum", "wieso", "weshalb",
        "wohin", "woher", "wem", "wen", "man", "alle", "alles", "viele", "einige", "andere",
        "jedes", "jeder", "kein", "keine", "keinen", "keinem", "keiner", "gut", "viel", "wenig",
        "mehr",
    ];
    let is_non_verb = |candidate: &str| -> bool {
        let candidate = candidate.to_lowercase();
        PRONOUNS.contains(&candidate.as_str())
            || DE_ARTICLES.contains(&candidate.as_str())
            || DE_PREPOSITIONS.contains(&candidate.as_str())
            || DE_CONJUNCTIONS.contains(&candidate.as_str())
            || DE_ADVERBS.contains(&candidate.as_str())
            || DE_OTHERS.contains(&candidate.as_str())
    };

    let words_in_context = split_context_words(context);
    if words_in_context.len() <= 1 {
        return None;
    }
    let word_lower = word.to_lowercase();
    let is_number = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_numeric() || matches!(c, '.' | ','));
    if is_non_verb(word) || is_number {
        return None;
    }
    let word_index = words_in_context
        .iter()
        .position(|candidate| candidate.to_lowercase() == word_lower);
    let original_word = word_index.map_or(word, |index| words_in_context[index]);
    let is_capitalized = original_word
        .chars()
        .next()
        .map_or(false, |c| c.is_uppercase());
    let is_first_word = word_index == Some(0);
    if is_capitalized && !is_first_word {
        // Likely a noun; the prefix-at-clause-end heuristic is for verbs.
        return None;
    }
    // The separable prefix sits at the end of the clause (comma segment)
    // containing the verb, not necessarily at the sentence end.
    let mut clause_words = words_in_context.clone();
    for segment in context.split(',') {
        let segment_words = split_context_words(segment);
        if segment_words
            .iter()
            .any(|candidate| candidate.to_lowercase() == word_lower)
        {
            clause_words = segment_words;
            break;
        }
    }
    if clause_words.len() <= 1 {
        return None;
    }
    let last_word = clause_words[clause_words.len() - 1].to_lowercase();
    if !DE_PREFIXES.contains(&last_word.as_str()) || last_word == word_lower {
        return None;
    }
    // Already consumed? A saved non-New entry "{verb} {prefix}" whose
    // verb part occurs in this context (production compares folded
    // vocabulary forms, so "schließe" matches a saved "schliesse ab").
    let context_folded: std::collections::HashSet<String> = words_in_context
        .iter()
        .map(|candidate| tokenizer::vocabulary_word_key(candidate, "de"))
        .collect();
    for (key, entry) in vocab {
        if entry.status == VocabStatus::New {
            continue;
        }
        let Some((verb_part, tail)) = key.rsplit_once(' ') else {
            continue;
        };
        if tail.to_lowercase() != last_word || verb_part.is_empty() {
            continue;
        }
        if context_folded.contains(&tokenizer::vocabulary_word_key(verb_part, "de")) {
            return None;
        }
    }
    Some(format!("{word} {last_word}"))
}

/// Apply a separable-verb suggestion (production views/reader.ts:
/// `selectWord(suggestedWord, normalizeWord, true, selectedWordIndex)`
/// — select the combined entry, creating it when missing). Native
/// equivalent: create the entry with the current sentence as context
/// and select it. Reading position/nav ordinal are left alone (the
/// combined word has no token of its own; resolve_current_ordinal
/// ignores the stale nav_ordinal because its key no longer matches).
/// Accept an article smart suggestion (production
/// `updateWordField(word, "article", …)`): set the target entry's
/// article when still empty, creating a minimal entry when the target
/// is not in the vocabulary yet; the current selection is unchanged.
pub(super) fn apply_article_suggestion(
    app: &mut WordHunterApp,
    lang: &str,
    article: &str,
    target: &str,
    context: &str,
) {
    let key = tokenizer::vocabulary_word_key(target, lang);
    let profile = app
        .data
        .profiles
        .entry(lang.to_string())
        .or_insert_with(|| Profile::new(lang, lang));
    let existing = profile
        .vocab
        .get(&key)
        .map(|entry| entry.article.trim().to_string());
    match existing {
        Some(existing) if !existing.is_empty() => {
            app.set_status(format!(
                "Article '{article}' suggested for '{target}' (already '{existing}')."
            ));
        }
        Some(_) => {
            let now = crate::model::now_iso();
            if let Some(entry) = profile.vocab.get_mut(&key) {
                entry.article = article.to_string();
                entry.updated_at = now;
            }
            app.save();
            app.set_status(format!("Article '{article}' set for '{target}'."));
        }
        None => {
            let now = crate::model::now_iso();
            profile.vocab.insert(
                key,
                WordEntry {
                    word: target.to_string(),
                    article: article.to_string(),
                    status: VocabStatus::New,
                    context: context.to_string(),
                    added_at: now.clone(),
                    updated_at: now,
                    next_date: crate::model::today_iso(),
                    ..WordEntry::default()
                },
            );
            app.save();
            app.set_status(format!("Article '{article}' set for '{target}'."));
        }
    }
}

pub(super) fn apply_separable_suggestion(
    app: &mut WordHunterApp,
    lang: &str,
    suggested: &str,
    context: &str,
    source_title: &str,
) {
    let key = tokenizer::vocabulary_word_key(suggested, lang);
    let profile = app
        .data
        .profiles
        .entry(lang.to_string())
        .or_insert_with(|| Profile::new(lang, lang));
    if !profile.vocab.contains_key(&key) {
        let now = crate::model::now_iso();
        profile.vocab.insert(
            key.clone(),
            WordEntry {
                word: suggested.to_string(),
                status: VocabStatus::New,
                context: context.to_string(),
                source_title: source_title.to_string(),
                added_at: now.clone(),
                updated_at: now,
                next_date: crate::model::today_iso(),
                ..WordEntry::default()
            },
        );
    }
    // New selection: in-text answer starts hidden, auto-translate queued
    // for a still-empty translation (same hooks as select_word).
    queue_auto_translate(app, lang, &key);
    app.selected_word_key = Some(key);
    app.reader.pending_delete_key = None;
    app.reader.review_revealed_for = None;
    app.reader.review_completed_for = None;
    app.reader.ai_note_choice = None;
    app.reader.show_word_panel = true;
    app.data.prefs.reader_word_panel_visible = true;
    app.save();
    app.set_status(format!("Selected suggested word: {suggested}"));
}
