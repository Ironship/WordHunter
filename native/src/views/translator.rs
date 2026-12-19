//! Translator view: production-style two-panel layout (language selects
//! with swap, source/result text fields) performing real translation via
//! `crate::views::reader::translate_text` (Google / DeepL / LM Studio
//! provider from Settings) on a worker thread. Dictionary/Google browser
//! links remain as secondary actions.

use crate::app::{locale_display_name, paint_flag, tokens_for, WordHunterApp};
use eframe::egui;
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard, OnceLock};

const LANG_CODES: [&str; 13] = [
    "en", "de", "es", "fr", "it", "pl", "uk", "ru", "ja", "zh", "la", "grc", "other",
];

#[derive(Default)]
struct TranslatorState {
    input: String,
    output: String,
    from_lang: Option<String>,
    to_lang: Option<String>,
    last_profile_lang: String,
    last_reset_epoch: u64,
    receiver: Option<mpsc::Receiver<Result<String, String>>>,
    loading: bool,
}

fn state_lock() -> MutexGuard<'static, TranslatorState> {
    static STATE: OnceLock<Mutex<TranslatorState>> = OnceLock::new();
    STATE
        .get_or_init(|| Mutex::new(TranslatorState::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Percent-encode everything except the RFC 3986 unreserved set
/// `[A-Za-z0-9-_.~]`, as `%XX` of the UTF-8 bytes.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Open a URL with the OS default handler. Local helper (deliberately not
/// depending on other view modules).
fn open_url(url: &str) -> bool {
    let url = url.trim();
    if !crate::app::is_allowed_external_url(url) {
        return false;
    }
    #[cfg(windows)]
    {
        std::process::Command::new("rundll32")
            .arg("url.dll,FileProtocolHandler")
            .arg(url)
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn().is_ok()
    }
    #[cfg(target_os = "android")]
    {
        crate::android_jni::open_url_android(url)
    }
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .is_ok()
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = url;
        false
    }
}

fn lang_combo(ui: &mut egui::Ui, id: &str, current: &str) -> Option<String> {
    let mut picked = None;
    // Flag next to the select, as in production; codes outside the
    // translator list fall back to the `other` globe (production:
    // `TRANSLATOR_LANGUAGES.includes(fCode) ? fCode : OTHER_PROFILE_ID`).
    let flag_code = if LANG_CODES.contains(&current) {
        current
    } else {
        "other"
    };
    let (flag_rect, _) = ui.allocate_exact_size(egui::vec2(22.0, 15.0), egui::Sense::hover());
    paint_flag(ui.painter(), flag_rect, flag_code);
    egui::ComboBox::from_id_salt(id)
        .selected_text(locale_display_name(current).to_string())
        .show_ui(ui, |ui| {
            for code in LANG_CODES {
                if ui
                    .selectable_label(current == code, locale_display_name(code))
                    .clicked()
                {
                    picked = Some(code.to_string());
                }
            }
        });
    picked
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    // Page title/eyebrow come from the app shell header.
    let tokens = tokens_for(&app.data.prefs.theme);

    // Poll the translation worker.
    {
        let mut st = state_lock();
        if st.loading {
            if let Some(rx) = &st.receiver {
                match rx.try_recv() {
                    Ok(Ok(result)) => {
                        st.output = result;
                        st.loading = false;
                        st.receiver = None;
                    }
                    Ok(Err(e)) => {
                        st.loading = false;
                        st.receiver = None;
                        drop(st);
                        app.set_status(e);
                        ui.ctx().request_repaint();
                        return show_panels(app, ui, &tokens);
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        drop(st);
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(100));
                        return show_panels(app, ui, &tokens);
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        st.loading = false;
                        st.receiver = None;
                    }
                }
            }
        }
    }
    show_panels(app, ui, &tokens);
}

fn show_panels(app: &mut WordHunterApp, ui: &mut egui::Ui, tokens: &crate::app::ThemeTokens) {
    egui::ScrollArea::vertical()
        .id_salt("translator-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            show_panels_inner(app, ui, tokens);
        });
}

fn show_panels_inner(
    app: &mut WordHunterApp,
    ui: &mut egui::Ui,
    tokens: &crate::app::ThemeTokens,
) {
    let avail_w = ui.available_width();
    let col_w = avail_w.min(1240.0);
    let pad = ((avail_w - col_w) / 2.0).max(0.0);
    let rows = if ui.available_height() >= 700.0 {
        12
    } else {
        8
    };
    ui.horizontal(|ui| {
        if pad > 0.0 {
            ui.add_space(pad);
        }
        ui.vertical(|ui| {
            ui.set_width(col_w);
            egui::Frame::new()
                .fill(tokens.panel)
                .stroke(egui::Stroke::new(1.0, tokens.line))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::same(18))
                .show(ui, |ui| {
                    // Language controls row (production translator-controls).
                    let current_lang = app.current_lang();
                    let (mut from_lang, mut to_lang, loading) = {
                        let mut st = state_lock();
                        if st.last_profile_lang != current_lang
                            || st.last_reset_epoch != app.reset_epoch
                        {
                            st.last_profile_lang = current_lang.clone();
                            st.last_reset_epoch = app.reset_epoch;
                            st.from_lang = None;
                            st.to_lang = None;
                        }
                        if st.from_lang.is_none() {
                            st.from_lang =
                                Some(if app.data.prefs.translation_source_language.is_empty() {
                                    current_lang.clone()
                                } else {
                                    app.data.prefs.translation_source_language.clone()
                                });
                        }
                        if st.to_lang.is_none() {
                            st.to_lang =
                                Some(if app.data.prefs.translation_target_language.is_empty() {
                                    app.data.prefs.locale.clone()
                                } else {
                                    app.data.prefs.translation_target_language.clone()
                                });
                        }
                        (
                            st.from_lang.clone().unwrap(),
                            st.to_lang.clone().unwrap(),
                            st.loading,
                        )
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new("FROM")
                                .small()
                                .strong()
                                .color(tokens.muted),
                        );
                        if let Some(picked) = lang_combo(ui, "translator-from", &from_lang) {
                            from_lang = picked;
                            state_lock().from_lang = Some(from_lang.clone());
                            app.data.prefs.translation_source_language = from_lang.clone();
                            app.save();
                        }
                        if ui.button("<->").clicked() {
                            std::mem::swap(&mut from_lang, &mut to_lang);
                            let mut st = state_lock();
                            st.from_lang = Some(from_lang.clone());
                            st.to_lang = Some(to_lang.clone());
                            drop(st);
                            app.data.prefs.translation_source_language = from_lang.clone();
                            app.data.prefs.translation_target_language = to_lang.clone();
                            app.save();
                        }
                        ui.label(
                            egui::RichText::new("TO")
                                .small()
                                .strong()
                                .color(tokens.muted),
                        );
                        if let Some(picked) = lang_combo(ui, "translator-to", &to_lang) {
                            to_lang = picked;
                            state_lock().to_lang = Some(to_lang.clone());
                            app.data.prefs.translation_target_language = to_lang.clone();
                            app.save();
                        }
                    });
                    ui.add_space(10.0);

                    // Source/result fields (two columns on wide layouts, stacked
                    // on Pocket widths — mirroring the production media query).
                    let stacked = ui.available_width() < 700.0;
                    let cell_w = ((ui.available_width() - 16.0) / 2.0).max(180.0);
                    let mut input_text;
                    let output_text;
                    {
                        let st = state_lock();
                        input_text = st.input.clone();
                        output_text = st.output.clone();
                    }
                    let field = |ui: &mut egui::Ui,
                                 label: &str,
                                 value: &mut String,
                                 hint: String,
                                 interactive: bool| {
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new(label)
                                    .small()
                                    .strong()
                                    .color(tokens.muted),
                            );
                            let edit = egui::TextEdit::multiline(value)
                                .desired_width(if stacked {
                                    ui.available_width()
                                } else {
                                    cell_w
                                })
                                .desired_rows(rows)
                                .hint_text(hint);
                            let edit = if interactive {
                                edit
                            } else {
                                edit.interactive(false)
                            };
                            ui.add(edit);
                        });
                    };
                    let output_ro = |ui: &mut egui::Ui, value: &str| {
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new("TRANSLATION")
                                    .small()
                                    .strong()
                                    .color(tokens.muted),
                            );
                            let mut read_only = value;
                            ui.add(
                                egui::TextEdit::multiline(&mut read_only)
                                    .desired_width(if stacked {
                                        ui.available_width()
                                    } else {
                                        cell_w
                                    })
                                    .desired_rows(rows),
                            );
                        });
                    };
                    if stacked {
                        field(
                            ui,
                            "SOURCE TEXT",
                            &mut input_text,
                            app.t("translator.sourcePlaceholder"),
                            true,
                        );
                        ui.add_space(10.0);
                        output_ro(ui, &output_text);
                    } else {
                        // Single 16px horizontal gap (no double item_spacing + add_space overflow).
                        let field_h = (rows as f32 * 22.0 + 44.0).max(220.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 16.0;
                            ui.allocate_ui_with_layout(
                                egui::vec2(cell_w, field_h),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    field(
                                        ui,
                                        "SOURCE TEXT",
                                        &mut input_text,
                                        app.t("translator.sourcePlaceholder"),
                                        true,
                                    );
                                },
                            );
                            ui.allocate_ui_with_layout(
                                egui::vec2(cell_w, field_h),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    output_ro(ui, &output_text);
                                },
                            );
                        });
                    }
                    {
                        let mut st = state_lock();
                        if st.input != input_text {
                            st.input = input_text.clone();
                        }
                        // Output field is display-only; state stays authoritative.
                        let _ = &output_text;
                    }

                    ui.add_space(10.0);
                    let trimmed = input_text.trim().to_string();
                    let can_translate = !trimmed.is_empty() && !loading;
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(
                                can_translate,
                                egui::Button::new(
                                    egui::RichText::new("Translate")
                                        .strong()
                                        .color(tokens.accent_ink),
                                )
                                .fill(tokens.accent)
                                .min_size(egui::vec2(130.0, 34.0)),
                            )
                            .clicked()
                        {
                            let provider = app.data.prefs.translation_provider.clone();
                            let deepl_key = app.data.prefs.deepl_api_key.clone();
                            let lm_endpoint = app.data.prefs.lmstudio_endpoint.clone();
                            let lm_model = app.data.prefs.lmstudio_model.clone();
                            let src = from_lang.clone();
                            let tgt = to_lang.clone();
                            let text = trimmed.clone();
                            let (tx, rx) = mpsc::channel();
                            std::thread::spawn(move || {
                                let _ = tx.send(crate::views::reader::translate_text(
                                    &provider,
                                    &deepl_key,
                                    &lm_endpoint,
                                    &lm_model,
                                    &text,
                                    &src,
                                    &tgt,
                                ));
                            });
                            let mut st = state_lock();
                            st.receiver = Some(rx);
                            st.loading = true;
                            ui.ctx().request_repaint();
                        }
                        if loading {
                            ui.spinner();
                            ui.label(egui::RichText::new("Translating…").color(tokens.muted));
                        }
                        let provider_label = match app.data.prefs.translation_provider.as_str() {
                            "deepl" => "DeepL",
                            "lmstudio" => "LM Studio",
                            "offline" => "Offline (Argos)",
                            _ => "Google",
                        };
                        ui.label(
                            egui::RichText::new(format!("Provider: {provider_label} (Settings)"))
                                .small()
                                .color(tokens.muted),
                        );
                    });

                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(
                                !output_text.trim().is_empty(),
                                egui::Button::new("Copy translation").fill(tokens.panel_strong),
                            )
                            .clicked()
                        {
                            ui.ctx().copy_text(output_text.clone());
                            app.set_status("Copied translation to clipboard.");
                        }
                        if ui
                            .add_enabled(
                                !trimmed.is_empty(),
                                egui::Button::new("Open dictionary").fill(tokens.panel_strong),
                            )
                            .clicked()
                        {
                            let raw_tmpl = app.data.prefs.dictionary_url.trim();
                            let url = if raw_tmpl.is_empty() {
                                format!(
                                    "https://{}.wiktionary.org/wiki/{}",
                                    percent_encode(&from_lang),
                                    percent_encode(&trimmed)
                                )
                            } else {
                                raw_tmpl.replace("{{word}}", &percent_encode(&trimmed))
                            };
                            if open_url(&url) {
                                app.set_status("Opened dictionary in browser.");
                            } else {
                                app.set_status(format!("Could not open browser for: {url}"));
                            }
                        }
                        if ui
                            .add_enabled(
                                !trimmed.is_empty(),
                                egui::Button::new("Open Google Translate")
                                    .fill(tokens.panel_strong),
                            )
                            .clicked()
                        {
                            let url = format!(
                                "https://translate.google.com/?sl={}&tl={}&text={}",
                                percent_encode(&from_lang),
                                percent_encode(&to_lang),
                                percent_encode(&trimmed)
                            );
                            if open_url(&url) {
                                app.set_status("Opened Google Translate in browser.");
                            } else {
                                app.set_status(format!("Could not open browser for: {url}"));
                            }
                        }
                    });
                });
        });
    });
}
