#!/usr/bin/env node
// Lightweight reproducible frontend/store benchmark (D10).
// Run `npm run build:frontend` first, then `npm run bench`.
// No test framework: prints a Markdown table and writes docs/performance-data.json.
import { readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { performance } from "node:perf_hooks";

const root = fileURLToPath(new URL("..", import.meta.url));

// Minimal browser-like globals so the pure frontend modules can be imported.
const storage = new Map();
globalThis.window = {
  WH_TOKEN: "",
  matchMedia: () => ({ matches: false, addEventListener() {} }),
  addEventListener() {},
  removeEventListener() {},
  dispatchEvent() {}
};
globalThis.localStorage = {
  getItem: (key) => storage.get(key) ?? null,
  setItem: (key, value) => storage.set(key, String(value)),
  removeItem: (key) => storage.delete(key)
};
globalThis.document = {
  documentElement: { dataset: {}, lang: "en", classList: { toggle() {}, add() {}, remove() {}, contains: () => false } },
  querySelector: () => null,
  querySelectorAll: () => []
};

const importDist = (relative) => import(pathToFileURL(join(root, "dist", "web", relative)).href);
const helpers = await importDist("js/graphs/helpers.js");
const charts = await importDist("js/graphs/charts.js");
const { normalizeState } = await importDist("js/state/normalize.js");
const { createDefaultState } = await importDist("js/state/defaults.js");
const { nextTheme, resolveThemeForPlatform } = await importDist("js/theme.js");
const { tWithDict } = await importDist("js/i18n.js");

const LOCALES = ["en", "pl", "de", "es", "fr", "it", "ja", "zh", "ru", "uk"];
const dicts = Object.fromEntries(LOCALES.map((code) => [
  code,
  JSON.parse(readFileSync(join(root, "src", "web", "i18n", `${code}.json`), "utf8"))
]));

function makeEntries(count) {
  const today = "2026-12-14";
  const statuses = ["new", "learning", "known", "ignored"];
  return Array.from({ length: count }, (_, index) => {
    const status = statuses[index % statuses.length];
    const day = 1 + (index % 28);
    const month = 1 + (index % 11);
    return {
      word: `word-${index}`,
      status,
      translation: `translation-${index}`,
      note: index % 3 === 0 ? "note" : "",
      examples: [`Example sentence for word-${index}.`],
      addedAt: `2026-${String(month).padStart(2, "0")}-${String(day).padStart(2, "0")}T10:00:00.000Z`,
      updatedAt: `2026-${String(month).padStart(2, "0")}-${String(day).padStart(2, "0")}T10:00:00.000Z`,
      lastReviewedAt: index % 2 === 0 ? `2026-12-${String(1 + (index % 13)).padStart(2, "0")}T10:00:00.000Z` : undefined,
      nextDate: index % 5 === 0 ? "2026-12-15" : today,
      interval: index % 30,
      repetition: index % 8,
      efactor: 1.5 + (index % 20) * 0.1,
      stability: 0.5 + (index % 60) * 0.7,
      difficulty: 1 + (index % 9),
      srsAlgorithm: index % 4 === 0 ? "sm2" : "fsrs"
    };
  });
}

function median(samples) {
  const sorted = [...samples].sort((a, b) => a - b);
  return sorted[Math.floor(sorted.length / 2)];
}

function bench(label, iterations, fn) {
  for (let i = 0; i < Math.min(iterations, 5); i++) fn();
  const samples = [];
  for (let i = 0; i < iterations; i++) {
    const start = performance.now();
    fn();
    samples.push(performance.now() - start);
  }
  const result = { label, iterations, medianMs: Number(median(samples).toFixed(3)), minMs: Number(Math.min(...samples).toFixed(3)) };
  console.log(`| ${label} | ${iterations} | ${result.medianMs} | ${result.minMs} |`);
  return result;
}

console.log("| Benchmark | Runs | Median ms | Min ms |");
console.log("| --- | ---: | ---: | ---: |");
const results = [];

for (const count of [1000, 5000]) {
  const entries = makeEntries(count);
  results.push(bench(`normalizeState ${count} vocab records`, 15, () => {
    normalizeState({
      ...createDefaultState(),
      vocab: Object.fromEntries(entries.map((entry, index) => [`word-${index}`, entry]))
    });
  }));
  results.push(bench(`projectDueBuckets ${count} records`, 40, () => helpers.projectDueBuckets(entries, "2026-12-14")));
  results.push(bench(`buildEaseFactorBins ${count} records`, 40, () => helpers.buildEaseFactorBins(entries, ["a", "b", "c", "d", "e"], "leech")));
  results.push(bench(`countReviewsByWeekday ${count} records`, 40, () => helpers.countReviewsByWeekday(entries, {})));
  results.push(bench(`collectFsrsPoints ${count} records`, 40, () => helpers.collectFsrsPoints(entries)));
  results.push(bench(`buildKnownWordSeries ${count} records`, 20, () => charts.buildKnownWordSeries(entries, 400, Date.parse("2026-12-14T12:00:00Z"))));
  results.push(bench(`buildAddedOverTimeBins ${count} records`, 20, () => charts.buildAddedOverTimeBins(entries, true, new Date("2026-12-14T12:00:00Z"))));
}

results.push(bench("theme cycle 6 themes x1000", 200, () => {
  let theme = "familiar";
  for (let i = 0; i < 1000; i++) {
    theme = nextTheme(theme, true);
    resolveThemeForPlatform(theme, false, false);
  }
}));
results.push(bench("i18n lookup en 100k", 10, () => {
  let total = 0;
  for (let i = 0; i < 100_000; i++) total += tWithDict(dicts.en, "settings.themeFamiliar").length;
  if (total === 0) throw new Error("empty lookup");
}));
for (const code of LOCALES) {
  results.push(bench(`i18n load/parse ${code}.json`, 10, () => JSON.parse(readFileSync(join(root, "src", "web", "i18n", `${code}.json`), "utf8"))));
}

// Bundle / asset sizes (bytes) for the build footprint section.
const sizes = {};
for (const file of ["boot.js", "js/app.bundle.js", "theme.css", "styles.css", "platforms/android-pocket.css", "pixel-theme.css", "fixes.css"]) {
  try { sizes[file] = statSync(join(root, "dist", "web", file)).size; } catch { sizes[file] = null; }
}
const payload = { generatedAt: new Date().toISOString(), node: process.version, results, sizes };
writeFileSync(join(root, "docs", "performance-data.json"), `${JSON.stringify(payload, null, 2)}\n`);
console.log("\nAsset sizes (bytes):", JSON.stringify(sizes));
