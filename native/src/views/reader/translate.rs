//! External translation providers (Google, DeepL, LM Studio), URL opening, and markdown rendering.

use super::*;

/// Open a URL with the platform handler after scheme validation (issue #93).
pub fn open_url(url: &str) -> bool {
    let url = url.trim();
    if !crate::app::is_allowed_external_url(url) {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg(url).spawn().is_ok()
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open").arg(url).spawn().is_ok()
    }
    #[cfg(target_os = "android")]
    {
        // ACTION_VIEW intent via the JNI bridge (production
        // MainActivity.openUrl semantics incl. scheme allowlist).
        crate::android_jni::open_url_android(url)
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        let _ = url;
        false
    }
}

pub(super) fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Translate `text` from `src_lang` to `target_lang` with the configured
/// provider ("google" / "deepl" / "lmstudio"; empty means google).
/// Request/response shapes mirror production `external_translator.rs`,
/// including LM Studio's local-only endpoint + explicit-model guards
/// and the slow (180s) LM Studio timeout. Language codes keep their
/// region suffixes (EN-GB/ZH-HANT/PT-BR), like production; only
/// case/whitespace is normalized here. DeepL endpoint (free vs paid
/// by `:fx` suffix), language mapping and the Latin rejection mirror
/// production.
pub fn translate_text(
    provider: &str,
    deepl_key: &str,
    lm_endpoint: &str,
    lm_model: &str,
    text: &str,
    src_lang: &str,
    target_lang: &str,
) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Nothing to translate".to_string());
    }
    // Full codes including region suffixes (production preserves
    // them: EN-GB, ZH-HANT, PT-BR); providers map what they need.
    let src = src_lang.trim().to_ascii_lowercase();
    let target = target_lang.trim().to_ascii_lowercase();
    let target = if target.is_empty() {
        "en".to_string()
    } else {
        target
    };
    if !src.is_empty() && src.eq_ignore_ascii_case(&target) {
        return Ok(text.to_string());
    }
    match provider.trim().to_ascii_lowercase().as_str() {
        "" | "google" => translate_google(text, &src, &target),
        "deepl" => translate_deepl(text, &src, &target, deepl_key),
        "lmstudio" | "lm_studio" | "lm-studio" => {
            translate_lmstudio(text, &src, &target, lm_endpoint, lm_model)
        }
        // Production's offline (Argos/CTranslate2) provider has no
        // native engine; fail with a clear message instead of the
        // generic unknown-provider error.
        "offline" | "argos" => crate::offline_translator::translate_pair(text, &src, &target),
        other => Err(format!("Unknown translation provider: {other}")),
    }
}

pub(super) fn translate_agent(timeout_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .build()
}

/// Language names for the LM Studio prompt; unknown codes pass through.
pub(super) fn translation_language_name(code: &str) -> String {
    // Region-suffixed codes (en-gb, pt-br) name by primary subtag.
    let primary = code.split(['-', '_']).next().unwrap_or(code);
    let name = match primary {
        "en" => "English",
        "de" => "German",
        "pl" => "Polish",
        "fr" => "French",
        "es" => "Spanish",
        "it" => "Italian",
        "pt" => "Portuguese",
        "nl" => "Dutch",
        "sv" => "Swedish",
        "da" => "Danish",
        "fi" => "Finnish",
        "no" => "Norwegian",
        "cs" => "Czech",
        "sk" => "Slovak",
        "hu" => "Hungarian",
        "ro" => "Romanian",
        "bg" => "Bulgarian",
        "uk" => "Ukrainian",
        "ru" => "Russian",
        "el" => "Greek",
        "grc" => "Ancient Greek",
        "tr" => "Turkish",
        "ar" => "Arabic",
        "fa" => "Persian",
        "he" => "Hebrew",
        "hi" => "Hindi",
        "bn" => "Bengali",
        "ja" => "Japanese",
        "zh" => "Chinese",
        "ko" => "Korean",
        "la" => "Latin",
        _ => return code.to_string(),
    };
    name.to_string()
}

pub(super) fn google_translate_lang(code: &str) -> &str {
    // Production `google_lang` mapping (external_translator.rs).
    match code {
        "zh" => "zh-CN",
        "grc" => "el",
        other => other,
    }
}

pub(super) fn translate_google(text: &str, src: &str, target: &str) -> Result<String, String> {
    if text.chars().count() > 5000 {
        return Err("Text is too long for Google Translate (max 5000 characters).".to_string());
    }
    let sl = percent_encode(google_translate_lang(src));
    let tl = percent_encode(google_translate_lang(target));
    let q = percent_encode(text);
    let mut last_err = String::new();
    for client in ["gtx", "dict-chrome-ex"] {
        let url = format!(
            "https://translate.googleapis.com/translate_a/single?client={client}&sl={sl}&tl={tl}&dt=t&q={q}"
        );
        let response = match translate_agent(15).get(&url).call() {
            Ok(r) => r,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        let body = match response.into_string() {
            Ok(b) => b,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        let value: serde_json::Value = match serde_json::from_str(&body) {
            Ok(v) => v,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        if let Some(chunks) = value.get(0).and_then(|chunk| chunk.as_array()) {
            let translated: String = chunks
                .iter()
                .filter_map(|chunk| {
                    chunk
                        .as_array()
                        .and_then(|parts| parts.first())
                        .and_then(|part| part.as_str())
                })
                .collect();
            if !translated.is_empty() {
                return Ok(translated);
            }
        }
        last_err = "Google Translate returned no translation".to_string();
    }
    Err(last_err)
}

/// Production `deepl_lang` (external_translator.rs): English targets need
/// a regional variant (EN-US), everything else is uppercased.
pub(super) fn deepl_lang(code: &str, target: bool) -> String {
    match code.trim().to_ascii_lowercase().as_str() {
        "en" if target => "EN-US".to_string(),
        "en" => "EN".to_string(),
        "zh" if target => "ZH-HANS".to_string(),
        "zh" => "ZH".to_string(),
        "grc" => "EL".to_string(),
        other => other.to_ascii_uppercase().replace('_', "-"),
    }
}

pub(super) fn translate_deepl(text: &str, src: &str, target: &str, deepl_key: &str) -> Result<String, String> {
    let key = deepl_key.trim();
    if key.is_empty() {
        return Err("Set a DeepL API key in Settings".to_string());
    }
    // Production rejects Latin in both directions only (JA and ZH are
    // supported; ZH targets map to ZH-HANS in deepl_lang like prod).
    if [src, target]
        .iter()
        .any(|code| code.trim().eq_ignore_ascii_case("la"))
    {
        return Err(
            "DeepL does not support Latin. Choose Google Translate or another provider in Settings."
                .to_string(),
        );
    }
    let target_code = deepl_lang(target, true);
    let source_code = deepl_lang(src, false);
    let mut form: Vec<(&str, &str)> = vec![("text", text), ("target_lang", &target_code)];
    if !src.is_empty() && src != "auto" {
        form.push(("source_lang", &source_code));
    }
    // Production endpoint selection: keys ending in ":fx" are free-plan
    // keys (api-free host); every other key is a paid key (api host).
    let endpoint = if key.ends_with(":fx") {
        "https://api-free.deepl.com/v2/translate"
    } else {
        "https://api.deepl.com/v2/translate"
    };
    // ureq 2.12 `send_form` form-encodes the pairs and sets the
    // application/x-www-form-urlencoded content type itself.
    let response = translate_agent(15)
        .post(endpoint)
        .set("Authorization", &format!("DeepL-Auth-Key {key}"))
        .send_form(&form)
        .map_err(|error| error.to_string())?;
    let body = response.into_string().map_err(|error| error.to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|error| error.to_string())?;
    let translated = value
        .pointer("/translations/0/text")
        .and_then(|text| text.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if translated.is_empty() {
        Err("DeepL returned no translation".to_string())
    } else {
        Ok(translated)
    }
}

/// Allow HTTPS, localhost, or RFC1918 LAN HTTP endpoints (LM Studio / Ollama on desktop or LAN Wi-Fi).
pub(super) fn is_local_lmstudio_endpoint(endpoint: &str) -> bool {
    crate::app::is_safe_ai_endpoint(endpoint)
}

pub(super) fn translate_lmstudio(
    text: &str,
    src: &str,
    target: &str,
    lm_endpoint: &str,
    lm_model: &str,
) -> Result<String, String> {
    let endpoint = if lm_endpoint.trim().is_empty() {
        "http://127.0.0.1:1234/v1/chat/completions".to_string()
    } else {
        crate::app::normalize_ai_chat_endpoint(lm_endpoint)
    };
    let endpoint = endpoint.as_str();
    if !is_local_lmstudio_endpoint(endpoint) {
        return Err("LM Studio endpoint must be local, LAN, or HTTPS".to_string());
    }
    let model = lm_model.trim();
    if model.is_empty() {
        return Err("LM Studio model is missing".to_string());
    }
    let prompt = format!(
        "Translate the following {} text to {}. Return only the translation:\n\n{}",
        translation_language_name(src),
        translation_language_name(target),
        text,
    );
    let body = serde_json::json!({
        "model": model,
        "temperature": 0.1,
        "max_tokens": 512,
        "stream": false,
        "messages": [
            {"role": "system", "content": "You are a concise dictionary and translator. Output only the translation with no explanation or quotes."},
            {"role": "user", "content": prompt}
        ],
    })
    .to_string();
    // A local model can take minutes before answering (production
    // slow agent: 180 s read timeout).
    let response = translate_agent(180)
        .post(endpoint)
        .set("Content-Type", "application/json")
        .send_string(&body)
        .map_err(|error| error.to_string())?;
    let text_body = response.into_string().map_err(|error| error.to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&text_body).map_err(|error| error.to_string())?;
    let translated = value
        .pointer("/choices/0/message/content")
        .and_then(|content| content.as_str())
        .unwrap_or("")
        .trim()
        .trim_matches('"')
        .to_string();
    if translated.is_empty() {
        Err("LM Studio returned no translation".to_string())
    } else {
        Ok(translated)
    }
}

/// Queue an auto-translation for `key` when the pref is on and the entry's
/// translation is still empty. Production scope note: production also
/// re-translates an automatic translation made into a since-changed
/// target language (it tracks translationSource/Language per entry);
/// the native WordEntry has no such fields, so only empty translations
/// are filled here. DeepL without a key is not queued (production's
/// `canUseTranslationProvider` gate) — the manual button still surfaces
/// the "set a key" error.
pub(super) fn ai_explanation_cache_key(
    prefs: &crate::model::Prefs,
    lang: &str,
    key: &str,
    reply_lang: &str,
    context: &str,
) -> String {
    let ep = prefs.ai_endpoint.trim();
    let model = if prefs.ai_model.trim().is_empty() {
        "gpt-4o-mini"
    } else {
        prefs.ai_model.trim()
    };
    let effort = prefs.ai_explanation_effort.trim();
    let (style_id, style_prompt) = crate::model::active_ai_style_signature(prefs);
    let mut style_hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&style_id, &mut style_hasher);
    std::hash::Hash::hash(&style_prompt, &mut style_hasher);
    let style_sig = std::hash::Hasher::finish(&style_hasher);
    format!(
        "{ep}|{model}|{effort}|{style_id}:{style_sig:016x}|{lang}|{key}|{reply_lang}|{}",
        context.trim()
    )
}

pub(crate) fn effective_translation_target(prefs: &crate::model::Prefs) -> String {
    let raw = if !prefs.translation_target_language.trim().is_empty() {
        prefs.translation_target_language.trim()
    } else {
        prefs.locale.trim()
    };
    let normalized = raw.replace('_', "-").to_ascii_lowercase();
    let normalized = normalized.trim().trim_matches('-').to_string();
    if normalized.is_empty() {
        "en".to_string()
    } else {
        normalized
    }
}

pub(super) fn needs_auto_translation(entry: &WordEntry, to_code: &str) -> bool {
    if entry.translation_auto_rejected {
        return false;
    }
    if entry.translation.trim().is_empty() {
        return true;
    }
    !entry.translation_source.is_empty()
        && !entry.translation_language.eq_ignore_ascii_case(to_code)
}

pub(super) fn queue_auto_translate(app: &mut WordHunterApp, lang: &str, key: &str) {
    if !app.data.prefs.auto_translate_words {
        return;
    }
    let provider = app.data.prefs.translation_provider.trim().to_ascii_lowercase();
    let target = effective_translation_target(&app.data.prefs);
    let eff_src = crate::model::effective_learning_language(&app.data.prefs);
    match provider.as_str() {
        "deepl" => {
            if !app.data.prefs.online_auto_allowed() || app.data.prefs.deepl_api_key.trim().is_empty() {
                return;
            }
        }
        "lmstudio" | "lm_studio" | "lm-studio" => {
            if app.data.prefs.lmstudio_model.trim().is_empty() {
                return;
            }
            let ep = app.data.prefs.lmstudio_endpoint.trim();
            let is_private_lan = ep.is_empty() || crate::app::is_private_lan_http_url(ep);
            if !is_private_lan && !app.data.prefs.online_auto_allowed() {
                return;
            }
        }
        "offline" | "argos" => {
            if !crate::offline_translator::has_pack_or_pivot(&eff_src, &target) {
                return;
            }
        }
        _ => {
            if !app.data.prefs.online_auto_allowed() {
                return;
            }
        }
    }
    let needs = app
        .data
        .profiles
        .get(lang)
        .and_then(|profile| profile.vocab.get(key))
        .is_some_and(|entry| needs_auto_translation(entry, &target));
    if needs {
        app.reader.translate_pending_for = Some(key.to_string());
    }
}

/// Spawn the auto-translate worker thread for one word (mpsc pattern like
/// the AI explain worker). No-op while another translation is in flight.
pub(super) fn spawn_translate(app: &mut WordHunterApp, lang: &str, key: &str, word: &str, overwrite: bool) {
    if app.reader.translate_loading || app.reader.translate_receiver.is_some() {
        return;
    }
    let word = word.trim().to_string();
    if word.is_empty() {
        return;
    }
    let provider = app.data.prefs.translation_provider.clone();
    let provider_label = if provider.trim().is_empty() {
        "google".to_string()
    } else {
        provider.trim().to_ascii_lowercase()
    };
    let deepl_key = app.data.prefs.deepl_api_key.clone();
    let lm_endpoint = app.data.prefs.lmstudio_endpoint.clone();
    let lm_model = app.data.prefs.lmstudio_model.clone();
    let target = effective_translation_target(&app.data.prefs);
    let src = crate::model::effective_learning_language(&app.data.prefs)
        .replace('_', "-")
        .to_ascii_lowercase();
    app.reader.translate_loading = true;
    app.reader.translate_for_key = Some(key.to_string());
    app.reader.translate_for_lang = Some(lang.to_string());
    app.reader.translate_for_target = Some(target.clone());
    app.reader.translate_for_provider = Some(provider_label);
    app.reader.translate_overwrite = overwrite;
    if app.reader.translate_pending_for.as_deref() == Some(key) {
        app.reader.translate_pending_for = None;
    }
    let (tx, rx) = mpsc::channel();
    app.reader.translate_receiver = Some(rx);
    std::thread::spawn(move || {
        let result = translate_text(
            &provider,
            &deepl_key,
            &lm_endpoint,
            &lm_model,
            &word,
            &src,
            &target,
        );
        let _ = tx.send(result);
    });
}

/// Render lightweight Markdown (`**bold**`, `*italic*`, `` `code` ``,
/// headings, and `-`/`*` bullets) for AI explanations across Reader,
/// Flashcards, Graphs, and Translator.
pub(crate) fn render_simple_markdown(
    ui: &mut egui::Ui,
    text: &str,
    tokens: &crate::app::ThemeTokens,
) {
    let append_inline = |job: &mut LayoutJob, line: &str, base_size: f32, base_color: egui::Color32, force_bold: bool| {
        let mut rest = line;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix("**") {
                if let Some(end) = after.find("**") {
                    job.append(
                        &after[..end],
                        0.0,
                        TextFormat {
                            font_id: egui::FontId::new(base_size, egui::FontFamily::Name("inter-bold".into())),
                            color: base_color,
                            ..Default::default()
                        },
                    );
                    rest = &after[end + 2..];
                    continue;
                }
            }
            if let Some(after) = rest.strip_prefix('`') {
                if let Some(end) = after.find('`') {
                    job.append(
                        &after[..end],
                        0.0,
                        TextFormat {
                            font_id: egui::FontId::monospace((base_size - 0.5).max(10.0)),
                            color: tokens.accent,
                            background: tokens.panel_strong,
                            ..Default::default()
                        },
                    );
                    rest = &after[end + 1..];
                    continue;
                }
            }
            if let Some(after) = rest.strip_prefix('*') {
                if !after.starts_with('*') && !after.starts_with(' ') {
                    if let Some(end) = after.find('*') {
                        if end > 0 {
                            job.append(
                                &after[..end],
                                0.0,
                                TextFormat {
                                    font_id: egui::FontId::new(base_size, egui::FontFamily::Proportional),
                                    italics: true,
                                    color: base_color,
                                    ..Default::default()
                                },
                            );
                            rest = &after[end + 1..];
                            continue;
                        }
                    }
                }
            }
            let next_special = rest
                .find("**")
                .into_iter()
                .chain(rest.find('`'))
                .chain(rest.find('*'))
                .filter(|&i| i > 0)
                .min()
                .unwrap_or(rest.len());
            let (chunk, tail) = if next_special == 0 {
                let len = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                (&rest[..len], &rest[len..])
            } else {
                (&rest[..next_special], &rest[next_special..])
            };
            job.append(
                chunk,
                0.0,
                TextFormat {
                    font_id: if force_bold {
                        egui::FontId::new(base_size, egui::FontFamily::Name("inter-bold".into()))
                    } else {
                        egui::FontId::proportional(base_size)
                    },
                    color: base_color,
                    ..Default::default()
                },
            );
            rest = tail;
        }
    };

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        for raw in text.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                ui.add_space(4.0);
                continue;
            }
            let mut job = LayoutJob::default();
            if let Some(h) = trimmed.strip_prefix("### ") {
                append_inline(&mut job, h, 13.0, tokens.ink, true);
            } else if let Some(h) = trimmed.strip_prefix("## ") {
                append_inline(&mut job, h, 13.5, tokens.ink, true);
            } else if let Some(h) = trimmed.strip_prefix("# ") {
                append_inline(&mut job, h, 14.0, tokens.ink, true);
            } else if let Some(item) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("• "))
            {
                job.append(
                    "• ",
                    0.0,
                    TextFormat {
                        font_id: egui::FontId::proportional(12.5),
                        color: tokens.accent,
                        ..Default::default()
                    },
                );
                append_inline(&mut job, item, 12.5, tokens.ink, false);
            } else {
                append_inline(&mut job, trimmed, 12.5, tokens.ink, false);
            }
            ui.label(job);
        }
    });
}

pub(super) fn spawn_context_translate(app: &mut WordHunterApp, _lang: &str, key: &str, sentence: &str) {
    let sentence = sentence.trim().to_string();
    if sentence.is_empty() {
        return;
    }
    if !app.data.prefs.online_auto_allowed()
        && app.data.prefs.translation_provider.trim().eq_ignore_ascii_case("google")
    {
        app.reader.context_translation_error = Some(
            "Online translation is disabled in offline privacy mode (change in Settings).".to_string(),
        );
        return;
    }
    let next_gen = app.reader.context_tx_gen.wrapping_add(1).max(1);
    app.reader.context_tx_gen = next_gen;
    app.reader.context_translation = None;
    app.reader.context_translation_error = None;
    app.reader.context_translating_for = Some(key.to_string());

    let provider = app.data.prefs.translation_provider.clone();
    let deepl_key = app.data.prefs.deepl_api_key.clone();
    let lm_endpoint = app.data.prefs.lmstudio_endpoint.clone();
    let lm_model = app.data.prefs.lmstudio_model.clone();
    let target = effective_translation_target(&app.data.prefs);
    let src = crate::model::effective_learning_language(&app.data.prefs)
        .replace('_', "-")
        .to_ascii_lowercase();
    let key_owned = key.to_string();
    let (tx, rx) = mpsc::channel();
    app.reader.context_tx_rx = Some(rx);
    std::thread::spawn(move || {
        let result = translate_text(
            &provider,
            &deepl_key,
            &lm_endpoint,
            &lm_model,
            &sentence,
            &src,
            &target,
        );
        let _ = tx.send((next_gen, key_owned, result));
    });
}

pub(super) fn poll_context_translate(app: &mut WordHunterApp, ctx: &egui::Context) {
    if let Some(rx) = app.reader.context_tx_rx.take() {
        match rx.try_recv() {
            Ok((req_gen, req_key, result)) => {
                if req_gen == app.reader.context_tx_gen
                    && app.selected_word_key.as_deref() == Some(req_key.as_str())
                {
                    app.reader.context_translating_for = None;
                    match result {
                        Ok(text) => {
                            app.reader.context_translation = Some(text);
                            app.reader.context_translation_error = None;
                        }
                        Err(err) => {
                            app.reader.context_translation = None;
                            app.reader.context_translation_error = Some(err);
                        }
                    }
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                app.reader.context_tx_rx = Some(rx);
                ctx.request_repaint_after_secs(0.15);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                app.reader.context_translating_for = None;
            }
        }
    }
}
