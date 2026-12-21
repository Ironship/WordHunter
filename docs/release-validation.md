# Release validation

How the repository gate, packaging pipelines, and release artifact validation fit together.

## Validation Tiers

Run the repository gate before cutting release artifacts:

```bash
npm ci --ignore-scripts --no-audit --no-fund
./scripts/validate.sh
```

It checks whitespace, CSS and the complete TypeScript frontend, parses tracked
JSON and i18n locales, runs all Node tests,
checks Flatpak Cargo source and third-party license report drift, verifies Rust
formatting, runs both Rust test suites, and runs Clippy for both crates. Clippy
is required by CI and by default locally. A local diagnostic run can explicitly
omit it:

```bash
WORDHUNTER_VALIDATE_CLIPPY=0 ./scripts/validate.sh
```

The license drift check requires the generator version used by CI:

```bash
cargo install cargo-about --version 0.9.1 --locked --features cli
```

Use `WORDHUNTER_VALIDATE_LICENSES=0` only for a local diagnostic run where that
tool cannot be installed. CI sets both validation switches to `1`.

`.github/workflows/validate.yml` runs the repository gate for pull requests and
selected pushes. A separate required job sets up Java, the Android SDK/NDK, the
Android Rust target, and the pinned Tauri CLI, then runs `scripts/build.bat apk`.
This compiles the generated Gradle project, custom `MainActivity.kt`, Android
resources, and Rust library into a real debug APK.

Full release packages are deliberately kept out of the fast pull-request gate.
`.github/workflows/artifact-validation.yml` runs only when manually dispatched.
It rebuilds and validates:

- arm64 Android debug APK and release AAB file lists, ELF architecture, legal
  resources, and the absence of the desktop OCR runtime;
- x86_64 Windows portable ZIP and NSIS contents, native executables, OCR models,
  compiler runtime DLLs discovered by the build, and all
  legal reports;
- the Apple Silicon macOS DMG, app bundle, arm64 executable, ad-hoc signature,
  drag-to-Applications layout, and a launch smoke test;
- the x86_64 Flatpak ref, installed file list, native ELF architecture, OCR
  models, desktop metadata, and legal reports;
- x86_64 Linux AppImage and DEB installed file trees, native ELF architecture,
  OCR models and runtime, canonical desktop and
  AppStream metadata, Debian control fields, executable modes, and legal
  reports.

Every expected CI upload uses `if-no-files-found: error`. The Windows recipe
also fails if 7-Zip is unavailable or cannot read an archive; release archive
inspection is never silently skipped. `scripts/build-flatpak.sh` inspects the
completed bundle before reporting success. Native Linux packages are built on
Ubuntu 22.04, the oldest GitHub-hosted runner used by the release workflow with
WebKitGTK 4.1 development packages. `scripts/build-linux-native.sh` emits
`WordHunter-<version>-x86_64.AppImage` and
`word-hunter_<version>_amd64.deb`; the workflow reinspects both files before
uploading them. All AppImage assembly tools are staged under
`src-tauri/target/.tauri` from checksum-verified downloads, including scripts
from the exact pinned Tauri CLI revision.

A separate Ubuntu 22.04 container downloads the completed workflow artifact
without inheriting the build job's development packages. It validates the
desktop and AppStream files with upstream tools, rejects unresolved ELF
dependencies, runs the OCR helper, and starts the AppImage under
Xvfb before installing the DEB. It then runs Lintian, installs the DEB, repeats
the sidecar and GUI smoke tests, and removes the package.

Lintian errors remain release-blocking. The DEB ships three narrowly scoped
overrides for `freetype`, `lcms2`, and `openjpeg` detected inside the pinned
upstream PDFium shared library. The matching PDFium build and checksum are part
of the release recipe because Ubuntu 22.04 does not provide a compatible system
PDFium library. Missing package dependencies, changelog metadata, and
unstripped Word Hunter binaries are fixed by the recipe rather than overridden.

The workflow always uploads validated files as workflow artifacts. A manual
dispatch may additionally provide an existing draft `release_tag`; after every
platform job succeeds, a final GitHub-hosted job attaches all eight validated
files to that draft. This keeps release binaries off the maintainer's local
machine. The draft must target the exact commit selected for the workflow run.
Dispatches without a release tag do not attach or replace assets. Publishing
the draft does not rebuild the same artifacts a second time.

## Distribution Package Validation

Store-specific recipes have independent GitHub Actions checks so their tools
and target operating systems stay outside the normal repository gate:

`.github/workflows/packaging-validation.yml` consolidates every store recipe
into path-scoped jobs that run only when their own area changes:

- job `chocolatey` — package lifecycle on a disposable Windows runner;
- job `scoop` — manifest and portable-archive checks;
- job `snap` — builds a strict Snap from the pinned stable DEB, inspects its
  payload, installs it on the disposable Ubuntu runner, and performs a GUI
  smoke test;
- job `aur` — builds `wordhunter-bin` from the pinned stable AppImage in an
  Arch Linux container, inspects, installs, exercises tools and GUI, removes;
- job `nix` — builds the pinned AppImage wrapper at an exact `nixpkgs`
  revision, validates desktop metadata, and exercises OCR helper + GUI;
- job `flatpak` — full Flatpak build, inspection, and GUI smoke test.

A manual dispatch always runs every job. Every store recipe repackages an
asset of a published stable release and pins its checksum, so each job checks
the recipe against the version the recipe itself names, never against the
in-tree app version. A version bump therefore starts none of the Snap, AUR,
Nix, Scoop, or Chocolatey jobs, and those recipes move only after the release
is published (see Cutting a Release). The Flatpak job builds from source and
does run on a version bump.

The Snap, AUR, and Nix workflows are validation-only. They do not read store
credentials, reserve package names, publish releases, or claim that Word Hunter
is available from those catalogs. Store publication remains a separate manual,
account-gated maintainer step. A central Nixpkgs submission additionally requires
the upstream maintainer entry, policy checks, and human review described in the
packaging instructions.

## Cutting a Release

`scripts/release.mjs` performs both version bumps. It never rewrites tests.

Before tagging:

1. Write `docs/releases/<version>.md` from `docs/releases/TEMPLATE.md`; it is
   the GitHub release body.
2. For a stable release, write a notes file with `whatsNew` for every locale
   (without the version prefix), the AppStream `highlights`, optional
   `debian` bullets, and the `fastlane` changelog text. A release candidate
   can omit it.
3. Run `node scripts/release.mjs prepare <version> --notes <file>`. It moves
   the manifests, the `word-hunter` entry of `Cargo.lock` (only that entry),
   the Android versionCode, the locales, the legal files, AppStream, the
   Debian changelog, and the Play changelog, then runs
   `scripts/check-version-sinks.sh <version>`.
4. Run `./scripts/validate.sh`, merge with Validate green, create the draft
   release `WordHunter<version>` targeting that commit, and dispatch the
   artifact workflow with its `release_tag`.

After a stable release is published:

5. Run `node scripts/release.mjs pin-stores <version>`. It points the Snap,
   Scoop, Chocolatey, AUR, and Nix recipes at the published assets using the
   digests GitHub reports, and the packaging workflow validates them on push.
6. Update the channels outside this repository: the winget manifest
   (`Ironship.WordHunter` in `microsoft/winget-pkgs`), the Homebrew cask,
   `choco push`, the AUR push, and the Play Console upload.

## Android Version Code

Android builds derive `versionName` and `versionCode` from
`src-tauri/tauri.conf.json`. Accepted versions are `MAJOR.MINOR.PATCH` and
`MAJOR.MINOR.PATCH-rc.N`:

- `versionName` keeps the complete version, including `-rc.N`.
- The base is `MAJOR * 1000000 + MINOR * 1000 + PATCH`.
- Generation 1 adds a permanent `1000000` migration offset. This keeps builds
  monotonic after 1.0.10-rc.1/rc.2 were accidentally emitted with stable
  `1.0.10` metadata and `versionCode 100001099`.
- RC `versionCode` is `1000000 + base * 100 + N`, where `N` is 1 through 98.
- Stable `versionCode` is `1000000 + base * 100 + 99`, so the final build supersedes
  every release candidate for the same version.

Keep `MINOR` and `PATCH` below 1000. The build rejects values outside Android's
positive signed 32-bit application-version range. Do not use SemVer build
metadata for releases because Tauri's direct Android build does not map it to a
distinct version code.

Prerelease APK/AAB files are test artifacts and must not be submitted to a
stable store track. The GitHub update checker uses the stable-only
`releases/latest` endpoint, so publishing a GitHub prerelease does not prompt
users running a stable Word Hunter build.

The release workflow restores the protected Android keystore from GitHub
Secrets and requires both APK and AAB signing. The build verifies the APK
certificate fingerprint before upload so successive direct-download APKs remain
update-compatible. Local APK builds fall back to the machine's debug key unless
`WH_ANDROID_*` variables are supplied. Google Play publication still requires a
`scripts/build.bat play` run on a trusted Windows release environment.

## Google Play Publication

Play Store publication is manual by decision (issue #144 bullet 5): the
repository ships no upload automation. `scripts/build.bat play` produces the
signed release AAB — the protected keystore is restored from `WH_ANDROID_*`
variables and the APK certificate fingerprint is verified before upload — and
the upload itself happens in the Google Play Console.

To publish a stable release:

1. Run `scripts/build.bat play` on a trusted Windows release environment with
   the protected keystore (`WH_ANDROID_KEYSTORE_*`) and signing variables
   (`WH_ANDROID_REQUIRE_SIGNING=1`) configured.
2. Compare the certificate fingerprint printed by the build with the one shown
   for the app's signing key in the Play Console.
3. Open the Play Console, select the app, and use the Release dashboard to
   upload the AAB to the desired track.
4. Fill in the release notes; the `en-US` changelogs and the per-locale listing
   metadata under `fastlane/metadata/android/` are maintained in the
   repository and can be copied into the Play Console listing.
5. Review the rollout and publish. Google Play signing and acceptance remain
   store-side steps that CI cannot validate.

## Flatpak Cargo Sources

`flatpak/cargo-sources.json` is generated from both Rust lockfiles. After
changing `src-tauri/Cargo.lock` or `src-tauri/ocr-runner/Cargo.lock`, refresh it:

```bash
./scripts/update-flatpak-cargo-sources.sh
```

Review drift without rewriting the file:

```bash
./scripts/update-flatpak-cargo-sources.sh --check
```

The Flatpak manifest keeps remote archives versioned or commit-pinned with
SHA-256 checksums and limits the package to x86_64. Artifact validation requires
`flatpak`, `ostree`, and Node.js in addition to `flatpak-builder`.

## Third-Party Licenses

Release packages include Word Hunter's `LICENSE`, the native component summary
in `THIRD-PARTY-NOTICES.md`, and complete locked Rust dependency reports. After
either lockfile changes, regenerate and review them:

```bash
./scripts/update-third-party-licenses.sh --update
./scripts/update-third-party-licenses.sh --check
```

Generation is pinned to `cargo-about 0.9.1`; another generator version fails
instead of introducing formatting-only drift.

## Platform Constraints

Static tests validate recipes and policy, but they do not pretend to validate a
binary that was not built. Windows PE/NSIS validation runs on Windows, Android
Gradle compilation runs with the Android toolchain, and Flatpak OSTree file-list
validation runs on Linux. DMG validation runs on Apple Silicon macOS, mounts the
image, verifies its ad-hoc signature and architecture, and launches the packaged
application. AppImage and DEB validation also runs on Linux,
extracts each completed package, and starts both GUI payloads under Xvfb on a
clean runtime container. Installer launch behavior, WebView2 availability,
macOS Gatekeeper approval for the ad-hoc signature, Android device behavior,
Google Play
signing/acceptance, and interactive Flatpak/AppImage/DEB desktop integration
remain platform or store tests and require release hardware/accounts.

## Public CI trace and release gate

Releases before 1.2.0 were sometimes tagged while the validation workflow had
not run on the release commit. For every tagged release:

1. Push the release branch and wait for `validate.yml` to finish green on the
   exact commit that will be tagged (push to `feat/**`, `release/**` or `main`
   triggers it; a manual dispatch also works).
2. Confirm the commit has a successful check run (`gh api repos/Ironship/WordHunter/commits/<sha>/check-runs`).
3. Only then create the tag and draft release, and run `artifact-validation.yml`
   for the full package matrix.
4. Run `node scripts/release.mjs pin-stores <version>` after a stable release is
   published so README download links and store recipes move together. Beta and
   RC prereleases do not move the store recipes.

Related documents: `docs/releases/1.2.0-rc.1.md`, `docs/performance.md`,
`docs/support-matrix.md`, `docs/architecture.md`, `CONTRIBUTING.md`,
`SECURITY.md`.
