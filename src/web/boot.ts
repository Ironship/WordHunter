import { applyTheme, normalizeTheme } from "./js/theme.js";

type BootRecord = Record<string, unknown>;

function isRecord(value: unknown): value is BootRecord {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function readBootPreferences(): BootRecord {
  let saved: unknown = window.__bridgeState;
  if (!saved) saved = JSON.parse(localStorage.getItem("wordHunterStateV2") || "null");
  if (!isRecord(saved)) return {};
  if (isRecord(saved.prefs)) return saved.prefs;
  return isRecord(saved.preferences) ? saved.preferences : {};
}

function applyBootTheme(): void {
  const prefs = readBootPreferences();
  const savedTheme = typeof prefs.theme === "string" ? prefs.theme : "";
  // Legacy darkMode profiles keep migrating to classic-light/classic-dark;
  // all other normalization and colour rules live in js/theme.ts (DRY).
  const theme = !savedTheme && typeof prefs.darkMode === "boolean"
    ? normalizeTheme(undefined, prefs.darkMode)
    : normalizeTheme(savedTheme);
  const query = new URLSearchParams(window.location.search);
  const pocketMode = query.get("platform") === "android"
    || "WordHunterAndroid" in window
    || /\bAndroid\b/i.test(navigator.userAgent || "");
  applyTheme(theme, document.documentElement, undefined, pocketMode);
}

function reportBootError(text: string): void {
  document.documentElement.classList.remove("app-booting");
  console.error(text);
  fetch("/__log_error", { method: "POST", body: text }).catch(() => {});
}

// Slow Android devices (first boot, cold caches) can exceed a 15 s startup
// budget; keep a generous window before declaring the boot dead.
const BOOT_WATCHDOG_MS = 30_000;

window.wordHunterBootTimeout = window.setTimeout(() => {
  reportBootError("Startup timed out before the application became ready.");
}, BOOT_WATCHDOG_MS);

try {
  applyBootTheme();
} catch {
  // The critical boot style provides a safe default until regular preferences load.
}

window.onerror = (message, source, line, column, error): void => {
  reportBootError(`JS Error: ${String(message)} at ${source}:${line}:${column}\n${error instanceof Error ? error.stack || "" : ""}`);
};
const bootRejectionHandler = (event: PromiseRejectionEvent): void => {
  reportBootError(`Unhandled Promise: ${String(event.reason)}`);
};
window.wordHunterBootRejectionHandler = bootRejectionHandler;
window.addEventListener("unhandledrejection", bootRejectionHandler);
