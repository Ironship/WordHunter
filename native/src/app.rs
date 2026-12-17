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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Library,
    Reader,
    Vocabulary,
    Flashcards,
    Graphs,
    Translator,
    Settings,
    Help,
}

impl View {
    pub fn all() -> [View; 8] {
        [
            View::Library,
            View::Reader,
            View::Vocabulary,
            View::Flashcards,
            View::Graphs,
            View::Translator,
            View::Settings,
            View::Help,
        ]
    }

    pub fn i18n_key(self) -> &'static str {
        match self {
            View::Library => "nav.library",
            View::Reader => "nav.reader",
            View::Vocabulary => "nav.vocabulary",
            View::Flashcards => "nav.flashcards",
            View::Graphs => "nav.graphs",
            View::Translator => "nav.translator",
            View::Settings => "nav.settings",
            View::Help => "nav.help",
        }
    }

    /// Small-caps section label above the page title (production eyebrow).
    pub fn eyebrow(self) -> &'static str {
        match self {
            View::Library => "CATALOGUE",
            View::Reader => "READING",
            View::Vocabulary => "VOCABULARY",
            View::Flashcards => "REVIEW",
            View::Graphs => "PROGRESS",
            View::Translator => "TRANSLATOR",
            View::Settings => "SETTINGS",
            View::Help => "HELP",
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            View::Library => "Alt+B",
            View::Reader => "Alt+R",
            View::Vocabulary => "Alt+V",
            View::Flashcards => "Alt+F",
            View::Graphs => "Alt+G",
            View::Translator => "Alt+T",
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
}

fn c(hex: u32) -> egui::Color32 {
    egui::Color32::from_rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

pub fn tokens_for(theme: &str) -> ThemeTokens {
    match theme {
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
        },
    }
}

pub fn theme_names() -> [&'static str; 5] {
    ["familiar", "alt", "classic-light", "classic-dark", "pixel"]
}

fn apply_theme(ctx: &egui::Context, theme: &str) {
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
    let mut widget = |fill: egui::Color32, weak: egui::Color32, fg: egui::Color32| {
        let mut w = egui::style::WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: weak,
            bg_stroke: line_stroke,
            fg_stroke: egui::Stroke::new(1.0, fg),
            corner_radius: corner,
            expansion: 0.0,
        };
        w
    };
    visuals.widgets.noninteractive = widget(t.panel, t.panel_strong, t.ink);
    visuals.widgets.inactive = widget(t.panel_strong, t.panel, t.ink);
    visuals.widgets.hovered = widget(
        t.accent.gamma_multiply(0.30),
        t.panel_strong,
        t.ink,
    );
    visuals.widgets.active = widget(t.accent, t.accent, t.accent_ink);
    visuals.widgets.open = widget(t.panel_strong, t.panel_strong, t.ink);

    let mut style = egui::Style::default();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(10.0, 7.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.indent = 18.0;
    style.spacing.interact_size = egui::vec2(40.0, 22.0);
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
    strings: HashMap<String, String>,
}

const EN_JSON: &str = include_str!("../../src/web/i18n/en.json");
const PL_JSON: &str = include_str!("../../src/web/i18n/pl.json");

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
            out.insert(prefix.to_string(), s.clone());
        }
        _ => {}
    }
}

fn load_strings(locale: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(EN_JSON) {
        flatten(&v, "", &mut out);
    }
    if locale == "pl" {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(PL_JSON) {
            flatten(&v, "", &mut out);
        }
    }
    out
}

impl WordHunterApp {
    pub fn new() -> Self {
        let store = Store::new();
        let data = store.load().unwrap_or_else(|e| {
            eprintln!("failed to load native store: {e}");
            crate::model::seed_data()
        });
        let strings = load_strings(&data.prefs.locale);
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
            strings,
        };
        app.status = Some("Word Hunter native experiment (egui/glow)".to_string());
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
        } else if pressed(egui::Key::S) {
            self.view = View::Settings;
        }
    }
}

impl eframe::App for WordHunterApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let theme = self.data.prefs.theme.clone();
        apply_theme(&ctx, &theme);
        let tokens = tokens_for(&theme);
        self.handle_shortcuts(&ctx);

        // ---- Left sidebar (mirrors the production navigation column) ----
        egui::Panel::left("sidebar")
            .default_size(212.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(tokens.sidebar_bg)
                    .inner_margin(egui::Margin::same(12)),
            )
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.label(
                        egui::RichText::new(self.t("app.title"))
                            .strong()
                            .size(17.0)
                            .color(tokens.sidebar_ink),
                    );
                    ui.add_space(6.0);
                    // Language row: native (interface lang) -> learning lang.
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(self.data.prefs.locale.to_uppercase())
                                .small()
                                .color(tokens.muted),
                        );
                        ui.label(
                            egui::RichText::new("→")
                                .small()
                                .color(tokens.muted),
                        );
                        let lang = self.current_lang();
                        let codes: Vec<String> =
                            self.data.profiles.keys().cloned().collect();
                        egui::ComboBox::from_id_salt("lang")
                            .selected_text(lang.clone())
                            .show_ui(ui, |ui| {
                                for code in &codes {
                                    if ui
                                        .selectable_label(&lang == code, code.clone())
                                        .clicked()
                                    {
                                        self.data.prefs.learning_language =
                                            code.clone();
                                        self.save();
                                    }
                                }
                            });
                    });
                    ui.add_space(14.0);
                    for view in View::all() {
                        let selected = self.view == view;
                        ui.horizontal(|ui| {
                            let fill = if selected {
                                tokens.sidebar_active
                            } else {
                                egui::Color32::TRANSPARENT
                            };
                            let stroke = if selected {
                                egui::Stroke::new(1.0, tokens.accent)
                            } else {
                                egui::Stroke::NONE
                            };
                            let btn = egui::Button::new(
                                egui::RichText::new(self.t(view.i18n_key()))
                                    .color(tokens.sidebar_ink)
                                    .size(15.0),
                            )
                            .fill(fill)
                            .stroke(stroke)
                            .min_size(egui::vec2(150.0, 34.0));
                            if ui.add(btn).clicked() {
                                self.view = view;
                            }
                            ui.label(
                                egui::RichText::new(view.shortcut())
                                    .small()
                                    .color(tokens.muted),
                            );
                        });
                        ui.add_space(3.0);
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
            });

        // ---- Bottom status bar ----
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

        // ---- Main column: page header + active view ----
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(tokens.bg)
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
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
                                .color(tokens.ink),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let words = self.data.profile().map(|p| p.vocab.len()).unwrap_or(0);
                        ui.label(
                            egui::RichText::new(format!("{words} in vocab"))
                                .strong()
                                .color(tokens.ink),
                        );
                        ui.label(egui::RichText::new("·").color(tokens.muted));
                        ui.label(
                            egui::RichText::new(format!("✓ {}", self.due_count()))
                                .color(tokens.green),
                        );
                    });
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(10.0);

                match self.view {
                    View::Library => crate::views::library::show(self, ui),
                    View::Reader => crate::views::reader::show(self, ui),
                    View::Vocabulary => crate::views::vocab::show(self, ui),
                    View::Flashcards => crate::views::flashcards::show(self, ui),
                    View::Graphs => crate::views::graphs::show(self, ui),
                    View::Translator => crate::views::translator::show(self, ui),
                    View::Settings => crate::views::settings::show(self, ui),
                    View::Help => crate::views::help::show(self, ui),
                }
            });
    }
}
