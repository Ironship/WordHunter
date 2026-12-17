//! Application shell: navigation, top/bottom bars, theming, i18n.
//!
//! View modules live in `crate::views::*` and receive `&mut WordHunterApp`
//! plus `&mut egui::Ui`. Everything they need is in the public fields below.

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

pub fn theme_names() -> [&'static str; 5] {
    ["familiar", "alt", "classic-light", "classic-dark", "pixel"]
}

fn apply_theme(ctx: &egui::Context, theme: &str) {
    let mut visuals = match theme {
        "alt" => egui::Visuals::dark(),
        "classic-light" => egui::Visuals::light(),
        "classic-dark" => egui::Visuals::dark(),
        "pixel" => egui::Visuals::dark(),
        _ => egui::Visuals::dark(), // familiar
    };
    match theme {
        "alt" => {
            visuals.panel_fill = egui::Color32::from_rgb(0x2a, 0x16, 0x26);
            visuals.window_fill = egui::Color32::from_rgb(0x38, 0x1d, 0x33);
            visuals.hyperlink_color = egui::Color32::from_rgb(0xff, 0x8c, 0x42);
            visuals.selection.bg_fill = egui::Color32::from_rgb(0xd9, 0x63, 0x2d);
        }
        "classic-light" => {
            visuals.panel_fill = egui::Color32::from_rgb(0xf5, 0xf1, 0xe8);
            visuals.window_fill = egui::Color32::from_rgb(0xff, 0xfb, 0xf2);
            visuals.selection.bg_fill = egui::Color32::from_rgb(0x8f, 0xb8, 0x9a);
        }
        "classic-dark" => {
            visuals.panel_fill = egui::Color32::from_rgb(0x1e, 0x1e, 0x1e);
            visuals.window_fill = egui::Color32::from_rgb(0x28, 0x28, 0x28);
        }
        "pixel" => {
            visuals.panel_fill = egui::Color32::from_rgb(0x07, 0x16, 0x26);
            visuals.window_fill = egui::Color32::from_rgb(0x0b, 0x22, 0x38);
            visuals.hyperlink_color = egui::Color32::from_rgb(0xff, 0xd2, 0x3f);
            visuals.selection.bg_fill = egui::Color32::from_rgb(0x2e, 0x7d, 0xb8);
        }
        _ => {
            // familiar: cool blue
            visuals.panel_fill = egui::Color32::from_rgb(0x0f, 0x1b, 0x2d);
            visuals.window_fill = egui::Color32::from_rgb(0x16, 0x27, 0x3f);
            visuals.hyperlink_color = egui::Color32::from_rgb(0x4d, 0xa3, 0xff);
            visuals.selection.bg_fill = egui::Color32::from_rgb(0x2b, 0x62, 0xa8);
        }
    }
    ctx.set_visuals(visuals);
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
        apply_theme(&ctx, &self.data.prefs.theme.clone());
        self.handle_shortcuts(&ctx);

        egui::Panel::top("topbar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading(self.t("app.title"));
                ui.separator();
                for view in View::all() {
                    let selected = self.view == view;
                    if ui
                        .selectable_label(selected, self.t(view.i18n_key()))
                        .clicked()
                    {
                        self.view = view;
                    }
                }
                ui.separator();
                // Learning language selector.
                let lang = self.current_lang();
                let codes: Vec<String> = self.data.profiles.keys().cloned().collect();
                egui::ComboBox::from_id_salt("lang")
                    .selected_text(lang.clone())
                    .show_ui(ui, |ui| {
                        for code in &codes {
                            if ui.selectable_label(&lang == code, code.clone()).clicked() {
                                self.data.prefs.learning_language = code.clone();
                                self.save();
                            }
                        }
                    });
                if ui.button("Theme").clicked() {
                    self.cycle_theme();
                }
            });
        });

        egui::Panel::bottom("statusbar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(status) = &self.status {
                    ui.label(status.clone());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let texts = self.data.texts.len();
                    let words = self.data.profile().map(|p| p.vocab.len()).unwrap_or(0);
                    ui.label(format!(
                        "{} texts · {} words · {} due",
                        texts,
                        words,
                        self.due_count()
                    ));
                });
            });
        });

        egui::CentralPanel::default().show(ui, |ui| match self.view {
            View::Library => crate::views::library::show(self, ui),
            View::Reader => crate::views::reader::show(self, ui),
            View::Vocabulary => crate::views::vocab::show(self, ui),
            View::Flashcards => crate::views::flashcards::show(self, ui),
            View::Graphs => crate::views::graphs::show(self, ui),
            View::Translator => crate::views::translator::show(self, ui),
            View::Settings => crate::views::settings::show(self, ui),
            View::Help => crate::views::help::show(self, ui),
        });
    }
}
