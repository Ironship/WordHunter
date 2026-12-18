# Word Hunter — native experiment (egui/glow)

Experimental, branch-only prototype (`feat/egui-native-oneshot`): the whole
Word Hunter UI rewritten as a single-process native Rust app with
[egui](https://github.com/emilk/egui) (glow renderer) — no WebView, no
TypeScript/JavaScript, no CSS, no HTML. The production Tauri app in
`src-tauri/` + `src/web/` is untouched.

## Why

Measure whether a native UI can beat the WebView shell on cold start, memory
and binary size while keeping Android Pocket viable, and validate the hardest
piece — the reader (clickable highlighted words, JA/ZH wrapping) — in egui.

## Screenshots

The egui UI mirrors the production web UI (see docs/screenshots in repo root for the originals).

Desktop Library — sidebar, book cards, accent Read buttons

![](docs/screenshots/desktop-library.png)

Desktop Reader (JA) — serif body, amber learning underlines, stats bar

![](docs/screenshots/desktop-reader-ja.png)

Pocket drawer overlay (Android emulator)

![](docs/screenshots/pocket-drawer.png)

Pocket Reader (bottom-sheet word panel)

![](docs/screenshots/pocket-reader.png)

Linux (WSL) Library

![](docs/screenshots/linux-library.png)

## Run

```bash
cargo run --release --manifest-path native/Cargo.toml
```

Data lives in a separate experimental store (`state.yaml` in
`%APPDATA%\WordHunterNative\` on Windows, `$XDG_DATA_HOME/wordhunter-native/`
on Linux, `~/Library/Application Support/WordHunterNative/` on macOS; override
with `WORDHUNTER_NATIVE_DATA`). It is **not** compatible with the production
`records/v1` YAML store yet — wiring the native UI to the existing Rust store
modules is the follow-up integration step.

On multi-monitor Windows setups the desktop window opens centered on the
Acer monitor (matched by EDID instance id) by default, so it does not cover
the primary display. Override the match substring with
`WORDHUNTER_NATIVE_MONITOR` (e.g. `SAM` for Samsung) or restore the OS
default placement with `WORDHUNTER_NATIVE_NO_PREFERRED_MONITOR=1`. Without
a matching monitor the OS default placement is kept; other platforms are
unchanged.

## Scope of the oneshot

Implemented: app shell (navigation, 5 themes, EN/PL i18n from the existing
`src/web/i18n` files), library (paste/import .txt/.md, search, delete),
reader (tokenizer ported from `src-tauri/src/tokenizer.rs`, status
highlighting, clickable words, word panel with status/translation/note/
example editing, in-text SRS grading), vocabulary base (search/filter/edit),
flashcards (SM-2 + FSRS ported from `sm2.ts`, reverse cards, keyboard
grading), graphs (stats, status bars, review heatmap, 14-day charts),
settings, translator (dictionary/Google Translate links only).

The seed data includes a German and a Japanese demo text. Japanese/Chinese
glyphs come from a system CJK font loaded at startup as an egui fallback
(`install_cjk_fallbacks` in `src/main.rs`) — egui's bundled fonts have no CJK
coverage, and loading from the system keeps the binary size unchanged. The
reader resolves vocabulary against the *text's* language profile, not the
global learning language.

Not in scope: OCR/PDF import pipeline, EPUB/MOBI/subtitles/YouTube import,
Project Gutenberg catalog (Discover view), offline translator (CTranslate2),
Edge TTS and read-along playback, AI explainer, ZIP transfer packages,
Android packaging (eframe/Android is the intended follow-up; desktop first),
production store compatibility.

## Size/performance notes

Release profile uses `lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`.
`eframe` is built with `default-features = false` + `glow` only (no wgpu).
Compare the resulting binary against the Tauri installer: note that most of
the production installer's ~68 MB is the bundled OCR runtime/models, not the
web UI (~1 MB of JS/CSS), so UI replacement alone cannot shrink the total
dramatically — model diet (per-language downloads, int8 quantization) is a
separate backend project.

## Android

eframe supports Android via `android-activity` (pure Rust, no Kotlin shell),
which fits the "no Kotlin" goal; remaining platform glue would be SAF file
picking and system TTS via JNI.

The crate now builds for `aarch64-linux-android` as a `cdylib`
(`libwordhunter_native.so`) exporting `android_main` (winit's
`android-native-activity` backend, i.e. a plain `NativeActivity` — no extra
`.so` packaging). On Android the app sets `WORDHUNTER_NATIVE_DATA` from
`AndroidApp::internal_data_path()` before constructing the app, so
`state.yaml` lands in the app-private internal data directory. File import
via `rfd` is desktop-only and shows a status message on Android. The desktop
binary (`src/main.rs`) and the Android library (`src/lib.rs: android_main`)
share all application code; `eframe` is used with
`create_native` + `EventLoop::run_app` on Android and `run_native` on desktop.

### Prerequisites

- Rust: `rustup target add aarch64-linux-android`
- Android SDK with NDK 27 (e.g. `%LOCALAPPDATA%\Android\Sdk\ndk\27.0.12077973`)
- JDK 17 (only needed for APK packaging with `cargo-apk`)

### Build the .so

```powershell
# from the repo root; -Debug builds the debug profile instead of release
.\native\scripts\build-android.ps1
.\native\scripts\build-android.ps1 -Debug
```

The script sets `ANDROID_SDK_ROOT`, `ANDROID_NDK_HOME`,
`CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER` (NDK
`aarch64-linux-android24-clang.cmd`) plus `CC_`/`CXX_`/`AR_` for the target
(needed by cc-based build scripts such as `ring`, pulled in via
`ureq`/rustls), then runs `cargo build --target aarch64-linux-android --release`.
Output: `native/target/aarch64-linux-android/release/libwordhunter_native.so`.

Without the script, the equivalent manual check is:

```powershell
cargo check --target aarch64-linux-android --manifest-path native/Cargo.toml
```

### APK

Packaging via `cargo-apk` (metadata in `[package.metadata.android]` in
`Cargo.toml`: package `com.wordhunter.native`, minSdk 24 / targetSdk 35,
`NativeActivity` is cargo-apk's default activity, `lib_name` =
`wordhunter_native`):

```powershell
cargo install cargo-apk
$env:ANDROID_SDK_ROOT = "C:\Users\Oleg\AppData\Local\Android\Sdk"
$env:ANDROID_NDK_HOME = "$env:ANDROID_SDK_ROOT\ndk\27.0.12077973"
# Release signing (any throwaway/self-signed keystore works for local builds;
# use a real upload key for distribution):
$env:CARGO_APK_RELEASE_KEYSTORE = "<path-to-keystore>"
$env:CARGO_APK_RELEASE_KEYSTORE_PASSWORD = "<password>"
cargo apk build --release --lib --target aarch64-linux-android --manifest-path native/Cargo.toml
```

Output: `native/target/release/apk/wordhunter-native.apk` (verified with
`apksigner verify`: v2/v3, 1 signer locally; `aapt2 dump badging` shows
launchable `android.app.NativeActivity`, `native-code: 'arm64-v8a'`).
Notes from actually running it:

- `--lib` is required: with both a bin and a lib target cargo-apk 0.10
  otherwise resolves the package artifact to the bin and panics
  (`Bin is not compatible with Cdylib`) after signing.
- Without `CARGO_APK_RELEASE_KEYSTORE(_PASSWORD)` or a
  `[package.metadata.android.signing.release]` table, `--release` fails with
  `Configure a release keystore ...`. No keystore is committed to the repo;
  a debug build (`cargo apk build --lib ...`, no `--release`) signs with the
  auto-generated debug keystore instead.
- cargo-apk 0.10 / ndk-build 0.10 filters installed SDK platforms to the
  NDK's supported range (≤ 35 for NDK 27). If only `platforms/android-36`
  is installed it fails with `Android SDK has no platforms installed.` —
  install `platforms;android-35` with `sdkmanager` in that case.

Desktop builds are unaffected:
`cargo run --release --manifest-path native/Cargo.toml` still works as before.

### Android runtime test (2026-12-17)

First on-device (emulator) run of the APK, on a Windows x86_64 host
(JDK 17, SDK with NDK 27 / build-tools 35). No physical device was attached
and no emulator/system image was installed, so the `emulator` package and
`system-images;android-35;google_apis;x86_64` were installed with
`sdkmanager` and AVD `wh_test_x86` (Pixel 6 profile, 1080x2400 @ 420 dpi,
API 35) was created and booted headless (`-gpu swiftshader_indirect`,
WHPX acceleration usable, `sys.boot_completed=1`). The
`arm64-v8a` system image was tried first and FATALs on this host
(`Avd's CPU Architecture 'arm64' is not supported by the QEMU2 emulator on
x86_64 host`), so the x86_64 google_apis image is required here; the
arm64-only APK installed and ran on it via `libndk_translation`
(`ro.dalvik.vm.native.bridge=libndk_translation.so`,
`ro.product.cpu.abilist=x86_64,arm64-v8a`).

The APK was rebuilt from the working tree
(`cargo apk build --release --lib --target aarch64-linux-android`, env per
`scripts/build-android.ps1`, throwaway keystore generated in `%TEMP%` via
`keytool` + `CARGO_APK_RELEASE_KEYSTORE(_PASSWORD)`): 3,662,191 bytes,
`aapt2` shows `com.wordhunter.native`, launchable
`android.app.NativeActivity`, `native-code: 'arm64-v8a'`.
`adb install -r` succeeded and
`adb shell am start -n com.wordhunter.native/android.app.NativeActivity`
launched it; the process stayed alive through all taps and logcat showed
no `panic`/`FATAL`/`AndroidRuntime` entries.

Screenshots were captured to `%TEMP%\wh-android-{1..5}.png` (kept out of the
repo): (1) Library Pocket UI renders — hamburger, "CATALOGUE / Library",
stats, search, `Import books / texts`, both seed cards; German
"Ein schöner Morgen (Demo)" is correct including `ö`, but the Japanese
title shows tofu boxes and the top-right due-count icon is also tofu.
(2) Tapping the hamburger opens the drawer (Library…Help, language/theme);
the drawer stays open after a nav tap and the main content behind it is
squeezed/clipped at the right edge. (3) Reader opens for the JA seed with
the bottom "Word" panel; its toolbar clips at the right edge ("Word pa…",
text-size slider thumb cut off) and the JA body is entirely tofu.
(4) Tapping a word highlights it and populates the word panel (status
New/Learning/Known/Ignored, Translation/Note/Example fields, Save, Open
dictionary, Context, SRS Again/Hard/Good/Easy grading) — fully functional,
but every JA glyph (title, body, headword, context) is tofu. The device
does ship `/system/fonts/NotoSansCJK-Regular.ttc`, so the desktop-oriented
`install_cjk_fallbacks` font paths simply miss it on Android.
`dumpsys meminfo` (x86_64 translation inflates RSS; not representative of
arm64 hardware): after launch TOTAL PSS 77,546 KB / RSS 175,980 KB; after
Reader + word tap PSS 91,388 KB / RSS 193,132 KB. Minor cosmetics: the
library meta line wraps ("114 chars" under the progress bar). The test
emulator was stopped afterwards (`adb emu kill`); the installed emulator,
system images and AVDs remain in the SDK/`~/.android`.

## Feature status vs production

Current state of the native build on this branch, verified against the code
(`src/app.rs` `View` enum, `src/views/*.rs`, `src/store.rs`,
`src/import_formats.rs`, `src/tts.rs`, `src/srs.rs`, `Cargo.toml`). Where
features below have landed since the oneshot, this table supersedes the
"Not in scope" paragraph in "Scope of the oneshot" above (kept for history)
and the "not compatible yet" store note in "Run" above: the default native
store is still a separate `state.yaml`, but production data can be imported
and production-format ZIPs can be exchanged (see Export / Settings rows).

| Feature | Native status | Notes |
| --- | --- | --- |
| Library — paste, .txt/.md import | Implemented | Paste-to-add form, file import via `rfd`, search and delete (`views/library.rs`). |
| Library — EPUB import | Implemented | `import_formats::epub_text` (ZIP/OPF/spine via the `zip` crate) with production-rule cover extraction (OPF meta/manifest cover-image → data URL, 1.5 MB cap; MOBI via Calibre-converted EPUB likewise) and first-supercreator author extraction. Covers also come from Gutenberg (`image/jpeg`) and Wikipedia/Wikinews thumbnails in Discover, and round-trip in production ZIPs (`coverDataUrl`/`coverUrl`). |
| Library — PDF text layer | Implemented | Per-page embedded text via `pdf-extract` (`pdf_text`, pages joined with form feeds); no text layer gives a dedicated error before OCR fallback. The desktop reader shows the source PDF page image (rendered via `pdftoppm`) above the text for PDF-imported books, with prev/next page buttons. |
| Library — scanned PDF / image OCR | Desktop-only | JPG/PNG/WebP images and scanned PDFs: prefers system `tesseract` + `pdftoppm`, otherwise falls back to a found production PaddleOCR runner binary (`wordhunter-paddleocr`, env `WORDHUNTER_PADDLEOCR_RUNNER` or next to the exe / in `src-tauri/ocr-runtime/bin/`). Android stubs return a desktop-only error. Word boxes are captured per page (Paddle JSON `words`/`lines` or tesseract TSV), stored on the book (`pdfOcrPages` + `pdfOcrEngine`, mapped both ways in production ZIPs/records), and painted as clickable overlays on the reader's page image; OCR corrections reconcile the boxes to the corrected text (LCS-anchored merge/split, production `reconcilePdfPageWords`). Overlay pages are also generated on direct import from the PDF's own text layer when page-aligned boxes are produced (pdf-extract glyph boxes via a ported `OutputDev`, production `extract_overlay_pages` semantics, `boundsVersion` `text-glyph-v2`, engine `pdf-text-layer+pdftoppm`). |
| Library — MOBI/AZW/AZW3 | Desktop-only | Via Calibre `ebook-convert` (`WORDHUNTER_EBOOK_CONVERT` or on PATH) converted to EPUB, then the EPUB extractor. Android stub returns a desktop-only error. |
| Library — subtitles SRT/VTT | Implemented | `import_formats::subtitle_text`. Reachable through the file dialog, which is desktop-only on Android (see Android Pocket row). |
| Library — YouTube captions | Desktop-only | Two-stage on worker threads (UI stays responsive), production order: scrape the watch page first (`ytInitialPlayerResponse` caption tracks with direct timedtext URLs; 8 MB cap, consent cookies), falling back to `yt-dlp -J` (60 s budget; manual tracks first, then automatic, deduped like production) when the page lists no captions. Pick one track in a dialog (a lone track downloads directly); scraped tracks download directly (`fmt=vtt`, 5 MB cap, XML timedtext handled), yt-dlp tracks via `--sub-langs <code>` + `--write-subs`/`--write-auto-subs` under the production 110 s budget, with yt-dlp as the direct-download fallback. The created book takes title/author/thumbnail from the listing source. `WORDHUNTER_YOUTUBE_WATCH_BASE` overrides the watch URL prefix (local mirrors/fixtures). Android stub returns a desktop-only error. |
| Library — WoW addon import | Implemented (desktop file dialog) | `.lua` SavedVariables export (`WordHunterWoWExport = "WHWn|…"`, V1–V3) parsed in `import_formats::wow_addon_entries` and merged into the `de` profile with production's resolve/merge rules (status/timestamp clocks, quest sentence as example); 8 MiB cap, strict validation aborts the whole import. After import, missing translations of changed/new entries are auto-translated in the background via the configured provider (capped at 50 entries; production translates uncapped). |
| Library — Gutenberg Discover | Implemented | `View::Discover`: Gutendex search by query + current learning language, production sort values (`popular`/`ascending`/`descending` pass through, `year-asc`/`year-desc` reorder client-side by author birth year), append-style Load more pagination, download plain text and add to the library (8 MB cap). |
| Library — Wikipedia/Wikinews Discover | Implemented | MediaWiki sources in the same Discover view (toggle next to Gutenberg): production `mediawiki.ts` search/article-text requests ported verbatim, production `mw-{profile}-{source}-{apiLang}-{pageId}` book ids, dedup against the library, article plain text added as a book. Sort select follows production (disabled for Wikipedia, enabled for Wikinews via the ported gsrsort branches); Load more appends deduped pages. |
| Reader — highlighting by status | Implemented | Learning words amber-underlined; New words red-underlined when the `highlight_new` preference is on; Known plain; Ignored dimmed; known/ignored can be dimmed instead of hidden; selected word gets accent background/underline (`views/reader.rs`). |
| Reader — word panel | Implemented | Clickable words open the panel with status, translation/note/example editing and dictionary/context actions. Which sections/actions appear (and in which order) is configurable in Settings → Reader layout (production `selectedWordPanelItems`, mapped both ways in production ZIPs/records; hidden actions keep their keyboard shortcuts, `i` toasts `toast.wordPanelItemHidden` when the image item is off). The panel sits in a right-hand column on desktop and as a bottom sheet on Pocket widths. |
| Reader — in-text grading | Implemented | Due words show Again/Hard/Good/Easy grade buttons (labelled 1/3/4/5) in the panel; in-text review mode masks the translation behind the production prompt + Show answer (Enter) reveal, then grades 1–5 with the production legend and a "Review recorded." state (keyboard Enter/1–5 mirrored; the completed-guesses prompt limit is persisted). |
| Reader — bookmarks | Implemented | Per-text `BookmarkItem`s (offset + label + production color palette) in `Prefs.reader_bookmarks`; `B` toggles at the selected word, toolbar Bookmarks menu with color cycling, label editing, jump and delete (`views/reader.rs`, `model.rs`). |
| Reader — find in text | Implemented | Find bar (F3 / Ctrl+F / toolbar Find) with match counter, Enter/Shift+Enter and prev/next stepping, match highlighting and current-match indication (`views/reader.rs`). |
| Reader — TTS read-along | Desktop-only | Microsoft Edge TTS (`edge-tts-rust`) + `rodio` playback, both under `cfg(not(target_os = "android"))`; Android stubs error. Read-along highlight advances across sentences on a synthesis worker thread. Current `tts.rs` explicitly forces MP3 output (`DEFAULT_OUTPUT_FORMAT_MP3`) after the WebM/Opus failure recorded in "Live probes" below. |
| Vocabulary / Word Base | Implemented | Searchable, status-filterable word list with editor (translation/note/example, SRS fields); at most 500 rows rendered at once, the rest behind a refine-search hint (`views/vocab.rs`). |
| Flashcards SRS | Implemented | SM-2 and FSRS-style scheduler ported in `src/srs.rs` (`calculateSM2`/`calculateFSRS` ports, algorithm selectable in Settings); due queue, reverse cards and keyboard grading in `views/flashcards.rs`; word images via the shared 3-thumbnail Wikipedia picker (Add image, displayed on the card) and an Explain-with-AI button/Ctrl+E (production prompt) whose streamed result is persisted into the word's note (append/replace dialog when the note is non-empty, deduped on repeats). |
| Graphs | Implemented | Stat cards with dividers, review heatmap with 5-step legend, CEFR chart inside the same card, Recent/All range dropdown, production-style data-table toggle, and an AI summary button (production stats prompt over the configured OpenAI-compatible endpoint with streamed partials via the shared SSE worker; disabled until an endpoint is set) (`views/graphs.rs`). |
| Translator | Implemented (external providers) | Typed text is translated in-app via the configured provider (Google unofficial endpoint, DeepL API key, or local LM Studio/OpenAI-compatible endpoint — `translate_text` in `views/reader.rs`, used by `views/translator.rs`); dictionary/Google Translate browser links remain as secondary actions. No offline dictionary. |
| Export — native ZIP | Implemented | Native-only transfer ZIP: one `state.yaml` holding the whole native `AppData`, plus `manifest.json`. Labelled in the view as not the production format. Desktop-only file dialogs. |
| Export — words YAML | Implemented | Current profile's vocabulary exported as a YAML file. Desktop-only file dialog. |
| Export — Anki TSV | Implemented | Production TSV format (header directives, word/translation/context/article columns), learning words only (production default); the article column comes from `entry.article`. Desktop-only file dialog. |
| Export — production-format ZIP | Implemented (import and export) | Import: production transfer ZIP (`manifest.yaml` + per-record YAML) or zipped `records/v1` tree, replacing all native data after confirm; book images in the package are not imported. Export: `store::export_production_zip` is implemented in `store.rs` behind the `sha2` dep (already in `Cargo.toml`) — `manifest.yaml`, `words/<sha256(key)>.yaml`, `records/<sha256(key)>.yaml`, `books/<id>/book.yaml`, no book images. Both directions use desktop file dialogs. |
| Settings | Implemented | 5 themes (`familiar`, `alt`, `classic-light`, `classic-dark`, `pixel`); UI locales: all 10 production JSON files are embedded (`app.rs` `include_str!`) with per-key English fallback; production-data import reads the Tauri app's `records/v1` directory read-only and overwrites native `state.yaml` after confirm (`views/settings.rs`). Production ships 10 locale JSON files in `src/web/i18n/`. |
| AI explain | Implemented (configurable endpoint) | Settings holds an OpenAI-compatible endpoint, model and API key (`prefs.ai_endpoint`/`ai_model`/`ai_api_key`; empty endpoint disables). The reader word panel's and the flashcard's "Explain with AI" buttons (Ctrl+E in both views) POST the production system/user prompt (temperature 0.2, max_tokens 1500) with a Bearer key when set; finished explanations persist into the word's note (silent append into an empty note, Append/Replace/Cancel dialog otherwise, deduped repeats — production `ai-note-append.ts`). Verified end-to-end against a local mock server through the in-app buttons. |
| Update checker | Implemented | GitHub latest-release check with production semver comparison and dialog (Later / Skip this version / Don't remind me again / See what's new); startup check gated by `privacyChoiceMade` + `disableUpdateCheck`, manual check in Settings. The native crate version (`1.2.0-rc.1`) tracks the production version in `src-tauri/tauri.conf.json`, so the comparison baseline matches production. |
| Status sounds | Implemented (desktop) | Production status/grade motifs synthesized in `tts.rs` (sine/triangle WAV, one-shot rodio sink on a thread), gated by `statusSoundsEnabled` (default on, mapped both ways in production ZIP prefs); no-op stubs on Android. The production `statusSoundVolume` pref is ported (0–1, 5% steps in Settings with preview on change, applied live in `tts.rs`, mapped both ways in production ZIP prefs). |
| Pocket first-run onboarding | Implemented (Android only) | Language picker dialog on first launch (app locale + learning-language profile), mirroring production `languageOnboardingDone`; persisted in prefs and mapped both ways in production ZIP prefs (`app.rs` `show_onboarding_window`). Desktop never shows it. |
| Android Pocket | Implemented | Compact layout under 700px width: hamburger drawer navigation in the header (no bottom tab bar, mirroring production Pocket), app-private internal data dir, `cargo-apk` APK (see Build / Android above). Desktop-only on Android: file dialogs and therefore file import (including OCR, MOBI/AZW, YouTube captions reached from Library), export/save dialogs (native ZIP, words YAML, Anki TSV, production ZIP import/export from the Export view), TTS. |
| Accounts / cloud | None (local-first in both) | No account, login or cloud-sync feature in the native code (grep finds only std sync primitives and `*.sync-conflict-*` filename skipping when reading production records). Native data is the local `state.yaml` store; production data stays in its local `records/v1` store and only crosses over via the explicit imports/exports above. |

## Build

Desktop (Windows/Linux/macOS, see platform notes below):

```bash
cargo run --release --manifest-path native/Cargo.toml
cargo build --release --manifest-path native/Cargo.toml
# explicit binary (the [[bin]] target in Cargo.toml):
cargo run --release --manifest-path native/Cargo.toml --bin wordhunter-native
cargo build --release --manifest-path native/Cargo.toml --bin wordhunter-native
```

Android: prerequisites and the `.so` build are in the "Android" section
above (`rustup target add aarch64-linux-android`, Android SDK with NDK 27,
JDK 17 for `cargo-apk`). The `.so` is built with
`.\native\scripts\build-android.ps1` from the repo root (`-Debug` for the
debug profile); the script sets `ANDROID_SDK_ROOT`, `ANDROID_NDK_HOME`,
`CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER` and `CC_`/`CXX_`/`AR_` for
`aarch64-linux-android`, then runs `cargo build --target
aarch64-linux-android --release`. The APK is packaged with (env vars per
"Android" → "APK" above, including the release keystore):

```powershell
cargo apk build --release --lib --target aarch64-linux-android --manifest-path native/Cargo.toml
```

Linux (WSL-verified): the desktop dependencies pull in `rfd` with its
`gtk3` feature (`Cargo.toml`, non-Android targets). On Debian/Ubuntu-style
systems install the native build/input/audio libraries first:

```bash
sudo apt-get install build-essential pkg-config libgtk-3-dev \
  libxkbcommon-dev libwayland-dev libasound2-dev
cargo build --release --manifest-path native/Cargo.toml
```

Recorded WSL test (Debian 13): the release binary is ~16 MB. OCR/YouTube/
Calibre imports additionally need their external tools (see the table
above); they are not part of the binary.

macOS: CI-verified build + display screenshot smoke. The
`native-macos-check.yml` workflow (manual dispatch) runs `cargo check`
+ release build for `aarch64-apple-darwin` on a `macos-15` runner,
asserts the binary stays alive after launch, and captures real
framebuffer screenshots (`screencapture`) of the Library, Reader and
Settings views (the latter two via `WORDHUNTER_NATIVE_INITIAL_VIEW`
relaunches), verifies they are non-trivial PNGs, and uploads them as
the `macos-gui-screenshots` artifact; it passed on the current code
(2026-12-18). Manual clicking on a physical Mac is still unrecorded.

## Known limitations

Consolidated from the sections above (the "Live probes" subsection under
"Verification" below is unchanged):

- Default storage is still the separate experimental native `state.yaml`
  store, not the production `records/v1` store. An opt-in live mode
  (`WORDHUNTER_NATIVE_RECORDS_DIR`) loads authoritatively from a production
  records tree when it contains records and mirrors every save back to it
  in the production live layout (flat `{profiles,vocab,texts,prefs,books}/
  <sha256(key)>.yaml`, tombstones for deletions; `state.yaml` is still
  written first as fallback). Mirror saves regenerate payloads, so
  production-only fields are dropped — point it at a copy if the real
  production dir must stay pristine. Production data crosses
  only through the explicit directory import (Settings), production ZIP
  import/export, and the opt-in live records mirror described above; the native ZIP and words-YAML formats
  are native-only/current-profile-only respectively, and production ZIP
  transfer carries word image URLs, articles and book cover URLs/data
  URLs but no other image assets themselves. Anki TSV exports learning
  words by default (the exported statuses are configurable in
  Settings), with the article column filled from `entry.article` when set.
- The "Scope of the oneshot" section above predates the current tree: its
  "Not in scope" list (OCR/PDF, EPUB/MOBI/subtitles/YouTube, Gutenberg,
  Edge TTS/read-along, AI explainer, ZIP transfer, Android packaging) has
  since landed per the feature table — read that paragraph as history.
- Reader gaps: word images exist (`image_url`, shown in the reader
  panel and on flashcards; picked from a 3-thumbnail Wikipedia picker —
  `i` key in the reader, Add image on flashcards — or entered as a URL,
  removable via the card × or the vocab editor). PDF page text can be
  corrected per page and per sentence from the reader (sentence button
  in the PDF page header with a word selected, or double-clicking a PDF
  word; production's fallback sentence-boundary scan ported), but
  word-geometry reconciliation for corrected OCR words is ported
  (boxes are captured at import when the tool provides them — OCR or
  pdf-extract text-layer glyph boxes — painted as clickable overlays, and LCS-reconciled to
  the corrected page text on correction saves). The
  production in-panel show-answer flow is mirrored (masked prompt with
  Show answer/Enter reveal, read-only revealed translation, numeric 1–5
  grades with legend, "Review recorded." state, and the
  `inTextReviewCompletedGuesses` prompt limit persisted and mapped both
  ways in production ZIPs); the `inTextReview` toggle is a persisted
  pref (reader toolbar checkbox, `r` key, Settings), likewise mapped
  both ways. The word panel's sections/actions are configurable in
  Settings (`selectedWordPanelItems`, mapped both ways), and opening a
  word without an AI explanation can auto-fetch one
  (`aiExplanationAutoTrigger`, default off, mapped both ways).
  Smart suggestions (German article / separable verbs) are ported, and
  accepting an article suggestion now stores it.
- External-tool features are desktop-only and not bundled with the native
  binary: OCR needs system `tesseract` + `pdftoppm` or a found
  `wordhunter-paddleocr` runner, MOBI/AZW needs Calibre `ebook-convert`,
  YouTube captions scrape the watch page first (direct timedtext
  download) and fall back to external `yt-dlp` on worker threads under
  the production budgets, so the UI stays responsive.
  On Android these, the `rfd` file dialogs (hence Library file import and
  Export save/open dialogs) and TTS return desktop-only errors/stubs.
  Import simplifications vs production: YouTube timedtext XML
  responses are parsed with a lightweight tag scan (no full XML
  parser), Discover downloads capped at 8 MB.
- TTS needs network access to the Edge TTS service and is desktop-only.
  "Live probes" below recorded rodio failing on the WebM/Opus audio that
  `edge-tts-rust` 0.1.7 then defaulted to; current `tts.rs` forces MP3
  output, which the probe verified decodes, and in-app word speech and
  read-along playback were re-checked end-to-end on desktop (play/stop
  state, advancing highlight, no errors).
- The vocabulary list renders at most 500 rows and hides the rest behind
  a refine-search hint.
- Translator relies on external providers (Google/DeepL/LM Studio over the
  network; no offline/internal dictionary). AI explain sends the word
  and its context to whatever OpenAI-compatible endpoint is configured in
  Settings; with no endpoint configured it is disabled.
- Localization: all 10 production locales are embedded, with per-key
  English fallback (production falls back per-locale instead). CJK glyphs rely on a
  system font fallback (on Android, `/system/fonts/NotoSansCJK-Regular.ttc`
  is registered; Japanese titles/body render in current emulator tests).
- macOS has CI build + display screenshot verification (Library /
  Reader / Settings frames captured on the `macos-15` runner; see
  Build) but no recorded interactive session on a physical Mac.
  There is no account or cloud sync in the native app; it is
  local-first like production.

## Verification

### Live probes (2026-12-17)

Temporary probe binaries (created under `native/src/bin/`, run, then
deleted; mock server and fixtures lived in `%TEMP%`) verified the TTS
synthesis path and the reader AI-explain HTTP contract against the
working tree on branch `feat/egui-native-oneshot`:

- **TTS synthesis works, but returns WebM/Opus, not MP3 — rodio
  playback fails as-is.** `wordhunter_native::tts::synthesize` over the
  network: de "Hallo Welt, dies ist ein Test." → 18,210 bytes, ja
  "これはテストです。" → 12,480 bytes. Both start with the EBML/`webm`
  magic and `ffprobe` reads them as Matroska/WebM, Opus 48 kHz mono,
  ~52 kbit/s (2.80 s / 1.90 s), encoder `edge-tts-rust` — valid speech
  audio, but not MP3. `rodio::Decoder::new` (rodio 0.20.1) rejects all
  of them with `end of stream`, so `TtsPlayer::play` (same decoder)
  would surface `Could not decode TTS audio: end of stream` instead of
  playing. Root cause: `Cargo.lock` resolves `edge-tts-rust` 0.1.7 for
  the `0.1.3` requirement, and 0.1.7 changed `SpeakOptions`' default
  `output_format` to `webm-24khz-16bit-mono-opus`; `native/src/tts.rs`
  (like production, whose WebView can play WebM/Opus) uses
  `..SpeakOptions::default()` without setting a format. Verified fix
  direction in-probe: a direct edge-tts call with
  `DEFAULT_OUTPUT_FORMAT_MP3` (`audio-24khz-48kbitrate-mono-mp3`),
  voice `de-DE-ConradNeural` → 17,136-byte MP3 (`ff f3` frame sync,
  LAME tag; ffprobe 2.86 s, 48 kbit/s, 24 kHz mono) that rodio decodes
  successfully (`total_duration()` returns `None` for this stream, so
  `play()`'s byte-length estimate, 17136/6000 ≈ 2.86 s, applies).
- **Unknown-language fallback synthesizes**: lang `xx`, text "hello" →
  11,977 bytes (same WebM/Opus; ffprobe 1.82 s), i.e. the
  `en-US-AriaNeural` fallback voice is reached fine (format issue
  above aside).
- **AI-explain wire contract verified against a local mock** (Python
  `http.server` in `%TEMP%` on `127.0.0.1`, responding to
  `POST /v1/chat/completions` with
  `{"choices":[{"message":{"role":"assistant","content":"MOCK-EXPLANATION: cat means 猫"}}]}`):
  a probe replicating the reader's exact request construction
  (ureq agent, 20 s timeout, `Content-Type: application/json`,
  `Authorization: Bearer testkey`, `serde_json` body) — the mock
  received the Bearer header and
  `{"model":"gpt-4o-mini","messages":[{"role":"user","content":…}]}`,
  and the probe parsed `choices[0].message.content` →
  `MOCK-EXPLANATION: cat means 猫`. This validates the wire
  format/parse; the in-app button click-through is separate.

### Live probes II (2026-12-17)

Second round on branch `feat/egui-native-oneshot`: live OCR/Calibre tool
probes plus a production-ZIP schema audit of
`store::export_production_zip` against the production expectations in
`src-tauri/src/store/transfer.rs`, `record_files/model.rs` and
`record_files/io.rs`. Temporary probe bins (`native/src/bin/ocr_probe2.rs`,
`native/src/bin/zip_audit_probe.rs`; the latter needed a temporary
`pub mod model/store` shim in `lib.rs`, reverted afterwards) were run and
deleted, as was the TEMP audit dir; the only permanent change from this
round is this subsection. The pre-existing fixture dir
`%TEMP%\wordhunter-import-probe\` (hello.png, scan.pdf, probe.epub) was
reused as-is.

- **Tool installs via winget (`--scope user`).** `winget search tesseract`
  confirmed `UB-Mannheim.TesseractOCR` 5.4.0.20240606 (and
  `tesseract-ocr.tesseract` 5.5.3); both installs failed verbatim with
  `Es wurde kein anwendbarer Installer gefunden. Weitere Informationen
  finden Sie in den Protokollen.` (exit `-1978335216`) — the Nullsoft
  installers are machine-scoped, so the user-scope filter leaves no
  applicable installer (stopped there per probe scope; not re-tried with
  elevation). Poppler **installed**: `oschwartz10612.Poppler` 26.09.0-0
  (exit 0, alias `pdftoppm` added, user PATH updated; this harness's
  already-running shells did not pick the new PATH up, so the probe used
  the direct binary path
  `%LOCALAPPDATA%\Microsoft\WinGet\Packages\oschwartz10612.Poppler_...\poppler-26.09.0\Library\bin\pdftoppm.exe`,
  `pdftoppm version 26.09.0`). Calibre (`calibre.calibre` 9.20.0) failed
  with the same verbatim no-applicable-installer error (exit
  `-1978335216`). After the attempts, `where.exe` found none of
  `tesseract`/`pdftoppm`/`ebook-convert` in the inherited PATH, and
  `C:\Program Files\Tesseract-OCR\tesseract.exe`,
  `%LOCALAPPDATA%\Programs\Calibre2\ebook-convert.exe` and
  `C:\Program Files\Calibre2\ebook-convert.exe` do not exist;
  `winget list` confirms only Poppler is installed.
- **OCR probe (temporary `ocr_probe2` bin calling
  `import_formats::{image_ocr_text, pdf_ocr_text, mobi_text}`).** With
  `WORDHUNTER_PDFTOPPM` set to the found pdftoppm and no tesseract on
  PATH / `WORDHUNTER_TESSERACT` unset: `image_ocr_text(hello.png)` →
  `OK: "Hello OCR world 123"` and `pdf_ocr_text(scan.pdf)` →
  `OK: "Hello OCR world 123"` — both exact expected strings, but via the
  **PaddleOCR runner fallback** branch, not tesseract: in
  `import_formats.rs` the image path gates on `tesseract_available()`
  (`tesseract --version`) and the PDF path on
  `tesseract_available() && pdftoppm_available()`, so with tesseract
  absent both fall through to the found
  `src-tauri/ocr-runtime/bin/wordhunter-paddleocr.exe` runner (the
  pdftoppm half of the PDF gate is satisfied, the tesseract half is not).
  The newly installed pdftoppm itself works standalone on `scan.pdf`
  (exit 0, rendered a 150,054-byte page PNG at 200 dpi), so the
  tesseract+pdftoppm PDF branch is expected to work once a user-scoped
  tesseract exists — that branch itself was **not** exercised here.
  `mobi_text` on the EPUB fixture returned the gate error verbatim:
  `MOBI/AZW import requires Calibre (ebook-convert) — install Calibre or
  set WORDHUNTER_EBOOK_CONVERT to its ebook-convert binary.` The
  EPUB→MOBI→`mobi_text` conversion probe was **not run** because the
  Calibre install failed.
- **Production-ZIP schema audit (temporary `zip_audit_probe` bin +
  TEMP Python script).** `export_production_zip(&path, &seed_data())`
  succeeded: 23 entries, 10,792 bytes (1 manifest + 8 `words/` + 12
  `records/` (3 profile + 9 pref) + 2 `books/<id>/book.yaml` for the
  seed's 2 texts, `de`/`ja` vocab 4+4, `en` 0). Note the probe brief's
  assumed signature `export_production_zip(seed_data())` differs from
  the actual `(zip_path, &AppData)`, and `store`/`model` are private
  modules (hence the temporary shim above). Audit result: **0
  discrepancies**, conformance per item — `manifest.yaml` is exactly
  `{format:"wordhunter-transfer" (str), schemaVersion:1 (int),
  appVersion:"0.1.0" (str, the native crate version; production import
  validates only format+schemaVersion), exportedAt:"<digit string>"
  (str), scope:"all" (str)}`; every envelope (incl. those inside
  `book.yaml` wrappers) has exactly the production `record_value` keys
  `{format:1 int, schemaVersion:2 int, key, kind (== infer_kind(key)),
  updatedAt:"<digit string>", deletedAt:null, deviceId:"wordhunter-native",
  causal:{"wordhunter-native":<int millis>}, data}`; every
  `words/<stem>.yaml` / `records/<stem>.yaml` stem recomputes (Python
  `hashlib.sha256`) to the 64-hex SHA-256 of its envelope `key`; each
  `books/<id>/book.yaml` is exactly
  `{schemaVersion:1, bookId:<dir id>, records:[<text envelope with
  data.id==bookId>]}`; no unexpected or duplicate zip entries, and no
  device-secret (`…apikey`) pref exported. Vocab payloads vs the
  canonical field union in production `record_files/merge.rs`
  (status/schedule bundles + word/article/note/imageUrl/translation*/
  examples/addedAt/updatedAt): the union of native seed keys is a strict
  **subset** — present: addedAt, difficulty, efactor, examples, interval,
  lastReviewedAt, learningStartedAt, nextDate, note, repetition,
  srsAlgorithm, stability, status, translation, updatedAt, word; missing
  (native model has no such fields; production treats them as absent):
  article, imageUrl, knownAt, statusUpdatedAt, translationAutoRejected,
  translationLanguage, translationSource. Native-only extras on the seed
  export: none (`context`/`sourceTitle` are emitted by the exporter only
  when non-empty, and are empty in the seed). Profile payloads
  (`{name, preferences:{dictionaryUrl}, reviewsByDay:{day:int}}`) and the
  9 pref payloads (theme/locale/learningLanguage/readerFontSize/
  srsAlgorithm/autoAddLearningOnly/hideKnownIgnored/highlightNewTokens/
  dictionaryUrl, raw values) match the shapes `import_production` maps
  back.

### Live probes III (conda OCR/MOBI) (2026-12-17)

Third round on branch `feat/egui-native-oneshot`: re-probe of the tesseract
and MOBI branches left unexercised by "Live probes II", using user-space
installs only (no elevation, nothing machine-scoped). Temporary probe bin
`native/src/bin/ocr_probe3.rs` (calling
`import_formats::{image_ocr_text, pdf_ocr_text, mobi_text}`) was run and
deleted (`src/bin/` removed); the only permanent change from this round is
this subsection. Fixtures were reused from
`%TEMP%\wordhunter-import-probe\` (hello.png, hello.jpg, scan.pdf,
probe.epub); probe.mobi was created this round (see MOBI bullet).

- **micromamba bootstrap.** `https://micro.mamba.pm/api/micromamba/win-64/latest`
  → `%TEMP%\micromamba.tar.bz2` (4,696,444 bytes), expanded with Windows
  bsdtar; the binary is at `%TEMP%\micromamba\Library\bin\micromamba.exe`
  (`micromamba 2.10.0`), not the tarball-root path.
- **tesseract + poppler via conda-forge: installed.** `micromamba create -y
  -p %TEMP%\wh-conda -c conda-forge tesseract poppler` (exit 0, 54 packages,
  236 MB download): `tesseract 5.5.5` (`tesseract --version`:
  `tesseract 5.5.5`, leptonica 1.87.0) and `poppler 26.12.0`
  (`pdftoppm -v` → `pdftoppm version 26.12.0`), both in
  `%TEMP%\wh-conda\Library\bin\`. Gotcha: tesseract run directly from that
  dir fails with `Error opening data file ./eng.traineddata … Please make
  sure the TESSDATA_PREFIX environment variable is set` (exit 1) — the 125
  traineddata files live in `%TEMP%\wh-conda\share\tessdata\`, and only a
  `micromamba run`-activated shell sets `TESSDATA_PREFIX` itself. The probe
  therefore exported `TESSDATA_PREFIX=%TEMP%\wh-conda\share\tessdata` in its
  shell (child processes inherit it); with it, direct
  `tesseract hello.png stdout --psm 6` → `Hello OCR world 123`, exit 0.
  pdftoppm needed no such help (rendered scan.pdf at 200 dpi standalone).
- **calibre via conda-forge: not available for win-64.** Adding it to the
  same env failed verbatim: `error libmamba Could not solve for environment
  specs — The following package could not be installed └─ calibre =* *
  does not exist (perhaps a typo or a missing channel).` (exit 1,
  `critical libmamba Could not solve for environment specs`);
  `micromamba search -c conda-forge calibre` → `No entries matching
  "calibre" found`. So conda-forge win-64 ships no calibre package at all.
  Fallback used (user-space, no installer): the official portable build —
  `calibre-portable-installer-9.20.0.exe` (GitHub release v9.20.0 asset,
  264,527,112 bytes) carries its payload as a LZIP tar in an `.rsrc` EXTRA
  resource (7-Zip lists it only as PE sections and its embedded-LZIP build
  refuses it); extracting that resource and running bsdtar on it
  (`tar -xf payload.lz`, libarchive decompresses LZIP itself) yields
  `Calibre Portable\Calibre\ebook-convert.exe` under
  `%TEMP%\calibre-winport\`, and `ebook-convert --version` →
  `ebook-convert.exe (calibre 9.20.0)`. (The similarly named
  `calibre-9.20.0-x86_64.txz` release asset is the *Linux* portable build —
  ELF launchers, useless on Windows; deleted again.)
- **OCR probe: tesseract branch exercised for image and PDF.**
  With `WORDHUNTER_TESSERACT=%TEMP%\wh-conda\Library\bin\tesseract.exe`,
  `WORDHUNTER_PDFTOPPM=%TEMP%\wh-conda\Library\bin\pdftoppm.exe` and
  `TESSDATA_PREFIX` as above: `image_ocr_text(hello.png)` →
  `OK: "Hello OCR world 123"`, `image_ocr_text(hello.jpg)` →
  `OK: "Hello OCR world 123"`, `pdf_ocr_text(scan.pdf)` →
  `OK: "Hello OCR world 123"` (all exact). Branch proof beyond code reading
  (`image_ocr_text` gates solely on `tesseract_available()` =
  `tesseract --version`; `pdf_ocr_text` gates on tesseract **and**
  pdftoppm, then renders pages with pdftoppm and OCRs each with tesseract):
  a second run with `TESSDATA_PREFIX` pointed at a nonexistent dir made all
  three calls fail with `tesseract failed with exit code 1: … Error opening
  data file ./eng.traineddata … Could not initialize tesseract.` — `--version`
  still passes there, so the tesseract probe succeeds and its error is
  returned directly with **no** fall-through to the PaddleOCR runner (which,
  per round II, would have succeeded). The PDF error being tesseract's (not
  pdftoppm's) also shows pdftoppm rendering succeeded first. This closes
  round II's gap: the tesseract+pdftoppm PDF branch works with a
  user-scoped tesseract; note only the `TESSDATA_PREFIX` caveat above
  (activation/`micromamba run` sets it, a bare PATH entry would not).
- **MOBI probe: success path exercised for the first time.**
  `ebook-convert probe.epub probe.mobi` (shell, calibre 9.20.0 portable,
  exit 0, `MOBI output written to …\probe.mobi`, 9,866 bytes), then with
  `WORDHUNTER_EBOOK_CONVERT=%TEMP%\calibre-winport\Calibre Portable\Calibre\ebook-convert.exe`
  (the env candidate is tried first in `ebook_convert_candidates()`; no
  `ebook-convert` is on PATH and no `Program Files\Calibre2` exists):
  `mobi_text(probe.mobi)` →
  `OK: "Chapter two comes first in spine.\n\nChapter One Heading\n\nHello EPUB world & friends.\n\nSecond paragraph one.\n\nTable of Contents\n\nChapter One Heading"`
  — expected chapter strings present, fixture spine order (chapter2 before
  chapter1) preserved through MOBI→EPUB reconversion, plus calibre's
  generated in-line TOC heading at the end.
