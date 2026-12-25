# Word Hunter Third-Party Notices

This document describes the principal third-party technologies used or
distributed by Word Hunter 1.3.0. Word Hunter itself is licensed under
AGPL-3.0-or-later; the complete license is distributed as `LICENSE`.

The exact Rust dependency license texts generated from the locked dependency
graphs are distributed as:

- `THIRD-PARTY-LICENSES.html` for the main application.
- `OCR-THIRD-PARTY-LICENSES.html` for the OCR helper.

The corresponding source for this release, including build instructions and
lockfiles, is available at:

https://github.com/Ironship/WordHunter/tree/WordHunter1.3.0

## Application Platform

| Technology | Use | License / terms | Source |
| --- | --- | --- | --- |
| Rust | Application backend and native libraries | Apache-2.0 OR MIT | https://www.rust-lang.org/ |
| Tauri 2 | Desktop and Android application shell | Apache-2.0 OR MIT | https://github.com/tauri-apps/tauri |
| HTML, CSS, TypeScript | Shared user interface | Web standards; Word Hunter code is AGPL-3.0-or-later | https://github.com/Ironship/WordHunter |
| AndroidX and Material Components | Android application integration and controls | Apache-2.0 | https://source.android.com/ and https://github.com/material-components/material-components-android |
| Microsoft Edge WebView2 | Windows system WebView and loader | Microsoft Edge WebView2 SDK license; loader sources use the repository's stated license | https://github.com/MicrosoftEdge/WebView2Samples and https://developer.microsoft.com/microsoft-edge/webview2/ |
| WebKitGTK and GTK | Linux WebView and desktop toolkit | LGPL-2.1-or-later for the principal libraries; supplied by the system, Flatpak runtime, or AppImage payload | https://webkitgtk.org/ and https://www.gtk.org/ |
| Android System WebView | Android WebView runtime | Supplied by the Android system | https://developer.android.com/reference/android/webkit/WebView |
| Inter | Bundled interface font (fonts/inter-*.woff2, variable, latin/latin-ext/cyrillic subsets) | SIL Open Font License 1.1; copyright Rasmus Andersson | https://github.com/rsms/inter |
| Atkinson Hyperlegible | Bundled reader font (fonts/atkinson-hyperlegible-*.woff2) | SIL Open Font License 1.1; copyright Braille Institute of America | https://www.brailleinstitute.org/freefont/ and https://github.com/googlefonts/atkinson-hyperlegible |
| OpenDyslexic | Bundled reader font for dyslexia support (fonts/opendyslexic-*.woff2) | SIL Open Font License 1.1 with font-specific reserved names; copyright OpenDyslexic contributors | https://opendyslexic.org/ and https://github.com/antijingoist/opendyslexic |
| Pixelify Sans | Bundled optional Pixel Art theme font (fonts/pixelify-sans-*.woff2, variable, latin/latin-ext/cyrillic subsets) | SIL Open Font License 1.1; copyright The Pixelify Sans Project Authors | https://github.com/google/fonts/tree/main/ofl/pixelifysans |

## Translation, PDF, and OCR

| Component | Version / source | License / terms |
| --- | --- | --- |
| CTranslate2 | 4.6.0, https://github.com/OpenNMT/CTranslate2/tree/v4.6.0 | MIT |
| ctranslate2-rs bindings | Locked Rust packages and local patches | MIT; exact package notices are in `THIRD-PARTY-LICENSES.html` |
| slimt (Mozilla / Bergamot) | Pinned commit `fdc0f987` (with SentencePiece, ruy, cpuinfo) for Android offline translation, https://github.com/DavidVentura/slimt | MPL-2.0 / Apache-2.0 / MIT |
| SentencePiece | 0.2.0 / BrowserMT source used by `sentencepiece-sys` and `slimt-sys` | Apache-2.0 |
| oar-ocr | 0.12.0, https://github.com/GreatV/oar-ocr | Apache-2.0 |
| MNN | 3.6.2, https://github.com/alibaba/MNN/tree/3.6.2 (Android on-device OCR runtime) | Apache-2.0 |
| PaddleOCR | Model architecture and upstream project (PP-OCRv5 / PP-OCRv6 / PP-DocLayoutV4), https://github.com/PaddlePaddle/PaddleOCR | Apache-2.0 |
| PP-OCRv6 & Metrika Cyrillic ONNX models | Bundled `PP-OCRv6_small` (PaddlePaddle/Hugging Face) + Metrika Cyrillic (`metrika-labs`) + optional `PP-OCRv6_medium` / `PP-DocLayoutV4` downloads (SHA-256-pinned) | Apache-2.0 |
| PP-OCRv5 & PP-OCRv6 MNN models (Android) | On-demand SHA-256-verified `.mnn` packs for Android Pocket (RapidOCR / PaddleOCR) | Apache-2.0 |
| PP-OCRv5 Greek recognizer (`el`) | RapidAI/RapidOCR v3.6.0 on ModelScope (SHA-256-pinned in the prepare scripts) | Apache-2.0; upstream model project https://github.com/RapidAI/RapidOCR |
| ONNX Runtime | Bundled via `ort` 2.0.0-rc.15 (`oar-ocr`) | MIT; upstream third-party notices: https://github.com/microsoft/onnxruntime/blob/main/ThirdPartyNotices.txt |
| Dawn WebGPU runtime | Bundled with ONNX Runtime WebGPU on Linux | BSD-3-Clause; https://dawn.googlesource.com/dawn/+/refs/heads/main/LICENSE |
| PDFium | Chromium build 7920 from pdfium-binaries | BSD-3-Clause for PDFium plus licenses of its bundled third-party components; source notice: https://pdfium.googlesource.com/pdfium/+/refs/heads/main/LICENSE |
| DirectML | Windows OCR execution provider | Microsoft Software License Terms for DirectML; https://www.nuget.org/packages/Microsoft.AI.DirectML/1.15.4/license |

The model and native-runtime URLs and SHA-256 checksums used for release builds
are pinned in `src-tauri/ocr-runtime/prepare-runtime.ps1`,
`src-tauri/ocr-runtime/prepare-runtime.sh`, `native/src/desktop_ocr_models.rs`,
`native/src/android_ocr.rs`, `scripts/build-linux-native.sh`, and
`com.wordhunter.app.yml`.

## Linux Packaging Tools

The AppImage is assembled with Tauri's pinned AppRun, linuxdeploy, and
linuxdeploy GTK, GStreamer, and AppImage output plugins. Their immutable source
revisions or release URLs and SHA-256 checksums are recorded in
`scripts/build-linux-native.sh`. These build-time tools are not installed by
the AppImage or DEB.

## Windows Compiler Runtimes

Windows packages can contain runtime DLLs required by the compiler used for the
release build. GNU/MinGW runtime libraries retain their upstream licenses and
runtime exceptions. Microsoft Visual C++ runtime libraries are redistributed
under the Microsoft Visual Studio licensing terms. The packaging script copies
only DLLs imported by the produced executables and validates their presence.

## Online Services and Data Sources

Word Hunter can contact Project Gutenberg/Gutendex, MediaWiki APIs (including
Wikipedia and Wikisource), YouGlish, DeepL, Google Translate endpoints, or a
user-configured local LM Studio server when the user invokes the related
feature. These services are not distributed as part of Word Hunter and remain
subject to their own terms and content licenses.

## Scheduling Algorithms

The application contains its own scheduling code inspired by published SM-2
and FSRS concepts. It does not bundle the proprietary SuperMemo application or
the official FSRS library.

## Reporting Omissions

If an attribution or license notice is incomplete, report it at:

https://github.com/Ironship/WordHunter/issues
