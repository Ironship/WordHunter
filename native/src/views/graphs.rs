//! Graphs view: production statistics header, review heatmap, CEFR
//! vocabulary-progress chart, and a collapsible data table.
//!
//! Mirrors production (`docs/screenshots/pc-graphs.png`,
//! `src/web/js/graphs/helpers.ts` `renderStatsSummary`/`renderHeatmap`,
//! `src/web/js/graphs/charts.ts` `renderVocabProgress`):
//! - stats row: non-ignored totals, due (today + overdue), tomorrow,
//!   mature (interval >= 21), active SRS (total - known);
//! - range is production `graphRange`: "recent" (52 weeks) | "all";
//! - CEFR thresholds are per-language (`CEFR_THRESHOLDS` in charts.ts)
//!   with a log-scale axis; the estimated level comes from the known
//!   word count (`getCurrentLevel`).
//!
//! The "Explain with AI" summary below the charts mirrors production
//! `src/web/js/graphs/ai-summary.ts` (statistics serialized as plain
//! text, stats-mode prompt from `ai_explainer.rs`'s `kind == "stats"`).
//!
//! Series approximation: production builds the known / known+learning
//! series from per-entry progress dates (`knownAt || updatedAt ||
//! lastReviewedAt || addedAt`, falling back to `updatedAt || addedAt ||
//! lastReviewedAt`). The native model has no `knownAt`, so both series
//! here are approximated as the cumulative count of entries by their
//! `added_at` day, reaching today's known (resp. known+learning) totals
//! at the right edge. Undated entries count from the series start.

use crate::app::WordHunterApp;
use crate::model::{days_since_epoch, days_to_iso, iso_to_days, VocabStatus, WordEntry};
use crate::srs;
use eframe::egui;
use std::collections::BTreeMap;
use std::sync::{mpsc, Mutex, OnceLock};

/// Production `graphRange`: `"recent" | "all"` (default `"recent"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GraphRange {
    Recent,
    All,
}

/// Background "Explain with AI" summary state (production
/// `runGraphsAiExplain`); polled each frame like the reader's
/// `ai_receiver`.
struct AiSummaryState {
    loading: bool,
    text: Option<String>,
    error: Option<String>,
    for_lang: Option<String>,
    for_reset_epoch: u64,
    receiver: Option<mpsc::Receiver<Result<crate::app::AiStreamMsg, String>>>,
}

fn ai_summary_state() -> &'static Mutex<AiSummaryState> {
    static STATE: OnceLock<Mutex<AiSummaryState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(AiSummaryState {
            loading: false,
            text: None,
            error: None,
            for_lang: None,
            for_reset_epoch: 0,
            receiver: None,
        })
    })
}

/// Merge recorded `reviews_by_day` with vocab `last_reviewed_at` and `added_at`
/// (for days absent from `reviews_by_day`) so the heatmap and AI stats remain
/// informative when words exist without counter records.
pub(crate) fn merged_activity_by_day(profile: &crate::model::Profile) -> BTreeMap<String, i64> {
    let mut merged = profile.reviews_by_day.clone();
    for w in profile.vocab.values() {
        if w.status == VocabStatus::Ignored {
            continue;
        }
        let rev_day = w.last_reviewed_at.get(..10).filter(|d| iso_to_days(d).is_some());
        if let Some(d) = rev_day {
            if !profile.reviews_by_day.contains_key(d) {
                *merged.entry(d.to_string()).or_insert(0) += 1;
            }
        }
        if let Some(d) = w.added_at.get(..10).filter(|d| iso_to_days(d).is_some()) {
            if !profile.reviews_by_day.contains_key(d) && Some(d) != rev_day {
                *merged.entry(d.to_string()).or_insert(0) += 1;
            }
        }
    }
    merged
}

/// Resolve a range to a day count. `Recent` is the production 52-week
/// heatmap (364 days); `All` spans uncapped from the earliest recorded valid
/// day (>= 2000-01-01) up to today, floored at 364 days.
fn resolve_range_days(
    range: GraphRange,
    reviews_by_day: &BTreeMap<String, i64>,
    added_by_day: &BTreeMap<String, i64>,
    today_days: i64,
) -> i64 {
    match range {
        GraphRange::Recent => 364,
        GraphRange::All => {
            let min_valid = iso_to_days("2000-01-01").unwrap_or(10957);
            let earliest = reviews_by_day
                .keys()
                .chain(added_by_day.keys())
                .filter_map(|iso| iso_to_days(iso))
                .filter(|d| *d >= min_valid && *d <= today_days)
                .min();
            let span = earliest
                .map(|first| (today_days - first + 1).max(1))
                .unwrap_or(364);
            span.max(364)
        }
    }
}

/// Per-language CEFR word-count thresholds (A1..C2), ported from
/// `CEFR_THRESHOLDS` in `src/web/js/graphs/charts.ts`.
fn cefr_thresholds(lang_prefix: &str) -> [i64; 6] {
    match lang_prefix {
        "de" => [400, 800, 1800, 3500, 7000, 14000],
        "pl" | "uk" | "ru" => [400, 800, 1500, 3000, 6000, 12000],
        "ja" => [300, 800, 1500, 3000, 6000, 10000],
        "zh" => [200, 600, 1200, 2500, 5000, 9000],
        // en (default), fr, es, it and unknown languages.
        _ => [500, 1000, 2000, 4000, 8000, 16000],
    }
}

const CEFR_LEVELS: [&str; 6] = ["A1", "A2", "B1", "B2", "C1", "C2"];

/// Production `getCurrentLevel`: highest level whose threshold the
/// count reaches, else `"Pre-A1"`.
fn cefr_level(count: i64, thresholds: &[i64; 6]) -> &'static str {
    let mut level = "Pre-A1";
    for (i, threshold) in thresholds.iter().enumerate() {
        if count >= *threshold {
            level = CEFR_LEVELS[i];
        } else {
            break;
        }
    }
    level
}

fn lang_prefix(app: &WordHunterApp) -> String {
    crate::model::effective_learning_language(&app.data.prefs)
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_lowercase()
}

/// Production `languageName`: localized language label, else the code.
fn lang_display_name(app: &WordHunterApp, prefix: &str) -> String {
    let key = format!("languages.{prefix}");
    let label = app.t(&key);
    if label == key {
        prefix.to_uppercase()
    } else {
        label
    }
}

/// Group digits with thin spaces like `toLocaleString()` in the
/// production chart (e.g. `14 000`).
fn format_thousands(value: i64) -> String {
    let neg = value < 0;
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

fn card_frame(tokens: &crate::app::ThemeTokens) -> egui::Frame {
    egui::Frame::new()
        .fill(tokens.panel)
        .stroke(egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(18))
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    // Page title/eyebrow come from the app shell header.

    let today_days = days_since_epoch();
    let cur_lang = app.current_lang();

    // Poll the AI summary worker (reader `ai_receiver` pattern).
    let mut ai_status_error: Option<String> = None;
    {
        let mut state = ai_summary_state().lock().unwrap_or_else(|e| e.into_inner());
        if state.for_lang.as_deref() != Some(cur_lang.as_str())
            || state.for_reset_epoch != app.reset_epoch
        {
            state.text = None;
            state.error = None;
            state.loading = false;
            state.receiver = None;
            state.for_lang = Some(cur_lang.clone());
            state.for_reset_epoch = app.reset_epoch;
        }
        if let Some(rx) = state.receiver.take() {
            match rx.try_recv() {
                Ok(Ok(crate::app::AiStreamMsg::Partial(text))) => {
                    if state.for_lang.as_deref() == Some(cur_lang.as_str()) {
                        state.text = Some(text);
                        state.error = None;
                    }
                    state.receiver = Some(rx);
                    ui.ctx().request_repaint_after_secs(0.1);
                }
                Ok(Ok(crate::app::AiStreamMsg::Done(text))) => {
                    if state.for_lang.as_deref() == Some(cur_lang.as_str()) {
                        state.text = Some(text);
                        state.error = None;
                    }
                    state.loading = false;
                }
                Ok(Err(error)) => {
                    state.loading = false;
                    if state.for_lang.as_deref() == Some(cur_lang.as_str()) {
                        state.error = Some(app.t("reader.aiExplainError"));
                        ai_status_error = Some(format!("AI summary failed: {error}"));
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    state.receiver = Some(rx);
                    ui.ctx().request_repaint_after_secs(0.1);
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

    // Aggregate everything up front so the painting code only holds owned data.
    // Definitions mirror production `renderStatsSummary` (helpers.ts):
    // ignored entries are excluded everywhere; due counts in-review-queue
    // entries with nextDate today or earlier (overdue folded in), tomorrow
    // is exactly +1 day; mature is interval >= 21; active SRS is
    // total - known.
    let auto_add_learning_only = app.data.prefs.auto_add_learning_only;
    let mut total: i64 = 0;
    let mut known: i64 = 0;
    let mut due_today: i64 = 0;
    let mut tomorrow: i64 = 0;
    let mut mature: i64 = 0;
    // Extra aggregates for the AI statistics text (production
    // `buildGraphsSummaryText`); display values above are unchanged.
    let mut new_count: i64 = 0;
    let mut learning_count: i64 = 0;
    let mut ignored_count: i64 = 0;
    let mut due_exact: i64 = 0;
    let mut overdue: i64 = 0;
    let mut prompt_mature: i64 = 0;
    let mut ease_sum: f64 = 0.0;
    let mut ease_count: i64 = 0;
    let mut interval_buckets = [0i64; 7];
    let mut added_by_day: BTreeMap<String, i64> = BTreeMap::new();
    let mut reviews_by_day: BTreeMap<String, i64> = BTreeMap::new();
    // CEFR series inputs: added_at days for known / known+learning entries.
    let mut entries_snapshot: Vec<WordEntry> = Vec::new();
    let mut known_added_days: Vec<i64> = Vec::new();
    let mut known_added_undated: i64 = 0;
    let mut potential_added_days: Vec<i64> = Vec::new();
    let mut potential_added_undated: i64 = 0;

    if let Some(profile) = app.data.profile() {
        reviews_by_day = merged_activity_by_day(profile);
        for w in profile.vocab.values() {
            entries_snapshot.push(w.clone());
            if let Some(prefix) = w.added_at.get(..10) {
                *added_by_day.entry(prefix.to_string()).or_insert(0) += 1;
            }
            let day_of = |s: &str| -> Option<i64> {
                s.get(..10).and_then(iso_to_days)
            };
            // Prioritize `known_at` first for known entries, then updated→lastReviewed→added.
            let known_day = day_of(&w.known_at)
                .or_else(|| day_of(&w.updated_at))
                .or_else(|| day_of(&w.last_reviewed_at))
                .or_else(|| day_of(&w.added_at));
            let progress_day = day_of(&w.updated_at)
                .or_else(|| day_of(&w.added_at))
                .or_else(|| day_of(&w.last_reviewed_at));
            match w.status {
                VocabStatus::Known => {
                    known += 1;
                    match known_day {
                        Some(day) => {
                            known_added_days.push(day);
                            potential_added_days.push(day);
                        }
                        None => {
                            known_added_undated += 1;
                            potential_added_undated += 1;
                        }
                    }
                }
                VocabStatus::Learning => match progress_day {
                    Some(day) => potential_added_days.push(day),
                    None => potential_added_undated += 1,
                },
                _ => {}
            }
            if w.status == VocabStatus::Ignored {
                ignored_count += 1;
                continue;
            }
            total += 1;
            if w.status == VocabStatus::New {
                new_count += 1;
            } else if w.status == VocabStatus::Learning {
                learning_count += 1;
            }
            if srs::is_in_review_queue(w, auto_add_learning_only) {
                let next_days = if w.next_date.is_empty() {
                    Some(today_days)
                } else {
                    iso_to_days(&w.next_date)
                };
                if let Some(next_days) = next_days {
                    let diff = next_days - today_days;
                    if diff < 0 {
                        overdue += 1;
                        due_today += 1;
                    } else if diff == 0 {
                        due_exact += 1;
                        due_today += 1;
                    } else if diff == 1 {
                        tomorrow += 1;
                    }
                }
            }
            if w.interval >= 21 {
                mature += 1;
                // Production prompt counts only non-known mature words.
                if w.status != VocabStatus::Known {
                    prompt_mature += 1;
                }
            }
            if w.efactor.is_finite() {
                ease_sum += w.efactor;
                ease_count += 1;
            }
            interval_buckets[match w.interval {
                i64::MIN..=0 => 0,
                1 => 1,
                2..=3 => 2,
                4..=7 => 3,
                8..=14 => 4,
                15..=30 => 5,
                _ => 6,
            }] += 1;
        }
    }
    let active_srs = total - known;

    // Range selection persists in prefs (production `graphRange`).
    let mut selected_range = if app.data.prefs.graph_range == "all" {
        GraphRange::All
    } else {
        GraphRange::Recent
    };
    let range_days = resolve_range_days(selected_range, &reviews_by_day, &added_by_day, today_days);

    // Month labels for the heatmap (i18n `graphs.monthLabels`, `Jan|Feb|…`).
    let month_labels_raw = app.t("graphs.monthLabels");
    let month_labels: Vec<String> = month_labels_raw.split('|').map(|s| s.to_string()).collect();

    // Statistics text for the AI summary (built from the aggregates above).
    let cefr_level_str = cefr_level(known, &cefr_thresholds(&lang_prefix(app)));
    let range_text = match selected_range {
        GraphRange::Recent => format!("recent ({range_days} days)"),
        GraphRange::All => format!("all ({range_days} days)"),
    };
    let ai_stats_text = build_ai_stats_text(
        app,
        total,
        new_count,
        learning_count,
        known,
        ignored_count,
        due_exact,
        overdue,
        prompt_mature,
        ease_sum,
        ease_count,
        &interval_buckets,
        &reviews_by_day,
        today_days,
        &range_text,
        cefr_level_str,
    );

    egui::ScrollArea::vertical()
        .id_salt("graphs-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let avail_w = ui.available_width();
            let col_w = avail_w.min(1360.0);
            let pad = ((avail_w - col_w) / 2.0).max(0.0);
            ui.horizontal(|ui| {
                if pad > 0.0 {
                    ui.add_space(pad);
                }
                ui.vertical(|ui| {
                    ui.set_width(col_w);
                    card_frame(&tokens).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        // --- Header: eyebrow/title left, Range dropdown right ----
                        let render_range_picker = |ui: &mut egui::Ui,
                                                   selected_range: &mut GraphRange,
                                                   app: &mut WordHunterApp,
                                                   tokens: &crate::app::ThemeTokens| {
                            ui.label(
                                egui::RichText::new(app.t("graphs.range"))
                                    .small()
                                    .strong()
                                    .color(tokens.muted),
                            );
                            let range_label = match *selected_range {
                                GraphRange::Recent => app.t("graphs.rangeRecent"),
                                GraphRange::All => app.t("graphs.rangeAll"),
                            };
                            let mut chosen: Option<GraphRange> = None;
                            egui::ComboBox::from_id_salt("graphs-range")
                                .selected_text(range_label)
                                .width(118.0)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(
                                            *selected_range == GraphRange::Recent,
                                            app.t("graphs.rangeRecent"),
                                        )
                                        .clicked()
                                    {
                                        chosen = Some(GraphRange::Recent);
                                    }
                                    if ui
                                        .selectable_label(
                                            *selected_range == GraphRange::All,
                                            app.t("graphs.rangeAll"),
                                        )
                                        .clicked()
                                    {
                                        chosen = Some(GraphRange::All);
                                    }
                                });
                            if let Some(next) = chosen {
                                if next != *selected_range {
                                    *selected_range = next;
                                    app.data.prefs.graph_range = match next {
                                        GraphRange::Recent => "recent",
                                        GraphRange::All => "all",
                                    }
                                    .to_string();
                                    app.save();
                                }
                            }
                        };
                        if ui.available_width() < 520.0 {
                            ui.label(
                                egui::RichText::new(app.t("graphs.eyebrow").to_uppercase())
                                    .small()
                                    .strong()
                                    .color(tokens.muted),
                            );
                            ui.label(
                                egui::RichText::new(app.t("graphs.heading"))
                                    .size(22.0)
                                    .strong()
                                    .font(crate::app::heading_font(22.0, &app.data.prefs.theme))
                                    .color(tokens.ink),
                            );
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                render_range_picker(ui, &mut selected_range, app, &tokens);
                            });
                        } else {
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(
                                        egui::RichText::new(app.t("graphs.eyebrow").to_uppercase())
                                            .small()
                                            .strong()
                                            .color(tokens.muted),
                                    );
                                    ui.label(
                                        egui::RichText::new(app.t("graphs.heading"))
                                            .size(22.0)
                                            .strong()
                                            .font(crate::app::heading_font(22.0, &app.data.prefs.theme))
                                            .color(tokens.ink),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(126.0, 48.0),
                                            egui::Layout::top_down(egui::Align::Max),
                                            |ui| {
                                                render_range_picker(ui, &mut selected_range, app, &tokens);
                                            },
                                        );
                                    },
                                );
                            });
                        }
                        ui.add_space(10.0);
                        ui.separator();

                        if total == 0 {
                            ui.add_space(18.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    egui::RichText::new(app.t("graphs.empty"))
                                        .size(15.0)
                                        .color(tokens.muted),
                                );
                                ui.add_space(10.0);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(app.t_or(
                                                "graphs.openLibrary",
                                                "Open Library",
                                            ))
                                            .strong()
                                            .color(tokens.accent_ink),
                                        )
                                        .fill(tokens.accent),
                                    )
                                    .clicked()
                                {
                                    app.goto(crate::app::View::Library);
                                }
                            });
                            ui.add_space(18.0);
                        } else {
                        // --- Stats row: 5 columns separated by vertical hairlines ---------
                        ui.add_space(10.0);
                        let stats: [(i64, egui::Color32, String); 5] = [
                            (total, tokens.ink, app.t("graphs.totalCards")),
                            (due_today, tokens.red, app.t("graphs.dueToday")),
                            (tomorrow, tokens.blue, app.t("graphs.tomorrow")),
                            (mature, tokens.green, app.t("graphs.mature")),
                            (active_srs, tokens.blue, app.t("graphs.active")),
                        ];
                        let render_stats_row = |ui: &mut egui::Ui, row_stats: &[(i64, egui::Color32, String)]| {
                            ui.horizontal(|ui| {
                                let n = row_stats.len() as f32;
                                let gap = ui.spacing().item_spacing.x;
                                let col_w = ((ui.available_width() - gap * (n - 1.0)) / n).max(40.0);
                                let col_h = if col_w < 84.0 { 64.0 } else { 52.0 };
                                for (idx, (value, color, label)) in row_stats.iter().enumerate() {
                                    let resp = ui.allocate_ui_with_layout(
                                        egui::vec2(col_w, col_h),
                                        egui::Layout::top_down(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new(value.to_string())
                                                    .size(22.0)
                                                    .strong()
                                                    .font(crate::app::heading_font(
                                                        22.0,
                                                        &app.data.prefs.theme,
                                                    ))
                                                    .color(*color),
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(label.to_uppercase())
                                                        .size(10.0)
                                                        .color(tokens.muted),
                                                )
                                                .wrap(),
                                            );
                                        },
                                    );
                                    if idx < row_stats.len() - 1 {
                                        let rect = resp.response.rect;
                                        ui.painter().line_segment(
                                            [
                                                rect.right_top() + egui::vec2(0.0, 4.0),
                                                rect.right_bottom() - egui::vec2(0.0, 4.0),
                                            ],
                                            egui::Stroke::new(1.0, tokens.line.gamma_multiply(0.6)),
                                        );
                                    }
                                }
                            });
                        };
                        if ui.available_width() < 520.0 {
                            render_stats_row(ui, &stats[0..3]);
                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(8.0);
                            render_stats_row(ui, &stats[3..5]);
                        } else {
                            render_stats_row(ui, &stats);
                        }
                        ui.add_space(10.0);
                        ui.separator();

                        // --- Review heatmap ------------------------------------------------
                        ui.add_space(10.0);
                        let months: [&str; 12] = [
                            month_labels.get(0).map(|s| s.as_str()).unwrap_or("Jan"),
                            month_labels.get(1).map(|s| s.as_str()).unwrap_or("Feb"),
                            month_labels.get(2).map(|s| s.as_str()).unwrap_or("Mar"),
                            month_labels.get(3).map(|s| s.as_str()).unwrap_or("Apr"),
                            month_labels.get(4).map(|s| s.as_str()).unwrap_or("May"),
                            month_labels.get(5).map(|s| s.as_str()).unwrap_or("Jun"),
                            month_labels.get(6).map(|s| s.as_str()).unwrap_or("Jul"),
                            month_labels.get(7).map(|s| s.as_str()).unwrap_or("Aug"),
                            month_labels.get(8).map(|s| s.as_str()).unwrap_or("Sep"),
                            month_labels.get(9).map(|s| s.as_str()).unwrap_or("Oct"),
                            month_labels.get(10).map(|s| s.as_str()).unwrap_or("Nov"),
                            month_labels.get(11).map(|s| s.as_str()).unwrap_or("Dec"),
                        ];
                        heatmap(ui, &reviews_by_day, today_days, range_days, &months, tokens.accent);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.label(
                                egui::RichText::new(app.t("graphs.less"))
                                    .small()
                                    .color(tokens.muted),
                            );
                            let painter = ui.painter().clone();
                            for count in 0..=4 {
                                let (_, swatch) = ui.allocate_space(egui::vec2(14.0, 14.0));
                                painter.rect_filled(
                                    swatch,
                                    3.0,
                                    heat_color(count, (1, 2, 3), tokens.panel_strong, tokens.accent),
                                );
                            }
                            ui.label(
                                egui::RichText::new(app.t("graphs.more"))
                                    .small()
                                    .color(tokens.muted),
                            );
                        });

                        // --- CEFR vocabulary-progress chart (inside the same card) ----------
                        ui.add_space(18.0);
                        cefr_section(
                            app,
                            ui,
                            &tokens,
                            today_days,
                            &known_added_days,
                            known_added_undated,
                            &potential_added_days,
                            potential_added_undated,
                            &reviews_by_day,
                            &added_by_day,
                        );

                        // --- Production chart grid (due/status/intervals/ease/
                        // repetitions/added/weekday/mature/FSRS) -------------------
                        ui.add_space(14.0);
                        ui.separator();
                        ui.add_space(10.0);
                        charts_grid(
                            app,
                            ui,
                            &tokens,
                            &entries_snapshot,
                            &month_labels,
                            today_days,
                            selected_range,
                        );
                        ui.add_space(6.0);

                        // --- AI summary (production `.graphs-ai-summary` below the
                        // charts; there the button is hidden unless configured, here
                        // it stays visible but disabled without an endpoint) --------
                        ui.add_space(14.0);
                        ui.separator();
                        ui.add_space(10.0);
                        ai_summary_section(app, ui, &tokens, &ai_stats_text);
                        }
                    });
                });
            });
        });
}

/// Serialize the current statistics as plain text for the LLM (production
/// `buildGraphsSummaryText`, plus the native CEFR estimate and range).
/// Activity comes from `reviews_by_day` (the native heatmap source).
#[allow(clippy::too_many_arguments)]
fn build_ai_stats_text(
    app: &WordHunterApp,
    total: i64,
    new_count: i64,
    learning_count: i64,
    known: i64,
    ignored_count: i64,
    due_exact: i64,
    overdue: i64,
    prompt_mature: i64,
    ease_sum: f64,
    ease_count: i64,
    interval_buckets: &[i64; 7],
    reviews_by_day: &BTreeMap<String, i64>,
    today_days: i64,
    range_text: &str,
    cefr_level_str: &str,
) -> String {
    let learning_language = if app.data.prefs.learning_language.trim().is_empty() {
        app.current_lang()
    } else {
        app.data.prefs.learning_language.clone()
    };
    let srs_algorithm = if app.data.prefs.srs_algorithm.trim().is_empty() {
        "sm2".to_string()
    } else {
        app.data.prefs.srs_algorithm.clone()
    };
    let avg_ease = if ease_count > 0 {
        format!("{:.2}", ease_sum / ease_count as f64)
    } else {
        "n/a".to_string()
    };
    const BUCKET_LABELS: [&str; 7] = ["0", "1", "2-3", "4-7", "8-14", "15-30", "30+"];
    let intervals = BUCKET_LABELS
        .iter()
        .zip(interval_buckets.iter())
        .filter(|(_, count)| **count > 0)
        .map(|(bucket, count)| format!("{bucket}d:{count}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut total_activity: i64 = 0;
    let mut first_activity = "none";
    for (day, count) in reviews_by_day {
        if *count > 0 {
            total_activity += count;
            if first_activity == "none" {
                first_activity = day;
            }
        }
    }
    let mut active_days: i64 = 0;
    for back in 0..30 {
        if reviews_by_day
            .get(&days_to_iso(today_days - back))
            .copied()
            .unwrap_or(0)
            > 0
        {
            active_days += 1;
        }
    }
    let prefix = lang_prefix(app);
    [
        format!("Learning language: {learning_language}"),
        format!("SRS algorithm: {srs_algorithm}"),
        format!(
            "Total vocabulary entries: {total} (new: {new_count}, learning: {learning_count}, known: {known}, ignored: {ignored_count})"
        ),
        format!("Reviews due today: {due_exact}, overdue: {overdue}"),
        format!("Mature words (interval >= 21 days): {prompt_mature}"),
        format!("Average ease factor: {avg_ease}"),
        format!("Interval distribution in days: {intervals}"),
        format!(
            "Activity: {active_days} active days in the last 30 days, {total_activity} total recorded activity events"
        ),
        format!("First recorded activity: {first_activity}"),
        format!(
            "Estimated CEFR level: {cefr_level_str} ({})",
            lang_display_name(app, &prefix)
        ),
        format!("Graph range: {range_text}"),
    ]
    .join("\n")
}

/// Detect a primary tap/click on a disabled widget rect (e.g. disabled AI buttons)
/// so touchscreens can show the disabled reason via `app.set_status(...)` while
/// desktop keeps native `.on_disabled_hover_text(...)` tooltips.
pub(crate) fn disabled_button_tapped(ui: &egui::Ui, blocked: bool, rect: egui::Rect) -> bool {
    if blocked || egui::Popup::is_any_open(ui.ctx()) {
        return false;
    }
    let clicked_pos = ui.input(|i| {
        if i.pointer.primary_clicked() {
            i.pointer.interact_pos()
        } else {
            None
        }
    });
    clicked_pos.is_some_and(|pos| {
        rect.intersect(ui.clip_rect()).contains(pos)
            && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
    })
}

/// Resolve active pointer position for chart tooltips: desktop instant hover,
/// plus persistent tap/click/drag selection stored relative to `chart_rect.min`
/// so tooltips stay pinned through scrolling until another point or outside is tapped.
fn chart_pointer_pos(
    ui: &egui::Ui,
    chart_id: egui::Id,
    resp: &egui::Response,
    chart_rect: egui::Rect,
) -> Option<egui::Pos2> {
    let visible_rect = chart_rect.intersect(ui.clip_rect());
    if let Some(pos) = resp.interact_pointer_pos() {
        if visible_rect.contains(pos) {
            if resp.sense.senses_drag() || resp.clicked() {
                let rel = pos - chart_rect.min;
                ui.ctx().data_mut(|d| d.insert_temp(chart_id, Some(rel)));
            }
            return Some(pos);
        }
    }
    let pressed_outside = ui.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|p| !visible_rect.contains(p))
    });
    if pressed_outside {
        ui.ctx()
            .data_mut(|d| d.insert_temp::<Option<egui::Vec2>>(chart_id, None));
    }
    if let Some(pos) = resp.hover_pos() {
        if visible_rect.contains(pos) {
            return Some(pos);
        }
    }
    ui.ctx()
        .data(|d| d.get_temp::<Option<egui::Vec2>>(chart_id))
        .flatten()
        .map(|rel| chart_rect.min + rel)
        .filter(|pos| visible_rect.contains(*pos))
}

/// Clamp a painted tooltip rectangle within `bounds` on all four edges so narrow
/// mobile viewports never clip readout text off-screen.
fn clamp_tooltip_rect(mut tip: egui::Rect, bounds: egui::Rect) -> egui::Rect {
    if tip.max.x > bounds.max.x {
        tip = tip.translate(egui::vec2(bounds.max.x - tip.max.x, 0.0));
    }
    if tip.min.x < bounds.min.x {
        tip = tip.translate(egui::vec2(bounds.min.x - tip.min.x, 0.0));
    }
    if tip.max.y > bounds.max.y {
        tip = tip.translate(egui::vec2(0.0, bounds.max.y - tip.max.y));
    }
    if tip.min.y < bounds.min.y {
        tip = tip.translate(egui::vec2(0.0, bounds.min.y - tip.min.y));
    }
    tip
}

/// "Explain with AI" button + summary output (production
/// `runGraphsAiExplain`): stats-mode prompt sent to the configured
/// chat-completions endpoint via the shared SSE worker, so partial
/// summaries stream in like the reader/flashcard explanations.
fn ai_summary_section(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    stats_text: &str,
) {
    let configured = app.data.prefs.ai_explanations_configured();
    let ai_shortcut = std::mem::take(&mut app.global_ai_explain_requested);
    let (loading, text, error) = {
        let state = ai_summary_state().lock().unwrap_or_else(|e| e.into_inner());
        (state.loading, state.text.clone(), state.error.clone())
    };

    let ai_btn_label = if cfg!(target_os = "android") || app.compact_layout {
        app.t("reader.aiExplain")
    } else {
        format!("{} [Ctrl+E]", app.t("reader.aiExplain"))
    };
    let button = ui.add_enabled(
        configured && !loading,
        egui::Button::new(
            egui::RichText::new(ai_btn_label)
                .strong()
                .color(tokens.ink),
        )
        .min_size(egui::vec2(0.0, 34.0))
        .fill(tokens.panel_strong)
        .stroke(egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line)),
    );
    let clicked = button.clicked();
    if !configured {
        let reason = app.t("graphs.aiExplainNotConfigured");
        let btn_rect = button.rect;
        button.on_disabled_hover_text(&reason);
        let tap_blocked = app.sidebar_open
            || app.gestures.clicks_suppressed()
            || app.quick_translator.open
            || app.update_available.is_some();
        if ai_shortcut || disabled_button_tapped(ui, tap_blocked, btn_rect) {
            app.set_status(reason);
        }
    }

    if (clicked || ai_shortcut) && configured && !loading {
        let endpoint = app.data.prefs.ai_endpoint.clone();
        let model = if app.data.prefs.ai_model.trim().is_empty() {
            "gpt-4o-mini".to_string()
        } else {
            app.data.prefs.ai_model.clone()
        };
        let api_key = app.data.prefs.ai_api_key.clone();
        let effort = app.data.prefs.ai_explanation_effort.clone();
        // Stats-mode prompts (production `ai_explainer.rs`, kind "stats").
        let system = format!(
            "You are a language-learning analytics assistant. The user provides \
             their vocabulary-learning statistics as plain text. Analyze the \
             NUMBERS and trends: overall progress, strengths, weaknesses, \
             workload outlook (due/overdue), interval health, what the data \
             suggests about future results, and 2-3 concrete recommendations. \
             Always reply in {}. Keep it under 200 words. Do NOT explain what \
             the words \"statistics\" or \"summary\" mean — analyze the data.",
            app.data.prefs.locale
        );
        let user = format!(
            "Vocabulary learning statistics for your learning statistics:\n{stats_text}\n\n\
             Analyze this data and write conclusions and an outlook."
        );
        let (tx, rx) = mpsc::channel();
        {
            let cur_lang = app.current_lang();
            let mut state = ai_summary_state().lock().unwrap_or_else(|e| e.into_inner());
            state.receiver = Some(rx);
            state.loading = true;
            state.text = None;
            state.error = None;
            state.for_lang = Some(cur_lang);
            state.for_reset_epoch = app.reset_epoch;
        }
        std::thread::spawn(move || {
            crate::app::ai_explain_worker(
                &endpoint, &model, &api_key, &effort, &system, &user, &tx,
            );
        });
        ui.ctx().request_repaint_after_secs(0.1);
    }

    if loading {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spinner();
            ui.label(
                egui::RichText::new(app.t_or("reader.aiAsking", "Asking AI…"))
                    .small()
                    .color(tokens.muted),
            );
            if ui
                .small_button(app.t_or("editBook.cancel", "Cancel"))
                .clicked()
            {
                let mut state = ai_summary_state().lock().unwrap_or_else(|e| e.into_inner());
                state.loading = false;
                state.receiver = None;
            }
        });
    }
    if let Some(error) = &error {
        ui.add_space(6.0);
        ui.label(egui::RichText::new(error.clone()).color(tokens.red));
    }
    if let Some(text) = &text {
        ui.add_space(6.0);
        let mut regen_clicked = false;
        let mut dismiss_clicked = false;
        egui::Frame::new()
            .fill(tokens.panel_strong)
            .stroke(egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                crate::views::reader::render_simple_markdown(ui, text, tokens);
                if !loading {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if configured
                            && ui
                                .small_button(app.t_or("reader.aiRegenerate", "Regenerate"))
                                .clicked()
                        {
                            regen_clicked = true;
                        }
                        if ui
                            .small_button(app.t_or("reader.aiDismiss", "Dismiss"))
                            .clicked()
                        {
                            dismiss_clicked = true;
                        }
                    });
                }
            });
        if dismiss_clicked {
            let mut state = ai_summary_state().lock().unwrap_or_else(|e| e.into_inner());
            state.text = None;
            state.error = None;
        } else if regen_clicked {
            app.global_ai_explain_requested = true;
            ui.ctx().request_repaint();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn cefr_section(
    app: &WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    today_days: i64,
    known_days: &[i64],
    known_undated: i64,
    potential_days: &[i64],
    potential_undated: i64,
    reviews_by_day: &BTreeMap<String, i64>,
    added_by_day: &BTreeMap<String, i64>,
) {
    let prefix = lang_prefix(app);
    let thresholds = cefr_thresholds(&prefix);
    let known_count: i64 = known_days.len() as i64 + known_undated;
    let potential_count: i64 = potential_days.len() as i64 + potential_undated;
    let known_level = cefr_level(known_count, &thresholds);
    let potential_level = cefr_level(potential_count, &thresholds);

    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(app.t("graphs.vocabProgress"))
                .size(13.0)
                .strong()
                .font(crate::app::heading_font(13.0, &app.data.prefs.theme))
                .color(tokens.ink),
        );
        let subtitle = app
            .t("graphs.currentLevelEstimate")
            .replace("{level}", known_level)
            .replace("{lang}", &lang_display_name(app, &prefix));
        ui.label(egui::RichText::new(subtitle).small().color(tokens.muted));
    });
    ui.add_space(8.0);

    let known_series =
        build_cumulative_series(known_days, known_undated, today_days, reviews_by_day);
    let potential_series = build_cumulative_series(
        potential_days,
        potential_undated,
        today_days,
        reviews_by_day,
    );
    cefr_chart(
        ui,
        tokens,
        &thresholds,
        &known_series,
        &potential_series,
        known_count,
        potential_count,
        known_level,
        potential_level,
        app,
    );

    // --- CEFR breakdown collapsible data table ----------------------
    ui.add_space(10.0);
    egui::CollapsingHeader::new(
        egui::RichText::new(app.t("graphs.dataTableSummary"))
            .strong()
            .color(tokens.accent),
    )
    .id_salt("graphs-cefr-table")
    .show(ui, |ui| {
        ui.add_space(4.0);
        egui::ScrollArea::horizontal()
            .id_salt("graphs-cefr-table-h")
            .auto_shrink([false, true])
            .show(ui, |ui| {
        ui.horizontal(|ui| {
            for (label, w) in [("CEFR", 70.0), ("Threshold", 100.0), ("Known", 90.0), ("Remaining", 100.0)] {
                ui.allocate_ui_with_layout(
                    egui::vec2(w, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(
                            egui::RichText::new(label)
                                .small()
                                .strong()
                                .color(tokens.muted),
                        );
                    },
                );
            }
        });
        ui.separator();
        for (i, threshold) in thresholds.iter().enumerate() {
            let remaining = (*threshold - known_count).max(0);
            let reached = remaining == 0;
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(70.0, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(
                            egui::RichText::new(CEFR_LEVELS[i])
                                .strong()
                                .color(if reached { tokens.green } else { tokens.ink }),
                        );
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(100.0, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(egui::RichText::new(format_thousands(*threshold)).color(tokens.muted));
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(90.0, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(egui::RichText::new(format_thousands(known_count.min(*threshold))).color(tokens.ink));
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(100.0, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        let txt = if reached {
                            "✓".to_string()
                        } else {
                            format_thousands(remaining)
                        };
                        ui.label(
                            egui::RichText::new(txt).color(if reached {
                                tokens.green
                            } else {
                                tokens.muted
                            }),
                        );
                    },
                );
            });
        }
            });
    });
    let _ = added_by_day;
}

/// Build a cumulative-count series (day -> count) from entry added days.
///
/// Undated entries form the initial value; each dated day steps the count
/// up by that day's entries; the series extends flat to `today_days`.
/// With no dated entries the span falls back to the earliest review day
/// (or 30 days back) with a flat total.
fn build_cumulative_series(
    days: &[i64],
    undated: i64,
    today_days: i64,
    reviews_by_day: &BTreeMap<String, i64>,
) -> Vec<(i64, i64)> {
    let total: i64 = days.len() as i64 + undated;
    if total <= 0 {
        return Vec::new();
    }
    let dated: Vec<i64> = days.iter().copied().filter(|d| *d != i64::MIN).collect();
    if dated.is_empty() {
        let start = reviews_by_day
            .keys()
            .filter_map(|iso| iso_to_days(iso))
            .min()
            .unwrap_or(today_days - 30)
            .min(today_days);
        return vec![(start, total), (today_days, total)];
    }
    let mut sorted: Vec<i64> = dated.into_iter().map(|d| d.min(today_days)).collect();
    sorted.sort_unstable();
    let mut series: Vec<(i64, i64)> = Vec::new();
    let mut count = undated;
    series.push((sorted[0] - 7, count));
    let mut i = 0;
    while i < sorted.len() {
        let day = sorted[i];
        while i < sorted.len() && sorted[i] == day {
            count += 1;
            i += 1;
        }
        series.push((day, count));
    }
    if series.last().is_some_and(|(d, _)| *d < today_days) {
        series.push((today_days, total));
    }
    series
}

#[allow(clippy::too_many_arguments)]
fn cefr_chart(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    thresholds: &[i64; 6],
    known_series: &[(i64, i64)],
    potential_series: &[(i64, i64)],
    known_count: i64,
    potential_count: i64,
    known_level: &str,
    potential_level: &str,
    app: &WordHunterApp,
) {
    const PAD_LEFT: f32 = 58.0;
    const PAD_RIGHT: f32 = 62.0;
    const PAD_TOP: f32 = 12.0;
    const PAD_BOTTOM: f32 = 34.0;
    let width = ui.available_width().max(160.0);
    let height: f32 = 230.0;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let painter = ui.painter().clone();

    let plot = egui::Rect::from_min_max(
        rect.min + egui::vec2(PAD_LEFT, PAD_TOP),
        rect.max - egui::vec2(PAD_RIGHT, PAD_BOTTOM),
    );
    if plot.width() <= 0.0 || plot.height() <= 0.0 {
        return;
    }

    // X range across both series (fall back to a 30-day window).
    let mut start_day = i64::MAX;
    let mut end_day = i64::MIN;
    for (day, _) in known_series.iter().chain(potential_series.iter()) {
        start_day = start_day.min(*day);
        end_day = end_day.max(*day);
    }
    if start_day == i64::MAX {
        let today = days_since_epoch();
        start_day = today - 30;
        end_day = today;
    }
    if end_day <= start_day {
        end_day = start_day + 1;
    }
    let span_days = (end_day - start_day).max(1) as f32;

    let max_threshold = *thresholds.last().unwrap_or(&10);
    let log_max =
        ((max_threshold.max(known_count).max(potential_count).max(10) as f32) * 1.15).log10();
    let x_for =
        |day: i64| -> f32 { plot.min.x + ((day - start_day) as f32 / span_days) * plot.width() };
    let y_for = |value: i64| -> f32 {
        let scaled = ((value.max(1) as f32).log10() / log_max).clamp(0.0, 1.0);
        plot.max.y - scaled * plot.height()
    };

    // Faint quarter gridlines (production standard grid).
    for i in 0..=4 {
        let y = plot.max.y - (i as f32 / 4.0) * plot.height();
        painter.line_segment(
            [egui::pos2(plot.min.x, y), egui::pos2(plot.max.x, y)],
            egui::Stroke::new(0.5, tokens.line.gamma_multiply(0.45)),
        );
    }

    // CEFR threshold dashed lines with level (left) and count (right).
    let dash_color = tokens.green.gamma_multiply(0.55);
    for (i, threshold) in thresholds.iter().enumerate() {
        let y = y_for(*threshold);
        if y < plot.min.y - 0.5 || y > plot.max.y + 0.5 {
            continue;
        }
        let mut x = plot.min.x;
        while x < plot.max.x {
            let dash_end = (x + 5.0).min(plot.max.x);
            painter.line_segment(
                [egui::pos2(x, y), egui::pos2(dash_end, y)],
                egui::Stroke::new(1.0, dash_color),
            );
            x += 9.0;
        }
        painter.text(
            egui::pos2(plot.min.x - 8.0, y),
            egui::Align2::RIGHT_CENTER,
            CEFR_LEVELS[i],
            egui::FontId::proportional(10.0),
            tokens.ink,
        );
        painter.text(
            egui::pos2(plot.max.x + 8.0, y),
            egui::Align2::LEFT_CENTER,
            format_thousands(*threshold),
            egui::FontId::proportional(10.0),
            tokens.muted,
        );
    }
    painter.rect_stroke(
        plot,
        egui::CornerRadius::ZERO,
        egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line),
        egui::StrokeKind::Inside,
    );

    if known_series.is_empty() && potential_series.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No data yet",
            egui::FontId::proportional(13.0),
            tokens.muted,
        );
        return;
    }

    // Area fill: one translucent rect per segment (series value to baseline).
    let fill_color = egui::Color32::from_rgba_unmultiplied(
        tokens.green.r(),
        tokens.green.g(),
        tokens.green.b(),
        40,
    );
    let points: Vec<egui::Pos2> = known_series
        .iter()
        .map(|(day, value)| egui::pos2(x_for(*day), y_for(*value)))
        .collect();
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (b.x - a.x).abs() > 0.1 {
            let poly = vec![
                egui::pos2(a.x, plot.max.y),
                a,
                b,
                egui::pos2(b.x, plot.max.y),
            ];
            painter.add(egui::Shape::convex_polygon(
                poly,
                fill_color,
                egui::Stroke::NONE,
            ));
        }
    }

    // Known+learning potential line (blue, translucent) behind the known line.
    if potential_count > known_count && potential_series.len() >= 2 {
        let potential_points: Vec<egui::Pos2> = potential_series
            .iter()
            .map(|(day, value)| egui::pos2(x_for(*day), y_for(*value)))
            .collect();
        let stroke = egui::Stroke::new(2.0, tokens.blue.gamma_multiply(0.45));
        for w in potential_points.windows(2) {
            painter.line_segment([w[0], w[1]], stroke);
        }
    }

    // Known line (green).
    if points.len() >= 2 {
        let stroke = egui::Stroke::new(2.0, tokens.green);
        for w in points.windows(2) {
            painter.line_segment([w[0], w[1]], stroke);
        }
    }

    // End labels (production: known count + CEFR estimate, and the
    // known+learning potential in blue above its end point).
    let mut known_label_y: Option<f32> = None;
    if let Some(&last) = points.last() {
        let known_text = format!(
            "{} {}",
            format_thousands(known_count),
            app.t("graphs.knownWords")
        );
        let text_w = known_text.chars().count() as f32 * 6.4 + 4.0;
        let (anchor, lx) = if last.x + 12.0 + text_w > plot.max.x {
            (egui::Align2::RIGHT_CENTER, last.x - 10.0)
        } else {
            (egui::Align2::LEFT_CENTER, last.x + 10.0)
        };
        let label_y = (last.y - 8.0).clamp(plot.min.y + 12.0, plot.max.y - 16.0);
        known_label_y = Some(label_y);
        painter.text(
            egui::pos2(lx, label_y),
            anchor,
            known_text,
            egui::FontId::proportional(11.0),
            tokens.ink,
        );
        painter.text(
            egui::pos2(lx, label_y + 14.0),
            anchor,
            format!("CEFR (est.): {known_level}"),
            egui::FontId::proportional(9.0),
            tokens.green,
        );
    }
    if potential_count > known_count {
        if let Some(&(_, last_value)) = potential_series.last() {
            let last_pos = egui::pos2(
                x_for(potential_series.last().map(|(d, _)| *d).unwrap_or(end_day)),
                y_for(last_value),
            );
            let potential_text = format!(
                "{} {} + {} · {}",
                format_thousands(potential_count),
                app.t("vocab.statusKnown"),
                app.t("vocab.statusLearning"),
                potential_level
            );
            let text_w = potential_text.chars().count() as f32 * 6.0 + 4.0;
            let (anchor, lx) = if last_pos.x + 12.0 + text_w > plot.max.x {
                (egui::Align2::RIGHT_CENTER, last_pos.x - 10.0)
            } else {
                (egui::Align2::LEFT_CENTER, last_pos.x + 10.0)
            };
            let mut label_y = (last_pos.y - 8.0).clamp(plot.min.y + 8.0, plot.max.y - 24.0);
            if let Some(ky) = known_label_y {
                if (label_y - ky).abs() < 26.0 {
                    label_y = (ky - 20.0).max(plot.min.y + 8.0);
                }
            }
            painter.text(
                egui::pos2(lx, label_y),
                anchor,
                potential_text,
                egui::FontId::proportional(10.0),
                tokens.blue.gamma_multiply(0.8),
            );
        }
    }

    // X-axis date labels (production: up to 5 evenly spaced ticks,
    // `MMM d`, or `MMM yyyy` for spans of a year or more).
    let n_labels = ((plot.width() / 70.0) as i64).clamp(1, 5);
    for i in 0..=n_labels {
        let day = start_day + ((end_day - start_day) * i / n_labels);
        let iso = days_to_iso(day);
        let label = axis_date_label(&iso, span_days >= 365.0);
        let x = x_for(day);
        let anchor = if i == 0 {
            egui::Align2::LEFT_TOP
        } else if i == n_labels {
            egui::Align2::RIGHT_TOP
        } else {
            egui::Align2::CENTER_TOP
        };
        painter.text(
            egui::pos2(x, plot.max.y + 8.0),
            anchor,
            label,
            egui::FontId::proportional(10.0),
            tokens.muted,
        );
    }

    // Interactive hover/touch tooltip: vertical cursor line + counts at selected day.
    let pointer = chart_pointer_pos(ui, response.id.with("cefr-tip"), &response, plot);
    if let Some(pos) = pointer {
        let ratio = ((pos.x - plot.min.x) / plot.width()).clamp(0.0, 1.0);
        let hover_day = start_day + (ratio * span_days).round() as i64;
        let sample_at = |series: &[(i64, i64)]| -> i64 {
            let mut val = 0i64;
            for &(d, v) in series {
                if d <= hover_day {
                    val = v;
                } else {
                    break;
                }
            }
            val
        };
        let k_val = sample_at(known_series);
        let p_val = sample_at(potential_series);
        let cx = x_for(hover_day).clamp(plot.min.x, plot.max.x);
        painter.line_segment(
            [egui::pos2(cx, plot.min.y), egui::pos2(cx, plot.max.y)],
            egui::Stroke::new(1.0, tokens.accent.gamma_multiply(0.75)),
        );
        let tip_text = format!(
            "{}\n{}: {}\n{} + {}: {}",
            days_to_iso(hover_day),
            app.t("vocab.statusKnown"),
            format_thousands(k_val),
            app.t("vocab.statusKnown"),
            app.t("vocab.statusLearning"),
            format_thousands(p_val),
        );
        let galley = painter.layout_no_wrap(
            tip_text,
            egui::FontId::proportional(11.0),
            tokens.ink,
        );
        let tip_size = galley.size() + egui::vec2(14.0, 10.0);
        let bounds = rect.intersect(ui.clip_rect());
        let tip_x = if cx + 10.0 + tip_size.x > bounds.max.x {
            cx - 10.0 - tip_size.x
        } else {
            cx + 10.0
        };
        let tip_y = (pos.y - tip_size.y - 8.0).max(bounds.min.y);
        let tip_rect = clamp_tooltip_rect(
            egui::Rect::from_min_size(egui::pos2(tip_x, tip_y), tip_size),
            bounds,
        );
        painter.rect_filled(tip_rect, 4.0, tokens.panel_strong);
        painter.rect_stroke(
            tip_rect,
            4.0,
            egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line),
            egui::StrokeKind::Inside,
        );
        painter.galley(tip_rect.min + egui::vec2(7.0, 5.0), galley, tokens.ink);
    }
}

/// `MMM d` (or `MMM yyyy` for long spans) from an ISO day string.
fn axis_date_label(iso: &str, with_year: bool) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = iso.split('-');
    let year = parts.next().unwrap_or("");
    let month: usize = parts.next().and_then(|m| m.parse().ok()).unwrap_or(1);
    let day: u32 = parts.next().and_then(|d| d.parse().ok()).unwrap_or(1);
    let name = MONTHS.get(month.saturating_sub(1)).unwrap_or(&"Jan");
    if with_year {
        format!("{name} {year}")
    } else {
        format!("{name} {day}")
    }
}

// --- Production chart grid (`graphs/charts.ts` renderers) ------------------
//
// The nine chart types below port the production canvas renderers to
// egui painting: due forecast, status donut, interval histogram,
// ease factors, repetitions, added over time, day of week,
// mature-vs-young donut and the FSRS scatter. (Vocab progress is the
// CEFR chart above.) Hover tooltips replace production's canvas
// hot-areas; per-chart collapsible data tables are not ported (the
// heatmap data table above remains the single table).

pub(crate) struct ChartBin {
    pub(crate) label: String,
    pub(crate) val: i64,
    pub(crate) color: egui::Color32,
}

/// Production `buildAxisTicks` (helpers.ts): nice-step axis ticks.
fn build_axis_ticks(max_value: f64, tick_count: usize) -> (f64, Vec<f64>) {
    let top = max_value.max(0.0);
    if top <= tick_count as f64 {
        return (
            tick_count as f64,
            (0..=tick_count).map(|i| i as f64).collect(),
        );
    }
    let rough = top / tick_count as f64;
    let magnitude = 10f64.powf(rough.log10().floor());
    let mut step = magnitude * 10.0;
    for multiplier in [1.0, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0] {
        if multiplier * magnitude >= rough - 1e-9 {
            step = multiplier * magnitude;
            break;
        }
    }
    if top == top.trunc() {
        step = step.ceil().max(1.0);
    }
    (
        step * tick_count as f64,
        (0..=tick_count).map(|i| i as f64 * step).collect(),
    )
}

fn fmt_tick(v: f64) -> String {
    if v == v.trunc() {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// One production `drawBarChart` canvas translated to egui painting
/// (gridlines, nice axis ticks, rounded bars, value labels, hover
/// tooltip with the bin's count).
pub(crate) fn paint_bar_chart(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    bins: &[ChartBin],
    height: f32,
) {
    let width = ui.available_width().max(160.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let painter = ui.painter().clone();
    let pad_left = 44.0;
    let pad_right = 14.0;
    let pad_top = 26.0;
    let pad_bottom = 30.0;
    let plot = egui::Rect::from_min_max(
        rect.min + egui::vec2(pad_left, pad_top),
        rect.max - egui::vec2(pad_right, pad_bottom),
    );
    if plot.width() <= 0.0 || plot.height() <= 0.0 || bins.is_empty() {
        return;
    }
    let max_val = bins.iter().map(|b| b.val).max().unwrap_or(0).max(1) as f64;
    let (axis_max, ticks) = build_axis_ticks(max_val, 4);
    for (i, tick) in ticks.iter().enumerate() {
        let y = plot.max.y - (i as f32 / (ticks.len() - 1) as f32) * plot.height();
        painter.line_segment(
            [egui::pos2(plot.min.x, y), egui::pos2(plot.max.x, y)],
            egui::Stroke::new(0.5, tokens.line.gamma_multiply(0.6)),
        );
        painter.text(
            egui::pos2(plot.min.x - 6.0, y),
            egui::Align2::RIGHT_CENTER,
            fmt_tick(*tick),
            egui::FontId::proportional(11.0),
            tokens.muted,
        );
    }
    painter.rect_stroke(
        plot,
        egui::CornerRadius::ZERO,
        egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line),
        egui::StrokeKind::Inside,
    );
    let n = bins.len() as f32;
    let slot = plot.width() / n;
    let gap = if bins.len() > 14 {
        1.5
    } else if bins.len() > 7 {
        3.0
    } else {
        6.0
    };
    let bar_w = (slot - gap).max(1.5).min(slot);
    let label_step = ((bins.len() as f32 * 52.0) / plot.width().max(1.0))
        .ceil()
        .max(1.0) as usize;
    let pointer = chart_pointer_pos(ui, response.id.with("bar-tip"), &response, plot);
    let mut hovered: Option<(usize, egui::Rect)> = None;
    for (i, bin) in bins.iter().enumerate() {
        let h = (bin.val as f32 / axis_max as f32) * plot.height();
        let x = plot.min.x + i as f32 * slot + ((slot - bar_w) * 0.5).max(0.0);
        let bar_rect = egui::Rect::from_min_max(
            egui::pos2(x, plot.max.y - h.max(0.5)),
            egui::pos2((x + bar_w).min(plot.max.x), plot.max.y),
        );
        painter.rect_filled(
            bar_rect,
            egui::CornerRadius {
                nw: 2,
                ne: 2,
                sw: 1,
                se: 1,
            },
            bin.color.gamma_multiply(0.85),
        );
        if bin.val > 0 && slot >= 18.0 {
            let ly = bar_rect.min.y - 4.0;
            if ly >= plot.min.y + 12.0 {
                painter.text(
                    egui::pos2(x + bar_w / 2.0, ly),
                    egui::Align2::CENTER_BOTTOM,
                    bin.val.to_string(),
                    egui::FontId::proportional(11.0),
                    tokens.ink,
                );
            }
        }
        if i % label_step == 0 {
            painter.text(
                egui::pos2(x + bar_w / 2.0, plot.max.y + 8.0),
                egui::Align2::CENTER_TOP,
                bin.label.clone(),
                egui::FontId::proportional(10.0),
                tokens.muted,
            );
        }
        let slot_rect = egui::Rect::from_min_max(
            egui::pos2(plot.min.x + i as f32 * slot, plot.min.y),
            egui::pos2(plot.min.x + (i + 1) as f32 * slot, plot.max.y),
        );
        if let Some(pos) = pointer {
            if slot_rect.contains(pos) {
                hovered = Some((i, slot_rect));
            }
        }
    }
    if let (Some((i, slot_rect)), Some(pos)) = (hovered, pointer) {
        let bin = &bins[i];
        painter.rect_filled(slot_rect, 2.0, tokens.accent.gamma_multiply(0.10));
        // Manual painted tooltip (like the heatmap's): egui 0.38
        // has no free show_tooltip_at_pointer helper.
        let text = format!("{}: {}", bin.label, bin.val);
        let galley = painter.layout_no_wrap(text, egui::FontId::proportional(12.0), tokens.ink);
        let tip_size = galley.size() + egui::vec2(16.0, 10.0);
        let bounds = rect.intersect(ui.clip_rect());
        let tip_x = if pos.x + 10.0 + tip_size.x > bounds.max.x {
            pos.x - 10.0 - tip_size.x
        } else {
            pos.x + 10.0
        };
        let tip_y = pos.y - tip_size.y - 10.0;
        let tip = clamp_tooltip_rect(
            egui::Rect::from_min_size(egui::pos2(tip_x, tip_y), tip_size),
            bounds,
        );
        painter.rect_filled(tip, 4.0, tokens.panel_strong);
        painter.rect_stroke(
            tip,
            4.0,
            egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line),
            egui::StrokeKind::Inside,
        );
        painter.galley(tip.min + egui::vec2(8.0, 5.0), galley, tokens.ink);
    }
}

/// One chart cell: production graph-cell frame with a centered title
/// (and optional subtitle) above the painted chart.
fn chart_cell(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    title: &str,
    subtitle: Option<String>,
    content: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .fill(tokens.panel_strong)
        .stroke(egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(title).strong().color(tokens.ink));
            });
            if let Some(subtitle) = subtitle {
                ui.vertical_centered(|ui| {
                    ui.label(egui::RichText::new(subtitle).small().color(tokens.muted));
                });
            }
            ui.add_space(6.0);
            content(ui);
        });
    ui.add_space(12.0);
}

/// Production donut charts (status distribution / mature-vs-young):
/// filled slices from -90°, panel-colored center hole with the total.
/// Returns the clicked slice index (production's status donut opens
/// the Vocabulary filtered to that status).
fn paint_donut(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    slices: &[(String, i64, egui::Color32)],
    inner_ratio: f32,
    total: i64,
    total_label: &str,
    height: f32,
) -> Option<usize> {
    let width = ui.available_width().max(160.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let painter = ui.painter().clone();
    let center = egui::pos2(rect.center().x, rect.center().y);
    let r = (height / 2.0 - 12.0).min(width / 2.0 - 10.0).max(10.0);
    let ir = r * inner_ratio;
    let raw_total = total.max(0);
    let denom = raw_total.max(1);
    let mut angle = -std::f32::consts::FRAC_PI_2;
    let mut ranges: Vec<(f32, f32)> = Vec::with_capacity(slices.len());
    for (_, val, color) in slices {
        let sweep = (*val).max(0) as f32 / denom as f32 * std::f32::consts::TAU;
        if sweep > 0.0 {
            // Triangle fan (each sub-triangle is convex, unlike a
            // >180-degree slice polygon).
            let steps = ((sweep * 57.3).ceil() as usize).max(2);
            // Overlapping sub-triangles (angles expanded by 40% of a
            // step on both sides, rim +0.75px) hide the anti-aliasing
            // seams between fan triangles.
            let step_angle = sweep / steps as f32;
            for k in 0..steps {
                let a0 = angle + step_angle * (k as f32 - 0.4);
                let a1 = angle + step_angle * ((k + 1) as f32 + 0.4);
                let p0 = egui::pos2(
                    center.x + (r + 0.75) * a0.cos(),
                    center.y + (r + 0.75) * a0.sin(),
                );
                let p1 = egui::pos2(
                    center.x + (r + 0.75) * a1.cos(),
                    center.y + (r + 0.75) * a1.sin(),
                );
                painter.add(egui::Shape::convex_polygon(
                    vec![center, p0, p1],
                    *color,
                    egui::Stroke::NONE,
                ));
            }
        }
        ranges.push((angle, angle + sweep));
        angle += sweep;
    }
    painter.circle_filled(center, ir, tokens.panel_strong);
    painter.text(
        egui::pos2(center.x, center.y - 5.0),
        egui::Align2::CENTER_CENTER,
        raw_total.to_string(),
        egui::FontId::proportional(20.0),
        tokens.ink,
    );
    painter.text(
        egui::pos2(center.x, center.y + 15.0),
        egui::Align2::CENTER_CENTER,
        total_label.to_string(),
        egui::FontId::proportional(10.0),
        tokens.muted,
    );
    if response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let dx = pos.x - center.x;
            let dy = pos.y - center.y;
            let dist = (dx * dx + dy * dy).sqrt();
            if (ir..=r).contains(&dist) {
                let mut a = dy.atan2(dx);
                if a < -std::f32::consts::FRAC_PI_2 {
                    a += std::f32::consts::TAU;
                }
                for (idx, (start, end)) in ranges.iter().enumerate() {
                    let sa = if *start < -std::f32::consts::FRAC_PI_2 {
                        start + std::f32::consts::TAU
                    } else {
                        *start
                    };
                    let ea = if *end < -std::f32::consts::FRAC_PI_2 {
                        end + std::f32::consts::TAU
                    } else {
                        *end
                    };
                    if a >= sa && a <= ea && slices[idx].1 > 0 {
                        return Some(idx);
                    }
                }
            }
        }
    }
    None
}

fn donut_legend(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    slices: &[(String, i64, egui::Color32)],
) {
    ui.horizontal_wrapped(|ui| {
        for (label, val, color) in slices {
            if *val <= 0 {
                continue;
            }
            let (_, swatch) = ui.allocate_space(egui::vec2(10.0, 10.0));
            ui.painter().rect_filled(swatch, 2.0, *color);
            ui.label(egui::RichText::new(format!("{label}: {val}")).color(tokens.ink));
            ui.add_space(14.0);
        }
    });
}

/// Production `projectDueBuckets` + all-time monthly variant: bins of
/// upcoming reviews (with one simulated good review for due cards in
/// recent mode), an overdue-first bin in all mode returns it first
/// through the returned bins order (recent mode puts overdue first
/// too), plus `(total, overdue)` counts.
#[allow(clippy::too_many_arguments)]
pub(crate) fn due_forecast_bins(
    entries: &[WordEntry],
    today_days: i64,
    all_time: bool,
    auto_add_learning_only: bool,
    algorithm: &str,
    overdue_label: &str,
    today_label: &str,
    month_labels: &[String],
    tokens: &crate::app::ThemeTokens,
    horizon: usize,
) -> (Vec<ChartBin>, i64, i64) {
    if all_time {
        let mut counts: BTreeMap<String, i64> = BTreeMap::new();
        let mut overdue = 0i64;
        let mut total = 0i64;
        let mut latest = today_days;
        for e in entries {
            if !srs::is_in_review_queue(e, auto_add_learning_only) {
                continue;
            }
            total += 1;
            let nd = if e.next_date.is_empty() {
                today_days
            } else if let Some(d) = iso_to_days(&e.next_date) {
                d
            } else {
                continue;
            };
            let delta = nd - today_days;
            if delta < 0 {
                overdue += 1;
                continue;
            }
            latest = latest.max(nd);
            *counts.entry(days_to_iso(nd)[..7].to_string()).or_insert(0) += 1;
        }
        let (ty, tm) = iso_year_month(today_days);
        let (raw_ly, lm) = iso_year_month(latest);
        let ly = raw_ly.min(ty + 50);
        let month_span = (ly - ty) * 12 + (lm - tm);
        let mut bins: Vec<ChartBin> = Vec::new();
        if month_span > 24 {
            for year in ty..=ly {
                let val = counts
                    .iter()
                    .filter(|(k, _)| k.starts_with(&format!("{year:04}")))
                    .map(|(_, v)| *v)
                    .sum();
                bins.push(ChartBin {
                    label: year.to_string(),
                    val,
                    color: tokens.blue,
                });
            }
        } else {
            for offset in 0..=month_span {
                let total_month = ty * 12 + (tm - 1) + offset;
                let (y, m) = (total_month.div_euclid(12), total_month.rem_euclid(12) + 1);
                let key = format!("{y:04}-{m:02}");
                let label = if m == 1 {
                    format!("{} {y}", month_name(month_labels, m))
                } else {
                    month_name(month_labels, m)
                };
                bins.push(ChartBin {
                    label,
                    val: counts.get(&key).copied().unwrap_or(0),
                    color: tokens.blue,
                });
            }
        }
        if overdue > 0 {
            bins.insert(
                0,
                ChartBin {
                    label: overdue_label.to_string(),
                    val: overdue,
                    color: tokens.red,
                },
            );
        }
        (bins, total, overdue)
    } else {
        let mut buckets = vec![0i64; horizon];
        let mut overdue = 0i64;
        let mut total = 0i64;
        for e in entries {
            if !srs::is_in_review_queue(e, auto_add_learning_only) {
                continue;
            }
            let nd = if e.next_date.is_empty() {
                today_days
            } else if let Some(d) = iso_to_days(&e.next_date) {
                d
            } else {
                continue;
            };
            total += 1;
            let delta = nd - today_days;
            if delta < 0 {
                overdue += 1;
            } else if delta < horizon as i64 {
                buckets[delta as usize] += 1;
            }
            if delta <= 0 {
                let (_, sim_next) = srs::simulate_next_review(e, 4, algorithm);
                if let Some(sd) = iso_to_days(&sim_next).map(|d| d - today_days) {
                    if sd > 0 && sd < horizon as i64 {
                        buckets[sd as usize] += 1;
                    }
                }
            }
        }
        let mut bins: Vec<ChartBin> = Vec::new();
        if overdue > 0 {
            bins.push(ChartBin {
                label: overdue_label.to_string(),
                val: overdue,
                color: tokens.red,
            });
        }
        for (d, count) in buckets.iter().enumerate() {
            bins.push(ChartBin {
                label: if d == 0 {
                    today_label.to_string()
                } else {
                    format!("+{d}")
                },
                val: *count,
                color: if d == 0 { tokens.green } else { tokens.blue },
            });
        }
        (bins, total, overdue)
    }
}

fn iso_year_month(days: i64) -> (i64, i64) {
    let iso = days_to_iso(days);
    let year: i64 = iso.get(0..4).and_then(|s| s.parse().ok()).unwrap_or(1970);
    let month: i64 = iso.get(5..7).and_then(|s| s.parse().ok()).unwrap_or(1);
    (year, month)
}

fn month_name(month_labels: &[String], month: i64) -> String {
    month_labels
        .get((month - 1) as usize)
        .cloned()
        .unwrap_or_default()
}

pub(crate) fn interval_bins(
    entries: &[WordEntry],
    labels: &[String],
    color: egui::Color32,
) -> Vec<ChartBin> {
    let limits: [f64; 8] = [
        f64::NEG_INFINITY,
        0.0,
        3.0,
        7.0,
        14.0,
        30.0,
        90.0,
        f64::INFINITY,
    ];
    let mut bins: Vec<ChartBin> = labels
        .iter()
        .map(|label| ChartBin {
            label: label.clone(),
            val: 0,
            color,
        })
        .collect();
    for e in entries {
        if e.status == VocabStatus::Ignored || e.status == VocabStatus::Known {
            continue;
        }
        let interval = e.interval as f64;
        for i in 0..bins.len() {
            if interval >= limits[i] && interval <= limits[i + 1] {
                bins[i].val += 1;
                break;
            }
        }
    }
    bins
}

pub(crate) fn ease_bins(
    entries: &[WordEntry],
    range_labels: &[String],
    leech_label: &str,
    colors: &[egui::Color32],
    default_color: egui::Color32,
) -> Vec<ChartBin> {
    let thresholds = [1.3, 1.6, 2.0, 2.5, 3.0, f64::INFINITY];
    let mut labels = vec![leech_label.to_string()];
    labels.extend(range_labels.iter().cloned());
    let mut bins: Vec<ChartBin> = labels
        .iter()
        .enumerate()
        .map(|(i, label)| ChartBin {
            label: label.clone(),
            val: 0,
            color: colors.get(i).copied().unwrap_or(default_color),
        })
        .collect();
    for e in entries {
        if e.status == VocabStatus::Ignored
            || e.status == VocabStatus::Known
            || e.srs_algorithm == "fsrs"
        {
            continue;
        }
        let ease = if e.efactor.is_finite() {
            e.efactor
        } else {
            2.5
        };
        if let Some(index) = thresholds.iter().position(|t| ease <= *t) {
            if let Some(bin) = bins.get_mut(index) {
                bin.val += 1;
            }
        }
    }
    bins
}

pub(crate) fn repetition_bins(
    entries: &[WordEntry],
    labels: &[String],
    color: egui::Color32,
) -> Vec<ChartBin> {
    let limits: [f64; 7] = [f64::NEG_INFINITY, 0.0, 1.0, 3.0, 7.0, 15.0, f64::INFINITY];
    let mut bins: Vec<ChartBin> = labels
        .iter()
        .map(|label| ChartBin {
            label: label.clone(),
            val: 0,
            color,
        })
        .collect();
    for e in entries {
        if e.status == VocabStatus::Ignored || e.status == VocabStatus::Known {
            continue;
        }
        let rep = e.repetition as f64;
        for i in 0..bins.len() {
            if rep >= limits[i] && rep <= limits[i + 1] {
                bins[i].val += 1;
                break;
            }
        }
    }
    bins
}

fn added_bins(
    entries: &[WordEntry],
    today_days: i64,
    all_time: bool,
    month_labels: &[String],
    color: egui::Color32,
) -> Vec<ChartBin> {
    let mut by_month: BTreeMap<(i64, i64), i64> = BTreeMap::new();
    let mut by_year: BTreeMap<i64, i64> = BTreeMap::new();
    let mut first_day: Option<i64> = None;
    for e in entries {
        if e.status == VocabStatus::Ignored {
            continue;
        }
        let Some(d) = e.added_at.get(..10).and_then(iso_to_days) else {
            continue;
        };
        let (y, m) = iso_year_month(d);
        if !(1970..=2100).contains(&y) {
            continue;
        }
        *by_month.entry((y, m)).or_insert(0) += 1;
        *by_year.entry(y).or_insert(0) += 1;
        first_day = Some(first_day.map_or(d, |cur| cur.min(d)));
    }
    let (ty, tm) = iso_year_month(today_days);
    if !all_time {
        let mut bins: Vec<ChartBin> = Vec::with_capacity(12);
        for back in (0..12).rev() {
            let total_month = ty * 12 + (tm - 1) - back;
            let (y, m) = (total_month.div_euclid(12), total_month.rem_euclid(12) + 1);
            bins.push(ChartBin {
                label: month_name(month_labels, m),
                val: by_month.get(&(y, m)).copied().unwrap_or(0),
                color,
            });
        }
        return bins;
    }
    let Some(first) = first_day else {
        return vec![ChartBin {
            label: month_name(month_labels, tm),
            val: 0,
            color,
        }];
    };
    let (fy, fm) = iso_year_month(first);
    let fy = fy.clamp(1970, 2100);
    let ty = ty.clamp(fy, 2100);
    let month_span = ((ty - fy) * 12 + (tm - fm)).max(0);
    if month_span > 24 {
        return (fy..=ty)
            .map(|y| ChartBin {
                label: y.to_string(),
                val: by_year.get(&y).copied().unwrap_or(0),
                color,
            })
            .collect();
    }
    let mut bins: Vec<ChartBin> = Vec::with_capacity(month_span as usize + 1);
    for offset in 0..=month_span {
        let total_month = fy * 12 + (fm - 1) + offset;
        let (y, m) = (total_month.div_euclid(12), total_month.rem_euclid(12) + 1);
        let label = if m == 1 {
            format!("{} {y}", month_name(month_labels, m))
        } else {
            month_name(month_labels, m)
        };
        bins.push(ChartBin {
            label,
            val: by_month.get(&(y, m)).copied().unwrap_or(0),
            color,
        });
    }
    bins
}

/// Production `countReviewsByWeekday`: reviews_by_day counts by local
/// weekday (Sun=0), plus entries reviewed before the counter starts.
fn weekday_counts(entries: &[WordEntry], reviews_by_day: &BTreeMap<String, i64>) -> [i64; 7] {
    let mut counts = [0i64; 7];
    let mut first_counted = "";
    for (day, reviews) in reviews_by_day {
        if *reviews > 0 {
            if first_counted.is_empty() || day.as_str() < first_counted {
                first_counted = day.as_str();
            }
            if let Some(days) = iso_to_days(day) {
                counts[weekday_sun0(days) as usize] += *reviews;
            }
        }
    }
    for e in entries {
        if e.status == VocabStatus::Ignored {
            continue;
        }
        let Some(day_str) = e.last_reviewed_at.get(..10) else {
            continue;
        };
        if !first_counted.is_empty() && day_str >= first_counted {
            continue;
        }
        if let Some(days) = iso_to_days(day_str) {
            counts[weekday_sun0(days) as usize] += 1;
        }
    }
    counts
}

fn weekday_sun0(days_since_epoch: i64) -> i64 {
    // 1970-01-01 (day 0) was a Thursday (= 4 with Sunday = 0).
    (days_since_epoch + 4).rem_euclid(7)
}

fn mature_young_counts(entries: &[WordEntry]) -> (i64, i64) {
    let (mut young, mut mature) = (0i64, 0i64);
    for e in entries {
        if e.status == VocabStatus::Ignored {
            continue;
        }
        if e.interval >= 21 {
            mature += 1;
        } else {
            young += 1;
        }
    }
    (young, mature)
}

fn fsrs_points(entries: &[WordEntry]) -> Vec<(f64, f64)> {
    entries
        .iter()
        .filter(|e| {
            e.status != VocabStatus::Ignored
                && e.srs_algorithm == "fsrs"
                && e.stability.is_finite()
                && e.difficulty.is_finite()
                && e.stability > 0.0
        })
        .map(|e| (e.stability, e.difficulty))
        .collect()
}

fn paint_scatter(
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    points: &[(f64, f64)],
    height: f32,
) {
    let width = ui.available_width().max(160.0);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let painter = ui.painter().clone();
    let pad_left = 52.0;
    let pad_right = 20.0;
    let pad_top = 8.0;
    let pad_bottom = 54.0;
    let plot = egui::Rect::from_min_max(
        rect.min + egui::vec2(pad_left, pad_top),
        rect.max - egui::vec2(pad_right, pad_bottom),
    );
    if plot.width() <= 0.0 || plot.height() <= 0.0 {
        return;
    }
    let max_s = points.iter().map(|p| p.0).fold(1.0f64, f64::max);
    let (axis_max, ticks) = build_axis_ticks(max_s, 4);
    for (i, tick) in ticks.iter().enumerate().take(5) {
        let y = plot.max.y - (i as f32 / 4.0) * plot.height();
        painter.line_segment(
            [egui::pos2(plot.min.x, y), egui::pos2(plot.max.x, y)],
            egui::Stroke::new(0.5, tokens.line.gamma_multiply(0.6)),
        );
        let x = plot.min.x + (i as f32 / 4.0) * plot.width();
        painter.line_segment(
            [egui::pos2(x, plot.min.y), egui::pos2(x, plot.max.y)],
            egui::Stroke::new(0.5, tokens.line.gamma_multiply(0.6)),
        );
        painter.text(
            egui::pos2(plot.min.x - 6.0, y),
            egui::Align2::RIGHT_CENTER,
            fmt_tick(*tick),
            egui::FontId::proportional(11.0),
            tokens.muted,
        );
        painter.text(
            egui::pos2(x, plot.max.y + 8.0),
            egui::Align2::CENTER_TOP,
            fmt_tick((i as f64 / 4.0) * 10.0),
            egui::FontId::proportional(11.0),
            tokens.muted,
        );
    }
    painter.rect_stroke(
        plot,
        egui::CornerRadius::ZERO,
        egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line),
        egui::StrokeKind::Inside,
    );
    let pointer = chart_pointer_pos(ui, response.id.with("scatter-tip"), &response, plot);
    let hit_radius = if cfg!(target_os = "android") || ui.ctx().input(|i| i.any_touches()) {
        24.0
    } else {
        14.0
    };
    let mut nearest: Option<(f32, egui::Pos2, f64, f64)> = None;
    for &(s, d) in points {
        let x = plot.min.x + (d / 10.0) as f32 * plot.width();
        let y = plot.max.y - (s / axis_max) as f32 * plot.height();
        let pos = egui::pos2(
            x.clamp(plot.min.x, plot.max.x),
            y.clamp(plot.min.y, plot.max.y),
        );
        painter.circle_filled(pos, 4.0, tokens.blue);
        painter.circle_filled(pos, 2.5, tokens.panel_strong);
        if let Some(hp) = pointer {
            let dist = hp.distance(pos);
            if dist <= hit_radius && nearest.is_none_or(|(best, _, _, _)| dist < best) {
                nearest = Some((dist, pos, s, d));
            }
        }
    }
    if let Some((_, pos, s, d)) = nearest {
        painter.circle_stroke(pos, 6.0, egui::Stroke::new(1.5, tokens.accent));
        let text = format!("S: {s:.1}d · D: {d:.1}");
        let galley = painter.layout_no_wrap(text, egui::FontId::proportional(11.0), tokens.ink);
        let tip_size = galley.size() + egui::vec2(12.0, 8.0);
        let bounds = rect.intersect(ui.clip_rect());
        let tip = clamp_tooltip_rect(
            egui::Rect::from_min_size(pos + egui::vec2(10.0, -tip_size.y - 8.0), tip_size),
            bounds,
        );
        painter.rect_filled(tip, 4.0, tokens.panel_strong);
        painter.rect_stroke(
            tip,
            4.0,
            egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line),
            egui::StrokeKind::Inside,
        );
        painter.galley(tip.min + egui::vec2(6.0, 4.0), galley, tokens.ink);
    }
}

/// The production chart grid below the CEFR chart: due forecast,
/// status donut, intervals, ease, repetitions, added over time, day
/// of week, mature-vs-young and the FSRS scatter, in production order.
fn charts_grid(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    entries: &[WordEntry],
    month_labels: &[String],
    today_days: i64,
    selected_range: GraphRange,
) {
    let all_time = selected_range == GraphRange::All;
    let auto_add_learning_only = app.data.prefs.auto_add_learning_only;
    let bin_labels = |key: &str, fallback: &[&str]| -> Vec<String> {
        let raw = app.t(key);
        let parts: Vec<String> = raw.split('|').map(|s| s.to_string()).collect();
        if parts.len() == fallback.len() {
            parts
        } else {
            fallback.iter().map(|s| s.to_string()).collect()
        }
    };
    let (due_bins, due_total, due_overdue) = due_forecast_bins(
        entries,
        today_days,
        all_time,
        auto_add_learning_only,
        &app.data.prefs.srs_algorithm,
        &app.t("graphs.overdue"),
        &app.t("graphs.today"),
        month_labels,
        tokens,
        30,
    );
    let due_title = {
        let t = app.t("graphs.dueForecast");
        if all_time {
            let base = t.split(" (").next().unwrap_or(&t).trim_end();
            format!("{base} · {}", app.t("graphs.rangeAll"))
        } else {
            t
        }
    };
    let due_subtitle = app
        .t("graphs.totalReviews")
        .replace("{n}", &due_total.to_string())
        .replace("{overdue}", &due_overdue.to_string());
    let color_new = crate::app::parse_hex_color(&app.data.prefs.color_new, tokens.red);
    let color_learning =
        crate::app::parse_hex_color(&app.data.prefs.color_learning, tokens.amber);
    let color_known = crate::app::parse_hex_color(&app.data.prefs.color_known, tokens.green);
    let status_slices: Vec<(String, i64, egui::Color32)> = [
        (app.t("vocab.statusNew"), VocabStatus::New, color_new),
        (
            app.t("vocab.statusLearning"),
            VocabStatus::Learning,
            color_learning,
        ),
        (app.t("vocab.statusKnown"), VocabStatus::Known, color_known),
    ]
    .iter()
    .map(|(label, status, color)| {
        let n = entries.iter().filter(|e| e.status == *status).count() as i64;
        (label.clone(), n, *color)
    })
    .collect();
    let interval_labels = bin_labels(
        "graphs.binIntervalLabels",
        &["0", "1–3", "4–7", "8–14", "15–30", "31–90", "90+"],
    );
    let interval_data = interval_bins(entries, &interval_labels, tokens.blue);
    let ease_labels = bin_labels(
        "graphs.binEaseLabels",
        &["1.4-1.6", "1.7-2.0", "2.1-2.5", "2.6-3.0", ">3.0"],
    );
    let ease_data = ease_bins(
        entries,
        &ease_labels,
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
    let ease_total: i64 = ease_data.iter().map(|b| b.val).sum();
    let rep_labels = bin_labels(
        "graphs.binRepsLabels",
        &["0", "1", "2–3", "4–7", "8–15", "15+"],
    );
    let rep_data = repetition_bins(entries, &rep_labels, tokens.green);
    let added_data = added_bins(entries, today_days, all_time, month_labels, tokens.amber);
    let added_title = {
        let t = app.t("graphs.addedOverTime");
        if all_time {
            let base = t.split(" (").next().unwrap_or(&t).trim_end();
            format!("{base} · {}", app.t("graphs.rangeAll"))
        } else {
            t
        }
    };
    let reviews_by_day = app
        .data
        .profile()
        .map(merged_activity_by_day)
        .unwrap_or_default();
    let weekday = weekday_counts(entries, &reviews_by_day);
    let (young, mature) = mature_young_counts(entries);
    let scatter = fsrs_points(entries);

    let cols = if ui.available_width() < 760.0 { 1 } else { 2 };
    let mut status_clicked: Option<usize> = None;
    let table_summary_label = app.t("graphs.dataTableSummary");
    let show_bins_table = |ui: &mut egui::Ui, id_salt: &str, bins: &[ChartBin]| {
        egui::CollapsingHeader::new(
            egui::RichText::new(&table_summary_label)
                .small()
                .color(tokens.accent),
        )
        .id_salt(id_salt)
        .default_open(false)
        .show(ui, |ui| {
            for b in bins {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&b.label).small().color(tokens.muted));
                    ui.label(egui::RichText::new(b.val.to_string()).small().color(tokens.ink));
                });
            }
        });
    };
    let show_slices_table = |ui: &mut egui::Ui, id_salt: &str, slices: &[(String, i64, egui::Color32)]| {
        egui::CollapsingHeader::new(
            egui::RichText::new(&table_summary_label)
                .small()
                .color(tokens.accent),
        )
        .id_salt(id_salt)
        .default_open(false)
        .show(ui, |ui| {
            for (label, val, _) in slices {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(label).small().color(tokens.muted));
                    ui.label(egui::RichText::new(val.to_string()).small().color(tokens.ink));
                });
            }
        });
    };
    ui.columns(cols, |columns| {
        for (col_offset, ui) in columns.iter_mut().enumerate().take(cols) {
            for idx in (0..9).filter(|i| i % cols == col_offset) {
                match idx {
                    0 => chart_cell(ui, tokens, &due_title, Some(due_subtitle.clone()), |ui| {
                        paint_bar_chart(ui, tokens, &due_bins, 190.0);
                        show_bins_table(ui, "tbl-due", &due_bins);
                    }),
                    1 => {
                        let slices = status_slices.clone();
                        let total_cards: i64 = slices.iter().map(|s| s.1).sum();
                        let mut clicked_here = None;
                        chart_cell(
                            ui,
                            tokens,
                            &app.t("graphs.statusDistribution"),
                            None,
                            |ui| {
                                clicked_here = paint_donut(
                                    ui,
                                    tokens,
                                    &slices,
                                    0.58,
                                    total_cards,
                                    &app.t("graphs.totalCards"),
                                    190.0,
                                );
                                donut_legend(ui, tokens, &slices);
                                show_slices_table(ui, "tbl-status", &slices);
                            },
                        );
                        status_clicked = clicked_here;
                    }
                    2 => chart_cell(ui, tokens, &app.t("graphs.intervals"), None, |ui| {
                        paint_bar_chart(ui, tokens, &interval_data, 190.0);
                        show_bins_table(ui, "tbl-intervals", &interval_data);
                    }),
                    3 => {
                        let title = app.t("graphs.easeDistribution");
                        if ease_total == 0 {
                            chart_cell(ui, tokens, &title, None, |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(28.0);
                                    ui.label(
                                        egui::RichText::new(app.t("graphs.noEaseData"))
                                            .color(tokens.muted),
                                    );
                                    ui.add_space(28.0);
                                });
                            });
                        } else {
                            chart_cell(ui, tokens, &title, None, |ui| {
                                paint_bar_chart(ui, tokens, &ease_data, 190.0);
                                show_bins_table(ui, "tbl-ease", &ease_data);
                            });
                        }
                    }
                    4 => chart_cell(ui, tokens, &app.t("graphs.repetitions"), None, |ui| {
                        paint_bar_chart(ui, tokens, &rep_data, 190.0);
                        show_bins_table(ui, "tbl-reps", &rep_data);
                    }),
                    5 => chart_cell(ui, tokens, &added_title, None, |ui| {
                        paint_bar_chart(ui, tokens, &added_data, 190.0);
                        show_bins_table(ui, "tbl-added", &added_data);
                    }),
                    6 => {
                        let day_keys = [
                            "graphs.sunday",
                            "graphs.monday",
                            "graphs.tuesday",
                            "graphs.wednesday",
                            "graphs.thursday",
                            "graphs.friday",
                            "graphs.saturday",
                        ];
                        let day_bins: Vec<ChartBin> = day_keys
                            .iter()
                            .enumerate()
                            .map(|(i, key)| ChartBin {
                                label: app.t(key),
                                val: weekday[i],
                                color: if i == 0 { tokens.green } else { tokens.blue },
                            })
                            .collect();
                        chart_cell(ui, tokens, &app.t("graphs.dayOfWeek"), None, |ui| {
                            paint_bar_chart(ui, tokens, &day_bins, 190.0);
                            show_bins_table(ui, "tbl-weekday", &day_bins);
                        });
                    }
                    7 => {
                        let slices: Vec<(String, i64, egui::Color32)> = vec![
                            (app.t("graphs.young"), young, tokens.amber),
                            (app.t("graphs.mature"), mature, tokens.green),
                        ];
                        let total_cards = young + mature;
                        chart_cell(ui, tokens, &app.t("graphs.matureVsYoung"), None, |ui| {
                            let _ = paint_donut(
                                ui,
                                tokens,
                                &slices,
                                0.55,
                                total_cards,
                                &app.t("graphs.totalCards"),
                                190.0,
                            );
                            donut_legend(ui, tokens, &slices);
                            show_slices_table(ui, "tbl-mature", &slices);
                        });
                    }
                    _ => {
                        let title = app.t("graphs.fsrsTitle");
                        if scatter.is_empty() {
                            chart_cell(ui, tokens, &title, None, |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.add_space(28.0);
                                    ui.label(
                                        egui::RichText::new(app.t("graphs.noFsrsData"))
                                            .color(tokens.muted),
                                    );
                                    ui.add_space(28.0);
                                });
                            });
                        } else {
                            chart_cell(ui, tokens, &title, None, |ui| {
                                ui.label(
                                    egui::RichText::new(app.t("graphs.stability"))
                                        .small()
                                        .color(tokens.muted),
                                );
                                paint_scatter(ui, tokens, &scatter, 190.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        egui::RichText::new(app.t("graphs.difficulty"))
                                            .small()
                                            .color(tokens.muted),
                                    );
                                });
                                egui::CollapsingHeader::new(
                                    egui::RichText::new(&table_summary_label)
                                        .small()
                                        .color(tokens.accent),
                                )
                                .id_salt("tbl-fsrs")
                                .default_open(false)
                                .show(ui, |ui| {
                                    for (s, d) in scatter.iter().take(200) {
                                        ui.label(
                                            egui::RichText::new(format!("S: {s:.1}d · D: {d:.2}"))
                                                .small()
                                                .color(tokens.muted),
                                        );
                                    }
                                });
                            });
                        }
                    }
                }
            }
        }
    });
    if let Some(idx) = status_clicked {
        let status = [VocabStatus::New, VocabStatus::Learning, VocabStatus::Known][idx];
        crate::views::vocab::set_status_filter(vec![status]);
        app.goto(crate::app::View::Vocabulary);
    }
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).round() as u8
}

/// Heat color for a day: empty = faint panel color, otherwise 4 real quartile
/// buckets `(p25, p50, p75)` across non-zero days blending toward `accent`.
fn heat_color(
    count: i64,
    quartiles: (i64, i64, i64),
    empty: egui::Color32,
    accent: egui::Color32,
) -> egui::Color32 {
    if count <= 0 {
        return empty;
    }
    let (p25, p50, p75) = quartiles;
    let t = if count <= p25 {
        0.30
    } else if count <= p50 {
        0.52
    } else if count <= p75 {
        0.74
    } else {
        1.0
    };
    egui::Color32::from_rgb(
        lerp_u8(empty.r(), accent.r(), t),
        lerp_u8(empty.g(), accent.g(), t),
        lerp_u8(empty.b(), accent.b(), t),
    )
}

/// Sunday-aligned heatmap over the last `days` days inside a horizontal
/// ScrollArea (12px cells + 3px gap, auto-scrolled to latest weeks) with
/// month/year labels above the grid and quartile intensity scaling.
pub(crate) fn heatmap(
    ui: &mut egui::Ui,
    reviews: &BTreeMap<String, i64>,
    today_days: i64,
    days: i64,
    month_labels: &[&str; 12],
    accent: egui::Color32,
) {
    let days = days.max(1);
    let first_day = today_days - (days - 1);
    let start_sunday = first_day - weekday_sun0(first_day);
    let total_slots = (today_days - start_sunday + 1).max(1);
    let n_cols = ((total_slots + 6) / 7).max(1);
    let cols = n_cols as f32;
    let cell: f32 = 12.0;
    let gap: f32 = 3.0;
    let step: f32 = cell + gap;
    let labels_h: f32 = 16.0;
    let show_year = total_slots > 420;
    let size = egui::vec2(cols * step - gap + 20.0, labels_h + 7.0 * step - gap);
    let mut nonzero: Vec<i64> = reviews
        .iter()
        .filter(|(iso, c)| {
            **c > 0 && iso_to_days(iso).is_some_and(|d| d >= first_day && d <= today_days)
        })
        .map(|(_, c)| *c)
        .collect();
    nonzero.sort_unstable();
    let quartiles = if nonzero.is_empty() {
        (1, 2, 3)
    } else {
        let q = |num: usize| nonzero[(nonzero.len().saturating_sub(1) * num) / 4];
        (q(1), q(2), q(3))
    };
    let scroll_id = ui.scope_id().with(("heatmap-scroll", days));
    let mut scroll = egui::ScrollArea::horizontal()
        .id_salt(scroll_id)
        .auto_shrink([false, true]);
    if ui.ctx().data(|d| d.get_temp::<i64>(scroll_id)) != Some(days) {
        let initial_offset = (size.x - ui.available_width()).max(0.0);
        scroll = scroll.horizontal_scroll_offset(initial_offset);
        ui.ctx().data_mut(|d| d.insert_temp(scroll_id, days));
    }
    scroll.show(ui, |ui| {
        // Use Sense::click() so horizontal touch-dragging still scrolls the 52-week
        // ScrollArea while tapping any day cell pins its tooltip via chart_pointer_pos.
        let (outer, response) = ui.allocate_exact_size(size, egui::Sense::click());
        let rect = egui::Rect::from_min_max(outer.min + egui::vec2(0.0, labels_h), outer.max);
        let clip = ui.clip_rect();
        let empty = ui.visuals().faint_bg_color;
        let pointer = chart_pointer_pos(ui, response.id.with("heatmap-tip"), &response, rect);
        let painter = ui.painter().clone();
        let mut tooltip: Option<(egui::Rect, String)> = None;

        let mut last_label_x: f32 = f32::NEG_INFINITY;
        let mut last_month: Option<(usize, &str)> = None;
        for col in 0..n_cols {
            let day_days = (start_sunday + col * 7).max(first_day);
            let iso = days_to_iso(day_days);
            let month: usize = iso.get(5..7).and_then(|m| m.parse().ok()).unwrap_or(1);
            let year_short = iso.get(2..4).unwrap_or("");
            if last_month.is_some_and(|(m, _)| m == month) {
                continue;
            }
            let x = rect.min.x + col as f32 * step;
            let min_spacing = if show_year { 48.0 } else { 34.0 };
            if x - last_label_x < min_spacing && last_label_x.is_finite() {
                continue;
            }
            last_month = Some((month, if year_short.is_empty() { "" } else { "y" }));
            last_label_x = x;
            let base = month_labels
                .get(month.saturating_sub(1))
                .copied()
                .unwrap_or("");
            if !base.is_empty() && x + 26.0 <= outer.right() {
                let label = if show_year && !year_short.is_empty() {
                    format!("{base} '{year_short}")
                } else {
                    base.to_string()
                };
                painter.text(
                    egui::pos2(x, rect.min.y - 5.0),
                    egui::Align2::LEFT_BOTTOM,
                    label,
                    egui::FontId::proportional(11.0),
                    ui.visuals().weak_text_color(),
                );
            }
        }

        for slot in 0..total_slots {
            let day_days = start_sunday + slot;
            if day_days < first_day || day_days > today_days {
                continue;
            }
            let iso = days_to_iso(day_days);
            let count = reviews.get(&iso).copied().unwrap_or(0);
            let col = (slot / 7) as f32;
            let row = weekday_sun0(day_days) as f32;
            let cell_rect = egui::Rect::from_min_max(
                rect.min + egui::vec2(col * step, row * step),
                rect.min + egui::vec2(col * step + cell, row * step + cell),
            );
            painter.rect_filled(cell_rect, 2.0, heat_color(count, quartiles, empty, accent));
            let hit_rect = egui::Rect::from_min_max(
                rect.min + egui::vec2(col * step, row * step),
                rect.min + egui::vec2((col + 1.0) * step, (row + 1.0) * step),
            );
            if let Some(pos) = pointer {
                if hit_rect.contains(pos) {
                    tooltip = Some((cell_rect, format!("{iso}: {count}")));
                }
            }
        }

        if let (Some(pos), Some((sel_cell, text))) = (pointer, tooltip) {
            painter.rect_stroke(
                sel_cell.expand(1.0),
                2.5,
                egui::Stroke::new(1.5, ui.visuals().strong_text_color()),
                egui::StrokeKind::Outside,
            );
            let galley =
                painter.layout_no_wrap(text, egui::FontId::proportional(12.0), egui::Color32::WHITE);
            let tip_size = galley.size() + egui::vec2(12.0, 6.0);
            let bounds = outer.intersect(clip);
            let tip_x = if pos.x + 10.0 + tip_size.x > bounds.max.x {
                pos.x - 10.0 - tip_size.x
            } else {
                pos.x + 10.0
            };
            let bg = clamp_tooltip_rect(
                egui::Rect::from_min_size(
                    egui::pos2(tip_x, pos.y - tip_size.y - 8.0),
                    tip_size,
                ),
                bounds,
            );
            painter.rect_filled(
                bg,
                4.0,
                egui::Color32::from_rgba_unmultiplied(24, 24, 28, 235),
            );
            painter.galley(bg.min + egui::vec2(6.0, 3.0), galley, egui::Color32::WHITE);
        }
    });
}
