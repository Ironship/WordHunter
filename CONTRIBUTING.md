# Contributing to Word Hunter

Thanks for helping improve Word Hunter! The project is local-first and values
durable data handling, predictable UI behaviour and clear release notes.

## Ground rules

- Read `AGENTS.md` before contributing. In particular: **do not create,
  modify or extend unit tests unless the maintainer explicitly requests it.**
  Run existing tests to verify your change.
- Keep changes focused; avoid drive-by refactors in the same pull request.
- Never commit personal data, API keys, built artifacts (`dist/`, `outputs/`)
  or generated runtime payloads that are listed in `.gitignore`.
- Follow the existing code style (`.editorconfig`): LF for code, 2-space
  indentation for web files, rustfmt for Rust.

## Development setup

Requirements: Rust 1.88+ (with `aarch64-linux-android` + NDK 27 for Android builds)
and Node.js 22+ (for repository JSON/i18n and release helper scripts).

```bash
node scripts/validate-json-i18n.mjs
cargo check --manifest-path native/Cargo.toml --all-targets
cargo clippy --manifest-path native/Cargo.toml --bin wordhunter-native
cargo test --locked --manifest-path ocr-runner/Cargo.toml
```

`./scripts/validate.sh` runs the full repository validation gate. On Windows,
use Git Bash or run the commands individually.

## Where things live

- Native desktop & Android app (Rust/egui): `native/` (`native/src/views/`,
  `native/android-picker/`).
- Shared embedded assets: `assets/` (`assets/i18n/`, `assets/books/`,
  `assets/flags/`).
- Native OCR sidecar & runtime scripts: `ocr-runner/`, `ocr-runtime/`.
- Vendored offline-translator crates: `vendor/` (`ctranslate2*`).
- Release & store packaging: `native/scripts/`, `scripts/`, `packaging/`,
  `snap/`, `flatpak/`, `.github/workflows/`.

## Changing UI copy or adding a theme

- Add new translation keys to **all 10** files in `assets/i18n/`. Every
  non-English value must actually be translated and placeholders must match.
- New themes need palette tokens in `native/src/app.rs`, an icon in
  `native/src/svg_assets.rs`, labels in every locale, and a Settings option.

## Pull requests

- Describe the user-visible problem and the fix.
- List the checks you actually ran and their result.
- For storage/transfer changes, explain how atomic writes, recovery journals
  and merge semantics stay intact.
- For new external egress, disclose it in Settings → Translator & Dictionary →
  Privacy and network and update `SECURITY.md`/README if needed.
