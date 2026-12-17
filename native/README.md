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

Runtime behaviour on a device is not yet exercised (no emulator/device run in
CI here); the APK packaging and `android_main` export are verified, the
on-device launch is follow-up work. Desktop builds are unaffected:
`cargo run --release --manifest-path native/Cargo.toml` still works as before.
