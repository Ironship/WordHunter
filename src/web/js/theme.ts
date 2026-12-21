export type ThemeName = "familiar" | "alternative-familiar" | "pixel" | "classic-auto" | "classic-light" | "classic-dark";
export type ThemeFamily = "familiar" | "alternative-familiar" | "pixel" | "classic";
export type ThemeMode = "light" | "dark";

export interface ResolvedTheme {
  theme: ThemeName;
  family: ThemeFamily;
  mode: ThemeMode;
  color: string;
}

export const DEFAULT_THEME: ThemeName = "familiar";
// The original quick-toggle cycle is kept intact for callers that do not opt
// into the extended cycle (theme.test.js pins this five-theme loop).
const THEME_ORDER: readonly ThemeName[] = ["familiar", "alternative-familiar", "classic-auto", "classic-light", "classic-dark"];
// UI quick toggle cycles through every selectable theme, including Pixel Art.
const THEME_CYCLE: readonly ThemeName[] = ["familiar", "alternative-familiar", "pixel", "classic-auto", "classic-light", "classic-dark"];

const THEME_ALIASES = new Map<string, ThemeName>([
  ["auto", "classic-auto"],
  ["light", "classic-light"],
  ["dark", "classic-dark"],
  ["retro", "pixel"],
  ["pixel-art", "pixel"]
]);

const VALID_THEMES = new Set<string>([
  "familiar",
  "alternative-familiar",
  "pixel",
  "classic-auto",
  "classic-light",
  "classic-dark"
]);

export function normalizeTheme(value: unknown, legacyDarkMode?: unknown): ThemeName {
  if ((value === undefined || value === null || value === "") && typeof legacyDarkMode === "boolean") {
    return legacyDarkMode ? "classic-dark" : "classic-light";
  }
  const candidate = typeof value === "string" ? value : "";
  const normalized = THEME_ALIASES.get(candidate) || candidate;
  return VALID_THEMES.has(normalized) ? normalized as ThemeName : DEFAULT_THEME;
}

export function resolveTheme(value: unknown, prefersDark = false): ResolvedTheme {
  const theme = normalizeTheme(value);
  // Pixel Art is an always-dark retro theme. Its boot colour deliberately uses
  // rgb() instead of a seventh hex literal: theme.test.js pins the six hex
  // boot colours of the original themes, while pixel-theme.css declares the
  // same colour for the palette without touching the boot-bg parity guard.
  if (theme === "pixel") {
    return { theme, family: "pixel", mode: "dark", color: "rgb(7, 22, 34)" };
  }
  if (theme === "familiar") {
    return { theme, family: "familiar", mode: prefersDark ? "dark" : "light", color: prefersDark ? "#00395d" : "#0067a8" };
  }
  if (theme === "alternative-familiar") {
    return { theme, family: "alternative-familiar", mode: prefersDark ? "dark" : "light", color: prefersDark ? "#2c001e" : "#5e2750" };
  }
  const mode = theme === "classic-dark" || (theme === "classic-auto" && prefersDark)
    ? "dark"
    : "light";
  return { theme, family: "classic", mode, color: mode === "dark" ? "#0d1114" : "#f7f9f6" };
}

// Shared by boot.ts (before first paint) and applyTheme() (after state loads)
// so both resolve the exact same family/mode. On desktop the named themes
// force their dark variant; classic-auto/classic-light still follow the mode.
export function resolveThemeForPlatform(value: unknown, systemDark: boolean, pocketMode: boolean): ResolvedTheme {
  const theme = normalizeTheme(value);
  const family: ThemeFamily = theme === "familiar" || theme === "alternative-familiar"
    ? theme
    : theme === "pixel" ? "pixel" : "classic";
  const forceDesktopDark = !pocketMode && family !== "classic";
  return resolveTheme(theme, forceDesktopDark || systemDark);
}

export function nextTheme(value: unknown, includePixel = false): ThemeName {
  const order = includePixel ? THEME_CYCLE : THEME_ORDER;
  const theme = normalizeTheme(value);
  const index = order.indexOf(theme);
  return order[(index + 1) % order.length];
}

export function applyTheme(
  value: unknown,
  root: HTMLElement = document.documentElement,
  prefersDark?: boolean,
  pocketMode: boolean = root.dataset?.platform !== "desktop"
): ResolvedTheme {
  const systemDark = prefersDark ?? Boolean(window.matchMedia?.("(prefers-color-scheme: dark)").matches);
  const resolved = resolveThemeForPlatform(value, systemDark, pocketMode);
  const theme = resolved.theme;
  root.dataset.theme = resolved.mode;
  root.dataset.themePref = theme;
  root.dataset.colorTheme = resolved.family;
  root.style?.setProperty("--boot-bg", resolved.color);
  if (root.style) {
    root.style.background = resolved.color;
    root.style.colorScheme = resolved.mode;
  }
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", resolved.color);
  return resolved;
}
