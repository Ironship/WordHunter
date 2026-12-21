# WordHunter — Native (Rust/egui) Migration Handover

> Written 2026-12-18 (updated 2026-12-19) for a successor AI model taking over the migration.
> Branch: `feat/egui-native-oneshot` (101 commits ahead of `main`, HEAD is the commit updating this file).
> The user speaks Polish — answer in Polish. This document is in English for the model.

## 0. TL;DR

WordHunter is a language-learning reader app (texts/incidents, vocabulary with FSRS spaced
repetition, flashcards, graphs, translator, OCR/PDF import, YouTube captions, Anki export…).
Production = Tauri (Rust backend in `src-tauri/`) + TypeScript web frontend (`src/web/`).
The project is migrating production to a **pure native Rust/egui app** in `native/`
(crate `wordhunter-native`, version `1.2.0-rc.1`) with full GUI/feature parity, cross-compatible
data (same state files / transfer ZIPs as production), and better performance than the Tauri
original. **The migration is functionally near-complete**: all main views, import paths, graphs,
AI features, PDF rendering, and Android support work and were GUI-verified. Remaining work is a
short deferred list (§11) plus live-network E2E retries blocked by exterior services (§10).

**Hard rule (see `AGENTS.md`): never create/modify unit tests unless the user explicitly asks.**
Verify by running existing tests, cargo/clippy, and GUI runs instead.

## 1. Where the code lives

| Path | What |
|---|---|
| `src-tauri/` | Production Rust backend (reference implementation for most features) |
| `src/web/` | Production TypeScript frontend (reference for GUI behavior, locales in `src/web/i18n/*.json`) |
| `native/` | The native egui app (this migration) |
| `native/src/lib.rs` | App entry, desktop `wgpu` (Vulkan/Metal) + `glow` renderer selection (`WORDHUNTER_NATIVE_RENDERER=wgpu|glow`), fonts, window placement (Dell-first), `android_main` + JNI seeding |
| `native/src/profiler.rs` | Opt-in frame profiler & deterministic scroll benchmark (`WORDHUNTER_NATIVE_PROFILE`, `WORDHUNTER_NATIVE_BENCH_SCROLL`, `WORDHUNTER_NATIVE_BENCH_TEXT`, `WORDHUNTER_NATIVE_SELECT_FIRST_WORD`) — zero overhead when unset |
| `native/src/main.rs` | Desktop binary entry |
| `native/src/app.rs` | Shell (sidebar/header), theme, shared AI SSE worker, view routing |
| `native/src/model.rs` | Data model: `Prefs`, `TextDoc`, `WordEntry`, bookmarks, colors |
| `native/src/store.rs` | Persistence: `state.yaml`, live records-mirror sync, production ZIP import/export |
| `native/src/tokenizer.rs` | Word tokenization, format-marker stripping (`**bold**`, `*italic*`) |
| `native/src/srs.rs` | FSRS scheduling |
| `native/src/tts.rs` | TTS (desktop Edge; Android stub = silent error) |
| `native/src/import_formats.rs` | Importers: PDF/OCR/text-layer, EPUB, YouTube captions, WoW `.lua`, Anki TSV |
| `native/src/android_jni.rs` | Android JNI bridge: `ACTION_VIEW` URLs + `PdfRenderer` (§7) |
| `native/build.rs` | Build-time packing of `src/web/books/index.json` + 60 starter `.txt` + 60 `.svg` covers into `OUT_DIR/starter-books.zip` (3,134,941 B) |
| `native/src/starter_books.rs` | Lazy cached decompression of the 60 bundled "Word Hunter Originals" starter books and SVG covers |
| `native/src/svg_assets.rs` | Embedded 13 `src/web/flags/*.svg` + 49 verbatim `24×24` Lucide/production UI SVG icons (`UiIcon` + dynamic `theme_icon`) + shared `fontdb` + HiDPI `resvg` flag, cover, and `64×64` GPU-tinted icon cache |
| `native/src/views/*.rs` | One file per view: `library`, `reader`, `vocab` (Vocabulary), `flashcards`, `graphs`, `discover`, `translator`, `export`, `settings`, `help` |
| `docs/` | `architecture.md`, `performance.md` (+ JSON measurements), `platform-layout.md`, `support-matrix.md`, `release-validation.md` |

Production reference map (when porting behavior, read these first — the native code mirrors them):
`src/web/js/views/graphs.ts` + `graphs/charts.ts` + `graphs/helpers.ts` (charts),
`src/web/js/vocabulary/review-chart.ts`, `src/web/js/reader/format-markers.ts`,
`src/web/js/reader/bookmarks.ts` + `pagination.ts`, `src/web/js/reader/pdf-ocr-renderer.ts`,
`src-tauri/src/youtube_captions.rs`, `src-tauri/src/pdf_text_layer.rs`,
`src-tauri/src/vocab_export/tsv.rs` (Anki TSV), `src-tauri/src/store/transfer.rs` (secret stripping),
`src-tauri/src/external_translator.rs` (DeepL/LM Studio guards),
`src-tauri/platforms/android/MainActivity.kt` (Android URL allowlist, PdfRenderer).

## 2. Mission and acceptance bar

Work continues until the migration is fully complete. Done means:
- GUI parity with production (all views at desktop **and** Pocket/mobile widths),
- flags and languages correct (13 learning languages; painted flags — Union Jack EN, LA eagle,
  GRC owl, OTHER globe; display names everywhere),
- every feature works, verified via debug runs + screenshots side-by-side with the Tauri original,
- existing test suites pass (frontend 767/767, targeted src-tauri tests, `cargo test` for native
  is intentionally empty by project rule).

Methodology that worked: port production logic faithfully (quirks included), then verify in the
real GUI with screenshots and synthetic clicks, compare against the running Tauri original.

## 3. What is implemented (parity checklist)

**Shell & Library** — clean `"Word Hunter"` chrome (no `"native experiment"` strings, no permanent
bottom statusbar, no sidebar `Theme:` dev button; floating transient 4.5 s toast overlay), **1:1
production SVG icon engine** (`svg_assets::UiIcon`, 49 verbatim `<svg viewBox="0 0 24 24">` icons
from `src/web/index.html` and `src/web/js/icons.ts`, rasterized at `64×64` via `resvg` and GPU-tinted:
`文/A` Translator, downward `Export`, smooth gear `Settings`, circled `?` `Help`, outlined `Graphs`,
dynamic `theme_icon` reflecting active theme), **first-run privacy banner** (`Your data, your network`
— `Stay offline` offline preset, `Keep online features`, `Settings`, wired to `privacy_choice_made`,
left-to-right button order at wide & stacked widths), global `PointingHand` interact cursor and `2.0 px`
keyboard focus-visible stroke, real SVG flags via `resvg` (`svg_assets.rs`) with clickable 10-locale /
13-learning-language sidebar flag popups (`app.rs`), **all 60 bundled "Word Hunter Originals" starter
books** with SVG covers (`build.rs` → `starter-books.zip`, `starter_books.rs`, `hiddenBuiltInBooks` +
Restore in Settings), sidebar navigation (Alt+B/R/T/D/V/F/G/Y/S/?), Dell-first window placement (§8),
adaptive **Library split-screen breakpoint** (`dock_import = avail >= 940.0`, keeping full-width cards
and a single-row `Books | Search [/] | Level | Status | Sort | ↑/↓ | Import` header bar at ~960 px
split-screen), atomic `(label + combo)` filter controls with directional `ArrowUp`/`ArrowDown` sort
icons and `/` search shortcut badges, on-demand mobile/split-screen `Import` modal with `Choose files…`
+ `FileText` icon, `Move book…` dialog with SVG flags, Library cards with equal-width `columns(3)`
percentages / `columns(2)` counts, visible `7 px` progress track, `Play` SVG on `Read`, bordered
`38×38` (`44×44` Android) `⋯` menu (`MoreHorizontal`), cached tokenizer-accurate stats (CJK-safe),
archive/unarchive, card-stats mode + covers prefs, card menu with Edit-book dialog (title/author/tags/
CEFR/cover upload 1.5 MB cap, text read-only for non-custom kinds, **B/I format buttons**, **words ·
chars counter**, and **clipboard paste-image authoring** via `Event::PasteImage` with desktop `eframe`
`clipboard` feature — inserts `\n[IMG:<name>]\n` into Text with 16 MB cap and pastes as cover when no
text field is focused; writes to both native data dir and live mirror), `Hide book` / Delete two-step
confirms.

**Reader** — compact icon toolbar with 1:1 Lucide SVGs (`Ctrl+B` chip, visible font-size slider rail,
bookmark/search/play/stop/chevron icons, `Highlight new`/`In-text review (r)` pills, `BOOK` eyebrow for
starter books, single-row constrained mobile toolbar `[Text ComboBox…] [A-] [A+]` using `allocate_ui` +
`set_max_width` + `add_sized` to prevent `egui 0.38.1` ComboBox expansion), draggable 8 px vertical
word-panel resizer (`reader_sidebar_width`), keyboard shortcuts reference card beneath desktop word
panel (`shortcuts_h = 216.0` fitting all 9 rows), Pocket floating accent bottom bar (`egui::Area`, 6
1:1 Lucide SVG icons) + floating bottom word sheet above it (1:1 Lucide SVGs + circular `×`), **status-tinted
word card and mobile bottom sheet** (`#60`, linear RGB blend for `New`/`Learning`/`Known`/`Ignored`),
**debounced scroll-position persistence** (`Disc #59 pt 2`, `1.2 s` debounce + flush on text switch,
activates on `saved_position == 0` too), **auto-translation language tracking** (`#289`,
`translation_source` / `translation_language` / `translation_auto_rejected` round-tripped in `store.rs`;
stale in-flight replies discarded; manual/imported edits preserved), desktop URL scheme allowlist (`#93`),
word selection + customizable word panel (circular `×`, inline `1–4`/`M`/`Space`/`Y`/`X` keycaps,
items/order via `selectedWordPanelItems`), status buttons, in-text review (production semantics: masked
prompt, ≤3 completed guesses persisted in `inTextReviewCompletedGuesses`, Show answer, 1–5 grades, "Review
recorded.", `r` toggle), AI explanations streaming via shared SSE worker (`app.rs::ai_explain_worker`,
**Ollama base-URL normalization** `Disc #295` appending `/v1/chat/completions`, production prompts,
Append/Replace/Cancel note dialog, auto-trigger pref, `Ctrl+E`), bookmarks (production shape incl.
`wordIndex`/`anchorOffset`; inline ribbons painted on tokens, **scrollable colored bookmark tabs row**
between toolbar and body with page badges/labels/jump incl. PDF page flip, and **OCR-overlay bookmark
ribbons** painted directly over bookmarked OCR word boxes), Ctrl+F find, word pagination (`wordsPerPage`,
PageUp/PageDown), format markers (**bold** true-bold fonts, *italic* Georgia Italic for serif),
`[IMG:name]` inline images with async decode cache, PDF page images with zoom (150×zoom DPI, Ctrl+wheel)
and overlay/text view modes, OCR word overlays (clickable, **configurable outline thickness**
`pdfHighlightThickness` thin/medium/thick from `Disc #59 pt 1`, LCS-reconciled on correction,
sentence-correction via button/double-click), TTS with word highlight and rate pref, keyboard parity
(`m` dictionary, `y` YouGlish, `x` delete, space speak).

**Vocabulary / Flashcards / Graphs** — Vocabulary: header `FileText`/`Cards` export icon buttons,
`/` search badge, bordered status filter checkbox chips (`New`/`Learning`/`Known`/`Ignored`),
full-height responsive table with vertically centered `Translation`/`Example` cells, modal `"Edit word"`
/ `"Add word"` dialog (`vocab.editWordTitle`), distinct `Edit` (square+pencil) vs `Pencil` (solo
pencil) icons resolving the earlier color-only collision, calm monochromatic row actions (semantic
tint only on active status / red `Trash` hover/armed). Flashcards: **session-stable auto-shuffled
same-day queue** (`Disc #59 pt 4` & `#296` midnight stability appending newly due cards to end and
resetting `revealed = false` whenever the active card changes), **German separable-verb masking**
(`#278`, 27 prefixes mirroring `tokenizer_v2.ts`), stacked card depth effect, 1:1 Lucide SVGs (`Book`,
`Video`, `Sparkles`, `Eye`/`EyeOff`, `Speaker`, `Swap`, `Reload`, `Image`, chevrons) with inline keycap
chips, sentence-TTS button, tinted bordered 1–5 rating tiles with legends, `I`/`M`/`Y` shortcuts, review
chart types (heatmap/dueForecast/intervals/ease/repetitions), upcoming list with production remove
semantics. Graphs: CEFR chart + 9 ported charts (due forecast, status donut with click-through to
Vocabulary, interval histogram, ease factors, repetitions, added-over-time, day-of-week, mature-vs-young,
FSRS scatter) + AI summary streaming.

**Discover** — Gutenberg (Gutendex, CEFR topic filter) + MediaWiki/Wikipedia search with **bounded HTTP
timeouts (15 s connect / 30 s read) and hop-by-hop redirect host allowlists (`#103`)**, uniform labeled
`ComboBox` dropdowns (`Source`, `Sort` hidden on Wikipedia, `Level` Gutenberg-only), contextual
source-specific help copy (HTML `<code>` stripped), `/` search badge, `Search` & `Plus` SVG icons,
equal full-width result cards (no fake colored initial placeholders), centered bulk checkboxes,
single download, **bulk-add** (Select all/Clear/Add selected, sequential queue, skipped accounting,
toasts). **Live bulk-add E2E verified on Wikipedia** (Select all → Add selected →
`Added 9 books. Skipped 1 (already in library).`, persisted in `state.yaml`); Gutendex remains
blocked externally (§10).

**Translator** — providers (Google/DeepL/LM Studio with production locality + model guards and
180 s timeout, Argos/offline toggles mapped), region-preserving language codes (EN-GB, ZH-HANT…).

**Import/Export** — PDF (text-layer extraction via ported pdf-extract device + OCR via
Tesseract/Paddle geometry), EPUB, TXT/SRT/VTT, YouTube captions (watch-page scrape first:
`ytInitialPlayerResponse` caption tracks, direct timedtext downloads, yt-dlp `-J` fallback,
track picker), WordHunterWoW `.lua`, Anki TSV import (exact port of production parser incl. quirks,
plus **target status selector `New`/`Learning`/`Known` for core-vocabulary bulk imports**, `Disc #279`)
and export, production ZIP import/export (incl. `books/*/images/*`).

**Settings** — essentially every production pref mapped both ways (§4) and wired: reader layout
(line height/justify/max-width/focus mode), learning colors, TTS rate + `useEdgeTts` gate,
dictionary mode, AI endpoint/model/key + `/v1/models` auto-discovery (`Fetch models` + discovered
dropdown) + `aiExplanationsEnabled` (one-shot migration marker; disabled hides rows but preserves
credentials), `Restore hidden built-in books (N)` button in Data, `uiScale`,
`wordDetectionAlgorithm`, etc.

**Android** — full app runs (aarch64 APK via cargo-apk, minSdk 24). JNI bridge (`android_jni.rs`):
`ACTION_VIEW` intents (scheme allowlist https/http/market/mailto); PDF page rasterization via
platform `PdfRenderer` (8 Mpx cap) + PDF page header + **un-gated OCR overlay/correction**;
**platform `TextToSpeech` in `MainActivity.java`** (`speakTts`/`stopTts`/`isTtsSpeaking`/`isTtsReady`,
verified `ready=true` and `speak_tts_android ok` on emulator across Reader/Vocab/Flashcards);
**tagged SAF file pickers (`ACTION_OPEN_DOCUMENT` & `ACTION_CREATE_DOCUMENT`)** across ALL sites:
Library import (`library-import`), Edit Book cover upload (`edit-cover`), Export/Import view (all
7 buttons: native ZIP, production ZIP, words YAML, Anki TSV import/export via `export-save` /
`export-import-*`), and Reader/Flashcards word image local upload (`reader-word-image` /
`flashcards-word-image`, 16 MB cap + 1024 px JPEG q85 downscale). `android_main` also sets
`TMPDIR` to `<internal_data>/tmp` (and `import_production_zip` uses `<data_dir>/tmp` on Android)
so ZIP extraction never hits unwritable `/data/local/tmp`. **The dex must be injected into every
APK** (`scripts/inject-picker-dex.ps1`, now passing all `*.class` files to `d8 --min-api 24`),
otherwise the app crashes on launch with ClassNotFound.

## 4. Data formats & interoperability (critical — don't break)

- Native store: single `state.yaml` (path overridable via `WORDHUNTER_NATIVE_DATA` env;
  on Android set from `AndroidApp::internal_data_path()` in `android_main`).
- **Live mirror**: native also reads/writes the production per-record YAML store; app settings
  (`pref:*` records) round-trip both ways including API keys. **Transfer ZIP** export strips
  device secrets (`pref:*apikey` suffix rule at ZIP call sites) and ZIP import drops them
  (`parse_records_dir(dir, drop_device_secrets)`).
- Book images: `<data_dir>/books/<sanitized-id>/images/<name>` (`store::book_image_path`,
  `sanitize_book_asset_id` port). ZIP import/export carry them, `Store::write_book_image` writes
  to both native data dir and live mirror (`WORDHUNTER_NATIVE_RECORDS_DIR`), `Store::load`/`save`
  sync `books/*/images/*` both ways, and `book_image_texture` falls back to the live mirror dir.
- Bookmarks: production camelCase shape exported (`id`, `page`, `scrollTop`, `wordIndex`,
  `anchorOffset`, …); native `offset` is internal-only, defaults from `anchorOffset` on import.
  Custom Deserialize accepts legacy numbers, native objects, production objects.
- Tags: `TextDoc.tags` via `clean_tag_list`/`parse_tag_list_str` ports.
- Prefs are mapped in `store.rs` in both directions — when adding a pref, map **both** ways and
  wire it in Settings; preserve unknown/enum values verbatim where production does.

## 5. Build & run recipes

Desktop (Windows, repo root):
```powershell
cargo run --manifest-path native/Cargo.toml            # debug GUI (opens on Dell monitor)
cargo build --release --manifest-path native/Cargo.toml # release exe
cargo check --manifest-path native/Cargo.toml --lib     # fast check
cargo clippy --manifest-path native/Cargo.toml --lib    # baseline: 46 warnings, 0 errors — stay warning-neutral
cargo fmt --manifest-path native/Cargo.toml
```
Test data: `$env:TEMP\wh-ui-test\state.yaml` (rich 12-text test library). Fixtures in `%TEMP%`:
`wh-textlayer-fixture.pdf` + `wh-tl-test\`, `wh-ocr-fixture.pdf` + `wh-ocr-test\`,
`wh-pref-fixture\` (sentinel pref round-trip), scratch probe crate `%TEMP%\opencode\probe_gc\`.

Android APK (aarch64, works; note cargo-apk panics *after* signing with
"Bin is not compatible with Cdylib" — the APK is still produced, check timestamp):
```powershell
$env:ANDROID_SDK_ROOT="C:\Users\Oleg\AppData\Local\Android\Sdk"
$env:ANDROID_NDK_HOME="$env:ANDROID_SDK_ROOT\ndk\27.0.12077973"
$b="$env:ANDROID_NDK_HOME\toolchains\llvm\prebuilt\windows-x86_64\bin"
$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$b\aarch64-linux-android24-clang.cmd"
$env:CC_aarch64_linux_android=$env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER
$env:CXX_aarch64_linux_android="$b\aarch64-linux-android24-clang++.cmd"
$env:AR_aarch64_linux_android="$b\llvm-ar.exe"
$env:CARGO_APK_RELEASE_KEYSTORE="$env:TEMP\wh-keystore.jks"   # password "android"; actual keystore alias is "wh"
$env:CARGO_APK_RELEASE_KEYSTORE_PASSWORD="android"; $env:CARGO_APK_RELEASE_KEY_PASSWORD="android"
cargo apk build --release --manifest-path native/Cargo.toml
.\native\scripts\inject-picker-dex.ps1            # REQUIRED: compiles MainActivity.java -> classes.dex, injects, zipaligns, re-signs (release alias "wh")
# debug build: omit --release and keystore env (uses ~/.android/debug.keystore; uninstall release first — different signature),
# then .\native\scripts\inject-picker-dex.ps1 -Debug. Without the dex step the app crashes on launch (ClassNotFound).
```
Emulator: AVD `wh_test_x86` (Google-APIs x86_64, ARM translation for aarch64 APK),
SDK at `%LOCALAPPDATA%\Android\Sdk`, NDK 27.0.12077973. Launch:
`emulator.exe -avd wh_test_x86 -no-window -no-audio -no-boot-anim`, then
`adb install -r native\target\release\apk\wordhunter-native.apk` +
`adb shell am start -n com.wordhunter.native/com.wordhunter.app.MainActivity`
(the manifest activity is our subclass; `android.app.NativeActivity` no longer exists as entry).
Debug APKs are debuggable (`run-as` works; release is not). `adb root` works on this emulator.

## 6. Verification playbook (how things were actually proven)

- **Existing tests**: `npm run test:frontend` (767/767), src-tauri targeted tests
  (`pdf_text_layer` 14, `youtube_captions` 13), `cargo test` (native crate: 0 tests by rule).
- **GUI E2E**: helper scripts in `%TEMP%\opencode\` — `printwindow.ps1` (PrintWindow capture,
  correct regardless of occlusion), `desktop_util.ps1` (shot/click/wheel/key; foregrounds first),
  `slowclick.ps1 -X -Y -HoldMs`. Screenshots land in `%TEMP%\wh-review\`.
  Pixel-scan PNGs with PIL to get exact button rects before clicking (display scaling misleads).
  Multi-step flows (focus→type→Enter) must be one script; dropdowns close between invocations.
- **Android E2E**: `adb shell input tap/swipe/keyevent`, `adb exec-out screencap -p`,
  `adb logcat` (tag `WHJNI` for JNI bridge logs). Zero-length swipe with duration
  (`input swipe x y x y 180`) registers button taps inside ScrollAreas more reliably than `tap`.
- **Pref round-trip probes**: Python checkers in `%TEMP%\opencode\` (`check_live_prefs.py`,
  `inspect_pref_zip.py`) with sentinel values — the gold standard for store mapping changes.
- CI: macOS screenshot smoke (`.github/workflows`, macos-15 runner 1024×768, artifact
  `macos-gui-screenshots`) — synthetic clicks don't reach the app there; screenshots are the evidence.

## 7. Android JNI lessons (hard-won, don't rediscover)

`native/src/android_jni.rs` compiles on the host too (`jni = "0.22"` is an unconditional dep;
only *called* on Android). Seeded in `android_main` from `AndroidApp::vm_as_ptr()` /
`activity_as_ptr()`. Facts:
- **`activity_as_ptr()` IS the Activity jobject** (unowned global ref) — no `ANativeActivity`
  struct offset. Dereferencing offset 3×pointer reads an asset-manager pointer → SIGSEGV.
- `JavaVM::from_raw` + `attach_current_thread_for_scope` work from any attached thread.
- Method/class names must use `jni_str!` / signatures `jni_sig!` (jni 0.22 typed API).
- **Return-value handling**: `addCategory` returns `Intent` → consume with `.l()?`, not `.v()?`
  (`.v()` on an object JValue is an error and silently aborted the whole call once).
- `Bitmap.Config.ARGB_8888` is a field of `android/graphics/Bitmap$Config`, not `Bitmap`.
- Diagnostics: `__android_log_write` (liblog) under tag `WHJNI` via the local `jlog()` helper —
  cfg-gated no-op off Android. Errors otherwise vanish (callers ignore them by design).
- The egui app thread is *not* the UI thread; `startActivity` from it works without
  `FLAG_ACTIVITY_NEW_TASK` because the context is the Activity itself.
- **SAF picker plumbing**: the NDK glue drops `onActivityResult`, and cargo-apk's manifest schema
  allows only one activity — so the manifest activity *is* our subclass
  (`com.wordhunter.app.MainActivity` in `native/android-picker/`, compiled to `classes.dex` and
  injected post-build by `scripts/inject-picker-dex.ps1`). Two gotchas that cost an hour each:
  (1) metadata must set `has_code = true` on `[package.metadata.android.application]`, else
  PackageManager builds the classloader with **no dex elements** (ndK-build defaults `hasCode=false`)
  and any app class is ClassNotFound; (2) `native` is a Java keyword — the package is `com.wordhunter.app`.
  From attached threads, `find_class` resolves against the boot classpath: load the activity class
  through `activity.getClassLoader().loadClass(...)` (`main_activity_class` helper). Picker API:
  `open_document_picker` / `poll_document_picker` / `copy_picker_uri_to_file` (copies into
  `<files>/imports/`); `rfd` 0.15 has no Android backend at all.

## 8. Environment & egui quirks (the user has 3 monitors!)

- Monitors (all 96 dpi): **Samsung** DISPLAY3 primary (0,0)-(2048,1152) — user's work screen,
  keep the native app OFF it; **Dell** DISPLAY2 (-1923,-1080)-(-3,0) — native app's home
  (default placement centered on the monitor whose EDID contains `DEL`; user preference since
  2026-12-18, previously Acer/`ACR`; overrides `WORDHUNTER_NATIVE_MONITOR=<substring>`,
  `WORDHUNTER_NATIVE_NO_PREFERRED_MONITOR=1`); **Acer** DISPLAY1 (-1920,0)-(0,1080) below Dell.
  Note: per-monitor DPI scaling differs (synthetic clicks via desktop_util needed physical coords
  on Acer but miss on Dell — prefer keyboard shortcuts there).
- The installed Tauri original lives at `C:\Program Files\Word Hunter\word-hunter-rustified.exe`
  and remembers its own position (Samsung). Side-by-side = native on Dell + original on Samsung.
- **One GUI-driving actor at a time**: the user physically uses Samsung/Dell (mouse/keyboard steal
  focus). Native window captures via PrintWindow are immune; clicks on the native window mostly work
  but race with the user's physical mouse. Prefer keyboard shortcuts and pixel-scanned coordinates.
- egui quirks already worked around (don't re-break): unique `id_salt` per ScrollArea; allocations
  in Frames/ScrollAreas can overshoot width (content-width feedback — use width-derived columns);
  `Panel::right/top/bottom` on a non-root child Ui may not reserve space (reader desktop word panel
  is a manual column; read row height from parent Ui before entering a horizontal row);
  glyph walking/hit-testing for token layouts must use marker-stripped *plain* char coords
  (`plain_char_start/end`), not original offsets.

## 9. Performance (measured, `docs/performance.md` has raw data)

| | Native egui | Tauri original |
|---|---|---|
| Binary | 25,887,232 B (~24.69 MB, incl. `wgpu` Vulkan/Metal + `glow` fallback + 60 starter books + SVG covers + 49 Lucide/UI SVGs + `resvg`); Android release APK 10,695,070 B (~10.20 MB, `glow` only) | portable 41,277,440 B; installed = 7 processes |
| Launch → window | 575/903/1217 ms (median 903) | launch→port 3301/4103 ms |
| Idle memory | ~114 MB RSS, one process | ΣWorkingSet 676 MB / ΣPrivate 660 MB (main 169 + WebView2 tree) |
| Idle CPU | 0.00 s per 10 s | — |

Reader scroll benchmark (`Perspektiven im Gespräch: Deutsch B2`, 26 pages, 4,902 unique words,
`1920×1080` fullscreen on `DELL P2419H`, `NVIDIA GeForce RTX 4090`, driver `617.14`,
120 frames after 5 warmup frames, `WORDHUNTER_NATIVE_BENCH_SCROLL=120`):

| Backend | CPU-limited FPS | `total` mean / p50 / p95 / p99 | `tokenize` mean | `stats` mean | `layout` mean | `paint` mean |
|---|---:|---|---:|---:|---:|---:|
| **BEFORE** (`Glow/OpenGL`, uncached) | **19.5 FPS** | `51.335` / `50.741` / `53.545` / `54.124` ms | `45.754` ms | `1.500` ms | `0.206` ms | `0.000` ms |
| **AFTER** (`Wgpu/Vulkan`, RTX 4090) | **2,177.3 FPS** (~112×) | `0.459` / `0.402` / `0.462` / `0.635` ms (max `5.873` ms) | `0.000` ms | `0.000` ms | `0.043` ms | `0.000` ms |
| **AFTER** (`Glow/OpenGL`, RTX 4090) | **2,373.9 FPS** (~122×) | `0.421` / `0.398` / `0.582` / `0.630` ms (max `0.718` ms) | `0.000` ms | `0.000` ms | `0.000` ms | `0.002` ms |

Notes on GPU backend (`wgpu` v30 via `eframe::wgpu_no_default_features`): DX12 was excluded on
Windows to avoid a `windows@0.54.0` (`cpal`/`rodio`) vs `windows@0.62.2` (`wgpu-hal`) conflict in
`gpu-allocator`; desktop uses `wgpu` Vulkan/Metal (`WORDHUNTER_NATIVE_RENDERER=wgpu`, default) with
`Glow/OpenGL` fallback (`WORDHUNTER_NATIVE_RENDERER=glow`). Android stays strictly on `Glow`.

Save round-trip at 1,017 records (Tauri release portable): 222 ms warm / 529 ms cold.
Native release store at 1,017 vocab records + 5 texts (`state.yaml` 623,028 B,
`docs/performance-native-1000.json`): `Store::save` (`state.yaml` only) **17.32 ms warm / 17.61 ms
cold** (~13× faster warm, ~30× faster cold vs Tauri), `Store::load` **31.97 ms warm / 38.43 ms cold**;
opt-in live mirror (`WORDHUNTER_NATIVE_RECORDS_DIR`) with incremental `LiveMirrorCache` SHA-256
dirty-record tracking: **1,208.86 ms initial** (1,094 files), **45.32 ms no-op (0 files written)**,
**53.94 ms warm 1-word edit (1 file written)** — down from 7,252.25 ms (**~134× faster**!),
and **53.73 ms 1-word delete** (1 tombstone).

## 10. Known blockers (exterior, not code)

- **Gutendex returns 503 / times out from this network** — Discover search + bulk-add download
  cannot be live-verified (error paths and GUI verified; queue logic code-reviewed). Retry when it recovers.
- **No physical Mac** — macOS CI screenshot smoke is the accepted evidence there.
- Synthetic GUI clicks are unreliable while the user is active on the machine (§8).

## 11. Deferred / next steps (prioritized)

1. **Retry Gutenberg live bulk-add E2E** when Gutendex recovers from timeouts/503s (Wikipedia
   live bulk-add E2E is already verified: `Added 9 books. Skipped 1 (already in library).`).
2. ~~Optimize live-mirror saves~~ **Done** (`5fd96d4`, `LiveMirrorCache` dirty-record SHA-256 tracking: 7,252.25 ms → 53.94 ms warm 1-word edit, ~134× faster; 45.32 ms / 0 writes on no-op).
3. ~~Paste-image authoring + live-mirror book images~~ **Done** (`610c870`).
4. ~~Bookmarks tabs row + OCR-overlay bookmark ribbons~~ **Done** (`3998e07`).
5. ~~Android SAF pickers (all sites) + Android native TTS + `TMPDIR` fix~~ **Done** (`7e190fb`).
6. ~~Native save timing at 1,017 records~~ **Done** (`0c8c1ee`, `docs/performance-native-1000.json`).
7. ~~Real SVG flags (`resvg`), 60 starter books, experiment chrome removal, mobile Import modal, Library/Reader/Vocab/Flashcards polish, Android vector icons, AI `/v1/models` discovery~~ **Done** (`73e072d`..`5d64b27`).
8. `cargo fmt --check` clean; `rustc` stays at 4 warnings / 0 errors; `cargo clippy --lib` exits 0 (`146` warnings under Rust `1.100.1` default lints, mostly pre-existing style lints in `reader.rs`). Commit per feature, push branch.

## 12. Working style expected by the user

- Polish answers, concise, lead with the outcome. Smallest change that satisfies the request;
  state assumptions in one line. Verify by execution (GUI runs, probes, screenshots) — evidence
  over claims; if findings contradict earlier notes, trust fresh evidence and say so.
- The user likes original vs native running side-by-side for visual comparison — keep both launchable.
- Branch workflow: `feat/egui-native-oneshot`, descriptive commit messages, push after committing.
- Never add unit tests (project rule, `AGENTS.md`). Scratch probes belong in `%TEMP%`, not the repo.

## 13. Commit highlights (newest first, see `git log` for all 101)

- *(this commit)* GPU rendering (`wgpu` Vulkan/Metal on desktop + `glow` fallback/Android), opt-in `profiler.rs` (`19.5 FPS` → `2,177 FPS` Wgpu / `2,374 FPS` Glow), 3-tier Reader cache (`CachedReaderDoc` + `CachedPageLayout` + viewport culling), `app.rs` `data_rev`/theme/topbar caching, lazy Library starter-book stats, cached/viewport-culled Vocabulary list, fullscreen alignment across all views (flush Reader card + inner centered text, 3-col Library, centered Discover/Translator/Settings/Export/Graphs/Help, flush Graphs `Range`), and spacious Reader Word Panel (`340..=720` clamp, 2×2 semantic `STATUS` buttons, single-row `[M][Space][Y][X]`, collapsible shortcuts). Verified on `DELL P2419H` (`1920×1080`, `844` real vocab entries / `758` active) and `emulator-5554` (`10,695,070 B` APK, `WHJNI` TTS `ready=true`).
- `abb2d83` Use shared WordHunter production `records/v1` directory and `native-state.yaml` by default on desktop (excluding `pref` from tombstones so Tauri-only prefs like `pref:__discover` are preserved).
- `8d10625` Handover update after historical GitHub issues/discussions fixes.
- `4a5c116` Normalize Ollama AI endpoints (`Disc #295`) + quick-fill button, Anki TSV import target status (`Disc #279`), desktop `http(s)` URL allowlist (`#93`), Discover HTTP timeouts & redirect host allowlist (`#103`).
- `08796d9` Reader debounced scroll-position persistence (`Disc #59 pt 2`), status-tinted word card & mobile bottom sheet (`#60`, verified on `emulator-5554`), configurable PDF OCR outline thickness (`Disc #59 pt 1`).
- `3d4b4a1` Track `translation_source` / `translation_language` / `translation_auto_rejected` (`#289`) so switching UI language re-translates automatic entries without touching manual/imported ones.
- `c87546d` Flashcard midnight session stability + `revealed` reset (`#296`), session-stable auto-shuffle (`Disc #59 pt 4`), German separable-verb masking (`#278`, 27 prefixes).
- `5db4f0e` Handover update for 1:1 SVG icon engine and M3/HIG UX polish.
- `2d446a5` Constrain mobile Reader `ComboBox` inside `allocate_ui` + `set_max_width` + `add_sized` `A-`/`A+` (verified single-row on `emulator-5554`, `1080×2400`, `WHJNI` TTS `ready=true`).
- `8764a85` Keep mobile Reader text switcher and font buttons on one row (`horizontal` + `TextWrapMode::Truncate`).
- `917cc2d` Fix wide privacy banner button order (`Stay offline | Keep online features | Settings`) and body gap (verified `1456×939` & `960×980` on `DELL P2419H`).
- `c97beb8` Format `app.rs`, `discover.rs`, `library.rs` after SVG and UX polish.
- `99d64e5` Remove unused `action_btn_with_kbd` helper after SVG migration (clippy baseline `46` warnings, `0` errors).
- `cd40257` Replace Reader and Flashcards icons with 1:1 production SVGs and polish mobile/shortcuts layout.
- `30b1f1f` Polish Vocabulary with 1:1 SVG icons, monochromatic actions, centered rows, and bordered filters.
- `d0aab23` Fix Discover uniform card widths, contextual copy, dropdown affordances, and covers.
- `89bd73a` Fix Library split-screen breakpoint (`dock_import >= 940`), filter alignment, card stat grid, and `Choose files…` label.
- `0438c00` Add 1:1 production SVG icon engine (`svg_assets::UiIcon`, 49 icons via `resvg` + GPU tinting), dynamic `theme_icon`, and first-run privacy banner.
- `5d64b27` Android vector icons (fix `NO GLYPH` for `✎`/`↻`/`⌄`/`⌃`), Pocket Reader root-`Area`
  accent bottom bar + floating word sheet + compact mobile toolbar, shortcuts panel height.
- `1919197` Fix Vocabulary edit modal title i18n key (`vocab.editWordTitle`).
- `807a6ff` Increase learning-language popup height (`520 px`) and brighten Reader slider rail.
- `8551c1f` Flashcards vector icons, Reader shortcuts panel constraints, single-row Library filter baseline.
- `5fd96d4` Incremental dirty-record live-mirror cache (`LiveMirrorCache`, ~134× faster warm saves).
- `dacddde` AI `/v1/models` auto-discovery and restore hidden built-in books in Settings.
- `d37cf77` Reader, Vocabulary, and Flashcards visual polish.
- `46316c6` 60 bundled starter books + SVG covers, move-book dialog, on-demand mobile Import modal.
- `73e072d` Real SVG flags via `resvg`, clickable 10/13 sidebar language pickers, remove experiment chrome.
- `50d5161` Android JNI bridge (links + PdfRenderer) — earlier handover baseline.
- `331b640`/`3e5e4f1` inline bookmark ribbons; `763a576` Discover bulk-add;
  `f9c3e62` `[IMG:]` rendering + ZIP images; `6e6971d` format markers + DeepL/LM Studio parity;
  `85ad95a` PDF zoom/view modes; `ac1398f` reader pagination; `3f0616a` book editing + tags;
  `276cce9` Anki TSV import + Discover CEFR filter; `8b233a7` Group-C prefs + `aiExplanationsEnabled`;
  `f9f50a1` Graphs chart grid + Flashcards review chart/upcoming; `20b60f0` orphaned pref mapping;
  `2a06aab` Group A/B prefs; `a8bab30` OCR word geometry; `db95492` text-layer overlay pages;
  `deb006a` YouTube scrape-first import; `cb034a4` Library 1024 px fix + macOS CI screenshots;
  `6e3eff1` word-panel customization; `585536f` Graphs AI summary.
