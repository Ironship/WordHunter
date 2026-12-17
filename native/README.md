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
| Library — EPUB import | Implemented | `import_formats::epub_text` (ZIP/OPF/spine via the `zip` crate). No cover/author extraction. |
| Library — PDF text layer | Implemented | Embedded text via `pdf-extract` (`pdf_text`); no text layer gives a dedicated error before OCR fallback. |
| Library — scanned PDF / image OCR | Desktop-only | JPG/PNG/WebP images and scanned PDFs: prefers system `tesseract` + `pdftoppm`, otherwise falls back to a found production PaddleOCR runner binary (`wordhunter-paddleocr`, env `WORDHUNTER_PADDLEOCR_RUNNER` or next to the exe / in `src-tauri/ocr-runtime/bin/`). Android stubs return a desktop-only error. No OCR page-image/word-box overlays. |
| Library — MOBI/AZW/AZW3 | Desktop-only | Via Calibre `ebook-convert` (`WORDHUNTER_EBOOK_CONVERT` or on PATH) converted to EPUB, then the EPUB extractor. Android stub returns a desktop-only error. |
| Library — subtitles SRT/VTT | Implemented | `import_formats::subtitle_text`. Reachable through the file dialog, which is desktop-only on Android (see Android Pocket row). |
| Library — YouTube captions | Desktop-only | Via external `yt-dlp` (`WORDHUNTER_YTDLP`), run synchronously (the UI freezes while it downloads). Android stub returns a desktop-only error. No watch-page scraping, no yt-dlp timeout machinery. |
| Library — Gutenberg Discover | Implemented | `View::Discover`: Gutendex search by query + current learning language, download plain text and add to the library (8 MB cap). |
| Reader — highlighting by status | Implemented | Learning words amber-underlined; New words red-underlined when the `highlight_new` preference is on; Known plain; Ignored dimmed; known/ignored can be dimmed instead of hidden; selected word gets accent background/underline (`views/reader.rs`). |
| Reader — word panel | Implemented | Clickable words open the panel with status, translation/note/example editing and dictionary/context actions. |
| Reader — in-text grading | Implemented (panel buttons) | Due words show Again/Hard/Good/Easy grade buttons (labelled 1/3/4/5) in the panel. There is no production-style show-answer reveal flow, so plain Enter and 1–5 keyboard in-text review grades are not replicated (see Known limitations). |
| Reader — bookmarks | Absent | Deliberately not implemented: native `Prefs` has no reader-bookmarks field, and a session-only bookmark would be fake parity (`reader.rs` keyboard comment; grep finds no bookmark feature). |
| Reader — find in text | Absent | No reader find UI; F3/Shift+F3 find-next/prev are not implemented (the `find` hits in `reader.rs` are internal token lookups, not user find). |
| Reader — TTS read-along | Desktop-only | Microsoft Edge TTS (`edge-tts-rust`) + `rodio` playback, both under `cfg(not(target_os = "android"))`; Android stubs error. Read-along highlight advances across sentences on a synthesis worker thread. Current `tts.rs` explicitly forces MP3 output (`DEFAULT_OUTPUT_FORMAT_MP3`) after the WebM/Opus failure recorded in "Live probes" below. |
| Vocabulary / Word Base | Implemented | Searchable, status-filterable word list with editor (translation/note/example, SRS fields); at most 500 rows rendered at once, the rest behind a refine-search hint (`views/vocab.rs`). |
| Flashcards SRS | Implemented | SM-2 and FSRS-style scheduler ported in `src/srs.rs` (`calculateSM2`/`calculateFSRS` ports, algorithm selectable in Settings); due queue, reverse cards and keyboard grading in `views/flashcards.rs`. |
| Graphs | Implemented, fixed ranges | Stat cards, status-distribution bars, 26-week review heatmap, and 14-day bar charts for reviews and words added (`views/graphs.rs`). No range controls/selectors — the windows are hard-coded. |
| Translator | Links only | No internal dictionary or offline translation: the typed text is handed to the configured dictionary URL and to Google Translate in the system browser (`views/translator.rs`). |
| Export — native ZIP | Implemented | Native-only transfer ZIP: one `state.yaml` holding the whole native `AppData`, plus `manifest.json`. Labelled in the view as not the production format. Desktop-only file dialogs. |
| Export — words YAML | Implemented | Current profile's vocabulary exported as a YAML file. Desktop-only file dialog. |
| Export — Anki TSV | Implemented | Production TSV format (header directives, word/translation/context/article columns), learning words only (production default); the article column is empty because the native model has no article field. Desktop-only file dialog. |
| Export — production-format ZIP | Implemented (import and export) | Import: production transfer ZIP (`manifest.yaml` + per-record YAML) or zipped `records/v1` tree, replacing all native data after confirm; book images in the package are not imported. Export: `store::export_production_zip` is implemented in `store.rs` behind the `sha2` dep (already in `Cargo.toml`) — `manifest.yaml`, `words/<sha256(key)>.yaml`, `records/<sha256(key)>.yaml`, `books/<id>/book.yaml`, no book images. Both directions use desktop file dialogs. |
| Settings | Implemented | 5 themes (`familiar`, `alt`, `classic-light`, `classic-dark`, `pixel`); UI locales en/pl only — just those two production JSON files are embedded (`app.rs` `include_str!`), the other 8 production locales fall back to English; production-data import reads the Tauri app's `records/v1` directory read-only and overwrites native `state.yaml` after confirm (`views/settings.rs`). Production ships 10 locale JSON files in `src/web/i18n/`. |
| AI explain | Implemented (configurable endpoint) | Settings holds an OpenAI-compatible endpoint, model and API key (`prefs.ai_endpoint`/`ai_model`/`ai_api_key`; empty endpoint disables). The reader word panel's "Explain with AI" button (Ctrl+E) POSTs chat-completions JSON with a Bearer key when set. The wire contract was verified against a mock server in "Live probes" below; that probe did not click through the in-app button. |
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

macOS: untested. No macOS build or run has been verified for this branch;
the desktop commands above are expected to apply, but treat macOS as
unsupported until someone records a test.

## Known limitations

Consolidated from the sections above (the "Live probes" subsection under
"Verification" below is unchanged):

- Default storage is still the separate experimental native `state.yaml`
  store, not the production `records/v1` store. Production data crosses
  only through the explicit directory import (Settings), production ZIP
  import, and production ZIP export; the native ZIP and words-YAML formats
  are native-only/current-profile-only respectively, and production ZIP
  transfer carries no book images in either direction (the native model
  has no image assets). Anki TSV exports learning words only, with an
  empty article column.
- The "Scope of the oneshot" section above predates the current tree: its
  "Not in scope" list (OCR/PDF, EPUB/MOBI/subtitles/YouTube, Gutenberg,
  Edge TTS/read-along, AI explainer, ZIP transfer, Android packaging) has
  since landed per the feature table — read that paragraph as history.
- Reader gaps: bookmarks and find-in-text are absent (no `Prefs` field /
  no find UI). Also absent, per the `reader.rs` keyboard comment: image
  search/add (no image field on native `WordEntry`), the production
  show-answer reveal flow (plain Enter, 1–5 keyboard in-text review
  grades), and smart suggestions.
- External-tool features are desktop-only and not bundled with the native
  binary: OCR needs system `tesseract` + `pdftoppm` or a found
  `wordhunter-paddleocr` runner, MOBI/AZW needs Calibre `ebook-convert`,
  YouTube captions need `yt-dlp` (and freeze the UI while downloading).
  On Android these, the `rfd` file dialogs (hence Library file import and
  Export save/open dialogs) and TTS return desktop-only errors/stubs.
  Import simplifications vs production: no EPUB cover/author extraction,
  no OCR page-image/word-box overlays, no yt-dlp timeout machinery or
  watch-page scraping, Discover downloads capped at 8 MB.
- TTS needs network access to the Edge TTS service and is desktop-only.
  "Live probes" below recorded rodio failing on the WebM/Opus audio that
  `edge-tts-rust` 0.1.7 then defaulted to; current `tts.rs` forces MP3
  output, which the probe verified decodes — in-app playback still wants
  an end-to-end re-check on a real desktop.
- Graphs use fixed windows only (26-week heatmap, 14-day charts); there
  are no range controls. The vocabulary list renders at most 500 rows and
  hides the rest behind a refine-search hint.
- Translator performs no translation itself (external dictionary/Google
  links only, no offline/internal dictionary). AI explain sends the word
  and its context to whatever OpenAI-compatible endpoint is configured in
  Settings; with no endpoint configured it is disabled.
- Localization: only en/pl UI strings are embedded; the other 8 production
  locales fall back to English in the native build. CJK glyphs rely on a
  system font fallback — the Android runtime test above recorded Japanese
  tofu on the emulator (its desktop font paths miss Android's
  `/system/fonts/NotoSansCJK-Regular.ttc`) and some Pocket layout clipping
  on that build; re-test the current APK build before relying on either.
- macOS is untested (see Build). There is no account or cloud sync in the
  native app; it is local-first like production.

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
