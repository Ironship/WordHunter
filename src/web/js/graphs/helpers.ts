/**
 * Shared helpers and module-level state for graphs.
 */
import { state } from "../state.js";
import { isInReviewQueue, todayISO } from "../sm2.js";
import { t as rawT } from "../i18n.js";
import { simulateNextReview } from "../sm2.js";
import type { SrsEntry } from "../sm2.js";
import { setElementBusy } from "../loading.js";
import { renderContributionHeatmap } from "../views/heatmap.js";

type TranslationVars = Record<string, string | number | boolean | null | undefined>;

export interface VocabEntry {
  status?: string;
  knownAt?: string;
  updatedAt?: string;
  lastReviewedAt?: string;
  addedAt?: string;
  nextDate?: string;
  interval?: number;
  efactor?: number;
  repetition?: number;
  stability?: number;
  difficulty?: number;
  srsAlgorithm?: string;
  [key: string]: unknown;
}

export interface ChartOptions {
  allTime?: boolean;
}

export interface ChartPadding {
  top: number;
  right: number;
  bottom: number;
  left: number;
}

export interface ChartBin {
  label: string;
  val: number;
  color?: string;
  key?: string;
}

const EASE_FACTOR_THRESHOLDS = [1.3, 1.6, 2.0, 2.5, 3.0, Infinity];

export function buildEaseFactorBins(
  entries: readonly VocabEntry[],
  rangeLabels: readonly string[],
  leechLabel: string,
  colors: readonly string[] = []
): ChartBin[] {
  const bins = [leechLabel, ...rangeLabels].map((label, index) => ({
    label,
    val: 0,
    color: colors[index]
  }));
  for (const entry of entries) {
    if (entry.status === "ignored" || entry.status === "known" || entry.srsAlgorithm === "fsrs") continue;
    const easeFactor = typeof entry.efactor === "number" && Number.isFinite(entry.efactor)
      ? entry.efactor
      : 2.5;
    const index = EASE_FACTOR_THRESHOLDS.findIndex((threshold) => easeFactor <= threshold);
    if (index >= 0 && bins[index]) bins[index].val++;
  }
  return bins;
}

export type ChartContext = CanvasRenderingContext2D & { w: number; h: number };

// Mature = interval >= 21 days (Anki convention). Ignored cards are
// suspended and excluded; known cards COUNT — they graduated at the
// 21-day threshold and are the classic mature cards (excluding them made
// the chart permanently one-sided).
export function countMatureYoung(entries: readonly VocabEntry[]): { young: number; mature: number } {
  let young = 0;
  let mature = 0;
  for (const e of entries) {
    if (e.status === "ignored") continue;
    if ((e.interval || 0) >= 21) mature++;
    else young++;
  }
  return { young, mature };
}

type ReviewsByDay = Readonly<Record<string, number>>;

/** The active profile's per-day review counter (see recordReviewDay). */
function activeReviewsByDay(): ReviewsByDay {
  const counts = state.profiles?.[state.preferences?.learningLanguage]?.reviewsByDay;
  return counts && typeof counts === "object" ? counts : {};
}

/** The first day the counter holds. Reviews from that day on are counted by
 *  it; an entry's lastReviewedAt stands in only for the days before. */
function firstCountedReviewDay(reviewsByDay: ReviewsByDay): string {
  let first = "";
  for (const day of Object.keys(reviewsByDay)) {
    if (!first || day < first) first = day;
  }
  return first;
}

function localDayTime(day: string): number {
  return new Date(`${day}T00:00:00`).getTime();
}

// Review activity per weekday — counts reviews by their LOCAL weekday only.
// Cards never reviewed must not count (they used to fall back to addedAt,
// faking "review activity" — 583/640 entries in the user's data).
export function countReviewsByWeekday(
  entries: readonly VocabEntry[],
  reviewsByDay: ReviewsByDay = activeReviewsByDay()
): { counts: number[]; total: number } {
  const counts = new Array(7).fill(0);
  let total = 0;
  for (const [day, reviews] of Object.entries(reviewsByDay)) {
    const weekday = new Date(localDayTime(day)).getDay();
    if (!(reviews > 0) || Number.isNaN(weekday)) continue;
    counts[weekday] += reviews;
    total += reviews;
  }
  const firstCounted = firstCountedReviewDay(reviewsByDay);
  for (const e of entries) {
    if (e.status === "ignored" || !e.lastReviewedAt) continue;
    const reviewedAt = new Date(e.lastReviewedAt);
    if (Number.isNaN(reviewedAt.getTime())) continue;
    if (firstCounted && todayISO(reviewedAt) >= firstCounted) continue;
    counts[reviewedAt.getDay()]++;
    total++;
  }
  return { counts, total };
}

// FSRS scatter points: every fsrs card with a positive stability, INCLUDING
// known cards — the known cohort carries the highest stability values (e.g.
// 33+) and the axis must span them, or the chart compresses the whole range.
export function collectFsrsPoints(
  entries: readonly VocabEntry[]
): { points: Array<{ s: number; d: number }>; maxS: number } {
  const points: Array<{ s: number; d: number }> = [];
  let maxS = 0;
  for (const e of entries) {
    if (e.status === "ignored" || e.srsAlgorithm !== "fsrs") continue;
    const s = e.stability || 0;
    const d = e.difficulty || 5;
    if (s > 0) {
      points.push({ s, d });
      if (s > maxS) maxS = s;
    }
  }
  return { points, maxS };
}

const t = rawT as (key: string, vars?: TranslationVars) => string;

// Theme colors (initialized by updateColors)
export const C = { new: "#ff6b6b", learning: "#ffb84d", known: "#8ce99a", ignored: "#ced4da" };
export let text = "#1a201d", muted = "#6b726e", blue = "#6faae0", green = "#4fb38e", red = "#e37e76", amber = "#e6b361";
export let panelBg = "#fff", grid = "rgba(128,128,128,0.15)", labelMuted = "#8b98a0";

let tooltipEl: HTMLDivElement | null = null;

const DAYS = 30;
export { DAYS };

export function updateColors() {
  const s = getComputedStyle(document.documentElement);
  text = s.getPropertyValue("--ink").trim() || "#1a201d";
  muted = s.getPropertyValue("--muted").trim() || "#6b726e";
  blue = s.getPropertyValue("--blue").trim() || "#6faae0";
  green = s.getPropertyValue("--green").trim() || "#4fb38e";
  red = s.getPropertyValue("--red").trim() || "#e37e76";
  amber = s.getPropertyValue("--amber").trim() || "#e6b361";
  panelBg = s.getPropertyValue("--panel").trim() || "#fff";
  grid = s.getPropertyValue("--line").trim() || "rgba(128,128,128,0.15)";
  labelMuted = muted;
  C.new = s.getPropertyValue("--token-new-bg") || "#ff6b6b";
  C.learning = s.getPropertyValue("--token-learning-bg") || "#ffb84d";
  C.known = s.getPropertyValue("--token-known-bg") || "#8ce99a";
  C.ignored = s.getPropertyValue("--token-ignored-bg") || "#ced4da";
}

type DateInput = string | number | Date;

function dateTimestamp(value: DateInput): number {
  return value instanceof Date ? value.getTime() : new Date(value).getTime();
}

export function daysBetween(a: DateInput, b: DateInput): number {
  return Math.round((dateTimestamp(a) - dateTimestamp(b)) / 86400000);
}

// Forecast projection: the real buckets for existing nextDates PLUS, for
// every due card (delta <= 0), one simulated "good" review through the
// card's own scheduler — so the chart shows what the coming days will look
// like after today's session, not just an empty future.
export function projectDueBuckets(
  entries: readonly VocabEntry[],
  today: string,
  horizon = 30,
  quality: unknown = 4
): { buckets: number[]; overdue: number; total: number } {
  const buckets = new Array(horizon).fill(0);
  let overdue = 0;
  let total = 0;
  const autoAddLearningOnly = state.preferences?.autoAddLearningOnly === true;
  for (const e of entries) {
    if (!isInReviewQueue(e, autoAddLearningOnly) || !e.nextDate) continue;
    total++;
    const delta = daysBetween(e.nextDate, today);
    if (delta < 0) overdue++;
    else if (delta < horizon) buckets[delta]++;
    if (delta <= 0) {
      const sim = simulateNextReview(e as unknown as SrsEntry, quality);
      const sd = daysBetween(sim.nextDate, today);
      if (sd > 0 && sd < horizon) buckets[sd]++;
    }
  }
  return { buckets, overdue, total };
}

export function canvas(id: string): ChartContext | null {
  const c = document.getElementById(id) as HTMLCanvasElement | null;
  if (!c) return null;
  const dpr = window.devicePixelRatio || 1;
  const p = c.parentElement;
  if (!p) return null;
  const ps = getComputedStyle(p);
  const w = Math.max(240, p.clientWidth - parseFloat(ps.paddingLeft) - parseFloat(ps.paddingRight)) || 400;
  const h = Math.round(parseFloat(getComputedStyle(c).height)) || Math.round(w / 1.5);
  const pixelWidth = Math.max(1, Math.round(w * dpr));
  const pixelHeight = Math.max(1, Math.round(h * dpr));
  if (c.width !== pixelWidth || c.height !== pixelHeight) {
    c.width = pixelWidth;
    c.height = pixelHeight;
  }
  const ctx = c.getContext("2d");
  if (!ctx) return null;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  const chartContext = ctx as ChartContext;
  chartContext.w = w; chartContext.h = h;
  return chartContext;
}

export function showTooltip(evt: MouseEvent, tipText: string): void {
  if (!tooltipEl) { tooltipEl = document.createElement("div"); tooltipEl.className = "chart-tooltip"; document.body.appendChild(tooltipEl); }
  tooltipEl.textContent = tipText;
  // Show first, then measure: offsetWidth/offsetHeight of a display:none
  // element are 0 and the clamp would compute against an empty box.
  tooltipEl.style.display = "block";
  const pos = clampTooltipPosition(
    evt.clientX + 14,
    evt.clientY - 32,
    tooltipEl.offsetWidth,
    tooltipEl.offsetHeight,
    window.innerWidth,
    window.innerHeight
  );
  tooltipEl.style.left = pos.x + "px";
  tooltipEl.style.top = pos.y + "px";
}

// Keeps the tooltip inside the viewport (8 px margin) — near the right/bottom
// edges it would otherwise render off-screen.
export function clampTooltipPosition(
  x: number,
  y: number,
  width: number,
  height: number,
  viewportWidth: number,
  viewportHeight: number
): { x: number; y: number } {
  const margin = 8;
  return {
    x: Math.max(margin, Math.min(x, viewportWidth - width - margin)),
    y: Math.max(margin, Math.min(y, viewportHeight - height - margin))
  };
}

export function hideTooltip(): void { if (tooltipEl) tooltipEl.style.display = "none"; }

export function colorWithAlpha(color: string, alpha: number): string {
  const value = String(color || "").trim();
  const hex = value.match(/^#([0-9a-f]{6})$/i)?.[1];
  if (hex) {
    const channels = [0, 2, 4].map((offset) => parseInt(hex.slice(offset, offset + 2), 16));
    return `rgba(${channels.join(",")},${alpha})`;
  }
  const rgb = value.match(/^rgb\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*\)$/i);
  return rgb ? `rgba(${rgb[1]},${rgb[2]},${rgb[3]},${alpha})` : value;
}

export function drawChartBar(ctx: ChartContext, x: number, y: number, width: number, height: number, color: string, radius = 3): void {
  const visibleHeight = Math.max(height, 0.5);
  const top = y + height - visibleHeight;
  let fill: string | CanvasGradient = color;
  if (typeof ctx.createLinearGradient === "function") {
    const gradient = ctx.createLinearGradient(0, top, 0, top + visibleHeight);
    gradient.addColorStop(0, colorWithAlpha(color, 0.98));
    gradient.addColorStop(1, colorWithAlpha(color, 0.58));
    fill = gradient;
  }
  ctx.save?.();
  ctx.shadowColor = colorWithAlpha(color, 0.2);
  ctx.shadowBlur = 7;
  ctx.shadowOffsetY = 2;
  ctx.fillStyle = fill;
  ctx.beginPath();
  ctx.roundRect(x, top, width, visibleHeight, [radius, radius, 1, 1]);
  ctx.fill();
  ctx.restore?.();
}

/**
 * Integer-friendly axis for small count charts (D7). Rounding quarter steps of
 * a small maximum produced duplicate/incorrect labels such as 0,1,3,4,5 and
 * 0,0,1,1,1; a nice step keeps every tick exact and evenly spaced.
 */
export function buildAxisTicks(maxValue: number, tickCount = 4): { max: number; ticks: number[] } {
  const top = Math.max(0, Number(maxValue) || 0);
  if (top <= tickCount) {
    return {
      max: tickCount,
      ticks: Array.from({ length: tickCount + 1 }, (_, index) => index)
    };
  }
  const rough = top / tickCount;
  const magnitude = 10 ** Math.floor(Math.log10(rough));
  let step = magnitude * 10;
  for (const multiplier of [1, 2, 2.5, 3, 4, 5, 6, 8, 10]) {
    if (multiplier * magnitude >= rough - 1e-9) {
      step = multiplier * magnitude;
      break;
    }
  }
  if (Number.isInteger(top)) step = Math.max(1, Math.ceil(step));
  return {
    max: step * tickCount,
    ticks: Array.from({ length: tickCount + 1 }, (_, index) => Number((index * step).toFixed(6)))
  };
}

export function drawBarChart(
  ctx: ChartContext,
  bins: readonly ChartBin[],
  maxVal: number,
  color: string,
  pad: ChartPadding,
  { minimal = false }: { minimal?: boolean } = {}
): void {
  const W = ctx.w, H = ctx.h;
  const pw = W - pad.left - pad.right;
  const ph = H - pad.top - pad.bottom;
  const barW = Math.max(3, pw / bins.length - (minimal ? 4 : (bins.length > 7 ? 4 : 6)));
  const axis = buildAxisTicks(maxVal, 4);

  ctx.fillStyle = panelBg;
  ctx.fillRect(0, 0, W, H);
  if (!minimal) {
    ctx.strokeStyle = grid;
    ctx.lineWidth = 0.5;
    for (let i = 0; i <= 4; i++) {
      const y = pad.top + ph - (i / 4) * ph;
      ctx.beginPath(); ctx.moveTo(pad.left, y); ctx.lineTo(W - pad.right, y); ctx.stroke();
    }
    ctx.strokeRect(pad.left, pad.top, pw, ph);
    ctx.fillStyle = labelMuted;
    ctx.font = "11px Inter, sans-serif";
    ctx.textAlign = "right";
    ctx.textBaseline = "middle";
    for (let i = 0; i <= 4; i++) {
      ctx.fillText(String(axis.ticks[i]), pad.left - 6, pad.top + ph - (i / 4) * ph);
    }
  }
  for (let i = 0; i < bins.length; i++) {
    const h = (bins[i].val / axis.max) * ph;
    const x = pad.left + i * (pw / bins.length) + (minimal ? 2 : 3);
    drawChartBar(ctx, x, pad.top + ph - h, barW, h, bins[i].color || color);
    ctx.fillStyle = minimal ? text : labelMuted;
    ctx.font = "10px Inter, sans-serif";
    ctx.textAlign = "center";
    ctx.textBaseline = "top";
    ctx.fillText(bins[i].label, x + barW / 2, H - pad.bottom + (minimal ? 8 : 14));
    if (bins[i].val > 0) {
      // Value label above the bar; skip it when the bar fills the plot (the
      // label would collide with the title/subtitle zone — the old clamp to
      // y=18 parked short-bar labels right on top of the subtitle).
      const ly = pad.top + ph - h - 4;
      if (ly >= pad.top + 12) {
        ctx.fillStyle = text;
        ctx.font = minimal ? "10px Inter,sans-serif" : "bold 11px Inter, sans-serif";
        ctx.textBaseline = minimal ? "top" : "bottom";
        ctx.fillText(String(bins[i].val), x + barW / 2, ly);
      }
    }
  }
}

export function setGraphsLoading(visible: boolean): void {
  let overlay = document.getElementById("graphs-loading");
  if (visible) {
    if (!overlay) {
      overlay = document.createElement("div");
      overlay.id = "graphs-loading";
      overlay.className = "section-loading";
      overlay.innerHTML = `<div class="spinner" aria-hidden="true"></div><p class="muted-copy">${t("graphs.loading")}</p>`;
      overlay.setAttribute("role", "status");
      overlay.setAttribute("aria-live", "polite");
      const view = document.getElementById("graphs-view");
      if (view) view.appendChild(overlay);
    }
    overlay.hidden = false;
  } else if (overlay) {
    overlay.hidden = true;
  }
  setElementBusy(document.getElementById("graphs-view"), visible);
}

function activityDateForHeatmap(entry: VocabEntry): string {
  return entry?.lastReviewedAt || entry?.addedAt || "";
}

export function buildHeatmapActivityCounts(
  entries: readonly VocabEntry[],
  reviewsByDay: ReviewsByDay = activeReviewsByDay()
) {
  const counts: Record<string, number> = {};
  let firstTime = Infinity;
  for (const [day, reviews] of Object.entries(reviewsByDay)) {
    const time = localDayTime(day);
    if (!(reviews > 0) || !Number.isFinite(time)) continue;
    firstTime = Math.min(firstTime, time);
    counts[day] = (counts[day] || 0) + reviews;
  }
  const firstCounted = firstCountedReviewDay(reviewsByDay);
  for (const e of entries || []) {
    if (e.status === "ignored") continue;
    const d = activityDateForHeatmap(e);
    if (!d) continue;
    const time = new Date(d).getTime();
    if (!Number.isFinite(time)) continue;
    // Local calendar day — a review at 23:30 local must count for that
    // day, not the next UTC day.
    const day = todayISO(new Date(time));
    // The counter holds every review from its first day on; a card never
    // reviewed still counts on the day it was added.
    if (firstCounted && e.lastReviewedAt && day >= firstCounted) continue;
    firstTime = Math.min(firstTime, time);
    counts[day] = (counts[day] || 0) + 1;
  }
  return { counts, firstTime };
}

export function renderHeatmap(_chartEntries?: readonly VocabEntry[], options: ChartOptions = {}): void {
  const el = document.getElementById("graphs-heatmap");
  if (!el) return;
  if (!Object.keys(state.vocab).length) { el.innerHTML = ""; return; }

  const entries = _chartEntries || Object.values(state.vocab) as VocabEntry[];
  const { counts, firstTime } = buildHeatmapActivityCounts(entries);
  const weeksToShow = options.allTime && Number.isFinite(firstTime)
    ? Math.max(52, Math.ceil((Date.now() - firstTime) / (7 * 86400000)) + 1)
    : 52;

  renderContributionHeatmap(el, {
    weeksToShow,
    getValue: (isoDate) => counts[isoDate],
    tooltip: (isoDate, count) => `${isoDate} · ${count} ${t("graphs.totalCards")}`
  });
}

export function renderStatsSummary(_chartEntries?: readonly VocabEntry[]): void {
  const el = document.getElementById("graphs-stats");
  if (!el) return;
  let due = 0, overdue = 0, tomorrow = 0, total = 0, newCount = 0, learning = 0, known = 0, matureCount = 0;
  const today = todayISO();
  for (const e of _chartEntries || Object.values(state.vocab) as VocabEntry[]) {
    if (e.status === "ignored") continue;
    total++;
    if (e.status === "new") newCount++;
    else if (e.status === "learning") learning++;
    else if (e.status === "known") known++;
    if (isInReviewQueue(e, state.preferences?.autoAddLearningOnly === true) && e.nextDate) {
      const d = daysBetween(e.nextDate, today);
      if (d < 0) overdue++;
      else if (d === 0) due++;
      else if (d === 1) tomorrow++;
    }
    if ((e.interval || 0) >= 21) matureCount++;
  }
  const dueTotal = due + overdue;
  const srsActive = total - known;
  el.innerHTML = `
    <div class="graphs-stats-row">
      <div class="graph-stat-box">
        <div class="graph-stat-value">${total}</div>
        <div class="graph-stat-label">${t("graphs.totalCards")}</div>
      </div>
      <div class="graph-stat-box highlight-red">
        <div class="graph-stat-value">${dueTotal}</div>
        <div class="graph-stat-label">${t("graphs.dueToday")}</div>
      </div>
      <div class="graph-stat-box highlight-blue">
        <div class="graph-stat-value">${tomorrow}</div>
        <div class="graph-stat-label">${t("graphs.tomorrow")}</div>
      </div>
      <div class="graph-stat-box highlight-green">
        <div class="graph-stat-value">${matureCount}</div>
        <div class="graph-stat-label">${t("graphs.mature")}</div>
      </div>
      <div class="graph-stat-box highlight-blue">
        <div class="graph-stat-value">${srsActive}</div>
        <div class="graph-stat-label">${t("graphs.active")}</div>
      </div>
    </div>`;
}
