//! Settings view: appearance, languages, reader, learning prefs, data path,
//! and a two-step reset of the experiment data. Changes autosave immediately
//! (like the web build), except free-text fields which have explicit Save
//! buttons so we don't write the file on every keystroke.
//!
//! Cards mirror the production settings panels (`settings-view-template.ts`:
//! `.panel` sections with stacked eyebrow/heading headers and a
//! `settings-body` of label-left/control-right `setting-row`s).

use crate::app::{
    locale_display_name, paint_flag, tokens_for, ThemeTokens, WordHunterApp, LEARNING_LANGUAGES,
    SUPPORTED_LOCALES,
};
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

/// One production-style settings card: panel fill, hairline border (red-tinted
/// for the danger zone), radius 8, 18px inner margin, 16px strong heading.
fn section_card<F: FnOnce(&mut egui::Ui)>(
    ui: &mut egui::Ui,
    tokens: ThemeTokens,
    heading: &str,
    danger: bool,
    add: F,
) {
    let stroke_color = if danger {
        tokens.red.gamma_multiply(0.6)
    } else {
        tokens.line
    };
    let title_color = if danger { tokens.red } else { tokens.ink };
    egui::Frame::new()
        .fill(tokens.panel)
        .stroke(egui::Stroke::new(1.0, stroke_color))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(18))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(heading.to_string())
                    .strong()
                    .font(crate::app::heading_font(16.0, tokens.name))
                    .size(16.0)
                    .color(title_color),
            );
            ui.add_space(10.0);
            add(ui);
        });
    ui.add_space(12.0);
}

/// Production `setting-row`: label on the left, control right-aligned.
/// Below 560px the control stacks under the label instead of overflowing
/// past the card's right edge (wide fields such as the 320px text edits
/// would otherwise paint over the label/outside the card).
fn label_row<F: FnOnce(&mut egui::Ui)>(
    ui: &mut egui::Ui,
    tokens: ThemeTokens,
    label: &str,
    control: F,
) {
    if ui.available_width() < 560.0 {
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new(label.to_string())
                    .size(14.0)
                    .color(tokens.ink),
            );
            control(ui);
        });
    } else {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(label.to_string())
                    .size(14.0)
                    .color(tokens.ink),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
        });
    }
    ui.add_space(4.0);
}

fn muted_note(ui: &mut egui::Ui, tokens: ThemeTokens, text: String) {
    ui.label(egui::RichText::new(text).small().color(tokens.muted));
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    // Page title/eyebrow come from the app shell header.
    let tokens = tokens_for(&app.data.prefs.theme);
    egui::ScrollArea::vertical()
        .id_salt("settings-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // --- Appearance: theme + interface language ---------------------------
            section_card(
                ui,
                tokens,
                &app.t("settings.appearanceHeading"),
                false,
                |ui| {
                    // Theme.
                    label_row(ui, tokens, &app.t("settings.theme"), |ui| {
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

                    // Interface scale (production `uiScale`, percent
                    // 80-150 in 5% steps; applied in App::ui).
                    label_row(
                        ui,
                        tokens,
                        &app.t("settings.uiScale").replace(
                            "{n}",
                            &format!("{}", app.data.prefs.ui_scale.round() as i32),
                        ),
                        |ui| {
                            let mut scale = app.data.prefs.ui_scale;
                            let response = ui.add(
                                egui::Slider::new(&mut scale, 80.0..=150.0)
                                    .step_by(5.0)
                                    .show_value(false),
                            );
                            if response.changed() {
                                app.data.prefs.ui_scale = scale;
                                app.save();
                            }
                        },
                    );

                    // Interface language (all production locales).
                    label_row(ui, tokens, "Interface language", |ui| {
                        let current = app.data.prefs.locale.clone();
                        let mut chosen: Option<String> = None;
                        let (flag_rect, _) =
                            ui.allocate_exact_size(egui::vec2(22.0, 15.0), egui::Sense::hover());
                        paint_flag(ui.painter(), flag_rect, &current);
                        egui::ComboBox::from_id_salt("settings-locale")
                            .selected_text(locale_display_name(&current).to_string())
                            .show_ui(ui, |ui| {
                                for code in SUPPORTED_LOCALES {
                                    let label = locale_display_name(code);
                                    if ui.selectable_label(current == *code, label).clicked() {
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
                    muted_note(
                        ui,
                        tokens,
                        "Translations missing in a locale fall back to English.".to_string(),
                    );
                    // Book-card statistics (production `pref-card-stats`
                    // + `pref-card-stats-mode`, dimmed when stats are off).
                    label_row(ui, tokens, &app.t("settings.cardStats"), |ui| {
                        let mut enabled = app.data.prefs.show_card_stats;
                        if ui.checkbox(&mut enabled, "").changed() {
                            app.data.prefs.show_card_stats = enabled;
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.cardStatsHint"));
                    label_row(ui, tokens, &app.t("settings.cardStatsMode"), |ui| {
                        let current = app.data.prefs.card_stats_mode.clone();
                        let mut chosen: Option<String> = None;
                        let show_enabled = app.data.prefs.show_card_stats;
                        ui.add_enabled_ui(show_enabled, |ui| {
                            egui::ComboBox::from_id_salt("settings-card-stats-mode")
                                .selected_text(match current.as_str() {
                                    "counts" => app.t("settings.cardStatsModeCounts"),
                                    "both" => app.t("settings.cardStatsModeBoth"),
                                    _ => app.t("settings.cardStatsModePercentages"),
                                })
                                .show_ui(ui, |ui| {
                                    for (code, key) in [
                                        ("percentages", "settings.cardStatsModePercentages"),
                                        ("counts", "settings.cardStatsModeCounts"),
                                        ("both", "settings.cardStatsModeBoth"),
                                    ] {
                                        if ui
                                            .selectable_label(current == code, app.t(key))
                                            .clicked()
                                        {
                                            chosen = Some(code.to_string());
                                        }
                                    }
                                });
                        });
                        if let Some(code) = chosen {
                            if code != app.data.prefs.card_stats_mode {
                                app.data.prefs.card_stats_mode = code;
                                app.save();
                            }
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.cardStatsModeHint"));
                    // Book covers toggle (production `pref-covers`).
                    label_row(ui, tokens, &app.t("settings.covers"), |ui| {
                        let mut enabled = app.data.prefs.show_covers;
                        if ui.checkbox(&mut enabled, "").changed() {
                            app.data.prefs.show_covers = enabled;
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.coversHint"));
                },
            );

            // --- Learning language --------------------------------------------------
            section_card(ui, tokens, "Learning language", false, |ui| {
                // Production parity: named dropdown of the 13 learning languages
                // (plus any extra imported profile codes) with the current
                // profile's flag, mirroring the production settings select.
                // Selecting a language creates its profile if needed.
                label_row(ui, tokens, "Learning language (profile)", |ui| {
                    let current = app.data.prefs.learning_language.clone();
                    let mut chosen: Option<String> = None;
                    let (flag_rect, _) =
                        ui.allocate_exact_size(egui::vec2(22.0, 15.0), egui::Sense::hover());
                    paint_flag(ui.painter(), flag_rect, &current);
                    egui::ComboBox::from_id_salt("settings-learning-language")
                        .selected_text(locale_display_name(&current).to_string())
                        .show_ui(ui, |ui| {
                            let mut codes: Vec<&str> = LEARNING_LANGUAGES.to_vec();
                            for code in app.data.profiles.keys() {
                                if !codes.contains(&code.as_str()) {
                                    codes.push(code.as_str());
                                }
                            }
                            for code in codes {
                                let label = locale_display_name(code);
                                if ui.selectable_label(current == code, label).clicked() {
                                    chosen = Some(code.to_string());
                                }
                            }
                        });
                    if let Some(code) = chosen {
                        if code != app.data.prefs.learning_language {
                            app.data.ensure_profile(&code, locale_display_name(&code));
                            app.data.prefs.learning_language = code.clone();
                            app.save();
                            app.set_status(format!("Learning language: {code}"));
                        }
                    }
                });
                ui.add_space(4.0);
                // Horizontal wrapper: a bare right-to-left with_layout in this
                // vertical (justified) card stretches to the remaining height and
                // vertically centers the row mid-card.
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut draft = learning_lang_draft()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let buf =
                            draft.get_or_insert_with(|| app.data.prefs.learning_language.clone());
                        ui.add(egui::TextEdit::singleline(buf).desired_width(160.0));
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
                });
                ui.add_space(4.0);
                let codes: Vec<String> = app.data.profiles.keys().cloned().collect();
                if codes.is_empty() {
                    muted_note(ui, tokens, "No profiles yet.".to_string());
                } else {
                    muted_note(ui, tokens, format!("Profiles: {}", codes.join(", ")));
                }
            });

            // --- Reader -------------------------------------------------------------
            section_card(ui, tokens, &app.t("settings.groupReader"), false, |ui| {
                // Reader font family ("serif" | "sans" | "dyslexia"; consumption
                // by the reader view is handled there).
                label_row(ui, tokens, "Reader font family", |ui| {
                    let current = app.data.prefs.reader_font_family.clone();
                    let selected_label = match current.as_str() {
                        "sans" => "Sans".to_string(),
                        "dyslexia" => "Dyslexia-friendly".to_string(),
                        "serif" => "Serif".to_string(),
                        // Production-only values (mono/atkinson) round-trip
                        // verbatim and render as Serif; show the stored
                        // value instead of falsely claiming Serif.
                        other => other.to_string(),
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
                label_row(ui, tokens, "Reader font size", |ui| {
                    let size_label = format!("{:.0}px", app.data.prefs.reader_font_size);
                    let resp = ui.add(
                        egui::Slider::new(&mut app.data.prefs.reader_font_size, 12.0..=32.0)
                            .text(size_label),
                    );
                    if resp.changed() {
                        app.save();
                    }
                });
                // In-text review while reading (production `inTextReview`,
                // default on; the reader toolbar checkbox and plain 'r' toggle
                // the same pref).
                label_row(ui, tokens, &app.t("settings.inTextReview"), |ui| {
                    let mut enabled = app.data.prefs.in_text_review;
                    if ui.checkbox(&mut enabled, "").changed() {
                        app.data.prefs.in_text_review = enabled;
                        app.save();
                    }
                });
                muted_note(ui, tokens, app.t("settings.inTextReviewHint"));

                // Selected-word panel items (production
                // `selectedWordPanelItems`): per-item visibility
                // checkboxes + Up/Down reorder buttons, saved
                // immediately like production's settings list.
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(app.t("settings.wordPanelItemsHeading"))
                        .strong()
                        .color(tokens.ink),
                );
                muted_note(ui, tokens, app.t("settings.wordPanelItemsHint"));
                {
                    let mut items = crate::model::normalize_word_panel_items(
                        &app.data.prefs.selected_word_panel_items,
                    );
                    let mut changed = false;
                    for index in 0..items.len() {
                        let id = items[index].id.clone();
                        let label = app.t(&format!("settings.wordPanelItems.{id}"));
                        ui.horizontal(|ui| {
                            let mut visible = items[index].visible;
                            let show_label = app
                                .t("settings.wordPanelItemVisible")
                                .replace("{item}", &label);
                            if ui.checkbox(&mut visible, show_label).changed() {
                                items[index].visible = visible;
                                changed = true;
                            }
                            if ui
                                .add_enabled(
                                    index > 0,
                                    egui::Button::new(app.t("settings.wordPanelMoveUp")),
                                )
                                .on_hover_text(
                                    app.t("settings.wordPanelMoveUpAria")
                                        .replace("{item}", &label),
                                )
                                .clicked()
                            {
                                items.swap(index, index - 1);
                                changed = true;
                            }
                            if ui
                                .add_enabled(
                                    index + 1 < items.len(),
                                    egui::Button::new(app.t("settings.wordPanelMoveDown")),
                                )
                                .on_hover_text(
                                    app.t("settings.wordPanelMoveDownAria")
                                        .replace("{item}", &label),
                                )
                                .clicked()
                            {
                                items.swap(index, index + 1);
                                changed = true;
                            }
                        });
                    }
                    if changed {
                        app.data.prefs.selected_word_panel_items = items;
                        app.save();
                    }
                }
            });

            // --- Learning -----------------------------------------------------------
            section_card(
                ui,
                tokens,
                &app.t("settings.groupLearningDisplay"),
                false,
                |ui| {
                    label_row(ui, tokens, "SRS algorithm", |ui| {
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

                    label_row(ui, tokens, "Auto-add words as Learning only", |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.auto_add_learning_only, "");
                        if r.changed() {
                            app.save();
                        }
                    });
                    label_row(
                        ui,
                        tokens,
                        "Hide Known / Ignored words in the reader",
                        |ui| {
                            let r = ui.checkbox(&mut app.data.prefs.hide_known_ignored, "");
                            if r.changed() {
                                app.save();
                            }
                        },
                    );
                    label_row(ui, tokens, "Highlight new words in the reader", |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.highlight_new, "");
                        if r.changed() {
                            app.save();
                        }
                    });
                    label_row(ui, tokens, &app.t("settings.highlight"), |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.highlight_tokens, "");
                        if r.changed() {
                            app.save();
                        }
                    });
                    label_row(ui, tokens, &app.t("settings.autoLearn"), |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.auto_learn_on_click, "");
                        if r.changed() {
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.autoLearnHint"));
                    label_row(ui, tokens, "Word detection algorithm", |ui| {
                        let current = app.data.prefs.word_detection_algorithm.clone();
                        let mut chosen: Option<String> = None;
                        egui::ComboBox::from_id_salt("settings-word-detection")
                            .selected_text(match current.as_str() {
                                "classic" => "Classic",
                                "modern" => "Modern",
                                other => other,
                            })
                            .show_ui(ui, |ui| {
                                for (code, label) in [("modern", "Modern"), ("classic", "Classic")]
                                {
                                    if ui.selectable_label(current == code, label).clicked() {
                                        chosen = Some(code.to_string());
                                    }
                                }
                            });
                        if let Some(code) = chosen {
                            if code != app.data.prefs.word_detection_algorithm {
                                app.data.prefs.word_detection_algorithm = code;
                                app.save();
                            }
                        }
                    });
                    label_row(ui, tokens, &app.t("settings.statusSounds"), |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.status_sounds_enabled, "");
                        if r.changed() {
                            app.save();
                            // Production preview: enabling the toggle plays the
                            // "new" motif once (preference-controls.ts).
                            if app.data.prefs.status_sounds_enabled {
                                crate::tts::play_status_sound(VocabStatus::New);
                            }
                        }
                    });
                    label_row(
                        ui,
                        tokens,
                        &app.t("settings.statusSoundVolume").replace(
                            "{n}",
                            &format!(
                                "{}",
                                (app.data.prefs.status_sound_volume * 100.0).round() as i32
                            ),
                        ),
                        |ui| {
                            let enabled = app.data.prefs.status_sounds_enabled;
                            let mut volume = app.data.prefs.status_sound_volume;
                            let response = ui.add_enabled(
                                enabled,
                                egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false),
                            );
                            if response.changed() {
                                // Production slider steps by 5% and previews the
                                // "new" motif on change while sounds are enabled.
                                let stepped = (volume * 20.0).round() / 20.0;
                                app.data.prefs.status_sound_volume = stepped;
                                crate::tts::set_status_sound_volume(stepped);
                                app.save();
                                if enabled && stepped > 0.0 {
                                    crate::tts::play_status_sound(VocabStatus::New);
                                }
                            }
                        },
                    );
                    muted_note(ui, tokens, app.t("settings.statusSoundsHint"));
                    label_row(ui, tokens, &app.t("settings.ttsWordHighlight"), |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.tts_word_highlight, "");
                        if r.changed() {
                            app.data.prefs.tts_word_highlight_default_version = 1;
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.ttsWordHighlightHint"));
                    label_row(ui, tokens, &app.t("settings.removalBehavior"), |ui| {
                        let current = app.data.prefs.removal_behavior.clone();
                        let mut chosen: Option<String> = None;
                        egui::ComboBox::from_id_salt("settings-removal-behavior")
                            .selected_text(match current.as_str() {
                                "delete" => app.t("settings.removalBehaviorDelete"),
                                _ => app.t("settings.removalBehaviorIgnored"),
                            })
                            .show_ui(ui, |ui| {
                                for (code, key) in [
                                    ("ignored", "settings.removalBehaviorIgnored"),
                                    ("delete", "settings.removalBehaviorDelete"),
                                ] {
                                    if ui.selectable_label(current == code, app.t(key)).clicked() {
                                        chosen = Some(code.to_string());
                                    }
                                }
                            });
                        if let Some(code) = chosen {
                            if code != app.data.prefs.removal_behavior {
                                app.data.prefs.removal_behavior = code;
                                app.save();
                            }
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.removalBehaviorHint"));
                },
            );

            // --- Anki export ----------------------------------------------------------
            section_card(ui, tokens, "Anki export", false, |ui| {
                muted_note(
                    ui,
                    tokens,
                    "Statuses included in the Anki TSV export:".to_string(),
                );
                ui.add_space(4.0);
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
            section_card(ui, tokens, "Dictionary", false, |ui| {
                label_row(ui, tokens, "Dictionary URL", |ui| {
                    let mut draft = dictionary_url_draft()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let buf = draft.get_or_insert_with(|| app.data.prefs.dictionary_url.clone());
                    ui.add(
                        egui::TextEdit::singleline(buf)
                            .desired_width(320.0)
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
                muted_note(
                    ui,
                    tokens,
                    "Use {{word}} as the placeholder for the looked-up word.".to_string(),
                );
            });

            // --- AI explanations --------------------------------------------------------
            section_card(ui, tokens, "AI explanations", false, |ui| {
                let mut endpoint_typed = String::new();
                let mut model_typed = String::new();
                let mut key_typed = String::new();
                label_row(ui, tokens, "Endpoint", |ui| {
                    let mut draft = ai_endpoint_draft()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let buf = draft.get_or_insert_with(|| app.data.prefs.ai_endpoint.clone());
                    ui.add(
                        egui::TextEdit::singleline(buf)
                            .desired_width(320.0)
                            .hint_text("https://api.openai.com/v1/chat/completions"),
                    );
                    endpoint_typed = buf.clone();
                    drop(draft);
                });
                label_row(ui, tokens, "Model", |ui| {
                    let mut draft = ai_model_draft().lock().unwrap_or_else(|e| e.into_inner());
                    let buf = draft.get_or_insert_with(|| app.data.prefs.ai_model.clone());
                    ui.add(
                        egui::TextEdit::singleline(buf)
                            .desired_width(260.0)
                            .hint_text("gpt-4o-mini"),
                    );
                    model_typed = buf.clone();
                    drop(draft);
                });
                label_row(ui, tokens, "API key", |ui| {
                    let mut draft = ai_api_key_draft().lock().unwrap_or_else(|e| e.into_inner());
                    let buf = draft.get_or_insert_with(|| app.data.prefs.ai_api_key.clone());
                    ui.add(
                        egui::TextEdit::singleline(buf)
                            .desired_width(320.0)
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
                // Auto-trigger AI explanations for words without one
                // (production `aiExplanationAutoTrigger`, default off).
                label_row(ui, tokens, &app.t("settings.aiAutoTrigger"), |ui| {
                    let mut enabled = app.data.prefs.ai_explanation_auto_trigger;
                    if ui.checkbox(&mut enabled, "").changed() {
                        app.data.prefs.ai_explanation_auto_trigger = enabled;
                        app.save();
                    }
                });
                muted_note(ui, tokens, app.t("settings.aiAutoTriggerHint"));
                label_row(ui, tokens, &app.t("settings.aiEffort"), |ui| {
                    let current = app.data.prefs.ai_explanation_effort.clone();
                    let mut chosen: Option<String> = None;
                    egui::ComboBox::from_id_salt("settings-ai-effort")
                        .selected_text(if current.is_empty() {
                            "Default".to_string()
                        } else {
                            current.clone()
                        })
                        .show_ui(ui, |ui| {
                            for code in ["", "minimal", "low", "medium", "high", "max"] {
                                let label = if code.is_empty() {
                                    "Default".to_string()
                                } else {
                                    code.to_string()
                                };
                                if ui.selectable_label(current == code, label).clicked() {
                                    chosen = Some(code.to_string());
                                }
                            }
                        });
                    if let Some(code) = chosen {
                        if code != app.data.prefs.ai_explanation_effort {
                            app.data.prefs.ai_explanation_effort = code;
                            app.save();
                        }
                    }
                });
                muted_note(ui, tokens, app.t("settings.aiEffortHint"));
                ui.add_space(4.0);
                muted_note(
                    ui,
                    tokens,
                    "Sent from this device to the endpoint above by the reader's \
             “Explain with AI” button. Leave the endpoint empty to disable."
                        .to_string(),
                );
            });

            // --- Translator -----------------------------------------------------------
            section_card(ui, tokens, "Translator", false, |ui| {
                // Provider: immediate-save ComboBox, like theme/SRS above.
                label_row(ui, tokens, "Translation provider", |ui| {
                    let current = app.data.prefs.translation_provider.clone();
                    let selected_label = match current.as_str() {
                        "deepl" => "DeepL".to_string(),
                        "lmstudio" => "LM Studio".to_string(),
                        "google" => "Google".to_string(),
                        // Production's "offline" (and any unknown value)
                        // round-trips verbatim; show it instead of
                        // falsely claiming Google.
                        other => other.to_string(),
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
                label_row(ui, tokens, "Auto-translate words", |ui| {
                    let r = ui.checkbox(&mut app.data.prefs.auto_translate_words, "");
                    if r.changed() {
                        app.save();
                    }
                });
                // Free-text fields: drafts with one Save button, like the AI
                // explanations section above.
                let mut deepl_key_typed = String::new();
                let mut lm_endpoint_typed = String::new();
                let mut lm_model_typed = String::new();
                label_row(ui, tokens, "DeepL API key", |ui| {
                    let mut draft = deepl_api_key_draft()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let buf = draft.get_or_insert_with(|| app.data.prefs.deepl_api_key.clone());
                    ui.add(
                        egui::TextEdit::singleline(buf)
                            .desired_width(320.0)
                            .password(true)
                            .hint_text("DeepL-Auth-Key …"),
                    );
                    deepl_key_typed = buf.clone();
                    drop(draft);
                });
                label_row(ui, tokens, "LM Studio endpoint", |ui| {
                    let mut draft = lmstudio_endpoint_draft()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let buf = draft.get_or_insert_with(|| app.data.prefs.lmstudio_endpoint.clone());
                    ui.add(
                        egui::TextEdit::singleline(buf)
                            .desired_width(320.0)
                            .hint_text("http://127.0.0.1:1234/v1/chat/completions"),
                    );
                    lm_endpoint_typed = buf.clone();
                    drop(draft);
                });
                label_row(ui, tokens, "LM Studio model", |ui| {
                    let mut draft = lmstudio_model_draft()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let buf = draft.get_or_insert_with(|| app.data.prefs.lmstudio_model.clone());
                    ui.add(
                        egui::TextEdit::singleline(buf)
                            .desired_width(260.0)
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
                ui.add_space(4.0);
                muted_note(
                    ui,
                    tokens,
                    "Used by the reader word panel's Auto-translate button (and \
             automatically for words without a translation when \
             “Auto-translate words” is on)."
                        .to_string(),
                );
            });

            // --- Data -----------------------------------------------------------------
            section_card(ui, tokens, &app.t("settings.dataEyebrow"), false, |ui| {
                let current = app.current_lang();
                let path = app.store.path().display().to_string();
                muted_note(ui, tokens, format!("Learning language: {current}"));
                muted_note(ui, tokens, format!("Data file: {path}"));
                ui.add_space(6.0);
                // App updates (production Local data panel): manual check and
                // the automatic-check opt-out. No dedicated en.json toggle key
                // exists, so the toggle label is a literal like its neighbours.
                label_row(ui, tokens, &app.t("update.checkTitle"), |ui| {
                    if ui
                        .add_enabled(
                            !app.is_update_check_pending(),
                            egui::Button::new(app.t("update.checkButton")),
                        )
                        .clicked()
                    {
                        app.start_update_check(true);
                    }
                });
                muted_note(ui, tokens, app.t("update.checkHint"));
                label_row(ui, tokens, "Disable update checks", |ui| {
                    let r = ui.checkbox(&mut app.data.prefs.disable_update_check, "");
                    if r.changed() {
                        app.save();
                    }
                });
            });

            // --- Production data import ----------------------------------------------
            section_card(ui, tokens, "Production data", false, |ui| {
                let mut path_str = String::new();
                label_row(ui, tokens, "Production data directory", |ui| {
                    let mut draft = production_dir_draft()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let buf =
                        draft.get_or_insert_with(|| default_production_dir().display().to_string());
                    ui.add(
                        egui::TextEdit::singleline(buf)
                            .desired_width(320.0)
                            .hint_text("Production data directory"),
                    );
                    path_str = buf.clone();
                    drop(draft);
                });
                muted_note(
                    ui,
                    tokens,
                    "Reads the Tauri app's records/v1 store (read-only). \
             Native state.yaml is overwritten after confirm."
                        .to_string(),
                );
                ui.add_space(6.0);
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
            section_card(ui, tokens, "Danger zone", true, |ui| {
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
        });
}
