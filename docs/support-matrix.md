# Platform support matrix (D14)

Word Hunter is local-first. The table below is the authoritative overview of
what ships today; the in-app Help view shows the same limits under
**Compatibility**.

| Platform | Package(s) | Status | Notes |
| --- | --- | --- | --- |
| Windows 10/11 x64 | Installer (`.exe`), portable `.zip` | Supported | Full desktop feature set: scanned-PDF/image OCR, local Argus/CTranslate2 translator, Edge Neural TTS, local data directory selector. |
| macOS Apple Silicon | `.dmg` (aarch64) | Supported, ad-hoc signed | Not notarized with an Apple Developer ID; first launch needs **Open Anyway** in System Settings → Privacy & Security. |
| macOS Intel | — | Not supported | No x86_64 macOS artifact is built or validated. |
| iOS / iPadOS | — | Not supported | Word Hunter Pocket is Android-only. |
| Linux x86_64 | Flatpak bundle, AppImage, DEB | Supported | WebKitGTK 4.1 (≥ 2.40) is required. `poppler-utils` is needed for PDF page rendering; Calibre for MOBI/AZW. |
| Linux ARM64 | — | Not packaged | No ARM Linux artifact is built; build from source is untested. |
| Android arm64-v8a | Word Hunter Pocket APK | Supported (direct APK) | Text-layer PDFs, EPUB, TXT, subtitles. Scanned PDFs/images need desktop OCR first. Offline translator and LM Studio are desktop-only. |
| Android emulator/x86 | debug APKs | Development only | Not a supported end-user target. |
| F-Droid | — | Pending | Packaging request [fdroid/rfp#4109](https://gitlab.com/fdroid/rfp/-/work_items/4109) is still waiting for review. |

## Optional external tools (not bundled)

| Tool | Used for | Fallback when missing |
| --- | --- | --- |
| `yt-dlp` | YouTube subtitle import | Feature reports the missing tool; manual subtitle files still import. |
| Calibre (`ebook-convert`) | MOBI/AZW import | Other formats import normally. |
| `poppler-utils` / PDFium | PDF page rendering on Linux | Text-layer PDFs remain readable; page images/OCR need the tooling. |
| PaddleOCR model files | OCR for languages outside Chinese/English/Japanese | Add the matching model under `src-tauri/ocr-runtime/models/` (see its README); the import panel warns when the current learning language is not covered. |

## Release signing and trust

- Windows packages are built by the Windows packaging recipe; Android release APKs/AABs are signed by the project keystore in CI.
- macOS DMG is ad-hoc signed only (not notarized).
- Every release includes `LICENSE`, `THIRD-PARTY-NOTICES.md` and generated third-party license reports.
