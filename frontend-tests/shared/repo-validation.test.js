import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { parseSimpleYaml } from "../../scripts/inspect-artifact.mjs";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");

function filesBelow(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const child = new URL(`${entry.name}${entry.isDirectory() ? "/" : ""}`, directory);
    return entry.isDirectory() ? filesBelow(child) : [child];
  });
}

function activeShellLines(source) {
  const lines = [];
  let pending = "";
  for (const raw of source.split(/\r?\n/)) {
    const trimmed = raw.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;
    pending += `${pending ? " " : ""}${trimmed.replace(/\\$/, "").trimEnd()}`;
    if (!trimmed.endsWith("\\")) {
      lines.push(pending);
      pending = "";
    }
  }
  if (pending) lines.push(pending);
  return lines;
}

function stepByName(job, name) {
  const step = job.steps.find((candidate) => candidate.name === name);
  assert.ok(step, `workflow job is missing step: ${name}`);
  return step;
}

describe("repository validation wiring", () => {
  it("runs required validation commands rather than matching comments", () => {
    const commands = activeShellLines(read("../../scripts/validate.sh"));

    for (const command of [
      "run git diff --check",
      "run node scripts/validate-json-i18n.mjs",
      "run npm run check:frontend",
      "run node --experimental-vm-modules --test frontend-tests/shared/*.test.js frontend-tests/desktop/*.test.js frontend-tests/android/*.test.js",
      "run ./scripts/update-flatpak-cargo-sources.sh --check",
      "run ./scripts/update-third-party-licenses.sh --check",
      "run cargo fmt --manifest-path src-tauri/Cargo.toml --all -- --check",
      "run cargo fmt --manifest-path src-tauri/ocr-runner/Cargo.toml --all -- --check",
      "run cargo test --locked --manifest-path src-tauri/Cargo.toml",
      "run cargo test --locked --manifest-path src-tauri/ocr-runner/Cargo.toml",
      "run cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-targets",
      "run cargo clippy --locked --manifest-path src-tauri/ocr-runner/Cargo.toml --all-targets",
    ]) {
      assert.ok(commands.includes(command), `validator does not execute: ${command}`);
    }
    assert.ok(commands.some((command) => command.includes('WORDHUNTER_VALIDATE_CLIPPY:-1')));
    assert.ok(commands.some((command) => command.includes('WORDHUNTER_VALIDATE_LICENSES:-1')));
    assert.ok(commands.some((command) => command.includes('git diff --check "$diff_base"..HEAD')));
    assert.ok(!commands.some((command) => command.startsWith("run_optional cargo clippy")));
  });

  it("parses CI policy and keeps expensive release packaging out of the PR workflow", () => {
    const workflow = parseSimpleYaml(read("../../.github/workflows/ci.yml"));
    const desktop = workflow.jobs["native-desktop"];
    const android = workflow.jobs["native-android"];
    const web = workflow.jobs["web-and-i18n"];

    assert.equal(workflow.permissions.contents, "read");
    assert.ok(workflow.on.pull_request !== undefined);
    assert.ok(workflow.on.push.branches.includes("main"));
    assert.deepEqual(Object.keys(workflow.jobs).sort(), ["native-android", "native-desktop", "web-and-i18n"]);
    for (const job of [desktop, android, web]) {
      assert.equal(job["runs-on"], "ubuntu-24.04");
    }

    const desktopCommands = desktop.steps.map((step) => step.run ?? "").join("\n");
    assert.ok(desktop.steps.some((step) => step.uses === "./.github/actions/setup-linux-native"));
    assert.ok(desktop.steps.some((step) => step.uses === "./.github/actions/setup-rust"));
    assert.match(desktopCommands, /git diff --check/);
    assert.match(desktopCommands, /cargo check --manifest-path native\/Cargo\.toml/);
    assert.match(desktopCommands, /cargo clippy --manifest-path native\/Cargo\.toml/);
    assert.doesNotMatch(desktopCommands, /package-windows|package-macos|package-linux|package-android|build-flatpak|tauri build/);

    assert.ok(android.steps.some((step) => step.uses === "./.github/actions/setup-android"));
    const androidRust = android.steps.find((step) => step.uses === "./.github/actions/setup-rust");
    assert.ok(androidRust, "native-android is missing setup-rust");
    assert.equal(androidRust.with.targets, "aarch64-linux-android");
    assert.match(
      android.steps.map((step) => step.run ?? "").join("\n"),
      /cargo check --manifest-path native\/Cargo\.toml --lib --target aarch64-linux-android/,
    );

    const nodeSetup = web.steps.find((step) => step.uses === "actions/setup-node@v4");
    assert.ok(nodeSetup, "web-and-i18n is missing actions/setup-node@v4");
    assert.equal(nodeSetup.with["node-version"], "22");
    assert.equal(nodeSetup.with.cache, "npm");
    const webCommands = web.steps.map((step) => step.run ?? "").join("\n");
    assert.match(webCommands, /npm ci --ignore-scripts --no-audit --no-fund/);
    assert.match(webCommands, /validate-json-i18n\.mjs/);
    assert.match(webCommands, /npm run check:frontend/);
    assert.match(webCommands, /--test/);
  });

  it("persists the derived AUR app version for every later workflow step", () => {
    const workflow = parseSimpleYaml(read("../../.github/workflows/packaging.yml"));
    const script = read("../../.github/scripts/validate-aur.sh");
    const aur = workflow.jobs.aur;

    assert.equal(aur.container.image, "archlinux:base-devel");
    assert.ok(
      aur.steps.some((step) => step.run?.includes("./.github/scripts/validate-aur.sh")),
      "packaging aur job does not invoke validate-aur.sh",
    );
    assert.match(script, /packaging\/aur\/PKGBUILD/);
    assert.match(script, /makepkg --printsrcinfo/);
    assert.match(script, /\.SRCINFO/);
    assert.match(script, /sha256sum/);
    assert.match(script, /smoke-gui\.sh/);
    assert.doesNotMatch(script, /309dcae/);
  });

  it("parses the manually dispatched release matrix and requires each artifact", () => {
    const workflow = parseSimpleYaml(read("../../.github/workflows/release.yml"));

    assert.equal(workflow.permissions.contents, "read");
    assert.equal(workflow.on.schedule, undefined);
    assert.equal(workflow.on.release, undefined);
    assert.ok(workflow.on.workflow_dispatch !== undefined);
    assert.ok(Array.isArray(workflow.on.push?.tags) && workflow.on.push.tags.length > 0);
    assert.deepEqual(Object.keys(workflow.jobs).sort(), [
      "android",
      "linux",
      "macos",
      "preflight",
      "publish",
      "windows",
    ]);

    const preflight = workflow.jobs.preflight;
    assert.equal(preflight.permissions.contents, "write");
    const preflightCheck = preflight.steps.find((step) => step.id === "check");
    assert.ok(preflightCheck, "preflight is missing check step");
    assert.match(preflightCheck.run, /isDraft/);
    assert.match(preflightCheck.run, /isPrerelease/);
    assert.match(preflightCheck.run, /\$EXPECTED_SHA/);
    assert.match(preflightCheck.run, /gh release create/);

    const platformScripts = {
      windows: /native\/scripts\/package-windows\.ps1/,
      macos: /native\/scripts\/package-macos\.sh/,
      linux: /native\/scripts\/package-linux\.sh/,
      android: /native\/scripts\/package-android\.sh/,
    };
    for (const [name, scriptPattern] of Object.entries(platformScripts)) {
      const job = workflow.jobs[name];
      assert.equal(job.needs, "preflight");
      assert.match(job.steps.map((step) => step.run ?? "").join("\n"), scriptPattern);
      const upload = job.steps.find((step) => step.uses === "actions/upload-artifact@v4");
      assert.ok(upload, `${name} does not upload its artifact`);
      assert.equal(upload.with["if-no-files-found"], "error");
    }

    const linuxSmoke = stepByName(workflow.jobs.linux, "Smoke-test DEB and AppImage").run;
    assert.match(linuxSmoke, /apt-get install[\s\S]*smoke-gui\.sh[\s\S]*wordhunter-native/);
    assert.match(linuxSmoke, /APPIMAGE_EXTRACT_AND_RUN=1[\s\S]*smoke-gui\.sh[\s\S]*APPIMAGE_FILE/);

    const signingStep = stepByName(workflow.jobs.android, "Restore Android signing key");
    assert.equal(signingStep.env.KEYSTORE_BASE64, "${{ secrets.WH_ANDROID_KEYSTORE_BASE64 }}");
    assert.match(signingStep.run, /openssl pkcs12/);
    assert.match(signingStep.run, /WH_ANDROID_EXPECTED_CERT_SHA256=\$CERT_SHA/);
    assert.doesNotMatch(signingStep.run, /WH_ANDROID_EXPECTED_CERT_SHA256=b3b8336e/);

    const publish = workflow.jobs.publish;
    assert.deepEqual(publish.needs, ["preflight", "windows", "macos", "linux", "android"]);
    assert.equal(publish.permissions.contents, "write");
    const download = publish.steps.find((step) => step.uses === "actions/download-artifact@v4");
    assert.ok(download, "publish is missing actions/download-artifact@v4");
    assert.equal(download.with.pattern, "native-*");
    assert.equal(download.with["merge-multiple"], true);
    const publishRun = stepByName(publish, "Verify assets, generate SHA256SUMS.txt, and upload").run;
    assert.match(publishRun, /SHA256SUMS\.txt/);
    assert.match(publishRun, /gh release upload[\s\S]*--clobber/);
    assert.match(
      publishRun,
      /needs\.windows\.result[\s\S]*needs\.macos\.result[\s\S]*needs\.linux\.result[\s\S]*needs\.android\.result[\s\S]*--draft=false/,
    );
  });

  it("keeps the macOS package native, ad-hoc signed, and artifact-validated", () => {
    const config = JSON.parse(read("../../src-tauri/tauri.macos.conf.json"));
    const buildScript = read("../../scripts/build-macos.sh");
    const platform = read("../../src-tauri/src/platform/mod.rs");

    assert.deepEqual(config.bundle.targets, ["dmg"]);
    assert.equal(config.bundle.licenseFile, "../LICENSE");
    assert.equal(config.bundle.macOS.signingIdentity, "-");
    assert.equal(config.bundle.macOS.minimumSystemVersion, "11.0");
    assert.match(platform, /target_os = "macos"/);
    assert.match(buildScript, /--target aarch64-apple-darwin/);
    assert.match(buildScript, /hdiutil verify/);
    assert.match(buildScript, /for attempt in 1 2 3/);
    assert.match(buildScript, /hdiutil attach -mountrandom \/tmp -readonly -noverify -noautoopen -nobrowse/);
    assert.match(buildScript, /hdiutil detach "\$device"/);
    assert.match(buildScript, /codesign --verify --deep --strict/);
    assert.match(buildScript, /kill -0 "\$app_pid"/);
    assert.match(buildScript, /release_version="\$\{package_version\/\+\/\.\}"/);
    assert.match(buildScript, /WordHunter-\$\{release_version\}-aarch64\.dmg/);
  });

  it("keeps the Android webview URL out of the config (the runtime override is the single source of truth)", () => {
    const source = read("../../src-tauri/tauri.android.conf.json");
    const androidConfig = JSON.parse(source);
    const android = read("../../src-tauri/src/platform/android.rs");

    // The window must stay declared (android.rs builds it from this config),
    // but the URL is decided at runtime: the backend binds a port with a
    // fallback range and android.rs overrides the window URL before building.
    assert.equal(androidConfig.app.windows.length, 1);
    assert.equal(androidConfig.app.windows[0].create, false);
    assert.doesNotMatch(source, /"url"\s*:/);
    assert.doesNotMatch(source, /127\.0\.0\.1:\d+|localhost:\d+|3861\d/);
    assert.match(android, /ANDROID_SERVER_PORT/);
    assert.match(android, /WebviewUrl::External/);
  });

  it("opens external URLs on Windows without passing them through cmd.exe", () => {
    const cargo = read("../../src-tauri/Cargo.toml");
    const handlers = read("../../src-tauri/src/handlers.rs");
    const rustSources = filesBelow(new URL("../../src-tauri/src/", import.meta.url))
      .filter((file) => file.pathname.endsWith(".rs"))
      .map((file) => readFileSync(file, "utf8"))
      .join("\n");

    assert.match(cargo, /open = \{ version = "5", features = \["shellexecute-on-windows"\] \}/);
    assert.match(handlers, /open::that_detached\(url\)/);
    assert.doesNotMatch(rustSources, /open::(?:that|with)\(/);
    assert.doesNotMatch(rustSources, /open::(?:that|with)_in_background\(/);
  });

  it("keeps the TypeScript build pinned, explicit, and outside source assets", () => {
    const packageJson = JSON.parse(read("../../package.json"));
    const lockfile = JSON.parse(read("../../package-lock.json"));
    const tsconfig = JSON.parse(read("../../tsconfig.json"));
    const stylelint = read("../../stylelint.config.mjs");
    const gitignore = read("../../.gitignore");
    const flatpak = parseSimpleYaml(read("../../com.wordhunter.app.yml"));
    const unixBuilds = [
      read("../../scripts/build-macos.sh"),
      read("../../scripts/build-flatpak.sh"),
      read("../../scripts/build-linux-native.sh"),
    ];

    assert.equal(packageJson.private, true);
    assert.equal(packageJson.type, "module");
    assert.deepEqual(lockfile.packages[""].devDependencies, packageJson.devDependencies);
    assert.equal(lockfile.lockfileVersion, 3);
    for (const version of Object.values(packageJson.devDependencies)) assert.match(version, /^\d+\.\d+\.\d+$/);
    assert.equal(tsconfig.compilerOptions.rootDir, "src/web");
    assert.equal(tsconfig.compilerOptions.outDir, "dist/web");
    assert.equal(tsconfig.compilerOptions.noEmitOnError, true);
    assert.equal(tsconfig.compilerOptions.strict, true);
    assert.equal(tsconfig.compilerOptions.noImplicitAny, true);
    assert.equal(tsconfig.compilerOptions.strictNullChecks, false);
    assert.ok(tsconfig.include.includes("src/web/**/*.ts"));
    assert.equal(packageJson.scripts["build:frontend"], "node scripts/build-frontend.mjs");
    assert.equal(packageJson.scripts["check:ts"], "tsc --project tsconfig.json --noEmit");
    for (const suite of ["frontend", "shared", "desktop", "android"]) {
      const command = packageJson.scripts[`test:${suite}`];
      assert.match(command, /^npm run build:frontend && node --experimental-vm-modules --test /);
    }
    assert.match(packageJson.scripts["test:frontend"], /frontend-tests\/shared\/\*\.test\.js/);
    assert.match(packageJson.scripts["test:frontend"], /frontend-tests\/desktop\/\*\.test\.js/);
    assert.match(packageJson.scripts["test:frontend"], /frontend-tests\/android\/\*\.test\.js/);
    assert.doesNotMatch(packageJson.scripts["check:frontend"], /--fix|postcss|sass/);
    assert.doesNotMatch(packageJson.scripts["lint:css"], /--fix|--cache|--output-file/);
    for (const build of unixBuilds) {
      assert.match(
        build,
        /if \[\[ ! -f node_modules\/typescript\/bin\/tsc \|\| ! -f node_modules\/esbuild\/lib\/main\.js \]\]; then/,
      );
    }
    assert.match(stylelint, /postcss-html/);
    assert.match(gitignore, /^node_modules\/$/m);
    const source = flatpak.modules[0].sources.find((item) => item.type === "dir");
    assert.ok(source.skip.includes("node_modules"));
  });

  it("ships compiled JavaScript plus the runtime bundle and rejects stale native frontend builds", () => {
    const sourceFiles = filesBelow(new URL("../../src/web/", import.meta.url));
    const outputFiles = filesBelow(new URL("../../dist/web/", import.meta.url));
    const buildScript = read("../../scripts/build-frontend.mjs");
    const rustBuild = read("../../src-tauri/build.rs");
    const sourceModules = sourceFiles.filter((file) => file.pathname.endsWith(".ts"));
    const outputModules = outputFiles.filter((file) => file.pathname.endsWith(".js"));
    const runtimeBundles = outputModules.filter((file) => file.pathname.endsWith("/js/app.bundle.js"));

    assert.ok(sourceModules.length > 0);
    assert.equal(sourceFiles.filter((file) => file.pathname.endsWith(".js")).length, 0);
    assert.equal(runtimeBundles.length, 1);
    assert.equal(outputModules.length, sourceModules.length + runtimeBundles.length);
    assert.equal(outputFiles.filter((file) => file.pathname.endsWith(".ts")).length, 0);
    for (const html of [read("../../src/web/index.html"), read("../../src/web/templates/translator-popup.html")]) {
      assert.doesNotMatch(html, /<script>[^]*?<\/script>/i);
      assert.doesNotMatch(html, /\son[a-z]+=/i);
    }
    assert.match(read("../../dist/web/.wordhunter-build.sha256"), /^[0-9a-f]{64}\s*$/);
    assert.match(buildScript, /\.web-build-\$\{process\.pid\}/);
    assert.match(buildScript, /await rename\(temporaryDir, outputDir\)/);
    assert.match(rustBuild, /compiled frontend is stale/);
    assert.match(rustBuild, /frontend_source_hash/);
  });

  it("validates HTML and derives every cache stamp and inline script from reviewed templates", () => {
    const packageJson = JSON.parse(read("../../package.json"));
    const buildScript = read("../../scripts/build-frontend.mjs");
    const buildHash = read("../../dist/web/.wordhunter-build.sha256").trim();
    const expectedStamp = buildHash.slice(0, 12);
    const builtHtml = [read("../../dist/web/index.html"), read("../../dist/web/templates/translator-popup.html")];
    const builtStyles = read("../../dist/web/styles.css");
    const localAssetUrls = builtHtml
      .flatMap((html) => [...html.matchAll(/\b(?:src|href)="([^"]+)"/gi)].map((match) => match[1]))
      .filter((url) => url.trim() !== "" && !/^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i.test(url));
    const references = localAssetUrls.map((url) => new URLSearchParams(url.split("?", 2)[1] || "").get("v"));

    assert.equal(packageJson.scripts["lint:html"], "html-validate \"src/web/**/*.html\"");
    assert.match(packageJson.scripts["check:frontend"], /npm run lint:html/);
    assert.match(read("../../.htmlvalidate.json"), /html-validate:recommended/);
    assert.ok(references.length > 4, localAssetUrls.join(", "));
    assert.ok(references.every(Boolean), localAssetUrls.join(", "));
    assert.deepEqual([...new Set(references)], [expectedStamp]);
    assert.ok(builtHtml.some((html) => html.includes('src=""')));

    const bootstrapTemplate = read("../../src-tauri/templates/bootstrap.js");
    const popupTemplate = read("../../src-tauri/templates/popup-escape.js");
    const handlers = read("../../src-tauri/src/handlers.rs");
    const popup = read("../../src-tauri/src/popup.rs");
    assert.match(bootstrapTemplate, /__WH_TOKEN_JSON__/);
    assert.match(bootstrapTemplate, /__WH_SNAPSHOT_JSON__/);
    assert.match(popupTemplate, /__WH_CLOSE_URL_JSON__/);
    assert.match(handlers, /include_str!\("\.\.\/templates\/bootstrap\.js"\)/);
    assert.match(popup, /include_str!\("\.\.\/templates\/popup-escape\.js"\)/);
    assert.doesNotMatch(handlers, /window\.__qtBridge|window\.fetch = function/);
    assert.doesNotMatch(popup, /window\.addEventListener/);
  });

  it("uses a real HTML parser that rejects malformed markup", async () => {
    const { HtmlValidate } = await import("html-validate");
    const validator = new HtmlValidate();
    const report = await validator.validateString(
      '<!DOCTYPE html><html><body><div id="same"><span></div><div id="same"></div></body></html>',
      "malformed.html",
    );
    const ruleIds = report.results.flatMap((result) => result.messages.map((message) => message.ruleId));
    assert.equal(report.valid, false);
    assert.ok(ruleIds.includes("close-order") || ruleIds.includes("no-dup-id"), ruleIds.join(", "));
  });

  it("validates the Snap recipe against its own published release digest", () => {
    const snapcraft = read("../../snap/snapcraft.yaml");
    const workflow = parseSimpleYaml(read("../../.github/workflows/packaging.yml"));
    const script = read("../../.github/scripts/validate-snap.sh");
    const version = snapcraft.match(/^version: '([^']+)'$/m)?.[1];

    assert.ok(version, "snapcraft.yaml needs a quoted top-level version");
    assert.match(
      snapcraft,
      new RegExp(`releases/download/WordHunter${version}/word-hunter_${version}_amd64\\.deb`, "m"),
    );
    const snapSteps = workflow.jobs.snap.steps.map((step) => step.run ?? "").join("\n");
    assert.match(snapSteps, /\.\/\.github\/scripts\/validate-snap\.sh --verify-source/);
    assert.match(snapSteps, /\.\/\.github\/scripts\/validate-snap\.sh --test/);
    // A version bump must not read from tauri.conf.json instead of snapcraft.yaml.
    assert.match(script, /snap\/snapcraft\.yaml/);
    assert.doesNotMatch(script, /tauri\.conf\.json/);
    assert.match(script, /api\.github\.com\/repos\/Ironship\/WordHunter\/releases\/tags/);
    assert.match(script, /asset\?\.digest/);
    assert.match(script, /smoke-gui\.sh/);
  });

  it("keeps reviewable docs tracked while generated runtime payloads stay ignored", () => {
    const gitignore = read("../../.gitignore");
    const docs = read("../../docs/release-validation.md");

    assert.doesNotMatch(gitignore, /^docs\/\*\.md$/m);
    assert.doesNotMatch(gitignore, /^docs\/\*\/\*\.md$/m);
    assert.doesNotMatch(gitignore, /^src-tauri\/ocr-runner\/Cargo\.lock$/m);
    assert.match(docs, /WORDHUNTER_VALIDATE_CLIPPY=0/);
    assert.match(docs, /artifact-validation\.yml/);
  });

  it("keeps every id in index.html and translator-popup.html unique (regression: duplicate edit-book-title broke the Edit Book modal)", () => {
    for (const path of ["../../src/web/index.html", "../../src/web/templates/translator-popup.html"]) {
      const html = read(path);
      const ids = [...html.matchAll(/\bid="([^"]+)"/g)].map((match) => match[1]);
      const duplicates = ids.filter((id, index) => ids.indexOf(id) !== index);
      assert.deepEqual([...new Set(duplicates)], [], `duplicate id(s) in ${path}: ${[...new Set(duplicates)].join(", ")}`);
    }
  });

  // Ids created at runtime by TypeScript (audited; #127 P1 ports the static
  // dialogs into TS renderers that run before cacheElements()). Any id
  // referenced from TS but absent here must exist in src/web/index.html.
  const TS_CREATED_IDS = new Set([
    "graph-due", // graphs/charts.ts (canvas)
    "graph-status", // graphs/charts.ts (canvas)
    "vocab-progress", // graphs container id (views/graphs.ts)
    "graphs-loading", // graphs/helpers.ts (busy overlay)
    "import-loading", // events/book-import.ts (busy overlay)
    "unsaved-confirm-dialog", // dialog-backdrop.ts
    "youglish-widget-in-modal", // youglish modal widget host
    "graph-vocab-progress", // graphs/charts.ts (canvas)
    "page-jump-input", // reader/pagination.ts (page-jump bar)
    "review-chart-canvas", // vocabulary/review-chart.ts (innerHTML)
    "review-heatmap", // vocabulary/review-chart.ts (innerHTML)
    "review-session-summary-done", // vocabulary/review-card.ts (innerHTML)
    "translator-download-prompt", // views/translator.ts (innerHTML)
    "data-folder-confirm-dialog", // events/settings.ts (dialog.id)
    "export-progress-eta", // sync-actions.ts (innerHTML)
    "export-progress-fill", // sync-actions.ts (innerHTML)
    "export-progress-text", // sync-actions.ts (innerHTML)
    "ocr-cancel", // events/book-import.ts (innerHTML)
    "ocr-progress-eta", // events/book-import.ts (innerHTML)
    "ocr-progress-text", // events/book-import.ts (innerHTML)
    "ocr-whole-book-confirm", // events/book-import.ts (dialog.id)
    "pocket-pdf-scan-warning", // events/book-import.ts (dialog.id)
    "reader-bookmarks-dialog", // reader/bookmarks.ts (renderBookmarksDialog)
    "reader-bookmark-form", // reader/bookmarks.ts (renderBookmarksDialog)
    "reader-bookmark-label", // reader/bookmarks.ts (renderBookmarksDialog)
    "reader-bookmark-submit", // reader/bookmarks.ts (renderBookmarksDialog)
    "reader-bookmark-cancel-edit", // reader/bookmarks.ts (renderBookmarksDialog)
    "reader-bookmark-list", // reader/bookmarks.ts (renderBookmarksDialog)
    "reader-bookmarks-close", // reader/bookmarks.ts (renderBookmarksDialog)
    "move-book-dialog", // events/move-book.ts (renderMoveBookDialog)
    "move-book-title", // events/move-book.ts (renderMoveBookDialog)
    "move-book-select", // events/move-book.ts (renderMoveBookDialog)
    "move-book-cancel", // events/move-book.ts (renderMoveBookDialog)
    "move-book-confirm", // events/move-book.ts (renderMoveBookDialog)
    "delete-book-dialog", // views/library.ts (renderDeleteBookDialog)
    "delete-book-title", // views/library.ts (renderDeleteBookDialog)
    "delete-book-message", // views/library.ts (renderDeleteBookDialog)
    "delete-book-cancel", // views/library.ts (renderDeleteBookDialog)
    "delete-book-confirm", // views/library.ts (renderDeleteBookDialog)
    "library-heading", // views/library.ts (renderLibraryPanel)
    "library-filters-toggle", // views/library.ts (renderLibraryPanel)
    "library-filters", // views/library.ts (renderLibraryPanel)
    "library-search", // views/library.ts (renderLibraryPanel)
    "level-filter", // views/library.ts (renderLibraryPanel)
    "library-archive-filter", // views/library.ts (renderLibraryPanel)
    "library-sort", // views/library.ts (renderLibraryPanel)
    "library-sort-reverse", // views/library.ts (renderLibraryPanel)
    "library-import-toggle", // views/library.ts (renderLibraryPanel)
    "book-list", // views/library.ts (renderLibraryPanel)
    "library-sidebar-resizer", // views/library.ts (renderLibraryPanel)
    "update-dialog", // update-checker.ts (renderUpdateDialog)
    "update-title", // update-checker.ts (renderUpdateDialog)
    "update-message", // update-checker.ts (renderUpdateDialog)
    "update-dismiss", // update-checker.ts (renderUpdateDialog)
    "update-skip", // update-checker.ts (renderUpdateDialog)
    "update-disable", // update-checker.ts (renderUpdateDialog)
    "update-open", // update-checker.ts (renderUpdateDialog)
    "toast", // toast.ts (renderToast)
    "toast-message", // toast.ts (renderToast)
    "language-onboarding-dialog", // onboarding.ts (renderLanguageOnboardingDialog)
    "language-onboarding-title", // onboarding.ts (renderLanguageOnboardingDialog)
    "language-onboarding-done", // onboarding.ts (renderLanguageOnboardingDialog)
    "pref-locale-onboarding", // onboarding.ts (renderLanguageOnboardingDialog)
    "pref-learning-language-onboarding", // onboarding.ts (renderLanguageOnboardingDialog)
    "add-word-dialog", // events/word-editor.ts (renderAddWordDialog)
    "add-word-dialog-title", // events/word-editor.ts (renderAddWordDialog)
    "add-word-input", // events/word-editor.ts (renderAddWordDialog)
    "add-article-input", // events/word-editor.ts (renderAddWordDialog)
    "add-translation-input", // events/word-editor.ts (renderAddWordDialog)
    "add-word-status-buttons", // events/word-editor.ts (renderAddWordDialog)
    "add-word-history", // events/word-editor.ts (renderAddWordDialog)
    "add-example-input", // events/word-editor.ts (renderAddWordDialog)
    "add-word-cancel", // events/word-editor.ts (renderAddWordDialog)
    "add-word-confirm", // events/word-editor.ts (renderAddWordDialog)
    "add-word-editing", // events/word-editor.ts (renderAddWordDialog)
    "argos-download-dialog", // events/settings.ts (renderArgosDownloadDialog)
    "argos-download-title", // events/settings.ts (renderArgosDownloadDialog)
    "argos-languages-list", // events/settings.ts (renderArgosDownloadDialog)
    "argos-download-cancel", // events/settings.ts (renderArgosDownloadDialog)
    "argos-download-confirm", // events/settings.ts (renderArgosDownloadDialog)
    "edit-book-dialog", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-title-heading", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-title", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-author", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-tags", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-level", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-cover-preview", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-cover-img", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-cover-clear", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-cover-dropzone", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-cover", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-text", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-text-counter", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-fmt-bold", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-fmt-italic", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-cancel", // book-actions/edit-modal.ts (renderEditBookDialog)
    "edit-book-save", // book-actions/edit-modal.ts (renderEditBookDialog)
    "import-panel", // events/book-import.ts (renderImportPanel)
    "import-form", // events/book-import.ts (renderImportPanel)
    "import-mode-select", // events/book-import.ts (renderImportPanel)
    "import-books-mode", // events/book-import.ts (renderImportPanel)
    "import-youtube-mode", // events/book-import.ts (renderImportPanel)
    "import-youtube-url", // events/book-import.ts (renderImportPanel)
    "import-youtube-load", // events/book-import.ts (renderImportPanel)
    "import-youtube-track", // events/book-import.ts (renderImportPanel)
    "import-youtube-status", // events/book-import.ts (renderImportPanel)
    "import-title", // events/book-import.ts (renderImportPanel)
    "import-author", // events/book-import.ts (renderImportPanel)
    "import-tags", // events/book-import.ts (renderImportPanel)
    "import-level", // events/book-import.ts (renderImportPanel)
    "import-text", // events/book-import.ts (renderImportPanel)
    "import-file", // events/book-import.ts (renderImportPanel)
    "import-cover", // events/book-import.ts (renderImportPanel)
    "import-cover-preview", // events/book-import.ts (renderImportPanel)
    "import-cover-img", // events/book-import.ts (renderImportPanel)
    "import-cover-clear", // events/book-import.ts (renderImportPanel)
    "import-cover-dropzone", // events/book-import.ts (renderImportPanel)
    "import-submit", // events/book-import.ts (renderImportPanel)
    "import-file-hint", // platform.ts (applyPlatformUi)
    "library-import-close", // platform.ts (bindPocketImportDrawer)
    "settings-view", // events/settings.ts (renderSettingsView)
    "pref-in-text-review", // events/settings.ts (renderSettingsView)
    "check-updates", // events/settings.ts (renderSettingsView)
    "ocr-gpu-status", // events/settings.ts (renderSettingsView)
    "pref-translation-provider", // platform.ts (getElementById literal)
  ]);

  it("keeps every byId target in dom.ts present in index.html or on the audited TS-created allowlist", () => {
    const domSource = read("../../src/web/js/dom.ts");
    const htmlIds = new Set([...read("../../src/web/index.html").matchAll(/\bid="([^"]+)"/g)].map((match) => match[1]));
    const byIdTargets = [...domSource.matchAll(/byId(?:<[^>]+>)?\("([^"]+)"\)/g)].map((match) => match[1]);
    const missing = [...new Set(byIdTargets.filter((id) => !htmlIds.has(id) && !TS_CREATED_IDS.has(id)))];
    assert.deepEqual(missing, [], `byId target(s) missing from index.html and allowlist: ${missing.join(", ")}`);
  });

  it("keeps every getElementById / querySelector('#id') literal in src/web/js present in index.html or on the audited TS-created allowlist", () => {
    const htmlIds = new Set([...read("../../src/web/index.html").matchAll(/\bid="([^"]+)"/g)].map((match) => match[1]));
    const missing = new Set();
    const tsSources = filesBelow(new URL("../../src/web/js/", import.meta.url)).filter((file) => file.pathname.endsWith(".ts"));
    for (const file of tsSources) {
      const source = readFileSync(file, "utf8");
      for (const match of source.matchAll(/getElementById\("([^"]+)"\)/g)) {
        if (!htmlIds.has(match[1]) && !TS_CREATED_IDS.has(match[1])) missing.add(match[1]);
      }
      for (const match of source.matchAll(/querySelector(?:All)?(?:<[^>]+>)?\(\s*["']#([A-Za-z0-9_-]+)["']\)/g)) {
        if (!htmlIds.has(match[1]) && !TS_CREATED_IDS.has(match[1])) missing.add(match[1]);
      }
    }
    assert.deepEqual([...missing].sort(), [], `id literal(s) missing from index.html and allowlist: ${[...missing].sort().join(", ")}`);
  });

  it("keeps the AppStream metainfo canonical in packaging/linux and mirrors it into flatpak", () => {
    const template = read("../../packaging/linux/com.wordhunter.app.metainfo.xml");
    const flatpak = read("../../flatpak/com.wordhunter.app.metainfo.xml");

    assert.match(
      template,
      /<launchable type="desktop-id">com\.wordhunter\.app\.desktop<\/launchable>/,
    );
    // The flatpak copy must be byte-identical to the packaging/linux template
    // (regression: drifted description and launchable) while both keep the
    // full release history the desktop contract pins (1.0.5~rc entries).
    assert.equal(flatpak, template);
    assert.match(flatpak, /<release version="1\.0\.10"/);
    // AppStream sorts `1.0.13-rc.5` after stable `1.0.13`, which makes the
    // release list invalid. Tilde keeps historical candidates below stable.
    assert.doesNotMatch(flatpak, /<release version="1\.0\.13-rc\./);
    assert.match(flatpak, /<release version="1\.0\.13~rc\.5"[^>]*type="development">/);
    assert.match(flatpak, /<release version="1\.0\.5~rc\.5"[^>]*type="development">/);
    assert.match(flatpak, /<release version="1\.0\.5~rc\.4"[^>]*type="development">/);
  });

  it("keeps the Flatpak cargo sources gate wired and the vendored tiny_http covered", () => {
    const cargo = read("../../src-tauri/Cargo.toml");
    const lock = read("../../src-tauri/Cargo.lock");
    const sources = JSON.parse(read("../../flatpak/cargo-sources.json"));
    const vendorManifest = read("../../src-tauri/vendor/tiny_http/Cargo.toml");
    const manifest = parseSimpleYaml(read("../../com.wordhunter.app.yml"));
    const validateCommands = activeShellLines(read("../../scripts/validate.sh"));

    // tiny_http 0.12.0 is a vendored path dependency (Fix #105): the Flatpak
    // build compiles it from the repository dir source, so cargo-sources.json
    // must NOT list it as a crates.io archive.
    assert.match(cargo, /tiny_http = \{ path = "vendor\/tiny_http" \}/);
    assert.match(lock, /name = "tiny_http"\s+version = "0\.12\.0"/);
    assert.match(vendorManifest, /^version = "0\.12\.0"$/m);
    assert.ok(Array.isArray(sources));
    assert.ok(!sources.some((source) => source.url?.includes("/tiny_http-")));
    const wordHunterModule = manifest.modules.find((module) => module.name === "word-hunter");
    const dirSource = wordHunterModule.sources.find((item) => item.type === "dir");
    assert.ok(!dirSource.skip.includes("vendor"));
    assert.ok(
      validateCommands.includes("run ./scripts/update-flatpak-cargo-sources.sh --check"),
      "scripts/validate.sh does not run update-flatpak-cargo-sources.sh --check",
    );
  });

  it("keeps a root .editorconfig with the repository formatting contract", () => {
    const editorconfig = read("../../.editorconfig");

    assert.match(editorconfig, /^root = true$/m);
    assert.match(editorconfig, /^charset = utf-8$/m);
    assert.match(editorconfig, /^end_of_line = lf$/m);
    assert.match(editorconfig, /\[\*\.\{bat,ps1,cmd\}\][\s\S]*end_of_line = crlf/);
    assert.match(editorconfig, /\[\*\.\{js,ts,css,json,yml,yaml,html\}\][\s\S]*indent_size = 2/);
    assert.match(editorconfig, /\[\*\.rs\][\s\S]*indent_size = 4/);
  });

  it("keeps the stray dev/null file out and the .gitignore entry list alive", () => {
    const gitignore = read("../../.gitignore");
    const lines = gitignore.split(/\r?\n/);

    assert.equal(existsSync(new URL("../../dev/null", import.meta.url)), false);
    assert.ok(lines.includes("dev/"), ".gitignore must ignore the dev/ scratch directory");
    for (const dead of [
      "build/",
      "build_work/",
      "outputs/",
      "output/",
      "frontend-dist/",
      "scratch/",
      "TODO/",
      "My_Data/",
      ".agents/",
      ".codex/",
      ".kilo/",
      ".playwright-mcp/",
      "docs/android/",
      "docs/ddia-assessment.md",
    ]) {
      assert.ok(!lines.includes(dead), `.gitignore still contains the dead entry: ${dead}`);
    }
  });

  it("includes package.json in the frontend freshness hash on both sides of the contract", () => {
    const rustBuild = read("../../src-tauri/build.rs");
    const buildHash = read("../../scripts/build-input-hash.mjs");

    assert.match(rustBuild, /root\.join\("package\.json"\)/);
    assert.match(buildHash, /join\(root, "package\.json"\)/);
  });
});
