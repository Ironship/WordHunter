<p align="center">
  <img src="src/web/favicon.svg" width="128" alt="Word Hunter logo">
</p>

<h1 align="center">Word Hunter</h1>

<p align="center">
  <strong>Read real texts. Save words with context. Review them on your terms.</strong>
</p>

<p align="center">
  <a href="https://ironship.github.io/WordHunter-site/">Website</a> ·
  <a href="#download-and-install">Download</a> ·
  <a href="#first-5-minutes">First 5 minutes</a> ·
  <a href="#feature-tour">Feature tour</a> ·
  <a href="#exports-imports-and-backups">Exports and backups</a>
</p>

Word Hunter is a local-first reader and vocabulary trainer for Windows, macOS,
Linux, and Android. The Android app is called **Word Hunter Pocket**.

The project is built around one idea: read real texts, click words you want to
learn, keep the context, and review them later without losing control of your
data.

> [!TIP]
> New here? Install the current stable release, open a text, and click an
> unfamiliar word. No account or cloud setup is required.

## Demo video

<p align="center">
  <a href="https://youtu.be/dNViYSrc1HI">
    <img src="docs/screenshots/promo-video-thumb.png" width="860" alt="Watch the Word Hunter 1.2.0 demo video on YouTube">
  </a>
</p>

<p align="center">
  <a href="https://youtu.be/dNViYSrc1HI"><strong>Watch the 53-second KDE Glass demo on YouTube</strong></a> — native Rust speed, Library, Reader, Focus Mode (F11), Flashcards, CEFR Graphs, and live desktop translucency.
</p>

## Download and install

The recommended version for new users is
**[Word Hunter 1.2.0](https://github.com/Ironship/WordHunter/releases/tag/WordHunter1.2.0)**.
Choose your platform below. All direct downloads come from the official GitHub
Release.

Version 1.2.0 moves Word Hunter to a standalone native Rust/egui interface with
GPU acceleration (DX12, Vulkan, Metal, OpenGL fallback), far lower memory usage
(~110 MB RAM), the translucent **KDE Glass** theme enabled by default, Focus
Mode (`F11`), continuous scrolling, selectable underline styles, PDF OCR page
overlays, and Android Pocket touch gestures.

| Platform | Recommended download | Other supported option |
| --- | --- | --- |
| **Windows** | [Installer (`.exe`)](https://github.com/Ironship/WordHunter/releases/latest/download/Word.Hunter.Setup.exe) | [Portable ZIP](https://github.com/Ironship/WordHunter/releases/latest/download/Word.Hunter.portable.zip) |
| **Android** | [Word Hunter Pocket APK](https://github.com/Ironship/WordHunter/releases/latest/download/Word.Hunter.Pocket.release.apk) | Installs side-by-side with 1.1.x Pocket (`com.wordhunter.native`) · [F-Droid (`com.wordhunter.pocket`)](https://f-droid.org/packages/com.wordhunter.pocket/) |
| **macOS** | [Apple Silicon DMG](https://github.com/Ironship/WordHunter/releases/download/WordHunter1.2.0/WordHunter-1.2.0-aarch64.dmg) | Intel Macs and iOS are not supported. |
| **Linux** | [AppImage](https://github.com/Ironship/WordHunter/releases/download/WordHunter1.2.0/WordHunter-1.2.0-x86_64.AppImage) | [DEB](https://github.com/Ironship/WordHunter/releases/download/WordHunter1.2.0/word-hunter_1.2.0_amd64.deb) · [Homebrew tap](https://github.com/Ironship/homebrew-wordhunter) |

> [!TIP]
> **Testing prereleases?** Development and beta builds are published as
> prereleases on the
> [releases page](https://github.com/Ironship/WordHunter/releases), with notes
> under `docs/releases/`.

> [!NOTE]
> **F-Droid:** Word Hunter Pocket (`com.wordhunter.pocket`) is live on
> [F-Droid](https://f-droid.org/packages/com.wordhunter.pocket/), built from
> source and auto-updating from release tags (currently on the Tauri Android
> codebase; migrating the F-Droid recipe to the native Rust/egui build is
> planned once in-place data migration lands). The direct APK above installs
> side-by-side as `com.wordhunter.native`.

<details>
<summary><strong>Command-line installation</strong></summary>

```powershell
# Windows — winget
winget install Ironship.WordHunter

# Windows — Scoop
scoop bucket add wordhunter https://github.com/Ironship/scoop-wordhunter
scoop install wordhunter/wordhunter
```

```bash
# Linux x86_64 — project-maintained Homebrew tap
brew install --cask Ironship/wordhunter/wordhunter

# Linux — run a downloaded AppImage
chmod +x WordHunter-1.2.0-x86_64.AppImage
./WordHunter-1.2.0-x86_64.AppImage

# Debian/Ubuntu — install the downloaded DEB
sudo apt install ./word-hunter_1.2.0_amd64.deb
```

> **Linux system note:** Word Hunter 1.2.0 is a native GPU-accelerated app and no longer requires WebKitGTK. For desktop OCR install `tesseract-ocr` / `poppler-utils` (or configure an external PaddleOCR runner); for MOBI/AZW imports also install Calibre.

</details>

<details>
<summary><strong>First launch on macOS</strong></summary>

The DMG is signed ad hoc and is not notarized with an Apple Developer ID:

1. Open the DMG and drag **Word Hunter** to **Applications**.
2. Try to open Word Hunter once.
3. Open **System Settings → Privacy & Security**.
4. In **Security**, choose **Open Anyway** and confirm the launch.

</details>

## First 5 minutes

1. Choose the language you are learning. Each language gets its own library and
   vocabulary profile.
2. Add something to read: paste text, import a file, open a public-domain book,
   or add a supported URL.
3. Click or tap an unfamiliar word. Save its status, translation, note, or
   example sentence in the word panel.
4. Continue reading. Your saved words remain highlighted in context.
5. Open **Vocabulary** to manage saved words or **Flashcards** to review due words.

You can start locally and move data later with a ZIP transfer package from the
**Export** view. No account, shared folder, or background service is required.

## Why Word Hunter

- Read pasted text, PDFs, EPUB files, subtitles, URLs, and public-domain books
  from Project Gutenberg.
- Keep vocabulary status, translation, notes, examples, and source context in
  one record.
- Review with spaced repetition, pronunciation, keyboard shortcuts, TTS,
  shuffling for today's queue, and reverse cards.
- Choose a comfortable reader font, including dyslexia-friendly bundled options
  (Atkinson Hyperlegible, OpenDyslexic).
- Follow read-along narration: the word being spoken stays in view.
- Use OCR and PDF text layers locally in desktop packages.
- Read and review on Android with the Pocket interface.
- Move books, images, vocabulary, settings, and progress with explicit ZIP
  export/import packages.

## Your data stays yours

- No account is required.
- Books, vocabulary, progress, and settings are stored locally.
- Transfers happen only when you explicitly export or import a package.
- Online requests happen only when you use an online feature such as catalog
  discovery, dictionary links, translation, or online speech.

## Release status

- **Stable:** [1.2.0](https://github.com/Ironship/WordHunter/releases/tag/WordHunter1.2.0) — standalone native Rust/egui release with KDE Glass as the default theme.
- **Previous Tauri stable:** [1.1.6](https://github.com/Ironship/WordHunter/releases/tag/WordHunter1.1.6)

<details>
<summary><strong>Upgrading an older installation</strong></summary>

- Versions older than `1.0.0` predate the current storage compatibility
  baseline. Export a backup before upgrading.
- Older installations no longer read or write legacy Syncthing folders. To move
  data, export a ZIP transfer package on the source device and import it on
  the target.

**Android: "App not installed"**

When installing an APK over an existing Word Hunter Pocket fails with
"App not installed", it is almost always one of two things:

1. **Signature mismatch.** The new APK was signed with a different key than the
   installed one (for example a CI/debug build over an official release or the
   other way around). Android refuses cross-signature updates. Export a backup,
   uninstall, then install the new APK; importing the backup restores your data.
   Official release APKs are signed with one protected keystore and stay
   update-compatible with each other.
2. **Version downgrade.** The downloaded build has a lower `versionCode` than
   the installed one — for example installing an old 1.0.x APK over a newer
   prerelease. Install a build that is at least as new as the installed one
   (release candidates of the same version always sort above it).

</details>

## Supported learning languages

Word Hunter keeps a separate library and vocabulary profile for each learning
language:

<table>
  <tr>
    <td><img src="src/web/flags/en.svg" width="24" alt="English flag"> English</td>
    <td><img src="src/web/flags/de.svg" width="24" alt="German flag"> German</td>
    <td><img src="src/web/flags/es.svg" width="24" alt="Spanish flag"> Spanish</td>
  </tr>
  <tr>
    <td><img src="src/web/flags/it.svg" width="24" alt="Italian flag"> Italian</td>
    <td><img src="src/web/flags/fr.svg" width="24" alt="French flag"> French</td>
    <td><img src="src/web/flags/pl.svg" width="24" alt="Polish flag"> Polish</td>
  </tr>
  <tr>
    <td><img src="src/web/flags/uk.svg" width="24" alt="Ukrainian flag"> Ukrainian</td>
    <td><img src="src/web/flags/ru.svg" width="24" alt="Russian flag"> Russian</td>
    <td><img src="src/web/flags/ja.svg" width="24" alt="Japanese flag"> Japanese</td>
  </tr>
  <tr>
    <td><img src="src/web/flags/zh.svg" width="24" alt="Chinese flag"> Chinese (Simplified)</td>
    <td><img src="src/web/flags/la.svg" width="24" alt="Latin flag artwork"> Latin</td>
    <td><img src="src/web/flags/grc.svg" width="24" alt="Ancient Greek flag artwork"> Ancient Greek</td>
  </tr>
  <tr>
    <td><img src="src/web/flags/other.svg" width="24" alt="Neutral globe icon"> Other</td>
    <td colspan="2">A custom-language profile with configurable source and target translation codes.</td>
  </tr>
</table>

Translation, TTS, catalog, and offline-model availability can vary by language
and provider. The named languages include built-in original stories and A1-B2
course books; the Other profile has none. Set its source and target language
codes under Translator & Dictionary settings before using automatic translation.

## Feature tour

### Themes

**KDE Glass** is the default theme in Word Hunter 1.2.0, offering frosted
translucent surfaces over Plasma Aurora, Ocean, or Dusk atmospheres with live
panel and desktop window opacity sliders in Settings. When OpenGL fallback is
used or on Android, KDE Glass renders its frosted atmosphere inside the window.

Settings also includes **Familiar**, **Alternative familiar**, **Classic Auto**,
**Classic Light**, **Classic Dark**, and the optional retro **Pixel Art** theme
(with bundled Pixelify Sans typography). Existing theme preferences are
preserved without changing books, vocabulary, or reading progress.

<img src="docs/screenshots/pc-settings-glass.png" width="860" alt="Word Hunter settings in KDE Glass showing atmosphere selector and live window opacity slider">

### Library, Import, and OCR

The library collects imported texts, public-domain books, OCR/PDF entries, and
reading progress in one place. Desktop keeps the full import workflow visible,
including pasted text, ebooks, subtitles, and scanned PDF/OCR imports.
Desktop packages use the bundled local OCR runtime and models; users do not need
to install an OCR engine. The bundled models cover every learning language:
Chinese/English/Japanese plus the Latin, East-Slavic (Russian/Ukrainian) and
Greek recognizer families. The import panel still warns when a language
outside the bundled families is selected, so you can add the matching
PaddleOCR model as described in `src-tauri/ocr-runtime/README.md` before
scanning. Pocket uses Android's application and PDF capabilities
locally. Documents are not sent to a new remote OCR service. OCR can be
cancelled, and recognized page text can be corrected while reading without
replacing the original PDF or page overlay.

Encrypted, corrupt, unsupported, or empty PDFs can still be rejected. A damaged
desktop package with a missing OCR runner or model reports that packaging/runtime
problem instead of silently returning an incomplete OCR result.

**YouTube captions (optional).** The desktop import panel can load subtitles
from a YouTube video URL. This uses the open-source [yt-dlp] tool as an
optional external dependency — Word Hunter does not bundle it. Install Python 3
with yt-dlp on your PATH, or drop a standalone `yt-dlp` binary (`yt-dlp.exe`
on Windows) next to the app executable or in its `bin/` subdirectory. The
`WORDHUNTER_YTDLP` environment variable overrides the yt-dlp binary to use.
On Flatpak and Snap, the host's yt-dlp is found automatically under
`/run/host` and `/var/lib/snapd/hostfs`. Caption downloads time out after 120
seconds, and failures report the yt-dlp exit status.

[yt-dlp]: https://github.com/yt-dlp/yt-dlp

<img src="docs/screenshots/pc-library.png" width="860" alt="Word Hunter desktop library with import panel">

Word Hunter Pocket shows the same kind of library in a phone layout. Pocket is
optimized for reading and review on Android, with a compact card list, large
touch targets, collapsible search filters, and a side import drawer for lighter
mobile imports. OCR for scanned/image-only PDFs is not available in Pocket —
import them through the desktop version (local OCR runtime).

### Reader, Highlighting, and Word Panel

The reader highlights vocabulary by status directly in the text. Clicking a word
opens the word panel with status buttons, translation, notes, context, dictionary
actions, TTS, image hints, and in-text review controls. During read-aloud
playback, the highlighted word is kept inside the viewport so you always see
what is being spoken. Reader font and size are adjustable; both bundled
dyslexia-friendly fonts ship with the app and work offline.

<img src="docs/screenshots/pc-reader.png" width="860" alt="Word Hunter desktop reader with highlighted words and word panel">

Pocket keeps the same reading model, but changes the shape for mobile: bottom
navigation, touch selection, a compact toolbar, and a bottom sheet-style word
panel.

<img src="docs/screenshots/pocket-reader.png" width="300" alt="Word Hunter Pocket reader with word panel">

### Word Base

Every saved word keeps its status, translation, example sentence, review data,
and source context. The word base is the maintenance view for searching,
filtering, editing, exporting, and cleaning vocabulary.

<img src="docs/screenshots/pc-word-base.png" width="860" alt="Word Hunter vocabulary list with statuses, translations, examples, and actions">

### Flashcards and SRS

Flashcards use the same vocabulary records as the reader. Word Hunter supports
spaced repetition, due queues, review history, pronunciation, dictionary
actions, reverse cards, rating buttons, and one-tap shuffling of today's queue.
On reverse cards the headword — including German separable verbs such as
"rief … an" — is masked inside the example sentence so the context stays
usable without giving the answer away.

<img src="docs/screenshots/pc-flashcards.png" width="860" alt="Word Hunter desktop flashcard review with SRS queue">

Pocket keeps flashcard review usable on a phone, with the card, answer controls,
review heatmap, and queue adapted to the narrow screen.

<img src="docs/screenshots/pocket-flashcards.png" width="300" alt="Word Hunter Pocket flashcard review">

### Graphs and Progress

The graphs view turns vocabulary history into visible progress: total cards, due
reviews, mature cards, active review cards, heatmap activity, and vocabulary
growth levels.

<img src="docs/screenshots/pc-graphs.png" width="860" alt="Word Hunter desktop graphs with vocabulary progress and heatmap">

The same progress view is available in Pocket, so review activity and vocabulary
growth remain visible away from the desktop.

<img src="docs/screenshots/pocket-graphs.png" width="300" alt="Word Hunter Pocket graphs with vocabulary progress and heatmap">

### Desktop and Pocket transfers

Word Hunter is local-first. Desktop and Android can move custom texts, user
books, vocabulary, settings, progress, and imported reading materials through a
ZIP transfer package. The package includes book images, including rendered PDF
pages, so imported books remain usable in Pocket.

| Desktop | Pocket |
| --- | --- |
| <img src="docs/screenshots/pc-library.png" width="420" alt="Word Hunter desktop library with local learning data"> | <img src="docs/screenshots/pocket-library.png" width="220" alt="Word Hunter Pocket library with imported learning data"> |

Pocket intentionally keeps heavy import work lighter than desktop. Larger
conversion and OCR work is best done on desktop, then moved to Pocket with a
full transfer package.

## Privacy and network

Word Hunter is local-first, keeps books, vocabulary and preferences on your
device, and needs no account. On first launch a privacy banner lets you choose
**Stay offline** (turns off automatic online translation, Edge Neural TTS,
automatic speech and startup update checks) or **Keep online features**. The
same offline preset is available in Settings → Translator & Dictionary →
Privacy and network. Optional network features are: auto-fill translation
(Google Translate public endpoint by default, DeepL or a local/remote
OpenAI-compatible endpoint if configured), Edge Neural TTS, dictionary and
YouGlish buttons, GitHub update checks, and AI explanations sent only to the
endpoint you configure. Your API keys are stored in plain text in the local
data directory; see `SECURITY.md` for the storage model.

Startup update checks wait for the first-run privacy choice. You can review or
change it at any time in Settings.

## Exports, imports, and backups

Word Hunter does not require an account or a central server. The app stores data
locally and creates portable ZIP packages only when requested.

- **Export everything** includes books, rendered PDF images, vocabulary,
  settings, and progress.
- **Export words** creates a smaller package containing vocabulary only.
- **Export to Anki** remains available for flashcard workflows.
- Import merges records using the `updatedAt` value stored inside each YAML
  record; filesystem modification times are ignored.
- A newer incoming word or book replaces an older local record. The local record
  wins when timestamps are equal.
- Every word is stored as its own YAML record, and every transferred book has a
  `book.yaml` plus its image folder.
- Android uses the system file picker for both saving and opening packages, so
  Word Hunter never needs broad storage access.
- Clearing local data first requires a successfully saved full transfer package.

## For contributors

End users do not need any of the tools below. This section is for contributors
who want to validate or package the application from source. See
[CONTRIBUTING.md](CONTRIBUTING.md), [SECURITY.md](SECURITY.md),
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), `docs/support-matrix.md`,
`docs/architecture.md` and `docs/performance.md` for contribution workflow,
security reporting, platform coverage, module layout and benchmark results.

### Requirements

- Rust `1.88` or newer with Cargo.
- Node.js `22` or newer for frontend and packaging validation tests.
- npm dependencies installed with `npm ci` for CSS checks and the TypeScript build.
- Tauri 2 native prerequisites for the desktop platform being built.
- PowerShell when using the bundled `scripts\build.bat` helper on Windows.
- Android SDK, NDK, and JDK for Android Pocket builds.
- Apple Silicon macOS for the DMG build.
- Python 3 and `curl` when refreshing or checking Flatpak Cargo sources.
- OCR runtime/model assets only when preparing desktop OCR support.

### Common commands

Install the pinned validation dependencies after checkout:

```bash
npm ci --ignore-scripts --no-audit --no-fund
```

Then run the full repository gate:

```bash
./scripts/validate.sh
```

It runs `git diff --check`, JSON/i18n parsing, Stylelint, a deterministic
TypeScript frontend build and type check, frontend tests against `dist/web`, Flatpak
`cargo-sources.json` drift detection, Rust formatting, Rust tests for the main
Tauri crate and OCR runner, and blocking `cargo clippy` checks by default.

### Continuous integration

Three GitHub Actions pipelines cover the repository:

| Pipeline | Trigger | Purpose |
| --- | --- | --- |
| `validate.yml` | every PR, pushes to `main` / `feat/**` / `release/**`, manual | the core gate (same checks as `scripts/validate.sh`) |
| `packaging-validation.yml` | PRs, pushes to `main`, manual — path-scoped per job | builds and smoke-tests each store recipe: Snap, Flatpak, AUR, Nix, Scoop, Chocolatey |
| `artifact-validation.yml` | manual (`Actions → Release artifact validation → Run workflow`) | full release pipeline: signs and validates APK/AAB, Windows installer + portable, macOS DMG, Flatpak, AppImage, DEB, then attaches them to a draft release |

To cut a release: create the release as a **draft** on the target tag, run
`artifact-validation.yml` with `release_tag=<tag>` (optionally tick
*Skip the Flatpak build* during Flathub outages). Every platform builds in
parallel; a single failed platform no longer blocks the others' assets. The
draft publishes automatically only when all platforms succeed.

```powershell
.\scripts\build.bat test         # run shared, desktop, and Android frontend tests
.\scripts\build.bat installer    # build outputs\Word.Hunter.Setup.exe
.\scripts\build.bat portable     # build outputs\Word.Hunter.portable.zip
.\scripts\build.bat apk          # build APK; WH_ANDROID_* signs an update-compatible package
.\scripts\build.bat aab          # build outputs\Word.Hunter.Pocket.release.aab
.\scripts\build.bat play         # build signed Google Play AAB
.\scripts\build.bat ocr-runtime  # prepare bundled native PaddleOCR runtime
```

On Apple Silicon macOS, build and validate the DMG with:

```bash
./scripts/build-macos.sh
```

It writes `outputs/WordHunter-<version>-aarch64.dmg`. The current recipe
uses an ad-hoc signature, so macOS may require approval in Privacy & Security
after download. A Developer ID certificate and notarization are still required
for a warning-free public install.

Rust backend tests can also be run directly:

```powershell
npm run build:frontend
cargo test --manifest-path src-tauri\Cargo.toml
```

Android Pocket release builds derive `versionName` and monotonic `versionCode`
from stable or `-rc.N` SemVer values in `src-tauri/tauri.conf.json`. Stable
builds sort after every release candidate for the same version; see
`docs/release-validation.md` before changing the release version scheme.

The Android project under `src-tauri/gen/android/` is committed in a
version-neutral form: `app/build.gradle.kts` reads `versionCode`/`versionName`
from `app/tauri.properties`, which the Tauri CLI regenerates on every build
from `src-tauri/tauri.conf.json` and the pinned `bundle.android.versionCode`
in `src-tauri/tauri.android.conf.json` (`scripts/android-version.mjs --check`
verifies the identity and the neutral gradle form). The
`.template-version` marker pins the Tauri CLI used to generate the committed
project; `scripts/build.bat` re-initializes `gen/android` when it drifts.
`scripts/prepare-android.mjs` applies the same overlay as the Windows recipe
(custom `MainActivity.kt`, manifest, network security config, file paths,
day/night themes) on Linux/macOS without PowerShell or the Tauri CLI.
F-Droid-style recipe (after `npm ci && npm run build:frontend` and a cargo
build of the Android Rust lib):

```bash
node scripts/prepare-android.mjs
cd src-tauri/gen/android && ./gradlew assembleRelease -PabiList=arm64-v8a
```

### Flatpak

Linux Flatpak packaging is available through `flatpak-builder`:

```bash
./scripts/build-flatpak.sh
./scripts/install-flatpak-local.sh
```

The script installs missing Flatpak SDK dependencies from Flathub when needed,
builds the manifest in `com.wordhunter.app.yml`, and writes
`outputs/WordHunter.flatpak`. Install from the generated local repo for desktop
testing so software stores can read the local AppStream metadata and icons.
Word Hunter uses the GNOME Flatpak runtime because Tauri depends on
GTK/WebKitGTK; on KDE Plasma the script also installs the Breeze GTK theme
extension when needed so the GTK/WebKit window follows KDE
styling. The Flatpak disables WebKitGTK's DMABUF renderer to avoid known
Wayland renderer crashes on some KDE/Mesa setups while still keeping Wayland
enabled. After changing `src-tauri/Cargo.lock`, refresh the vendored Cargo source
list with:

```bash
./scripts/update-flatpak-cargo-sources.sh
```

To check for drift without rewriting the file, run:

```bash
./scripts/update-flatpak-cargo-sources.sh --check
```

The build script writes distributable files to `outputs/`. That directory is
generated output, not source.

## Repository layout

- `src/web/` - shared frontend application code.
- `dist/web/` - generated, untracked browser JavaScript and copied web assets.
- `src/web/js/reader/` - focused reader session, rendering, word navigation, PDF
  page text, and OCR correction modules.
- `src/web/platforms/` - platform-specific frontend styling and behavior.
- `src-tauri/` - Tauri 2 Rust backend, commands, OCR/import logic, and platform
  config.
- `src-tauri/platforms/android/` - Android-specific backend boundary.
- `frontend-tests/` - Node-based frontend and platform tests.
- `docs/` - public documentation and screenshots.
- `.cargo/` - Cargo configuration used by the workspace.
- `scripts/build.bat` - Windows convenience entrypoint for tests and release artifacts.

## Technology and third-party licenses

Word Hunter uses a Rust backend and a shared HTML/CSS/TypeScript interface in a
Tauri 2 shell. Windows uses WebView2, Linux uses WebKitGTK/GTK, and Pocket uses
Android System WebView. Desktop translation and OCR can use CTranslate2,
SentencePiece, PaddleOCR through ONNX Runtime, PDFium, and platform execution
providers. OCR uses DirectML on Windows and WebGPU/Vulkan on Linux, with a safe
CPU fallback. The Flatpak routes file dialogs through XDG Desktop Portal and can
use the active GTK theme extension, so KDE sessions receive
their portal dialogs and the matching Breeze GTK styling when that extension
is installed.

Word Hunter data is stored as individual YAML record files; small internal UI
state and recovery journals remain JSON. The application does not use SQLite.
The built-in scheduler is Word Hunter's own
implementation inspired by published SM-2 and FSRS concepts, not the official
FSRS library or the proprietary SuperMemo application.

The shared WebView UI is an explicit architecture choice for feature and
accessibility parity across desktop and Pocket. TypeScript owns DOM rendering and
latency-sensitive interaction state. Rust owns storage merge/recovery, parsing,
local HTTP validation, and desktop OCR, while the Android adapter owns SAF and
platform PDF boundaries. CPU-heavy frontend statistics use workers and explicit
caches instead of moving DOM work across the bridge.

The project license is in `LICENSE`. Principal native components, model sources,
service integrations, exact source links, and redistribution terms are listed in
`THIRD-PARTY-NOTICES.md`. Full license texts for the locked Rust dependency
graphs are generated into `THIRD-PARTY-LICENSES.html` and
`OCR-THIRD-PARTY-LICENSES.html`; all four files are included in release packages.
After changing either Rust lockfile, install `cargo-about` and refresh the
reports with `./scripts/update-third-party-licenses.sh`.

## License

Word Hunter is licensed under `AGPL-3.0-or-later`.

Closed-source commercial derivative use requires a separate written commercial
license. See `COMMERCIAL-LICENSE.md` for details.

## Development note

Much of the frontend was developed with AI assistance. I am not a frontend
developer; Word Hunter grew from scripts I had used for years into an app I use
every day. The goal is to keep it free, useful, and independent of mandatory
cloud accounts or paid services. Feedback, bug reports, and contributions are
welcome.
