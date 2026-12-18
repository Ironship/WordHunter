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
use crate::model::{days_since_epoch, days_to_iso, iso_to_days, VocabStatus};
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

fn graph_range_state() -> &'static Mutex<GraphRange> {
    static RANGE: OnceLock<Mutex<GraphRange>> = OnceLock::new();
    RANGE.get_or_init(|| Mutex::new(GraphRange::Recent))
}

/// Background "Explain with AI" summary state (production
/// `runGraphsAiExplain`); polled each frame like the reader's
/// `ai_receiver`.
struct AiSummaryState {
    loading: bool,
    text: Option<String>,
    error: Option<String>,
    receiver: Option<mpsc::Receiver<Result<String, String>>>,
}

fn ai_summary_state() -> &'static Mutex<AiSummaryState> {
    static STATE: OnceLock<Mutex<AiSummaryState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(AiSummaryState {
            loading: false,
            text: None,
            error: None,
            receiver: None,
        })
    })
}

/// Resolve a range to a day count. `Recent` is the production 52-week
/// heatmap (364 days); `All` spans from the earliest recorded day
/// (reviews or word additions) up to today, floored at 364 and capped
/// at 730 days.
fn resolve_range_days(
    range: GraphRange,
    reviews_by_day: &BTreeMap<String, i64>,
    added_by_day: &BTreeMap<String, i64>,
    today_days: i64,
) -> i64 {
    match range {
        GraphRange::Recent => 364,
        GraphRange::All => {
            let earliest = reviews_by_day
                .keys()
                .chain(added_by_day.keys())
                .filter_map(|iso| iso_to_days(iso))
                .min();
            let span = earliest
                .map(|first| (today_days - first + 1).max(1))
                .unwrap_or(364);
            span.max(364).min(730)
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
    app.current_lang()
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
        .stroke(egui::Stroke::new(1.0, tokens.line))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(18))
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    let tokens = crate::app::tokens_for(&app.data.prefs.theme);
    // Page title/eyebrow come from the app shell header.

    let today_days = days_since_epoch();

    // Poll the AI summary worker (reader `ai_receiver` pattern).
    let mut ai_status_error: Option<String> = None;
    {
        let mut state = ai_summary_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rx) = state.receiver.take() {
            match rx.try_recv() {
                Ok(Ok(text)) => {
                    state.text = Some(text);
                    state.error = None;
                    state.loading = false;
                }
                Ok(Err(error)) => {
                    state.loading = false;
                    state.error = Some(app.t("reader.aiExplainError"));
                    ai_status_error = Some(format!("AI summary failed: {error}"));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    state.receiver = Some(rx);
                    ui.ctx().request_repaint();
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
    let mut known_added_days: Vec<i64> = Vec::new();
    let mut known_added_undated: i64 = 0;
    let mut potential_added_days: Vec<i64> = Vec::new();
    let mut potential_added_undated: i64 = 0;

    if let Some(profile) = app.data.profile() {
        reviews_by_day = profile.reviews_by_day.clone();
        for w in profile.vocab.values() {
            if w.added_at.len() >= 10 {
                *added_by_day
                    .entry(w.added_at[..10].to_string())
                    .or_insert(0) += 1;
            }
            let added_day = if w.added_at.len() >= 10 {
                iso_to_days(&w.added_at[..10])
            } else {
                None
            };
            match w.status {
                VocabStatus::Known => {
                    known += 1;
                    match added_day {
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
                VocabStatus::Learning => match added_day {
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
            if srs::is_in_review_queue(w, auto_add_learning_only) && !w.next_date.is_empty() {
                if let Some(next_days) = iso_to_days(&w.next_date) {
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

    // Range selection needs a mutable lock; render inside the card header.
    let mut range_guard = graph_range_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let selected_range = *range_guard;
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
            card_frame(&tokens).show(ui, |ui| {
                // --- Header: eyebrow/title left, Range dropdown right ----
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
                    // Spacer pushes Range flush right; subtract the two
                    // item spacings (title↔space, space↔range), or the
                    // row overflows the card by 2×gap.
                    let gap = ui.spacing().item_spacing.x;
                    ui.add_space((ui.available_width() - 110.0 - gap * 2.0).max(0.0));
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(app.t("graphs.range"))
                                .small()
                                .strong()
                                .color(tokens.muted),
                        );
                        let range_label = match *range_guard {
                            GraphRange::Recent => app.t("graphs.rangeRecent"),
                            GraphRange::All => app.t("graphs.rangeAll"),
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(format!("{range_label} ▾"))
                                        .strong()
                                        .color(tokens.ink),
                                )
                                .fill(tokens.panel_strong)
                                .stroke(egui::Stroke::new(1.0, tokens.line))
                                .min_size(egui::vec2(110.0, 0.0)),
                            )
                            .clicked()
                        {
                            *range_guard = match *range_guard {
                                GraphRange::Recent => GraphRange::All,
                                GraphRange::All => GraphRange::Recent,
                            };
                        }
                    });
                });
                ui.add_space(10.0);
                ui.separator();

                if total == 0 {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(app.t("graphs.empty")).color(tokens.muted));
                }

                // --- Stats row: 5 columns separated by vertical hairlines ---------
                ui.add_space(10.0);
                let stats: [(i64, egui::Color32, String); 5] = [
                    (total, tokens.ink, app.t("graphs.totalCards")),
                    (due_today, tokens.red, app.t("graphs.dueToday")),
                    (tomorrow, tokens.blue, app.t("graphs.tomorrow")),
                    (mature, tokens.green, app.t("graphs.mature")),
                    (active_srs, tokens.blue, app.t("graphs.active")),
                ];
                ui.horizontal(|ui| {
                    // Subtract the 4 inter-column item spacings: without
                    // this the row is `avail + 4 * gap` wide and pushes
                    // the whole card past the right edge on narrow
                    // (Pocket) widths.
                    let gap = ui.spacing().item_spacing.x;
                    let col_w = ((ui.available_width() - gap * 4.0) / 5.0).max(40.0);
                    let col_h = if col_w < 72.0 { 68.0 } else { 52.0 };
                    for (idx, (value, color, label)) in stats.iter().enumerate() {
                        let resp = ui.allocate_ui_with_layout(
                            egui::vec2(col_w, col_h),
                            egui::Layout::top_down(egui::Align::Center),
                            |ui| {
                                ui.label(
                                    egui::RichText::new(value.to_string())
                                        .size(22.0)
                                        .strong()
                                        .font(crate::app::heading_font(22.0, &app.data.prefs.theme))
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
                        if idx < stats.len() - 1 {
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
                heatmap(ui, &reviews_by_day, today_days, range_days, &months);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(
                        egui::RichText::new(app.t("graphs.less"))
                            .small()
                            .color(tokens.muted),
                    );
                    let painter = ui.painter().clone();
                    for count in 1..=5 {
                        let (_, swatch) = ui.allocate_space(egui::vec2(14.0, 14.0));
                        painter.rect_filled(swatch, 3.0, heat_color(count, tokens.panel_strong));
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

                // --- AI summary (production `.graphs-ai-summary` below the
                // charts; there the button is hidden unless configured, here
                // it stays visible but disabled without an endpoint) --------
                ui.add_space(14.0);
                ui.separator();
                ui.add_space(10.0);
                ai_summary_section(app, ui, &tokens, &ai_stats_text);
            });
        });
    drop(range_guard);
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

/// "Explain with AI" button + summary output (production
/// `runGraphsAiExplain`): stats-mode prompt sent to the configured
/// chat-completions endpoint on a background thread (reader ureq pattern).
fn ai_summary_section(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
    stats_text: &str,
) {
    let configured = !app.data.prefs.ai_endpoint.trim().is_empty();
    let (loading, text, error) = {
        let state = ai_summary_state().lock().unwrap_or_else(|e| e.into_inner());
        (state.loading, state.text.clone(), state.error.clone())
    };

    let button = ui.add_enabled(
        configured && !loading,
        egui::Button::new(
            egui::RichText::new(app.t("reader.aiExplain"))
                .strong()
                .color(tokens.ink),
        )
        .fill(tokens.panel_strong)
        .stroke(egui::Stroke::new(1.0, tokens.line)),
    );
    let clicked = button.clicked();
    if !configured {
        button.on_hover_text(app.t("graphs.aiExplainNotConfigured"));
    }

    if clicked && configured && !loading {
        let endpoint = app.data.prefs.ai_endpoint.clone();
        let model = if app.data.prefs.ai_model.trim().is_empty() {
            "gpt-4o-mini".to_string()
        } else {
            app.data.prefs.ai_model.clone()
        };
        let api_key = app.data.prefs.ai_api_key.clone();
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
            let mut state = ai_summary_state().lock().unwrap_or_else(|e| e.into_inner());
            state.receiver = Some(rx);
            state.loading = true;
            state.text = None;
            state.error = None;
        }
        std::thread::spawn(move || {
            // ureq's `json` feature is not enabled on this dependency;
            // send_string + serde_json produce the same request.
            let run = || -> Result<String, String> {
                let agent = ureq::AgentBuilder::new()
                    .timeout(std::time::Duration::from_secs(20))
                    .build();
                let body = serde_json::json!({
                    "model": model,
                    "messages": [
                        { "role": "system", "content": system },
                        { "role": "user", "content": user },
                    ],
                    "temperature": 0.2,
                    "max_tokens": 1500,
                })
                .to_string();
                let mut request = agent
                    .post(&endpoint)
                    .set("Content-Type", "application/json");
                if !api_key.is_empty() {
                    request = request.set("Authorization", &format!("Bearer {api_key}"));
                }
                let response = request
                    .send_string(&body)
                    .map_err(|error| error.to_string())?;
                let text = response.into_string().map_err(|error| error.to_string())?;
                let value: serde_json::Value =
                    serde_json::from_str(&text).map_err(|error| error.to_string())?;
                value
                    .pointer("/choices/0/message/content")
                    .and_then(|content| content.as_str())
                    .map(|content| content.to_string())
                    .ok_or_else(|| "AI response had no choices[0].message.content".to_string())
            };
            let _ = tx.send(run());
        });
        ui.ctx().request_repaint();
    }

    if loading {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(egui::RichText::new("Thinking…").small().color(tokens.muted));
        });
    }
    if let Some(error) = &error {
        ui.add_space(6.0);
        ui.label(egui::RichText::new(error.clone()).color(tokens.red));
    }
    if let Some(text) = &text {
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(tokens.panel_strong)
            .stroke(egui::Stroke::new(1.0, tokens.line))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.label(egui::RichText::new(text.clone()).color(tokens.ink));
            });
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

    // --- Data table (production "Show data table" collapsible) --------
    ui.add_space(10.0);
    egui::CollapsingHeader::new(
        egui::RichText::new(app.t("graphs.dataTableSummary"))
            .strong()
            .color(tokens.accent),
    )
    .show(ui, |ui| {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for (label, w) in [("Date", 130.0), ("Reviews", 110.0), ("Added", 110.0)] {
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
        // Last 30 days: reviews (reviews_by_day) + words added that day.
        for back in (0..30).rev() {
            let iso = days_to_iso(today_days - back);
            let reviews = reviews_by_day.get(&iso).copied().unwrap_or(0);
            let added = added_by_day.get(&iso).copied().unwrap_or(0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(130.0, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(egui::RichText::new(iso.clone()).color(tokens.ink));
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(110.0, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(egui::RichText::new(reviews.to_string()).color(tokens.muted));
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(110.0, 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(egui::RichText::new(added.to_string()).color(tokens.muted));
                    },
                );
            });
        }
    });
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
    let mut sorted = dated;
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
    if series.last().map(|(d, _)| *d) != Some(today_days) {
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
    let (_, rect) = ui.allocate_space(egui::vec2(width, height));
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
        egui::Stroke::new(1.0, tokens.line),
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
        let seg = egui::Rect::from_min_max(
            egui::pos2(a.x.min(b.x), a.y.min(b.y)),
            egui::pos2(a.x.max(b.x), plot.max.y),
        );
        painter.rect_filled(seg, egui::CornerRadius::ZERO, fill_color);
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
            let label_y = (last_pos.y - 8.0).clamp(plot.min.y + 8.0, plot.max.y - 24.0);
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

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).round() as u8
}

/// Heat color for a day: empty = faint panel color, otherwise green
/// intensifying with the count (saturated at 5+ reviews).
fn heat_color(count: i64, empty: egui::Color32) -> egui::Color32 {
    if count <= 0 {
        return empty;
    }
    let t = (count.min(5) as f32) / 5.0;
    egui::Color32::from_rgb(
        lerp_u8(0x2e, 0x46, t),
        lerp_u8(0x5a, 0xc8, t),
        lerp_u8(0x3c, 0x78, t),
    )
}

/// Heatmap over the last `days` days (`ceil(days / 7)` columns) with a
/// month-label row above the grid. Hover is resolved manually against
/// the allocated grid rect and rendered as a small painted tooltip.
/// The cell shrinks to fit the available width.
fn heatmap(
    ui: &mut egui::Ui,
    reviews: &BTreeMap<String, i64>,
    today_days: i64,
    days: i64,
    month_labels: &[&str; 12],
) {
    let days = days.max(1);
    let cols = ((days + 6) / 7) as f32;
    // Preferred 11px cells with 3px gaps; shrink the step so the whole
    // grid fits the available width (narrow windows / long `All` range).
    let desired_step: f32 = 14.0;
    let fit_step = ((ui.available_width() + 3.0) / cols).max(2.5);
    let step = desired_step.min(fit_step);
    let gap: f32 = if step >= 12.0 {
        3.0
    } else if step >= 8.0 {
        2.0
    } else if step >= 5.0 {
        1.0
    } else {
        0.5
    };
    let cell = (step - gap).max(1.0);
    let labels_h: f32 = 16.0;
    let size = egui::vec2(cols * step - gap, labels_h + 7.0 * step - gap);
    let (_, outer) = ui.allocate_space(size);
    // Grid rect sits below the month-label row.
    let rect = egui::Rect::from_min_max(outer.min + egui::vec2(0.0, labels_h), outer.max);
    let empty = ui.visuals().faint_bg_color;
    let hover = ui.ctx().input(|i| i.pointer.hover_pos());
    let painter = ui.painter().clone();
    let mut tooltip: Option<String> = None;

    // Month labels: label the month of each column's first day, skipping
    // labels that would crowd the previous drawn one.
    let start_day = today_days - (days - 1);
    let mut last_label_x: f32 = f32::NEG_INFINITY;
    let mut last_month: Option<usize> = None;
    let n_cols = ((days + 6) / 7) as i64;
    for col in 0..n_cols {
        let day_days = start_day + col * 7;
        let iso = days_to_iso(day_days);
        let month: usize = iso.get(5..7).and_then(|m| m.parse().ok()).unwrap_or(1);
        if last_month == Some(month) {
            continue;
        }
        last_month = Some(month);
        let x = rect.min.x + col as f32 * step;
        if x - last_label_x < 34.0 && last_label_x.is_finite() {
            continue;
        }
        last_label_x = x;
        let name = month_labels
            .get(month.saturating_sub(1))
            .copied()
            .unwrap_or("");
        if !name.is_empty() {
            painter.text(
                egui::pos2(x, rect.min.y - 5.0),
                egui::Align2::LEFT_BOTTOM,
                name,
                egui::FontId::proportional(11.0),
                ui.visuals().weak_text_color(),
            );
        }
    }

    for idx in 0..days {
        let day_days = start_day + idx;
        let iso = days_to_iso(day_days);
        let count = reviews.get(&iso).copied().unwrap_or(0);
        let col = (idx / 7) as f32;
        let row = (idx % 7) as f32;
        let cell_rect = egui::Rect::from_min_max(
            rect.min + egui::vec2(col * step, row * step),
            rect.min + egui::vec2(col * step + cell, row * step + cell),
        );
        painter.rect_filled(cell_rect, 2.0, heat_color(count, empty));
        if let Some(pos) = hover {
            if cell_rect.contains(pos) {
                tooltip = Some(format!("{iso}: {count}"));
            }
        }
    }

    if let (Some(pos), Some(text)) = (hover, tooltip) {
        let text_w = 12.0 + text.chars().count() as f32 * 6.4;
        let mut bg =
            egui::Rect::from_min_size(pos + egui::vec2(10.0, 10.0), egui::vec2(text_w, 20.0));
        if bg.max.x > rect.max.x {
            bg = bg.translate(egui::vec2(-(bg.max.x - rect.min.x), 0.0));
        }
        if bg.max.y > rect.max.y {
            bg = bg.translate(egui::vec2(0.0, -(bg.max.y - rect.min.y)));
        }
        painter.rect_filled(
            bg,
            4.0,
            egui::Color32::from_rgba_unmultiplied(24, 24, 28, 235),
        );
        painter.text(
            bg.left_center() + egui::vec2(6.0, 0.0),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(12.0),
            egui::Color32::WHITE,
        );
    }
}
