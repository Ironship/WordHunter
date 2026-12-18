//! Application shell: sidebar navigation, page header, theming, i18n.
//!
//! The visual design mirrors the production web UI (see
//! `docs/screenshots/pc-*.png` and `src/web/theme.css`): left sidebar with
//! Alt+letter shortcut chips, eyebrow + page-title header, dark navy panels
//! (`--bg #081923`, `--panel #0d2635`, sidebar `#00395d`, accent `#65c8f5`
//! in the familiar dark theme).

use crate::model::AppData;
use crate::store::Store;
use crate::views::{flashcards::FlashcardState, reader::ReaderState};
use eframe::egui;
use std::collections::HashMap;
use std::sync::mpsc::Receiver;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Library,
    Reader,
    Translator,
    Discover,
    Vocabulary,
    Flashcards,
    Graphs,
    Export,
    Settings,
    Help,
}

impl View {
    pub fn all() -> [View; 10] {
        [
            View::Library,
            View::Reader,
            View::Translator,
            View::Discover,
            View::Vocabulary,
            View::Flashcards,
            View::Graphs,
            View::Export,
            View::Settings,
            View::Help,
        ]
    }

    pub fn i18n_key(self) -> &'static str {
        match self {
            View::Library => "nav.library",
            View::Reader => "nav.reader",
            View::Translator => "nav.translator",
            View::Discover => "nav.discover",
            View::Vocabulary => "nav.vocabulary",
            View::Flashcards => "nav.flashcards",
            View::Graphs => "nav.graphs",
            View::Export => "nav.export",
            View::Settings => "nav.settings",
            View::Help => "nav.help",
        }
    }

    /// Small-caps section label above the page title (production eyebrow).
    pub fn eyebrow(self) -> &'static str {
        match self {
            View::Library => "CATALOGUE",
            View::Reader => "READING",
            View::Translator => "TRANSLATOR",
            View::Discover => "DISCOVER",
            View::Vocabulary => "VOCABULARY",
            View::Flashcards => "REVIEW",
            View::Graphs => "PROGRESS",
            View::Export => "EXPORT",
            View::Settings => "SETTINGS",
            View::Help => "HELP",
        }
    }

    /// Parse a view name for `WORDHUNTER_NATIVE_INITIAL_VIEW` (CI
    /// screenshot smoke / scripting); unknown names yield `None`.
    pub fn from_name(name: &str) -> Option<View> {
        match name.trim().to_ascii_lowercase().as_str() {
            "library" => Some(View::Library),
            "reader" => Some(View::Reader),
            "translator" => Some(View::Translator),
            "discover" => Some(View::Discover),
            "vocabulary" | "vocab" => Some(View::Vocabulary),
            "flashcards" => Some(View::Flashcards),
            "graphs" => Some(View::Graphs),
            "export" => Some(View::Export),
            "settings" => Some(View::Settings),
            "help" => Some(View::Help),
            _ => None,
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            View::Library => "Alt+B",
            View::Reader => "Alt+R",
            View::Translator => "Alt+T",
            View::Discover => "Alt+D",
            View::Vocabulary => "Alt+V",
            View::Flashcards => "Alt+F",
            View::Graphs => "Alt+G",
            View::Export => "Alt+Y",
            View::Settings => "Alt+S",
            View::Help => "Alt+?",
        }
    }
}

/// Design tokens ported from `src/web/theme.css` (familiar/alt/classic dark
/// and light on desktop, pixel from `pixel-theme.css`).
#[derive(Debug, Clone, Copy)]
pub struct ThemeTokens {
    pub bg: egui::Color32,
    pub panel: egui::Color32,
    pub panel_strong: egui::Color32,
    pub ink: egui::Color32,
    pub muted: egui::Color32,
    pub line: egui::Color32,
    /// Primary action color (production `--control-accent`).
    pub accent: egui::Color32,
    /// Text color on top of `accent` fills.
    pub accent_ink: egui::Color32,
    pub sidebar_bg: egui::Color32,
    pub sidebar_active: egui::Color32,
    pub sidebar_ink: egui::Color32,
    pub green: egui::Color32,
    pub amber: egui::Color32,
    pub red: egui::Color32,
    pub blue: egui::Color32,
    pub dark: bool,
    /// Theme name (for heading_font selection in helpers without app scope).
    pub name: &'static str,
}

fn c(hex: u32) -> egui::Color32 {
    egui::Color32::from_rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

/// Runtime `#rrggbb` parse (production color prefs); invalid input
/// falls back, mirroring production's per-slot fallback semantics.
pub(crate) fn parse_hex_color(s: &str, fallback: egui::Color32) -> egui::Color32 {
    let hex = s.trim().strip_prefix('#').unwrap_or("");
    if hex.len() == 6 && hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        if let Ok(value) = u32::from_str_radix(hex, 16) {
            return c(value);
        }
    }
    fallback
}

/// Format a color as `#rrggbb` for the settings color pickers.
pub(crate) fn color_to_hex(color: egui::Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b())
}

/// True-bold heading font (egui `RichText::strong()` is color-only and
/// font selection is family-order based, so headings must name the bold
/// face family registered by `set_app_fonts` in lib.rs).
pub fn heading_font(size: f32, theme: &str) -> egui::FontId {
    if theme == "pixel" {
        egui::FontId::new(size, egui::FontFamily::Name("pixelify-bold".into()))
    } else {
        egui::FontId::new(size, egui::FontFamily::Name("inter-bold".into()))
    }
}

pub fn tokens_for(theme: &str) -> ThemeTokens {
    let mut tokens = match theme {
        "alt" => ThemeTokens {
            bg: c(0x160b13),
            panel: c(0x21101c),
            panel_strong: c(0x2d1727),
            ink: c(0xfff4fb),
            muted: c(0xc9afc0),
            line: c(0x523349),
            accent: c(0xff9b77),
            accent_ink: c(0x2c001e),
            sidebar_bg: c(0x2c001e),
            sidebar_active: c(0x5e2750),
            sidebar_ink: c(0xffffff),
            green: c(0x7edb91),
            amber: c(0xffb38f),
            red: c(0xff9494),
            blue: c(0xe7a7da),
            dark: true,
            name: "",
        },
        "classic-light" => ThemeTokens {
            bg: c(0xf7f9f6),
            panel: c(0xffffff),
            panel_strong: c(0xf0f3ef),
            ink: c(0x1a201d),
            muted: c(0x626b65),
            line: c(0xe2e8e4),
            accent: c(0x4fb38e),
            accent_ink: c(0xffffff),
            sidebar_bg: c(0x17201c),
            sidebar_active: c(0x26352f),
            sidebar_ink: c(0xf7faf5),
            green: c(0x23694d),
            amber: c(0x8a5700),
            red: c(0xa4262c),
            blue: c(0x2d6b9e),
            dark: false,
            name: "",
        },
        "classic-dark" => ThemeTokens {
            bg: c(0x0d1114),
            panel: c(0x151a1e),
            panel_strong: c(0x1e252a),
            ink: c(0xeaeff2),
            muted: c(0x8b98a0),
            line: c(0x29343d),
            accent: c(0x4fb38e),
            accent_ink: c(0x082018),
            sidebar_bg: c(0x17201c),
            sidebar_active: c(0x26352f),
            sidebar_ink: c(0xf7faf5),
            green: c(0x4fb38e),
            amber: c(0xe6b361),
            red: c(0xe37e76),
            blue: c(0x6faae0),
            dark: true,
            name: "",
        },
        "pixel" => ThemeTokens {
            bg: c(0x071622),
            panel: c(0x0d2233),
            panel_strong: c(0x14304a),
            ink: c(0xfbf3dc),
            muted: c(0xa9c2d4),
            line: c(0x2d5675),
            accent: c(0x4dd0e1),
            accent_ink: c(0x071622),
            sidebar_bg: c(0x050f19),
            sidebar_active: c(0x0f2a40),
            sidebar_ink: c(0xfbf3dc),
            green: c(0x7ee2a0),
            amber: c(0xffd23f),
            red: c(0xff8d8d),
            blue: c(0x6ad7ff),
            dark: true,
            name: "",
        },
        // familiar (dark on desktop, as in the production screenshots)
        _ => ThemeTokens {
            bg: c(0x081923),
            panel: c(0x0d2635),
            panel_strong: c(0x123449),
            ink: c(0xeff8fd),
            muted: c(0xa8c6d8),
            line: c(0x28536b),
            accent: c(0x65c8f5),
            accent_ink: c(0x00395d),
            sidebar_bg: c(0x00395d),
            sidebar_active: c(0x005a95),
            sidebar_ink: c(0xffffff),
            green: c(0x5fd39a),
            amber: c(0xf2be63),
            red: c(0xff8d8d),
            blue: c(0x65c8f5),
            dark: true,
            name: "",
        },
    };
    tokens.name = match theme {
        "alt" => "alt",
        "classic-light" => "classic-light",
        "classic-dark" => "classic-dark",
        "pixel" => "pixel",
        _ => "familiar",
    };
    tokens
}

pub fn theme_names() -> [&'static str; 5] {
    ["familiar", "alt", "classic-light", "classic-dark", "pixel"]
}

fn apply_theme(ctx: &egui::Context, theme: &str, touch_controls: bool) {
    let t = tokens_for(theme);
    let radius = if theme == "pixel" { 2 } else { 6 };
    let corner = egui::CornerRadius::same(radius);

    let mut visuals = if t.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.panel_fill = t.panel;
    visuals.window_fill = t.panel;
    visuals.extreme_bg_color = t.bg;
    visuals.faint_bg_color = t.panel_strong;
    visuals.hyperlink_color = t.accent;
    visuals.selection.bg_fill = t.accent.gamma_multiply(0.45);
    visuals.selection.stroke = egui::Stroke::new(1.0, t.accent);

    let line_stroke = egui::Stroke::new(1.0, t.line);
    let widget =
        |fill: egui::Color32, weak: egui::Color32, fg: egui::Color32| egui::style::WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: weak,
            bg_stroke: line_stroke,
            fg_stroke: egui::Stroke::new(1.0, fg),
            corner_radius: corner,
            expansion: 0.0,
        };
    visuals.widgets.noninteractive = widget(t.panel, t.panel_strong, t.ink);
    visuals.widgets.inactive = widget(t.panel_strong, t.panel, t.ink);
    visuals.widgets.hovered = widget(t.accent.gamma_multiply(0.30), t.panel_strong, t.ink);
    visuals.widgets.active = widget(t.accent, t.accent, t.accent_ink);
    visuals.widgets.open = widget(t.panel_strong, t.panel_strong, t.ink);

    let mut style = egui::Style::default();
    style.visuals = visuals;
    // Production type scale (styles.css: body .9375rem = 15px at a 16px root,
    // buttons 14.5px, heading 26px).
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(14.5));
    style
        .text_styles
        .insert(egui::TextStyle::Small, egui::FontId::proportional(11.0));
    style
        .text_styles
        .insert(egui::TextStyle::Heading, heading_font(26.0, theme));
    style
        .text_styles
        .insert(egui::TextStyle::Monospace, egui::FontId::proportional(13.5));
    if touch_controls {
        // Production `touchControls` (desktop): roomier targets
        // (min 44px heights, 46px icon buttons).
        style.spacing.item_spacing = egui::vec2(14.0, 12.0);
        style.spacing.button_padding = egui::vec2(16.0, 11.0);
        style.spacing.interact_size = egui::vec2(44.0, 32.0);
    } else {
        style.spacing.item_spacing = egui::vec2(12.0, 10.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style.spacing.interact_size = egui::vec2(40.0, 22.0);
    }
    style.spacing.indent = 18.0;
    ctx.global_style_mut(|s| *s = style);
}

pub struct WordHunterApp {
    pub data: AppData,
    pub store: Store,
    pub view: View,
    pub selected_text_id: Option<String>,
    pub selected_word_key: Option<String>,
    pub status: Option<String>,
    pub reader: ReaderState,
    pub flashcards: FlashcardState,
    /// Compact-layout drawer state (hamburger) — ignored on desktop widths.
    pub sidebar_open: bool,
    /// First-run language onboarding (Android/Pocket only, production
    /// `showLanguageOnboardingIfNeeded`): true until dismissed once.
    show_onboarding: bool,
    /// Theme string the bundled app fonts were last installed for
    /// (`crate::set_app_fonts`); reinstalled only when it changes.
    last_font_theme: Option<String>,
    /// Last applied `uiScale` percent; the egui zoom factor is
    /// reapplied only when the pref changes.
    last_ui_scale: f64,
    strings: HashMap<String, String>,
    /// Pending GitHub latest-release check (background thread, polled
    /// every frame like the Discover view's workers).
    pending_update_check: Option<Receiver<Result<String, String>>>,
    /// Whether the in-flight update check was triggered manually
    /// (Settings button) rather than at startup.
    update_check_manual: bool,
    /// Latest release tag when the update dialog should be shown.
    pub update_available: Option<String>,
}

/// Interface locales shipped by production (order from
/// `APP_LOCALES` in `src/web/js/constants.ts`, matching the settings
/// template's locale `<option>` list). Used by the onboarding window
/// and the settings locale dropdown.
pub const SUPPORTED_LOCALES: &[&str] =
    &["pl", "en", "de", "es", "fr", "it", "uk", "ru", "ja", "zh"];

/// Learning-language (profile) codes offered by production
/// (`LEARNING_LANGUAGES` in `src/web/js/constants.ts`, same order as the
/// settings template's learning-language `<option>` list).
pub const LEARNING_LANGUAGES: &[&str] = &[
    "en", "de", "es", "it", "fr", "pl", "uk", "ru", "ja", "zh", "la", "grc", "other",
];

/// Display name for a locale code, from the production settings
/// template's locale `<option>` labels; unknown codes show themselves.
pub fn locale_display_name(code: &str) -> &str {
    match code {
        "pl" => "Polish",
        "en" => "English",
        "de" => "German",
        "es" => "Spanish",
        "fr" => "French",
        "it" => "Italian",
        "uk" => "Українська",
        "ru" => "Russian",
        "ja" => "Japanese",
        "zh" => "Chinese (Simplified)",
        "la" => "Latin",
        "grc" => "Ancient Greek",
        "other" => "Other",
        other => other,
    }
}

const EN_JSON: &str = include_str!("../../src/web/i18n/en.json");
const PL_JSON: &str = include_str!("../../src/web/i18n/pl.json");
const DE_JSON: &str = include_str!("../../src/web/i18n/de.json");
const ES_JSON: &str = include_str!("../../src/web/i18n/es.json");
const FR_JSON: &str = include_str!("../../src/web/i18n/fr.json");
const IT_JSON: &str = include_str!("../../src/web/i18n/it.json");
const UK_JSON: &str = include_str!("../../src/web/i18n/uk.json");
const RU_JSON: &str = include_str!("../../src/web/i18n/ru.json");
const JA_JSON: &str = include_str!("../../src/web/i18n/ja.json");
const ZH_JSON: &str = include_str!("../../src/web/i18n/zh.json");

fn locale_json(locale: &str) -> Option<&'static str> {
    match locale {
        "pl" => Some(PL_JSON),
        "en" => Some(EN_JSON),
        "de" => Some(DE_JSON),
        "es" => Some(ES_JSON),
        "fr" => Some(FR_JSON),
        "it" => Some(IT_JSON),
        "uk" => Some(UK_JSON),
        "ru" => Some(RU_JSON),
        "ja" => Some(JA_JSON),
        "zh" => Some(ZH_JSON),
        _ => None,
    }
}

/// Production locale strings are authored for `innerHTML` and may carry
/// simple markup (`<code>`, `<kbd>`, `<strong>`, `<br>`) plus `&amp;`
/// entities. egui paints plain text, so strip the tags at load time:
/// `<br...>` becomes a newline, other tags are dropped keeping their inner
/// text, and a `<` that does not open a plausible tag is kept literally
/// (e.g. the `<< Word panel` settings string).
fn strip_markup(s: &str) -> String {
    if !s.contains('<') && !s.contains("&amp;") {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let tag_end = after.find('>');
        let is_tag = match tag_end {
            Some(end) => {
                let tag = &after[..end];
                !tag.contains('<')
                    && tag
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == '/')
            }
            None => false,
        };
        if is_tag {
            let end = tag_end.unwrap();
            let tag = &after[..end];
            let name = tag
                .trim_start_matches('/')
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or("");
            if name.eq_ignore_ascii_case("br") {
                out.push('\n');
            }
            rest = &after[end + 1..];
        } else {
            out.push('<');
            rest = after;
        }
    }
    out.push_str(rest);
    out.replace("&amp;", "&")
}

fn flatten(value: &serde_json::Value, prefix: &str, out: &mut HashMap<String, String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, val) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(val, &path, out);
            }
        }
        serde_json::Value::String(s) => {
            out.insert(prefix.to_string(), strip_markup(s));
        }
        _ => {}
    }
}

fn load_strings(locale: &str) -> HashMap<String, String> {
    // English is the base map and the target locale overlays it, so a
    // key missing in the target locale falls back to English. An
    // unknown locale keeps the English map (production's fallback).
    let mut out = HashMap::new();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(EN_JSON) {
        flatten(&v, "", &mut out);
    }
    if locale != "en" {
        if let Some(json) = locale_json(locale) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(json) {
                flatten(&v, "", &mut out);
            }
        }
    }
    out
}

/// Port of production `parseVersion` (`src/web/js/update-checker.ts`):
/// strip a leading `v`/`V`, drop `+build` metadata, split off the
/// `-prerelease` suffix, map non-numeric core parts to 0.
struct ParsedVersion {
    core: Vec<u64>,
    prerelease: Option<Vec<String>>,
}

fn parse_version(v: &str) -> ParsedVersion {
    let trimmed = v.trim();
    let normalized = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let normalized = normalized.split('+').next().unwrap_or("");
    let (core, prerelease) = match normalized.find('-') {
        Some(sep) => (
            &normalized[..sep],
            Some(
                normalized[sep + 1..]
                    .split('.')
                    .filter(|p| !p.is_empty())
                    .map(str::to_string)
                    .collect(),
            ),
        ),
        None => (normalized, None),
    };
    let core = core
        .split('.')
        .map(|part| {
            if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) {
                part.parse::<u64>().unwrap_or(0)
            } else {
                0
            }
        })
        .collect();
    ParsedVersion { core, prerelease }
}

/// Port of production `comparePrerelease` (latest vs current).
fn compare_prerelease(latest: &[String], current: &[String]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let is_numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    for index in 0..latest.len().max(current.len()) {
        if index >= latest.len() {
            return Ordering::Less;
        }
        if index >= current.len() {
            return Ordering::Greater;
        }
        let left = &latest[index];
        let right = &current[index];
        let left_numeric = is_numeric(left);
        let right_numeric = is_numeric(right);
        if left_numeric && right_numeric {
            let ln: u64 = left.parse().unwrap_or(0);
            let rn: u64 = right.parse().unwrap_or(0);
            match ln.cmp(&rn) {
                Ordering::Equal => {}
                other => return other,
            }
        } else if left_numeric != right_numeric {
            return if left_numeric {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        } else {
            match left.cmp(right) {
                Ordering::Equal => {}
                other => return other,
            }
        }
    }
    Ordering::Equal
}

/// Port of production `isNewer(latest, current)`.
fn is_newer(latest: &str, current: &str) -> bool {
    use std::cmp::Ordering;
    let a = parse_version(latest);
    let b = parse_version(current);
    for i in 0..a.core.len().max(b.core.len()) {
        let an = a.core.get(i).copied().unwrap_or(0);
        let bn = b.core.get(i).copied().unwrap_or(0);
        if an > bn {
            return true;
        }
        if an < bn {
            return false;
        }
    }
    match (&a.prerelease, &b.prerelease) {
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (Some(x), Some(y)) => compare_prerelease(x, y) == Ordering::Greater,
        (None, None) => false,
    }
}

const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/Ironship/WordHunter/releases/latest";
const RELEASES_URL: &str = "https://github.com/Ironship/WordHunter/releases";

/// Runs on a background thread: GET the latest GitHub release and
/// return its `tag_name` (native has no `/__update/check` backend).
fn fetch_latest_release_tag() -> Result<String, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(10))
        .build();
    let resp = agent
        .get(LATEST_RELEASE_URL)
        .set("User-Agent", "wordhunter-native")
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?;
    let body = resp.into_string().map_err(|e| e.to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid release response: {e}"))?;
    let tag = value
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing release version".to_string())?;
    Ok(tag.to_string())
}

/// One message from an AI-explain worker: cumulative partial text while
/// streaming, or the final text when done (the non-streaming fallback
/// sends a single `Done`).
#[derive(Debug, Clone)]
pub enum AiStreamMsg {
    Partial(String),
    Done(String),
}

/// Run one chat-completions explain request on a worker thread: asks for
/// `stream: true` and forwards cumulative SSE deltas as `Partial`s when
/// the endpoint streams `text/event-stream`, falling back to parsing a
/// plain JSON body in one shot (production `explainWord` in
/// `ai-explainer.ts`, minus its Tauri proxy). Exactly one terminal
/// message (`Done` or `Err`) is sent last.
pub(crate) fn ai_explain_worker(
    endpoint: &str,
    model: &str,
    api_key: &str,
    effort: &str,
    system: &str,
    user: &str,
    tx: &std::sync::mpsc::Sender<Result<AiStreamMsg, String>>,
) {
    use std::io::BufRead as _;
    let run = || -> Result<String, String> {
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(90))
            .build();
        let mut body = serde_json::json!({
            "model": model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
            "temperature": 0.2,
            "max_tokens": 1500,
            "stream": true,
        });
        // Production forwards a validated reasoning-effort level only
        // when one is picked (ai_explainer.rs prepare_request).
        let effort = effort.trim();
        if ["minimal", "low", "medium", "high", "max"].contains(&effort) {
            body["reasoning_effort"] = serde_json::json!(effort);
        }
        let body = body.to_string();
        let mut request = agent.post(endpoint).set("Content-Type", "application/json");
        if !api_key.is_empty() {
            request = request.set("Authorization", &format!("Bearer {api_key}"));
        }
        let response = request.send_string(&body).map_err(|e| e.to_string())?;
        let content_type = response.content_type().to_string();
        if content_type.contains("text/event-stream") {
            let reader = std::io::BufReader::new(response.into_reader());
            let mut full = String::new();
            for line in reader.lines() {
                let line = line.map_err(|e| e.to_string())?;
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data == "[DONE]" {
                    break;
                }
                if data.is_empty() {
                    continue;
                }
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(data) {
                    if let Some(delta) = value
                        .pointer("/choices/0/delta/content")
                        .and_then(|c| c.as_str())
                    {
                        full.push_str(delta);
                        let _ = tx.send(Ok(AiStreamMsg::Partial(full.clone())));
                    }
                }
            }
            return Ok(full);
        }
        let text = response.into_string().map_err(|e| e.to_string())?;
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        value
            .pointer("/choices/0/message/content")
            .and_then(|content| content.as_str())
            .map(|content| content.to_string())
            .ok_or_else(|| "AI response had no choices[0].message.content".to_string())
    };
    match run() {
        Ok(text) => {
            let _ = tx.send(Ok(AiStreamMsg::Done(text)));
        }
        Err(error) => {
            let _ = tx.send(Err(error));
        }
    }
}

/// Outcome of `WordHunterApp::persist_ai_explanation` (production
/// `persistAiExplanationToNote`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiNotePersist {
    /// Appended into the (previously empty) note and saved.
    Written,
    /// The identical explanation block was already in the note (or the
    /// explanation was empty): nothing written.
    Duplicate,
    /// The note has other content: the caller must ask Append/Replace/Cancel.
    NeedsChoice,
    /// No such profile/entry.
    NotFound,
}

impl WordHunterApp {
    pub fn new() -> Self {
        let store = Store::new();
        let data = store.load().unwrap_or_else(|e| {
            eprintln!("failed to load native store: {e}");
            crate::model::seed_data()
        });
        let strings = load_strings(&data.prefs.locale);
        let show_onboarding = cfg!(target_os = "android") && !data.prefs.language_onboarding_done;
        let selected_text_id = data.texts.first().map(|t| t.id.clone());
        let mut app = WordHunterApp {
            data,
            store,
            view: View::Library,
            selected_text_id,
            selected_word_key: None,
            status: None,
            reader: ReaderState::default(),
            flashcards: FlashcardState::default(),
            sidebar_open: false,
            show_onboarding,
            last_font_theme: None,
            last_ui_scale: 0.0,
            strings,
            pending_update_check: None,
            update_check_manual: false,
            update_available: None,
        };
        // Word-panel visibility is persisted (production
        // readerWordPanelVisible); seed the session state from it.
        app.reader.show_word_panel = app.data.prefs.reader_word_panel_visible;
        // Optional initial view (CI screenshot smoke / scripting):
        // WORDHUNTER_NATIVE_INITIAL_VIEW=library|reader|settings|...
        if let Ok(name) = std::env::var("WORDHUNTER_NATIVE_INITIAL_VIEW") {
            if let Some(view) = View::from_name(&name) {
                app.view = view;
            }
        }
        app.status = Some("Word Hunter native experiment (egui/glow)".to_string());
        // Startup update check (production gate: checks wait for the
        // explicit privacy choice and stay off when disabled).
        if !app.data.prefs.disable_update_check && app.data.prefs.privacy_choice_made {
            app.start_update_check(false);
        }
        app
    }

    /// Localized string by dotted key (e.g. `nav.library`); falls back to the key.
    pub fn t(&self, key: &str) -> String {
        self.strings
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    pub fn reload_locale(&mut self) {
        self.strings = load_strings(&self.data.prefs.locale);
    }

    /// Try to persist a finished AI explanation into the entry's note
    /// (production `persistAiExplanationToNote`): silent append into an
    /// empty note, dedupe when the identical block is already present,
    /// `NeedsChoice` when the note has other content (the caller shows
    /// the Append/Replace/Cancel dialog via `show_ai_note_choice_dialog`).
    pub fn persist_ai_explanation(&mut self, lang: &str, key: &str, text: &str) -> AiNotePersist {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return AiNotePersist::Duplicate;
        }
        let marker = self.t("reader.aiNoteMarker");
        let mut new_note: Option<String> = None;
        let mut outcome = AiNotePersist::NotFound;
        if let Some(profile) = self.data.profiles.get_mut(lang) {
            if let Some(entry) = profile.vocab.get_mut(key) {
                if crate::model::note_has_ai_block(&entry.note, trimmed) {
                    outcome = AiNotePersist::Duplicate;
                } else if entry.note.trim().is_empty() {
                    new_note = Some(crate::model::apply_ai_note(
                        &entry.note,
                        &marker,
                        trimmed,
                        false,
                    ));
                    outcome = AiNotePersist::Written;
                } else {
                    outcome = AiNotePersist::NeedsChoice;
                }
            }
        }
        if let Some(note) = new_note {
            if let Some(entry) = self
                .data
                .profiles
                .get_mut(lang)
                .and_then(|profile| profile.vocab.get_mut(key))
            {
                entry.note = note;
                entry.updated_at = crate::model::now_iso();
            }
            self.save();
        }
        outcome
    }

    /// Apply the user's Append/Replace choice from
    /// `show_ai_note_choice_dialog`.
    pub fn apply_ai_note_choice(&mut self, lang: &str, key: &str, text: &str, replace: bool) {
        let marker = self.t("reader.aiNoteMarker");
        let mut new_note: Option<String> = None;
        if let Some(entry) = self
            .data
            .profiles
            .get_mut(lang)
            .and_then(|profile| profile.vocab.get_mut(key))
        {
            new_note = Some(crate::model::apply_ai_note(
                &entry.note.clone(),
                &marker,
                text,
                replace,
            ));
        }
        if let Some(note) = new_note {
            if let Some(entry) = self
                .data
                .profiles
                .get_mut(lang)
                .and_then(|profile| profile.vocab.get_mut(key))
            {
                entry.note = note;
                entry.updated_at = crate::model::now_iso();
            }
            self.save();
        }
    }

    /// Modal Append/Replace/Cancel choice for a pending AI-note write
    /// (production `showChoiceDialog` in `ai-note-append.ts`). `pending`
    /// holds `(key, lang, text)`; it is cleared on any choice (Cancel
    /// writes nothing), and kept while the dialog is merely open.
    pub fn show_ai_note_choice_dialog(
        &mut self,
        ctx: &egui::Context,
        pending: &mut Option<(String, String, String)>,
    ) {
        let Some((key, lang, text)) = pending.clone() else {
            return;
        };
        let mut choice: Option<bool> = None;
        let mut cancelled = false;
        egui::Window::new(self.t("reader.aiNoteChoiceTitle"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(self.t("reader.aiNoteChoiceMessage"));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(self.t("dialog.cancel")).clicked() {
                        cancelled = true;
                    }
                    if ui.button(self.t("reader.aiNoteReplace")).clicked() {
                        choice = Some(true);
                    }
                    if ui.button(self.t("reader.aiNoteAppend")).clicked() {
                        choice = Some(false);
                    }
                });
            });
        match choice {
            Some(replace) => {
                self.apply_ai_note_choice(&lang, &key, &text, replace);
                *pending = None;
            }
            None if cancelled => *pending = None,
            None => {}
        }
    }

    /// Start a background latest-release check (manual checks ignore
    /// the disable/privacy gates, like production `manual: true`).
    /// A manual request while a startup check is in flight upgrades
    /// that check to manual so the result is reported.
    pub fn start_update_check(&mut self, manual: bool) {
        if self.pending_update_check.is_some() {
            if manual {
                self.update_check_manual = true;
            }
            return;
        }
        self.update_check_manual = manual;
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending_update_check = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(fetch_latest_release_tag());
        });
    }

    pub fn is_update_check_pending(&self) -> bool {
        self.pending_update_check.is_some()
    }

    /// Poll the pending update check once per frame. On a newer
    /// (non-skipped, unless manual) release, arms the update dialog;
    /// manual checks report up-to-date/failure via the status bar.
    /// Startup-check errors are logged only (production parity).
    fn poll_update_check(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.pending_update_check.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(latest)) => {
                let manual = self.update_check_manual;
                self.update_check_manual = false;
                let current = env!("CARGO_PKG_VERSION");
                if !is_newer(&latest, current) {
                    if manual {
                        self.set_status(self.t("update.upToDate").replace("{current}", current));
                    }
                } else if !manual && self.data.prefs.skipped_version == latest {
                    // Production: `if (!manual && skipped === latest) return`.
                } else {
                    self.update_available = Some(latest);
                }
            }
            Ok(Err(e)) => {
                let manual = self.update_check_manual;
                self.update_check_manual = false;
                eprintln!("update check failed: {e}");
                if manual {
                    self.set_status(self.t("update.checkFailed"));
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.pending_update_check = Some(rx);
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let manual = self.update_check_manual;
                self.update_check_manual = false;
                eprintln!("update check failed: worker stopped");
                if manual {
                    self.set_status(self.t("update.checkFailed"));
                }
            }
        }
    }

    /// Update-available dialog (production `#update-dialog`): Later,
    /// Skip this version, Don't remind me again, See what's new.
    /// Note the comparison is against this native crate's version
    /// (`CARGO_PKG_VERSION`), which may lag production releases.
    fn show_update_window(&mut self, ctx: &egui::Context) {
        let Some(latest) = self.update_available.clone() else {
            return;
        };
        let tokens = tokens_for(&self.data.prefs.theme);
        let current = env!("CARGO_PKG_VERSION");
        let message = self
            .t("update.message")
            .replace("{version}", &latest)
            .replace("{current}", current);
        let mut later = false;
        let mut skip = false;
        let mut disable = false;
        let mut open = false;
        egui::Window::new(self.t("update.title"))
            .collapsible(false)
            .resizable(false)
            .default_width(360.0)
            .show(ctx, |ui| {
                ui.set_width(340.0);
                ui.label(message);
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(self.t("update.dismiss")).clicked() {
                        later = true;
                    }
                    if ui.button(self.t("update.skipLabel")).clicked() {
                        skip = true;
                    }
                    if ui.button(self.t("update.disableUpdates")).clicked() {
                        disable = true;
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(self.t("update.openReleases"))
                                    .strong()
                                    .color(tokens.accent_ink),
                            )
                            .fill(tokens.accent),
                        )
                        .clicked()
                    {
                        open = true;
                    }
                });
            });
        if later {
            self.update_available = None;
        }
        if skip {
            self.data.prefs.skipped_version = latest.clone();
            self.save();
            self.update_available = None;
        }
        if disable {
            self.data.prefs.disable_update_check = true;
            self.save();
            self.update_available = None;
        }
        if open {
            crate::views::reader::open_url(RELEASES_URL);
            self.update_available = None;
        }
    }

    /// Pocket first-run language onboarding (production
    /// `renderLanguageOnboardingDialog` + `presentLanguageOnboarding`):
    /// choose the app locale and the learning-language profile once.
    /// Continue persists `languageOnboardingDone`; there is no cancel
    /// (production prevents dialog cancel the same way). Rendered only
    /// while `show_onboarding` (seeded in `new()` for Android).
    fn show_onboarding_window(&mut self, ctx: &egui::Context) {
        let tokens = tokens_for(&self.data.prefs.theme);
        let mut confirmed = false;
        let mut locale_draft = self.data.prefs.locale.clone();
        let mut lang_draft = self.data.prefs.learning_language.clone();
        let mut profile_codes: Vec<String> = self.data.profiles.keys().cloned().collect();
        profile_codes.sort();
        if !profile_codes.iter().any(|c| c == &lang_draft) {
            profile_codes.push(lang_draft.clone());
        }
        egui::Window::new(self.t("onboarding.languageHeading"))
            .collapsible(false)
            .resizable(false)
            .default_width(340.0)
            .show(ctx, |ui| {
                ui.set_width(320.0);
                ui.label(
                    egui::RichText::new(self.t("onboarding.languageEyebrow"))
                        .small()
                        .strong()
                        .color(tokens.muted),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(self.t("onboarding.languageHeading"))
                        .size(20.0)
                        .strong()
                        .color(tokens.ink),
                );
                ui.add_space(4.0);
                ui.label(self.t("onboarding.languageCopy"));
                ui.add_space(12.0);
                ui.label(
                    egui::RichText::new(self.t("settings.interfaceLanguageTitle"))
                        .small()
                        .color(tokens.muted),
                );
                egui::ComboBox::from_id_salt("onboarding-locale")
                    .selected_text(locale_draft.clone())
                    .show_ui(ui, |ui| {
                        for code in SUPPORTED_LOCALES {
                            if ui.selectable_label(locale_draft == *code, *code).clicked() {
                                locale_draft = code.to_string();
                            }
                        }
                    });
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(self.t("settings.learningLanguageTitle"))
                        .small()
                        .color(tokens.muted),
                );
                egui::ComboBox::from_id_salt("onboarding-lang")
                    .selected_text(lang_draft.clone())
                    .show_ui(ui, |ui| {
                        for code in &profile_codes {
                            if ui
                                .selectable_label(&lang_draft == code, code.clone())
                                .clicked()
                            {
                                lang_draft = code.clone();
                            }
                        }
                    });
                ui.add_space(16.0);
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(self.t("onboarding.continue"))
                                .strong()
                                .color(tokens.accent_ink),
                        )
                        .fill(tokens.accent)
                        .min_size(egui::vec2(140.0, 38.0)),
                    )
                    .clicked()
                {
                    confirmed = true;
                }
            });
        if confirmed {
            self.data.prefs.locale = locale_draft;
            self.reload_locale();
            let code = lang_draft.trim().to_lowercase();
            if !code.is_empty() {
                self.data.ensure_profile(&code, &code);
                self.data.prefs.learning_language = code;
            }
            self.data.prefs.language_onboarding_done = true;
            self.show_onboarding = false;
            self.save();
        }
    }

    pub fn current_lang(&self) -> String {
        self.data.current_lang()
    }

    pub fn save(&mut self) {
        match self.store.save(&self.data) {
            Ok(()) => {}
            Err(e) => self.status = Some(format!("Save failed: {e}")),
        }
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some(msg.into());
    }

    pub fn goto(&mut self, view: View) {
        self.view = view;
    }

    fn cycle_theme(&mut self) {
        let names = theme_names();
        let cur = names
            .iter()
            .position(|n| *n == self.data.prefs.theme)
            .unwrap_or(0);
        self.data.prefs.theme = names[(cur + 1) % names.len()].to_string();
        self.save();
    }

    fn due_count(&self) -> usize {
        let today = crate::model::today_iso();
        match self.data.profile() {
            Some(p) => p
                .vocab
                .values()
                .filter(|w| {
                    w.status.as_str() != "known"
                        && w.status.as_str() != "ignored"
                        && (w.next_date.is_empty() || w.next_date <= today)
                })
                .count(),
            None => 0,
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let pressed = |key: egui::Key| ctx.input(|i| i.modifiers.alt && i.key_pressed(key));
        if pressed(egui::Key::B) {
            self.view = View::Library;
        } else if pressed(egui::Key::R) {
            self.view = View::Reader;
        } else if pressed(egui::Key::V) {
            self.view = View::Vocabulary;
        } else if pressed(egui::Key::F) {
            self.view = View::Flashcards;
        } else if pressed(egui::Key::G) {
            self.view = View::Graphs;
        } else if pressed(egui::Key::T) {
            self.view = View::Translator;
        } else if pressed(egui::Key::D) {
            self.view = View::Discover;
        } else if pressed(egui::Key::Y) {
            self.view = View::Export;
        } else if pressed(egui::Key::S) {
            self.view = View::Settings;
        }
    }

    /// Sidebar content shared by the desktop panel and the compact
    /// (Pocket) overlay drawer: title, language row, nav rows, theme button.
    /// `compact` is passed in because the nav-click handler closes the
    /// drawer only in the compact layout (the available width inside a
    /// panel/area cannot be used to derive it).
    fn sidebar_content(&mut self, ui: &mut egui::Ui, tokens: &ThemeTokens, compact: bool) {
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new(self.t("app.title"))
                    .strong()
                    .font(crate::app::heading_font(17.0, &self.data.prefs.theme))
                    .size(17.0)
                    .color(tokens.sidebar_ink),
            );
            ui.add_space(6.0);
            // Language row: native (interface lang) -> learning lang.
            ui.horizontal(|ui| {
                let lang = self.current_lang();
                let (flag_rect, _) =
                    ui.allocate_exact_size(egui::vec2(22.0, 15.0), egui::Sense::hover());
                paint_flag(ui.painter(), flag_rect, &self.data.prefs.locale);
                ui.label(egui::RichText::new("→").small().color(tokens.muted));
                let (flag_rect2, _) =
                    ui.allocate_exact_size(egui::vec2(22.0, 15.0), egui::Sense::hover());
                paint_flag(ui.painter(), flag_rect2, &lang);
                let codes: Vec<String> = self.data.profiles.keys().cloned().collect();
                egui::ComboBox::from_id_salt("lang")
                    .selected_text(lang.clone())
                    .show_ui(ui, |ui| {
                        for code in &codes {
                            if ui.selectable_label(&lang == code, code.clone()).clicked() {
                                self.data.prefs.learning_language = code.clone();
                                self.save();
                                ui.ctx().memory_mut(|m| {
                                    if let Some(fid) = m.focused() {
                                        m.surrender_focus(fid);
                                    }
                                });
                            }
                        }
                    });
            });
            ui.add_space(14.0);
            for view in View::all() {
                let selected = self.view == view;
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 42.0),
                    egui::Sense::click(),
                );
                let painter = ui.painter().clone();
                if selected {
                    painter.rect_filled(rect, egui::CornerRadius::same(6), tokens.sidebar_active);
                    painter.rect_stroke(
                        rect,
                        egui::CornerRadius::same(6),
                        egui::Stroke::new(1.0, egui::Color32::from_white_alpha(140)),
                        egui::StrokeKind::Inside,
                    );
                } else if response.hovered() {
                    painter.rect_filled(
                        rect,
                        egui::CornerRadius::same(6),
                        tokens.sidebar_active.gamma_multiply(0.45),
                    );
                }
                // 20px panel padding + ~6px to the center of the 30px icon
                // column (production sidebar metrics).
                paint_nav_icon(
                    &painter,
                    rect.min + egui::vec2(26.0, 21.0),
                    view,
                    tokens.sidebar_ink,
                );
                painter.text(
                    rect.min + egui::vec2(52.0, 21.0),
                    egui::Align2::LEFT_CENTER,
                    self.t(view.i18n_key()),
                    egui::FontId::proportional(15.0),
                    tokens.sidebar_ink,
                );
                // Shortcut chip: translucent rounded rect sized to the text,
                // right-aligned with an 8px inset (production .shortcut-badge).
                let chip_galley = painter.layout_no_wrap(
                    view.shortcut().to_string(),
                    egui::FontId::proportional(10.0),
                    tokens.muted,
                );
                let chip_width = chip_galley.size().x + 16.0;
                let chip_rect = egui::Rect::from_min_max(
                    egui::pos2(rect.right() - 8.0 - chip_width, rect.center().y - 9.0),
                    egui::pos2(rect.right() - 8.0, rect.center().y + 9.0),
                );
                painter.rect_filled(
                    chip_rect,
                    egui::CornerRadius::same(4),
                    egui::Color32::from_white_alpha(26),
                );
                painter.text(
                    chip_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    view.shortcut(),
                    egui::FontId::proportional(10.0),
                    tokens.muted,
                );
                if response.clicked() {
                    self.view = view;
                    if compact {
                        self.sidebar_open = false;
                    }
                }
                ui.add_space(5.0);
            }

            // Theme cycle pinned to the sidebar bottom.
            let remaining = ui.available_height();
            if remaining > 48.0 {
                ui.add_space(remaining - 42.0);
            }
            if ui
                .button(
                    egui::RichText::new(format!("Theme: {}", self.data.prefs.theme))
                        .color(tokens.sidebar_ink),
                )
                .clicked()
            {
                self.cycle_theme();
            }
        });
    }
}

/// Minimal line icons drawn with the painter (production uses Lucide icons;
/// these stand-ins keep the same visual weight without an icon font).
fn paint_nav_icon(painter: &egui::Painter, center: egui::Pos2, view: View, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.5, color);
    let r = egui::CornerRadius::same(2);
    let rect = |x1: f32, y1: f32, x2: f32, y2: f32| {
        painter.rect_stroke(
            egui::Rect::from_min_max(center + egui::vec2(x1, y1), center + egui::vec2(x2, y2)),
            r,
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    let line = |a: egui::Vec2, b: egui::Vec2| {
        painter.line_segment([center + a, center + b], stroke);
    };
    match view {
        View::Library => {
            // Closed book with spine.
            rect(-6.0, -8.0, 6.0, 8.0);
            line(egui::vec2(-2.0, -8.0), egui::vec2(-2.0, 8.0));
        }
        View::Reader => {
            // Open book: two pages.
            rect(-9.0, -7.0, 0.0, 7.0);
            rect(0.0, -7.0, 9.0, 7.0);
        }
        View::Translator => {
            // Globe with meridians.
            painter.circle_stroke(center, 8.0, stroke);
            line(egui::vec2(-8.0, 0.0), egui::vec2(8.0, 0.0));
            line(egui::vec2(-3.5, -7.0), egui::vec2(-3.5, 7.0));
            line(egui::vec2(3.5, -7.0), egui::vec2(3.5, 7.0));
        }
        View::Vocabulary => {
            // List with bullets.
            for y in [-5.0, 0.0, 5.0] {
                painter.circle_filled(center + egui::vec2(-6.5, y), 1.4, color);
                line(egui::vec2(-3.0, y), egui::vec2(8.0, y));
            }
        }
        View::Flashcards => {
            // Stacked cards.
            rect(1.0, -8.0, 10.0, 5.0);
            rect(-9.0, -5.0, 7.0, 9.0);
        }
        View::Graphs => {
            // Ascending bars.
            for (x, top) in [(-8.0, 1.0), (-2.5, -3.0), (3.5, -8.0)] {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        center + egui::vec2(x, top),
                        center + egui::vec2(x + 4.0, 8.0),
                    ),
                    r,
                    color,
                );
            }
        }
        View::Discover => {
            // Magnifying glass.
            painter.circle_stroke(center + egui::vec2(-2.0, -2.0), 5.5, stroke);
            line(egui::vec2(2.0, 2.0), egui::vec2(7.5, 7.5));
        }
        View::Export => {
            // Arrow leaving a tray (share/export).
            line(egui::vec2(0.0, 4.0), egui::vec2(0.0, -7.0));
            line(egui::vec2(-4.0, -3.0), egui::vec2(0.0, -7.0));
            line(egui::vec2(4.0, -3.0), egui::vec2(0.0, -7.0));
            line(egui::vec2(-8.0, 2.0), egui::vec2(-8.0, 8.0));
            line(egui::vec2(-8.0, 8.0), egui::vec2(8.0, 8.0));
            line(egui::vec2(8.0, 8.0), egui::vec2(8.0, 2.0));
        }
        View::Settings => {
            // Gear: ring with spokes.
            painter.circle_stroke(center, 4.5, stroke);
            for i in 0..6 {
                let a = (i as f32) * std::f32::consts::PI / 3.0;
                let dir = egui::vec2(a.cos(), a.sin());
                line(dir * 6.0, dir * 8.5);
            }
        }
        View::Help => {
            painter.text(
                center,
                egui::Align2::CENTER_CENTER,
                "?",
                egui::FontId::proportional(16.0),
                color,
            );
        }
    }
}

/// Tiny painted flags (production shows flag images next to the language
/// codes). Simplified tricolors/crosses — enough to read as flags at 22px.
/// Covers every production flag code (`src/web/flags/*.svg`): the 10 app
/// locales plus the `la`/`grc`/`other` learning-language profiles.
pub(crate) fn paint_flag(painter: &egui::Painter, rect: egui::Rect, code: &str) {
    let upper = code.to_uppercase();
    let fill = |r: egui::Rect, col: egui::Color32| {
        painter.rect_filled(r, egui::CornerRadius::ZERO, col);
    };
    let w = rect.width();
    let h = rect.height();
    let sub = |x1: f32, y1: f32, x2: f32, y2: f32| {
        egui::Rect::from_min_max(
            rect.min + egui::vec2(w * x1, h * y1),
            rect.min + egui::vec2(w * x2, h * y2),
        )
    };
    match upper.as_str() {
        "DE" => {
            fill(sub(0.0, 0.0, 1.0, 0.34), c(0x000000));
            fill(sub(0.0, 0.34, 1.0, 0.67), c(0xdd0000));
            fill(sub(0.0, 0.67, 1.0, 1.0), c(0xffce00));
        }
        "PL" => {
            fill(sub(0.0, 0.0, 1.0, 0.5), c(0xffffff));
            fill(sub(0.0, 0.5, 1.0, 1.0), c(0xdc143c));
        }
        "FR" => {
            fill(sub(0.0, 0.0, 0.34, 1.0), c(0x0055a5));
            fill(sub(0.34, 0.0, 0.67, 1.0), c(0xffffff));
            fill(sub(0.67, 0.0, 1.0, 1.0), c(0xef4135));
        }
        "IT" => {
            fill(sub(0.0, 0.0, 0.34, 1.0), c(0x009246));
            fill(sub(0.34, 0.0, 0.67, 1.0), c(0xffffff));
            fill(sub(0.67, 0.0, 1.0, 1.0), c(0xce2b37));
        }
        "ES" => {
            fill(sub(0.0, 0.0, 1.0, 0.25), c(0xaa151b));
            fill(sub(0.0, 0.25, 1.0, 0.75), c(0xf1bf00));
            fill(sub(0.0, 0.75, 1.0, 1.0), c(0xaa151b));
        }
        "EN" | "GB" => {
            // Union Jack (production `flags/en.svg`): navy field, white and
            // red diagonals, white-aproned red cross. The red diagonals are
            // centered rather than offset-clipped as in the SVG; at 22px the
            // difference is invisible and the charge still reads as the UK
            // flag instead of a plain cross.
            fill(rect, c(0x012169));
            let white_diag = egui::Stroke::new(h * 0.30, c(0xffffff));
            painter.line_segment([rect.left_top(), rect.right_bottom()], white_diag);
            painter.line_segment([rect.right_top(), rect.left_bottom()], white_diag);
            let red_diag = egui::Stroke::new(h * 0.17, c(0xc8102e));
            painter.line_segment([rect.left_top(), rect.right_bottom()], red_diag);
            painter.line_segment([rect.right_top(), rect.left_bottom()], red_diag);
            fill(sub(0.40, 0.0, 0.60, 1.0), c(0xffffff));
            fill(sub(0.0, 0.34, 1.0, 0.66), c(0xffffff));
            fill(sub(0.44, 0.0, 0.56, 1.0), c(0xc8102e));
            fill(sub(0.0, 0.42, 1.0, 0.58), c(0xc8102e));
        }
        "LA" => {
            // Latin (production `flags/la.svg`): Roman eagle on dark red.
            fill(rect, c(0x960400));
            let gold = c(0xfabf41);
            painter.circle_filled(rect.center(), h * 0.20, gold);
            fill(sub(0.22, 0.36, 0.78, 0.50), gold);
            fill(sub(0.40, 0.62, 0.60, 0.75), gold);
        }
        "GRC" => {
            // Ancient Greek (production `flags/grc.svg`): owl on orange.
            fill(rect, c(0xf28a00));
            let center = rect.center() + egui::vec2(0.0, -h * 0.04);
            painter.circle_filled(center, h * 0.25, c(0x2b2118));
            painter.circle_filled(
                center + egui::vec2(-w * 0.09, -h * 0.05),
                h * 0.05,
                c(0xffffff),
            );
            painter.circle_filled(
                center + egui::vec2(w * 0.09, -h * 0.05),
                h * 0.05,
                c(0xffffff),
            );
        }
        "OTHER" => {
            // Other language (production `flags/other.svg`): globe glyph.
            fill(rect, c(0xe8f0f8));
            let ring = egui::Stroke::new(1.4, c(0x32658a));
            let center = rect.center();
            let radius = h * 0.30;
            painter.circle_stroke(center, radius, ring);
            painter.line_segment(
                [
                    center + egui::vec2(-radius, 0.0),
                    center + egui::vec2(radius, 0.0),
                ],
                ring,
            );
            painter.line_segment(
                [
                    center + egui::vec2(0.0, -radius),
                    center + egui::vec2(0.0, radius),
                ],
                ring,
            );
        }
        "JA" => {
            fill(rect, c(0xffffff));
            painter.circle_filled(rect.center(), h * 0.3, c(0xbc002d));
        }
        "ZH" => {
            fill(rect, c(0xde2910));
            painter.circle_filled(
                rect.min + egui::vec2(w * 0.22, h * 0.28),
                h * 0.11,
                c(0xffde00),
            );
        }
        "UK" => {
            fill(sub(0.0, 0.0, 1.0, 0.5), c(0x005bbb));
            fill(sub(0.0, 0.5, 1.0, 1.0), c(0xffd500));
        }
        "RU" => {
            fill(sub(0.0, 0.0, 1.0, 0.34), c(0xffffff));
            fill(sub(0.34, 0.0, 1.0, 0.67), c(0x0039a6));
            fill(sub(0.0, 0.67, 1.0, 1.0), c(0xd52b1e));
        }
        _ => fill(rect, c(0x607d8b)),
    }
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(2),
        egui::Stroke::new(1.0, egui::Color32::from_white_alpha(70)),
        egui::StrokeKind::Inside,
    );
}

impl eframe::App for WordHunterApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let theme = self.data.prefs.theme.clone();
        if self.last_font_theme.as_deref() != Some(theme.as_str()) {
            crate::set_app_fonts(&ctx, theme == "pixel");
            self.last_font_theme = Some(theme.clone());
        }
        apply_theme(
            &ctx,
            &theme,
            self.data.prefs.touch_controls && !cfg!(target_os = "android"),
        );
        let tokens = tokens_for(&theme);
        // Interface scale (production `uiScale`, percent): apply the
        // egui zoom factor only when the pref changes.
        let ui_scale = self.data.prefs.ui_scale;
        if (ui_scale - self.last_ui_scale).abs() > 0.01 {
            ctx.set_zoom_factor((ui_scale / 100.0) as f32);
            self.last_ui_scale = ui_scale;
        }
        // Track the last-read text per language (production
        // `lastReadTextIds`); saves once per change.
        if let Some(id) = self.selected_text_id.clone() {
            let lang = self.data.text(&id).map(|text| {
                if text.language.trim().is_empty() {
                    self.data.prefs.learning_language.clone()
                } else {
                    text.language.clone()
                }
            });
            if let Some(lang) = lang {
                if self.data.prefs.last_read_text_ids.get(&lang) != Some(&id) {
                    self.data.prefs.last_read_text_ids.insert(lang, id);
                    self.save();
                }
            }
        }
        self.poll_update_check(&ctx);
        crate::tts::set_status_sound_volume(self.data.prefs.status_sound_volume);
        self.handle_shortcuts(&ctx);
        // Compact (Pocket-like) layout below this width: hamburger drawer
        // overlay instead of the desktop sidebar.
        let compact = ui.available_width() < 700.0;
        // Reader focus mode (production `readerFocusMode`, desktop
        // only): hides the sidebar + page header while reading.
        let focus_reader = !compact
            && !cfg!(target_os = "android")
            && self.view == View::Reader
            && self.data.prefs.reader_focus_mode;

        // ---- Left sidebar (desktop column; hamburger drawer when compact) ----
        if !compact && !focus_reader {
            egui::Panel::left("sidebar")
                .default_size(240.0)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(tokens.sidebar_bg)
                        .inner_margin(egui::Margin::same(20)),
                )
                .show(ui, |ui| {
                    self.sidebar_content(ui, &tokens, compact);
                });
        } else if self.sidebar_open {
            // Pocket drawer: an overlay area on top of the content (like the
            // production Android drawer), not a space-reserving panel — a
            // panel would push/clip the main content instead of covering it.
            let drawer = egui::Area::new(egui::Id::new("pocket-drawer"))
                .fixed_pos(ctx.content_rect().min)
                .order(egui::Order::Foreground)
                .movable(false)
                .sense(egui::Sense::click())
                .show(&ctx, |ui| {
                    egui::Frame::new()
                        .fill(tokens.sidebar_bg)
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(264.0);
                            // Full-height drawer (minus frame margins) on any
                            // screen height; also drives the theme-button
                            // pinning via ui.available_height() below.
                            ui.set_height((ctx.content_rect().height() - 24.0).max(0.0));
                            self.sidebar_content(ui, &tokens, compact)
                        })
                });
            // Tap outside the drawer closes it (the press that opened it via
            // the hamburger is inside the drawer rect, so it cannot
            // immediately re-close it; nav selection also closes — see
            // sidebar_content).
            let drawer_rect = drawer.response.rect;
            let outside_press = ctx.input(|i| {
                i.pointer.primary_pressed()
                    && i.pointer
                        .interact_pos()
                        .or_else(|| i.pointer.press_origin())
                        .map_or(false, |pos| !drawer_rect.contains(pos))
            });
            if outside_press {
                self.sidebar_open = false;
            }
        }

        // Compact (Pocket) layout navigates via the hamburger drawer in
        // the header, mirroring the production Android app — there is no
        // bottom tab bar.

        // ---- Bottom status bar (desktop layout only) ----
        if !compact {
            egui::Panel::bottom("statusbar").show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(status) = &self.status {
                        ui.label(egui::RichText::new(status.clone()).color(tokens.muted));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let texts = self.data.texts.len();
                        let words = self.data.profile().map(|p| p.vocab.len()).unwrap_or(0);
                        ui.label(
                            egui::RichText::new(format!(
                                "{} texts · {} words · {} due",
                                texts,
                                words,
                                self.due_count()
                            ))
                            .color(tokens.muted),
                        );
                    });
                });
            });
        }

        // ---- Main column: page header + active view ----
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(tokens.bg)
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ui, |ui| {
                if !focus_reader {
                    ui.horizontal(|ui| {
                        if compact {
                            // Hamburger (production Pocket top-left button).
                            let (rect, response) = ui
                                .allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::click());
                            let p = ui.painter().clone();
                            p.rect_filled(rect, egui::CornerRadius::same(6), tokens.accent);
                            for dy in [-6.0, 0.0, 6.0] {
                                p.line_segment(
                                    [
                                        rect.center() + egui::vec2(-8.0, dy),
                                        rect.center() + egui::vec2(8.0, dy),
                                    ],
                                    egui::Stroke::new(2.0, tokens.accent_ink),
                                );
                            }
                            if response.clicked() {
                                self.sidebar_open = !self.sidebar_open;
                            }
                            ui.add_space(6.0);
                        }
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new(self.view.eyebrow())
                                    .small()
                                    .strong()
                                    .color(tokens.muted),
                            );
                            ui.label(
                                egui::RichText::new(self.t(self.view.i18n_key()))
                                    .size(26.0)
                                    .strong()
                                    .font(crate::app::heading_font(26.0, &self.data.prefs.theme))
                                    .color(tokens.ink),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let words = self.data.profile().map(|p| p.vocab.len()).unwrap_or(0);
                            if compact {
                                ui.label(
                                    egui::RichText::new(format!("{words} in vocab"))
                                        .strong()
                                        .color(tokens.ink),
                                );
                                ui.label(egui::RichText::new("·").color(tokens.muted));
                                ui.label(
                                    egui::RichText::new(format!("Due: {}", self.due_count()))
                                        .color(tokens.green),
                                );
                            } else {
                                // Production header: status counts with icons, the
                                // vocab total, then circular refresh/theme buttons.
                                // Added right-to-left, so theme ends up rightmost.
                                let circle_btn = |ui: &mut egui::Ui, glyph: &str, hover: &str| {
                                    ui.add(
                                        egui::Button::new(
                                            egui::RichText::new(glyph).size(16.0).color(tokens.ink),
                                        )
                                        .corner_radius(egui::CornerRadius::same(16))
                                        .min_size(egui::vec2(32.0, 32.0))
                                        .fill(tokens.panel_strong)
                                        .stroke(egui::Stroke::new(1.0, tokens.line)),
                                    )
                                    .on_hover_text(hover)
                                    .clicked()
                                };
                                if circle_btn(ui, "◐", "Theme") {
                                    self.cycle_theme();
                                }
                                if circle_btn(ui, "↻", "Reload data") {
                                    if let Ok(data) = self.store.load() {
                                        self.data = data;
                                        self.reload_locale();
                                        self.status = Some("Data reloaded".to_string());
                                    }
                                }
                                ui.add_space(8.0);
                                ui.label(
                                    egui::RichText::new(format!("{words} in vocab"))
                                        .strong()
                                        .color(tokens.ink),
                                );
                                let (known, learning, new_words) = match self.data.profile() {
                                    Some(p) => {
                                        let mut known = 0usize;
                                        let mut learning = 0usize;
                                        let mut new_words = 0usize;
                                        for w in p.vocab.values() {
                                            match w.status.as_str() {
                                                "known" => known += 1,
                                                "learning" => learning += 1,
                                                "new" => new_words += 1,
                                                _ => {}
                                            }
                                        }
                                        (known, learning, new_words)
                                    }
                                    None => (0, 0, 0),
                                };
                                ui.add_space(12.0);
                                ui.label(
                                    egui::RichText::new(format!("★ {new_words}"))
                                        .color(tokens.muted),
                                );
                                ui.add_space(12.0);
                                ui.label(
                                    egui::RichText::new(format!("✎ {learning}")).color(tokens.blue),
                                );
                                ui.add_space(12.0);
                                ui.label(
                                    egui::RichText::new(format!("✓ {known}")).color(tokens.green),
                                );
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(10.0);
                }
                if compact {
                    if let Some(status) = &self.status {
                        let s = status.clone();
                        ui.label(egui::RichText::new(s).color(tokens.muted).small());
                        ui.add_space(4.0);
                    }
                }

                match self.view {
                    View::Library => crate::views::library::show(self, ui),
                    View::Reader => crate::views::reader::show(self, ui),
                    View::Translator => crate::views::translator::show(self, ui),
                    View::Discover => crate::views::discover::show(self, ui),
                    View::Vocabulary => crate::views::vocab::show(self, ui),
                    View::Flashcards => crate::views::flashcards::show(self, ui),
                    View::Graphs => crate::views::graphs::show(self, ui),
                    View::Export => crate::views::export::show(self, ui),
                    View::Settings => crate::views::settings::show(self, ui),
                    View::Help => crate::views::help::show(self, ui),
                }
            });

        if self.show_onboarding {
            self.show_onboarding_window(ui.ctx());
        }
        if self.update_available.is_some() {
            self.show_update_window(ui.ctx());
        }
    }
}
