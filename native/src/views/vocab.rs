//! Vocabulary list + editor view.
//!
//! The view cannot own fields on `WordHunterApp`, so per-view UI state
//! (search text, status filter, editor buffers) lives in a module-level
//! static. Editor buffers are re-synced from the stored entry whenever the
//! selection (or profile/language) changes; widgets only ever render cloned
//! snapshots, and mutation happens through `profile_mut()` in button
//! handlers after the widgets are built.
//!
//! Visual layout mirrors the production word-base table
//! (`docs/screenshots/pc-word-base.png`): the word list lives in a card
//! frame with a header (eyebrow/title + search + word-source dropdown),
//! status filter checkboxes and an Add word button, a column-header row
//! and manual rows with a status pill and icon actions.

use crate::app::WordHunterApp;
use crate::model::{now_iso, VocabStatus, WordEntry};
use crate::tokenizer;
use eframe::egui;
use std::sync::{Mutex, OnceLock};

/// Max rows rendered in the list scroll area; the rest is hidden behind a
/// "refine search" hint to keep the frame cheap on huge vocabularies.

/// Maximum column widths for the manual table rows (production
/// proportions); `vocab_columns` derives the actual widths from the
/// available card width, capped at these.
const COL_WORD: f32 = 170.0;
const COL_STATUS: f32 = 110.0;
const COL_TRANSLATION: f32 = 228.0;

#[derive(Debug)]
struct VocabUiState {
    search: String,
    /// Selected word source (`WordEntry::source_title`); `None` = all texts.
    /// Entries with an empty source (added manually) only match `None`.
    source_filter: Option<String>,
    /// Statuses shown in the list; defaults to all four checked. None
    /// checked shows zero rows (production checkbox-filter semantics).
    status_filter: Vec<VocabStatus>,
    /// Add-word mode: the editor modal collects a new entry instead of
    /// editing the selected one.
    adding: bool,
    /// Whether the modal Edit/Add Word window is open.
    editor_open: bool,
    editor_word: String,
    editor_article: String,
    editor_translation: String,
    editor_note: String,
    editor_example: String,
    editor_image_url: String,
    /// `"{lang}:{key}"` of the entry the editor buffers were loaded from.
    last_synced_key: Option<String>,
    /// Row whose delete button was clicked once (two-step confirm); the
    /// second click on the same row deletes the entry.
    armed_delete_key: Option<String>,
    /// Cached filtered rows & counts keyed by `(lang, data_rev, search, source, status_filter)`.
    cached_sig: Option<(String, u64, String, Option<String>, Vec<VocabStatus>)>,
    cached_counts: [usize; 4],
    cached_total: usize,
    cached_source_titles: Vec<String>,
    cached_rows: Vec<VocabRow>,
    last_lang: String,
    last_reset_epoch: u64,
}

impl Default for VocabUiState {
    fn default() -> Self {
        VocabUiState {
            search: String::new(),
            source_filter: None,
            status_filter: VocabStatus::all().to_vec(),
            adding: false,
            editor_open: false,
            editor_word: String::new(),
            editor_article: String::new(),
            editor_translation: String::new(),
            editor_note: String::new(),
            editor_example: String::new(),
            editor_image_url: String::new(),
            last_synced_key: None,
            armed_delete_key: None,
            cached_sig: None,
            cached_counts: [0; 4],
            cached_total: 0,
            cached_source_titles: Vec::new(),
            cached_rows: Vec::new(),
            last_lang: String::new(),
            last_reset_epoch: 0,
        }
    }
}

impl VocabUiState {
    fn clear_editor(&mut self) {
        self.editor_word.clear();
        self.editor_article.clear();
        self.editor_translation.clear();
        self.editor_note.clear();
        self.editor_example.clear();
        self.editor_image_url.clear();
    }
}

static VOCAB_UI_STATE: OnceLock<Mutex<VocabUiState>> = OnceLock::new();

fn ui_state() -> &'static Mutex<VocabUiState> {
    VOCAB_UI_STATE.get_or_init(|| Mutex::new(VocabUiState::default()))
}

fn lock_state() -> std::sync::MutexGuard<'static, VocabUiState> {
    ui_state()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Set the status filter from another view (Graphs status donut click,
/// production `state.filters.vocabStatuses = [status]`).
pub fn set_status_filter(statuses: Vec<VocabStatus>) {
    lock_state().status_filter = statuses;
}

fn tr_fallback(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let s = app.t(key);
    if s == key {
        fallback.to_string()
    } else {
        s
    }
}

fn status_label(app: &WordHunterApp, status: VocabStatus) -> String {
    match status {
        VocabStatus::New => app.t("vocab.statusNew"),
        VocabStatus::Learning => app.t("vocab.statusLearning"),
        VocabStatus::Known => app.t("vocab.statusKnown"),
        VocabStatus::Ignored => app.t("vocab.statusIgnored"),
    }
}

/// Rough wrapped-line count for `text` at `width` (avg. char width `char_w`),
/// used to size fixed-height row cells so wrapped labels are not clipped.
fn estimated_lines(text: &str, width: f32, char_w: f32) -> usize {
    if text.is_empty() {
        return 1;
    }
    let per_line = (width / char_w).max(4.0);
    ((text.chars().count() as f32) / per_line).ceil() as usize
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

/// Percent-encode a URL path segment (same tiny helper as in `reader.rs`).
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

#[derive(Debug, Clone)]
struct VocabRow {
    key: String,
    word: String,
    status: VocabStatus,
    translation: String,
    example: String,
}

/// Square icon button painted with a cached 1:1 production SVG icon.
fn icon_button(
    ui: &mut egui::Ui,
    fill: egui::Color32,
    stroke: egui::Color32,
    fg: egui::Color32,
    icon: crate::svg_assets::UiIcon,
    btn: f32,
) -> egui::Response {
    let response = ui.add(
        egui::Button::new("")
            .min_size(egui::vec2(btn, btn))
            .fill(fill)
            .stroke(egui::Stroke::new(1.0, stroke)),
    );
    let icon_size = (btn * 0.52).clamp(14.0, 18.0);
    crate::svg_assets::paint_icon_at(
        ui.ctx(),
        ui.painter(),
        response.rect.center(),
        icon_size,
        icon,
        fg,
    );
    response
}

fn delete_icon_button(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    btn: f32,
) -> egui::Response {
    let response = ui.add(
        egui::Button::new("")
            .min_size(egui::vec2(btn, btn))
            .fill(tokens.panel_strong)
            .stroke(egui::Stroke::new(1.0, tokens.line)),
    );
    let tint = if response.hovered() {
        tokens.red
    } else {
        tokens.ink.gamma_multiply(0.80)
    };
    let icon_size = (btn * 0.52).clamp(14.0, 18.0);
    crate::svg_assets::paint_icon_at(
        ui.ctx(),
        ui.painter(),
        response.rect.center(),
        icon_size,
        crate::svg_assets::UiIcon::Trash,
        tint,
    );
    response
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

fn clean_tsv_cell(text: &str) -> String {
    text.replace(['\t', '\r', '\n'], " ").trim().to_string()
}

fn build_visible_txt(rows: &[VocabRow]) -> String {
    let mut out = String::new();
    for r in rows {
        if r.translation.trim().is_empty() {
            out.push_str(&r.word);
        } else {
            out.push_str(&format!("{} — {}", r.word, r.translation.trim()));
        }
        out.push('\n');
    }
    out
}

fn build_visible_anki_tsv(rows: &[VocabRow]) -> String {
    let mut out = String::from(
        "#separator:tab\n#html:false\n#columns:Word\tTranslation\tExample\tStatus\n",
    );
    for r in rows {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            clean_tsv_cell(&r.word),
            clean_tsv_cell(&r.translation),
            clean_tsv_cell(&r.example),
            r.status.as_str()
        ));
    }
    out
}

/// Header search field (label above the field, like production).
fn vocab_search_field(
    ui: &mut egui::Ui,
    app: &WordHunterApp,
    tokens: &crate::app::ThemeTokens,
    state: &mut VocabUiState,
    width: f32,
) {
    ui.vertical(|ui| {
        ui.label(
            egui::RichText::new("Search")
                .small()
                .strong()
                .color(tokens.muted),
        );
        let search_id = ui.make_persistent_id("vocab-search-input");
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.search)
                .id(search_id)
                .hint_text(app.t("vocab.searchPlaceholder"))
                .margin(egui::Margin {
                    left: 8,
                    right: 24,
                    top: 4,
                    bottom: 4,
                })
                .desired_width(width),
        );
        if !state.editor_open
            && !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|i| {
                i.key_pressed(egui::Key::Slash)
                    && !i.modifiers.ctrl
                    && !i.modifiers.command
                    && !i.modifiers.alt
            })
        {
            resp.request_focus();
        }
        crate::app::paint_search_slash_badge(ui, resp.rect, tokens);
    });
}

/// Header word-source dropdown (label above the combo).
fn vocab_source_field(
    ui: &mut egui::Ui,
    app: &WordHunterApp,
    tokens: &crate::app::ThemeTokens,
    state: &mut VocabUiState,
    source_titles: &[String],
) {
    ui.vertical(|ui| {
        ui.label(
            egui::RichText::new(app.t("vocab.wordSource"))
                .small()
                .strong()
                .color(tokens.muted),
        );
        let mut chosen: Option<Option<String>> = None;
        egui::ComboBox::from_id_salt("vocab-source-filter")
            .selected_text(
                state
                    .source_filter
                    .clone()
                    .unwrap_or_else(|| app.t("vocab.allTexts")),
            )
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(state.source_filter.is_none(), app.t("vocab.allTexts"))
                    .clicked()
                {
                    chosen = Some(None);
                }
                for title in source_titles {
                    if ui
                        .selectable_label(
                            state.source_filter.as_deref() == Some(title.as_str()),
                            title.clone(),
                        )
                        .clicked()
                    {
                        chosen = Some(Some(title.clone()));
                    }
                }
            });
        if let Some(choice) = chosen {
            state.source_filter = choice;
        }
    });
}

/// Responsive table column widths for the word list: derived from the
/// card's content width so the row (word/status/translation/example/
/// actions) always fits without overflowing into clipped or off-screen
/// territory. The example column shrinks first and is hidden below
/// 480px; action buttons shrink from 34px to 30px below 620px. 12px is
/// reserved for the list's scrollbar so header and rows share the same
/// offsets.
#[derive(Clone, Copy)]
struct VocabCols {
    word: f32,
    status: f32,
    translation: f32,
    example: f32,
    actions: f32,
    btn: f32,
}

fn vocab_columns(avail: f32) -> VocabCols {
    let avail = (avail - 12.0).max(300.0);
    let narrow = avail < 620.0;
    // Smallest tier (<480px, e.g. Pocket): 26px action buttons so the
    // translation column keeps ~84px instead of breaking words apart.
    let btn = if avail < 480.0 {
        26.0
    } else if narrow {
        28.0
    } else {
        30.0
    };
    let gap = if avail < 480.0 { 3.0 } else { 4.0 };
    // Desktop fits the 7 production action icons in a crisp 4+3 two-row grid.
    let actions = 4.0 * btn + 3.0 * gap + if narrow { 0.0 } else { 14.0 };
    let wide_table = avail >= 1100.0;
    let word_cap = if wide_table { 230.0 } else { COL_WORD };
    let trans_cap = if wide_table { 320.0 } else { COL_TRANSLATION };
    let word = (avail * 0.19).clamp(48.0, word_cap);
    // Status floor must cover the widest pill in the matching font tier:
    // 14px/pad-18 needs ~86px (PL "Ignorowane"), 12px/pad-12 needs ~70px.
    // Below 480px the floor stays 76px so the minimum-width row still fits.
    let status_min = if avail < 480.0 { 76.0 } else { 92.0 };
    let status = (avail * 0.12).clamp(status_min, COL_STATUS);
    let rest = avail - word - status - actions - 10.0;
    let (translation, example) = if avail < 480.0 {
        (rest.max(54.0), 0.0)
    } else {
        let t = (rest * 0.42).clamp(90.0, trans_cap);
        (t, (rest - t).max(40.0))
    };
    VocabCols {
        word,
        status,
        translation,
        example,
        actions,
        btn,
    }
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let mut state = lock_state();
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);

    // Page title/eyebrow come from the app shell header.

    let lang = app.current_lang();
    if state.last_lang != lang || state.last_reset_epoch != app.reset_epoch {
        state.last_lang = lang.clone();
        state.last_reset_epoch = app.reset_epoch;
        state.source_filter = None;
        state.cached_sig = None;
    }
    let cache_sig = (
        lang.clone(),
        app.data_rev,
        state.search.clone(),
        state.source_filter.clone(),
        state.status_filter.clone(),
    );
    if state.cached_sig.as_ref() != Some(&cache_sig) {
        let (counts, total) = match app.data.profile() {
            Some(profile) => {
                let mut counts = [0usize; 4];
                for entry in profile.vocab.values() {
                    let idx = match entry.status {
                        VocabStatus::New => 0,
                        VocabStatus::Learning => 1,
                        VocabStatus::Known => 2,
                        VocabStatus::Ignored => 3,
                    };
                    counts[idx] += 1;
                }
                (counts, profile.vocab.len())
            }
            None => ([0usize; 4], 0),
        };
        let mut source_set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        if let Some(profile) = app.data.profile() {
            for entry in profile.vocab.values() {
                if !entry.source_title.is_empty() {
                    source_set.insert(entry.source_title.clone());
                }
            }
        }
        let source_titles: Vec<String> = source_set.into_iter().collect();

        let variants: Vec<String> = tokenizer::normalize_search_variants(&state.search)
            .into_iter()
            .map(|v| v.to_lowercase())
            .filter(|v| !v.is_empty())
            .collect();
        let mut rows: Vec<VocabRow> = Vec::new();
        if let Some(profile) = app.data.profile() {
            for (key, entry) in &profile.vocab {
                if !state.status_filter.contains(&entry.status) {
                    continue;
                }
                if let Some(wanted) = &state.source_filter {
                    if entry.source_title != *wanted {
                        continue;
                    }
                }
                if !variants.is_empty() {
                    let hay_key = key.to_lowercase();
                    let hay_word = entry.word.to_lowercase();
                    let hay_translation = entry.translation.to_lowercase();
                    let matched = variants.iter().any(|v| {
                        hay_key.contains(v.as_str())
                            || hay_word.contains(v.as_str())
                            || hay_translation.contains(v.as_str())
                    });
                    if !matched {
                        continue;
                    }
                }
                rows.push(VocabRow {
                    key: key.clone(),
                    word: if entry.word.is_empty() {
                        key.clone()
                    } else {
                        entry.word.clone()
                    },
                    status: entry.status,
                    translation: entry.translation.clone(),
                    example: entry.example.clone(),
                });
            }
        }
        state.cached_counts = counts;
        state.cached_total = total;
        state.cached_source_titles = source_titles;
        state.cached_rows = rows;
        state.cached_sig = Some(cache_sig);
    }
    let counts = state.cached_counts;
    let total = state.cached_total;
    let source_titles = state.cached_source_titles.clone();
    let total_filtered = state.cached_rows.len();
    let statuses = VocabStatus::all();
    let mut counts_line = format!("Total: {total}");
    for (i, status) in statuses.iter().enumerate() {
        counts_line.push_str(&format!(
            "  ·  {}: {}",
            status_label(app, *status),
            counts[i]
        ));
    }
    let dictionary_template = app.data.prefs.dictionary_url.clone();

    // Row actions collected while rendering, applied after the widgets.
    let mut clicked_key: Option<String> = None;
    let mut add_word_clicked = false;
    let mut export_txt_clicked = false;
    let mut export_anki_clicked = false;
    let mut speak_request: Option<(String, String)> = None;
    let mut dictionary_url_to_open: Option<String> = None;
    let mut quick_status_request: Option<(String, VocabStatus)> = None;
    let mut confirmed_delete_key: Option<String> = None;

    // Poll Android SAF export outcomes if any were launched from the header icons.
    #[cfg(target_os = "android")]
    if let Some(outcome) = crate::android_jni::poll_document_picker_for("vocab-export-txt") {
        if let Ok(uri) = outcome {
            let txt = build_visible_txt(&state.cached_rows);
            match crate::android_jni::write_bytes_to_picker_uri(&uri, txt.as_bytes()) {
                Ok(()) => app.set_status(format!(
                    "Exported {} words to TXT.",
                    state.cached_rows.len()
                )),
                Err(e) => app.set_status(format!("Export failed: {e}")),
            }
        }
    }
    #[cfg(target_os = "android")]
    if let Some(outcome) = crate::android_jni::poll_document_picker_for("vocab-export-anki") {
        if let Ok(uri) = outcome {
            let tsv = build_visible_anki_tsv(&state.cached_rows);
            match crate::android_jni::write_bytes_to_picker_uri(&uri, tsv.as_bytes()) {
                Ok(()) => app.set_status(format!(
                    "Exported {} words to Anki TSV.",
                    state.cached_rows.len()
                )),
                Err(e) => app.set_status(format!("Export failed: {e}")),
            }
        }
    }

    // --- Full-height word-list card (matches pc-word-base.png) -------------
    egui::Frame::new()
        .fill(tokens.panel)
        .stroke(egui::Stroke::new(1.0, tokens.line))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            let mut title_block = |ui: &mut egui::Ui| {
                ui.label(
                    egui::RichText::new("YOUR WORDS")
                        .size(11.0)
                        .strong()
                        .color(tokens.muted),
                );
                ui.label(
                    egui::RichText::new("Vocabulary list")
                        .size(20.0)
                        .strong()
                        .font(crate::app::heading_font(20.0, &app.data.prefs.theme))
                        .color(tokens.ink),
                );
                ui.label(
                    egui::RichText::new(counts_line.clone())
                        .small()
                        .color(tokens.muted),
                );
            };
            if ui.available_width() < 980.0 {
                ui.vertical(|ui| {
                    title_block(ui);
                    ui.add_space(6.0);
                    vocab_search_field(
                        ui,
                        app,
                        &tokens,
                        &mut state,
                        ui.available_width(),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        vocab_source_field(ui, app, &tokens, &mut state, &source_titles);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::BOTTOM), |ui| {
                            if icon_button(
                                ui,
                                tokens.panel_strong,
                                tokens.line,
                                tokens.ink,
                                crate::svg_assets::UiIcon::Cards,
                                32.0,
                            )
                            .on_hover_text("Export visible words to Anki (TSV)")
                            .clicked()
                            {
                                export_anki_clicked = true;
                            }
                            if icon_button(
                                ui,
                                tokens.panel_strong,
                                tokens.line,
                                tokens.ink,
                                crate::svg_assets::UiIcon::FileText,
                                32.0,
                            )
                            .on_hover_text("Export visible words to TXT")
                            .clicked()
                            {
                                export_txt_clicked = true;
                            }
                        });
                    });
                });
            } else {
                ui.horizontal(|ui| {
                    ui.vertical(&mut title_block);
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(84.0, 52.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.label(
                                        egui::RichText::new("Export")
                                            .small()
                                            .strong()
                                            .color(tokens.muted),
                                    );
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if icon_button(
                                            ui,
                                            tokens.panel_strong,
                                            tokens.line,
                                            tokens.ink,
                                            crate::svg_assets::UiIcon::FileText,
                                            32.0,
                                        )
                                        .on_hover_text("Export visible words to TXT")
                                        .clicked()
                                        {
                                            export_txt_clicked = true;
                                        }
                                        if icon_button(
                                            ui,
                                            tokens.panel_strong,
                                            tokens.line,
                                            tokens.ink,
                                            crate::svg_assets::UiIcon::Cards,
                                            32.0,
                                        )
                                        .on_hover_text("Export visible words to Anki (TSV)")
                                        .clicked()
                                        {
                                            export_anki_clicked = true;
                                        }
                                    });
                                },
                            );
                            ui.add_space(12.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(208.0, 52.0),
                                egui::Layout::left_to_right(egui::Align::Min),
                                |ui| {
                                    vocab_source_field(
                                        ui,
                                        app,
                                        &tokens,
                                        &mut state,
                                        &source_titles,
                                    );
                                },
                            );
                            ui.add_space(12.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(222.0, 52.0),
                                egui::Layout::left_to_right(egui::Align::Min),
                                |ui| {
                                    vocab_search_field(
                                        ui,
                                        app,
                                        &tokens,
                                        &mut state,
                                        210.0,
                                    );
                                },
                            );
                        },
                    );
                });
            }
            ui.add_space(6.0);

            // Status multi-select checkboxes under a "Status" label, like
            // the production header's second row (none checked = no rows).
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new(app.t("vocab.thStatus"))
                        .small()
                        .strong()
                        .color(tokens.muted),
                );
                // "+ Add word" stays on the checkbox row only while the
                // current wrapped line has room for it: a right-to-left
                // layout inside `horizontal_wrapped` does not wrap, it
                // paints leftwards from the right edge and covers the
                // count label when the remaining line width is too
                // small, so the button drops to its own row below.
                let add_word_w = {
                    // Button desired width = max(min_size, text + 2*button_padding);
                    // +8px covers regular->strong width delta (plain FontId).
                    let text_w = ui
                        .painter()
                        .layout_no_wrap(
                            app.t("vocab.addWord"),
                            egui::FontId::proportional(14.5), // TextStyle::Button, app.rs:312
                            tokens.accent_ink,
                        )
                        .size()
                        .x;
                    (text_w + 2.0 * ui.spacing().button_padding.x + 8.0).max(104.0)
                };
                let mut stacked_add_word = false;
                let mut add_word_button = |ui: &mut egui::Ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(app.t("vocab.addWord"))
                                    .strong()
                                    .color(tokens.accent_ink),
                            )
                            .min_size(egui::vec2(104.0, 36.0))
                            .fill(tokens.accent),
                        )
                        .clicked()
                    {
                        add_word_clicked = true;
                    }
                };
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                    for status in VocabStatus::all() {
                        let checked = state.status_filter.contains(&status);
                        let label = status_label(app, status);
                        let font = egui::FontId::proportional(13.0);
                        let text_w = ui
                            .painter()
                            .layout_no_wrap(label.clone(), font.clone(), tokens.ink)
                            .size()
                            .x;
                        let chip_w = 15.0 + 7.0 + text_w + 18.0;
                        let chip_h = if cfg!(target_os = "android") {
                            36.0
                        } else {
                            30.0
                        };
                        let resp = ui.add(
                            egui::Button::new("")
                                .fill(if checked {
                                    tokens.accent.gamma_multiply(0.14)
                                } else {
                                    tokens.panel_strong
                                })
                                .stroke(egui::Stroke::new(
                                    1.0,
                                    if checked {
                                        tokens.accent.gamma_multiply(0.75)
                                    } else {
                                        tokens.line
                                    },
                                ))
                                .corner_radius(egui::CornerRadius::same(6))
                                .min_size(egui::vec2(chip_w, chip_h)),
                        );
                        let box_rect = egui::Rect::from_center_size(
                            egui::pos2(resp.rect.left() + 16.0, resp.rect.center().y),
                            egui::vec2(15.0, 15.0),
                        );
                        if checked {
                            ui.painter().rect_filled(
                                box_rect,
                                egui::CornerRadius::same(3),
                                tokens.accent,
                            );
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                ui.painter(),
                                box_rect.center(),
                                11.0,
                                crate::svg_assets::UiIcon::Check,
                                tokens.accent_ink,
                            );
                        } else {
                            ui.painter().rect_stroke(
                                box_rect,
                                egui::CornerRadius::same(3),
                                egui::Stroke::new(1.2, tokens.muted),
                                egui::StrokeKind::Inside,
                            );
                        }
                        ui.painter().text(
                            egui::pos2(box_rect.right() + 7.0, resp.rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            label,
                            font,
                            if checked { tokens.ink } else { tokens.muted },
                        );
                        if resp.clicked() {
                            if checked {
                                state.status_filter.retain(|s| *s != status);
                            } else if !state.status_filter.contains(&status) {
                                state.status_filter.push(status);
                            }
                        }
                    }
                    ui.label(
                        egui::RichText::new(format!("{total_filtered} / {total} words"))
                            .small()
                            .color(tokens.muted),
                    );
                    // "+ Add word" button: inline right only while the
                    // current wrapped line has room for it (see the
                    // remaining-width check above the row).
                    if ui.available_size_before_wrap().x
                        >= add_word_w + ui.spacing().item_spacing.x
                    {
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| add_word_button(ui),
                        );
                    } else {
                        stacked_add_word = true;
                    }
                });
                if stacked_add_word {
                    ui.horizontal(|ui| {
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| add_word_button(ui),
                        );
                    });
                }
            });
            ui.add_space(8.0);

            let cols = vocab_columns(ui.available_width());
            // Column header row (panel_strong band, production thead). Painted
            // full-width: a Frame sizes to content, which collapsed the
            // flexible example column in practice (band ended mid-card).
            {
                let avail_w = ui.available_width();
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(avail_w, 30.0), egui::Sense::hover());
                let p = ui.painter().clone();
                p.rect_filled(rect, egui::CornerRadius::same(6), tokens.panel_strong);
                let font = egui::FontId::proportional(12.0);
                let y = rect.center().y;
                let mut x = rect.left();
                for (label, w) in [
                    (app.t("vocab.thWord"), cols.word),
                    (app.t("vocab.thStatus"), cols.status),
                    (app.t("vocab.thTranslation"), cols.translation),
                ] {
                    p.text(
                        egui::pos2(x, y),
                        egui::Align2::LEFT_CENTER,
                        label,
                        font.clone(),
                        tokens.muted,
                    );
                    x += w;
                }
                if cols.example > 0.0 {
                p.text(
                    egui::pos2(x, y),
                    egui::Align2::LEFT_CENTER,
                    app.t("vocab.thExample"),
                    font.clone(),
                    tokens.muted,
                );
                }
                p.text(
                    egui::pos2(rect.right() - cols.actions / 2.0, y),
                    egui::Align2::CENTER_CENTER,
                    app.t("vocab.thActions"),
                    font,
                    tokens.muted,
                );
            }
            ui.add_space(4.0);

            // Manual rows: fixed cells + flexible example + icon actions (viewport-culled, no hard cap).
            let list_max_h = ui.available_height().max(160.0);
            let mut next_armed_delete = state.armed_delete_key.clone();
            let rows_slice: &[VocabRow] = &state.cached_rows;
            egui::ScrollArea::vertical()
                .id_salt("vocab-list")
                .auto_shrink([false, false])
                .max_height(list_max_h)
                .show_viewport(ui, |ui, viewport| {
                    if rows_slice.is_empty() {
                        ui.label(app.t("vocab.empty"));
                        return;
                    }
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let total_row_w = ui.available_width();
                    let min_row_h = if cols.btn >= 30.0 { 72.0 } else { 40.0 };
                    let mut cursor_y = 0.0_f32;
                    for (row_idx, row) in rows_slice.iter().enumerate() {
                        let example_w = cols.example;
                        let lines = estimated_lines(&row.translation, cols.translation, 7.0).max(
                            if example_w > 0.0 {
                                estimated_lines(&row.example, example_w, 6.0)
                            } else {
                                1
                            },
                        );
                        let row_h = (lines as f32 * 19.0 + 12.0).max(min_row_h);
                        let slot_h = row_h + 12.0 + if row_idx > 0 { 1.0 } else { 0.0 };
                        let row_visible = cursor_y + slot_h >= viewport.top() - 120.0
                            && cursor_y <= viewport.bottom() + 120.0;
                        cursor_y += slot_h;
                        if !row_visible {
                            ui.add_space(slot_h);
                            continue;
                        }
                        if row_idx > 0 {
                            let (sep_rect, _) = ui.allocate_exact_size(
                                egui::vec2(total_row_w, 1.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(
                                sep_rect,
                                egui::CornerRadius::ZERO,
                                tokens.line.gamma_multiply(0.6),
                            );
                        }
                        ui.add_space(6.0);
                        let is_selected =
                            app.selected_word_key.as_deref() == Some(row.key.as_str());
                        let armed = next_armed_delete.as_deref() == Some(row.key.as_str());
                        let status_color = match row.status {
                            VocabStatus::New => tokens.red,
                            VocabStatus::Learning => tokens.amber,
                            VocabStatus::Known => tokens.green,
                            VocabStatus::Ignored => tokens.muted,
                        };
                        ui.horizontal(|ui| {
                            // Zero item spacing so cells start exactly at the
                            // painted header band's COL_* offsets.
                            ui.spacing_mut().item_spacing.x = 0.0;
                            // Word cell (plain bold label; click selects the entry).
                            ui.allocate_ui_with_layout(
                                egui::vec2(cols.word, row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let marker = if is_selected { "› " } else { "" };
                                    let word_color = if is_selected {
                                        tokens.accent
                                    } else {
                                        tokens.ink
                                    };
                                    let word_text = egui::RichText::new(format!(
                                        "{marker}{}",
                                        truncate(&row.word, 30)
                                    ))
                                    .size(15.0)
                                    .strong().font(crate::app::heading_font(15.0, &app.data.prefs.theme))
                                    .color(word_color);
                                    let response = ui.add(
                                        egui::Label::new(word_text)
                                            .truncate()
                                            .sense(egui::Sense::click()),
                                    );
                                    // Pad to the nominal column width: inside
                                    // the scroll area the row's
                                    // allocate_ui_with_layout cells advance
                                    // the cursor by their CONTENT width
                                    // (measured: the word cell collapsed to
                                    // the text width), which shifted every
                                    // later column left of its header. The
                                    // trailing spacer makes the cell's
                                    // content width match cols.word either way.
                                    ui.add_space(
                                        (cols.word - response.rect.width()).max(0.0),
                                    );
                                    if response.clicked() {
                                        clicked_key = Some(row.key.clone());
                                    }
                                },
                            );
                            // Status pill, centered in its column (transparent
                            // fill, colored border/text). Lead with half the
                            // slack left by the measured text width.
                            ui.allocate_ui_with_layout(
                                egui::vec2(cols.status, row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let pill_label = status_label(app, row.status);
                                    let pill_font = egui::FontId::proportional(if cols.btn < 30.0 {
                                        12.0
                                    } else {
                                        14.0
                                    });
                                    let pill_pad = if cols.btn < 30.0 { 12.0 } else { 18.0 };
                                    let text_w = ui
                                        .painter()
                                        .layout_no_wrap(pill_label.clone(), pill_font.clone(), status_color)
                                        .size()
                                        .x;
                                    let slack =
                                        ((cols.status - text_w - pill_pad) / 2.0).max(0.0);
                                    ui.add_space(slack);
                                    // Painted at a fixed height: a Frame here
                                    // stretches to the full row height.
                                    let pill_w = text_w + pill_pad;
                                    let (pill_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(pill_w, 26.0),
                                        egui::Sense::hover(),
                                    );
                                    let painter = ui.painter();
                                    painter.rect_stroke(
                                        pill_rect,
                                        egui::CornerRadius::same(6),
                                        egui::Stroke::new(1.0, status_color),
                                        egui::StrokeKind::Inside,
                                    );
                                    painter.text(
                                        pill_rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        pill_label,
                                        pill_font,
                                        status_color,
                                    );
                                    // Trailing slack (see the word cell):
                                    // pads the cell content back out to
                                    // cols.status so later columns stay under
                                    // their headers.
                                    ui.add_space(slack);
                                },
                            );
                            // Translation cell (bold, wraps within the column, vertically centered).
                            ui.allocate_ui_with_layout(
                                egui::vec2(cols.translation, row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let mut translation_text =
                                        egui::RichText::new(row.translation.clone())
                                            .strong()
                                            .color(tokens.ink);
                                    if cols.btn < 30.0 {
                                        translation_text = translation_text.size(13.0);
                                    }
                                    let response = ui
                                        .add(egui::Label::new(translation_text).wrap())
                                        .on_hover_text(truncate(&row.translation, 200));
                                    // Pad to cols.translation (see word cell);
                                    // zero when the label wrapped full-width.
                                    ui.add_space(
                                        (cols.translation - response.rect.width()).max(0.0),
                                    );
                                },
                            );
                            // Example cell (flexible width computed above, wraps, vertically centered).
                            if cols.example > 0.0 {
                            ui.allocate_ui_with_layout(
                                egui::vec2(example_w, row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add_space(10.0);
                                    let response = ui
                                        .add(
                                            egui::Label::new(
                                                egui::RichText::new(row.example.clone())
                                                    .size(13.0)
                                                    .color(tokens.muted),
                                            )
                                            .wrap(),
                                        )
                                        .on_hover_text(truncate(&row.example, 400));
                                    // Pad to the computed example width (see
                                    // word cell) so the actions stay pinned
                                    // to the card's right edge.
                                    ui.add_space(
                                        (example_w - 10.0 - response.rect.width()).max(0.0),
                                    );
                                },
                            );
                            }
                            // Actions cell: 7 production icons in a 4+3 two-row grid on desktop,
                            // or compact 4-icon single row on narrow mobile widths.
                            ui.allocate_ui_with_layout(
                                egui::vec2(cols.actions, row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let gap = if cols.btn < 28.0 { 3.0 } else { 4.0 };
                                    let calm_fg = tokens.ink.gamma_multiply(0.80);
                                    let learn_active = row.status == VocabStatus::Learning;
                                    let known_active = row.status == VocabStatus::Known;
                                    let ignored_active = row.status == VocabStatus::Ignored;
                                    if cols.btn >= 30.0 {
                                        let grid_w = 4.0 * cols.btn + 3.0 * gap;
                                        ui.add_space((cols.actions - grid_w).max(0.0));
                                        ui.vertical(|ui| {
                                            ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = gap;
                                                if icon_button(
                                                    ui,
                                                    tokens.panel_strong,
                                                    tokens.line,
                                                    calm_fg,
                                                    crate::svg_assets::UiIcon::Edit,
                                                    cols.btn,
                                                )
                                                .on_hover_text("Edit")
                                                .clicked()
                                                {
                                                    clicked_key = Some(row.key.clone());
                                                }
                                                if icon_button(
                                                    ui,
                                                    tokens.panel_strong,
                                                    tokens.line,
                                                    calm_fg,
                                                    crate::svg_assets::UiIcon::Speaker,
                                                    cols.btn,
                                                )
                                                .on_hover_text("Speak")
                                                .clicked()
                                                {
                                                    speak_request =
                                                        Some((row.word.clone(), lang.clone()));
                                                }
                                                if icon_button(
                                                    ui,
                                                    tokens.panel_strong,
                                                    tokens.line,
                                                    calm_fg,
                                                    crate::svg_assets::UiIcon::Video,
                                                    cols.btn,
                                                )
                                                .on_hover_text("YouGlish")
                                                .clicked()
                                                {
                                                    dictionary_url_to_open = Some(format!(
                                                        "https://youglish.com/pronounce/{}/{}",
                                                        percent_encode(&row.word),
                                                        youglish_lang_name(&lang)
                                                    ));
                                                }
                                                if icon_button(
                                                    ui,
                                                    if learn_active {
                                                        tokens.blue.gamma_multiply(0.16)
                                                    } else {
                                                        tokens.panel_strong
                                                    },
                                                    if learn_active {
                                                        tokens.blue
                                                    } else {
                                                        tokens.line
                                                    },
                                                    if learn_active {
                                                        tokens.blue
                                                    } else {
                                                        calm_fg
                                                    },
                                                    crate::svg_assets::UiIcon::Pencil,
                                                    cols.btn,
                                                )
                                                .on_hover_text(app.t("vocab.btnLearning"))
                                                .clicked()
                                                {
                                                    quick_status_request = Some((
                                                        row.key.clone(),
                                                        VocabStatus::Learning,
                                                    ));
                                                }
                                            });
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = gap;
                                                if icon_button(
                                                    ui,
                                                    if known_active {
                                                        tokens.green.gamma_multiply(0.16)
                                                    } else {
                                                        tokens.panel_strong
                                                    },
                                                    if known_active {
                                                        tokens.green
                                                    } else {
                                                        tokens.line
                                                    },
                                                    if known_active {
                                                        tokens.green
                                                    } else {
                                                        calm_fg
                                                    },
                                                    crate::svg_assets::UiIcon::Check,
                                                    cols.btn,
                                                )
                                                .on_hover_text(app.t("vocab.btnKnown"))
                                                .clicked()
                                                {
                                                    quick_status_request = Some((
                                                        row.key.clone(),
                                                        VocabStatus::Known,
                                                    ));
                                                }
                                                if icon_button(
                                                    ui,
                                                    if ignored_active {
                                                        tokens.muted.gamma_multiply(0.20)
                                                    } else {
                                                        tokens.panel_strong
                                                    },
                                                    if ignored_active {
                                                        tokens.muted
                                                    } else {
                                                        tokens.line
                                                    },
                                                    if ignored_active {
                                                        tokens.ink
                                                    } else {
                                                        calm_fg
                                                    },
                                                    crate::svg_assets::UiIcon::EyeOff,
                                                    cols.btn,
                                                )
                                                .on_hover_text(app.t("vocab.btnIgnore"))
                                                .clicked()
                                                {
                                                    quick_status_request = Some((
                                                        row.key.clone(),
                                                        VocabStatus::Ignored,
                                                    ));
                                                }
                                                if armed {
                                                    if ui
                                                        .add(
                                                            egui::Button::new(
                                                                egui::RichText::new("?")
                                                                    .strong()
                                                                    .color(egui::Color32::WHITE),
                                                            )
                                                            .min_size(egui::vec2(
                                                                cols.btn, cols.btn,
                                                            ))
                                                            .fill(tokens.red),
                                                        )
                                                        .on_hover_text(app.t("vocab.btnDelete"))
                                                        .clicked()
                                                    {
                                                        confirmed_delete_key =
                                                            Some(row.key.clone());
                                                    }
                                                } else if delete_icon_button(ui, &tokens, cols.btn)
                                                    .on_hover_text(app.t("vocab.btnDelete"))
                                                    .clicked()
                                                {
                                                    next_armed_delete = Some(row.key.clone());
                                                }
                                            });
                                        });
                                    } else {
                                        ui.spacing_mut().item_spacing.x = gap;
                                        ui.add_space(
                                            (cols.actions - (4.0 * cols.btn + 3.0 * gap)).max(0.0),
                                        );
                                        if icon_button(
                                            ui,
                                            tokens.panel_strong,
                                            tokens.line,
                                            calm_fg,
                                            crate::svg_assets::UiIcon::Edit,
                                            cols.btn,
                                        )
                                        .on_hover_text("Edit")
                                        .clicked()
                                        {
                                            clicked_key = Some(row.key.clone());
                                        }
                                        if icon_button(
                                            ui,
                                            tokens.panel_strong,
                                            tokens.line,
                                            calm_fg,
                                            crate::svg_assets::UiIcon::Speaker,
                                            cols.btn,
                                        )
                                        .on_hover_text("Speak")
                                        .clicked()
                                        {
                                            speak_request = Some((row.word.clone(), lang.clone()));
                                        }
                                        if icon_button(
                                            ui,
                                            tokens.panel_strong,
                                            tokens.line,
                                            calm_fg,
                                            crate::svg_assets::UiIcon::Book,
                                            cols.btn,
                                        )
                                        .on_hover_text("Dictionary")
                                        .clicked()
                                        {
                                            let url = if dictionary_template.trim().is_empty() {
                                                format!(
                                                    "https://{}.wiktionary.org/wiki/{}",
                                                    percent_encode(&lang),
                                                    percent_encode(&row.word)
                                                )
                                            } else {
                                                dictionary_template.replace(
                                                    "{{word}}",
                                                    &percent_encode(&row.word),
                                                )
                                            };
                                            dictionary_url_to_open = Some(url);
                                        }
                                        if armed {
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("?")
                                                            .strong()
                                                            .color(egui::Color32::WHITE),
                                                    )
                                                    .min_size(egui::vec2(cols.btn, cols.btn))
                                                    .fill(tokens.red),
                                                )
                                                .on_hover_text(app.t("vocab.btnDelete"))
                                                .clicked()
                                            {
                                                confirmed_delete_key = Some(row.key.clone());
                                            }
                                        } else if delete_icon_button(ui, &tokens, cols.btn)
                                            .on_hover_text(app.t("vocab.btnDelete"))
                                            .clicked()
                                        {
                                            next_armed_delete = Some(row.key.clone());
                                        }
                                    }
                                },
                            );
                        });
                        ui.add_space(6.0);
                    }
                });
            state.armed_delete_key = next_armed_delete;
            let _ = total_filtered;
        });

    if let Some(key) = clicked_key {
        state.armed_delete_key = None;
        state.adding = false;
        state.editor_open = true;
        app.selected_word_key = Some(key);
    }
    if add_word_clicked {
        state.adding = true;
        state.editor_open = true;
        state.clear_editor();
        state.last_synced_key = None;
        app.selected_word_key = None;
    }
    if export_txt_clicked {
        let txt = build_visible_txt(&state.cached_rows);
        let export_count = state.cached_rows.len();
        #[cfg(not(target_os = "android"))]
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name("vocabulary.txt")
            .add_filter("Text", &["txt"])
            .save_file()
        {
            match std::fs::write(&path, txt) {
                Ok(()) => app.set_status(format!("Exported {export_count} words to TXT.")),
                Err(e) => app.set_status(format!("Export failed: {e}")),
            }
        }
        #[cfg(target_os = "android")]
        {
            if !crate::android_jni::create_document_picker_for(
                "vocab-export-txt",
                "vocabulary.txt",
                "text/plain",
            ) {
                app.set_status("Could not open the save dialog.");
            }
        }
    }
    if export_anki_clicked {
        let tsv = build_visible_anki_tsv(&state.cached_rows);
        let export_count = state.cached_rows.len();
        #[cfg(not(target_os = "android"))]
        if let Some(path) = rfd::FileDialog::new()
            .set_file_name("vocabulary-anki.tsv")
            .add_filter("Anki TSV", &["tsv", "txt"])
            .save_file()
        {
            match std::fs::write(&path, tsv) {
                Ok(()) => app.set_status(format!("Exported {export_count} words to Anki TSV.")),
                Err(e) => app.set_status(format!("Export failed: {e}")),
            }
        }
        #[cfg(target_os = "android")]
        {
            if !crate::android_jni::create_document_picker_for(
                "vocab-export-anki",
                "vocabulary-anki.tsv",
                "text/tab-separated-values",
            ) {
                app.set_status("Could not open the save dialog.");
            }
        }
    }
    if let Some((q_key, q_status)) = quick_status_request {
        let mut prev: Option<VocabStatus> = None;
        {
            let profile = app.data.profile_mut();
            if let Some(target) = profile.vocab.get_mut(&q_key) {
                prev = Some(target.status);
                target.status = q_status;
                if q_status == VocabStatus::Learning
                    && prev == Some(VocabStatus::New)
                    && target.learning_started_at.is_empty()
                {
                    target.learning_started_at = now_iso();
                }
                target.updated_at = now_iso();
            }
        }
        app.save();
        if prev.is_some_and(|p| p != q_status) && app.data.prefs.status_sounds_enabled {
            crate::tts::play_status_sound(q_status);
        }
    }
    if let Some(url) = dictionary_url_to_open {
        crate::views::reader::open_url(&url);
    }
    if let Some((word, speak_lang)) = speak_request {
        #[cfg(not(target_os = "android"))]
        {
            if app.data.prefs.use_edge_tts && app.data.prefs.online_auto_allowed() {
                let rate = crate::tts::tts_rate_percent(&app.data.prefs.tts_rate).to_string();
                crate::tts::speak_word_async(word, speak_lang, rate, true);
            } else {
                app.set_status("Online Edge TTS is disabled or offline mode is active.");
            }
        }
        #[cfg(target_os = "android")]
        {
            if let Err(e) = crate::tts::speak_android(&word, &speak_lang, &app.data.prefs.tts_rate)
            {
                app.set_status(format!("Text-to-speech failed: {e}"));
            }
        }
    }
    if let Some(key) = confirmed_delete_key {
        let word_display = app
            .data
            .profile()
            .and_then(|p| p.vocab.get(&key))
            .map(|e| {
                if e.word.is_empty() {
                    key.clone()
                } else {
                    e.word.clone()
                }
            })
            .unwrap_or_else(|| key.clone());
        app.data.profile_mut().vocab.remove(&key);
        if app.selected_word_key.as_deref() == Some(key.as_str()) {
            app.selected_word_key = None;
        }
        state.armed_delete_key = None;
        app.save();
        app.set_status(format!("Deleted: {word_display}"));
    }

    ui.add_space(12.0);

    // --- Detail / editor for the selected entry ---------------------------
    // Sync editor buffers when the selection (or language profile) changes;
    // add mode owns the buffers, so it is never synced over.
    let sync_id = app
        .selected_word_key
        .as_ref()
        .map(|key| format!("{lang}:{key}"));
    if !state.adding && state.last_synced_key != sync_id {
        state.last_synced_key = sync_id.clone();
        state.clear_editor();
        if let (Some(key), Some(profile)) = (&app.selected_word_key, app.data.profile()) {
            if let Some(entry) = profile.vocab.get(key) {
                state.editor_article = entry.article.clone();
                state.editor_translation = entry.translation.clone();
                state.editor_note = entry.note.clone();
                state.editor_example = entry.example.clone();
                state.editor_image_url = entry.image_url.clone();
            }
        }
    }

    // Snapshot of the selected entry for rendering (no borrow held in widgets).
    let selected: Option<(String, WordEntry)> = match (&app.selected_word_key, app.data.profile()) {
        (Some(key), Some(profile)) => profile
            .vocab
            .get(key)
            .map(|entry| (key.clone(), entry.clone())),
        _ => None,
    };
    let selected_for_apply = selected.clone();

    // --- Modal Edit / Add Word window (replaces fixed bottom panel) --------
    let mut pending_status: Option<VocabStatus> = None;
    let mut save_clicked = false;
    let mut ignore_clicked = false;
    let mut delete_clicked = false;
    let mut add_save_clicked = false;
    let mut add_cancel_clicked = false;
    let mut modal_open = state.editor_open && (state.adding || selected.is_some());
    if modal_open {
        let win_title = if state.adding {
            app.t("vocab.addWordTitle")
        } else {
            tr_fallback(app, "vocab.editWordTitle", "Edit word")
        };
        egui::Window::new(win_title)
            .open(&mut modal_open)
            .collapsible(false)
            .resizable(false)
            .default_width(440.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ui.ctx(), |ui| {
                let screen = ui.ctx().content_rect();
                ui.set_width((screen.width() - 48.0).clamp(260.0, 420.0));
                egui::ScrollArea::vertical()
                    .id_salt("vocab-editor-modal-scroll")
                    .max_height((screen.height() - 96.0).max(200.0))
                    .show(ui, |ui| {
                let edit_entry = if state.adding {
                    None
                } else {
                    selected.as_ref()
                };
                if state.adding {
                    ui.label(app.t("vocab.addWordLabel"));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.editor_word)
                            .desired_width(ui.available_width()),
                    );
                } else if let Some((key, entry)) = edit_entry {
                    let word_display = if entry.word.is_empty() {
                        key.clone()
                    } else {
                        entry.word.clone()
                    };
                    ui.label(
                        egui::RichText::new(word_display)
                            .size(18.0)
                            .strong()
                            .font(crate::app::heading_font(18.0, &app.data.prefs.theme))
                            .color(tokens.ink),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        for status in VocabStatus::all() {
                            let is_entry_status = entry.status == status;
                            if ui
                                .selectable_label(is_entry_status, status_label(app, status))
                                .clicked()
                            {
                                pending_status = Some(status);
                            }
                        }
                    });
                }

                let article_label = tr_fallback(app, "reader.articleLabel", "Article");
                ui.label(article_label);
                ui.add(
                    egui::TextEdit::singleline(&mut state.editor_article)
                        .hint_text(tr_fallback(
                            app,
                            "reader.articlePlaceholder",
                            "e.g. der / die / das",
                        ))
                        .desired_width(ui.available_width()),
                );
                ui.label(app.t("vocab.thTranslation"));
                ui.add(
                    egui::TextEdit::singleline(&mut state.editor_translation)
                        .desired_width(ui.available_width()),
                );
                ui.label("Note");
                ui.add(
                    egui::TextEdit::multiline(&mut state.editor_note)
                        .desired_rows(2)
                        .desired_width(ui.available_width()),
                );
                ui.label(app.t("vocab.thExample"));
                ui.add(
                    egui::TextEdit::multiline(&mut state.editor_example)
                        .desired_rows(3)
                        .desired_width(ui.available_width()),
                );
                ui.label("Image URL");
                ui.add(
                    egui::TextEdit::singleline(&mut state.editor_image_url)
                        .hint_text("https://…")
                        .desired_width(ui.available_width()),
                );
                ui.add_space(8.0);
                if state.adding {
                    ui.horizontal(|ui| {
                        if ui.button(app.t("vocab.editWordConfirm")).clicked() {
                            add_save_clicked = true;
                        }
                        if ui.button("Cancel").clicked() {
                            add_cancel_clicked = true;
                        }
                    });
                } else if let Some((_, entry)) = edit_entry {
                    let next_display = if entry.next_date.is_empty() {
                        "—"
                    } else {
                        entry.next_date.as_str()
                    };
                    ui.label(
                        egui::RichText::new(format!(
                            "Next: {} · rep {} · interval {}d · EF {:.2} · S {:.1} · D {:.1}",
                            next_display,
                            entry.repetition,
                            entry.interval,
                            entry.efactor,
                            entry.stability,
                            entry.difficulty,
                        ))
                        .weak()
                        .small(),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(app.t("vocab.editWordConfirm"))
                                        .strong()
                                        .color(tokens.accent_ink),
                                )
                                .fill(tokens.accent),
                            )
                            .clicked()
                        {
                            save_clicked = true;
                        }
                        if ui.button(app.t("vocab.btnIgnore")).clicked() {
                            ignore_clicked = true;
                        }
                        if ui
                            .button(egui::RichText::new(app.t("vocab.btnDelete")).color(tokens.red))
                            .clicked()
                        {
                            delete_clicked = true;
                        }
                    });
                }
                    });
            });
    }
    if !modal_open {
        state.editor_open = false;
        state.adding = false;
    }

    // --- Apply add-mode actions ---------------------------------------------
    if add_cancel_clicked {
        state.adding = false;
        state.editor_open = false;
        state.clear_editor();
        return;
    }
    if add_save_clicked {
        let word = state.editor_word.trim().to_string();
        let key = tokenizer::vocabulary_word_key(&word, &lang);
        if word.is_empty() || key.is_empty() {
            app.set_status("Enter a word to add");
            return;
        }
        let exists = app
            .data
            .profile()
            .map(|profile| profile.vocab.contains_key(&key))
            .unwrap_or(false);
        if exists {
            state.adding = false;
            state.last_synced_key = None;
            state.clear_editor();
            app.selected_word_key = Some(key);
            app.set_status(format!("Already in vocabulary: {word} (opened for editing)."));
            return;
        }
        let now = now_iso();
        let mut entry = WordEntry::default();
        entry.word = word.clone();
        entry.article = state.editor_article.trim().to_string();
        entry.translation = state.editor_translation.clone();
        entry.note = state.editor_note.clone();
        entry.example = state.editor_example.clone();
        entry.image_url = state.editor_image_url.trim().to_string();
        entry.status = VocabStatus::New;
        entry.added_at = now.clone();
        entry.updated_at = now;
        app.data.profile_mut().vocab.insert(key.clone(), entry);
        app.save();
        state.adding = false;
        state.editor_open = false;
        state.last_synced_key = None;
        state.clear_editor();
        app.selected_word_key = Some(key);
        app.set_status(format!("Added: {word}"));
        return;
    }

    let Some((key, entry)) = selected_for_apply else {
        return;
    };
    let word_display = if entry.word.is_empty() {
        key.clone()
    } else {
        entry.word.clone()
    };

    // --- Apply actions (widgets are done; mutate via profile_mut) ----------
    if delete_clicked {
        app.data.profile_mut().vocab.remove(&key);
        app.selected_word_key = None;
        state.last_synced_key = None;
        state.editor_open = false;
        state.clear_editor();
        app.save();
        app.set_status(format!("Deleted: {word_display}"));
        return;
    }

    if save_clicked {
        let article = state.editor_article.trim().to_string();
        let translation = state.editor_translation.clone();
        let note = state.editor_note.clone();
        let example = state.editor_example.clone();
        let image_url = state.editor_image_url.trim().to_string();
        let profile = app.data.profile_mut();
        if let Some(target) = profile.vocab.get_mut(&key) {
            if target.translation != translation {
                let cleared_auto =
                    translation.trim().is_empty() && !target.translation.trim().is_empty();
                target.translation_source.clear();
                target.translation_language.clear();
                target.translation_auto_rejected = cleared_auto;
            }
            target.article = article;
            target.translation = translation;
            target.note = note;
            target.example = example;
            target.image_url = image_url;
            target.updated_at = now_iso();
        }
        app.save();
        state.editor_open = false;
        app.set_status(format!("Saved: {word_display}"));
        return;
    }

    let new_status = if ignore_clicked {
        Some(VocabStatus::Ignored)
    } else {
        pending_status
    };
    if let Some(new_status) = new_status {
        let mut previous_status: Option<VocabStatus> = None;
        let profile = app.data.profile_mut();
        if let Some(target) = profile.vocab.get_mut(&key) {
            let previous = target.status;
            previous_status = Some(previous);
            target.status = new_status;
            if new_status == VocabStatus::Learning
                && previous == VocabStatus::New
                && target.learning_started_at.is_empty()
            {
                target.learning_started_at = now_iso();
            }
            target.updated_at = now_iso();
        }
        app.save();
        if previous_status.map_or(false, |previous| previous != new_status)
            && app.data.prefs.status_sounds_enabled
        {
            crate::tts::play_status_sound(new_status);
        }
        app.set_status(format!("{word_display}: {}", status_label(app, new_status)));
    }
}

fn empty_or_dash(value: &str) -> &str {
    if value.is_empty() {
        "—"
    } else {
        value
    }
}
