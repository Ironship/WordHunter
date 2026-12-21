// GitHub-style contribution heatmap renderer shared between Graphs and Flashcards views.
// Produces identical markup/styling; callers supply the data source and tooltip.
import { t as rawT } from "../i18n.js";
import { todayISO } from "../sm2.js";
import { escapeHtml, escapeAttribute } from "../utils.js";

type TranslationVars = Record<string, string | number | boolean | null | undefined>;
type HeatmapDay = { date: string; count: number };
type HeatmapMonth = { label: string; week: number };

interface ContributionHeatmapOptions {
  getValue?: (isoDate: string) => number | undefined;
  tooltip?: (isoDate: string, count: number) => string;
  weeksToShow?: number;
  legend?: boolean;
}

const t = rawT as (key: string, vars?: TranslationVars) => string;

export function latestHeatmapScrollLeft(scrollWidth: number, clientWidth: number): number {
  return Math.max(0, scrollWidth - clientWidth);
}

export function buildContributionMonthLabels(weeks: readonly HeatmapDay[][], weeksToShow: number, monthLabels: readonly string[]): HeatmapMonth[] {
  const months: HeatmapMonth[] = [];
  let lastMonth = -1;
  for (let wi = 0; wi < weeks.length; wi++) {
    const weekDate = new Date(weeks[wi][0].date);
    const m = weekDate.getMonth();
    if (m === lastMonth) continue;

    const year = weekDate.getFullYear();
    const label = weeksToShow > 60 && (m === 0 || wi === 0) ? `${monthLabels[m]} ${year}` : monthLabels[m];
    const previous = months[months.length - 1];
    if (previous && wi - previous.week < 2) {
      if (previous.week === 0) months[months.length - 1] = { label, week: wi };
      lastMonth = m;
      continue;
    }
    months.push({ label, week: wi });
    lastMonth = m;
  }
  return months;
}

/**
 * Builds the heatmap's week/day grid between two LOCAL dates. Each cell's
 * `date` is the LOCAL calendar day (issue #268) — the counts from
 * `buildHeatmapActivityCounts` are keyed by local day too, and
 * `toISOString().slice(0, 10)` would shift them by the UTC offset (an
 * 00:30 review in UTC+2 lands on the previous UTC day, a 23:30 review in
 * UTC-5 on the next one), so the activity would land on the wrong cells.
 */
export function buildContributionWeeks(
  startDate: Date,
  endDate: Date,
  getValue?: (isoDate: string) => number | undefined
): HeatmapDay[][] {
  const weeks: HeatmapDay[][] = [];
  let d = new Date(startDate);
  while (d <= endDate) {
    const week: HeatmapDay[] = [];
    for (let dow = 0; dow < 7; dow++) {
      const key = todayISO(d);
      week.push({ date: key, count: getValue ? getValue(key) || 0 : 0 });
      d.setDate(d.getDate() + 1);
    }
    weeks.push(week);
  }
  return weeks;
}

export function renderContributionHeatmap(target: HTMLElement, options: ContributionHeatmapOptions = {}): void {
  const {
    getValue,        // (isoDate: string) => number
    tooltip,         // (isoDate: string, count: number) => string
    weeksToShow = 52,
    legend = true
  } = options;
  if (!target) return;

  const now = new Date();
  const endDate = new Date(now);
  endDate.setHours(23, 59, 59, 999);
  const startDate = new Date(endDate);
  startDate.setDate(startDate.getDate() - startDate.getDay() - (weeksToShow - 1) * 7);

  const weeks = buildContributionWeeks(startDate, endDate, getValue);

  const maxCount = Math.max(1, ...weeks.flatMap(w => w.map(day => day.count)));
  const levels = [
    0,
    Math.max(1, Math.ceil(maxCount * 0.25)),
    Math.max(2, Math.ceil(maxCount * 0.5)),
    Math.max(3, Math.ceil(maxCount * 0.75))
  ];

  function color(count: number): string {
    if (count === 0) return "var(--panel-strong)";
    const ratio = Math.min(1, count / maxCount);
    return `color-mix(in srgb, var(--control-accent) ${Math.round(22 + ratio * 78)}%, var(--panel-strong))`;
  }

  const MONTHS = t("graphs.monthLabels").split("|");
  const months = buildContributionMonthLabels(weeks, weeksToShow, MONTHS);

  let html = '<div class="heatmap-wrap"><div class="heatmap-day-labels w-10"></div><div class="heatmap-grid-area">';
  html += '<div class="heatmap-months">';
  for (const m of months) {
    html += `<span style="position:absolute;left:${m.week * 17}px;">${escapeHtml(m.label)}</span>`;
  }
  html += '<span class="visibility-hidden">' + escapeHtml(MONTHS[0]) + '</span></div>';
  html += '<div class="heatmap-grid">';
  for (let weekIndex = 0; weekIndex < weeks.length; weekIndex += 1) {
    const week = weeks[weekIndex];
    html += '<div class="heatmap-week">';
    for (let dayIndex = 0; dayIndex < week.length; dayIndex += 1) {
      const day = week[dayIndex];
      const c = color(day.count);
      const tip = tooltip ? tooltip(day.date, day.count) : `${day.date} · ${day.count}`;
      const delay = Math.min(weekIndex * 6 + dayIndex * 2, 320);
      html += `<div class="heatmap-cell" style="--heatmap-delay:${delay}ms;background:${c};" title="${escapeAttribute(tip)}"></div>`;
    }
    html += '</div>';
  }
  html += '</div>';

  if (legend) {
    html += `<div class="heatmap-legend">
      <span>${escapeHtml(t("graphs.less"))}</span>
      <span class="heatmap-legend-cell" style="background:${color(0)};"></span>
      <span class="heatmap-legend-cell" style="background:${color(levels[1])};"></span>
      <span class="heatmap-legend-cell" style="background:${color(levels[2])};"></span>
      <span class="heatmap-legend-cell" style="background:${color(levels[3])};"></span>
      <span class="heatmap-legend-cell" style="background:${color(maxCount)};"></span>
      <span>${escapeHtml(t("graphs.more"))}</span>
    </div>`;
  }

  html += '</div></div>';
  target.innerHTML = html;

  const alignmentHost = target.closest<HTMLElement>("#graphs-heatmap, #review-chart-fullwidth");
  if (document.documentElement.classList.contains("pocket-mode")
    && alignmentHost?.dataset.alignHeatmapLatest === "true") {
    requestAnimationFrame(() => {
      target.scrollLeft = latestHeatmapScrollLeft(target.scrollWidth, target.clientWidth);
      delete alignmentHost.dataset.alignHeatmapLatest;
    });
  } else if (target.scrollWidth > target.clientWidth) {
    // B3: on narrow desktop panels the year heatmap overflows; start at the
    // latest weeks (right edge) instead of clipping them off-screen.
    requestAnimationFrame(() => {
      target.scrollLeft = latestHeatmapScrollLeft(target.scrollWidth, target.clientWidth);
    });
  }
}
