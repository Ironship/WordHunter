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

## Android follow-up

eframe supports Android via `android-activity` (pure Rust, no Kotlin shell),
which fits the "no Kotlin" goal; remaining platform glue would be SAF file
picking and system TTS via JNI. Not attempted in this oneshot.
