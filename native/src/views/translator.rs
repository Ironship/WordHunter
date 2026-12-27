//! Translator view: production-style two-panel layout (language selects
//! with swap, source/result text fields) performing real translation via
//! `crate::views::reader::translate_text` (Google / DeepL / LM Studio
//! provider from Settings) on a worker thread. Dictionary/Google browser
//! links remain as secondary actions.

use crate::app::{locale_display_name, paint_flag, tokens_for, WordHunterApp};
use eframe::egui;
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard, OnceLock};

const LANG_CODES: [&str; 12] = [
    "en", "de", "es", "fr", "it", "pl", "uk", "ru", "ja", "zh", "la", "grc",
];

#[derive(Default)]
struct TranslatorState {
    input: String,
    output: String,
    from_lang: Option<String>,
    to_lang: Option<String>,
    from_draft: String,
    to_draft: String,
    drafts_initialized: bool,
    last_profile_lang: String,
    last_reset_epoch: u64,
    receiver: Option<mpsc::Receiver<(u64, Result<String, String>)>>,
    loading: bool,
    generation: u64,
    debounce_at: Option<std::time::Instant>,
    retry_at: Option<std::time::Instant>,
    retry_done: bool,
    ai_loading: bool,
    ai_text: Option<String>,
    ai_error: Option<String>,
    ai_receiver: Option<mpsc::Receiver<Result<crate::app::AiStreamMsg, String>>>,
}

fn tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let s = app.t(key);
    if s == key {
        fallback.to_string()
    } else {
        s
    }
}

fn spawn_translation(app: &WordHunterApp, text: String, src: String, tgt: String, is_retry: bool) {
    let provider = app.data.prefs.translation_provider.clone();
    let deepl_key = app.data.prefs.deepl_api_key.clone();
    let lm_endpoint = app.data.prefs.lmstudio_endpoint.clone();
    let lm_model = app.data.prefs.lmstudio_model.clone();
    let generation = {
        let mut st = state_lock();
        st.generation = st.generation.wrapping_add(1).max(1);
        st.debounce_at = None;
        st.retry_at = None;
        if !is_retry {
            st.retry_done = false;
        }
        st.loading = true;
        st.generation
    };
    let (tx, rx) = mpsc::channel();
    state_lock().receiver = Some(rx);
    std::thread::spawn(move || {
        let result = crate::views::reader::translate_text(
            &provider,
            &deepl_key,
            &lm_endpoint,
            &lm_model,
            &text,
            &src,
            &tgt,
        );
        let _ = tx.send((generation, result));
    });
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

    // Poll the translation worker with generation guard and 1 automatic retry.
    let mut retry_request: Option<(String, String, String)> = None;
    let mut tx_error_msg: Option<String> = None;
    {
        let mut st = state_lock();
        if st.loading {
            if let Some(rx) = &st.receiver {
                match rx.try_recv() {
                    Ok((reply_gen, Ok(result))) => {
                        if reply_gen == st.generation {
                            st.output = result;
                            st.loading = false;
                            st.receiver = None;
                            st.retry_at = None;
                        }
                    }
                    Ok((reply_gen, Err(e))) => {
                        if reply_gen == st.generation {
                            st.loading = false;
                            st.receiver = None;
                            let provider_l = app.data.prefs.translation_provider.trim().to_ascii_lowercase();
                            let deterministic = matches!(provider_l.as_str(), "offline" | "argos" | "lmstudio" | "lm_studio" | "lm-studio")
                                || (provider_l == "deepl" && app.data.prefs.deepl_api_key.trim().is_empty())
                                || e.to_ascii_lowercase().contains("api key")
                                || e.to_ascii_lowercase().contains("no offline");
                            if !st.retry_done && !deterministic {
                                st.retry_done = true;
                                st.retry_at = Some(
                                    std::time::Instant::now()
                                        + std::time::Duration::from_secs(1),
                                );
                            } else {
                                tx_error_msg = Some(e);
                            }
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(100));
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        st.loading = false;
                        st.receiver = None;
                    }
                }
            }
        }
        if let Some(due) = st.retry_at {
            if std::time::Instant::now() >= due {
                st.retry_at = None;
                let text = st.input.trim().to_string();
                if !text.is_empty() {
                    let src = st
                        .from_lang
                        .clone()
                        .unwrap_or_else(|| crate::model::effective_learning_language(&app.data.prefs));
                    let tgt = st
                        .to_lang
                        .clone()
                        .unwrap_or_else(|| app.data.prefs.locale.clone());
                    retry_request = Some((text, src, tgt));
                }
            } else {
                ui.ctx()
                    .request_repaint_after(due.saturating_duration_since(std::time::Instant::now()));
            }
        }
    }
    if let Some((text, src, tgt)) = retry_request {
        spawn_translation(app, text, src, tgt, true);
        ui.ctx().request_repaint();
    }
    if let Some(e) = tx_error_msg {
        app.set_status(e);
    }

    // Poll AI explanation streaming worker.
    let mut ai_status_error: Option<String> = None;
    {
        let mut st = state_lock();
        if let Some(rx) = st.ai_receiver.take() {
            match rx.try_recv() {
                Ok(Ok(crate::app::AiStreamMsg::Partial(text))) => {
                    st.ai_text = Some(text);
                    st.ai_error = None;
                    st.ai_receiver = Some(rx);
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(100));
                }
                Ok(Ok(crate::app::AiStreamMsg::Done(text))) => {
                    st.ai_text = Some(text);
                    st.ai_error = None;
                    st.ai_loading = false;
                }
                Ok(Err(err)) => {
                    st.ai_loading = false;
                    st.ai_error = Some(app.t("reader.aiExplainError"));
                    ai_status_error = Some(format!("AI explain failed: {err}"));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    st.ai_receiver = Some(rx);
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(100));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    st.ai_loading = false;
                    st.ai_error = Some(app.t("reader.aiExplainError"));
                }
            }
        }
    }
    if let Some(msg) = ai_status_error {
        app.set_status(msg);
    }

    show_panels(app, ui, &tokens);
}

fn show_panels(app: &mut WordHunterApp, ui: &mut egui::Ui, tokens: &crate::app::ThemeTokens) {
    egui::ScrollArea::vertical()
        .id_salt("translator-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            show_panels_inner(app, ui, tokens);
            crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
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
    let rows = if app.compact_layout {
        6
    } else if ui.available_height() >= 700.0 {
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
            ui.set_max_width(col_w);
            let inner_w = (col_w - 38.0).max(160.0);
            egui::Frame::new()
                .fill(tokens.panel)
                .stroke(egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(egui::Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);
                    // Language controls row (production translator-controls).
                    let current_lang = app.current_lang();
                    let is_other_profile = app.data.prefs.learning_language == "other";
                    let effective_src = crate::model::effective_learning_language(&app.data.prefs);
                    let compute_auto_allowed = |prefs: &crate::model::Prefs| {
                        prefs.online_auto_allowed()
                            || (prefs.translation_provider == "lmstudio"
                                && crate::app::is_private_lan_http_url(&prefs.lmstudio_endpoint))
                            || prefs.translation_provider == "offline"
                            || prefs.translation_provider == "argos"
                    };
                    let mut auto_allowed = compute_auto_allowed(&app.data.prefs);
                    let (mut from_lang, mut to_lang, mut from_draft, mut to_draft, loading) = {
                        let mut st = state_lock();
                        if st.last_profile_lang != current_lang
                            || st.last_reset_epoch != app.reset_epoch
                        {
                            st.last_profile_lang = current_lang.clone();
                            st.last_reset_epoch = app.reset_epoch;
                            st.from_lang = None;
                            st.to_lang = None;
                            st.drafts_initialized = false;
                        }
                        if st.from_lang.is_none() {
                            let src = if app.data.prefs.translation_source_language.is_empty()
                                || app.data.prefs.translation_source_language == "other"
                            {
                                effective_src.clone()
                            } else {
                                app.data.prefs.translation_source_language.clone()
                            };
                            st.from_lang = Some(src);
                        }
                        if st.to_lang.is_none() {
                            let tgt = if app.data.prefs.translation_target_language.is_empty()
                                || app.data.prefs.translation_target_language == "other"
                            {
                                app.data.prefs.locale.clone()
                            } else {
                                app.data.prefs.translation_target_language.clone()
                            };
                            st.to_lang = Some(tgt);
                        }
                        if !st.drafts_initialized {
                            st.from_draft = st.from_lang.clone().unwrap_or_default();
                            st.to_draft = st.to_lang.clone().unwrap_or_default();
                            st.drafts_initialized = true;
                        }
                        (
                            st.from_lang.clone().unwrap(),
                            st.to_lang.clone().unwrap(),
                            st.from_draft.clone(),
                            st.to_draft.clone(),
                            st.loading,
                        )
                    };
                    let mut trigger_immediate = false;
                    let combo_narrow = inner_w < 410.0;
                    let from_row = |ui: &mut egui::Ui, from_lang: &mut String, changed: &mut bool, save_other: &mut bool| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("FROM")
                                    .small()
                                    .strong()
                                    .color(tokens.muted),
                            );
                            if let Some(picked) = lang_combo(ui, "translator-from", from_lang) {
                                *from_lang = picked;
                                *changed = true;
                                *save_other = true;
                            }
                        });
                    };
                    let to_row = |ui: &mut egui::Ui, to_lang: &mut String, changed: &mut bool, save_other: &mut bool| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("TO")
                                    .small()
                                    .strong()
                                    .color(tokens.muted),
                            );
                            if let Some(picked) = lang_combo(ui, "translator-to", to_lang) {
                                *to_lang = picked;
                                *changed = true;
                                *save_other = true;
                            }
                        });
                    };
                    let mut from_changed = false;
                    let mut to_changed = false;
                    let mut save_from_other = false;
                    let mut save_to_other = false;
                    let mut swap_clicked = false;
                    if combo_narrow {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            from_row(ui, &mut from_lang, &mut from_changed, &mut save_from_other);
                            swap_clicked = ui.button("<->").clicked();
                        });
                        ui.add_space(4.0);
                        to_row(ui, &mut to_lang, &mut to_changed, &mut save_to_other);
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                            from_row(ui, &mut from_lang, &mut from_changed, &mut save_from_other);
                            swap_clicked = ui.button("<->").clicked();
                            to_row(ui, &mut to_lang, &mut to_changed, &mut save_to_other);
                        });
                    }
                    if from_changed {
                        state_lock().from_lang = Some(from_lang.clone());
                        if is_other_profile && save_from_other {
                            app.data.prefs.translation_source_language = from_lang.clone();
                            app.save();
                        }
                        trigger_immediate = true;
                    }
                    if to_changed {
                        state_lock().to_lang = Some(to_lang.clone());
                        if is_other_profile && save_to_other {
                            app.data.prefs.translation_target_language = to_lang.clone();
                            app.save();
                        }
                        trigger_immediate = true;
                    }
                    if swap_clicked {
                        std::mem::swap(&mut from_lang, &mut to_lang);
                        let mut st = state_lock();
                        st.from_lang = Some(from_lang.clone());
                        st.to_lang = Some(to_lang.clone());
                        drop(st);
                        if is_other_profile {
                            app.data.prefs.translation_source_language = from_lang.clone();
                            app.data.prefs.translation_target_language = to_lang.clone();
                            app.save();
                        }
                        trigger_immediate = true;
                    }
                    ui.horizontal_wrapped(|ui| {
                        if is_other_profile {
                            let from_r = ui.add(
                                egui::TextEdit::singleline(&mut from_draft)
                                    .id(egui::Id::unique("translator-from-draft"))
                                    .hint_text("src")
                                    .desired_width(48.0),
                            );
                            let from_commit = from_r.lost_focus()
                                && (from_draft.trim() != from_lang
                                    || ui.input(|i| i.key_pressed(egui::Key::Enter)));
                            if from_r.changed() {
                                state_lock().from_draft = from_draft.clone();
                            }
                            if from_commit {
                                let clean = from_draft.trim().to_ascii_lowercase();
                                if !clean.is_empty() && clean.len() <= 8 {
                                    from_lang = clean.clone();
                                    let mut st = state_lock();
                                    st.from_lang = Some(clean.clone());
                                    st.from_draft = clean.clone();
                                    drop(st);
                                    app.data.prefs.translation_source_language = clean;
                                    app.save();
                                    trigger_immediate = true;
                                } else {
                                    state_lock().from_draft = from_lang.clone();
                                }
                            }
                            ui.label("→");
                            let to_r = ui.add(
                                egui::TextEdit::singleline(&mut to_draft)
                                    .id(egui::Id::unique("translator-to-draft"))
                                    .hint_text("dst")
                                    .desired_width(48.0),
                            );
                            let to_commit = to_r.lost_focus()
                                && (to_draft.trim() != to_lang
                                    || ui.input(|i| i.key_pressed(egui::Key::Enter)));
                            if to_r.changed() {
                                state_lock().to_draft = to_draft.clone();
                            }
                            if to_commit {
                                let clean = to_draft.trim().to_ascii_lowercase();
                                if !clean.is_empty() && clean.len() <= 8 {
                                    to_lang = clean.clone();
                                    let mut st = state_lock();
                                    st.to_lang = Some(clean.clone());
                                    st.to_draft = clean.clone();
                                    drop(st);
                                    app.data.prefs.translation_target_language = clean;
                                    app.save();
                                    trigger_immediate = true;
                                } else {
                                    state_lock().to_draft = to_lang.clone();
                                }
                            }
                        }
                    });
                    {
                        static TX_PACK_DL: OnceLock<
                            Mutex<Option<(String, String, mpsc::Receiver<Result<bool, String>>)>>,
                        > = OnceLock::new();
                        let dl_slot = TX_PACK_DL.get_or_init(|| Mutex::new(None));
                        let mut done_msg: Option<(bool, String)> = None;
                        let mut busy = false;
                        {
                            let mut g = dl_slot.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some((dl_f, dl_t, rx)) = g.as_ref() {
                                match rx.try_recv() {
                                    Ok(Ok(newly_installed)) => {
                                        let key = if newly_installed {
                                            "settings.offlinePackInstalled"
                                        } else {
                                            "settings.offlinePackAlreadyInstalled"
                                        };
                                        let msg = app
                                            .t(key)
                                            .replace("{from}", dl_f)
                                            .replace("{to}", dl_t);
                                        *g = None;
                                        done_msg = Some((true, msg));
                                    }
                                    Ok(Err(e)) => {
                                        let msg = app
                                            .t("settings.offlinePackInstallFailed")
                                            .replace("{error}", &e);
                                        *g = None;
                                        done_msg = Some((false, msg));
                                    }
                                    Err(mpsc::TryRecvError::Disconnected) => *g = None,
                                    Err(mpsc::TryRecvError::Empty) => busy = true,
                                }
                            }
                        }
                        if let Some((installed, msg)) = done_msg {
                            if installed {
                                app.data.prefs.offline_translator = true;
                                app.save();
                                trigger_immediate = true;
                            }
                            app.set_status(msg);
                        }
                        let is_offline_provider = matches!(
                            app.data.prefs.translation_provider.as_str(),
                            "offline" | "argos"
                        );
                        if is_offline_provider
                            && !crate::offline_translator::has_pack_or_pivot(&from_lang, &to_lang)
                        {
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new(
                                        app.t_or(
                                            "translator.noOfflinePack",
                                            "No offline pack for {from}→{to}.",
                                        )
                                        .replace("{from}", &from_lang)
                                        .replace("{to}", &to_lang),
                                    )
                                    .small()
                                    .color(tokens.amber),
                                );
                                if busy {
                                    ui.spinner();
                                    ui.label(app.t("settings.offlinePackDownloading"));
                                    ui.ctx().request_repaint_after_secs(0.2);
                                } else if app.data.prefs.offline_only {
                                    ui.label(
                                        egui::RichText::new(app.t_or(
                                            "settings.offlinePackDownloadBlockedOffline",
                                            "Disable Offline-only mode in Privacy to download new language packs.",
                                        ))
                                        .small()
                                        .color(tokens.muted),
                                    );
                                } else if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(
                                                app.t_or(
                                                    "translator.installOfflinePack",
                                                    "Install offline pack ({from}→{to})",
                                                )
                                                .replace("{from}", &from_lang)
                                                .replace("{to}", &to_lang),
                                            )
                                            .strong()
                                            .color(tokens.accent_ink),
                                        )
                                        .fill(tokens.accent)
                                        .min_size(egui::vec2(
                                            0.0,
                                            if cfg!(target_os = "android") { 38.0 } else { 30.0 },
                                        )),
                                    )
                                    .clicked()
                                {
                                    let f = from_lang.clone();
                                    let t = to_lang.clone();
                                    let f2 = f.clone();
                                    let t2 = t.clone();
                                    let (tx, rx) = mpsc::channel();
                                    *dl_slot.lock().unwrap_or_else(|e| e.into_inner()) =
                                        Some((f2, t2, rx));
                                    std::thread::spawn(move || {
                                        let _ = tx.send(crate::offline_translator::install_pair(
                                            &f, &t,
                                        ));
                                    });
                                    ui.ctx().request_repaint_after_secs(0.15);
                                }
                            });
                        } else if busy {
                            ui.ctx().request_repaint_after_secs(0.2);
                        }
                    }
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
                    let mut speak_src_req = false;
                    let mut speak_dst_req = false;
                    let field = |ui: &mut egui::Ui,
                                 label: &str,
                                 value: &mut String,
                                 hint: String,
                                 interactive: bool,
                                 speak_flag: &mut bool| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.set_min_height(34.0);
                                ui.label(
                                    egui::RichText::new(label)
                                        .small()
                                        .strong()
                                        .color(tokens.muted),
                                );
                                if !value.trim().is_empty()
                                    && crate::views::flashcards::speaker_circle_button(
                                        ui, tokens, "Speak",
                                    )
                                    .clicked()
                                {
                                    *speak_flag = true;
                                }
                            });
                            let edit = egui::TextEdit::multiline(value)
                                .id(egui::Id::unique("translator-source-input"))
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
                    let source_heading = tr(app, "translator.sourceLabel", "Source Text").to_uppercase();
                    let target_heading = tr(app, "translator.targetLabel", "Translation").to_uppercase();
                    let target_hint = tr(app, "translator.targetPlaceholder", "Translation will appear here...");
                    let output_ro = |ui: &mut egui::Ui, value: &str, speak_flag: &mut bool| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.set_min_height(34.0);
                                ui.label(
                                    egui::RichText::new(target_heading.clone())
                                        .small()
                                        .strong()
                                        .color(tokens.muted),
                                );
                                if !value.trim().is_empty()
                                    && crate::views::flashcards::speaker_circle_button(
                                        ui, tokens, "Speak",
                                    )
                                    .clicked()
                                {
                                    *speak_flag = true;
                                }
                            });
                            let mut read_only = value;
                            ui.add(
                                egui::TextEdit::multiline(&mut read_only)
                                    .id(egui::Id::unique("translator-output-ro"))
                                    .desired_width(if stacked {
                                        ui.available_width()
                                    } else {
                                        cell_w
                                    })
                                    .desired_rows(rows)
                                    .hint_text(target_hint.clone()),
                            );
                        });
                    };
                    if stacked {
                        field(
                            ui,
                            &source_heading,
                            &mut input_text,
                            app.t("translator.sourcePlaceholder"),
                            true,
                            &mut speak_src_req,
                        );
                        ui.add_space(10.0);
                        output_ro(ui, &output_text, &mut speak_dst_req);
                    } else {
                        // Single 16px horizontal gap (no double item_spacing + add_space overflow).
                        let field_h = (rows as f32 * 22.0 + 58.0).max(236.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 16.0;
                            ui.allocate_ui_with_layout(
                                egui::vec2(cell_w, field_h),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    field(
                                        ui,
                                        &source_heading,
                                        &mut input_text,
                                        app.t("translator.sourcePlaceholder"),
                                        true,
                                        &mut speak_src_req,
                                    );
                                },
                            );
                            ui.allocate_ui_with_layout(
                                egui::vec2(cell_w, field_h),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    output_ro(ui, &output_text, &mut speak_dst_req);
                                },
                            );
                        });
                    }
                    if speak_src_req || speak_dst_req {
                        let (txt, sp_lang) = if speak_src_req {
                            (input_text.trim().to_string(), from_lang.clone())
                        } else {
                            (output_text.trim().to_string(), to_lang.clone())
                        };
                        if !txt.is_empty() {
                            #[cfg(not(target_os = "android"))]
                            {
                                let cfg = crate::tts::TtsConfig::from_prefs(&app.data.prefs);
                                crate::tts::speak_word_with_config(txt, sp_lang, cfg);
                            }
                            #[cfg(target_os = "android")]
                            if let Err(e) = crate::tts::speak_android(&txt, &sp_lang, &app.data.prefs.tts_rate) {
                                app.set_status(format!("Text-to-speech failed: {e}"));
                            }
                        }
                    }
                    let mut fire_debounced = false;
                    {
                        let mut st = state_lock();
                        if st.input != input_text {
                            st.input = input_text.clone();
                            st.retry_at = None;
                            st.retry_done = false;
                            if input_text.trim().is_empty() {
                                st.output.clear();
                                st.generation = st.generation.wrapping_add(1).max(1);
                                st.loading = false;
                                st.receiver = None;
                                st.debounce_at = None;
                            } else if auto_allowed {
                                st.debounce_at = Some(
                                    std::time::Instant::now()
                                        + std::time::Duration::from_millis(450),
                                );
                                ui.ctx().request_repaint_after(
                                    std::time::Duration::from_millis(460),
                                );
                            }
                        } else if let Some(due) = st.debounce_at {
                            if std::time::Instant::now() >= due {
                                st.debounce_at = None;
                                if auto_allowed && !st.input.trim().is_empty() {
                                    fire_debounced = true;
                                }
                            } else {
                                ui.ctx().request_repaint_after(
                                    due.saturating_duration_since(std::time::Instant::now()),
                                );
                            }
                        }
                        let _ = &output_text;
                    }

                    ui.add_space(10.0);
                    let trimmed = input_text.trim().to_string();
                    let can_translate = !trimmed.is_empty() && !loading;
                    let ai_configured = app.data.prefs.ai_explanations_configured();
                    let (ai_loading, ai_text, ai_error) = {
                        let st = state_lock();
                        (st.ai_loading, st.ai_text.clone(), st.ai_error.clone())
                    };
                    let ai_shortcut = std::mem::take(&mut app.global_ai_explain_requested);
                    let mut ai_explain_clicked = false;
                    let mut ai_disabled_status: Option<String> = None;
                    let mut manual_translate_clicked = false;
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(
                                can_translate,
                                egui::Button::new(
                                    egui::RichText::new(tr(
                                        app,
                                        "translator.translateBtn",
                                        "Translate",
                                    ))
                                    .strong()
                                    .color(tokens.accent_ink),
                                )
                                .fill(tokens.accent)
                                .min_size(egui::vec2(130.0, 34.0)),
                            )
                            .clicked()
                        {
                            manual_translate_clicked = true;
                        }
                        let ai_btn_label = if cfg!(target_os = "android") || app.compact_layout {
                            tr(app, "reader.aiExplain", "Explain with AI")
                        } else {
                            format!(
                                "{} [Ctrl+E]",
                                tr(app, "reader.aiExplain", "Explain with AI")
                            )
                        };
                        let ai_btn = ui.add_enabled(
                            ai_configured && !ai_loading && !trimmed.is_empty(),
                            egui::Button::new(ai_btn_label)
                                .fill(tokens.panel_strong)
                                .min_size(egui::vec2(0.0, 34.0)),
                        );
                        let ai_tap_blocked = app.sidebar_open
                            || app.gestures.clicks_suppressed()
                            || app.quick_translator.open
                            || app.update_available.is_some();
                        if !ai_configured {
                            let reason = tr(
                                app,
                                "graphs.aiExplainNotConfigured",
                                "AI is not configured. Add your API settings first.",
                            );
                            let rect = ai_btn.rect;
                            ai_btn.on_disabled_hover_text(&reason);
                            if ai_shortcut
                                || crate::views::graphs::disabled_button_tapped(
                                    ui,
                                    ai_tap_blocked,
                                    rect,
                                )
                            {
                                ai_disabled_status = Some(reason);
                            }
                        } else if trimmed.is_empty() && !ai_loading {
                            let reason = tr(
                                app,
                                "translator.sourcePlaceholder",
                                "Type a word or a full sentence...",
                            );
                            let rect = ai_btn.rect;
                            ai_btn.on_disabled_hover_text(&reason);
                            if crate::views::graphs::disabled_button_tapped(
                                ui,
                                ai_tap_blocked,
                                rect,
                            ) {
                                ai_disabled_status = Some(reason);
                            }
                        } else if ai_btn.clicked() {
                            ai_explain_clicked = true;
                        }
                        if loading {
                            ui.spinner();
                            ui.label(
                                egui::RichText::new(tr(
                                    app,
                                    "translator.translating",
                                    "Translating…",
                                ))
                                .color(tokens.muted),
                            );
                        }
                        let current_provider = app.data.prefs.translation_provider.clone();
                        let offline_label = app
                            .t_or(
                                "settings.translationProviderOfflineEngine",
                                "Offline ({engine})",
                            )
                            .replace("{engine}", crate::offline_translator::engine_display_name());
                        let google_lbl = app.t("settings.translationProviderGoogle");
                        let deepl_lbl = app.t("settings.translationProviderDeepL");
                        let lm_lbl = app.t("settings.translationProviderLmStudio");
                        let selected_provider_label = match current_provider.as_str() {
                            "deepl" => deepl_lbl.as_str(),
                            "lmstudio" => lm_lbl.as_str(),
                            "offline" | "argos" => offline_label.as_str(),
                            _ => google_lbl.as_str(),
                        };
                        ui.label(
                            egui::RichText::new(format!(
                                "{}:",
                                app.t("settings.translationProvider")
                            ))
                            .small()
                            .color(tokens.muted),
                        );
                        let mut picked_provider: Option<&'static str> = None;
                        egui::ComboBox::from_id_salt("translator-provider-select")
                            .selected_text(selected_provider_label)
                            .show_ui(ui, |ui| {
                                for (code, lbl) in [
                                    ("google", google_lbl.as_str()),
                                    ("deepl", deepl_lbl.as_str()),
                                    ("lmstudio", lm_lbl.as_str()),
                                    ("offline", offline_label.as_str()),
                                ] {
                                    let is_sel = current_provider == code
                                        || (code == "offline" && current_provider == "argos");
                                    if ui.selectable_label(is_sel, lbl).clicked() {
                                        picked_provider = Some(code);
                                    }
                                }
                            });
                        if let Some(code) = picked_provider {
                            if code != app.data.prefs.translation_provider {
                                app.data.prefs.translation_provider = code.to_string();
                                if code == "offline" {
                                    app.data.prefs.offline_translator = true;
                                }
                                auto_allowed = compute_auto_allowed(&app.data.prefs);
                                app.save();
                                if !trimmed.is_empty()
                                    && (code != "offline"
                                        || crate::offline_translator::has_pack_or_pivot(
                                            &from_lang, &to_lang,
                                        ))
                                {
                                    if code == "offline" {
                                        manual_translate_clicked = true;
                                    } else {
                                        trigger_immediate = true;
                                    }
                                }
                            }
                        }
                    });
                    if let Some(msg) = ai_disabled_status {
                        app.set_status(msg);
                    }
                    if manual_translate_clicked
                        || (fire_debounced && auto_allowed)
                        || (trigger_immediate && auto_allowed && !trimmed.is_empty())
                    {
                        if !trimmed.is_empty() {
                            spawn_translation(
                                app,
                                trimmed.clone(),
                                from_lang.clone(),
                                to_lang.clone(),
                                false,
                            );
                            ui.ctx().request_repaint();
                        }
                    }
                    if (ai_explain_clicked || ai_shortcut)
                        && ai_configured
                        && !ai_loading
                        && !trimmed.is_empty()
                    {
                        let endpoint = app.data.prefs.ai_endpoint.clone();
                        let model = if app.data.prefs.ai_model.trim().is_empty() {
                            "gpt-4o-mini".to_string()
                        } else {
                            app.data.prefs.ai_model.clone()
                        };
                        let api_key = app.data.prefs.ai_api_key.clone();
                        let effort = app.data.prefs.ai_explanation_effort.clone();
                        let target_locale = app.data.prefs.locale.clone();
                        let src_name = locale_display_name(&from_lang);
                        let tgt_name = locale_display_name(&to_lang);
                        let style = app.data.prefs.active_ai_explanation_style();
                        let style_hint = style.prompt.trim();
                        let system = if style_hint.is_empty() {
                            format!(
                                "You are an expert language-learning assistant. Explain the provided text, \
                                 grammar, idioms, and nuances clearly. Always reply in {target_locale}. Keep it concise."
                            )
                        } else {
                            format!(
                                "You are an expert language-learning assistant. Follow these style instructions: \
                                 {style_hint}\n\nAlways reply in {target_locale}. Keep it concise."
                            )
                        };
                        let prompt = format!(
                            "Explain and analyze this {src_name} text for a learner translating into {tgt_name}:\n\n{trimmed}"
                        );
                        let (tx, rx) = mpsc::channel();
                        {
                            let mut st = state_lock();
                            st.ai_loading = true;
                            st.ai_text = None;
                            st.ai_error = None;
                            st.ai_receiver = Some(rx);
                        }
                        std::thread::spawn(move || {
                            crate::app::ai_explain_worker(
                                &endpoint, &model, &api_key, &effort, &system, &prompt, &tx,
                            );
                        });
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(100));
                    }

                    if ai_loading {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spinner();
                            ui.label(
                                egui::RichText::new(tr(
                                    app,
                                    "reader.aiAsking",
                                    "Asking AI…",
                                ))
                                .small()
                                .color(tokens.muted),
                            );
                            if ui
                                .small_button(tr(app, "editBook.cancel", "Cancel"))
                                .clicked()
                            {
                                let mut st = state_lock();
                                st.ai_loading = false;
                                st.ai_receiver = None;
                            }
                        });
                    }
                    if let Some(err) = ai_error {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new(err).color(tokens.red));
                    }
                    if let Some(text) = ai_text {
                        ui.add_space(6.0);
                        let mut regen_ai = false;
                        let mut dismiss_ai = false;
                        egui::Frame::new()
                            .fill(tokens.panel_strong)
                            .stroke(egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line))
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                crate::views::reader::render_simple_markdown(ui, &text, tokens);
                                if !ai_loading {
                                    ui.add_space(6.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if ai_configured
                                            && ui
                                                .small_button(tr(
                                                    app,
                                                    "reader.aiRegenerate",
                                                    "Regenerate",
                                                ))
                                                .clicked()
                                        {
                                            regen_ai = true;
                                        }
                                        if ui
                                            .small_button(tr(
                                                app,
                                                "reader.aiDismiss",
                                                "Dismiss",
                                            ))
                                            .clicked()
                                        {
                                            dismiss_ai = true;
                                        }
                                    });
                                }
                            });
                        if dismiss_ai {
                            let mut st = state_lock();
                            st.ai_text = None;
                            st.ai_error = None;
                        } else if regen_ai {
                            app.global_ai_explain_requested = true;
                            ui.ctx().request_repaint();
                        }
                    }

                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(
                                !output_text.trim().is_empty(),
                                egui::Button::new(tr(
                                    app,
                                    "translator.copyTranslation",
                                    "Copy translation",
                                ))
                                .fill(tokens.panel_strong),
                            )
                            .clicked()
                        {
                            ui.ctx().copy_text(output_text.clone());
                            app.set_status(tr(
                                app,
                                "translator.copyDone",
                                "Copied to clipboard.",
                            ));
                        }
                        if ui
                            .add_enabled(
                                !trimmed.is_empty(),
                                egui::Button::new(tr(
                                    app,
                                    "vocab.openDictionary",
                                    "Open dictionary",
                                ))
                                .fill(tokens.panel_strong),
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
                            if crate::views::reader::open_url(&url) {
                                app.set_status("Opened dictionary in browser.");
                            } else {
                                app.set_status(format!("Could not open browser for: {url}"));
                            }
                        }
                        if ui
                            .add_enabled(
                                !trimmed.is_empty(),
                                egui::Button::new(tr(
                                    app,
                                    "translator.openGoogleTranslate",
                                    "Open Google Translate",
                                ))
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
                            if crate::views::reader::open_url(&url) {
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
