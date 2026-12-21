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

Requirements: Rust 1.88+, Node.js 22+, and the Tauri 2 prerequisites for your
platform.

```bash
npm ci --ignore-scripts --no-audit --no-fund
npm run check:frontend      # stylelint + html-validate + tsc/esbuild build
npm run test:frontend       # existing frontend tests (767 cases)
cargo test --locked --manifest-path src-tauri/Cargo.toml
```

`./scripts/validate.sh` runs the full repository gate, including formatting,
clippy, license-report drift and JSON/i18n validation. On Windows, use Git Bash
or run the commands individually.

## Where things live

See `docs/architecture.md` for the frontend/backend map and `docs/support-matrix.md`
for platform coverage. In short:

- Frontend: `src/web` (TypeScript, vanilla CSS, 10 locale JSON files).
- Backend: `src-tauri/src` (Tauri commands, loopback HTTP router, YAML store,
  OCR runner, translators).
- Release packaging: `scripts/release.mjs`, `scripts/build.bat`,
  `packaging/`, `snap/`, `.github/workflows/`.

## Changing UI copy or adding a theme

- Add new translation keys to **all 10** files in `src/web/i18n/`. Every
  non-English value must actually be translated (the i18n coverage test rejects
  copied English outside its allowlist) and placeholders must match.
- Update static fallbacks in `src/web/index.html` when the English value
  changes for a `data-i18n` element.
- Add new styles outside the size-pinned stylesheets unless you deliberately
  update the audit pins; `pixel-theme.css` and `fixes.css` exist for that.
- New themes need palette tokens, a distinct icon, labels in every locale, and
  a Settings option; see "Adding a theme" in `docs/architecture.md`.

## Performance changes

Run `npm run bench` after `npm run build:frontend` and include before/after
numbers from `docs/performance.md` when touching state normalization, review
queue building, graph aggregation or theme boot.

## Pull requests

- Describe the user-visible problem and the fix.
- List the checks you actually ran and their result.
- For storage/transfer changes, explain how atomic writes, recovery journals
  and merge semantics stay intact.
- For new external egress, disclose it in Settings → Translator & Dictionary →
  Privacy and network and update `SECURITY.md`/README if needed.
