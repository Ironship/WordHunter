//! Graphs view: vocab stats, status distribution, review heatmap, and
//! bar charts for reviews / words added over the selected range.
//!
//! Production `graphRange` is only `"recent" | "all"` (default `"recent"`);
//! this view expands it to 7d / 30d / 90d / All buttons, mapping the
//! production default `recent` to 30 days.

use crate::app::WordHunterApp;
use crate::model::{days_since_epoch, days_to_iso, iso_to_days, VocabStatus};
use eframe::egui;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

/// Selected heatmap / bar-chart range. Default is 30 days, mirroring
/// production's default `graphRange: "recent"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GraphRange {
    Days7,
    Days30,
    Days90,
    All,
}

fn graph_range_state() -> &'static Mutex<GraphRange> {
    static RANGE: OnceLock<Mutex<GraphRange>> = OnceLock::new();
    RANGE.get_or_init(|| Mutex::new(GraphRange::Days30))
}

/// Resolve a range to a day count. `All` covers every day present in
/// `reviews_by_day`, with a 182-day minimum fallback and a 366-day cap.
fn resolve_range_days(
    range: GraphRange,
    reviews_by_day: &BTreeMap<String, i64>,
    today_days: i64,
) -> i64 {
    match range {
        GraphRange::Days7 => 7,
        GraphRange::Days30 => 30,
        GraphRange::Days90 => 90,
        GraphRange::All => {
            let span = reviews_by_day
                .keys()
                .filter_map(|iso| iso_to_days(iso))
                .min()
                .map(|earliest| (today_days - earliest + 1).max(1))
                .unwrap_or(182);
            span.max(182).min(366)
        }
    }
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    // Page title/eyebrow come from the app shell header.

    let today_days = days_since_epoch();
    let today = days_to_iso(today_days);

    // Aggregate everything up front so the painting code only holds owned data.
    let mut counts = [0i64; 4]; // New, Learning, Known, Ignored
    let mut total: i64 = 0;
    let mut due: i64 = 0;
    let mut mature: i64 = 0;
    let mut added_by_day: BTreeMap<String, i64> = BTreeMap::new();
    let mut reviews_by_day: BTreeMap<String, i64> = BTreeMap::new();

    if let Some(profile) = app.data.profile() {
        reviews_by_day = profile.reviews_by_day.clone();
        for w in profile.vocab.values() {
            total += 1;
            let idx = match w.status {
                VocabStatus::New => 0,
                VocabStatus::Learning => 1,
                VocabStatus::Known => 2,
                VocabStatus::Ignored => 3,
            };
            counts[idx] += 1;
            if w.status != VocabStatus::Known
                && w.status != VocabStatus::Ignored
                && w.next_date.as_str() <= today.as_str()
            {
                due += 1;
            }
            if w.interval >= 21 {
                mature += 1;
            }
            if w.added_at.len() >= 10 {
                *added_by_day
                    .entry(w.added_at[..10].to_string())
                    .or_insert(0) += 1;
            }
        }
    }

    if total == 0 {
        ui.label(app.t("graphs.empty"));
    }

    // --- Range selector -----------------------------------------------------
    let selected_range = {
        let mut range = graph_range_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        ui.horizontal(|ui| {
            ui.label("Range:");
            for (value, label) in [
                (GraphRange::Days7, "7d"),
                (GraphRange::Days30, "30d"),
                (GraphRange::Days90, "90d"),
                (GraphRange::All, "All"),
            ] {
                if ui.selectable_label(*range == value, label).clicked() {
                    *range = value;
                }
            }
        });
        *range
    };
    let range_days = resolve_range_days(selected_range, &reviews_by_day, today_days);
    // Bar charts get at most 90 bars (and at least the 7-day range).
    let bar_days = range_days.clamp(7, 90);
    ui.add_space(8.0);

    // --- Stat cards -------------------------------------------------------
    ui.horizontal_wrapped(|ui| {
        stat_card(ui, "Total words", total);
        ui.separator();
        stat_card(ui, &app.t("graphs.dueToday"), due);
        ui.separator();
        stat_card(ui, "New", counts[0]);
        ui.separator();
        stat_card(ui, "Learning", counts[1]);
        ui.separator();
        stat_card(ui, "Known", counts[2]);
        ui.separator();
        stat_card(ui, "Ignored", counts[3]);
        ui.separator();
        stat_card(ui, &app.t("graphs.mature"), mature);
    });
    ui.add_space(8.0);

    // --- Status distribution ---------------------------------------------
    ui.heading(app.t("graphs.statusDistribution"));
    let max_count = counts.iter().copied().max().unwrap_or(0);
    let colors = [
        egui::Color32::from_rgb(0x6b, 0x9f, 0xd4), // New: blue
        egui::Color32::from_rgb(0xe0, 0xa8, 0x3c), // Learning: amber
        egui::Color32::from_rgb(0x4c, 0xb5, 0x6d), // Known: green
        egui::Color32::from_rgb(0x8a, 0x8f, 0x98), // Ignored: gray
    ];
    let labels = ["New", "Learning", "Known", "Ignored"];
    for i in 0..4 {
        bar(ui, labels[i], counts[i], max_count, colors[i]);
    }
    ui.add_space(8.0);

    // --- Review heatmap: selected range -----------------------------------
    ui.heading(format!("Review heatmap (last {range_days} days)"));
    heatmap(ui, &reviews_by_day, today_days, range_days);
    ui.horizontal(|ui| {
        let less = app.t("graphs.less");
        let more = app.t("graphs.more");
        ui.label(less);
        let (_, swatch) = ui.allocate_space(egui::vec2(52.0, 10.0));
        ui.painter()
            .rect_filled(swatch, 2.0, heat_color(0, ui.visuals().faint_bg_color));
        // Gradient strip: a few steps from empty to saturated.
        let (_, grad) = ui.allocate_space(egui::vec2(90.0, 10.0));
        let painter = ui.painter().clone();
        for i in 0..18 {
            let step_w = grad.width() / 18.0;
            let cell = egui::Rect::from_min_size(
                grad.min + egui::vec2(step_w * i as f32, 0.0),
                egui::vec2(step_w + 0.5, grad.height()),
            );
            painter.rect_filled(
                cell,
                1.0,
                heat_color(i as i64 * 5 / 17 + 1, ui.visuals().faint_bg_color),
            );
        }
        ui.label(more);
    });
    ui.add_space(8.0);

    // --- Reviews over the selected range ----------------------------------
    ui.heading(format!("Reviews — last {bar_days} days"));
    let review_series = last_days_series(today_days, bar_days, &reviews_by_day);
    bar_chart(
        ui,
        &review_series,
        egui::Color32::from_rgb(0x4c, 0xb5, 0x6d),
    );
    ui.add_space(8.0);

    // --- Words added over the selected range -------------------------------
    ui.heading(app.t("graphs.addedOverTime"));
    ui.label(format!("Words added per day — last {bar_days} days"));
    let added_series = last_days_series(today_days, bar_days, &added_by_day);
    bar_chart(ui, &added_series, egui::Color32::from_rgb(0x4d, 0xa3, 0xff));
}

fn stat_card(ui: &mut egui::Ui, label: &str, value: i64) {
    ui.vertical(|ui| {
        ui.label(label.to_string());
        ui.heading(value.to_string());
    });
}

/// One horizontal distribution bar: fixed label column, proportional fill,
/// value at the end.
fn bar(ui: &mut egui::Ui, label: &str, value: i64, max: i64, color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.label(format!("{label:>9}"));
        let bar_width = 220.0;
        let (_, rect) = ui.allocate_space(egui::vec2(bar_width, 14.0));
        let painter = ui.painter().clone();
        painter.rect_filled(rect, 3.0, ui.visuals().faint_bg_color);
        let frac = if max > 0 {
            (value as f32 / max as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if frac > 0.0 {
            let mut fill = rect;
            fill.max.x = rect.min.x + rect.width() * frac;
            painter.rect_filled(fill, 3.0, color);
        }
        ui.label(value.to_string());
    });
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

/// Heatmap over the last `days` days (`ceil(days / 7)` columns). Hover is
/// resolved manually against the allocated grid rect and rendered as a
/// small painted tooltip. The cell shrinks to fit the available width.
fn heatmap(ui: &mut egui::Ui, reviews: &BTreeMap<String, i64>, today_days: i64, days: i64) {
    let days = days.max(1);
    let cols = ((days + 6) / 7) as f32;
    // Preferred 11px cells with 2px gaps; shrink the step so the whole
    // grid fits the available width (narrow windows / 366-day `All`).
    let desired_step: f32 = 13.0;
    let fit_step = ((ui.available_width() + 2.0) / cols).max(2.5);
    let step = desired_step.min(fit_step);
    let gap: f32 = if step >= 10.0 {
        2.0
    } else if step >= 6.0 {
        1.0
    } else {
        0.5
    };
    let cell = (step - gap).max(1.0);
    let size = egui::vec2(cols * step - gap, 7.0 * step - gap);
    let (_, rect) = ui.allocate_space(size);
    let empty = ui.visuals().faint_bg_color;
    let hover = ui.ctx().input(|i| i.pointer.hover_pos());
    let painter = ui.painter().clone();
    let mut tooltip: Option<String> = None;

    for idx in 0..days {
        let day_days = today_days - (days - 1) + idx;
        let iso = days_to_iso(day_days);
        let count = reviews.get(&iso).copied().unwrap_or(0);
        let col = (idx / 7) as f32;
        let row = (idx % 7) as f32;
        let cell_rect = egui::Rect::from_min_size(
            rect.min + egui::vec2(col * step, row * step),
            egui::vec2(cell, cell),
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

/// `(MM-DD, count)` pairs for the last `n` days ending today.
fn last_days_series(today_days: i64, n: i64, by_day: &BTreeMap<String, i64>) -> Vec<(String, i64)> {
    (0..n)
        .map(|back| {
            let iso = days_to_iso(today_days - (n - 1) + back);
            let label = if iso.len() >= 10 {
                iso[5..].to_string()
            } else {
                iso.clone()
            };
            let count = by_day.get(&iso).copied().unwrap_or(0);
            (label, count)
        })
        .collect()
}

/// Vertical bar chart painted into one allocated rect, with value labels
/// above bars and `MM-DD` labels below.
fn bar_chart(ui: &mut egui::Ui, series: &[(String, i64)], color: egui::Color32) {
    if series.is_empty() {
        return;
    }
    let chart_h: f32 = 84.0;
    let labels_h: f32 = 16.0;
    let width = ui.available_width().min(560.0).max(140.0);
    let (_, rect) = ui.allocate_space(egui::vec2(width, chart_h + labels_h));
    let chart = egui::Rect::from_min_size(rect.min, egui::vec2(width, chart_h));
    let painter = ui.painter().clone();
    let max = series.iter().map(|(_, v)| *v).max().unwrap_or(0).max(1) as f32;
    let slot = width / series.len() as f32;
    let bar_w = (slot * 0.62).max(4.0);

    // Baseline.
    let baseline = egui::Rect::from_min_max(
        egui::pos2(chart.min.x, chart.max.y - 1.0),
        egui::pos2(chart.max.x, chart.max.y),
    );
    painter.rect_filled(baseline, 0.0, ui.visuals().faint_bg_color);

    for (i, (label, value)) in series.iter().enumerate() {
        let cx = chart.min.x + slot * i as f32 + slot / 2.0;
        let h = (*value as f32 / max) * (chart_h - 16.0);
        let bar_rect = egui::Rect::from_min_size(
            egui::pos2(cx - bar_w / 2.0, chart.max.y - h),
            egui::vec2(bar_w, h.max(1.0)),
        );
        painter.rect_filled(bar_rect, 2.0, color);
        if *value > 0 {
            painter.text(
                egui::pos2(cx, bar_rect.min.y - 3.0),
                egui::Align2::CENTER_BOTTOM,
                value.to_string(),
                egui::FontId::proportional(10.0),
                ui.visuals().strong_text_color(),
            );
        }
        painter.text(
            egui::pos2(cx, chart.max.y + 3.0),
            egui::Align2::CENTER_TOP,
            label.clone(),
            egui::FontId::proportional(9.0),
            ui.visuals().weak_text_color(),
        );
    }
}
