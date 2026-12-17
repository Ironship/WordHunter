//! Vocabulary list + editor view.
//!
//! The view cannot own fields on `WordHunterApp`, so per-view UI state
//! (search text, status filter, editor buffers) lives in a module-level
//! static. Editor buffers are re-synced from the stored entry whenever the
//! selection (or profile/language) changes; widgets only ever render cloned
//! snapshots, and mutation happens through `profile_mut()` in button
//! handlers after the widgets are built.

use crate::app::WordHunterApp;
use crate::model::{now_iso, VocabStatus, WordEntry};
use crate::tokenizer;
use eframe::egui;
use std::sync::{Mutex, OnceLock};

/// Max rows rendered in the list scroll area; the rest is hidden behind a
/// "refine search" hint to keep the frame cheap on huge vocabularies.
const MAX_RENDERED_ROWS: usize = 500;

#[derive(Debug, Default)]
struct VocabUiState {
    search: String,
    /// `None` = all statuses.
    filter: Option<VocabStatus>,
    editor_translation: String,
    editor_note: String,
    editor_example: String,
    /// `"{lang}:{key}"` of the entry the editor buffers were loaded from.
    last_synced_key: Option<String>,
}

impl VocabUiState {
    fn clear_editor(&mut self) {
        self.editor_translation.clear();
        self.editor_note.clear();
        self.editor_example.clear();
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

fn status_label(app: &WordHunterApp, status: VocabStatus) -> String {
    match status {
        VocabStatus::New => app.t("vocab.statusNew"),
        VocabStatus::Learning => app.t("vocab.statusLearning"),
        VocabStatus::Known => app.t("vocab.statusKnown"),
        VocabStatus::Ignored => app.t("vocab.statusIgnored"),
    }
}

fn status_color(status: VocabStatus) -> egui::Color32 {
    match status {
        VocabStatus::New => egui::Color32::from_rgb(0x7d, 0xb2, 0xff),
        VocabStatus::Learning => egui::Color32::from_rgb(0xff, 0xa5, 0x4d),
        VocabStatus::Known => egui::Color32::from_rgb(0x7f, 0xd0, 0x8f),
        VocabStatus::Ignored => egui::Color32::from_rgb(0x99, 0x99, 0x99),
    }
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

struct VocabRow {
    key: String,
    word: String,
    status: VocabStatus,
    translation: String,
    example: String,
    next_date: String,
    repetition: i64,
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let mut state = lock_state();

    // Page title/eyebrow come from the app shell header.

    // Per-status counts for the current profile.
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
    let statuses = VocabStatus::all();
    let mut counts_line = format!("Total: {total}");
    for (i, status) in statuses.iter().enumerate() {
        counts_line.push_str(&format!(
            "  ·  {}: {}",
            status_label(app, *status),
            counts[i]
        ));
    }
    ui.label(counts_line);

    // Search box (persisted in static state).
    ui.horizontal(|ui| {
        ui.label("Search:");
        ui.add(
            egui::TextEdit::singleline(&mut state.search)
                .hint_text(app.t("vocab.searchPlaceholder"))
                .desired_width(ui.available_width().min(420.0)),
        );
    });

    // Status filter chips.
    ui.horizontal_wrapped(|ui| {
        if ui.selectable_label(state.filter.is_none(), "All").clicked() {
            state.filter = None;
        }
        for status in VocabStatus::all() {
            let selected = state.filter == Some(status);
            if ui
                .selectable_label(selected, status_label(app, status))
                .clicked()
            {
                state.filter = Some(status);
            }
        }
    });

    // Filtered rows (snapshot clones; BTreeMap iteration is key-ordered).
    let variants: Vec<String> = tokenizer::normalize_search_variants(&state.search)
        .into_iter()
        .map(|v| v.to_lowercase())
        .filter(|v| !v.is_empty())
        .collect();
    let mut rows: Vec<VocabRow> = Vec::new();
    if let Some(profile) = app.data.profile() {
        for (key, entry) in &profile.vocab {
            if let Some(wanted) = state.filter {
                if entry.status != wanted {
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
                next_date: entry.next_date.clone(),
                repetition: entry.repetition,
            });
        }
    }
    let total_filtered = rows.len();
    ui.label(format!("{total_filtered} / {total} words"));

    // Word table (production Word Base layout: Word | Status |
    // Translation | Example). Clicking a word selects it for the editor.
    let mut clicked_key: Option<String> = None;
    let max_height = (ui.available_height() * 0.45).max(90.0);
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    egui::ScrollArea::vertical()
        .id_salt("vocab-list")
        .max_height(max_height)
        .show(ui, |ui| {
            if rows.is_empty() {
                ui.label(app.t("vocab.empty"));
                return;
            }
            egui::Grid::new("vocab-table")
                .num_columns(4)
                .spacing([18.0, 10.0])
                .show(ui, |ui| {
                    for header in [
                        app.t("vocab.thWord"),
                        app.t("vocab.thStatus"),
                        app.t("vocab.thTranslation"),
                        app.t("vocab.thExample"),
                    ] {
                        ui.label(
                            egui::RichText::new(header)
                                .small()
                                .strong()
                                .color(tokens.muted),
                        );
                    }
                    ui.end_row();
                    for row in rows.iter().take(MAX_RENDERED_ROWS) {
                        let is_selected =
                            app.selected_word_key.as_deref() == Some(row.key.as_str());
                        let marker = if is_selected { "› " } else { "" };
                        let word_text = egui::RichText::new(format!("{marker}{}", row.word))
                            .strong()
                            .color(status_color(row.status));
                        if ui.button(word_text).clicked() {
                            clicked_key = Some(row.key.clone());
                        }
                        let (pill_fg, pill_bg) = match row.status {
                            VocabStatus::New => (tokens.red, tokens.panel_strong),
                            VocabStatus::Learning => (tokens.amber, tokens.panel_strong),
                            VocabStatus::Known => (tokens.green, tokens.panel_strong),
                            VocabStatus::Ignored => (tokens.muted, tokens.panel_strong),
                        };
                        ui.label(
                            egui::RichText::new(status_label(app, row.status))
                                .color(pill_fg)
                                .background_color(pill_bg),
                        );
                        ui.label(truncate(&row.translation, 42));
                        ui.label(
                            egui::RichText::new(truncate(&row.example, 90))
                                .color(tokens.muted),
                        );
                        ui.end_row();
                    }
                });
        });
    if let Some(key) = clicked_key {
        app.selected_word_key = Some(key);
    }
    if total_filtered > MAX_RENDERED_ROWS {
        ui.label(format!(
            "Too many results ({total_filtered}) — refine the search (showing first {MAX_RENDERED_ROWS})."
        ));
    }

    ui.separator();

    // --- Detail / editor for the selected entry ---------------------------
    // Sync editor buffers when the selection (or language profile) changes.
    let lang = app.current_lang();
    let sync_id = app
        .selected_word_key
        .as_ref()
        .map(|key| format!("{lang}:{key}"));
    if state.last_synced_key != sync_id {
        state.last_synced_key = sync_id.clone();
        state.clear_editor();
        if let (Some(key), Some(profile)) = (&app.selected_word_key, app.data.profile()) {
            if let Some(entry) = profile.vocab.get(key) {
                state.editor_translation = entry.translation.clone();
                state.editor_note = entry.note.clone();
                state.editor_example = entry.example.clone();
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
    let Some((key, entry)) = selected else {
        ui.label("Select a word from the list to edit it.");
        return;
    };

    let word_display = if entry.word.is_empty() {
        key.clone()
    } else {
        entry.word.clone()
    };
    ui.heading(word_display.clone());

    let mut pending_status: Option<VocabStatus> = None;
    let mut save_clicked = false;
    let mut ignore_clicked = false;
    let mut delete_clicked = false;

    // Status buttons (applied immediately, like Ignore below).
    ui.horizontal_wrapped(|ui| {
        for status in VocabStatus::all() {
            let selected = entry.status == status;
            if ui
                .selectable_label(selected, status_label(app, status))
                .clicked()
            {
                pending_status = Some(status);
            }
        }
    });

    // Editable fields bound to the static editor buffers.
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

    // Meta information (read-only).
    let next_display = if entry.next_date.is_empty() {
        "—"
    } else {
        entry.next_date.as_str()
    };
    ui.label(egui::RichText::new(format!(
        "Added: {} · Updated: {} · Next: {} · rep {} · interval {}d · EF {:.2} · S {:.1} · D {:.1} · {}",
        empty_or_dash(&entry.added_at),
        empty_or_dash(&entry.updated_at),
        next_display,
        entry.repetition,
        entry.interval,
        entry.efactor,
        entry.stability,
        entry.difficulty,
        entry.srs_algorithm,
    ))
    .weak()
    .small());
    if !entry.last_reviewed_at.is_empty() {
        ui.label(format!("Last reviewed: {}", entry.last_reviewed_at));
    }
    if !entry.learning_started_at.is_empty() {
        ui.label(format!("Learning since: {}", entry.learning_started_at));
    }
    if !entry.context.is_empty() {
        ui.label(format!("Context: {}", entry.context));
    }
    if !entry.source_title.is_empty() {
        ui.label(format!(
            "{}: {}",
            app.t("vocab.wordSource"),
            entry.source_title
        ));
    }

    ui.horizontal(|ui| {
        if ui.button(app.t("vocab.editWordConfirm")).clicked() {
            save_clicked = true;
        }
        if ui.button(app.t("vocab.btnIgnore")).clicked() {
            ignore_clicked = true;
        }
        if ui.button(app.t("vocab.btnDelete")).clicked() {
            delete_clicked = true;
        }
    });

    // --- Apply actions (widgets are done; mutate via profile_mut) ----------
    if delete_clicked {
        app.data.profile_mut().vocab.remove(&key);
        app.selected_word_key = None;
        state.last_synced_key = None;
        state.clear_editor();
        app.save();
        app.set_status(format!("Deleted: {word_display}"));
        return;
    }

    if save_clicked {
        let translation = state.editor_translation.clone();
        let note = state.editor_note.clone();
        let example = state.editor_example.clone();
        let profile = app.data.profile_mut();
        if let Some(target) = profile.vocab.get_mut(&key) {
            target.translation = translation;
            target.note = note;
            target.example = example;
            target.updated_at = now_iso();
        }
        app.save();
        app.set_status(format!("Saved: {word_display}"));
        return;
    }

    let new_status = if ignore_clicked {
        Some(VocabStatus::Ignored)
    } else {
        pending_status
    };
    if let Some(new_status) = new_status {
        let profile = app.data.profile_mut();
        if let Some(target) = profile.vocab.get_mut(&key) {
            let previous = target.status;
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
