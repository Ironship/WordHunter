//! Settings view: appearance, languages, reader, learning prefs, data path,
//! and a two-step reset of the experiment data. Changes autosave immediately
//! (like the web build), except free-text fields which have explicit Save
//! buttons so we don't write the file on every keystroke.

use crate::app::WordHunterApp;
use crate::model::VocabStatus;
use eframe::egui;
use std::sync::{Mutex, OnceLock};

/// Armed flag for the two-step "reset experiment data" confirmation.
fn reset_armed() -> &'static Mutex<bool> {
    static ARMED: OnceLock<Mutex<bool>> = OnceLock::new();
    ARMED.get_or_init(|| Mutex::new(false))
}

/// Draft for the learning-language text field (`None` = not yet initialized
/// from prefs this run, so it picks up external changes like a reset).
fn learning_lang_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

/// Draft for the dictionary URL text field (saved explicitly, not per keystroke).
fn dictionary_url_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

/// Drafts for the AI explanation endpoint/model/API-key fields (saved
/// explicitly via one Save button, like the dictionary URL).
fn ai_endpoint_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

fn ai_model_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

fn ai_api_key_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

/// Drafts for the translator fields (DeepL key, LM Studio endpoint/model),
/// saved explicitly via one Save button, like the AI fields above.
fn deepl_api_key_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

fn lmstudio_endpoint_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

fn lmstudio_model_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

/// Armed flag for the two-step "import production data" confirmation.
fn import_armed() -> &'static Mutex<bool> {
    static ARMED: OnceLock<Mutex<bool>> = OnceLock::new();
    ARMED.get_or_init(|| Mutex::new(false))
}

/// Draft for the production data directory text field; initialized once from
/// `default_production_dir()` so edits survive redraws.
fn production_dir_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

/// Default production (Tauri app) data directory for this OS. The app folder
/// name mirrors `APP_NAME` in src-tauri (`WordHunter`): Windows uses
/// %APPDATA%, macOS ~/Library/Application Support, Linux $XDG_DATA_HOME or
/// ~/.local/share. A production install with a custom data folder shows up
/// as a different path — the field is editable for that case.
fn default_production_dir() -> std::path::PathBuf {
    const APP_NAME: &str = "WordHunter";
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return std::path::PathBuf::from(appdata).join(APP_NAME);
            }
        }
        if let Ok(home) = std::env::var("USERPROFILE") {
            if !home.trim().is_empty() {
                return std::path::PathBuf::from(home)
                    .join("AppData")
                    .join("Roaming")
                    .join(APP_NAME);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return std::path::PathBuf::from(home)
                    .join("Library/Application Support")
                    .join(APP_NAME);
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return std::path::PathBuf::from(xdg).join(APP_NAME);
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return std::path::PathBuf::from(home)
                    .join(".local/share")
                    .join(APP_NAME);
            }
        }
    }
    std::path::PathBuf::from(APP_NAME)
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    // Page title/eyebrow come from the app shell header.

    // --- Appearance: theme + interface language ---------------------------
    egui::CollapsingHeader::new(app.t("settings.appearanceHeading"))
        .default_open(true)
        .show(ui, |ui| {
            // Theme.
            ui.horizontal(|ui| {
                ui.label(app.t("settings.theme"));
                let current = app.data.prefs.theme.clone();
                let mut chosen: Option<String> = None;
                egui::ComboBox::from_id_salt("settings-theme")
                    .selected_text(current.clone())
                    .show_ui(ui, |ui| {
                        for name in crate::app::theme_names() {
                            if ui.selectable_label(current == name, name).clicked() {
                                chosen = Some(name.to_string());
                            }
                        }
                    });
                if let Some(name) = chosen {
                    if name != app.data.prefs.theme {
                        app.data.prefs.theme = name;
                        app.save();
                    }
                }
            });

            // Interface language (en/pl only in this experiment).
            ui.horizontal(|ui| {
                ui.label("Interface language");
                let current = app.data.prefs.locale.clone();
                let mut chosen: Option<String> = None;
                egui::ComboBox::from_id_salt("settings-locale")
                    .selected_text(current.clone())
                    .show_ui(ui, |ui| {
                        for (code, label) in [("en", "English"), ("pl", "Polski")] {
                            if ui.selectable_label(current == code, label).clicked() {
                                chosen = Some(code.to_string());
                            }
                        }
                    });
                if let Some(code) = chosen {
                    if code != app.data.prefs.locale {
                        app.data.prefs.locale = code;
                        app.reload_locale();
                        app.save();
                    }
                }
            });
            ui.label(
                "Only English and Polish are bundled in this experiment; \
                 other locales fall back to English.",
            );
        });

    // --- Learning language --------------------------------------------------
    egui::CollapsingHeader::new("Learning language")
        .default_open(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let mut draft = learning_lang_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let buf = draft.get_or_insert_with(|| app.data.prefs.learning_language.clone());
                ui.add(egui::TextEdit::singleline(buf).desired_width(80.0));
                let typed = buf.clone();
                drop(draft);
                if ui.button("Add / switch profile").clicked() {
                    let code = typed.trim().to_lowercase();
                    if !code.is_empty() {
                        app.data.ensure_profile(&code, &code);
                        app.data.prefs.learning_language = code.clone();
                        app.save();
                        app.set_status(format!("Learning language: {code}"));
                    }
                }
            });
            let codes: Vec<String> = app.data.profiles.keys().cloned().collect();
            if codes.is_empty() {
                ui.label("No profiles yet.");
            } else {
                ui.label(format!("Profiles: {}", codes.join(", ")));
            }
        });

    // --- Reader -------------------------------------------------------------
    egui::CollapsingHeader::new(app.t("settings.groupReader"))
        .default_open(true)
        .show(ui, |ui| {
            // Reader font family ("serif" | "sans" | "dyslexia"; consumption
            // by the reader view is handled there).
            ui.horizontal(|ui| {
                ui.label("Reader font family");
                let current = app.data.prefs.reader_font_family.clone();
                let selected_label = match current.as_str() {
                    "sans" => "Sans",
                    "dyslexia" => "Dyslexia-friendly",
                    _ => "Serif",
                };
                let mut chosen: Option<String> = None;
                egui::ComboBox::from_id_salt("settings-reader-font-family")
                    .selected_text(selected_label)
                    .show_ui(ui, |ui| {
                        for (code, label) in [
                            ("serif", "Serif"),
                            ("sans", "Sans"),
                            ("dyslexia", "Dyslexia-friendly"),
                        ] {
                            if ui.selectable_label(current == code, label).clicked() {
                                chosen = Some(code.to_string());
                            }
                        }
                    });
                if let Some(code) = chosen {
                    if code != app.data.prefs.reader_font_family {
                        app.data.prefs.reader_font_family = code;
                        app.save();
                    }
                }
            });
            let size_label = format!("{:.0}px", app.data.prefs.reader_font_size);
            let resp = ui.add(
                egui::Slider::new(&mut app.data.prefs.reader_font_size, 12.0..=32.0)
                    .text(size_label),
            );
            if resp.changed() {
                app.save();
            }
            ui.label("Reader font size");
        });

    // --- Learning -----------------------------------------------------------
    egui::CollapsingHeader::new(app.t("settings.groupLearningDisplay"))
        .default_open(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("SRS algorithm");
                let current = app.data.prefs.srs_algorithm.clone();
                let mut chosen: Option<String> = None;
                egui::ComboBox::from_id_salt("settings-srs")
                    .selected_text(current.clone())
                    .show_ui(ui, |ui| {
                        for (code, label) in [("sm2", "SM-2"), ("fsrs", "FSRS")] {
                            if ui.selectable_label(current == code, label).clicked() {
                                chosen = Some(code.to_string());
                            }
                        }
                    });
                if let Some(code) = chosen {
                    if code != app.data.prefs.srs_algorithm {
                        app.data.prefs.srs_algorithm = code;
                        app.save();
                    }
                }
            });

            let r = ui.checkbox(
                &mut app.data.prefs.auto_add_learning_only,
                "Auto-add words as Learning only",
            );
            if r.changed() {
                app.save();
            }
            let r = ui.checkbox(
                &mut app.data.prefs.hide_known_ignored,
                "Hide Known / Ignored words in the reader",
            );
            if r.changed() {
                app.save();
            }
            let r = ui.checkbox(
                &mut app.data.prefs.highlight_new,
                "Highlight new words in the reader",
            );
            if r.changed() {
                app.save();
            }
        });

    // --- Anki export ----------------------------------------------------------
    egui::CollapsingHeader::new("Anki export")
        .default_open(true)
        .show(ui, |ui| {
            ui.label("Statuses included in the Anki TSV export:");
            // Rebuilt in canonical VocabStatus::all() order on any change,
            // so the stored vec never gains duplicates. An empty selection
            // is allowed here; the export view then reports that no words
            // match the selected statuses.
            let mut selected: Vec<String> = Vec::new();
            let mut changed = false;
            ui.horizontal_wrapped(|ui| {
                for status in VocabStatus::all() {
                    let code = status.as_str();
                    let label = match status {
                        VocabStatus::New => "New",
                        VocabStatus::Learning => "Learning",
                        VocabStatus::Known => "Known",
                        VocabStatus::Ignored => "Ignored",
                    };
                    let mut checked = app
                        .data
                        .prefs
                        .anki_export_statuses
                        .iter()
                        .any(|s| s == code);
                    if ui.checkbox(&mut checked, label).changed() {
                        changed = true;
                    }
                    if checked {
                        selected.push(code.to_string());
                    }
                }
            });
            if changed {
                app.data.prefs.anki_export_statuses = selected;
                app.save();
            }
        });

    // --- Dictionary URL -------------------------------------------------------
    egui::CollapsingHeader::new("Dictionary")
        .default_open(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let mut draft = dictionary_url_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let buf = draft.get_or_insert_with(|| app.data.prefs.dictionary_url.clone());
                ui.add(
                    egui::TextEdit::singleline(buf)
                        .desired_width(360.0)
                        .hint_text("https://…/{{word}}"),
                );
                let typed = buf.clone();
                drop(draft);
                if ui.button("Save").clicked() {
                    app.data.prefs.dictionary_url = typed;
                    app.save();
                    app.set_status("Dictionary URL saved.");
                }
            });
            ui.label("Use {{word}} as the placeholder for the looked-up word.");
        });

    // --- AI explanations --------------------------------------------------------
    egui::CollapsingHeader::new("AI explanations")
        .default_open(true)
        .show(ui, |ui| {
            let mut endpoint_typed = String::new();
            let mut model_typed = String::new();
            let mut key_typed = String::new();
            ui.label("Endpoint");
            ui.horizontal(|ui| {
                let mut draft = ai_endpoint_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let buf = draft.get_or_insert_with(|| app.data.prefs.ai_endpoint.clone());
                ui.add(
                    egui::TextEdit::singleline(buf)
                        .desired_width(360.0)
                        .hint_text("https://api.openai.com/v1/chat/completions"),
                );
                endpoint_typed = buf.clone();
                drop(draft);
            });
            ui.label("Model");
            ui.horizontal(|ui| {
                let mut draft = ai_model_draft().lock().unwrap_or_else(|e| e.into_inner());
                let buf = draft.get_or_insert_with(|| app.data.prefs.ai_model.clone());
                ui.add(
                    egui::TextEdit::singleline(buf)
                        .desired_width(240.0)
                        .hint_text("gpt-4o-mini"),
                );
                model_typed = buf.clone();
                drop(draft);
            });
            ui.label("API key");
            ui.horizontal(|ui| {
                let mut draft = ai_api_key_draft().lock().unwrap_or_else(|e| e.into_inner());
                let buf = draft.get_or_insert_with(|| app.data.prefs.ai_api_key.clone());
                ui.add(
                    egui::TextEdit::singleline(buf)
                        .desired_width(360.0)
                        .password(true)
                        .hint_text("sk-…"),
                );
                key_typed = buf.clone();
                drop(draft);
            });
            if ui.button("Save").clicked() {
                app.data.prefs.ai_endpoint = endpoint_typed;
                app.data.prefs.ai_model = model_typed;
                app.data.prefs.ai_api_key = key_typed;
                app.save();
                app.set_status("AI settings saved.");
            }
            ui.label(
                "Sent from this device to the endpoint above by the reader's \
                 “Explain with AI” button. Leave the endpoint empty to disable.",
            );
        });

    // --- Translator -----------------------------------------------------------
    egui::CollapsingHeader::new("Translator")
        .default_open(true)
        .show(ui, |ui| {
            // Provider: immediate-save ComboBox, like theme/SRS above.
            ui.horizontal(|ui| {
                ui.label("Translation provider");
                let current = app.data.prefs.translation_provider.clone();
                let selected_label = match current.as_str() {
                    "deepl" => "DeepL",
                    "lmstudio" => "LM Studio",
                    _ => "Google",
                };
                let mut chosen: Option<String> = None;
                egui::ComboBox::from_id_salt("settings-translation-provider")
                    .selected_text(selected_label)
                    .show_ui(ui, |ui| {
                        for (code, label) in [
                            ("google", "Google"),
                            ("deepl", "DeepL"),
                            ("lmstudio", "LM Studio"),
                        ] {
                            if ui.selectable_label(current == code, label).clicked() {
                                chosen = Some(code.to_string());
                            }
                        }
                    });
                if let Some(code) = chosen {
                    if code != app.data.prefs.translation_provider {
                        app.data.prefs.translation_provider = code;
                        app.save();
                    }
                }
            });
            let r = ui.checkbox(
                &mut app.data.prefs.auto_translate_words,
                "Auto-translate words",
            );
            if r.changed() {
                app.save();
            }
            // Free-text fields: drafts with one Save button, like the AI
            // explanations section above.
            let mut deepl_key_typed = String::new();
            let mut lm_endpoint_typed = String::new();
            let mut lm_model_typed = String::new();
            ui.label("DeepL API key");
            ui.horizontal(|ui| {
                let mut draft = deepl_api_key_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let buf = draft.get_or_insert_with(|| app.data.prefs.deepl_api_key.clone());
                ui.add(
                    egui::TextEdit::singleline(buf)
                        .desired_width(360.0)
                        .password(true)
                        .hint_text("DeepL-Auth-Key …"),
                );
                deepl_key_typed = buf.clone();
                drop(draft);
            });
            ui.label("LM Studio endpoint");
            ui.horizontal(|ui| {
                let mut draft = lmstudio_endpoint_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let buf = draft.get_or_insert_with(|| app.data.prefs.lmstudio_endpoint.clone());
                ui.add(
                    egui::TextEdit::singleline(buf)
                        .desired_width(360.0)
                        .hint_text("http://127.0.0.1:1234/v1/chat/completions"),
                );
                lm_endpoint_typed = buf.clone();
                drop(draft);
            });
            ui.label("LM Studio model");
            ui.horizontal(|ui| {
                let mut draft = lmstudio_model_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let buf = draft.get_or_insert_with(|| app.data.prefs.lmstudio_model.clone());
                ui.add(
                    egui::TextEdit::singleline(buf)
                        .desired_width(240.0)
                        .hint_text("local-model"),
                );
                lm_model_typed = buf.clone();
                drop(draft);
            });
            if ui.button("Save").clicked() {
                app.data.prefs.deepl_api_key = deepl_key_typed;
                app.data.prefs.lmstudio_endpoint = lm_endpoint_typed;
                app.data.prefs.lmstudio_model = lm_model_typed;
                app.save();
                app.set_status("Translator settings saved.");
            }
            ui.label(
                "Used by the reader word panel's Auto-translate button (and \
                 automatically for words without a translation when \
                 “Auto-translate words” is on).",
            );
        });

    // --- Data -----------------------------------------------------------------
    egui::CollapsingHeader::new(app.t("settings.dataEyebrow"))
        .default_open(true)
        .show(ui, |ui| {
            let current = app.current_lang();
            let path = app.store.path().display().to_string();
            ui.label(format!("Learning language: {current}"));
            ui.label(format!("Data file: {path}"));
        });

    // --- Production data import ----------------------------------------------
    egui::CollapsingHeader::new("Production data")
        .default_open(true)
        .show(ui, |ui| {
            let path_str = {
                let mut draft = production_dir_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let buf =
                    draft.get_or_insert_with(|| default_production_dir().display().to_string());
                ui.add(
                    egui::TextEdit::singleline(buf)
                        .desired_width(360.0)
                        .hint_text("Production data directory"),
                );
                buf.clone()
            };
            ui.label(
                "Reads the Tauri app's records/v1 store (read-only). \
                 Native state.yaml is overwritten after confirm.",
            );
            let mut do_import = false;
            {
                let mut armed = import_armed().lock().unwrap_or_else(|e| e.into_inner());
                if *armed {
                    ui.label(
                        "This replaces ALL native experiment data with the \
                         production records from the folder above.",
                    );
                    do_import = ui.button("Confirm import").clicked();
                    if ui.button("Cancel").clicked() {
                        *armed = false;
                    }
                    if do_import {
                        *armed = false;
                    }
                } else if ui.button("Import production data").clicked() {
                    *armed = true;
                }
            }
            if do_import {
                let dir = std::path::Path::new(&path_str);
                match crate::store::import_production(dir) {
                    Ok((data, report)) => {
                        app.data = data;
                        app.save();
                        app.reload_locale();
                        app.selected_text_id = app.data.texts.first().map(|t| t.id.clone());
                        *learning_lang_draft()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = None;
                        *dictionary_url_draft()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = None;
                        *ai_endpoint_draft()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = None;
                        *ai_model_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
                        *ai_api_key_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
                        *deepl_api_key_draft()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = None;
                        *lmstudio_endpoint_draft()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = None;
                        *lmstudio_model_draft()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = None;
                        app.set_status(format!(
                            "Imported {} texts, {} words ({} profiles).",
                            report.texts, report.vocab_words, report.profiles
                        ));
                    }
                    Err(e) => {
                        app.set_status(format!("Production import failed: {e}"));
                    }
                }
            }
        });

    // --- Danger zone ----------------------------------------------------------
    ui.separator();
    egui::CollapsingHeader::new("Danger zone")
        .default_open(false)
        .show(ui, |ui| {
            let mut armed = reset_armed().lock().unwrap_or_else(|e| e.into_inner());
            let mut do_reset = false;
            if *armed {
                ui.label(
                    "This replaces ALL experiment data (profiles, texts, \
                     preferences) with the built-in seed demo data.",
                );
                do_reset = ui.button("Confirm reset").clicked();
                if ui.button("Cancel").clicked() {
                    *armed = false;
                }
            } else if ui.button("Reset experiment data").clicked() {
                *armed = true;
            }
            if do_reset {
                *armed = false;
                drop(armed);
                app.data = crate::model::seed_data();
                app.selected_text_id = app.data.texts.first().map(|t| t.id.clone());
                app.save();
                app.reload_locale();
                app.set_status("Experiment data reset to seed demo data.");
                *learning_lang_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                *dictionary_url_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                *ai_endpoint_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                *ai_model_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
                *ai_api_key_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
                *deepl_api_key_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                *lmstudio_endpoint_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
                *lmstudio_model_draft()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = None;
            }
        });
}
