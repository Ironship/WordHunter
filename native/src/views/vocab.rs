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

struct VocabUiState {
    search: String,
    /// Selected book ID for Word Source filter; `None` = all texts.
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
    editor_status: VocabStatus,
    editor_translation: String,
    editor_note: String,
    editor_example: String,
    editor_image_url: String,
    editor_original: String,
    editor_confirm_close: bool,
    editor_confirm_delete: bool,
    /// Inline table translation edit drafts keyed by vocab key.
    inline_tx_drafts: std::collections::HashMap<String, String>,
    /// Debounced inline translation save queue: `(key, value, deadline)`.
    inline_tx_debounce: Option<(String, String, std::time::Instant)>,
    /// Key whose inline edit was persisted via `save_without_vocab_rev()` while focused
    /// (triggers `app.save()` / re-sort once blurred).
    inline_tx_dirty_blur: Option<String>,
    /// Measured mobile stacked-card heights keyed by vocab key for stable scroll culling.
    mobile_card_heights: std::collections::HashMap<String, f32>,
    mobile_card_width_bucket: i32,
    mobile_card_rev: u64,
    /// Whether the collapsible mobile filter/export drawer in the Vocabulary header is expanded.
    mobile_filters_open: bool,
    /// Pending background auto-translation worker triggered by quick status click.
    auto_tx_rx: Option<std::sync::mpsc::Receiver<(String, String, String, Result<String, String>)>>,
    /// Wikipedia image picker state inside the Vocab edit/add modal.
    img_picker_open: bool,
    img_picker_loading: bool,
    img_picker_error: bool,
    img_picker_candidates: Vec<String>,
    img_picker_rx: Option<std::sync::mpsc::Receiver<Result<Vec<String>, String>>>,
    #[cfg(target_os = "android")]
    img_upload_rx: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    last_draft_data_rev: u64,
    /// Cached normalized token set + lowercased content for the selected source book.
    source_token_cache: Option<(String, usize, String, std::collections::HashSet<String>, String)>,
    /// `"{lang}:{key}"` of the entry the editor buffers were loaded from.
    last_synced_key: Option<String>,
    /// Row whose delete button was clicked once (two-step confirm); the
    /// second click on the same row deletes the entry.
    armed_delete_key: Option<String>,
    /// Cached filtered rows & counts keyed by `(lang, data_rev, search, source, status_filter)`.
    cached_sig: Option<(String, u64, String, Option<String>, Vec<VocabStatus>)>,
    cached_counts: [usize; 4],
    cached_total: usize,
    cached_source_books: Vec<(String, String)>,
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
            editor_status: VocabStatus::New,
            editor_translation: String::new(),
            editor_note: String::new(),
            editor_example: String::new(),
            editor_image_url: String::new(),
            editor_original: String::new(),
            editor_confirm_close: false,
            editor_confirm_delete: false,
            inline_tx_drafts: std::collections::HashMap::new(),
            inline_tx_debounce: None,
            inline_tx_dirty_blur: None,
            mobile_card_heights: std::collections::HashMap::new(),
            mobile_card_width_bucket: 0,
            mobile_card_rev: 0,
            mobile_filters_open: false,
            auto_tx_rx: None,
            img_picker_open: false,
            img_picker_loading: false,
            img_picker_error: false,
            img_picker_candidates: Vec::new(),
            img_picker_rx: None,
            #[cfg(target_os = "android")]
            img_upload_rx: None,
            last_draft_data_rev: 0,
            source_token_cache: None,
            last_synced_key: None,
            armed_delete_key: None,
            cached_sig: None,
            cached_counts: [0; 4],
            cached_total: 0,
            cached_source_books: Vec::new(),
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
        self.editor_status = VocabStatus::New;
        self.editor_translation.clear();
        self.editor_note.clear();
        self.editor_example.clear();
        self.editor_image_url.clear();
        self.editor_confirm_close = false;
        self.editor_confirm_delete = false;
        self.editor_original = self.editor_snapshot();
    }

    fn editor_snapshot(&self) -> String {
        [
            self.editor_word.as_str(),
            self.editor_article.as_str(),
            self.editor_status.as_str(),
            self.editor_translation.as_str(),
            self.editor_note.as_str(),
            self.editor_example.as_str(),
            self.editor_image_url.as_str(),
        ]
        .join("\u{1f}")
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

/// Fold common Latin diacritics and lowercase for accent-insensitive search.
fn fold_search_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars().flat_map(|c| c.to_lowercase()) {
        let mapped = match ch {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
            'ć' | 'č' | 'ç' | 'ĉ' | 'ċ' => 'c',
            'ď' | 'đ' => 'd',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
            'ğ' | 'ĝ' | 'ġ' | 'ģ' => 'g',
            'ĥ' | 'ħ' => 'h',
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
            'ĵ' => 'j',
            'ķ' => 'k',
            'ĺ' | 'ļ' | 'ľ' | 'ł' => 'l',
            'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
            'ŕ' | 'ŗ' | 'ř' => 'r',
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
            'ţ' | 'ť' | 'ŧ' | 'ț' => 't',
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
            'ŵ' => 'w',
            'ý' | 'ÿ' | 'ŷ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            'ß' => {
                out.push_str("ss");
                continue;
            }
            other => other,
        };
        out.push(mapped);
    }
    out
}

#[derive(Debug, Clone)]
struct VocabRow {
    key: String,
    word: String,
    article: String,
    headword: String,
    status: VocabStatus,
    translation: String,
    example: String,
    updated_at: String,
    encounter_count: u32,
    learning_started_at: String,
    added_at: String,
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

/// Touch-friendly pill button with a leading cached SVG icon and short label.
fn icon_pill_button(
    ui: &mut egui::Ui,
    fill: egui::Color32,
    stroke: egui::Color32,
    fg: egui::Color32,
    icon: crate::svg_assets::UiIcon,
    label: &str,
    height: f32,
) -> egui::Response {
    let font = egui::FontId::proportional(12.5);
    let icon_sz = 15.0;
    let gap = 5.0;
    let pad_x = 10.0;
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), fg)
        .size()
        .x;
    let width = (pad_x * 2.0 + icon_sz + gap + text_w).max(height);
    let response = ui.add(
        egui::Button::new("")
            .min_size(egui::vec2(width, height))
            .fill(fill)
            .stroke(egui::Stroke::new(1.0, stroke))
            .corner_radius(egui::CornerRadius::same(8)),
    );
    let cy = response.rect.center().y;
    let start_x = response.rect.center().x - (icon_sz + gap + text_w) * 0.5;
    crate::svg_assets::paint_icon_at(
        ui.ctx(),
        ui.painter(),
        egui::pos2(start_x + icon_sz * 0.5, cy),
        icon_sz,
        icon,
        fg,
    );
    ui.painter().text(
        egui::pos2(start_x + icon_sz + gap, cy),
        egui::Align2::LEFT_CENTER,
        label,
        font,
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
            .stroke(crate::app::glass_card_stroke(tokens)),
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
    let primary = code
        .trim()
        .to_ascii_lowercase()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_string();
    match primary.as_str() {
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
    let mut headwords: Vec<String> = rows.iter().map(|r| r.headword.clone()).collect();
    headwords.sort_by_key(|a| a.to_lowercase());
    let mut out = String::new();
    for hw in headwords {
        out.push_str(&hw);
        out.push('\n');
    }
    out
}

/// Classic-compatible Anki TSV: `Word\tTranslation\tContext\tArticle` (never status!).
fn build_visible_anki_tsv(rows: &[VocabRow]) -> String {
    let mut out = String::from(
        "#separator:tab\n#html:false\n#columns:Word\tTranslation\tContext\tArticle\n",
    );
    for r in rows {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            clean_tsv_cell(&r.word),
            clean_tsv_cell(&r.translation),
            clean_tsv_cell(&r.example),
            clean_tsv_cell(&r.article),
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
            && !state.img_picker_open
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
        crate::app::paint_search_slash_badge(ui, resp.rect, tokens);
    });
}

/// Header word-source dropdown (label above the combo).
fn vocab_source_field(
    ui: &mut egui::Ui,
    app: &WordHunterApp,
    tokens: &crate::app::ThemeTokens,
    state: &mut VocabUiState,
    source_books: &[(String, String)],
) {
    ui.vertical(|ui| {
        ui.label(
            egui::RichText::new(app.t("vocab.wordSource"))
                .small()
                .strong()
                .color(tokens.muted),
        );
        let selected_label = state
            .source_filter
            .as_deref()
            .and_then(|id| source_books.iter().find(|(bid, _)| bid == id).map(|(_, t)| t.clone()))
            .unwrap_or_else(|| app.t("vocab.allTexts"));
        let mut chosen: Option<Option<String>> = None;
        let combo_w = ui.available_width().clamp(120.0, 200.0);
        egui::ComboBox::from_id_salt("vocab-source-filter")
            .width(combo_w)
            .selected_text(selected_label)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(state.source_filter.is_none(), app.t("vocab.allTexts"))
                    .clicked()
                {
                    chosen = Some(None);
                }
                for (book_id, title) in source_books {
                    if ui
                        .selectable_label(
                            state.source_filter.as_deref() == Some(book_id.as_str()),
                            title.clone(),
                        )
                        .clicked()
                    {
                        chosen = Some(Some(book_id.clone()));
                    }
                }
            });
        if let Some(choice) = chosen {
            state.source_filter = choice;
        }
    });
}

/// Render the 4 status filter checkboxes (`New`, `Learning`, `Known`, `Ignored`).
fn vocab_status_filter_chips(
    ui: &mut egui::Ui,
    app: &WordHunterApp,
    tokens: &crate::app::ThemeTokens,
    state: &mut VocabUiState,
    compact: bool,
) {
    let font_sz = if compact { 12.0 } else { 13.0 };
    let box_sz = if compact { 14.0 } else { 15.0 };
    let box_inset = if compact { 13.0 } else { 16.0 };
    let text_gap = if compact { 6.0 } else { 7.0 };
    let trail_pad = if compact { 14.0 } else { 18.0 };
    let check_sz = if compact { 10.0 } else { 11.0 };
    let chip_h = if compact {
        28.0
    } else if cfg!(target_os = "android") {
        36.0
    } else {
        30.0
    };
    for status in VocabStatus::all() {
        let checked = state.status_filter.contains(&status);
        let label = status_label(app, status);
        let font = crate::app::semibold_font(font_sz, &app.data.prefs.theme);
        let text_w = ui
            .painter()
            .layout_no_wrap(label.clone(), font.clone(), tokens.ink)
            .size()
            .x;
        let chip_w = box_sz + text_gap + text_w + trail_pad;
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
            egui::pos2(resp.rect.left() + box_inset, resp.rect.center().y),
            egui::vec2(box_sz, box_sz),
        );
        if checked {
            ui.painter()
                .rect_filled(box_rect, egui::CornerRadius::same(3), tokens.accent);
            crate::svg_assets::paint_icon_at(
                ui.ctx(),
                ui.painter(),
                box_rect.center(),
                check_sz,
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
            egui::pos2(box_rect.right() + text_gap, resp.rect.center().y),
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

/// Close any open Vocabulary modal on Android Back / desktop Escape.
pub fn has_open_modal() -> bool {
    let state = lock_state();
    state.editor_open || state.img_picker_open
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn try_close_modal_on_back() -> bool {
    let mut state = lock_state();
    if state.img_picker_open {
        state.img_picker_open = false;
        state.img_picker_loading = false;
        state.img_picker_rx = None;
        return true;
    }
    if state.editor_confirm_close {
        state.editor_confirm_close = false;
        return true;
    }
    if state.editor_open {
        let dirty = state.editor_snapshot() != state.editor_original;
        if dirty {
            state.editor_confirm_close = true;
        } else {
            state.editor_open = false;
            state.adding = false;
            state.last_synced_key = None;
            state.clear_editor();
        }
        return true;
    }
    false
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let mut state = lock_state();
    if let Some(rx) = state.auto_tx_rx.as_ref() {
        match rx.try_recv() {
            Ok((tx_lang, tx_key, target_code, res)) => {
                state.auto_tx_rx = None;
                if let Ok(translated) = res {
                    let trimmed = translated.trim().to_string();
                    if !trimmed.is_empty() {
                        if let Some(entry) = app
                            .data
                            .profiles
                            .get_mut(&tx_lang)
                            .and_then(|p| p.vocab.get_mut(&tx_key))
                        {
                            if !entry.translation_auto_rejected {
                                entry.translation = trimmed;
                                entry.translation_source = "auto".to_string();
                                entry.translation_language = target_code;
                                entry.updated_at = now_iso();
                                state.inline_tx_drafts.remove(&tx_key);
                                app.save();
                            }
                        }
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                state.auto_tx_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ui.ctx().request_repaint_after_secs(0.1);
            }
        }
    }
    if let Some(rx) = state.img_picker_rx.as_ref() {
        match rx.try_recv() {
            Ok(Ok(urls)) => {
                state.img_picker_rx = None;
                state.img_picker_loading = false;
                state.img_picker_candidates = urls;
                state.img_picker_error = false;
            }
            Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                state.img_picker_rx = None;
                state.img_picker_loading = false;
                state.img_picker_error = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ui.ctx().request_repaint_after_secs(0.1);
            }
        }
    }
    #[cfg(target_os = "android")]
    {
        if let Some(Ok(uri)) = crate::android_jni::poll_document_picker_for("vocab-word-image") {
            state.img_upload_rx = Some(
                crate::views::flashcards::spawn_android_word_image_upload(uri),
            );
            ui.ctx().request_repaint_after_secs(0.15);
        }
        if let Some(rx) = state.img_upload_rx.as_ref() {
            match rx.try_recv() {
                Ok(Ok(data_url)) => {
                    state.img_upload_rx = None;
                    state.editor_image_url = data_url;
                    state.img_picker_open = false;
                }
                Ok(Err(e)) => {
                    state.img_upload_rx = None;
                    app.set_status(e);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    state.img_upload_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after_secs(0.1);
                }
            }
        }
    }
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);

    // Page title/eyebrow come from the app shell header.

    let profile_key = app.current_lang();
    let iso_lang = crate::model::effective_learning_language(&app.data.prefs);
    let base_lang = iso_lang
        .split(['-', '_'])
        .next()
        .unwrap_or(iso_lang.as_str())
        .to_ascii_lowercase();
    let offline_tx_dict = app.data.prefs.offline_translator
        && app.data.prefs.argos_as_dict
        && matches!(
            app.data.prefs.translation_provider.as_str(),
            "offline" | "argos"
        );
    let mut quick_translate_word: Option<String> = None;
    if state.last_lang != profile_key || state.last_reset_epoch != app.reset_epoch {
        state.last_lang = profile_key.clone();
        state.last_reset_epoch = app.reset_epoch;
        state.source_filter = None;
        state.source_token_cache = None;
        state.inline_tx_drafts.clear();
        state.inline_tx_debounce = None;
        state.inline_tx_dirty_blur = None;
        state.armed_delete_key = None;
        state.editor_open = false;
        state.adding = false;
        state.editor_confirm_close = false;
        state.editor_confirm_delete = false;
        state.img_picker_open = false;
        state.img_picker_loading = false;
        state.img_picker_rx = None;
        state.mobile_card_heights.clear();
        state.cached_sig = None;
    }
    if state.last_draft_data_rev != app.data_rev {
        state.last_draft_data_rev = app.data_rev;
        let focused = ui.ctx().memory(|m| m.focused());
        state.inline_tx_drafts.retain(|k, _| {
            focused == Some(egui::Id::unique(("vocab-inline-tx", k.as_str())))
        });
    }
    let cache_sig = (
        profile_key.clone(),
        app.data_rev,
        state.search.clone(),
        state.source_filter.clone(),
        state.status_filter.clone(),
    );
    if state.cached_sig.as_ref() != Some(&cache_sig) {
        let profile = app.data.profiles.get(&profile_key);
        let (counts, total) = match profile {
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
        let hidden_builtins: std::collections::HashSet<&str> = profile
            .map(|p| p.hidden_built_in_books.iter().map(|s| s.as_str()).collect())
            .unwrap_or_default();
        let mut source_books: Vec<(String, String)> = crate::starter_books::for_lang(&profile_key)
            .into_iter()
            .filter(|b| !hidden_builtins.contains(b.id.as_str()))
            .map(|b| (b.id.clone(), b.title.clone()))
            .collect();
        for t in &app.data.texts {
            if t.language.trim().is_empty() || t.language.eq_ignore_ascii_case(&profile_key) {
                source_books.push((t.id.clone(), t.title.clone()));
            }
        }
        source_books.sort_by_key(|(_, title)| title.to_lowercase());

        // Cached normalized token set + lowercased content for the selected book.
        let active_source_filter = state.source_filter.clone();
        let active_source_cache: Option<(std::collections::HashSet<String>, String)> =
            active_source_filter.as_ref().and_then(|wanted_id| {
                let content_opt: Option<std::borrow::Cow<'_, str>> =
                    if let Some(t) = app.data.text(wanted_id) {
                        Some(std::borrow::Cow::Borrowed(t.content.as_str()))
                    } else {
                        crate::starter_books::text_for(wanted_id)
                            .map(|arc| std::borrow::Cow::Owned(arc.to_string()))
                    };
                let content = content_opt?;
                let clen = content.len();
                let algo = &app.data.prefs.word_detection_algorithm;
                let hit = state
                    .source_token_cache
                    .as_ref()
                    .is_some_and(|(id, len, a, _, _)| id == wanted_id && *len == clen && a == algo);
                if !hit {
                    let mut set = std::collections::HashSet::new();
                    tokenizer::for_each_token(&content, &iso_lang, Some(algo.as_str()), |kind, tok| {
                        if kind == tokenizer::TokenKind::Word {
                            set.insert(tokenizer::vocabulary_word_key(tok, &iso_lang));
                        }
                    });
                    let folded = fold_search_text(&content);
                    state.source_token_cache =
                        Some((wanted_id.clone(), clen, algo.clone(), set, folded));
                }
                state
                    .source_token_cache
                    .as_ref()
                    .map(|(_, _, _, set, folded)| (set.clone(), folded.clone()))
            });

        let variants: Vec<String> = tokenizer::normalize_search_variants(&state.search)
            .into_iter()
            .map(|v| fold_search_text(&v))
            .filter(|v| !v.is_empty())
            .collect();
        let mut rows: Vec<VocabRow> = Vec::new();
        if let Some(profile) = profile {
            for (key, entry) in &profile.vocab {
                if !state.status_filter.contains(&entry.status) {
                    continue;
                }
                if let Some((tokens_in_book, content_folded)) = &active_source_cache {
                    let matches_book = if key.contains(char::is_whitespace) {
                        let needle = fold_search_text(key);
                        !needle.is_empty() && content_folded.contains(&needle)
                    } else {
                        tokens_in_book.contains(key)
                    };
                    if !matches_book {
                        continue;
                    }
                }
                let raw_word = if entry.word.is_empty() {
                    key.clone()
                } else {
                    entry.word.clone()
                };
                let headword = crate::views::flashcards::format_headword(&raw_word, &entry.article);
                if !variants.is_empty() {
                    let hay_key = fold_search_text(key);
                    let hay_word = fold_search_text(&headword);
                    let hay_translation = fold_search_text(&entry.translation);
                    let hay_note = fold_search_text(&entry.note);
                    let matched = variants.iter().any(|v| {
                        hay_key.contains(v.as_str())
                            || hay_word.contains(v.as_str())
                            || hay_translation.contains(v.as_str())
                            || hay_note.contains(v.as_str())
                    });
                    if !matched {
                        continue;
                    }
                }
                let display_example = {
                    let ctx = entry.primary_context();
                    if !ctx.is_empty() {
                        ctx.to_string()
                    } else {
                        entry.note.clone()
                    }
                };
                rows.push(VocabRow {
                    key: key.clone(),
                    word: raw_word,
                    article: entry.article.clone(),
                    headword,
                    status: entry.status,
                    translation: entry.translation.clone(),
                    example: display_example,
                    updated_at: entry.updated_at.clone(),
                    encounter_count: entry.encounter_count,
                    learning_started_at: entry.learning_started_at.clone(),
                    added_at: entry.added_at.clone(),
                });
            }
        }
        // Default sort: updated_at descending (newest activity first).
        rows.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.headword.to_lowercase().cmp(&b.headword.to_lowercase()))
        });
        state.cached_counts = counts;
        state.cached_total = total;
        state.cached_source_books = source_books;
        state.cached_rows = rows;
        state.cached_sig = Some(cache_sig);
    }
    let counts = state.cached_counts;
    let total = state.cached_total;
    let source_titles = state.cached_source_books.clone();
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
    let mut inline_tx_commit: Option<(String, String)> = None;
    let mut inline_tx_blur_commit = false;
    let mut inline_tx_focused_key: Option<String> = None;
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
    let compact_vocab = app.compact_layout || ui.available_width() < 560.0;
    let vocab_margin = if compact_vocab {
        egui::Margin::symmetric(10, 8)
    } else {
        egui::Margin::same(16)
    };
    let vocab_card = crate::app::card_frame(&tokens, 8, vocab_margin)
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
            if compact_vocab {
                let filters_active = state.source_filter.is_some()
                    || state.status_filter.len() < VocabStatus::all().len();
                let export_txt_tip =
                    tr_fallback(app, "vocab.exportTxt", "Export visible words to TXT");
                let export_anki_tip =
                    tr_fallback(app, "vocab.exportAnki", "Export visible words to Anki (TSV)");
                // Single compact top row: inline Search + [v] Filters/Export + [+] Add word
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let controls_w = 32.0 + 32.0 + 14.0;
                    let search_w = (ui.available_width() - controls_w).max(110.0);
                    let search_id = ui.make_persistent_id("vocab-search-input");
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut state.search)
                            .id(search_id)
                            .hint_text(app.t("vocab.searchPlaceholder"))
                            .margin(egui::Margin {
                                left: 8,
                                right: 8,
                                top: 5,
                                bottom: 5,
                            })
                            .desired_width(search_w),
                    );
                    if !state.editor_open
                        && !state.img_picker_open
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
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("+")
                                        .size(18.0)
                                        .strong()
                                        .color(tokens.accent_ink),
                                )
                                .fill(tokens.accent)
                                .corner_radius(egui::CornerRadius::same(8))
                                .min_size(egui::vec2(32.0, 32.0)),
                            )
                            .on_hover_text(app.t("vocab.addWord"))
                            .clicked()
                        {
                            add_word_clicked = true;
                        }
                        let filter_fill = if filters_active {
                            tokens.accent.gamma_multiply(0.18)
                        } else {
                            egui::Color32::TRANSPARENT
                        };
                        let filter_stroke = if filters_active {
                            egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.75))
                        } else {
                            crate::app::glass_card_stroke(&tokens)
                        };
                        let chevron_resp = ui
                            .add(
                                egui::Button::new("")
                                    .corner_radius(egui::CornerRadius::same(16))
                                    .min_size(egui::vec2(32.0, 32.0))
                                    .fill(filter_fill)
                                    .stroke(filter_stroke),
                            )
                            .on_hover_text(tr_fallback(
                                app,
                                "library.showFilters",
                                "Filters",
                            ));
                        crate::svg_assets::paint_icon_at(
                            ui.ctx(),
                            ui.painter(),
                            chevron_resp.rect.center(),
                            15.0,
                            if state.mobile_filters_open {
                                crate::svg_assets::UiIcon::ChevronUp
                            } else {
                                crate::svg_assets::UiIcon::ChevronDown
                            },
                            if filters_active {
                                tokens.accent
                            } else {
                                tokens.ink
                            },
                        );
                        if chevron_resp.clicked() {
                            state.mobile_filters_open = !state.mobile_filters_open;
                        }
                    });
                });
                if state.mobile_filters_open {
                    ui.add_space(6.0);
                    vocab_source_field(ui, app, &tokens, &mut state, &source_titles);
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 5.0);
                        vocab_status_filter_chips(ui, app, &tokens, &mut state, true);
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("{total_filtered} / {total}"))
                                .small()
                                .color(tokens.muted),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if icon_pill_button(
                                ui,
                                tokens.panel_strong,
                                tokens.line,
                                tokens.ink,
                                crate::svg_assets::UiIcon::Cards,
                                "Anki",
                                30.0,
                            )
                            .on_hover_text(&export_anki_tip)
                            .clicked()
                            {
                                export_anki_clicked = true;
                            }
                            if icon_pill_button(
                                ui,
                                tokens.panel_strong,
                                tokens.line,
                                tokens.ink,
                                crate::svg_assets::UiIcon::FileText,
                                "TXT",
                                30.0,
                            )
                            .on_hover_text(&export_txt_tip)
                            .clicked()
                            {
                                export_txt_clicked = true;
                            }
                        });
                    });
                }
                ui.add_space(6.0);
            } else {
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
                    let export_txt_tip = tr_fallback(
                        app,
                        "vocab.exportTxt",
                        "Export visible words to TXT",
                    );
                    let export_anki_tip = tr_fallback(
                        app,
                        "vocab.exportAnki",
                        "Export visible words to Anki (TSV)",
                    );
                    let stack_export = ui.available_width() < 420.0;
                    if stack_export {
                        vocab_source_field(ui, app, &tokens, &mut state, &source_titles);
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if icon_pill_button(
                                ui,
                                tokens.panel_strong,
                                tokens.line,
                                tokens.ink,
                                crate::svg_assets::UiIcon::FileText,
                                "TXT",
                                36.0,
                            )
                            .on_hover_text(&export_txt_tip)
                            .clicked()
                            {
                                export_txt_clicked = true;
                            }
                            if icon_pill_button(
                                ui,
                                tokens.panel_strong,
                                tokens.line,
                                tokens.ink,
                                crate::svg_assets::UiIcon::Cards,
                                "Anki",
                                36.0,
                            )
                            .on_hover_text(&export_anki_tip)
                            .clicked()
                            {
                                export_anki_clicked = true;
                            }
                        });
                    } else {
                        ui.horizontal(|ui| {
                            vocab_source_field(ui, app, &tokens, &mut state, &source_titles);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::BOTTOM), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if icon_pill_button(
                                    ui,
                                    tokens.panel_strong,
                                    tokens.line,
                                    tokens.ink,
                                    crate::svg_assets::UiIcon::Cards,
                                    "Anki",
                                    36.0,
                                )
                                .on_hover_text(&export_anki_tip)
                                .clicked()
                                {
                                    export_anki_clicked = true;
                                }
                                if icon_pill_button(
                                    ui,
                                    tokens.panel_strong,
                                    tokens.line,
                                    tokens.ink,
                                    crate::svg_assets::UiIcon::FileText,
                                    "TXT",
                                    36.0,
                                )
                                .on_hover_text(&export_txt_tip)
                                .clicked()
                                {
                                    export_txt_clicked = true;
                                }
                            });
                        });
                    }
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
                                        egui::RichText::new(tr_fallback(
                                            app,
                                            "vocab.exportVisible",
                                            "Export",
                                        ))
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
                                        .on_hover_text(tr_fallback(
                                            app,
                                            "vocab.exportTxt",
                                            "Export visible words to TXT",
                                        ))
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
                                        .on_hover_text(tr_fallback(
                                            app,
                                            "vocab.exportAnki",
                                            "Export visible words to Anki (TSV)",
                                        ))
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
                        .font(crate::app::semibold_font(12.5, &app.data.prefs.theme))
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
                    vocab_status_filter_chips(ui, app, &tokens, &mut state, false);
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
            }

            let avail_w_vocab = ui.available_width();
            let mobile_cards = avail_w_vocab < 560.0;
            let cols = vocab_columns(avail_w_vocab);
            // Column header row (desktop/tablet table only; hidden for stacked mobile cards).
            if !mobile_cards {
                let avail_w = ui.available_width();
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(avail_w, 30.0), egui::Sense::hover());
                let p = ui.painter().clone();
                p.rect_filled(rect, egui::CornerRadius::same(6), tokens.panel_strong);
                let font = crate::app::semibold_font(12.5, &app.data.prefs.theme);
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

            // Manual rows (or stacked Pocket mobile cards below 560px), viewport-culled.
            let list_max_h = ui.available_height().max(160.0);
    let mut next_armed_delete = state.armed_delete_key.clone();
    let mut inline_tx_drafts_local = state.inline_tx_drafts.clone();
    let mut next_tx_debounce = state.inline_tx_debounce.clone();
    let mut mobile_card_heights_local = std::mem::take(&mut state.mobile_card_heights);
    let mut next_mobile_bucket = state.mobile_card_width_bucket;
    let mut next_mobile_rev = state.mobile_card_rev;
    let mut row_action_note: Option<String> = None;
    let _ = &mut row_action_note;
    let rows_slice: &[VocabRow] = &state.cached_rows;
            egui::ScrollArea::vertical()
                .id_salt("vocab-list")
                .auto_shrink([false, false])
                .max_height(list_max_h)
                .show_viewport(ui, |ui, viewport| {
                    if rows_slice.is_empty() {
                        let empty_key = if total == 0 {
                            "vocab.empty"
                        } else {
                            "vocab.noResults"
                        };
                        ui.label(tr_fallback(app, empty_key, "No words match."));
                        return;
                    }
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let total_row_w = ui.available_width();
                    let w_bucket = (total_row_w / 16.0).round() as i32;
                    if w_bucket != next_mobile_bucket || app.data_rev != next_mobile_rev {
                        mobile_card_heights_local.clear();
                        next_mobile_bucket = w_bucket;
                        next_mobile_rev = app.data_rev;
                    }
                    let inner_card_w = (total_row_w - 22.0).max(200.0);
                    let min_row_h = 72.0;
                    let mut cursor_y = 0.0_f32;
                    for (row_idx, row) in rows_slice.iter().enumerate() {
                        if mobile_cards {
                            let btn_rows_extra = if inner_card_w < 404.0 { 46.0 } else { 0.0 };
                            let ex_extra = if row.example.is_empty() {
                                0.0
                            } else {
                                (estimated_lines(&row.example, inner_card_w, 6.2) as f32 * 16.0) + 6.0
                            };
                            let fallback_h = 192.0 + btn_rows_extra + ex_extra;
                            let est_h = mobile_card_heights_local
                                .get(&row.key)
                                .copied()
                                .unwrap_or(fallback_h);
                            let visible = cursor_y + est_h >= viewport.top() - 180.0
                                && cursor_y <= viewport.bottom() + 180.0;
                            cursor_y += est_h + 8.0;
                            if !visible {
                                ui.add_space(est_h + 8.0);
                                continue;
                            }
                            let is_selected =
                                app.selected_word_key.as_deref() == Some(row.key.as_str());
                            let is_session = app.is_session_added(&profile_key, &row.key);
                            let armed = next_armed_delete.as_deref() == Some(row.key.as_str());
                            let (status_color, status_soft) = match row.status {
                                VocabStatus::New => (tokens.amber, tokens.amber_soft),
                                VocabStatus::Learning => (tokens.blue, tokens.blue_soft),
                                VocabStatus::Known => (tokens.green, tokens.green_soft),
                                VocabStatus::Ignored => (tokens.muted, tokens.panel_strong),
                            };
                            let today_days =
                                crate::model::iso_to_days(&crate::model::today_iso()).unwrap_or(0);
                            let start_iso = if !row.learning_started_at.is_empty() {
                                &row.learning_started_at
                            } else {
                                &row.added_at
                            };
                            let elapsed_days = start_iso
                                .get(..10)
                                .and_then(crate::model::iso_to_days)
                                .map(|d| today_days - d)
                                .unwrap_or(0);
                            let ready_for_known = row.encounter_count >= 5
                                && elapsed_days >= 14
                                && row.status == VocabStatus::Learning;
                            let card_frame = egui::Frame::new()
                                .fill(if is_selected {
                                    tokens.accent.gamma_multiply(0.10)
                                } else if is_session {
                                    tokens.accent.gamma_multiply(0.06)
                                } else {
                                    tokens.panel_strong
                                })
                                .stroke(crate::app::glass_card_stroke(&tokens))
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(egui::Margin::same(10))
                                .show(ui, |ui| {
                                    ui.set_width(inner_card_w);
                                    ui.horizontal_wrapped(|ui| {
                                        let word_max_w = (inner_card_w - 110.0).max(110.0);
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(word_max_w, 0.0),
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                let word_resp = ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(truncate(&row.headword, 28))
                                                            .font(crate::app::heading_font(
                                                                16.0,
                                                                &app.data.prefs.theme,
                                                            ))
                                                            .color(tokens.ink),
                                                    )
                                                    .truncate()
                                                    .sense(egui::Sense::click()),
                                                );
                                                if ready_for_known {
                                                    ui.label(
                                                        egui::RichText::new(tr_fallback(
                                                            app,
                                                            "vocab.readyForKnown",
                                                            "Ready for Known",
                                                        ))
                                                        .size(10.0)
                                                        .color(tokens.green),
                                                    );
                                                }
                                                if word_resp.clicked() {
                                                    clicked_key = Some(row.key.clone());
                                                }
                                            },
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                egui::Frame::new()
                                                    .fill(status_soft)
                                                    .stroke(egui::Stroke::new(
                                                        1.0,
                                                        crate::app::blend_color(
                                                            tokens.line,
                                                            status_color,
                                                            0.42,
                                                        ),
                                                    ))
                                                    .corner_radius(egui::CornerRadius::same(10))
                                                    .inner_margin(egui::Margin::symmetric(8, 2))
                                                    .show(ui, |ui| {
                                                        ui.label(
                                                            egui::RichText::new(status_label(app, row.status))
                                                                .font(crate::app::semibold_font(
                                                                    12.0,
                                                                    &app.data.prefs.theme,
                                                                ))
                                                                .color(status_color),
                                                        );
                                                    });
                                            },
                                        );
                                    });
                                    ui.add_space(6.0);
                                    let live_tx = app
                                        .data
                                        .profiles
                                        .get(&profile_key)
                                        .and_then(|p| p.vocab.get(&row.key))
                                        .map(|e| e.translation.trim())
                                        .unwrap_or(row.translation.trim());
                                    let draft = inline_tx_drafts_local
                                        .entry(row.key.clone())
                                        .or_insert_with(|| live_tx.to_string());
                                    let tx_frame = if draft.trim().is_empty() {
                                        egui::Frame::new()
                                            .stroke(egui::Stroke::new(1.0, tokens.amber.gamma_multiply(0.6)))
                                            .corner_radius(egui::CornerRadius::same(6))
                                            .inner_margin(egui::Margin::symmetric(6, 4))
                                    } else {
                                        egui::Frame::new()
                                            .stroke(crate::app::glass_card_stroke(&tokens))
                                            .corner_radius(egui::CornerRadius::same(6))
                                            .inner_margin(egui::Margin::symmetric(6, 4))
                                    };
                                    // Explicit unique ID is immune to ScrollArea row culling auto-ID shifts.
                                    let tx_id = egui::Id::unique(("vocab-inline-tx", row.key.as_str()));
                                    let tx_resp = tx_frame
                                        .show(ui, |ui| {
                                            ui.add(
                                                egui::TextEdit::singleline(draft)
                                                    .id(tx_id)
                                                    .frame(egui::Frame::NONE)
                                                    .hint_text(tr_fallback(
                                                        app,
                                                        "vocab.addTranslationPlaceholder",
                                                        "Add translation…",
                                                    ))
                                                    .desired_width(ui.available_width()),
                                            )
                                        })
                                        .inner;
                                    if tx_resp.has_focus() {
                                        inline_tx_focused_key = Some(row.key.clone());
                                    }
                                    if tx_resp.changed() && draft.trim() != live_tx {
                                        next_tx_debounce = Some((
                                            row.key.clone(),
                                            draft.trim().to_string(),
                                            std::time::Instant::now()
                                                + std::time::Duration::from_millis(350),
                                        ));
                                    }
                                    if tx_resp.lost_focus() {
                                        if draft.trim() != live_tx {
                                            next_tx_debounce = None;
                                            inline_tx_commit =
                                                Some((row.key.clone(), draft.trim().to_string()));
                                            inline_tx_blur_commit = true;
                                        } else if state.inline_tx_dirty_blur.as_deref() == Some(row.key.as_str()) {
                                            inline_tx_blur_commit = true;
                                        }
                                    }
                                    if !row.example.is_empty() {
                                        ui.add_space(4.0);
                                        ui.label(
                                            egui::RichText::new(truncate(&row.example, 120))
                                                .small()
                                                .color(tokens.muted),
                                        );
                                    }
                                    ui.add_space(6.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                                        let btn_sz = 40.0;
                                        let calm_fg = tokens.ink.gamma_multiply(0.85);
                                        let edit_label = tr_fallback(
                                            app,
                                            "settings.wordPanelItems.edit",
                                            "Edit",
                                        );
                                        if icon_pill_button(
                                            ui,
                                            tokens.accent.gamma_multiply(0.12),
                                            tokens.accent.gamma_multiply(0.55),
                                            tokens.ink,
                                            crate::svg_assets::UiIcon::Edit,
                                            &edit_label,
                                            btn_sz,
                                        )
                                        .on_hover_text(&edit_label)
                                        .clicked()
                                        {
                                            clicked_key = Some(row.key.clone());
                                        }
                                        if icon_button(ui, tokens.panel, tokens.line, calm_fg, crate::svg_assets::UiIcon::Speaker, btn_sz).on_hover_text(tr_fallback(app, "reader.phraseSpeak", "Speak")).clicked() {
                                            speak_request = Some((row.headword.clone(), iso_lang.clone()));
                                        }
                                        if icon_button(ui, tokens.panel, tokens.line, calm_fg, crate::svg_assets::UiIcon::Video, btn_sz).on_hover_text("YouGlish").clicked() {
                                            dictionary_url_to_open = Some(format!(
                                                "https://youglish.com/pronounce/{}/{}",
                                                percent_encode(&row.word),
                                                youglish_lang_name(&base_lang)
                                            ));
                                        }
                                        if icon_button(ui, tokens.panel, tokens.line, calm_fg, crate::svg_assets::UiIcon::Book, btn_sz).on_hover_text(tr_fallback(app, "settings.wordPanelItems.dictionary", "Dictionary")).clicked() {
                                            if offline_tx_dict {
                                                quick_translate_word = Some(row.word.clone());
                                            } else {
                                                let url = if dictionary_template.trim().is_empty() {
                                                    crate::model::default_dictionary_url(&iso_lang)
                                                        .replace("{{word}}", &percent_encode(&row.word))
                                                } else {
                                                    dictionary_template.replace(
                                                        "{{word}}",
                                                        &percent_encode(&row.word),
                                                    )
                                                };
                                                dictionary_url_to_open = Some(url);
                                            }
                                        }
                                        if icon_button(
                                            ui,
                                            if row.status == VocabStatus::Learning { tokens.blue.gamma_multiply(0.18) } else { tokens.panel },
                                            if row.status == VocabStatus::Learning { tokens.blue } else { tokens.line },
                                            if row.status == VocabStatus::Learning { tokens.blue } else { calm_fg },
                                            crate::svg_assets::UiIcon::Pencil,
                                            btn_sz,
                                        ).on_hover_text(app.t("vocab.btnLearning")).clicked() {
                                            quick_status_request = Some((row.key.clone(), VocabStatus::Learning));
                                        }
                                        if icon_button(
                                            ui,
                                            if row.status == VocabStatus::Known { tokens.green.gamma_multiply(0.18) } else { tokens.panel },
                                            if row.status == VocabStatus::Known { tokens.green } else { tokens.line },
                                            if row.status == VocabStatus::Known { tokens.green } else { calm_fg },
                                            crate::svg_assets::UiIcon::Check,
                                            btn_sz,
                                        ).on_hover_text(app.t("vocab.btnKnown")).clicked() {
                                            quick_status_request = Some((row.key.clone(), VocabStatus::Known));
                                        }
                                        if icon_button(
                                            ui,
                                            if row.status == VocabStatus::Ignored { tokens.muted.gamma_multiply(0.18) } else { tokens.panel },
                                            if row.status == VocabStatus::Ignored { tokens.muted } else { tokens.line },
                                            if row.status == VocabStatus::Ignored { tokens.ink } else { calm_fg },
                                            crate::svg_assets::UiIcon::EyeOff,
                                            btn_sz,
                                        ).on_hover_text(app.t("vocab.btnIgnore")).clicked() {
                                            quick_status_request = Some((row.key.clone(), VocabStatus::Ignored));
                                        }
                                        if armed {
                                            if ui.add(egui::Button::new(egui::RichText::new("?").color(egui::Color32::WHITE)).min_size(egui::vec2(btn_sz, btn_sz)).fill(tokens.red)).clicked() {
                                                confirmed_delete_key = Some(row.key.clone());
                                            }
                                        } else if delete_icon_button(ui, &tokens, btn_sz).clicked() {
                                            next_armed_delete = Some(row.key.clone());
                                        }
                                    });
                                });
                            mobile_card_heights_local
                                .insert(row.key.clone(), card_frame.response.rect.height());
                            ui.add_space(8.0);
                            continue;
                        }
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
                        let is_session = app.is_session_added(&profile_key, &row.key);
                        let armed = next_armed_delete.as_deref() == Some(row.key.as_str());
                        let (status_color, status_soft) = match row.status {
                            VocabStatus::New => (tokens.amber, tokens.amber_soft),
                            VocabStatus::Learning => (tokens.blue, tokens.blue_soft),
                            VocabStatus::Known => (tokens.green, tokens.green_soft),
                            VocabStatus::Ignored => (tokens.muted, tokens.panel_strong),
                        };
                        let row_frame = if is_session {
                            egui::Frame::new().fill(tokens.accent.gamma_multiply(0.08))
                        } else {
                            egui::Frame::new()
                        };
                        row_frame.show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            // Word cell (headword + optional WoW "Ready for Known" badge).
                            ui.allocate_ui_with_layout(
                                egui::vec2(cols.word, row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.vertical(|ui| {
                                        let marker = if is_selected { "› " } else { "" };
                                        let word_color = if is_selected {
                                            tokens.accent
                                        } else {
                                            tokens.ink
                                        };
                                        let word_text = egui::RichText::new(format!(
                                            "{marker}{}",
                                            truncate(&row.headword, 30)
                                        ))
                                        .size(15.0)
                                        .strong()
                                        .font(crate::app::heading_font(15.0, &app.data.prefs.theme))
                                        .color(word_color);
                                        let response = ui.add(
                                            egui::Label::new(word_text)
                                                .truncate()
                                                .sense(egui::Sense::click()),
                                        );
                                        let today_days = crate::model::iso_to_days(&crate::model::today_iso()).unwrap_or(0);
                                        let start_iso = if !row.learning_started_at.is_empty() {
                                            &row.learning_started_at
                                        } else {
                                            &row.added_at
                                        };
                                        let elapsed_days = start_iso
                                            .get(..10)
                                            .and_then(crate::model::iso_to_days)
                                            .map(|d| today_days - d)
                                            .unwrap_or(0);
                                        if row.encounter_count >= 5
                                            && elapsed_days >= 14
                                            && row.status == VocabStatus::Learning
                                        {
                                            ui.label(
                                                egui::RichText::new(tr_fallback(
                                                    app,
                                                    "vocab.readyForKnown",
                                                    "Ready for Known",
                                                ))
                                                .size(10.0)
                                                .color(tokens.green),
                                            );
                                        }
                                        if response.clicked() {
                                            clicked_key = Some(row.key.clone());
                                        }
                                    });
                                    let used = ui.min_rect().width().min(cols.word);
                                    ui.add_space((cols.word - used).max(0.0));
                                },
                            );
                            // Status pill, centered in its column.
                            ui.allocate_ui_with_layout(
                                egui::vec2(cols.status, row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let pill_label = status_label(app, row.status);
                                    let pill_font = crate::app::semibold_font(
                                        if cols.btn < 30.0 { 12.0 } else { 13.0 },
                                        &app.data.prefs.theme,
                                    );
                                    let pill_pad = if cols.btn < 30.0 { 12.0 } else { 18.0 };
                                    let text_w = ui
                                        .painter()
                                        .layout_no_wrap(pill_label.clone(), pill_font.clone(), status_color)
                                        .size()
                                        .x;
                                    let slack =
                                        ((cols.status - text_w - pill_pad) / 2.0).max(0.0);
                                    ui.add_space(slack);
                                    let pill_w = text_w + pill_pad;
                                    let (pill_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(pill_w, 26.0),
                                        egui::Sense::hover(),
                                    );
                                    let painter = ui.painter();
                                    painter.rect_filled(
                                        pill_rect,
                                        egui::CornerRadius::same(6),
                                        status_soft,
                                    );
                                    painter.rect_stroke(
                                        pill_rect,
                                        egui::CornerRadius::same(6),
                                        egui::Stroke::new(
                                            1.0,
                                            crate::app::blend_color(
                                                tokens.line,
                                                status_color,
                                                0.42,
                                            ),
                                        ),
                                        egui::StrokeKind::Inside,
                                    );
                                    painter.text(
                                        pill_rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        pill_label,
                                        pill_font,
                                        status_color,
                                    );
                                    ui.add_space(slack);
                                },
                            );
                            // Translation cell (inline editable; blur or Enter auto-saves).
                            ui.allocate_ui_with_layout(
                                egui::vec2(cols.translation, row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let live_tx = app
                                        .data
                                        .profiles
                                        .get(&profile_key)
                                        .and_then(|p| p.vocab.get(&row.key))
                                        .map(|e| e.translation.trim())
                                        .unwrap_or(row.translation.trim());
                                    let draft = inline_tx_drafts_local
                                        .entry(row.key.clone())
                                        .or_insert_with(|| live_tx.to_string());
                                    let is_empty_tx = draft.trim().is_empty();
                                    let frame = egui::Frame::new()
                                        .stroke(if is_empty_tx {
                                            egui::Stroke::new(
                                                1.0,
                                                tokens.amber.gamma_multiply(0.55),
                                            )
                                        } else {
                                            egui::Stroke::NONE
                                        })
                                        .corner_radius(egui::CornerRadius::same(4))
                                        .inner_margin(egui::Margin::symmetric(5, 3));
                                    let tx_id = egui::Id::unique(("vocab-inline-tx", row.key.as_str()));
                                    let frame_resp = frame.show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(draft)
                                                .id(tx_id)
                                                .frame(egui::Frame::NONE)
                                                .hint_text(tr_fallback(
                                                    app,
                                                    "vocab.addTranslationPlaceholder",
                                                    "Add translation…",
                                                ))
                                                .desired_width((cols.translation - 16.0).max(48.0)),
                                        )
                                    });
                                    let tx_resp = frame_resp.inner;
                                    if tx_resp.has_focus() {
                                        inline_tx_focused_key = Some(row.key.clone());
                                    }
                                    let enter = tx_resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if tx_resp.changed() && draft.trim() != live_tx {
                                        next_tx_debounce = Some((
                                            row.key.clone(),
                                            draft.trim().to_string(),
                                            std::time::Instant::now()
                                                + std::time::Duration::from_millis(350),
                                        ));
                                    }
                                    if tx_resp.lost_focus() || enter {
                                        if draft.trim() != live_tx {
                                            next_tx_debounce = None;
                                            inline_tx_commit =
                                                Some((row.key.clone(), draft.trim().to_string()));
                                            inline_tx_blur_commit = true;
                                        } else if state.inline_tx_dirty_blur.as_deref() == Some(row.key.as_str()) {
                                            inline_tx_blur_commit = true;
                                        }
                                    }
                                    ui.add_space(
                                        (cols.translation - frame_resp.response.rect.width())
                                            .max(0.0),
                                    );
                                },
                            );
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
                                        ui.add_space(
                                            (example_w - 10.0 - response.rect.width()).max(0.0),
                                        );
                                    },
                                );
                            }
                            // Actions cell: ALWAYS expose all 7 actions in a 4+3 two-row grid.
                            ui.allocate_ui_with_layout(
                                egui::vec2(cols.actions, row_h),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let gap = if cols.btn < 28.0 { 3.0 } else { 4.0 };
                                    let calm_fg = tokens.ink.gamma_multiply(0.80);
                                    let learn_active = row.status == VocabStatus::Learning;
                                    let known_active = row.status == VocabStatus::Known;
                                    let ignored_active = row.status == VocabStatus::Ignored;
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
                                            .on_hover_text(tr_fallback(
                                                app,
                                                "settings.wordPanelItems.edit",
                                                "Edit",
                                            ))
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
                                            .on_hover_text(tr_fallback(
                                                app,
                                                "reader.phraseSpeak",
                                                "Speak",
                                            ))
                                            .clicked()
                                            {
                                                speak_request =
                                                    Some((row.headword.clone(), iso_lang.clone()));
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
                                                    youglish_lang_name(&base_lang)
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
                                            if icon_button(
                                                ui,
                                                tokens.panel_strong,
                                                tokens.line,
                                                calm_fg,
                                                crate::svg_assets::UiIcon::Book,
                                                cols.btn,
                                            )
                                            .on_hover_text(tr_fallback(
                                                app,
                                                "settings.wordPanelItems.dictionary",
                                                "Dictionary",
                                            ))
                                            .clicked()
                                            {
                                                if offline_tx_dict {
                                                    quick_translate_word = Some(row.word.clone());
                                                } else {
                                                    let url = if dictionary_template.trim().is_empty() {
                                                        crate::model::default_dictionary_url(&iso_lang)
                                                            .replace("{{word}}", &percent_encode(&row.word))
                                                    } else {
                                                        dictionary_template.replace(
                                                            "{{word}}",
                                                            &percent_encode(&row.word),
                                                        )
                                                    };
                                                    dictionary_url_to_open = Some(url);
                                                }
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
                                        });
                                    });
                                },
                            );
                        });
                        });
                        ui.add_space(6.0);
                    }
                });
            state.inline_tx_drafts = inline_tx_drafts_local;
            state.inline_tx_debounce = next_tx_debounce;
            state.armed_delete_key = next_armed_delete;
            state.mobile_card_heights = mobile_card_heights_local;
            state.mobile_card_width_bucket = next_mobile_bucket;
            state.mobile_card_rev = next_mobile_rev;
            let _ = total_filtered;
        });
    crate::app::paint_glass_sheen(ui.painter(), vocab_card.response.rect, 10, &tokens);

    if let Some(word) = quick_translate_word {
        app.open_quick_translator(Some(word));
    }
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
    if inline_tx_commit.is_none() {
        if let Some((ref d_key, ref d_val, deadline)) = state.inline_tx_debounce {
            if std::time::Instant::now() >= deadline {
                inline_tx_commit = Some((d_key.clone(), d_val.clone()));
                state.inline_tx_debounce = None;
            } else {
                ui.ctx().request_repaint_after_secs(0.1);
            }
        }
    }
    if let Some((tx_key, tx_val)) = inline_tx_commit {
        let keep_sort_stable = !inline_tx_blur_commit
            && inline_tx_focused_key.as_deref() == Some(tx_key.as_str());
        if let Some(target) = app
            .data
            .profiles
            .get_mut(&profile_key)
            .and_then(|p| p.vocab.get_mut(&tx_key))
        {
            let cleared_auto = tx_val.is_empty() && !target.translation.trim().is_empty();
            target.translation = tx_val;
            target.translation_source.clear();
            target.translation_language.clear();
            target.translation_auto_rejected = cleared_auto;
            target.updated_at = now_iso();
        }
        if keep_sort_stable {
            state.inline_tx_dirty_blur = Some(tx_key);
            app.save_without_vocab_rev();
        } else {
            state.inline_tx_dirty_blur = None;
            app.save();
        }
        app.set_status("Translation saved.");
    } else if inline_tx_blur_commit && state.inline_tx_dirty_blur.take().is_some() {
        app.save();
    }
    if export_txt_clicked {
        if state.cached_rows.is_empty() {
            app.set_status(tr_fallback(
                app,
                "toast.vocabExportEmpty",
                "No words to export.",
            ));
        } else {
            let filename = format!("wordhunter-vocab-{}.txt", crate::model::today_iso());
            #[cfg(not(target_os = "android"))]
            {
                let txt = build_visible_txt(&state.cached_rows);
                let export_count = state.cached_rows.len();
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name(&filename)
                    .add_filter("Text", &["txt"])
                    .save_file()
                {
                    match crate::store::write_bytes_atomic(&path, txt.as_bytes()) {
                        Ok(()) => app.set_status(format!("Exported {export_count} words to TXT.")),
                        Err(e) => app.set_status(format!("Export failed: {e}")),
                    }
                }
            }
            #[cfg(target_os = "android")]
            {
                if !crate::android_jni::create_document_picker_for(
                    "vocab-export-txt",
                    &filename,
                    "text/plain",
                ) {
                    app.set_status("Could not open the save dialog.");
                }
            }
        }
    }
    if export_anki_clicked {
        if state.cached_rows.is_empty() {
            app.set_status(tr_fallback(
                app,
                "toast.vocabExportEmpty",
                "No words to export.",
            ));
        } else {
            let filename = format!("wordhunter-anki-{}.tsv", crate::model::today_iso());
            #[cfg(not(target_os = "android"))]
            {
                let tsv = build_visible_anki_tsv(&state.cached_rows);
                let export_count = state.cached_rows.len();
                if let Some(path) = rfd::FileDialog::new()
                    .set_file_name(&filename)
                    .add_filter("Anki TSV", &["tsv", "txt"])
                    .save_file()
                {
                    match crate::store::write_bytes_atomic(&path, tsv.as_bytes()) {
                        Ok(()) => {
                            app.set_status(format!("Exported {export_count} words to Anki TSV."))
                        }
                        Err(e) => app.set_status(format!("Export failed: {e}")),
                    }
                }
            }
            #[cfg(target_os = "android")]
            {
                if !crate::android_jni::create_document_picker_for(
                    "vocab-export-anki",
                    &filename,
                    "text/tab-separated-values",
                ) {
                    app.set_status("Could not open the save dialog.");
                }
            }
        }
    }
    if let Some((q_key, q_status)) = quick_status_request {
        let mut changed = false;
        let mut auto_tx_word: Option<String> = None;
        let target_lang = crate::views::reader::effective_translation_target(&app.data.prefs);
        let provider_lower = app.data.prefs.translation_provider.trim().to_ascii_lowercase();
        let can_auto_tx = match provider_lower.as_str() {
            "offline" | "argos" => crate::offline_translator::has_pack_or_pivot(&iso_lang, &target_lang),
            "lmstudio" | "lm_studio" | "lm-studio" => !app.data.prefs.lmstudio_model.trim().is_empty(),
            "deepl" => app.data.prefs.online_auto_allowed() && !app.data.prefs.deepl_api_key.trim().is_empty(),
            _ => app.data.prefs.online_auto_allowed(),
        };
        {
            let profile = app
                .data
                .profiles
                .entry(profile_key.clone())
                .or_insert_with(|| crate::model::Profile::new(&profile_key, &profile_key));
            if let Some(target) = profile.vocab.get_mut(&q_key) {
                changed = crate::srs::set_entry_status(target, q_status) != q_status;
                let stale = !target.translation_source.is_empty()
                    && !target_lang.is_empty()
                    && !target
                        .translation_language
                        .eq_ignore_ascii_case(&target_lang);
                if q_status != VocabStatus::Ignored
                    && (target.translation.trim().is_empty() || stale)
                    && !target.translation_auto_rejected
                    && app.data.prefs.auto_translate_words
                    && can_auto_tx
                    && !target_lang.is_empty()
                {
                    auto_tx_word = Some(if target.word.is_empty() {
                        q_key.clone()
                    } else {
                        target.word.clone()
                    });
                }
            }
        }
        app.save();
        if changed && app.data.prefs.status_sounds_enabled {
            crate::tts::play_status_sound(q_status);
        }
        if let Some(word_to_tx) = auto_tx_word {
            if state.auto_tx_rx.is_none() {
                let provider = app.data.prefs.translation_provider.clone();
                let deepl_key = app.data.prefs.deepl_api_key.clone();
                let lm_endpoint = app.data.prefs.lmstudio_endpoint.clone();
                let lm_model = app.data.prefs.lmstudio_model.clone();
                let src_lang = iso_lang.clone();
                let tx_lang = profile_key.clone();
                let tx_key = q_key.clone();
                let to_lang = target_lang.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                state.auto_tx_rx = Some(rx);
                std::thread::spawn(move || {
                    let res = crate::views::reader::translate_text(
                        &provider,
                        &deepl_key,
                        &lm_endpoint,
                        &lm_model,
                        &word_to_tx,
                        &src_lang,
                        &to_lang,
                    );
                    let _ = tx.send((tx_lang, tx_key, to_lang, res));
                });
                ui.ctx().request_repaint_after_secs(0.1);
            }
        }
    }
    if let Some(url) = dictionary_url_to_open {
        crate::views::reader::open_url(&url);
    }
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
        state.inline_tx_drafts.remove(&key);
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
        .map(|key| format!("{profile_key}:{key}"));
    if !state.adding && state.last_synced_key != sync_id {
        state.last_synced_key = sync_id.clone();
        state.clear_editor();
        if let (Some(key), Some(profile)) =
            (&app.selected_word_key, app.data.profiles.get(&profile_key))
        {
            if let Some(entry) = profile.vocab.get(key) {
                state.editor_word = if entry.word.is_empty() {
                    key.clone()
                } else {
                    entry.word.clone()
                };
                state.editor_article = entry.article.clone();
                state.editor_status = entry.status;
                state.editor_translation = entry.translation.clone();
                state.editor_note = entry.note.clone();
                state.editor_example = entry.primary_context().to_string();
                state.editor_image_url = entry.image_url.clone();
                state.editor_original = state.editor_snapshot();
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
    let mut save_clicked = false;
    let mut ignore_clicked = false;
    let mut delete_clicked = false;
    let mut add_save_clicked = false;
    let mut add_cancel_clicked = false;
    let mut open_img_picker = false;
    let mut modal_open = state.editor_open && (state.adding || selected.is_some());
    if modal_open {
        let win_title = if state.adding {
            app.t("vocab.addWordTitle")
        } else {
            tr_fallback(app, "vocab.editWordTitle", "Edit word")
        };
        let safe = app.modal_safe_rect(ui.ctx());
        let modal_w = (safe.width() - 32.0).clamp(240.0, 420.0);
        let modal_h = (safe.height() - 72.0).max(160.0);
        if let Some(resp) = egui::Window::new(win_title)
            .id(egui::Id::unique("vocab-editor-modal"))
            .open(&mut modal_open)
            .collapsible(false)
            .resizable(false)
            .default_width(modal_w + 20.0)
            .anchor(egui::Align2::CENTER_CENTER, app.modal_center_offset(ui.ctx()))
            .show(ui.ctx(), |ui| {
                ui.set_width(modal_w);
                egui::ScrollArea::vertical()
                    .id_salt("vocab-editor-modal-scroll")
                    .max_height(modal_h)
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
                            .id(egui::Id::unique("vocab-editor-word"))
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        for status in VocabStatus::all() {
                            if ui
                                .selectable_label(
                                    state.editor_status == status,
                                    status_label(app, status),
                                )
                                .clicked()
                            {
                                state.editor_status = status;
                            }
                        }
                    });
                } else if let Some((_key, entry)) = edit_entry {
                    ui.label(app.t("vocab.addWordLabel"));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.editor_word)
                            .id(egui::Id::unique("vocab-editor-word"))
                            .desired_width(ui.available_width()),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        for status in VocabStatus::all() {
                            if ui
                                .selectable_label(
                                    state.editor_status == status,
                                    status_label(app, status),
                                )
                                .clicked()
                            {
                                state.editor_status = status;
                            }
                        }
                    });
                    if entry.encounter_count > 0 || !entry.last_seen_at.is_empty() {
                        let ls = entry
                            .last_seen_at
                            .split('T')
                            .next()
                            .unwrap_or(&entry.last_seen_at);
                        ui.label(
                            egui::RichText::new(
                                tr_fallback(
                                    app,
                                    "vocab.wowHistory",
                                    "Encounters: {n} · Last seen: {date}",
                                )
                                .replace("{n}", &entry.encounter_count.to_string())
                                .replace("{date}", if ls.is_empty() { "—" } else { ls }),
                            )
                            .small()
                            .color(tokens.accent),
                        );
                    }
                }

                let article_label = tr_fallback(app, "reader.articleLabel", "Article");
                ui.label(article_label);
                ui.add(
                    egui::TextEdit::singleline(&mut state.editor_article)
                        .id(egui::Id::unique("vocab-editor-article"))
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
                        .id(egui::Id::unique("vocab-editor-translation"))
                        .desired_width(ui.available_width()),
                );
                ui.label(tr_fallback(app, "reader.noteLabel", "Note"));
                ui.add(
                    egui::TextEdit::multiline(&mut state.editor_note)
                        .id(egui::Id::unique("vocab-editor-note"))
                        .desired_rows(2)
                        .desired_width(ui.available_width()),
                );
                ui.label(app.t("vocab.thExample"));
                ui.add(
                    egui::TextEdit::multiline(&mut state.editor_example)
                        .id(egui::Id::unique("vocab-editor-example"))
                        .desired_rows(3)
                        .desired_width(ui.available_width()),
                );
                ui.label("Image URL");
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut state.editor_image_url)
                            .id(egui::Id::unique("vocab-editor-image-url"))
                            .hint_text("https://…")
                            .desired_width((ui.available_width() - 176.0).max(120.0)),
                    );
                    if ui
                        .add_enabled(
                            !state.editor_word.trim().is_empty(),
                            egui::Button::new(tr_fallback(app, "vocab.addImage", "Find")),
                        )
                        .clicked()
                    {
                        open_img_picker = true;
                    }
                    if ui
                        .button(tr_fallback(app, "vocab.uploadImageBtn", "Upload…"))
                        .clicked()
                    {
                        #[cfg(not(target_os = "android"))]
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif"])
                            .pick_file()
                        {
                            match crate::views::flashcards::encode_uploaded_word_image(&path) {
                                Ok(data_url) => state.editor_image_url = data_url,
                                Err(e) => app.set_status(e),
                            }
                        }
                        #[cfg(target_os = "android")]
                        {
                            if !crate::android_jni::open_document_picker_for(
                                "vocab-word-image",
                                "image/*",
                            ) {
                                app.set_status("Could not open the image picker.");
                            }
                        }
                    }
                });
                ui.add_space(8.0);
                if state.adding {
                    ui.horizontal(|ui| {
                        if ui.button(app.t("vocab.addWordConfirm")).clicked() {
                            add_save_clicked = true;
                        }
                        if ui
                            .button(tr_fallback(app, "editBook.cancel", "Cancel"))
                            .clicked()
                        {
                            add_cancel_clicked = true;
                        }
                    });
                } else if let Some((_, entry)) = edit_entry {
                    let next_display = entry.next_date.split('T').next().unwrap_or("");
                    let next_display = if next_display.is_empty() {
                        "—"
                    } else {
                        next_display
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
                    if state.editor_confirm_delete {
                        ui.label(
                            egui::RichText::new(tr_fallback(
                                app,
                                "vocab.confirmDeleteWord",
                                "Delete this word and its progress?",
                            ))
                            .small()
                            .color(tokens.red),
                        );
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(tr_fallback(
                                            app,
                                            "vocab.btnDelete",
                                            "Delete",
                                        ))
                                        .color(egui::Color32::WHITE),
                                    )
                                    .fill(tokens.red),
                                )
                                .clicked()
                            {
                                delete_clicked = true;
                            }
                            if ui
                                .button(tr_fallback(app, "editBook.cancel", "Cancel"))
                                .clicked()
                            {
                                state.editor_confirm_delete = false;
                            }
                        });
                    } else {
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
                                .button(
                                    egui::RichText::new(app.t("vocab.btnDelete")).color(tokens.red),
                                )
                                .clicked()
                            {
                                state.editor_confirm_delete = true;
                            }
                        });
                    }
                }
                if state.editor_confirm_close {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(tr_fallback(
                                app,
                                "unsavedChanges.message",
                                "Discard unsaved changes?",
                            ))
                            .small()
                            .color(tokens.amber),
                        );
                        if ui
                            .small_button(tr_fallback(app, "unsavedChanges.discard", "Discard"))
                            .clicked()
                        {
                            state.editor_open = false;
                            state.adding = false;
                            state.editor_confirm_close = false;
                            state.last_synced_key = None;
                            state.clear_editor();
                        }
                        if ui
                            .small_button(tr_fallback(app, "reader.pdfKeepEditing", "Keep"))
                            .clicked()
                        {
                            state.editor_confirm_close = false;
                        }
                    });
                }
                crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
                    });
            })
        {
            if !state.img_picker_open {
                crate::app::bring_modal_to_front(ui.ctx(), resp.response.layer_id);
            }
        }
    }
    if open_img_picker && !state.editor_word.trim().is_empty() {
        if app.data.prefs.offline_only {
            state.img_picker_open = true;
            state.img_picker_loading = false;
            state.img_picker_error = false;
            state.img_picker_candidates.clear();
            app.set_status("Offline-only mode: online image search is off. You can still upload your own image.");
        } else {
            state.img_picker_open = true;
            state.img_picker_loading = true;
            state.img_picker_error = false;
            state.img_picker_candidates.clear();
            let query = state.editor_word.trim().to_string();
            let q_lang = iso_lang.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            state.img_picker_rx = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(crate::views::flashcards::fetch_wikipedia_image_candidates(
                    &query, &q_lang,
                ));
            });
            ui.ctx().request_repaint_after_secs(0.1);
        }
    }
    if state.img_picker_open {
        let mut open = state.img_picker_open;
        let outcome = crate::views::flashcards::show_image_picker_window(
            ui.ctx(),
            &mut open,
            &tr_fallback(app, "vocab.addImage", "Add image"),
            &tr_fallback(app, "editBook.cancel", "Cancel"),
            &tr_fallback(app, "vocab.uploadOwnImage", "Upload own image"),
            &tr_fallback(app, "flashcards.selectImage", "Select"),
            &tr_fallback(app, "flashcards.clickToSave", "Click to save"),
            state.img_picker_loading,
            state.img_picker_error,
            &state.img_picker_candidates,
        );
        state.img_picker_open = open;
        match outcome {
            crate::views::flashcards::ImagePickerOutcome::Pick(url) => {
                state.editor_image_url = url;
                state.img_picker_open = false;
            }
            crate::views::flashcards::ImagePickerOutcome::Cancel => {
                state.img_picker_open = false;
            }
            crate::views::flashcards::ImagePickerOutcome::UploadLocal => {
                #[cfg(not(target_os = "android"))]
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif"])
                    .pick_file()
                {
                    match crate::views::flashcards::encode_uploaded_word_image(&path) {
                        Ok(data_url) => {
                            state.editor_image_url = data_url;
                            state.img_picker_open = false;
                        }
                        Err(e) => app.set_status(e),
                    }
                }
                #[cfg(target_os = "android")]
                {
                    if !crate::android_jni::open_document_picker_for("vocab-word-image", "image/*") {
                        app.set_status("Could not open the image picker.");
                    }
                }
            }
            crate::views::flashcards::ImagePickerOutcome::None => {}
        }
    }
    if state.editor_open && !state.img_picker_open {
        let (ctrl_s, plain_enter) = ui.ctx().input(|i| {
            let cs = (i.modifiers.ctrl || i.modifiers.command || i.modifiers.mac_cmd)
                && !i.modifiers.alt
                && i.key_pressed(egui::Key::S);
            let pe = !i.modifiers.ctrl
                && !i.modifiers.alt
                && !i.modifiers.shift
                && i.key_pressed(egui::Key::Enter)
                && !ui.ctx().egui_wants_keyboard_input();
            (cs, pe)
        });
        if ctrl_s || plain_enter {
            if state.adding {
                add_save_clicked = true;
            } else {
                save_clicked = true;
            }
        }
    }
    if state.editor_open && !state.img_picker_open && !ui.ctx().egui_wants_keyboard_input() {
        ui.ctx().input(|i| {
            let plain = !i.modifiers.ctrl && !i.modifiers.alt && !i.modifiers.shift;
            if plain && i.key_pressed(egui::Key::Num1) {
                state.editor_status = VocabStatus::New;
            } else if plain && i.key_pressed(egui::Key::Num2) {
                state.editor_status = VocabStatus::Learning;
            } else if plain && i.key_pressed(egui::Key::Num3) {
                state.editor_status = VocabStatus::Known;
            } else if plain && i.key_pressed(egui::Key::Num4) {
                state.editor_status = VocabStatus::Ignored;
            }
        });
    }
    if state.editor_open && !modal_open {
        let dirty = state.editor_snapshot() != state.editor_original;
        if dirty && !state.editor_confirm_close {
            state.editor_confirm_close = true;
        } else {
            state.editor_open = false;
            state.adding = false;
            state.editor_confirm_close = false;
            state.last_synced_key = None;
            state.clear_editor();
        }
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
        let key = tokenizer::vocabulary_word_key(&word, &iso_lang);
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
        entry.set_primary_example(state.editor_example.clone());
        entry.image_url = state.editor_image_url.trim().to_string();
        let chosen_status = state.editor_status;
        crate::srs::set_entry_status(&mut entry, chosen_status);
        entry.added_at = now.clone();
        entry.updated_at = now;
        app.data
            .profiles
            .entry(profile_key.clone())
            .or_insert_with(|| crate::model::Profile::new(&profile_key, &profile_key))
            .vocab
            .insert(key.clone(), entry);
        app.save();
        if app.data.prefs.status_sounds_enabled {
            crate::tts::play_status_sound(chosen_status);
        }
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
        state.inline_tx_drafts.remove(&key);
        app.selected_word_key = None;
        state.last_synced_key = None;
        state.editor_open = false;
        state.clear_editor();
        app.save();
        app.set_status(format!("Deleted: {word_display}"));
        return;
    }

    if save_clicked {
        let new_word = state.editor_word.trim().to_string();
        let new_key = if new_word.is_empty() {
            key.clone()
        } else {
            tokenizer::vocabulary_word_key(&new_word, &iso_lang)
        };
        if !new_word.is_empty() && new_key.is_empty() {
            let msg = app.t("vocab.wordRequired");
            app.set_status(msg);
            return;
        }
        let article = state.editor_article.trim().to_string();
        let translation = state.editor_translation.clone();
        let note = state.editor_note.clone();
        let example = state.editor_example.clone();
        let image_url = state.editor_image_url.trim().to_string();
        let chosen_status = state.editor_status;
        let mut status_changed = false;
        let mut rename_conflict = false;
        {
            let profile = app
                .data
                .profiles
                .entry(profile_key.clone())
                .or_insert_with(|| crate::model::Profile::new(&profile_key, &profile_key));
            if new_key != key && profile.vocab.contains_key(&new_key) {
                rename_conflict = true;
            } else if let Some(mut target) = profile.vocab.remove(&key) {
                if !new_word.is_empty() {
                    target.word = new_word;
                }
                if target.translation != translation {
                    let cleared_auto =
                        translation.trim().is_empty() && !target.translation.trim().is_empty();
                    target.translation_source.clear();
                    target.translation_language.clear();
                    target.translation_auto_rejected = cleared_auto;
                }
                status_changed = crate::srs::set_entry_status(&mut target, chosen_status) != chosen_status;
                target.article = article;
                target.translation = translation;
                target.note = note;
                target.set_primary_example(example);
                target.image_url = image_url;
                target.updated_at = now_iso();
                profile.vocab.insert(new_key.clone(), target);
                state.inline_tx_drafts.remove(&key);
                state.inline_tx_drafts.remove(&new_key);
                app.selected_word_key = Some(new_key);
            }
        }
        if rename_conflict {
            let msg = app.t("vocab.wordExists");
            app.set_status(msg);
            return;
        }
        app.save();
        if status_changed && app.data.prefs.status_sounds_enabled {
            crate::tts::play_status_sound(chosen_status);
        }
        state.editor_open = false;
        state.editor_confirm_close = false;
        state.last_synced_key = None;
        app.set_status(format!("Saved: {word_display}"));
        return;
    }

    if ignore_clicked {
        let mut changed = false;
        {
            let profile = app
                .data
                .profiles
                .entry(profile_key.clone())
                .or_insert_with(|| crate::model::Profile::new(&profile_key, &profile_key));
            if let Some(target) = profile.vocab.get_mut(&key) {
                changed =
                    crate::srs::set_entry_status(target, VocabStatus::Ignored) != VocabStatus::Ignored;
            }
        }
        state.editor_status = VocabStatus::Ignored;
        state.editor_original = state.editor_snapshot();
        app.save();
        if changed && app.data.prefs.status_sounds_enabled {
            crate::tts::play_status_sound(VocabStatus::Ignored);
        }
        app.set_status(format!(
            "{word_display}: {}",
            status_label(app, VocabStatus::Ignored)
        ));
    }
}
