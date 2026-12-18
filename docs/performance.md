# Performance profiling (D10)

This document records reproducible measurements added in the 1.2.0 beta quality pass. It is not a marketing benchmark: numbers come from the scripts in this repository on the machine described in the JSON files.

## How to reproduce

```bash
npm ci --ignore-scripts --no-audit --no-fund
npm run check:frontend
npm run bench          # writes docs/performance-data.json
```

Live timings come from driving the debug desktop binary (`cargo build` then `src-tauri/target/debug/word-hunter-rustified.exe`) with Playwright/Chrome in an isolated `APPDATA` copy of a seed profile. Two datasets were used: a normal demo profile (17 vocabulary records) and a synthetic profile with 1,017 vocabulary records. Live raw results are stored in `docs/performance-live.json` and `docs/performance-live-1000.json`.

Machine: Windows-11-10.0.26300-SP0, AMD64 Family 25 Model 33 Stepping 2, AuthenticAMD, build: debug (unoptimized) cargo build.

## Frontend micro-benchmarks (`npm run bench`)

| Benchmark | Runs | Median ms | Min ms |
| --- | ---: | ---: | ---: |
| normalizeState 1000 vocab records | 15 | 2.577 | 2.097 |
| projectDueBuckets 1000 records | 40 | 0.449 | 0.441 |
| buildEaseFactorBins 1000 records | 40 | 0.04 | 0.04 |
| countReviewsByWeekday 1000 records | 40 | 0.166 | 0.165 |
| collectFsrsPoints 1000 records | 40 | 0.012 | 0.011 |
| buildKnownWordSeries 1000 records | 20 | 0.168 | 0.147 |
| buildAddedOverTimeBins 1000 records | 20 | 1.306 | 1.186 |
| normalizeState 5000 vocab records | 15 | 12.541 | 11.46 |
| projectDueBuckets 5000 records | 40 | 2.02 | 2.013 |
| buildEaseFactorBins 5000 records | 40 | 0.22 | 0.214 |
| countReviewsByWeekday 5000 records | 40 | 0.79 | 0.781 |
| collectFsrsPoints 5000 records | 40 | 0.087 | 0.05 |
| buildKnownWordSeries 5000 records | 20 | 0.824 | 0.811 |
| buildAddedOverTimeBins 5000 records | 20 | 3.24 | 3.112 |
| theme cycle 6 themes x1000 | 200 | 0.056 | 0.052 |
| i18n lookup en 100k | 10 | 10.005 | 9.659 |
| i18n load/parse en.json | 10 | 0.376 | 0.367 |
| i18n load/parse pl.json | 10 | 0.448 | 0.412 |
| i18n load/parse de.json | 10 | 0.436 | 0.434 |
| i18n load/parse es.json | 10 | 0.437 | 0.431 |
| i18n load/parse fr.json | 10 | 0.451 | 0.438 |
| i18n load/parse it.json | 10 | 0.458 | 0.416 |
| i18n load/parse ja.json | 10 | 0.415 | 0.392 |
| i18n load/parse zh.json | 10 | 0.381 | 0.378 |
| i18n load/parse ru.json | 10 | 0.488 | 0.472 |
| i18n load/parse uk.json | 10 | 0.483 | 0.479 |

Asset sizes in `dist/web` (bytes, after cache-busting):

| File | Bytes |
| --- | ---: |
| `boot.js` | 4,747 |
| `js/app.bundle.js` | 823,789 |
| `theme.css` | 6,440 |
| `styles.css` | 118,538 |
| `platforms/android-pocket.css` | 35,926 |
| `pixel-theme.css` | 18,311 |
| `fixes.css` | 7,592 |

## Live debug-build measurements

| Metric | Demo profile (17 records) median | 1,017 records (runs 1 / 2) |
| --- | ---: | ---: |
| Process launch → loopback port listening | 2520.6 ms | 2562.1 / 2610.9 ms |
| Navigation start → app ready (`app-booting` removed) | 239.8 ms | 5536.4 / 1198.4 ms |
| Theme switch familiar → Pixel Art (select + first paint) | 64.8 ms | 70.6 / 76.5 ms |
| Save round-trip (toggle setting → `/__store/*` POST response) | 63.9 ms | 734.7 / 1846.5 ms |

## Release-build measurements (optimized portable, 1,017 records)

Measured 16.12.2026 on the optimized portable build from the 1.2.0 beta
release (same Playwright method, synthetic 1,017-record profile):

| Run | Launch -> port (ms) | App ready (ms) | Save round-trip (ms) |
| --- | ---: | ---: | ---: |
| 1 (cold caches) | 4103 | 2897 | 529 |
| 2 (warm caches) | 3301 | 1443 | 222 |

Raw data: `docs/performance-live-release.json`. The optimized build roughly
halves cold start and cuts save latency below the 1 s target; remaining
cold-start cost is dominated by WebView2/store load rather than frontend
normalization (2.6 ms for 1,000 records in Node).

## Native egui measurements (release store, 1,017 vocab records)

Measured 19.12.2026 via an out-of-repo scratch benchmark crate against
`native/src/store.rs` (`--release`, Windows, synthetic 1,017-entry German
vocabulary + 5 texts, `state.yaml` size 623,028 bytes, incremental dirty-record
live-mirror hash cache):

| Path | Cold / Initial (ms) | Warm median (5 runs, ms) | Warm runs (ms) | Files written |
| --- | ---: | ---: | --- | ---: |
| `Store::save` (`state.yaml` only) | 17.61 | 17.32 | 17.50 / 17.43 / 17.32 / 17.21 / 17.15 | 1 |
| `Store::load` (`state.yaml` only) | 38.43 | 31.97 | 31.97 / 31.93 / 31.94 / 32.52 / 32.45 | — |
| `Store::save` with live mirror (no-op) | — | 45.32 | — | 0 |
| `Store::save` with live mirror (1 word edit) | 1,208.86 | 53.94 | 53.29 / 52.96 / 55.35 / 53.94 / 53.98 | 1 |
| `Store::save` with live mirror (1 word delete → tombstone) | — | 53.73 | — | 1 |

Raw data: `docs/performance-native-1000.json`. Compared to the Tauri
release portable save round-trip (222 ms warm / 529 ms cold), native
`state.yaml`-only saves are **~13× faster warm (17.32 ms)** and **~30×
faster cold (17.61 ms)**. Adding the in-memory `LiveMirrorCache` (SHA-256 of
each serialized record payload, excluding envelope timestamps) cut live-mirror
warm saves from **7,252.25 ms** (rewriting all 1,094 files) down to
**53.94 ms** (**~134× faster**, rewriting only 1 dirty file — and 0 files on
no-op saves, 1 tombstone on deletes).

## Targets and findings

Targets for the 1.2.x line (desktop release build, 1,000 records):

| Path | Target | Beta measurement | Status |
| --- | --- | --- | --- |
| App UI ready after navigation | < 500 ms for ordinary profile | 240 ms median (17 records, debug) | Pass for ordinary profile |
| App UI ready with 1,000+ records | < 1,500 ms warm / < 3,000 ms cold | 1.44 s warm / 2.90 s cold (release portable, 1,017 records) | Pass on release build |
| Theme switch | < 100 ms | 65–74 ms | Pass |
| Save round-trip with 1,000 records | < 1,000 ms | 0.73–1.85 s (debug) | Needs release-build verification and backend optimization |
| Graph aggregation (1,000–5,000 records) | < 5 ms per chart | 0.04–3.2 ms in Node (5,000 records) | Pass |
| State normalization (1,000 / 5,000 records) | < 10 / < 30 ms | 2.6 / 12.5 ms | Pass |

Raw observations and ideas:

- **Frontend normalization is cheap.** `normalizeState` takes ~2.4 ms for 1,000 entries and ~14.7 ms for 5,000, so the cold-start cost on large libraries is dominated by I/O/bridge work rather than schema migration or graph math.
- **Cold 1,000-record boot is the main outlier.** The first debug-build launch took ~5.5 s to mark the app ready; the second run with warm OS caches took ~1.2 s. Profile the Rust store load path and WebView startup on release builds before setting a stricter public guarantee.
- **Save latency grows with record count.** A single preference toggle measures ~64 ms on the 17-record profile and 0.73–1.85 s with 1,017 records. The per-record YAML store and snapshot/journal path are durability-first; consider batching snapshot writes or avoiding full snapshot rebuilds for preference-only updates, and verify target numbers on release builds in CI (`artifact-validation.yml` / scheduled benchmark).
- **Theme switching uses one shared resolver** (`js/theme.ts`) for boot and runtime; switching a theme including Pixel Art takes 65–74 ms with no layout jank in Playwright screenshots.
- **Canvas graphs** expose accessible data tables and draw in batches of three per animation frame; memoization skips redraw when range, vocabulary revision and viewport are unchanged.
- **Micro-benchmark caveat:** Node timings exclude browser rendering and disk I/O; live timings use the unoptimized debug binary on Windows 11. Add release-build CI benchmarks on a fixed runner before treating these as release SLAs.
