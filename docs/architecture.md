# Architecture overview (D13)

Word Hunter is a Tauri 2 application with a Rust backend (HTTP bridge over
loopback, per-record YAML store, SRS/OCR/translation services) and a
TypeScript/vanilla-CSS frontend in `src/web`.

## Frontend (`src/web`)

- `app.ts` — composition root: builds dialogs, caches DOM, loads state,
  binds events, renders the active view.
- `boot.ts` — tiny classic script (bundled by esbuild from `boot.ts` +
  `js/theme.ts`) that applies the saved theme before first paint. Theme
  resolution lives in one place: `js/theme.ts` (`normalizeTheme`,
  `resolveThemeForPlatform`, `applyTheme`).
- `js/state/` — schema defaults (`defaults.ts`), normalization/migration
  (`normalize.ts`), autosave and bridge persistence (`state.ts`, `autosave.ts`).
- `js/views/` — view orchestrators (library, reader, vocabulary, graphs,
  discover, translator, help, shell).
- `js/vocabulary/`, `js/reader/`, `js/graphs/`, `js/events/` — feature logic
  and delegated event binders.
- `i18n/*.json` — 10 locales (pl, en, de, es, fr, it, uk, ru, ja, zh). Every
  locale has the same key set (enforced by `frontend-tests/shared/i18n-coverage.test.js`).
- Stylesheets:
  - `theme.css` — shared palette tokens for the original themes;
  - `styles.css` — core desktop layout and components (size/`!important` pins);
  - `platforms/android-pocket.css` — Pocket layout (size pin);
  - `pixel-theme.css` — optional Pixel Art theme (loaded last, scoped to
    `[data-color-theme="pixel"]`, includes bundled OFL Pixelify Sans);
  - `fixes.css` — later quality/layout/accessibility fixes kept outside the
    pinned legacy files.

### Theme pipeline

`boot.ts` and `preferences.ts` both call `applyTheme()` in `js/theme.ts`.
`boot.ts` is bundled as a classic IIFE by `scripts/build-frontend.mjs` so it
shares the exact resolver without a second copy. `applyTheme` sets
`data-theme`, `data-theme-pref`, `data-color-theme`, `--boot-bg` and the
`theme-color` meta tag. Pixel Art resolves to `family=pixel`, `mode=dark`,
boot colour `rgb(7, 22, 34)`.

### Adding a theme

1. Add the name to `ThemeName` in `js/theme.ts`, `WhThemeName` in
   `types/wordhunter-browser.d.ts`, the alias/valid lists, and
   `resolveTheme`/`resolveThemeForPlatform`.
2. Add a distinct icon in `js/icons.ts` (`THEME_ICONS`/`ICONS`) and a label in
   `preferences.ts` plus `settings.theme*`/`toast.theme*` keys in all locales.
3. Add palette/component overrides in a stylesheet loaded after the pinned
   files (see `pixel-theme.css`), scoped to the new `data-color-theme`.
4. Add the `<option>` to `settings-view-template.ts`.
5. Keep the legacy `nextTheme(name)` five-theme loop intact unless tests and
   the public contract are updated together; the UI opts into the extended
   cycle with `nextTheme(name, true)`.

## Backend (`src-tauri/src`)

- `router.rs` / `server.rs` / `response.rs` — loopback HTTP server with token,
  Host/Origin validation and CSP; embedded `dist/web` assets via `include_dir`.
- `store/` — durable per-record YAML storage, transfer packages/merge,
  recovery journals and snapshots (`transfer.rs` is the largest module).
- `pdf_ocr/` + `ocr-runner/` — PDF/image OCR using the bundled native
  PaddleOCR runner and models. Bundled defaults cover Chinese, English and
  Japanese; additional language families are loaded from `models/`.
- `external_translator.rs`, `offline_translator/`, `tts.rs`, `ai_explainer.rs`
  — optional translation, TTS and AI explanation services.
- `platform/` — desktop WebView and Android Pocket backends.

## Known modularization backlog

- `store/transfer.rs` (~2.1k lines) and `pdf_ocr/mod.rs` (~1.2k lines) are
  candidates for mechanical splitting without behaviour changes. The beta
  keeps them intact to avoid destabilising data-transfer paths; see
  `CONTRIBUTING.md` for guidance. `js/vocabulary/mask.ts` was extracted from
  `review-card.ts` in this pass (reverse-card sentence masking helpers).
