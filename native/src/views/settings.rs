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
use std::sync::{mpsc, Mutex, OnceLock};

#[derive(Default)]
struct AiModelsDiscoveryState {
    for_endpoint: String,
    models: Vec<String>,
    models_by_endpoint: std::collections::BTreeMap<String, Vec<String>>,
    loading: bool,
    error: Option<String>,
    rx: Option<mpsc::Receiver<Result<Vec<String>, String>>>,
}

fn ai_models_state() -> &'static Mutex<AiModelsDiscoveryState> {
    static STATE: OnceLock<Mutex<AiModelsDiscoveryState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(AiModelsDiscoveryState::default()))
}

fn ai_models_url(endpoint: &str) -> String {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if let Some(base) = trimmed.strip_suffix("/chat/completions") {
        return format!("{base}/models");
    }
    if let Some(base) = trimmed.strip_suffix("/responses") {
        return format!("{base}/models");
    }
    if let Some(base) = trimmed.strip_suffix("/completions") {
        return format!("{base}/models");
    }
    if trimmed.ends_with("/models") {
        return trimmed.to_string();
    }
    if trimmed.ends_with("/v1") {
        return format!("{trimmed}/models");
    }
    format!("{trimmed}/v1/models")
}

fn ai_host(url: &str) -> Option<String> {
    let (_, rest) = url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if let Some(inner) = host_port.strip_prefix('[') {
        inner.split(']').next()?
    } else {
        host_port.split(':').next()?
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

fn fetch_ai_models(endpoint: &str, api_key: &str) -> Result<Vec<String>, String> {
    let url = ai_models_url(endpoint);
    if !crate::app::is_safe_ai_endpoint(&url) {
        return Err(
            "Rejected unsafe AI endpoint URL (use https://, localhost, or private LAN http://)."
                .to_string(),
        );
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(15))
        .redirects(0)
        .build();
    let mut req = agent
        .get(&url)
        .set("User-Agent", concat!("WordHunter/", env!("CARGO_PKG_VERSION")))
        .set("Accept", "application/json");
    if !api_key.trim().is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", api_key.trim()));
    }
    let resp = req
        .call()
        .map_err(|e| format!("Failed to fetch models from {url}: {}", crate::app::format_ureq_ai_error(e, 200)))?;
    let mut raw = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(resp.into_reader(), 2 * 1024 * 1024 + 1),
        &mut raw,
    )
    .map_err(|e| format!("Invalid response body: {e}"))?;
    if raw.len() > 2 * 1024 * 1024 {
        return Err("Models response exceeded 2 MiB limit.".to_string());
    }
    let json: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|e| format!("Invalid JSON response: {e}"))?;
    let is_chat_completions = crate::app::normalize_ai_chat_endpoint(endpoint)
        .ends_with("/chat/completions");
    let ids = json
        .get("data")
        .and_then(|d| d.as_array())
        .map(|arr| extract_openai_chat_models(arr, is_chat_completions))
        .unwrap_or_default();
    if ids.is_empty() {
        return Err("AI endpoint returned no models.".to_string());
    }
    Ok(ids)
}

fn extract_openai_chat_models(arr: &[serde_json::Value], is_chat_completions: bool) -> Vec<String> {
    let mut all_ids: Vec<String> = Vec::new();
    let mut chat_ids: Vec<String> = Vec::new();
    for item in arr {
        let Some(id) = item
            .get("id")
            .and_then(|id| id.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.len() <= 300)
        else {
            continue;
        };
        let excluded_by_type = item
            .get("type")
            .and_then(|v| v.as_str())
            .is_some_and(|t| !t.eq_ignore_ascii_case("chat"));
        let excluded_by_api = is_chat_completions
            && item
                .get("recommended_api")
                .and_then(|v| v.as_str())
                .is_some_and(|api| !api.eq_ignore_ascii_case("chat-completions"));
        if !excluded_by_type && !excluded_by_api {
            chat_ids.push(id.clone());
        }
        all_ids.push(id);
    }
    let mut ids = if chat_ids.is_empty() {
        all_ids
    } else {
        chat_ids
    };
    ids.sort();
    ids.dedup();
    ids
}

#[derive(Clone)]
struct DetectedLocalEndpoint {
    label: String,
    endpoint: String,
    models: Vec<String>,
    needs_api_key: bool,
}

#[derive(Default)]
struct LocalEndpointScanState {
    scanning: bool,
    scanned_once: bool,
    found: Vec<DetectedLocalEndpoint>,
    rx: Option<mpsc::Receiver<Vec<DetectedLocalEndpoint>>>,
}

fn local_endpoints_state() -> &'static Mutex<LocalEndpointScanState> {
    static STATE: OnceLock<Mutex<LocalEndpointScanState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(LocalEndpointScanState::default()))
}

const LOCAL_LLM_TARGETS: &[(&str, u16)] = &[
    ("Unsloth Studio", 8888),
    ("llama-server", 8001),
    ("llama-server", 8080),
    ("Ollama", 11434),
    ("LM Studio", 1234),
    ("vLLM / LocalAI", 8000),
    ("KoboldCpp", 5001),
    ("Jan", 1337),
    ("GPT4All", 4891),
    ("SGLang / llama-server", 30000),
];

fn parse_local_models_json(json: &serde_json::Value) -> Option<Vec<String>> {
    if let Some(arr) = json.get("data").and_then(|d| d.as_array()) {
        return Some(extract_openai_chat_models(arr, true));
    }
    if let Some(arr) = json.get("models").and_then(|d| d.as_array()) {
        let mut ids: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                item.get("id")
                    .or_else(|| item.get("name"))
                    .or_else(|| item.get("model"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty() && s.len() <= 300)
            })
            .collect();
        ids.sort();
        ids.dedup();
        return Some(ids);
    }
    if json.get("object").and_then(|v| v.as_str()) == Some("list") {
        return Some(Vec::new());
    }
    None
}

fn probe_local_llm_target(name: &'static str, port: u16) -> Option<DetectedLocalEndpoint> {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(180)).is_err() {
        return None;
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_millis(200))
        .timeout_read(std::time::Duration::from_millis(600))
        .redirects(0)
        .build();
    let models_url = format!("http://127.0.0.1:{port}/v1/models");
    let resp = agent
        .get(&models_url)
        .set("User-Agent", concat!("WordHunter/", env!("CARGO_PKG_VERSION")))
        .set("Accept", "application/json")
        .call();
    match resp {
        Ok(resp) => {
            let mut raw = Vec::new();
            std::io::Read::read_to_end(
                &mut std::io::Read::take(resp.into_reader(), 1024 * 1024 + 1),
                &mut raw,
            )
            .ok()?;
            if raw.len() > 1024 * 1024 {
                return None;
            }
            let json: serde_json::Value = serde_json::from_slice(&raw).ok()?;
            let mut models = parse_local_models_json(&json)?;
            if port == 11434 && models.is_empty() {
                if let Ok(tags_resp) = agent
                    .get("http://127.0.0.1:11434/api/tags")
                    .set("User-Agent", concat!("WordHunter/", env!("CARGO_PKG_VERSION")))
                    .set("Accept", "application/json")
                    .call()
                {
                    let mut tag_raw = Vec::new();
                    if std::io::Read::read_to_end(
                        &mut std::io::Read::take(tags_resp.into_reader(), 1024 * 1024),
                        &mut tag_raw,
                    )
                    .is_ok()
                    {
                        if let Ok(tag_json) = serde_json::from_slice::<serde_json::Value>(&tag_raw) {
                            if let Some(tag_models) = parse_local_models_json(&tag_json) {
                                models = tag_models;
                            }
                        }
                    }
                }
            }
            Some(DetectedLocalEndpoint {
                label: format!("{name} (:{port})"),
                endpoint: format!("http://127.0.0.1:{port}/v1/chat/completions"),
                models,
                needs_api_key: false,
            })
        }
        Err(ureq::Error::Status(code, resp)) if matches!(code, 401 | 403) => {
            let mut raw = Vec::new();
            let _ = std::io::Read::read_to_end(
                &mut std::io::Read::take(resp.into_reader(), 4096),
                &mut raw,
            );
            let is_json = serde_json::from_slice::<serde_json::Value>(&raw).is_ok();
            let lower = String::from_utf8_lossy(&raw).to_ascii_lowercase();
            let mentions_auth = [
                "api key",
                "api_key",
                "bearer",
                "unsloth",
                "unauthorized",
                "authorization",
                "token",
            ]
            .iter()
            .any(|kw| lower.contains(kw));
            if is_json || mentions_auth {
                Some(DetectedLocalEndpoint {
                    label: format!("{name} (:{port})"),
                    endpoint: format!("http://127.0.0.1:{port}/v1/chat/completions"),
                    models: Vec::new(),
                    needs_api_key: true,
                })
            } else {
                None
            }
        }
        Err(_) => None,
    }
}

fn scan_local_llm_endpoints() -> Vec<DetectedLocalEndpoint> {
    let handles: Vec<_> = LOCAL_LLM_TARGETS
        .iter()
        .map(|&(name, port)| std::thread::spawn(move || probe_local_llm_target(name, port)))
        .collect();
    handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect()
}

fn poll_local_endpoints_scan(ctx: &egui::Context) -> (bool, bool, Vec<DetectedLocalEndpoint>) {
    let mut st = local_endpoints_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(rx) = st.rx.take() {
        match rx.try_recv() {
            Ok(list) => {
                st.scanning = false;
                st.scanned_once = true;
                st.found = list;
            }
            Err(mpsc::TryRecvError::Empty) => {
                st.rx = Some(rx);
                ctx.request_repaint_after_secs(0.1);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                st.scanning = false;
                st.scanned_once = true;
            }
        }
    }
    (st.scanning, st.scanned_once, st.found.clone())
}

fn start_local_endpoints_scan(ctx: &egui::Context) {
    let (tx, rx) = mpsc::channel();
    {
        let mut st = local_endpoints_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st.scanning {
            return;
        }
        st.scanning = true;
        st.rx = Some(rx);
    }
    std::thread::spawn(move || {
        let _ = tx.send(scan_local_llm_endpoints());
    });
    ctx.request_repaint_after_secs(0.1);
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn format_local_endpoint_chip(item: &DetectedLocalEndpoint, needs_key_label: &str) -> String {
    if item.needs_api_key {
        format!("{} · {needs_key_label}", item.label)
    } else if item.models.len() == 1 {
        format!("{} · {}", item.label, truncate_chars(&item.models[0], 36))
    } else if item.models.len() > 1 {
        format!(
            "{} · {} (+{})",
            item.label,
            truncate_chars(&item.models[0], 28),
            item.models.len() - 1
        )
    } else {
        item.label.clone()
    }
}

fn local_endpoint_hover_text(item: &DetectedLocalEndpoint, needs_key_label: &str) -> String {
    if item.needs_api_key {
        format!("{}\n({needs_key_label})", item.endpoint)
    } else if item.models.is_empty() {
        item.endpoint.clone()
    } else {
        format!("{}\n{}", item.endpoint, item.models.join(", "))
    }
}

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

fn ai_profile_name_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

fn ai_delete_armed_profile_id() -> &'static Mutex<Option<String>> {
    static ARMED: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    ARMED.get_or_init(|| Mutex::new(None))
}

fn ai_style_name_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

fn ai_style_prompt_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

fn ai_style_delete_armed_id() -> &'static Mutex<Option<String>> {
    static ARMED: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    ARMED.get_or_init(|| Mutex::new(None))
}

fn clear_ai_style_drafts() {
    *ai_style_name_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *ai_style_prompt_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *ai_style_delete_armed_id().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn ai_style_display_name(app: &WordHunterApp, style: &crate::model::AiExplanationStyle) -> String {
    if !style.name.trim().is_empty() {
        return style.name.trim().to_string();
    }
    match style.id.as_str() {
        "balanced" => tr(app, "settings.aiStyleBalanced", "Standard"),
        "grammar" => tr(app, "settings.aiStyleGrammar", "Grammar"),
        "etymology" => tr(app, "settings.aiStyleEtymology", "Etymology & trivia"),
        "usage" => tr(app, "settings.aiStyleUsage", "Examples & usage"),
        "brief" => tr(app, "settings.aiStyleBrief", "Short & simple"),
        _ => tr(app, "settings.aiStyleCustom", "Custom style"),
    }
}

fn commit_active_ai_style_drafts(app: &mut WordHunterApp) {
    let idx = app.data.prefs.ensure_ai_explanation_styles();
    let draft_name = ai_style_name_draft()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let draft_prompt = ai_style_prompt_draft()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let cur_style = app.data.prefs.ai_explanation_styles[idx].clone();
    let localized_builtin = ai_style_display_name(
        app,
        &crate::model::AiExplanationStyle {
            id: cur_style.id.clone(),
            name: String::new(),
            prompt: String::new(),
            builtin: cur_style.builtin,
        },
    );
    let prompt = draft_prompt.unwrap_or(cur_style.prompt);
    let raw_name = draft_name.unwrap_or(cur_style.name);
    let trimmed_name = raw_name.trim().to_string();
    let stored_name = if cur_style.builtin && (trimmed_name.is_empty() || trimmed_name == localized_builtin) {
        String::new()
    } else {
        trimmed_name
    };
    let s = &mut app.data.prefs.ai_explanation_styles[idx];
    s.name = stored_name;
    s.prompt = prompt;
}

/// Animated sliding pill toggle switch for binary settings.
fn toggle_switch(ui: &mut egui::Ui, tokens: &ThemeTokens, on: &mut bool) -> egui::Response {
    let desired_size = egui::vec2(44.0, 24.0);
    let (rect, mut response) = ui.allocate_exact_size(desired_size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
        let radius = rect.height() * 0.5;
        let off_fill = if tokens.glass {
            crate::app::glass_control_fill(tokens, response.hovered(), false)
        } else {
            tokens.panel_strong
        };
        let track_fill = crate::anim::lerp_color(off_fill, tokens.accent, how_on);
        let track_stroke = if *on {
            egui::Stroke::new(1.0, tokens.accent)
        } else {
            crate::app::glass_control_stroke(tokens, response.hovered(), false)
        };
        ui.painter().rect_filled(rect, egui::CornerRadius::same(radius.round() as u8), track_fill);
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(radius.round() as u8),
            track_stroke,
            egui::StrokeKind::Inside,
        );
        let knob_r = radius - 3.0;
        let knob_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let knob_color = if *on { tokens.accent_ink } else { tokens.ink };
        ui.painter()
            .circle_filled(egui::pos2(knob_x, rect.center().y), knob_r, knob_color);
    }
    response
}

fn clear_ai_profile_drafts() {
    *ai_profile_name_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *ai_endpoint_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *ai_model_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *ai_api_key_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    ai_model_filter_draft().lock().unwrap_or_else(|e| e.into_inner()).clear();
    *ai_model_picker_open().lock().unwrap_or_else(|e| e.into_inner()) = false;
    *ai_delete_armed_profile_id().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn strip_port_suffix(label: &str) -> &str {
    if let Some((head, tail)) = label.rsplit_once(" (:") {
        if let Some(port) = tail.strip_suffix(')') {
            if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
                return head.trim();
            }
        }
    }
    label.trim()
}

fn is_default_like_profile_name(name: &str, localized_default_fmt: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
        return true;
    }
    let has_num_suffix = |prefix: &str| {
        trimmed
            .strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    };
    if has_num_suffix("Profile ") || has_num_suffix("Profil ") {
        return true;
    }
    if let Some((prefix, suffix)) = localized_default_fmt.split_once("{n}") {
        if let Some(mid) = trimmed
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(suffix))
        {
            if !mid.is_empty() && mid.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn commit_active_ai_profile_drafts(app: &mut WordHunterApp) {
    let idx = app.data.prefs.ensure_ai_profiles();
    let draft_name = ai_profile_name_draft()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let draft_ep = ai_endpoint_draft()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let draft_model = ai_model_draft()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let draft_key = ai_api_key_draft()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let current = app.data.prefs.ai_profiles[idx].clone();
    let endpoint = draft_ep.unwrap_or(current.endpoint);
    let model = draft_model.unwrap_or(current.model);
    let api_key = draft_key.unwrap_or(current.api_key);
    let raw_name = draft_name.unwrap_or(current.name);
    let name = if raw_name.trim().is_empty() {
        crate::model::infer_ai_profile_name(&endpoint)
    } else {
        raw_name.trim().to_string()
    };
    let profile = &mut app.data.prefs.ai_profiles[idx];
    profile.name = name;
    profile.endpoint = endpoint;
    profile.model = model;
    profile.api_key = api_key;
    app.data.prefs.sync_active_ai_profile_to_prefs();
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

fn ai_model_filter_draft() -> &'static Mutex<String> {
    static DRAFT: OnceLock<Mutex<String>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(String::new()))
}

fn ai_model_picker_open() -> &'static Mutex<bool> {
    static OPEN: OnceLock<Mutex<bool>> = OnceLock::new();
    OPEN.get_or_init(|| Mutex::new(false))
}

fn custom_src_lang_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

fn custom_tgt_lang_draft() -> &'static Mutex<Option<String>> {
    static DRAFT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

fn read_ai_models_cache(
    cache: &Option<serde_yaml_ng::Value>,
    endpoint: &str,
) -> Vec<String> {
    let Some(serde_yaml_ng::Value::Mapping(map)) = cache else {
        return Vec::new();
    };
    let cached_ep = map
        .get(serde_yaml_ng::Value::from("endpoint"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if cached_ep != endpoint.trim() {
        return Vec::new();
    }
    map.get(serde_yaml_ng::Value::from("models"))
        .and_then(|v| v.as_sequence())
        .map(|seq| {
            seq.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn write_ai_models_cache(endpoint: &str, models: &[String]) -> serde_yaml_ng::Value {
    let mut map = serde_yaml_ng::Mapping::new();
    map.insert(
        serde_yaml_ng::Value::from("endpoint"),
        serde_yaml_ng::Value::from(endpoint.trim().to_string()),
    );
    let seq: serde_yaml_ng::Sequence = models
        .iter()
        .map(|m| serde_yaml_ng::Value::from(m.clone()))
        .collect();
    map.insert(
        serde_yaml_ng::Value::from("models"),
        serde_yaml_ng::Value::Sequence(seq),
    );
    serde_yaml_ng::Value::Mapping(map)
}

fn tr(app: &WordHunterApp, key: &str, fallback: &str) -> String {
    let s = app.t(key);
    if s == key {
        fallback.to_string()
    } else {
        s
    }
}

/// Armed flag for the two-step "import production data" confirmation.
#[cfg_attr(target_os = "android", allow(dead_code))]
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
#[cfg_attr(target_os = "android", allow(dead_code))]
fn default_production_dir() -> std::path::PathBuf {
    crate::store::default_production_dir()
}

#[cfg(not(target_os = "android"))]
fn edge_voice_draft() -> &'static Mutex<Option<(String, String)>> {
    static DRAFT: OnceLock<Mutex<Option<(String, String)>>> = OnceLock::new();
    DRAFT.get_or_init(|| Mutex::new(None))
}

#[cfg(target_os = "android")]
fn android_tts_voices_cache() -> &'static Mutex<Option<(String, Vec<(String, String, bool)>)>> {
    static CACHE: OnceLock<Mutex<Option<(String, Vec<(String, String, bool)>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

pub(crate) fn clear_all_drafts() {
    *learning_lang_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *dictionary_url_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    clear_ai_profile_drafts();
    *ai_models_state().lock().unwrap_or_else(|e| e.into_inner()) =
        AiModelsDiscoveryState::default();
    #[cfg(not(target_os = "android"))]
    {
        *edge_voice_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    #[cfg(target_os = "android")]
    {
        *android_tts_voices_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
    *production_dir_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *deepl_api_key_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *lmstudio_endpoint_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *lmstudio_model_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *custom_src_lang_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *custom_tgt_lang_draft().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn is_valid_profile_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 16
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

const OFFLINE_PAIR_LANGS: &[&str] = &[
    "en", "de", "es", "fr", "it", "pl", "uk", "ru", "ja", "zh", "pt", "nl", "cs", "sv", "tr",
    "ko", "ar", "el", "fi", "hu", "ro", "bg", "da", "nb", "sk", "sl", "hr", "ca", "et", "lt",
    "lv", "id", "vi", "fa", "he",
];

fn offline_lang_label(code: &str) -> String {
    let name = match code {
        "pt" => "Portuguese",
        "nl" => "Dutch",
        "cs" => "Czech",
        "sv" => "Swedish",
        "tr" => "Turkish",
        "ko" => "Korean",
        "ar" => "Arabic",
        "el" => "Greek",
        "fi" => "Finnish",
        "hu" => "Hungarian",
        "ro" => "Romanian",
        "bg" => "Bulgarian",
        "da" => "Danish",
        "nb" => "Norwegian",
        "sk" => "Slovak",
        "sl" => "Slovenian",
        "hr" => "Croatian",
        "ca" => "Catalan",
        "et" => "Estonian",
        "lt" => "Lithuanian",
        "lv" => "Latvian",
        "id" => "Indonesian",
        "vi" => "Vietnamese",
        "fa" => "Persian",
        "he" => "Hebrew",
        _ => locale_display_name(code),
    };
    if name == code {
        code.to_string()
    } else {
        format!("{name} ({code})")
    }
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
    let resp = if danger {
        egui::Frame::new()
            .fill(tokens.panel)
            .stroke(egui::Stroke::new(
                if tokens.glass { 1.25 } else { 1.0 },
                stroke_color,
            ))
            .corner_radius(egui::CornerRadius::same(if tokens.glass { 10 } else { 8 }))
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new(heading.to_string())
                        .strong()
                        .font(crate::app::heading_font(16.0, tokens.name))
                        .size(16.0)
                        .color(title_color),
                );
                ui.add_space(10.0);
                add(ui);
            })
    } else {
        crate::app::card_frame(&tokens, 8, egui::Margin::same(18)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new(heading.to_string())
                    .strong()
                    .font(crate::app::heading_font(16.0, tokens.name))
                    .size(16.0)
                    .color(title_color),
            );
            ui.add_space(10.0);
            add(ui);
        })
    };
    crate::app::paint_glass_sheen(ui.painter(), resp.response.rect, 10, &tokens);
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
                    .size(14.5)
                    .color(tokens.ink),
            );
            control(ui);
        });
    } else {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(label.to_string())
                    .size(14.5)
                    .color(tokens.ink),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control);
        });
    }
    ui.add_space(6.0);
}

fn stacked_row<F: FnOnce(&mut egui::Ui)>(
    ui: &mut egui::Ui,
    tokens: ThemeTokens,
    label: &str,
    control: F,
) {
    ui.vertical(|ui| {
        ui.set_width(ui.available_width());
        ui.label(
            egui::RichText::new(label.to_string())
                .size(14.5)
                .color(tokens.ink),
        );
        ui.add_space(4.0);
        control(ui);
    });
    ui.add_space(8.0);
}

fn muted_note(ui: &mut egui::Ui, tokens: ThemeTokens, text: String) {
    ui.add(egui::Label::new(egui::RichText::new(text).small().color(tokens.muted)).wrap());
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    // Page title/eyebrow come from the app shell header.
    let tokens = tokens_for(&app.data.prefs.theme);
    static SCROLL_TO_SECTION: OnceLock<Mutex<Option<&'static str>>> = OnceLock::new();
    let jump_slot = SCROLL_TO_SECTION.get_or_init(|| Mutex::new(None));
    let active_jump: Option<&'static str>;
    let render_jump_pills = |ui: &mut egui::Ui| {
        let pill_h = if app.compact_layout { 26.0 } else { 28.0 };
        let font_sz = if app.compact_layout { 12.0 } else { 12.5 };
        for (id, key) in [
            ("appearance", "settings.appearanceEyebrow"),
            ("reader", "settings.readerEyebrow"),
            ("learning", "settings.groupLearningDisplay"),
            ("ai", "settings.aiEyebrow"),
            ("translator", "settings.translatorEyebrow"),
            ("ocr", "settings.ocrEyebrow"),
            ("data", "settings.dataEyebrow"),
        ] {
            let label = app.t(key);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(label)
                            .font(crate::app::semibold_font(font_sz, tokens.name))
                            .color(tokens.ink),
                    )
                    .fill(crate::app::glass_control_fill(&tokens, false, false))
                    .stroke(crate::app::glass_control_stroke(&tokens, false, false))
                    .corner_radius(egui::CornerRadius::same(14))
                    .min_size(egui::vec2(0.0, pill_h)),
                )
                .clicked()
            {
                *jump_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
            }
        }
    };
    if app.compact_layout {
        egui::ScrollArea::horizontal()
            .id_salt("settings-jump-pills-scroll")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(5.0, 0.0);
                    render_jump_pills(ui);
                });
            });
        ui.add_space(4.0);
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
            render_jump_pills(ui);
        });
        ui.add_space(6.0);
    }
    active_jump = jump_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    egui::ScrollArea::vertical()
        .id_salt("settings-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let avail_w = ui.available_width();
            let col_w = avail_w.min(1040.0);
            let pad = ((avail_w - col_w) / 2.0).max(0.0);
            ui.horizontal(|ui| {
                if pad > 0.0 {
                    ui.add_space(pad);
                }
                ui.vertical(|ui| {
                    ui.set_width(col_w);
            let maybe_scroll = |ui: &mut egui::Ui, target: &str| {
                if active_jump == Some(target) {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
            };
            // --- Appearance: theme + interface language ---------------------------
            maybe_scroll(ui, "appearance");
            section_card(
                ui,
                tokens,
                &app.t("settings.appearanceHeading"),
                false,
                |ui| {
                    // Theme.
                    label_row(ui, tokens, &app.t("settings.theme"), |ui| {
                        let current = app.data.prefs.theme.clone();
                        let current_label = crate::app::theme_display_name(app, &current);
                        let mut chosen: Option<String> = None;
                        egui::ComboBox::from_id_salt("settings-theme")
                            .selected_text(current_label)
                            .show_ui(ui, |ui| {
                                for name in crate::app::theme_names() {
                                    let label = crate::app::theme_display_name(app, name);
                                    if ui.selectable_label(current == name, label).clicked() {
                                        chosen = Some(name.to_string());
                                    }
                                }
                            });
                        if let Some(name) = chosen {
                            if name != app.data.prefs.theme {
                                app.data.prefs.theme = name;
                                app.last_applied_theme = None;
                                app.save();
                            }
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.themeHint"));
                    if app.data.prefs.theme == "glass" {
                        ui.add_space(6.0);
                        label_row(ui, tokens, &app.t("settings.glassBackdrop"), |ui| {
                            let cur = crate::model::normalize_glass_backdrop(
                                &app.data.prefs.glass_backdrop,
                            );
                            let opts = [
                                ("aurora", app.t("settings.glassBackdropAurora")),
                                ("ocean", app.t("settings.glassBackdropOcean")),
                                ("dusk", app.t("settings.glassBackdropDusk")),
                            ];
                            let selected_lbl = opts
                                .iter()
                                .find(|(code, _)| *code == cur)
                                .map(|(_, l)| l.as_str())
                                .unwrap_or(opts[0].1.as_str());
                            let mut next: Option<&'static str> = None;
                            egui::ComboBox::from_id_salt("settings-glass-backdrop")
                                .selected_text(selected_lbl)
                                .width(240.0)
                                .show_ui(ui, |ui| {
                                    for (code, label) in &opts {
                                        if ui.selectable_label(cur == *code, label).clicked() {
                                            next = Some(*code);
                                        }
                                    }
                                });
                            if let Some(code) = next {
                                if code != app.data.prefs.glass_backdrop {
                                    app.data.prefs.glass_backdrop = code.to_string();
                                    app.last_applied_theme = None;
                                    app.save();
                                }
                            }
                        });
                        let op_pct = (app.data.prefs.glass_opacity.clamp(0.25, 0.90) * 100.0).round() as i32;
                        label_row(
                            ui,
                            tokens,
                            &app.t("settings.glassOpacity").replace("{n}", &op_pct.to_string()),
                            |ui| {
                                let mut pct = op_pct as f32;
                                let resp = ui.add(
                                    egui::Slider::new(&mut pct, 25.0..=90.0)
                                        .step_by(1.0)
                                        .show_value(false),
                                );
                                if resp.changed() {
                                    app.data.prefs.glass_opacity = (pct / 100.0).clamp(0.25, 0.90);
                                }
                                if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                                    app.save();
                                }
                            },
                        );
                        muted_note(ui, tokens, app.t("settings.glassOpacityHint"));
                        #[cfg(not(target_os = "android"))]
                        {
                            let win_pct = (app.data.prefs.glass_window_opacity.clamp(0.20, 1.0) * 100.0).round() as i32;
                            label_row(
                                ui,
                                tokens,
                                &app.t("settings.glassWindowOpacity").replace("{n}", &win_pct.to_string()),
                                |ui| {
                                    let mut pct = win_pct as f32;
                                    let resp = ui.add(
                                        egui::Slider::new(&mut pct, 20.0..=100.0)
                                            .step_by(1.0)
                                            .show_value(false),
                                    );
                                    if resp.changed() {
                                        app.data.prefs.glass_window_opacity =
                                            (pct / 100.0).clamp(0.20, 1.0);
                                    }
                                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                                        app.save();
                                    }
                                },
                            );
                            muted_note(ui, tokens, app.t("settings.glassWindowOpacityHint"));
                        }
                        ui.add_space(4.0);
                    }

                    // Interface scale (80-130% on Android, 80-150% on desktop).
                    {
                        let max_scale = crate::app::max_ui_scale();
                        let draft_id = egui::Id::unique("settings-ui-scale-draft");
                        let mut scale = ui
                            .ctx()
                            .data(|d| d.get_temp::<f64>(draft_id))
                            .unwrap_or(app.data.prefs.ui_scale)
                            .clamp(80.0, max_scale);
                        label_row(
                            ui,
                            tokens,
                            &app.t("settings.uiScale")
                                .replace("{n}", &format!("{}", scale.round() as i32)),
                            |ui| {
                                let response = ui.add(
                                    egui::Slider::new(&mut scale, 80.0..=max_scale)
                                        .step_by(5.0)
                                        .show_value(false),
                                );
                                if response.dragged() {
                                    ui.ctx().data_mut(|d| d.insert_temp(draft_id, scale));
                                } else if response.drag_stopped() || response.changed() {
                                    ui.ctx().data_mut(|d| d.remove::<f64>(draft_id));
                                    app.data.prefs.ui_scale = scale;
                                    app.save();
                                }
                            },
                        );
                    }

                    // Interface language (all production locales).
                    label_row(ui, tokens, &app.t("settings.interfaceLanguageTitle"), |ui| {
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
                    muted_note(ui, tokens, app.t("settings.localeFallbackHint"));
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
                    // Graphics renderer (GPU acceleration via wgpu DX12/Vulkan/Metal/GLES or Glow).
                    #[cfg(not(target_os = "android"))]
                    {
                        ui.add_space(6.0);
                        let gpu = crate::profiler::gpu_info();
                        label_row(ui, tokens, &app.t("settings.graphicsRenderer"), |ui| {
                            let current = app.store.graphics_renderer();
                            let auto_lbl = app.t("settings.graphicsRendererAuto");
                            let glow_lbl = app.t("settings.graphicsRendererGlow");
                            let label = match current.as_str() {
                                "glow" => glow_lbl.as_str(),
                                _ => auto_lbl.as_str(),
                            };
                            let mut chosen: Option<&str> = None;
                            egui::ComboBox::from_id_salt("settings-graphics-renderer")
                                .selected_text(label)
                                .show_ui(ui, |ui| {
                                    for (code, text) in [
                                        ("auto", auto_lbl.as_str()),
                                        ("glow", glow_lbl.as_str()),
                                    ] {
                                        if ui.selectable_label(current == code, text).clicked() {
                                            chosen = Some(code);
                                        }
                                    }
                                });
                            if let Some(code) = chosen {
                                if code != current {
                                    match app.store.set_graphics_renderer(code) {
                                        Ok(()) => app.set_status(app.t("settings.graphicsRendererSaved")),
                                        Err(e) => app.set_status(
                                            app.t("settings.graphicsRendererSaveFailed")
                                                .replace("{error}", &e),
                                        ),
                                    }
                                }
                            }
                        });
                        if !gpu.trim().is_empty() {
                            muted_note(
                                ui,
                                tokens,
                                app.t("settings.graphicsRendererActive").replace("{gpu}", &gpu),
                            );
                        }
                        muted_note(ui, tokens, app.t("settings.graphicsRendererHint"));
                    }
                    // Anti-aliasing & text smoothing (live on both Desktop and Android).
                    ui.add_space(6.0);
                    label_row(ui, tokens, &app.t("settings.uiAntialiasing"), |ui| {
                        let mut enabled = app.ui_state.ui_antialiasing_enabled();
                        if ui.checkbox(&mut enabled, "").changed() {
                            app.ui_state.ui_antialiasing = Some(enabled);
                            app.store.save_ui_state(&app.ui_state);
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.uiAntialiasingHint"));
                    label_row(ui, tokens, &app.t("settings.textSmoothing"), |ui| {
                        let current = app.ui_state.text_smoothing_mode();
                        let smooth_lbl = app.t("settings.textSmoothingSmooth");
                        let soft_lbl = app.t("settings.textSmoothingSoft");
                        let sharp_lbl = app.t("settings.textSmoothingSharp");
                        let label = match current {
                            "soft" => soft_lbl.as_str(),
                            "sharp" => sharp_lbl.as_str(),
                            _ => smooth_lbl.as_str(),
                        };
                        let mut chosen: Option<&str> = None;
                        egui::ComboBox::from_id_salt("settings-text-smoothing")
                            .selected_text(label)
                            .show_ui(ui, |ui| {
                                for (code, text) in [
                                    ("smooth", smooth_lbl.as_str()),
                                    ("soft", soft_lbl.as_str()),
                                    ("sharp", sharp_lbl.as_str()),
                                ] {
                                    if ui.selectable_label(current == code, text).clicked() {
                                        chosen = Some(code);
                                    }
                                }
                            });
                        if let Some(code) = chosen {
                            if code != current {
                                app.ui_state.text_smoothing = code.to_string();
                                app.store.save_ui_state(&app.ui_state);
                            }
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.textSmoothingHint"));
                    let preview_family = match app.data.prefs.reader_font_family.as_str() {
                        "dyslexia" => egui::FontFamily::Name("reader-dyslexia".into()),
                        "sans" => egui::FontFamily::Proportional,
                        "mono" => egui::FontFamily::Monospace,
                        "atkinson" => egui::FontFamily::Name("reader-atkinson".into()),
                        _ => egui::FontFamily::Name("reader-serif".into()),
                    };
                    egui::Frame::new()
                        .fill(if tokens.glass {
                            crate::app::glass_subpanel_fill(&tokens)
                        } else {
                            tokens.panel_strong
                        })
                        .stroke(crate::app::glass_card_stroke(&tokens))
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(app.t("settings.textSmoothingPreview"))
                                        .font(egui::FontId::new(17.0, preview_family))
                                        .color(tokens.ink),
                                )
                                .wrap(),
                            );
                        });
                },
            );

            // --- Learning language --------------------------------------------------
            section_card(ui, tokens, &app.t("settings.learningLanguageHeading"), false, |ui| {
                // Production parity: named dropdown of the 13 learning languages
                // (plus any extra imported profile codes) with the current
                // profile's flag, mirroring the production settings select.
                // Selecting a language creates its profile if needed.
                label_row(ui, tokens, &app.t("settings.learningLanguageTitle"), |ui| {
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
                            app.switch_learning_language(&code);
                            clear_all_drafts();
                        }
                    }
                });
                if app.data.prefs.learning_language == "other" {
                    let mut src_typed = String::new();
                    let mut tgt_typed = String::new();
                    let mut custom_lang_enter = false;
                    label_row(
                        ui,
                        tokens,
                        &tr(
                            app,
                            "settings.translationSourceLanguage",
                            "Translation source language",
                        ),
                        |ui| {
                            let mut draft = custom_src_lang_draft()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let buf = draft.get_or_insert_with(|| {
                                app.data.prefs.translation_source_language.clone()
                            });
                            let r = ui.add(
                                egui::TextEdit::singleline(buf)
                                    .id(egui::Id::unique("settings-custom-src-lang"))
                                    .desired_width(140.0)
                                    .hint_text(tr(
                                        app,
                                        "settings.translationSourceLanguagePlaceholder",
                                        "e.g. nl",
                                    )),
                            );
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                custom_lang_enter = true;
                            }
                            src_typed = buf.clone();
                        },
                    );
                    label_row(
                        ui,
                        tokens,
                        &tr(
                            app,
                            "settings.translationTargetLanguage",
                            "Translation target language",
                        ),
                        |ui| {
                            let mut draft = custom_tgt_lang_draft()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let buf = draft.get_or_insert_with(|| {
                                app.data.prefs.translation_target_language.clone()
                            });
                            let r = ui.add(
                                egui::TextEdit::singleline(buf)
                                    .id(egui::Id::unique("settings-custom-tgt-lang"))
                                    .desired_width(140.0)
                                    .hint_text(tr(
                                        app,
                                        "settings.translationTargetLanguagePlaceholder",
                                        "e.g. en",
                                    )),
                            );
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                custom_lang_enter = true;
                            }
                            tgt_typed = buf.clone();
                        },
                    );
                    if ui.button(app.t("editBook.save")).clicked() || custom_lang_enter {
                        let s = src_typed.trim().to_string();
                        let t = tgt_typed.trim().to_string();
                        if (!s.is_empty() && !is_valid_profile_code(&s.to_lowercase()))
                            || (!t.is_empty() && !is_valid_profile_code(&t.to_lowercase()))
                        {
                            app.set_status(tr(
                                app,
                                "settings.translationLanguageInvalid",
                                "Enter a valid ISO language code, for example nl or pt-BR.",
                            ));
                        } else {
                            app.data.prefs.translation_source_language = s;
                            app.data.prefs.translation_target_language = t;
                            app.save();
                            app.set_status(app.t("settings.translationLangPairSaved"));
                        }
                    }
                    muted_note(
                        ui,
                        tokens,
                        tr(
                            app,
                            "settings.translationLanguageHint",
                            "Enter a language code such as nl, pt-BR, or eo. The pair is shared by every translation engine in this profile.",
                        ),
                    );
                }
                ui.add_space(4.0);
                // Horizontal wrapper: a bare right-to-left with_layout in this
                // vertical (justified) card stretches to the remaining height and
                // vertically centers the row mid-card.
                ui.horizontal_wrapped(|ui| {
                    let mut draft = learning_lang_draft()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let buf =
                        draft.get_or_insert_with(|| app.data.prefs.learning_language.clone());
                    let field_w = ui.available_width().clamp(110.0, 160.0);
                    let r = ui.add(
                        egui::TextEdit::singleline(buf)
                            .id(egui::Id::unique("settings-profile-code"))
                            .desired_width(field_w),
                    );
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let typed = buf.clone();
                    drop(draft);
                    if ui.button(app.t("settings.addSwitchProfile")).clicked() || enter {
                        let code = typed.trim().to_lowercase();
                        if !is_valid_profile_code(&code) {
                            app.set_status(app.t("settings.profileCodeInvalid"));
                        } else {
                            app.switch_learning_language(&code);
                            clear_all_drafts();
                        }
                    }
                });
                ui.add_space(4.0);
                let codes: Vec<String> = app.data.profiles.keys().cloned().collect();
                if codes.is_empty() {
                    muted_note(ui, tokens, app.t("settings.noProfilesYet"));
                } else {
                    muted_note(
                        ui,
                        tokens,
                        app.t("settings.profilesList").replace("{list}", &codes.join(", ")),
                    );
                }
            });

            // --- Reader -------------------------------------------------------------
            maybe_scroll(ui, "reader");
            section_card(ui, tokens, &app.t("settings.groupReader"), false, |ui| {
                // Reader font family (all 5 bundled fonts).
                label_row(ui, tokens, &tr(app, "settings.font", "Reader font"), |ui| {
                    let current = app.data.prefs.reader_font_family.clone();
                    let font_label = |code: &str| match code {
                        "sans" => tr(app, "settings.fontSans", "Sans-serif (Segoe UI)"),
                        "mono" => tr(app, "settings.fontMono", "Monospace (mono)"),
                        "atkinson" => tr(app, "settings.fontAtkinson", "Atkinson Hyperlegible"),
                        "dyslexia" => tr(app, "settings.fontDyslexic", "OpenDyslexic (dyslexia-friendly)"),
                        "serif" => tr(app, "settings.fontSerif", "Serif (Georgia)"),
                        other => other.to_string(),
                    };
                    let mut chosen: Option<String> = None;
                    egui::ComboBox::from_id_salt("settings-reader-font-family")
                        .selected_text(font_label(&current))
                        .show_ui(ui, |ui| {
                            for code in ["serif", "sans", "mono", "atkinson", "dyslexia"] {
                                if ui.selectable_label(current == code, font_label(code)).clicked() {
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
                let font_size_label = app
                    .t("settings.fontSize")
                    .replace("{n}", &format!("{:.0}", app.data.prefs.reader_font_size));
                label_row(ui, tokens, &font_size_label, |ui| {
                    let size_label = format!("{:.0}px", app.data.prefs.reader_font_size);
                    let resp = ui.add(
                        egui::Slider::new(&mut app.data.prefs.reader_font_size, 12.0..=32.0)
                            .text(size_label),
                    );
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        app.save();
                    }
                });
                label_row(
                    ui,
                    tokens,
                    &app.t("settings.continuousScroll"),
                    |ui| {
                        let mut enabled = app.data.prefs.reader_continuous_scroll;
                        if ui.checkbox(&mut enabled, "").changed() {
                            app.data.prefs.reader_continuous_scroll = enabled;
                            app.save();
                        }
                    },
                );
                muted_note(ui, tokens, app.t("settings.continuousScrollHint"));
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
                // Reader line height (production `readerLineHeight`).
                label_row(ui, tokens, &app.t("settings.lineHeight"), |ui| {
                    let current = app.data.prefs.reader_line_height.clone();
                    let selected_label = match current.as_str() {
                        "compact" => app.t("settings.lineCompact"),
                        "loose" => app.t("settings.lineLoose"),
                        _ => app.t("settings.lineNormal"),
                    };
                    let mut chosen: Option<String> = None;
                    egui::ComboBox::from_id_salt("settings-reader-line-height")
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for (code, key) in [
                                ("compact", "settings.lineCompact"),
                                ("normal", "settings.lineNormal"),
                                ("loose", "settings.lineLoose"),
                            ] {
                                if ui.selectable_label(current == code, app.t(key)).clicked() {
                                    chosen = Some(code.to_string());
                                }
                            }
                        });
                    if let Some(code) = chosen {
                        if code != app.data.prefs.reader_line_height {
                            app.data.prefs.reader_line_height = code;
                            app.save();
                        }
                    }
                });
                // Word underline style, vertical offset, and live visual preview.
                label_row(ui, tokens, &app.t("settings.underlineStyle"), |ui| {
                    let current = crate::model::normalize_reader_underline_style(
                        &app.data.prefs.reader_underline_style,
                    );
                    let opts = [
                        (
                            "boat",
                            tr(app, "settings.underlineStyleBoat", "Boat / cradle (classic)"),
                        ),
                        ("pill", app.t("settings.underlineStylePill")),
                        ("thin", app.t("settings.underlineStyleThin")),
                        ("thick", app.t("settings.underlineStyleThick")),
                        ("dashed", app.t("settings.underlineStyleDashed")),
                        ("wavy", app.t("settings.underlineStyleWavy")),
                        ("highlight", app.t("settings.underlineStyleHighlight")),
                    ];
                    let selected_lbl = opts
                        .iter()
                        .find(|(code, _)| *code == current)
                        .map(|(_, lbl)| lbl.as_str())
                        .unwrap_or(opts[0].1.as_str());
                    let mut next: Option<&'static str> = None;
                    egui::ComboBox::from_id_salt("settings-underline-style")
                        .selected_text(selected_lbl)
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for (val, label) in &opts {
                                if ui.selectable_label(current == *val, label).clicked() {
                                    next = Some(*val);
                                }
                            }
                        });
                    if let Some(val) = next {
                        if val != app.data.prefs.reader_underline_style {
                            app.data.prefs.reader_underline_style = val.to_string();
                            app.save();
                        }
                    }
                });
                muted_note(ui, tokens, app.t("settings.underlineStyleHint"));
                {
                    let cur_offset = crate::model::clamp_reader_underline_offset(
                        app.data.prefs.reader_underline_offset,
                    );
                    let off_txt = if cur_offset.abs() < 0.05 {
                        "0 px".to_string()
                    } else {
                        format!("{cur_offset:+.1} px")
                    };
                    let off_lbl = tr(
                        app,
                        "settings.underlineOffset",
                        "Underline vertical offset ({n})",
                    )
                    .replace("{n}", &off_txt);
                    label_row(ui, tokens, &off_lbl, |ui| {
                        let mut val = cur_offset;
                        let resp = ui.add(
                            egui::Slider::new(&mut val, -2.0..=8.0)
                                .step_by(0.5)
                                .show_value(false),
                        );
                        if resp.changed() {
                            app.data.prefs.reader_underline_offset =
                                crate::model::clamp_reader_underline_offset(val);
                        }
                        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                            app.save();
                        }
                        if ui
                            .add_enabled(val.abs() >= 0.05, egui::Button::new("0 px"))
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            app.data.prefs.reader_underline_offset = 0.0;
                            app.save();
                        }
                    });
                    muted_note(
                        ui,
                        tokens,
                        tr(
                            app,
                            "settings.underlineOffsetHint",
                            "Shifts underlines up (negative) or down below descenders (positive).",
                        ),
                    );
                }
                // Live visual preview of the selected underline style & offset with current status colors.
                {
                    let style = crate::model::normalize_reader_underline_style(
                        &app.data.prefs.reader_underline_style,
                    );
                    let offset = crate::model::clamp_reader_underline_offset(
                        app.data.prefs.reader_underline_offset,
                    );
                    let preview_size = 16.0_f32;
                    let preview_family = match app.data.prefs.reader_font_family.as_str() {
                        "dyslexia" => egui::FontFamily::Name("reader-dyslexia".into()),
                        "sans" => egui::FontFamily::Proportional,
                        "mono" => egui::FontFamily::Monospace,
                        "atkinson" => egui::FontFamily::Name("reader-atkinson".into()),
                        _ => egui::FontFamily::Name("reader-serif".into()),
                    };
                    let c_new = crate::app::parse_hex_color(
                        &app.data.prefs.color_new,
                        egui::Color32::from_rgb(0xff, 0x6b, 0x6b),
                    );
                    let c_learning_default = crate::app::parse_hex_color(
                        &app.data.prefs.color_learning,
                        egui::Color32::from_rgb(0xff, 0xb8, 0x4d),
                    );
                    let c_learning = if app.data.prefs.dynamic_learning_colors {
                        let palette = crate::model::normalize_learning_colors(
                            &app.data.prefs.learning_colors,
                        );
                        palette
                            .first()
                            .map(|hex| crate::app::parse_hex_color(hex, c_learning_default))
                            .unwrap_or(c_learning_default)
                    } else {
                        c_learning_default
                    };
                    let c_known = crate::app::parse_hex_color(
                        &app.data.prefs.color_known,
                        egui::Color32::from_rgb(0x8c, 0xe9, 0x9a),
                    );
                    let samples = [
                        (app.t("vocab.statusNew"), c_new),
                        (app.t("vocab.statusLearning"), c_learning),
                        (app.t("vocab.statusKnown"), c_known),
                    ];
                    egui::Frame::new()
                        .fill(crate::app::glass_input_fill(&tokens))
                        .stroke(crate::app::glass_card_stroke(&tokens))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 18.0;
                                for (word, col) in samples {
                                    let font_id =
                                        egui::FontId::new(preview_size, preview_family.clone());
                                    let galley = ui.fonts_mut(|f| {
                                        f.layout_no_wrap(word, font_id, tokens.ink)
                                    });
                                    let gsize = galley.size();
                                    let alloc_h = gsize.y.max(preview_size * 1.45) + 12.0;
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(gsize.x + 6.0, alloc_h),
                                        egui::Sense::hover(),
                                    );
                                    let galley_pos = egui::pos2(rect.min.x + 3.0, rect.min.y + 1.0);
                                    let (bl_rel, ascent) = galley
                                        .rows
                                        .first()
                                        .and_then(|r| {
                                            r.row.glyphs.first().map(|g| {
                                                (r.pos.y + g.pos.y, g.font_ascent)
                                            })
                                        })
                                        .unwrap_or((preview_size * 0.95, preview_size * 0.8));
                                    let x0 = galley_pos.x;
                                    let x1 = galley_pos.x + gsize.x;
                                    let baseline_y = galley_pos.y + bl_rel;
                                    let row_top = rect.min.y;
                                    let row_bottom = rect.max.y;
                                    let painter = ui.painter();
                                    crate::views::reader::paint_underline_decoration(
                                        painter,
                                        style,
                                        x0,
                                        x1,
                                        baseline_y,
                                        ascent,
                                        row_top,
                                        row_bottom,
                                        preview_size,
                                        offset,
                                        col,
                                        true,
                                    );
                                    painter.add(egui::epaint::TextShape::new(
                                        galley_pos,
                                        galley,
                                        tokens.ink,
                                    ));
                                    crate::views::reader::paint_underline_decoration(
                                        painter,
                                        style,
                                        x0,
                                        x1,
                                        baseline_y,
                                        ascent,
                                        row_top,
                                        row_bottom,
                                        preview_size,
                                        offset,
                                        col,
                                        false,
                                    );
                                }
                            });
                        });
                    ui.add_space(6.0);
                }
                // Reader text alignment (production `readerTextAlign`).
                label_row(ui, tokens, &app.t("settings.textAlign"), |ui| {
                    let current = app.data.prefs.reader_text_align.clone();
                    let selected_label = match current.as_str() {
                        "justify" => app.t("settings.alignJustify"),
                        _ => app.t("settings.alignLeft"),
                    };
                    let mut chosen: Option<String> = None;
                    egui::ComboBox::from_id_salt("settings-reader-text-align")
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for (code, key) in [
                                ("left", "settings.alignLeft"),
                                ("justify", "settings.alignJustify"),
                            ] {
                                if ui.selectable_label(current == code, app.t(key)).clicked() {
                                    chosen = Some(code.to_string());
                                }
                            }
                        });
                    if let Some(code) = chosen {
                        if code != app.data.prefs.reader_text_align {
                            app.data.prefs.reader_text_align = code;
                            app.save();
                        }
                    }
                });
                // Reader content max width (production `readerMaxWidth`).
                label_row(ui, tokens, &app.t("settings.maxWidth"), |ui| {
                    let current = app.data.prefs.reader_max_width.clone();
                    let selected_label = match current.as_str() {
                        "narrow" => app.t("settings.widthNarrow"),
                        "medium" => app.t("settings.widthMedium"),
                        "full" => app.t("settings.widthFull"),
                        _ => app.t("settings.widthWide"),
                    };
                    let mut chosen: Option<String> = None;
                    egui::ComboBox::from_id_salt("settings-reader-max-width")
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for (code, key) in [
                                ("narrow", "settings.widthNarrow"),
                                ("medium", "settings.widthMedium"),
                                ("wide", "settings.widthWide"),
                                ("full", "settings.widthFull"),
                            ] {
                                if ui.selectable_label(current == code, app.t(key)).clicked() {
                                    chosen = Some(code.to_string());
                                }
                            }
                        });
                    if let Some(code) = chosen {
                        if code != app.data.prefs.reader_max_width {
                            app.data.prefs.reader_max_width = code;
                            app.save();
                        }
                    }
                });
                // Words per page (production `wordsPerPage`; the
                // 999999 option is "All"). Stored now; word
                // pagination rendering is a separate reader feature.
                label_row(ui, tokens, &app.t("settings.wordsPerPage"), |ui| {
                    let current = app.data.prefs.words_per_page;
                    let selected_label = if current >= 999999 {
                        app.t("settings.wordsAll")
                    } else {
                        current.to_string()
                    };
                    let mut chosen: Option<i64> = None;
                    egui::ComboBox::from_id_salt("settings-words-per-page")
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for value in [500i64, 1000, 2000, 5000, 999999] {
                                let label = if value >= 999999 {
                                    app.t("settings.wordsAll")
                                } else {
                                    value.to_string()
                                };
                                if ui.selectable_label(current == value, label).clicked() {
                                    chosen = Some(value);
                                }
                            }
                        });
                    if let Some(value) = chosen {
                        if value != app.data.prefs.words_per_page {
                            app.data.prefs.words_per_page = value;
                            app.save();
                        }
                    }
                });
                // Reader focus mode (hides sidebar/topbar on desktop & Android tablets).
                label_row(ui, tokens, &app.t("settings.readerFocusMode"), |ui| {
                    let mut enabled = app.data.prefs.reader_focus_mode;
                    if ui.checkbox(&mut enabled, "").changed() {
                        app.data.prefs.reader_focus_mode = enabled;
                        app.save();
                    }
                });
                muted_note(ui, tokens, app.t("settings.readerFocusModeHint"));
                // Word panel visibility (desktop side panel only; Android uses bottom sheet).
                #[cfg(not(target_os = "android"))]
                {
                    label_row(
                        ui,
                        tokens,
                        &app.t("settings.readerWordPanelVisible"),
                        |ui| {
                            let mut visible = app.data.prefs.reader_word_panel_visible;
                            if ui.checkbox(&mut visible, "").changed() {
                                app.data.prefs.reader_word_panel_visible = visible;
                                app.reader.show_word_panel = visible;
                                app.save();
                            }
                        },
                    );
                    muted_note(ui, tokens, app.t("settings.readerWordPanelVisibleHint"));
                }
                // Larger touch targets (desktop only; Android always uses touch sizing).
                #[cfg(not(target_os = "android"))]
                {
                    label_row(ui, tokens, &app.t("settings.touchControls"), |ui| {
                        let mut enabled = app.data.prefs.touch_controls;
                        if ui.checkbox(&mut enabled, "").changed() {
                            app.data.prefs.touch_controls = enabled;
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.touchControlsHint"));
                }
                // Smooth KDE-style UI transitions (persisted in native-ui-state.json).
                label_row(ui, tokens, &app.t("settings.smoothAnimations"), |ui| {
                    let mut enabled = app.ui_state.animations_enabled();
                    if ui.checkbox(&mut enabled, "").changed() {
                        app.ui_state.smooth_animations = Some(enabled);
                        crate::anim::set_enabled(enabled);
                        app.store.save_ui_state(&app.ui_state);
                    }
                });
                muted_note(ui, tokens, app.t("settings.smoothAnimationsHint"));
                // Panel widths (desktop sidebars only).
                #[cfg(not(target_os = "android"))]
                {
                    label_row(ui, tokens, &app.t("reader.resizeWordPanel"), |ui| {
                        let width_label = format!("{}px", app.data.prefs.reader_sidebar_width);
                        let resp = ui.add(
                            egui::Slider::new(&mut app.data.prefs.reader_sidebar_width, 340..=720)
                                .text(width_label),
                        );
                        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                            app.save();
                        }
                    });
                    label_row(ui, tokens, &app.t("library.resizeImportPanel"), |ui| {
                        let width_label = format!("{}px", app.data.prefs.library_sidebar_width);
                        let resp = ui.add(
                            egui::Slider::new(&mut app.data.prefs.library_sidebar_width, 280..=600)
                                .text(width_label),
                        );
                        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                            app.save();
                        }
                    });
                }

                // Flashcard chart selector (production `reviewGraphType`).
                label_row(
                    ui,
                    tokens,
                    &tr(app, "settings.reviewGraphType", "Flashcard chart"),
                    |ui| {
                        let current = app.data.prefs.review_graph_type.clone();
                        let chart_label = |code: &str| match code {
                            "dueForecast" => tr(app, "settings.reviewGraphDue", "Due forecast (21 days)"),
                            "intervals" => tr(app, "settings.reviewGraphIntervals", "Intervals"),
                            "easeDistribution" => tr(app, "settings.reviewGraphEase", "Ease (EF)"),
                            "repetitions" => tr(app, "settings.reviewGraphReps", "Repetitions"),
                            _ => tr(app, "settings.reviewGraphHeatmap", "Heatmap"),
                        };
                        let mut chosen: Option<String> = None;
                        egui::ComboBox::from_id_salt("settings-review-graph-type")
                            .selected_text(chart_label(&current))
                            .show_ui(ui, |ui| {
                                for code in [
                                    "heatmap",
                                    "dueForecast",
                                    "intervals",
                                    "easeDistribution",
                                    "repetitions",
                                ] {
                                    if ui
                                        .selectable_label(current == code, chart_label(code))
                                        .clicked()
                                    {
                                        chosen = Some(code.to_string());
                                    }
                                }
                            });
                        if let Some(code) = chosen {
                            if code != app.data.prefs.review_graph_type {
                                app.data.prefs.review_graph_type = code;
                                app.save();
                            }
                        }
                    },
                );

                // Selected-word panel items (production
                // `selectedWordPanelItems`): collapsible list with
                // per-item visibility checkboxes + Up/Down reorder buttons.
                ui.add_space(6.0);
                egui::CollapsingHeader::new(
                    egui::RichText::new(app.t("settings.wordPanelItemsHeading"))
                        .strong()
                        .color(tokens.ink),
                )
                .default_open(false)
                .show(ui, |ui| {
                    muted_note(ui, tokens, app.t("settings.wordPanelItemsHint"));
                    let mut items = crate::model::normalize_word_panel_items(
                        &app.data.prefs.selected_word_panel_items,
                    );
                    let mut changed = false;
                    for index in 0..items.len() {
                        let id = items[index].id.clone();
                        let label = app.t(&format!("settings.wordPanelItems.{id}"));
                        ui.horizontal_wrapped(|ui| {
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
                });
            });

            // --- Learning -----------------------------------------------------------
            maybe_scroll(ui, "learning");
            section_card(
                ui,
                tokens,
                &app.t("settings.groupLearningDisplay"),
                false,
                |ui| {
                    label_row(ui, tokens, &app.t("settings.srsAlgorithm"), |ui| {
                        let current = app.data.prefs.srs_algorithm.clone();
                        let sm2_lbl = app.t("settings.srsAlgorithmSm2");
                        let fsrs_lbl = app.t("settings.srsAlgorithmFsrs");
                        let mut chosen: Option<String> = None;
                        egui::ComboBox::from_id_salt("settings-srs")
                            .selected_text(match current.as_str() {
                                "fsrs" => fsrs_lbl.as_str(),
                                _ => sm2_lbl.as_str(),
                            })
                            .show_ui(ui, |ui| {
                                for (code, label) in
                                    [("sm2", sm2_lbl.as_str()), ("fsrs", fsrs_lbl.as_str())]
                                {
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
                    muted_note(ui, tokens, app.t("settings.srsAlgorithmHint"));

                    label_row(ui, tokens, &app.t("settings.autoAddLearningOnly"), |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.auto_add_learning_only, "");
                        if r.changed() {
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.autoAddLearningOnlyHint"));
                    label_row(
                        ui,
                        tokens,
                        &app.t("settings.hideKnownIgnored"),
                        |ui| {
                            let r = ui.checkbox(&mut app.data.prefs.hide_known_ignored, "");
                            if r.changed() {
                                app.save();
                            }
                        },
                    );
                    muted_note(ui, tokens, app.t("settings.hideKnownIgnoredHint"));
                    label_row(ui, tokens, &app.t("settings.highlightNewTokens"), |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.highlight_new, "");
                        if r.changed() {
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.highlightNewTokensHint"));
                    label_row(ui, tokens, &app.t("settings.highlight"), |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.highlight_tokens, "");
                        if r.changed() {
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.highlightHint"));
                    // PDF OCR word box outline thickness (discussion #59 pt 1).
                    label_row(ui, tokens, &app.t("settings.pdfWordOutline"), |ui| {
                        let current = app.data.prefs.pdf_highlight_thickness.as_str();
                        let thin_lbl = app.t("settings.pdfWordOutlineThin");
                        let med_lbl = app.t("settings.pdfWordOutlineMedium");
                        let thick_lbl = app.t("settings.pdfWordOutlineThick");
                        let selected = match current {
                            "thin" => thin_lbl.as_str(),
                            "thick" => thick_lbl.as_str(),
                            _ => med_lbl.as_str(),
                        };
                        let mut next: Option<&'static str> = None;
                        egui::ComboBox::from_id_salt("settings-pdf-highlight-thickness")
                            .selected_text(selected)
                            .width(160.0)
                            .show_ui(ui, |ui| {
                                for (val, label) in [
                                    ("thin", thin_lbl.as_str()),
                                    ("medium", med_lbl.as_str()),
                                    ("thick", thick_lbl.as_str()),
                                ] {
                                    if ui.selectable_label(current == val, label).clicked() {
                                        next = Some(val);
                                    }
                                }
                            });
                        if let Some(val) = next {
                            if val != app.data.prefs.pdf_highlight_thickness {
                                app.data.prefs.pdf_highlight_thickness = val.to_string();
                                app.save();
                            }
                        }
                    });
                    // Status token colors (production `colorNew` etc.).
                    label_row(ui, tokens, &app.t("settings.statusColors"), |ui| {
                        let mut edits: [(egui::Color32, &'static str, &'static str); 4] = [
                            (
                                crate::app::parse_hex_color(
                                    &app.data.prefs.color_new,
                                    egui::Color32::from_rgb(0xff, 0x6b, 0x6b),
                                ),
                                "vocab.statusNew",
                                "new",
                            ),
                            (
                                crate::app::parse_hex_color(
                                    &app.data.prefs.color_learning,
                                    egui::Color32::from_rgb(0xff, 0xb8, 0x4d),
                                ),
                                "vocab.statusLearning",
                                "learning",
                            ),
                            (
                                crate::app::parse_hex_color(
                                    &app.data.prefs.color_known,
                                    egui::Color32::from_rgb(0x8c, 0xe9, 0x9a),
                                ),
                                "vocab.statusKnown",
                                "known",
                            ),
                            (
                                crate::app::parse_hex_color(
                                    &app.data.prefs.color_ignored,
                                    egui::Color32::from_rgb(0xce, 0xd4, 0xda),
                                ),
                                "vocab.statusIgnored",
                                "ignored",
                            ),
                        ];
                        ui.horizontal_wrapped(|ui| {
                            for (color, key, field) in edits.iter_mut() {
                                let mut rgb = [color.r(), color.g(), color.b()];
                                if egui::color_picker::color_edit_button_srgb(ui, &mut rgb)
                                    .on_hover_text(app.t(key))
                                    .changed()
                                {
                                    *color = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                                    match *field {
                                        "new" => {
                                            app.data.prefs.color_new =
                                                crate::app::color_to_hex(*color)
                                        }
                                        "learning" => {
                                            app.data.prefs.color_learning =
                                                crate::app::color_to_hex(*color)
                                        }
                                        "known" => {
                                            app.data.prefs.color_known =
                                                crate::app::color_to_hex(*color)
                                        }
                                        _ => {
                                            app.data.prefs.color_ignored =
                                                crate::app::color_to_hex(*color)
                                        }
                                    }
                                    app.save();
                                }
                            }
                        });
                    });
                    // Dynamic learning colors by SRS level (production
                    // `dynamicLearningColors` + `learningColors`).
                    label_row(ui, tokens, &app.t("settings.dynamicLearningColors"), |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.dynamic_learning_colors, "");
                        if r.changed() {
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.dynamicLearningColorsHint"));
                    if app.data.prefs.dynamic_learning_colors {
                        let palette = crate::model::normalize_learning_colors(
                            &app.data.prefs.learning_colors,
                        );
                        label_row(ui, tokens, &app.t("settings.learningColorPalette"), |ui| {
                            let mut colors: Vec<egui::Color32> = palette
                                .iter()
                                .enumerate()
                                .map(|(i, hex)| {
                                    crate::app::parse_hex_color(
                                        hex,
                                        crate::app::parse_hex_color(
                                            crate::model::DEFAULT_LEARNING_COLORS[i],
                                            egui::Color32::from_rgb(0xff, 0xb8, 0x4d),
                                        ),
                                    )
                                })
                                .collect();
                            ui.horizontal_wrapped(|ui| {
                                for i in 0..colors.len() {
                                    let level_label = app
                                        .t("settings.learningColorLevel")
                                        .replace("{n}", &(i + 1).to_string());
                                    let current = colors[i];
                                    let mut rgb = [current.r(), current.g(), current.b()];
                                    if egui::color_picker::color_edit_button_srgb(ui, &mut rgb)
                                        .on_hover_text(level_label)
                                        .changed()
                                    {
                                        colors[i] = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                                        app.data.prefs.learning_colors =
                                            crate::model::normalize_learning_colors(
                                                &colors
                                                    .iter()
                                                    .map(|c| crate::app::color_to_hex(*c))
                                                    .collect::<Vec<_>>(),
                                            );
                                        app.save();
                                    }
                                }
                            });
                        });
                    }
                    label_row(ui, tokens, &app.t("settings.autoLearn"), |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.auto_learn_on_click, "");
                        if r.changed() {
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.autoLearnHint"));
                    label_row(ui, tokens, &app.t("settings.wordAlgorithm"), |ui| {
                        let current = app.data.prefs.word_detection_algorithm.clone();
                        let modern_lbl = app.t("settings.wordAlgorithmModern");
                        let classic_lbl = app.t("settings.wordAlgorithmClassic");
                        let mut chosen: Option<String> = None;
                        egui::ComboBox::from_id_salt("settings-word-detection")
                            .selected_text(match current.as_str() {
                                "classic" => classic_lbl.as_str(),
                                "modern" => modern_lbl.as_str(),
                                other => other,
                            })
                            .show_ui(ui, |ui| {
                                for (code, label) in [
                                    ("modern", modern_lbl.as_str()),
                                    ("classic", classic_lbl.as_str()),
                                ] {
                                    if ui.selectable_label(current == code, label).clicked() {
                                        chosen = Some(code.to_string());
                                    }
                                }
                            });
                        if let Some(code) = chosen {
                            if code != app.data.prefs.word_detection_algorithm {
                                app.data.prefs.word_detection_algorithm = code.clone();
                                crate::views::reader::remap_reader_bookmarks_for_algorithm(
                                    &mut app.data,
                                    &code,
                                );
                                app.save();
                            }
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.wordAlgorithmHint"));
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
                                // "new" motif only when the 5% step actually changes.
                                let stepped = (volume * 20.0).round() / 20.0;
                                let changed_step =
                                    (stepped - app.data.prefs.status_sound_volume).abs() > 0.001;
                                app.data.prefs.status_sound_volume = stepped;
                                crate::tts::set_status_sound_volume(stepped);
                                if changed_step && enabled && stepped > 0.0 {
                                    crate::tts::play_status_sound(VocabStatus::Known);
                                }
                            }
                            if response.drag_stopped() || (response.changed() && !response.dragged())
                            {
                                app.save();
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
                    // TTS speech rate (production `ttsRate`).
                    label_row(ui, tokens, &app.t("settings.ttsRate"), |ui| {
                        let current = app.data.prefs.tts_rate.clone();
                        let slow_lbl = app.t("settings.rateSlow");
                        let normal_lbl = app.t("settings.rateNormal");
                        let fast_lbl = app.t("settings.rateFast");
                        let mut chosen: Option<String> = None;
                        egui::ComboBox::from_id_salt("settings-tts-rate")
                            .selected_text(match current.as_str() {
                                "slow" => slow_lbl.as_str(),
                                "fast" => fast_lbl.as_str(),
                                _ => normal_lbl.as_str(),
                            })
                            .show_ui(ui, |ui| {
                                for (code, label) in [
                                    ("slow", slow_lbl.as_str()),
                                    ("normal", normal_lbl.as_str()),
                                    ("fast", fast_lbl.as_str()),
                                ] {
                                    if ui.selectable_label(current == code, label).clicked() {
                                        chosen = Some(code.to_string());
                                    }
                                }
                            });
                        if let Some(code) = chosen {
                            if code != app.data.prefs.tts_rate {
                                app.data.prefs.tts_rate = code;
                                app.save();
                            }
                        }
                    });
                    // Modern 4-tier TTS Engine selector (desktop; Android uses system TTS).
                    #[cfg(not(target_os = "android"))]
                    {
                        label_row(ui, tokens, &app.t("settings.ttsEngine"), |ui| {
                            let current = app.data.prefs.tts_engine.clone();
                            let edge_lbl = app.t("settings.ttsEngineEdge");
                            let sys_lbl = app.t("settings.ttsEngineSystem");
                            let piper_lbl = app.t("settings.ttsEnginePiper");
                            let oai_lbl = app.t("settings.ttsEngineOpenAiCompat");
                            let label = match current.as_str() {
                                "system" => sys_lbl.as_str(),
                                "piper" => piper_lbl.as_str(),
                                "openai_compat" => oai_lbl.as_str(),
                                _ => edge_lbl.as_str(),
                            };
                            let mut chosen: Option<&str> = None;
                            egui::ComboBox::from_id_salt("settings-tts-engine")
                                .selected_text(label)
                                .show_ui(ui, |ui| {
                                    for (code, text) in [
                                        ("edge", edge_lbl.as_str()),
                                        ("system", sys_lbl.as_str()),
                                        ("piper", piper_lbl.as_str()),
                                        ("openai_compat", oai_lbl.as_str()),
                                    ] {
                                        if ui.selectable_label(current == code, text).clicked() {
                                            chosen = Some(code);
                                        }
                                    }
                                });
                            if let Some(code) = chosen {
                                app.data.prefs.tts_engine = code.to_string();
                                app.data.prefs.use_edge_tts = code == "edge";
                                app.save();
                            }
                        });
                        let active_eng = app.data.prefs.tts_engine.clone();
                        if active_eng == "edge" || active_eng.is_empty() {
                            let active_lang = app.current_lang();
                            let prefix = active_lang
                                .split(['-', '_'])
                                .next()
                                .unwrap_or("en")
                                .to_ascii_lowercase();
                            let default_voice = crate::tts::voice_for(&prefix);
                            let edge_voice_lbl = app
                                .t("settings.ttsEdgeVoice")
                                .replace("{lang}", &prefix);
                            label_row(ui, tokens, &edge_voice_lbl, |ui| {
                                let mut g = edge_voice_draft()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                if g.as_ref().is_none_or(|(p, _)| p != &prefix) {
                                    *g = Some((
                                        prefix.clone(),
                                        app.data
                                            .prefs
                                            .tts_voice_overrides
                                            .get(&prefix)
                                            .cloned()
                                            .unwrap_or_default(),
                                    ));
                                }
                                let buf = &mut g.as_mut().unwrap().1;
                                let w = ui.available_width().min(240.0).max(120.0);
                                let r = ui.add(
                                    egui::TextEdit::singleline(buf)
                                        .id(egui::Id::unique(("settings-edge-voice", &prefix)))
                                        .hint_text(default_voice)
                                        .desired_width(w),
                                );
                                let commit = r.lost_focus();
                                let val = buf.trim().to_string();
                                drop(g);
                                if commit {
                                    let prev = app
                                        .data
                                        .prefs
                                        .tts_voice_overrides
                                        .get(&prefix)
                                        .cloned()
                                        .unwrap_or_default();
                                    if val != prev {
                                        if val.is_empty() {
                                            app.data.prefs.tts_voice_overrides.remove(&prefix);
                                        } else {
                                            app.data
                                                .prefs
                                                .tts_voice_overrides
                                                .insert(prefix.clone(), val);
                                        }
                                        app.save();
                                    }
                                }
                            });
                        } else if active_eng == "piper" {
                            label_row(ui, tokens, &app.t("settings.ttsPiperBinary"), |ui| {
                                let w = ui.available_width().min(240.0).max(120.0);
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut app.data.prefs.tts_piper_path)
                                        .id(egui::Id::unique("settings-tts-piper-path"))
                                        .hint_text("piper.exe")
                                        .desired_width(w),
                                );
                                if r.lost_focus() {
                                    app.save();
                                }
                            });
                            label_row(ui, tokens, &app.t("settings.ttsPiperModel"), |ui| {
                                let w = ui.available_width().min(240.0).max(120.0);
                                let r = ui.add(
                                    egui::TextEdit::singleline(
                                        &mut app.data.prefs.tts_piper_model_path,
                                    )
                                    .id(egui::Id::unique("settings-tts-piper-model"))
                                    .hint_text("en_US-lessac-medium.onnx")
                                    .desired_width(w),
                                );
                                if r.lost_focus() {
                                    app.save();
                                }
                            });
                        } else if active_eng == "openai_compat" {
                            label_row(ui, tokens, &app.t("settings.ttsEndpoint"), |ui| {
                                let w = ui.available_width().min(240.0).max(120.0);
                                let r = ui.add(
                                    egui::TextEdit::singleline(
                                        &mut app.data.prefs.tts_custom_endpoint,
                                    )
                                    .id(egui::Id::unique("settings-tts-oai-endpoint"))
                                    .hint_text("http://127.0.0.1:8880")
                                    .desired_width(w),
                                );
                                if r.lost_focus() {
                                    app.save();
                                }
                            });
                            label_row(ui, tokens, &app.t("settings.ttsModelVoice"), |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let avail = ui.available_width();
                                    let rm = ui.add(
                                        egui::TextEdit::singleline(
                                            &mut app.data.prefs.tts_custom_model,
                                        )
                                        .id(egui::Id::unique("settings-tts-oai-model"))
                                        .hint_text("kokoro")
                                        .desired_width(avail.min(110.0).max(80.0)),
                                    );
                                    if rm.lost_focus() {
                                        app.save();
                                    }
                                    let rv = ui.add(
                                        egui::TextEdit::singleline(
                                            &mut app.data.prefs.tts_custom_voice,
                                        )
                                        .id(egui::Id::unique("settings-tts-oai-voice"))
                                        .hint_text("af_heart")
                                        .desired_width(avail.min(120.0).max(80.0)),
                                    );
                                    if rv.lost_focus() {
                                        app.save();
                                    }
                                });
                            });
                            label_row(ui, tokens, &app.t("settings.ttsApiKeyOptional"), |ui| {
                                let w = ui.available_width().min(240.0).max(120.0);
                                let r = ui.add(
                                    egui::TextEdit::singleline(
                                        &mut app.data.prefs.tts_custom_api_key,
                                    )
                                    .id(egui::Id::unique("settings-tts-oai-apikey"))
                                    .password(true)
                                    .desired_width(w),
                                );
                                if r.lost_focus() {
                                    app.save();
                                }
                            });
                        }
                        if ui.small_button(app.t("settings.ttsTestVoice")).clicked() {
                            let cfg = crate::tts::TtsConfig::from_prefs(&app.data.prefs);
                            let sample_lang = app.current_lang();
                            let sample = match sample_lang.split(['-', '_']).next().unwrap_or("en") {
                                "de" => "Guten Tag! Diese Stimme funktioniert wunderbar.",
                                "pl" => "Dzień dobry! Ten głos działa znakomicie.",
                                "fr" => "Bonjour ! Cette voix fonctionne très bien.",
                                "es" => "¡Hola! Esta voz funciona muy bien.",
                                "it" => "Buongiorno! Questa voce funziona molto bene.",
                                _ => "Hello! This voice is ready for Word Hunter.",
                            };
                            crate::tts::speak_word_with_config(
                                sample.to_string(),
                                sample_lang,
                                cfg,
                            );
                        }
                    }
                    // Android platform TTS voice selector (cached per active learning language).
                    #[cfg(target_os = "android")]
                    {
                        let active_lang =
                            crate::model::effective_learning_language(&app.data.prefs);
                        let lang_key = active_lang.trim().to_ascii_lowercase();
                        let override_key = format!("android:{lang_key}");
                        let mut voices: Vec<(String, String, bool)> = {
                            let mut cache = android_tts_voices_cache()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let needs_fetch = cache
                                .as_ref()
                                .is_none_or(|(cached_lang, _)| cached_lang != &lang_key);
                            if needs_fetch {
                                let fetched =
                                    crate::android_jni::list_tts_voices_android(&active_lang);
                                *cache = Some((lang_key.clone(), fetched));
                            }
                            cache
                                .as_ref()
                                .map(|(_, list)| list.clone())
                                .unwrap_or_default()
                        };
                        let current_voice = app
                            .data
                            .prefs
                            .tts_voice_overrides
                            .get(&override_key)
                            .cloned()
                            .unwrap_or_default();
                        let default_lbl = tr(app, "settings.ttsVoiceDefault", "System default");
                        let format_voice = |name: &str, locale: &str, is_net: bool| -> String {
                            if is_net {
                                if locale.is_empty() {
                                    format!("{name} (network)")
                                } else {
                                    format!("{name} ({locale}, network)")
                                }
                            } else if locale.is_empty() {
                                name.to_string()
                            } else {
                                format!("{name} ({locale})")
                            }
                        };
                        let selected_lbl = if current_voice.is_empty() {
                            default_lbl.clone()
                        } else if let Some((name, locale, is_net)) =
                            voices.iter().find(|(n, _, _)| n == &current_voice)
                        {
                            format_voice(name, locale, *is_net)
                        } else {
                            current_voice.clone()
                        };
                        let voice_row_lbl = tr(app, "settings.ttsAndroidVoice", "Voice ({lang})")
                            .replace("{lang}", &lang_key);
                        let mut chosen_voice: Option<String> = None;
                        let mut do_refresh = false;
                        label_row(ui, tokens, &voice_row_lbl, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                egui::ComboBox::from_id_salt((
                                    "settings-android-tts-voice",
                                    lang_key.as_str(),
                                ))
                                .selected_text(selected_lbl)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(current_voice.is_empty(), &default_lbl)
                                        .clicked()
                                    {
                                        chosen_voice = Some(String::new());
                                    }
                                    for (name, locale, is_net) in &voices {
                                        let label = format_voice(name, locale, *is_net);
                                        if ui
                                            .selectable_label(&current_voice == name, label)
                                            .clicked()
                                        {
                                            chosen_voice = Some(name.clone());
                                        }
                                    }
                                });
                                if ui
                                    .small_button(tr(app, "settings.ttsRefreshVoices", "Refresh"))
                                    .clicked()
                                {
                                    do_refresh = true;
                                }
                            });
                        });
                        if do_refresh {
                            let fetched =
                                crate::android_jni::list_tts_voices_android(&active_lang);
                            voices = fetched.clone();
                            *android_tts_voices_cache()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) =
                                Some((lang_key.clone(), fetched));
                        }
                        if let Some(next_voice) = chosen_voice {
                            if next_voice != current_voice {
                                if next_voice.is_empty() {
                                    app.data.prefs.tts_voice_overrides.remove(&override_key);
                                } else {
                                    app.data
                                        .prefs
                                        .tts_voice_overrides
                                        .insert(override_key.clone(), next_voice);
                                }
                                app.save();
                            }
                        }
                        if voices.is_empty() {
                            muted_note(
                                ui,
                                tokens,
                                tr(
                                    app,
                                    "settings.ttsVoicesEmpty",
                                    "No installed voices reported yet — tap Refresh once Android TTS finishes loading.",
                                ),
                            );
                        }
                        if ui.small_button(app.t("settings.ttsTestVoice")).clicked() {
                            let sample = match active_lang.split(['-', '_']).next().unwrap_or("en")
                            {
                                "de" => "Guten Tag! Diese Stimme funktioniert wunderbar.",
                                "pl" => "Dzień dobry! Ten głos działa znakomicie.",
                                "fr" => "Bonjour ! Cette voix fonctionne très bien.",
                                "es" => "¡Hola! Esta voz funciona muy bien.",
                                "it" => "Buongiorno! Questa voce funziona molto bene.",
                                "uk" => "Добрий день! Цей голос працює чудово.",
                                "ru" => "Добрый день! Этот голос отлично работает.",
                                "ja" => "こんにちは！この音声は正常に動作します。",
                                "zh" => "你好！这个语音可以正常工作。",
                                "pt" => "Olá! Esta voz funciona muito bem.",
                                _ => "Hello! This voice is ready for Word Hunter.",
                            };
                            let voice = crate::tts::android_voice_for_prefs(
                                &app.data.prefs,
                                &active_lang,
                            );
                            if let Err(err) = crate::tts::speak_android_with_voice(
                                sample,
                                &active_lang,
                                &app.data.prefs.tts_rate,
                                &voice,
                            ) {
                                app.set_status(err);
                            }
                        }
                    }
                    // Auto-read focused word (production
                    // `autoTtsOnWordFocus`).
                    label_row(ui, tokens, &app.t("settings.autoTtsOnWordFocus"), |ui| {
                        let r = ui.checkbox(&mut app.data.prefs.auto_tts_on_word_focus, "");
                        if r.changed() {
                            app.save();
                        }
                    });
                    muted_note(ui, tokens, app.t("settings.autoTtsOnWordFocusHint"));
                    // Auto-read flashcards (production
                    // `autoTtsOnFlashcardOpen`).
                    label_row(
                        ui,
                        tokens,
                        &app.t("settings.autoTtsOnFlashcardOpen"),
                        |ui| {
                            let r = ui.checkbox(&mut app.data.prefs.auto_tts_on_flashcard_open, "");
                            if r.changed() {
                                app.save();
                            }
                        },
                    );
                    muted_note(ui, tokens, app.t("settings.autoTtsOnFlashcardOpenHint"));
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
            section_card(ui, tokens, &app.t("settings.ankiTitle"), false, |ui| {
                muted_note(ui, tokens, app.t("settings.ankiExportStatusesHint"));
                ui.add_space(4.0);
                // Enforce >= 1 selected status (classic parity).
                let mut selected: Vec<String> = Vec::new();
                let mut changed = false;
                let checked_count = VocabStatus::all()
                    .iter()
                    .filter(|st| {
                        app.data
                            .prefs
                            .anki_export_statuses
                            .iter()
                            .any(|s| s == st.as_str())
                    })
                    .count();
                ui.horizontal_wrapped(|ui| {
                    for status in VocabStatus::all() {
                        let code = status.as_str();
                        let label = match status {
                            VocabStatus::New => tr(app, "vocab.statusNew", "New"),
                            VocabStatus::Learning => tr(app, "vocab.statusLearning", "Learning"),
                            VocabStatus::Known => tr(app, "vocab.statusKnown", "Known"),
                            VocabStatus::Ignored => tr(app, "vocab.statusIgnored", "Ignored"),
                        };
                        let was_checked = app
                            .data
                            .prefs
                            .anki_export_statuses
                            .iter()
                            .any(|s| s == code);
                        let mut checked = was_checked;
                        let enabled = !was_checked || checked_count > 1;
                        if ui
                            .add_enabled(enabled, egui::Checkbox::new(&mut checked, label))
                            .changed()
                        {
                            changed = true;
                        }
                        if checked {
                            selected.push(code.to_string());
                        }
                    }
                });
                if changed && !selected.is_empty() {
                    app.data.prefs.anki_export_statuses = selected;
                    app.save();
                }
            });

            // --- Dictionary URL -------------------------------------------------------
            section_card(ui, tokens, &app.t("settings.wordPanelItems.dictionary"), false, |ui| {
                label_row(ui, tokens, &app.t("settings.dictionaryUrl"), |ui| {
                    let mut draft = dictionary_url_draft()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let buf = draft.get_or_insert_with(|| app.data.prefs.dictionary_url.clone());
                    let field_w = ui.available_width().min(320.0);
                    let r = ui.add(
                        egui::TextEdit::singleline(buf)
                            .id(egui::Id::unique("settings-dictionary-url"))
                            .desired_width(field_w)
                            .hint_text(app.t("settings.dictionaryUrlPlaceholder")),
                    );
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let typed = buf.clone();
                    drop(draft);
                    if ui.button(app.t("editBook.save")).clicked() || enter {
                        app.data.prefs.dictionary_url = typed.clone();
                        app.data.profile_mut().dictionary_url = typed;
                        app.save();
                        app.set_status(app.t("settings.dictionaryUrlSaved"));
                    }
                });
                // Open-dictionary mode (production `dictionaryMode`).
                label_row(ui, tokens, &app.t("settings.dictionaryMode"), |ui| {
                    let current = app.data.prefs.dictionary_mode.clone();
                    let selected_label = match current.as_str() {
                        "external" => app.t("settings.dictModeExternal"),
                        _ => app.t("settings.dictModeInternal"),
                    };
                    let mut chosen: Option<String> = None;
                    egui::ComboBox::from_id_salt("settings-dictionary-mode")
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for (code, key) in [
                                ("internal", "settings.dictModeInternal"),
                                ("external", "settings.dictModeExternal"),
                            ] {
                                if ui.selectable_label(current == code, app.t(key)).clicked() {
                                    chosen = Some(code.to_string());
                                }
                            }
                        });
                    if let Some(code) = chosen {
                        if code != app.data.prefs.dictionary_mode {
                            app.data.prefs.dictionary_mode = code.clone();
                            app.data.profile_mut().dictionary_mode = code;
                            app.save();
                        }
                    }
                });
                muted_note(ui, tokens, app.t("settings.dictionaryNativeNote"));
                // YouGlish open mode (production `youglishMode`).
                label_row(ui, tokens, &tr(app, "settings.youglishMode", "YouGlish mode"), |ui| {
                    let cur = app.data.prefs.youglish_mode.clone();
                    let ext_lbl = app.t("settings.dictModeExternal");
                    let int_lbl = app.t("settings.dictModeInternal");
                    let label = if cur == "internal" {
                        int_lbl.as_str()
                    } else {
                        ext_lbl.as_str()
                    };
                    let mut next: Option<String> = None;
                    egui::ComboBox::from_id_salt("settings-youglish-mode")
                        .selected_text(label)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(cur == "external", ext_lbl.as_str()).clicked() {
                                next = Some("external".to_string());
                            }
                            if ui.selectable_label(cur == "internal", int_lbl.as_str()).clicked() {
                                next = Some("internal".to_string());
                            }
                        });
                    if let Some(v) = next {
                        if v != cur {
                            app.data.prefs.youglish_mode = v;
                            app.save();
                        }
                    }
                });
                // Flashcards swipe gesture mode.
                label_row(ui, tokens, &app.t("settings.flashcardSwipeGesture"), |ui| {
                    let cur = app.data.prefs.flashcard_swipe_mode.clone();
                    let grade_lbl = app.t("settings.flashcardSwipeGrade");
                    let nav_lbl = app.t("settings.flashcardSwipeNavigate");
                    let label = if cur == "navigate_only" {
                        nav_lbl.as_str()
                    } else {
                        grade_lbl.as_str()
                    };
                    let mut next: Option<String> = None;
                    egui::ComboBox::from_id_salt("settings-flashcard-swipe")
                        .selected_text(label)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(cur != "navigate_only", grade_lbl.as_str()).clicked() {
                                next = Some("grade_when_revealed".to_string());
                            }
                            if ui.selectable_label(cur == "navigate_only", nav_lbl.as_str()).clicked() {
                                next = Some("navigate_only".to_string());
                            }
                        });
                    if let Some(v) = next {
                        if v != cur {
                            app.data.prefs.flashcard_swipe_mode = v;
                            app.save();
                        }
                    }
                });
            });

            // --- AI explanations --------------------------------------------------------
            maybe_scroll(ui, "ai");
            section_card(ui, tokens, &app.t("settings.aiEyebrow"), false, |ui| {
                // Enable toggle (production `aiExplanationsEnabled`):
                // turning it off hides the rows below but preserves
                // profiles and credentials dormant for later re-enabling.
                label_row(ui, tokens, &app.t("settings.aiExplanations"), |ui| {
                    let mut enabled = app.data.prefs.ai_explanations_enabled;
                    if ui.checkbox(&mut enabled, "").changed() {
                        app.data.prefs.ai_explanations_enabled = enabled;
                        app.data.prefs.ai_explanations_enabled_migrated = true;
                        let mut items = crate::model::normalize_word_panel_items(
                            &app.data.prefs.selected_word_panel_items,
                        );
                        for item in &mut items {
                            if item.id == "ai" {
                                item.visible = enabled;
                            }
                        }
                        app.data.prefs.selected_word_panel_items = items;
                        app.save();
                    }
                });
                if app.data.prefs.ai_explanations_enabled {
                    let mut active_idx = app.data.prefs.ensure_ai_profiles();
                    app.data.prefs.sync_active_ai_profile_to_prefs();
                    let mut active_id = app.data.prefs.ai_profiles[active_idx].id.clone();

                    // Saved configuration profile tabs
                    ui.add_space(4.0);
                    muted_note(ui, tokens, tr(app, "settings.aiProfiles", "Saved profiles"));
                    ui.add_space(2.0);
                    let profiles_snapshot = app.data.prefs.ai_profiles.clone();
                    let has_key_lbl = tr(app, "settings.aiProfileHasKey", "API key saved");
                    let new_profile_tip = tr(app, "settings.aiProfileNew", "New profile");
                    let default_name_fmt =
                        tr(app, "settings.aiProfileDefaultName", "Profile {n}");
                    let mut tab_to_select: Option<String> = None;
                    let mut create_new_profile = false;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                        for p in &profiles_snapshot {
                            let is_active = p.id == active_id;
                            let disp_name = truncate_chars(
                                if p.name.trim().is_empty() {
                                    "Default"
                                } else {
                                    p.name.trim()
                                },
                                24,
                            );
                            let label_text = if is_active {
                                egui::RichText::new(disp_name)
                                    .font(crate::app::semibold_font(12.5, tokens.name))
                                    .color(tokens.ink)
                            } else {
                                egui::RichText::new(disp_name)
                                    .size(12.5)
                                    .color(tokens.muted)
                            };
                            let fill = if is_active {
                                tokens.accent.gamma_multiply(0.22)
                            } else {
                                crate::app::glass_control_fill(&tokens, false, false)
                            };
                            let stroke = if is_active {
                                egui::Stroke::new(1.2, tokens.accent)
                            } else {
                                crate::app::glass_control_stroke(&tokens, false, false)
                            };
                            let mut tip_lines = vec![p.name.trim().to_string()];
                            if !p.endpoint.trim().is_empty() {
                                tip_lines.push(p.endpoint.trim().to_string());
                            }
                            if !p.model.trim().is_empty() {
                                tip_lines.push(p.model.trim().to_string());
                            }
                            if !p.api_key.trim().is_empty() {
                                tip_lines.push(has_key_lbl.clone());
                            }
                            let resp = ui
                                .add(
                                    egui::Button::new(label_text)
                                        .fill(fill)
                                        .stroke(stroke)
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .min_size(egui::vec2(0.0, 28.0)),
                                )
                                .on_hover_text(tip_lines.join("\n"))
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if resp.clicked() && !is_active {
                                tab_to_select = Some(p.id.clone());
                            }
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("+")
                                        .font(crate::app::semibold_font(14.0, tokens.name))
                                        .color(tokens.ink),
                                )
                                .fill(crate::app::glass_control_fill(&tokens, false, false))
                                .stroke(crate::app::glass_control_stroke(&tokens, false, false))
                                .corner_radius(egui::CornerRadius::same(8))
                                .min_size(egui::vec2(28.0, 28.0)),
                            )
                            .on_hover_text(&new_profile_tip)
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            create_new_profile = true;
                        }
                    });
                    if let Some(target_id) = tab_to_select {
                        commit_active_ai_profile_drafts(app);
                        if app.data.prefs.select_ai_profile(&target_id) {
                            clear_ai_profile_drafts();
                            app.save();
                            active_idx = app.data.prefs.ensure_ai_profiles();
                            active_id = app.data.prefs.ai_profiles[active_idx].id.clone();
                            let switched_name = app.data.prefs.ai_profiles[active_idx].name.clone();
                            app.set_status(
                                tr(app, "settings.aiProfileSwitched", "Switched to AI profile: {name}")
                                    .replace("{name}", &switched_name),
                            );
                        }
                    } else if create_new_profile {
                        commit_active_ai_profile_drafts(app);
                        let next_num = app.data.prefs.ai_profiles.len() + 1;
                        let base_name = default_name_fmt.replace("{n}", &next_num.to_string());
                        active_idx = app.data.prefs.add_ai_profile(
                            base_name,
                            String::new(),
                            String::new(),
                            String::new(),
                            crate::model::default_ai_explanation_effort(),
                        );
                        active_id = app.data.prefs.ai_profiles[active_idx].id.clone();
                        let created_name = app.data.prefs.ai_profiles[active_idx].name.clone();
                        clear_ai_profile_drafts();
                        app.save();
                        app.set_status(
                            tr(app, "settings.aiProfileCreated", "Created AI profile: {name}")
                                .replace("{name}", &created_name),
                        );
                    }

                    ui.add_space(6.0);
                    let mut name_typed = String::new();
                    let mut endpoint_typed = String::new();
                    let mut model_typed = String::new();
                    let mut key_typed = String::new();
                    let mut profile_mutated = false;
                    let mut ai_save_enter = false;

                    egui::Frame::new()
                        .fill(crate::app::glass_input_fill(&tokens))
                        .stroke(crate::app::glass_card_stroke(&tokens))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.push_id(("ai-profile-body", active_id.as_str()), |ui| {
                                let profile_count = app.data.prefs.ai_profiles.len();
                                let cur_profile = app.data.prefs.ai_profiles[active_idx].clone();
                                let mut duplicate_clicked = false;
                                let mut delete_clicked = false;

                                // Profile name + Duplicate / Delete
                                stacked_row(
                                    ui,
                                    tokens,
                                    &tr(app, "settings.aiProfileName", "Profile name"),
                                    |ui| {
                                        let armed = ai_delete_armed_profile_id()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .as_deref()
                                            == Some(active_id.as_str());
                                        let mut draft = ai_profile_name_draft()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        let buf =
                                            draft.get_or_insert_with(|| cur_profile.name.clone());
                                        ui.horizontal_wrapped(|ui| {
                                            let reserve = if profile_count > 1 { 210.0 } else { 120.0 };
                                            let field_w =
                                                (ui.available_width() - reserve).clamp(140.0, 280.0);
                                            let nr = ui.add(
                                                egui::TextEdit::singleline(buf)
                                                    .id(egui::Id::unique(("settings-ai-name", active_id.as_str())))
                                                    .desired_width(field_w)
                                                    .hint_text(tr(
                                                        app,
                                                        "settings.aiProfileNamePlaceholder",
                                                        "e.g. Unsloth Studio, OpenCode, Ollama",
                                                    )),
                                            );
                                            if nr.lost_focus()
                                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                            {
                                                ai_save_enter = true;
                                            }
                                            name_typed = buf.clone();
                                            if ui
                                                .button(tr(
                                                    app,
                                                    "settings.aiProfileDuplicate",
                                                    "Duplicate",
                                                ))
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                duplicate_clicked = true;
                                            }
                                            if profile_count > 1 {
                                                let del_btn = if armed {
                                                    egui::Button::new(
                                                        egui::RichText::new(tr(
                                                            app,
                                                            "settings.aiProfileDeleteConfirm",
                                                            "Confirm delete",
                                                        ))
                                                        .color(tokens.red),
                                                    )
                                                    .stroke(egui::Stroke::new(
                                                        1.0,
                                                        tokens.red.gamma_multiply(0.75),
                                                    ))
                                                } else {
                                                    egui::Button::new(tr(
                                                        app,
                                                        "settings.aiProfileDelete",
                                                        "Delete",
                                                    ))
                                                };
                                                if ui
                                                    .add(del_btn)
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .clicked()
                                                {
                                                    delete_clicked = true;
                                                }
                                            }
                                        });
                                        drop(draft);
                                    },
                                );
                                if duplicate_clicked {
                                    commit_active_ai_profile_drafts(app);
                                    let src_idx = app.data.prefs.ensure_ai_profiles();
                                    let src = app.data.prefs.ai_profiles[src_idx].clone();
                                    let dup_base = format!("{} 2", src.name.trim());
                                    let new_idx = app.data.prefs.add_ai_profile(
                                        dup_base,
                                        src.endpoint,
                                        src.model,
                                        src.api_key,
                                        src.effort,
                                    );
                                    let new_name = app.data.prefs.ai_profiles[new_idx].name.clone();
                                    clear_ai_profile_drafts();
                                    app.save();
                                    app.set_status(
                                        tr(
                                            app,
                                            "settings.aiProfileCreated",
                                            "Created AI profile: {name}",
                                        )
                                        .replace("{name}", &new_name),
                                    );
                                    profile_mutated = true;
                                    ui.ctx().request_repaint();
                                } else if delete_clicked {
                                    let is_blank = cur_profile.endpoint.trim().is_empty()
                                        && cur_profile.api_key.trim().is_empty();
                                    let mut armed_guard = ai_delete_armed_profile_id()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if is_blank || armed_guard.as_deref() == Some(active_id.as_str())
                                    {
                                        *armed_guard = None;
                                        drop(armed_guard);
                                        let deleted_name = cur_profile.name.clone();
                                        if app.data.prefs.delete_ai_profile(&active_id) {
                                            clear_ai_profile_drafts();
                                            app.save();
                                            app.set_status(
                                                tr(
                                                    app,
                                                    "settings.aiProfileDeleted",
                                                    "Deleted AI profile: {name}",
                                                )
                                                .replace("{name}", &deleted_name),
                                            );
                                            profile_mutated = true;
                                            ui.ctx().request_repaint();
                                        }
                                    } else {
                                        *armed_guard = Some(active_id.clone());
                                    }
                                }

                                if !profile_mutated {
                                    stacked_row(ui, tokens, &app.t("settings.aiEndpoint"), |ui| {
                                        let (local_scanning, local_scanned, local_found) =
                                            poll_local_endpoints_scan(ui.ctx());
                                        let detect_lbl = if local_scanning {
                                            tr(app, "settings.aiDetectLocalScanning", "Scanning…")
                                        } else {
                                            tr(app, "settings.aiDetectLocal", "Detect local")
                                        };
                                        let detect_tip = tr(
                                            app,
                                            "settings.aiDetectLocalTooltip",
                                            "Scan 127.0.0.1 for running Ollama, LM Studio, llama-server, Unsloth Studio, vLLM, and similar OpenAI-compatible servers",
                                        );
                                        let mut draft = ai_endpoint_draft()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        let buf = draft
                                            .get_or_insert_with(|| cur_profile.endpoint.clone());
                                        #[cfg_attr(target_os = "android", allow(unused_mut))]
                                        let mut trigger_scan = false;
                                        #[cfg_attr(target_os = "android", allow(unused_mut))]
                                        let mut clicked_ollama = false;
                                        ui.horizontal_wrapped(|ui| {
                                            let reserve = if cfg!(target_os = "android") {
                                                0.0
                                            } else {
                                                210.0
                                            };
                                            let field_w =
                                                (ui.available_width() - reserve).clamp(140.0, 500.0);
                                            let er = ui.add(
                                                egui::TextEdit::singleline(buf)
                                                    .id(egui::Id::unique(("settings-ai-endpoint", active_id.as_str())))
                                                    .desired_width(field_w)
                                                    .hint_text(if cfg!(target_os = "android") {
                                                        "https://api.openai.com/v1 or http://192.168.x.x:11434/v1"
                                                    } else {
                                                        "https://api.openai.com/v1/chat/completions"
                                                    }),
                                            );
                                            if er.lost_focus()
                                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                            {
                                                ai_save_enter = true;
                                            }
                                            #[cfg(not(target_os = "android"))]
                                            {
                                                if ui
                                                    .button("Ollama")
                                                    .on_hover_text(app.t("settings.aiOllamaTooltip"))
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .clicked()
                                                {
                                                    clicked_ollama = true;
                                                }
                                                if ui
                                                    .add_enabled(
                                                        !local_scanning,
                                                        egui::Button::new(detect_lbl),
                                                    )
                                                    .on_hover_text(detect_tip)
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .clicked()
                                                {
                                                    trigger_scan = true;
                                                }
                                            }
                                            #[cfg(target_os = "android")]
                                            let _ = (detect_lbl, detect_tip);
                                        });
                                        endpoint_typed = buf.clone();
                                        drop(draft);
                                        if clicked_ollama {
                                            let ollama_ep =
                                                "http://localhost:11434/v1/chat/completions";
                                            let cur_key = ai_api_key_draft()
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .clone()
                                                .unwrap_or_else(|| cur_profile.api_key.clone());
                                            let ep_key = crate::model::normalize_ai_endpoint_key(
                                                &endpoint_typed,
                                            );
                                            let is_ollama_ep =
                                                ep_key.starts_with("http://127.0.0.1:11434")
                                                    || ep_key
                                                        .starts_with("https://127.0.0.1:11434");
                                            if !cur_key.trim().is_empty() && !is_ollama_ep {
                                                commit_active_ai_profile_drafts(app);
                                                if let Some(existing_id) = app
                                                    .data
                                                    .prefs
                                                    .find_ai_profile_by_endpoint(ollama_ep)
                                                {
                                                    app.data.prefs.select_ai_profile(&existing_id);
                                                    let idx = app.data.prefs.ensure_ai_profiles();
                                                    let sw_name = app.data.prefs.ai_profiles[idx]
                                                        .name
                                                        .clone();
                                                    app.set_status(
                                                        tr(
                                                            app,
                                                            "settings.aiProfileSwitched",
                                                            "Switched to AI profile: {name}",
                                                        )
                                                        .replace("{name}", &sw_name),
                                                    );
                                                } else {
                                                    let new_idx = app.data.prefs.add_ai_profile(
                                                        "Ollama".to_string(),
                                                        ollama_ep.to_string(),
                                                        String::new(),
                                                        String::new(),
                                                        crate::model::default_ai_explanation_effort(),
                                                    );
                                                    let cr_name = app.data.prefs.ai_profiles
                                                        [new_idx]
                                                        .name
                                                        .clone();
                                                    app.set_status(
                                                        tr(
                                                            app,
                                                            "settings.aiProfileCreated",
                                                            "Created AI profile: {name}",
                                                        )
                                                        .replace("{name}", &cr_name),
                                                    );
                                                }
                                                clear_ai_profile_drafts();
                                                app.save();
                                                profile_mutated = true;
                                                ui.ctx().request_repaint();
                                            } else {
                                                *ai_endpoint_draft()
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner()) =
                                                    Some(ollama_ep.to_string());
                                                endpoint_typed = ollama_ep.to_string();
                                                if is_default_like_profile_name(
                                                    &name_typed,
                                                    &default_name_fmt,
                                                ) {
                                                    *ai_profile_name_draft()
                                                        .lock()
                                                        .unwrap_or_else(|e| e.into_inner()) =
                                                        Some("Ollama".to_string());
                                                    name_typed = "Ollama".to_string();
                                                }
                                            }
                                        }
                                        if trigger_scan {
                                            start_local_endpoints_scan(ui.ctx());
                                        }
                                        ui.add_space(3.0);
                                        if cfg!(target_os = "android") {
                                            muted_note(
                                                ui,
                                                tokens,
                                                tr(
                                                    app,
                                                    "settings.aiLanHintAndroid",
                                                    "Tip: for Ollama or LM Studio on your PC over Wi-Fi, enter its LAN IP (e.g. http://192.168.x.x:11434/v1 or http://192.168.x.x:1234/v1).",
                                                ),
                                            );
                                        } else {
                                            muted_note(ui, tokens, app.t("settings.aiOllamaHint"));
                                        }
                                        if !profile_mutated && local_scanned && !local_scanning {
                                            ui.add_space(4.0);
                                            if local_found.is_empty() {
                                                muted_note(
                                                    ui,
                                                    tokens,
                                                    tr(
                                                        app,
                                                        "settings.aiDetectLocalNone",
                                                        "No local OpenAI-compatible servers detected on 127.0.0.1 (checked Ollama, LM Studio, llama-server, Unsloth Studio, vLLM, KoboldCpp, Jan, GPT4All).",
                                                    ),
                                                );
                                            } else {
                                                let needs_key_lbl = tr(
                                                    app,
                                                    "settings.aiDetectLocalNeedsKey",
                                                    "API key required",
                                                );
                                                let mut picked_local: Option<
                                                    DetectedLocalEndpoint,
                                                > = None;
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.spacing_mut().item_spacing =
                                                        egui::vec2(6.0, 4.0);
                                                    for item in &local_found {
                                                        let chip = format_local_endpoint_chip(
                                                            item,
                                                            &needs_key_lbl,
                                                        );
                                                        let tip = local_endpoint_hover_text(
                                                            item,
                                                            &needs_key_lbl,
                                                        );
                                                        if ui
                                                            .button(chip)
                                                            .on_hover_text(tip)
                                                            .on_hover_cursor(
                                                                egui::CursorIcon::PointingHand,
                                                            )
                                                            .clicked()
                                                        {
                                                            picked_local = Some(item.clone());
                                                        }
                                                    }
                                                });
                                                if let Some(picked) = picked_local {
                                                    commit_active_ai_profile_drafts(app);
                                                    let existing_id = app
                                                        .data
                                                        .prefs
                                                        .find_ai_profile_by_endpoint(
                                                            &picked.endpoint,
                                                        );
                                                    let cur_idx = app.data.prefs.ensure_ai_profiles();
                                                    let cur_is_blank = app.data.prefs.ai_profiles
                                                        [cur_idx]
                                                        .endpoint
                                                        .trim()
                                                        .is_empty()
                                                        && app.data.prefs.ai_profiles[cur_idx]
                                                            .api_key
                                                            .trim()
                                                            .is_empty();
                                                    if let Some(target_id) = existing_id {
                                                        app.data.prefs.select_ai_profile(&target_id);
                                                        let idx = app.data.prefs.ensure_ai_profiles();
                                                        if !picked.models.is_empty()
                                                            && app.data.prefs.ai_profiles[idx]
                                                                .model
                                                                .trim()
                                                                .is_empty()
                                                        {
                                                            app.data.prefs.ai_profiles[idx].model =
                                                                picked.models[0].clone();
                                                            app.data
                                                                .prefs
                                                                .sync_active_ai_profile_to_prefs();
                                                        }
                                                        let sw_name = app.data.prefs.ai_profiles
                                                            [idx]
                                                            .name
                                                            .clone();
                                                        app.set_status(
                                                            tr(
                                                                app,
                                                                "settings.aiProfileSwitched",
                                                                "Switched to AI profile: {name}",
                                                            )
                                                            .replace("{name}", &sw_name),
                                                        );
                                                    } else if cur_is_blank {
                                                        let base_name =
                                                            strip_port_suffix(&picked.label);
                                                        let unique_name = app
                                                            .data
                                                            .prefs
                                                            .unique_ai_profile_name(base_name);
                                                        let p = &mut app.data.prefs.ai_profiles
                                                            [cur_idx];
                                                        p.name = unique_name;
                                                        p.endpoint = picked.endpoint.clone();
                                                        if !picked.models.is_empty() {
                                                            p.model = picked.models[0].clone();
                                                        }
                                                        app.data
                                                            .prefs
                                                            .sync_active_ai_profile_to_prefs();
                                                        app.set_status(app.t("settings.aiSaved"));
                                                    } else {
                                                        let base_name =
                                                            strip_port_suffix(&picked.label);
                                                        let first_model = picked
                                                            .models
                                                            .first()
                                                            .cloned()
                                                            .unwrap_or_default();
                                                        let new_idx =
                                                            app.data.prefs.add_ai_profile(
                                                                base_name.to_string(),
                                                                picked.endpoint.clone(),
                                                                first_model,
                                                                String::new(),
                                                                crate::model::default_ai_explanation_effort(),
                                                            );
                                                        let cr_name = app.data.prefs.ai_profiles
                                                            [new_idx]
                                                            .name
                                                            .clone();
                                                        app.set_status(
                                                            tr(
                                                                app,
                                                                "settings.aiProfileCreated",
                                                                "Created AI profile: {name}",
                                                            )
                                                            .replace("{name}", &cr_name),
                                                        );
                                                    }
                                                    if !picked.models.is_empty() {
                                                        {
                                                            let mut st = ai_models_state()
                                                                .lock()
                                                                .unwrap_or_else(|e| e.into_inner());
                                                            st.for_endpoint =
                                                                picked.endpoint.clone();
                                                            st.models = picked.models.clone();
                                                            st.models_by_endpoint.insert(
                                                                picked.endpoint.clone(),
                                                                picked.models.clone(),
                                                            );
                                                            st.loading = false;
                                                            st.error = None;
                                                            st.rx = None;
                                                        }
                                                        app.data.prefs.ai_explanation_models_cache =
                                                            Some(write_ai_models_cache(
                                                                &picked.endpoint,
                                                                &picked.models,
                                                            ));
                                                    }
                                                    clear_ai_profile_drafts();
                                                    app.save();
                                                    profile_mutated = true;
                                                    ui.ctx().request_repaint();
                                                }
                                            }
                                        }
                                    });
                                }

                                if !profile_mutated {
                                    stacked_row(ui, tokens, &app.t("settings.aiModel"), |ui| {
                                        // Poll in-flight AI model discovery worker and persist cache.
                                        let mut fetched_cache: Option<(String, Vec<String>)> = None;
                                        let ep_key = endpoint_typed.trim();
                                        let (loading, models_for_cur, err_msg) = {
                                            let mut st = ai_models_state()
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            if let Some(rx) = st.rx.take() {
                                                match rx.try_recv() {
                                                    Ok(Ok(list)) => {
                                                        let ep_done = st.for_endpoint.clone();
                                                        st.loading = false;
                                                        st.error = None;
                                                        st.models_by_endpoint.insert(
                                                            ep_done.clone(),
                                                            list.clone(),
                                                        );
                                                        fetched_cache = Some((
                                                            ep_done,
                                                            list.clone(),
                                                        ));
                                                        st.models = list;
                                                    }
                                                    Ok(Err(e)) => {
                                                        st.loading = false;
                                                        st.error = Some(e);
                                                    }
                                                    Err(mpsc::TryRecvError::Empty) => {
                                                        st.rx = Some(rx);
                                                        ui.ctx().request_repaint_after_secs(0.2);
                                                    }
                                                    Err(mpsc::TryRecvError::Disconnected) => {
                                                        st.loading = false;
                                                    }
                                                }
                                            }
                                            let matching = st.for_endpoint == ep_key;
                                            let models = if matching && !st.models.is_empty() {
                                                st.models.clone()
                                            } else if let Some(cached) =
                                                st.models_by_endpoint.get(ep_key)
                                            {
                                                if !cached.is_empty() {
                                                    cached.clone()
                                                } else {
                                                    read_ai_models_cache(
                                                        &app.data.prefs.ai_explanation_models_cache,
                                                        ep_key,
                                                    )
                                                }
                                            } else {
                                                read_ai_models_cache(
                                                    &app.data.prefs.ai_explanation_models_cache,
                                                    ep_key,
                                                )
                                            };
                                            (
                                                st.loading && matching,
                                                models,
                                                if matching { st.error.clone() } else { None },
                                            )
                                        };
                                        if let Some((ep, list)) = fetched_cache {
                                            app.data.prefs.ai_explanation_models_cache =
                                                Some(write_ai_models_cache(&ep, &list));
                                            app.save_without_vocab_rev();
                                        }
                                        let mut draft = ai_model_draft()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        let buf = draft
                                            .get_or_insert_with(|| cur_profile.model.clone());
                                        ui.horizontal_wrapped(|ui| {
                                            let field_w =
                                                (ui.available_width() - 164.0).clamp(140.0, 440.0);
                                            let mr = ui.add(
                                                egui::TextEdit::singleline(buf)
                                                    .id(egui::Id::unique(("settings-ai-model", active_id.as_str())))
                                                    .desired_width(field_w)
                                                    .hint_text(app.t("settings.aiModelPlaceholder")),
                                            );
                                            if mr.lost_focus()
                                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                            {
                                                ai_save_enter = true;
                                            }
                                            model_typed = buf.clone();
                                            let fetch_label = if loading {
                                                app.t("settings.aiModelsLoading")
                                            } else {
                                                app.t("settings.aiModelsRefresh")
                                            };
                                            let can_fetch =
                                                !loading && !endpoint_typed.trim().is_empty();
                                            if ui
                                                .add_enabled(
                                                    can_fetch,
                                                    egui::Button::new(fetch_label),
                                                )
                                                .clicked()
                                            {
                                                let ep = endpoint_typed.trim().to_string();
                                                let draft_key = ai_api_key_draft()
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner())
                                                    .clone();
                                                let same_host = ai_host(&ep)
                                                    .zip(ai_host(&cur_profile.endpoint))
                                                    .is_some_and(|(a, b)| a == b);
                                                let key = match draft_key {
                                                    Some(typed) if typed != cur_profile.api_key => {
                                                        typed
                                                    }
                                                    _ if same_host => cur_profile.api_key.clone(),
                                                    _ => String::new(),
                                                };
                                                if !crate::app::is_safe_ai_endpoint(&ai_models_url(
                                                    &ep,
                                                )) {
                                                    app.set_status(
                                                        app.t("settings.aiUnsafeEndpoint"),
                                                    );
                                                } else {
                                                    let (tx, rx) = mpsc::channel();
                                                    {
                                                        let mut st = ai_models_state()
                                                            .lock()
                                                            .unwrap_or_else(|e| e.into_inner());
                                                        st.for_endpoint = ep.clone();
                                                        st.loading = true;
                                                        st.error = None;
                                                        st.models.clear();
                                                        st.rx = Some(rx);
                                                    }
                                                    std::thread::spawn(move || {
                                                        let _ = tx.send(fetch_ai_models(&ep, &key));
                                                    });
                                                    ui.ctx().request_repaint_after_secs(0.2);
                                                }
                                            }
                                        });
                                        if !models_for_cur.is_empty() {
                                            ui.add_space(4.0);
                                            let mut filter = ai_model_filter_draft()
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            let mut picker_open = ai_model_picker_open()
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner());
                                            let q_preview = filter.trim().to_lowercase();
                                            let tokens_preview: Vec<&str> =
                                                q_preview.split_whitespace().collect();
                                            let filtered: Vec<String> = models_for_cur
                                                .iter()
                                                .filter(|m| {
                                                    let low = m.to_lowercase();
                                                    tokens_preview
                                                        .iter()
                                                        .all(|tok| low.contains(tok))
                                                })
                                                .cloned()
                                                .collect();
                                            let mut enter_pick = false;
                                            let mut search_has_focus = false;
                                            let mut search_changed = false;
                                            ui.horizontal_wrapped(|ui| {
                                                let search_w = (ui.available_width() - 180.0)
                                                    .clamp(160.0, 300.0);
                                                let search_resp = ui.add(
                                                    egui::TextEdit::singleline(&mut *filter)
                                                        .id(egui::Id::unique(("settings-ai-model-search", active_id.as_str())))
                                                        .desired_width(search_w)
                                                        .hint_text(tr(
                                                            app,
                                                            "settings.aiModelsSearch",
                                                            "Search models by phrase",
                                                        )),
                                                );
                                                search_has_focus = search_resp.has_focus();
                                                search_changed = search_resp.changed();
                                                if search_resp.gained_focus() || search_changed {
                                                    *picker_open = true;
                                                }
                                                if search_resp.lost_focus()
                                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                                    && !filtered.is_empty()
                                                {
                                                    enter_pick = true;
                                                }
                                                if !filter.is_empty()
                                                    && ui
                                                        .small_button("×")
                                                        .on_hover_text(tr(
                                                            app,
                                                            "common.clear",
                                                            "Clear",
                                                        ))
                                                        .on_hover_cursor(
                                                            egui::CursorIcon::PointingHand,
                                                        )
                                                        .clicked()
                                                {
                                                    filter.clear();
                                                    *picker_open = false;
                                                }
                                                let toggle_label = if q_preview.is_empty() {
                                                    format!(
                                                        "{} ({})",
                                                        app.t("settings.aiPickModel"),
                                                        filtered.len()
                                                    )
                                                } else {
                                                    format!(
                                                        "{} ({}/{})",
                                                        app.t("settings.aiPickModel"),
                                                        filtered.len(),
                                                        models_for_cur.len()
                                                    )
                                                };
                                                if ui
                                                    .button(toggle_label)
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .clicked()
                                                {
                                                    *picker_open = !*picker_open;
                                                }
                                            });
                                            if ui.input(|i| i.key_pressed(egui::Key::Escape))
                                                && (search_has_focus || *picker_open)
                                            {
                                                *picker_open = false;
                                                filter.clear();
                                            }
                                            let show_results =
                                                !filter.trim().is_empty() || *picker_open;
                                            drop(filter);
                                            drop(picker_open);
                                            let mut picked: Option<String> = None;
                                            if show_results {
                                                ui.add_space(4.0);
                                                let list_w =
                                                    ui.available_width().clamp(180.0, 560.0);
                                                let touch_list = app.compact_layout
                                                    || app.data.prefs.touch_controls;
                                                let row_h = if touch_list { 34.0 } else { 26.0 };
                                                let row_gap = if touch_list { 3.0 } else { 2.0 };
                                                let max_list_h = if app.compact_layout {
                                                    240.0
                                                } else {
                                                    300.0
                                                };
                                                let total_rows_h = if filtered.is_empty() {
                                                    32.0
                                                } else {
                                                    filtered.len() as f32 * row_h
                                                        + filtered.len().saturating_sub(1) as f32
                                                            * row_gap
                                                };
                                                let desired_list_h = total_rows_h.min(max_list_h);
                                                let bar_vis = if total_rows_h > max_list_h + 1.0 {
                                                    egui::scroll_area::ScrollBarVisibility::AlwaysVisible
                                                } else {
                                                    egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
                                                };
                                                egui::Frame::new()
                                                    .fill(crate::app::glass_input_fill(&tokens))
                                                    .stroke(crate::app::glass_card_stroke(&tokens))
                                                    .corner_radius(egui::CornerRadius::same(8))
                                                    .inner_margin(egui::Margin::same(6))
                                                    .show(ui, |ui| {
                                                        ui.set_width(list_w - 12.0);
                                                        ui.spacing_mut().item_spacing.y = row_gap;
                                                        let mut scroll = egui::ScrollArea::vertical()
                                                            .id_salt("settings-ai-model-results")
                                                            .min_scrolled_height(desired_list_h)
                                                            .max_height(max_list_h)
                                                            .auto_shrink([false, true])
                                                            .scroll_bar_visibility(bar_vis);
                                                        if search_changed {
                                                            scroll = scroll.vertical_scroll_offset(0.0);
                                                        }
                                                        if filtered.is_empty() {
                                                            scroll.show(ui, |ui| {
                                                                muted_note(
                                                                    ui,
                                                                    tokens,
                                                                    tr(
                                                                        app,
                                                                        "settings.aiModelsNoResults",
                                                                        "No models match this search.",
                                                                    ),
                                                                );
                                                            });
                                                        } else {
                                                            scroll.show_rows(
                                                                ui,
                                                                row_h,
                                                                filtered.len(),
                                                                |ui, row_range| {
                                                                    ui.spacing_mut().item_spacing.y =
                                                                        row_gap;
                                                                    ui.spacing_mut().button_padding =
                                                                        if touch_list {
                                                                            egui::vec2(10.0, 6.0)
                                                                        } else {
                                                                            egui::vec2(8.0, 3.0)
                                                                        };
                                                                    ui.spacing_mut()
                                                                        .interact_size
                                                                        .y = row_h;
                                                                    ui.with_layout(
                                                                        egui::Layout::top_down_justified(
                                                                            egui::Align::Min,
                                                                        ),
                                                                        |ui| {
                                                                            for m in &filtered
                                                                                [row_range]
                                                                            {
                                                                                let resp = ui
                                                                                    .add(
                                                                                        egui::Button::selectable(
                                                                                            *buf == *m,
                                                                                            egui::RichText::new(m)
                                                                                                .size(13.5),
                                                                                        )
                                                                                        .min_size(
                                                                                            egui::vec2(
                                                                                                0.0,
                                                                                                row_h,
                                                                                            ),
                                                                                        )
                                                                                        .truncate(),
                                                                                    )
                                                                                    .on_hover_text(m)
                                                                                    .on_hover_cursor(
                                                                                        egui::CursorIcon::PointingHand,
                                                                                    );
                                                                                if resp.clicked() {
                                                                                    picked = Some(
                                                                                        m.clone(),
                                                                                    );
                                                                                }
                                                                            }
                                                                        },
                                                                    );
                                                                },
                                                            );
                                                        }
                                                    });
                                            }
                                            if picked.is_none() && enter_pick {
                                                picked = Some(filtered[0].clone());
                                            }
                                            if let Some(m) = picked {
                                                *buf = m.clone();
                                                model_typed = m.clone();
                                                let draft_k = ai_api_key_draft()
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner())
                                                    .clone();
                                                let resolved_name = if name_typed.trim().is_empty()
                                                {
                                                    crate::model::infer_ai_profile_name(
                                                        &endpoint_typed,
                                                    )
                                                } else {
                                                    name_typed.trim().to_string()
                                                };
                                                let idx = app.data.prefs.ensure_ai_profiles();
                                                let p = &mut app.data.prefs.ai_profiles[idx];
                                                p.name = resolved_name;
                                                p.endpoint = endpoint_typed.clone();
                                                p.model = m;
                                                if let Some(k) = draft_k {
                                                    p.api_key = k;
                                                }
                                                app.data.prefs.sync_active_ai_profile_to_prefs();
                                                app.save();
                                                ai_model_filter_draft()
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner())
                                                    .clear();
                                                *ai_model_picker_open()
                                                    .lock()
                                                    .unwrap_or_else(|e| e.into_inner()) = false;
                                            }
                                        }
                                        drop(draft);
                                        if let Some(err) = err_msg {
                                            ui.add_space(4.0);
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(err)
                                                        .small()
                                                        .color(tokens.red),
                                                )
                                                .wrap(),
                                            );
                                        }
                                    });

                                    stacked_row(ui, tokens, &app.t("settings.aiApiKey"), |ui| {
                                        let show_id = egui::Id::unique(("settings-ai-key-visible", active_id.as_str()));
                                        let mut show_key = ui
                                            .ctx()
                                            .data(|d| d.get_temp::<bool>(show_id))
                                            .unwrap_or(false);
                                        let mut draft = ai_api_key_draft()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        let buf = draft
                                            .get_or_insert_with(|| cur_profile.api_key.clone());
                                        ui.horizontal_wrapped(|ui| {
                                            let field_w =
                                                (ui.available_width() - 72.0).clamp(140.0, 520.0);
                                            let kr = ui.add(
                                                egui::TextEdit::singleline(buf)
                                                    .id(egui::Id::unique(("settings-ai-apikey", active_id.as_str())))
                                                    .desired_width(field_w)
                                                    .password(!show_key)
                                                    .hint_text(app.t("settings.aiApiKeyPlaceholder")),
                                            );
                                            if kr.lost_focus()
                                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                            {
                                                ai_save_enter = true;
                                            }
                                            let show_lbl = if show_key {
                                                app.t("vocab.reviewHide")
                                            } else {
                                                app.t("vocab.reviewShow")
                                            };
                                            if ui.button(show_lbl).clicked() {
                                                show_key = !show_key;
                                                ui.ctx().data_mut(|d| d.insert_temp(show_id, show_key));
                                            }
                                        });
                                        key_typed = buf.clone();
                                        drop(draft);
                                    });

                                    label_row(ui, tokens, &app.t("settings.aiEffort"), |ui| {
                                        let idx = app.data.prefs.ensure_ai_profiles();
                                        let current =
                                            app.data.prefs.ai_profiles[idx].effort.clone();
                                        let effort_label = |code: &str| match code {
                                            "minimal" => app.t("settings.aiEffortMinimal"),
                                            "low" => app.t("settings.aiEffortLow"),
                                            "medium" => app.t("settings.aiEffortMedium"),
                                            "high" => app.t("settings.aiEffortHigh"),
                                            "max" => app.t("settings.aiEffortMax"),
                                            _ => app.t("settings.aiEffortAuto"),
                                        };
                                        let mut chosen: Option<String> = None;
                                        egui::ComboBox::from_id_salt("settings-ai-effort")
                                            .selected_text(effort_label(&current))
                                            .show_ui(ui, |ui| {
                                                for code in
                                                    ["", "minimal", "low", "medium", "high", "max"]
                                                {
                                                    if ui
                                                        .selectable_label(
                                                            current == code,
                                                            effort_label(code),
                                                        )
                                                        .clicked()
                                                    {
                                                        chosen = Some(code.to_string());
                                                    }
                                                }
                                            });
                                        if let Some(code) = chosen {
                                            if code != current {
                                                let idx = app.data.prefs.ensure_ai_profiles();
                                                app.data.prefs.ai_profiles[idx].effort = code;
                                                app.data.prefs.sync_active_ai_profile_to_prefs();
                                                app.save();
                                            }
                                        }
                                    });
                                    muted_note(ui, tokens, app.t("settings.aiEffortHint"));
                                    ui.add_space(6.0);

                                    if ui
                                        .button(app.t("editBook.save"))
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                        || ai_save_enter
                                    {
                                        let resolved_name = if name_typed.trim().is_empty() {
                                            crate::model::infer_ai_profile_name(&endpoint_typed)
                                        } else {
                                            name_typed.trim().to_string()
                                        };
                                        let idx = app.data.prefs.ensure_ai_profiles();
                                        let p = &mut app.data.prefs.ai_profiles[idx];
                                        p.name = resolved_name.clone();
                                        p.endpoint = endpoint_typed;
                                        p.model = model_typed;
                                        p.api_key = key_typed;
                                        app.data.prefs.sync_active_ai_profile_to_prefs();
                                        *ai_profile_name_draft()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner()) =
                                            Some(resolved_name);
                                        app.save();
                                        app.set_status(app.t("settings.aiSaved"));
                                    }
                                }
                            });
                        });

                    ui.add_space(10.0);
                    // --- AI explanation styles & editable initial prompt ---
                    let mut active_style_idx = app.data.prefs.ensure_ai_explanation_styles();
                    let mut active_style_id =
                        app.data.prefs.ai_explanation_styles[active_style_idx].id.clone();
                    muted_note(
                        ui,
                        tokens,
                        tr(
                            app,
                            "settings.aiStylesTitle",
                            "Explanation style & initial prompt",
                        ),
                    );
                    ui.add_space(2.0);
                    let styles_snapshot = app.data.prefs.ai_explanation_styles.clone();
                    let new_style_tip = tr(app, "settings.aiStyleNew", "New style");
                    let default_style_name_fmt =
                        tr(app, "settings.aiStyleDefaultName", "Style {n}");
                    let mut style_tab_to_select: Option<String> = None;
                    let mut create_new_style = false;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                        for s in &styles_snapshot {
                            let is_active = s.id == active_style_id;
                            let disp_name = truncate_chars(&ai_style_display_name(app, s), 26);
                            let label_text = if is_active {
                                egui::RichText::new(disp_name)
                                    .font(crate::app::semibold_font(12.5, tokens.name))
                                    .color(tokens.ink)
                            } else {
                                egui::RichText::new(disp_name)
                                    .size(12.5)
                                    .color(tokens.muted)
                            };
                            let fill = if is_active {
                                tokens.accent.gamma_multiply(0.22)
                            } else {
                                crate::app::glass_control_fill(&tokens, false, false)
                            };
                            let stroke = if is_active {
                                egui::Stroke::new(1.2, tokens.accent)
                            } else {
                                crate::app::glass_control_stroke(&tokens, false, false)
                            };
                            let resp = ui
                                .add(
                                    egui::Button::new(label_text)
                                        .fill(fill)
                                        .stroke(stroke)
                                        .corner_radius(egui::CornerRadius::same(8))
                                        .min_size(egui::vec2(0.0, 28.0)),
                                )
                                .on_hover_text(truncate_chars(s.prompt.trim(), 160))
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if resp.clicked() && !is_active {
                                style_tab_to_select = Some(s.id.clone());
                            }
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("+")
                                        .font(crate::app::semibold_font(14.0, tokens.name))
                                        .color(tokens.ink),
                                )
                                .fill(crate::app::glass_control_fill(&tokens, false, false))
                                .stroke(crate::app::glass_control_stroke(&tokens, false, false))
                                .corner_radius(egui::CornerRadius::same(8))
                                .min_size(egui::vec2(28.0, 28.0)),
                            )
                            .on_hover_text(&new_style_tip)
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            create_new_style = true;
                        }
                    });
                    if let Some(target_id) = style_tab_to_select {
                        commit_active_ai_style_drafts(app);
                        if app.data.prefs.select_ai_explanation_style(&target_id) {
                            clear_ai_style_drafts();
                            app.save();
                            active_style_idx = app.data.prefs.ensure_ai_explanation_styles();
                            active_style_id =
                                app.data.prefs.ai_explanation_styles[active_style_idx].id.clone();
                            let sw_name = ai_style_display_name(
                                app,
                                &app.data.prefs.ai_explanation_styles[active_style_idx],
                            );
                            app.set_status(
                                tr(
                                    app,
                                    "settings.aiStyleSwitched",
                                    "Active AI style: {name}",
                                )
                                .replace("{name}", &sw_name),
                            );
                        }
                    } else if create_new_style {
                        commit_active_ai_style_drafts(app);
                        let custom_count = app
                            .data
                            .prefs
                            .ai_explanation_styles
                            .iter()
                            .filter(|s| !s.builtin)
                            .count()
                            + 1;
                        let base_name =
                            default_style_name_fmt.replace("{n}", &custom_count.to_string());
                        active_style_idx =
                            app.data.prefs.add_ai_explanation_style(base_name, String::new());
                        active_style_id =
                            app.data.prefs.ai_explanation_styles[active_style_idx].id.clone();
                        let cr_name = ai_style_display_name(
                            app,
                            &app.data.prefs.ai_explanation_styles[active_style_idx],
                        );
                        clear_ai_style_drafts();
                        app.save();
                        app.set_status(
                            tr(app, "settings.aiStyleCreated", "Created AI style: {name}")
                                .replace("{name}", &cr_name),
                        );
                    }

                    ui.add_space(6.0);
                    egui::Frame::new()
                        .fill(crate::app::glass_input_fill(&tokens))
                        .stroke(crate::app::glass_card_stroke(&tokens))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.push_id(("ai-style-body", active_style_id.as_str()), |ui| {
                                let cur_style =
                                    app.data.prefs.ai_explanation_styles[active_style_idx].clone();
                                let cur_display_name = ai_style_display_name(app, &cur_style);
                                let default_prompt_for_id =
                                    crate::model::default_ai_explanation_style_prompt(&cur_style.id);
                                let mut style_name_typed = String::new();
                                let mut style_prompt_typed = String::new();
                                let mut dup_style_clicked = false;
                                let mut del_style_clicked = false;
                                let mut reset_style_clicked = false;
                                let mut save_style_clicked = false;

                                stacked_row(
                                    ui,
                                    tokens,
                                    &tr(app, "settings.aiStyleName", "Style name"),
                                    |ui| {
                                        let armed = ai_style_delete_armed_id()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner())
                                            .as_deref()
                                            == Some(active_style_id.as_str());
                                        let mut draft = ai_style_name_draft()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        let buf = draft
                                            .get_or_insert_with(|| cur_display_name.clone());
                                        ui.horizontal_wrapped(|ui| {
                                            let reserve = 240.0;
                                            let field_w = (ui.available_width() - reserve)
                                                .clamp(140.0, 280.0)
                                                .min(ui.available_width().max(120.0));
                                            ui.add(
                                                egui::TextEdit::singleline(buf)
                                                    .id(egui::Id::unique((
                                                        "settings-ai-style-name",
                                                        active_style_id.as_str(),
                                                    )))
                                                    .desired_width(field_w)
                                                    .hint_text(tr(
                                                        app,
                                                        "settings.aiStyleNamePlaceholder",
                                                        "e.g. Grammar focus, Etymology",
                                                    )),
                                            );
                                            style_name_typed = buf.clone();
                                            if ui
                                                .button(tr(
                                                    app,
                                                    "settings.aiProfileDuplicate",
                                                    "Duplicate",
                                                ))
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                dup_style_clicked = true;
                                            }
                                            if cur_style.builtin {
                                                let modified = !cur_style.name.trim().is_empty()
                                                    || default_prompt_for_id.is_some_and(|dp| {
                                                        cur_style.prompt.trim() != dp.trim()
                                                    });
                                                if ui
                                                    .add_enabled(
                                                        modified,
                                                        egui::Button::new(tr(
                                                            app,
                                                            "settings.aiStyleReset",
                                                            "Reset default",
                                                        )),
                                                    )
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .clicked()
                                                {
                                                    reset_style_clicked = true;
                                                }
                                            } else {
                                                let del_btn = if armed {
                                                    egui::Button::new(
                                                        egui::RichText::new(tr(
                                                            app,
                                                            "settings.aiProfileDeleteConfirm",
                                                            "Confirm delete",
                                                        ))
                                                        .color(tokens.red),
                                                    )
                                                    .stroke(egui::Stroke::new(
                                                        1.0,
                                                        tokens.red.gamma_multiply(0.75),
                                                    ))
                                                } else {
                                                    egui::Button::new(tr(
                                                        app,
                                                        "settings.aiProfileDelete",
                                                        "Delete",
                                                    ))
                                                };
                                                if ui
                                                    .add(del_btn)
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .clicked()
                                                {
                                                    del_style_clicked = true;
                                                }
                                            }
                                        });
                                        drop(draft);
                                    },
                                );

                                stacked_row(
                                    ui,
                                    tokens,
                                    &tr(app, "settings.aiInitialPrompt", "Initial prompt"),
                                    |ui| {
                                        let mut draft = ai_style_prompt_draft()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        let buf = draft
                                            .get_or_insert_with(|| cur_style.prompt.clone());
                                        ui.add(
                                            egui::TextEdit::multiline(buf)
                                                .id(egui::Id::unique((
                                                    "settings-ai-style-prompt",
                                                    active_style_id.as_str(),
                                                )))
                                                .desired_rows(4)
                                                .desired_width(ui.available_width())
                                                .hint_text(tr(
                                                    app,
                                                    "settings.aiInitialPromptPlaceholder",
                                                    "Paste instructions for the AI explainer (optional placeholders: {word}, {context}, {language}, {reply_lang})…",
                                                )),
                                        );
                                        style_prompt_typed = buf.clone();
                                        drop(draft);
                                    },
                                );
                                muted_note(
                                    ui,
                                    tokens,
                                    tr(
                                        app,
                                        "settings.aiInitialPromptHint",
                                        "Optional placeholders: {word}, {context}, {language}, {reply_lang}. Plain instructions work without placeholders too.",
                                    ),
                                );
                                ui.add_space(6.0);
                                if ui
                                    .button(app.t("editBook.save"))
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    save_style_clicked = true;
                                }

                                if dup_style_clicked {
                                    commit_active_ai_style_drafts(app);
                                    let src_idx = app.data.prefs.ensure_ai_explanation_styles();
                                    let src = app.data.prefs.ai_explanation_styles[src_idx].clone();
                                    let src_name = ai_style_display_name(app, &src);
                                    let new_idx = app.data.prefs.add_ai_explanation_style(
                                        format!("{src_name} 2"),
                                        src.prompt,
                                    );
                                    let new_name = ai_style_display_name(
                                        app,
                                        &app.data.prefs.ai_explanation_styles[new_idx],
                                    );
                                    clear_ai_style_drafts();
                                    app.save();
                                    app.set_status(
                                        tr(
                                            app,
                                            "settings.aiStyleCreated",
                                            "Created AI style: {name}",
                                        )
                                        .replace("{name}", &new_name),
                                    );
                                    ui.ctx().request_repaint();
                                } else if reset_style_clicked {
                                    if app
                                        .data
                                        .prefs
                                        .reset_ai_explanation_style_to_default(&active_style_id)
                                    {
                                        clear_ai_style_drafts();
                                        app.save();
                                        app.set_status(tr(
                                            app,
                                            "settings.aiStyleResetDone",
                                            "Restored default prompt.",
                                        ));
                                        ui.ctx().request_repaint();
                                    }
                                } else if del_style_clicked {
                                    let is_blank = cur_style.prompt.trim().is_empty();
                                    let mut armed_guard = ai_style_delete_armed_id()
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner());
                                    if is_blank
                                        || armed_guard.as_deref()
                                            == Some(active_style_id.as_str())
                                    {
                                        *armed_guard = None;
                                        drop(armed_guard);
                                        if app
                                            .data
                                            .prefs
                                            .delete_ai_explanation_style(&active_style_id)
                                        {
                                            clear_ai_style_drafts();
                                            app.save();
                                            app.set_status(
                                                tr(
                                                    app,
                                                    "settings.aiStyleDeleted",
                                                    "Deleted AI style: {name}",
                                                )
                                                .replace("{name}", &cur_display_name),
                                            );
                                            ui.ctx().request_repaint();
                                        }
                                    } else {
                                        *armed_guard = Some(active_style_id.clone());
                                    }
                                } else if save_style_clicked {
                                    let idx = app.data.prefs.ensure_ai_explanation_styles();
                                    let localized_default = ai_style_display_name(
                                        app,
                                        &crate::model::AiExplanationStyle {
                                            id: cur_style.id.clone(),
                                            name: String::new(),
                                            prompt: String::new(),
                                            builtin: cur_style.builtin,
                                        },
                                    );
                                    let trimmed = style_name_typed.trim().to_string();
                                    let stored_name = if cur_style.builtin
                                        && (trimmed.is_empty() || trimmed == localized_default)
                                    {
                                        String::new()
                                    } else if trimmed.is_empty() {
                                        cur_display_name
                                    } else {
                                        trimmed
                                    };
                                    let s = &mut app.data.prefs.ai_explanation_styles[idx];
                                    s.name = stored_name;
                                    s.prompt = style_prompt_typed;
                                    clear_ai_style_drafts();
                                    app.save();
                                    app.set_status(tr(
                                        app,
                                        "settings.aiStyleSaved",
                                        "AI explanation style saved.",
                                    ));
                                }
                            });
                        });

                    ui.add_space(8.0);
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
                    ui.add_space(4.0);
                    muted_note(ui, tokens, app.t("settings.aiExplanationsHint"));
                }
            });

            // --- Translator -----------------------------------------------------------
            maybe_scroll(ui, "translator");
            section_card(ui, tokens, &app.t("settings.translatorEyebrow"), false, |ui| {
                let offline_engine = crate::offline_translator::engine_display_name();
                let off_lbl = app
                    .t_or(
                        "settings.translationProviderOfflineEngine",
                        "Offline ({engine})",
                    )
                    .replace("{engine}", offline_engine);

                // Provider: immediate-save ComboBox, like theme/SRS above.
                label_row(ui, tokens, &app.t("settings.translationProvider"), |ui| {
                    let current = app.data.prefs.translation_provider.clone();
                    let google_lbl = app.t("settings.translationProviderGoogle");
                    let deepl_lbl = app.t("settings.translationProviderDeepL");
                    let lm_lbl = app.t("settings.translationProviderLmStudio");
                    let selected_label = match current.as_str() {
                        "deepl" => deepl_lbl.as_str(),
                        "lmstudio" => lm_lbl.as_str(),
                        "offline" | "argos" => off_lbl.as_str(),
                        "google" => google_lbl.as_str(),
                        other => other,
                    };
                    let mut chosen: Option<String> = None;
                    egui::ComboBox::from_id_salt("settings-translation-provider")
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for (code, label) in [
                                ("google", google_lbl.as_str()),
                                ("deepl", deepl_lbl.as_str()),
                                ("lmstudio", lm_lbl.as_str()),
                                ("offline", off_lbl.as_str()),
                            ] {
                                let is_cur = current == code
                                    || (code == "offline" && current == "argos");
                                if ui.selectable_label(is_cur, label).clicked() {
                                    chosen = Some(code.to_string());
                                }
                            }
                        });
                    if let Some(code) = chosen {
                        if code != app.data.prefs.translation_provider {
                            if code == "offline" {
                                app.data.prefs.offline_translator = true;
                            }
                            app.data.prefs.translation_provider = code;
                            app.save();
                        }
                    }
                });
                label_row(ui, tokens, &app.t("settings.autoTranslate"), |ui| {
                    let r = ui.checkbox(&mut app.data.prefs.auto_translate_words, "");
                    if r.changed() {
                        app.save();
                    }
                });
                muted_note(ui, tokens, app.t("settings.autoTranslateHint"));

                label_row(ui, tokens, &app.t("settings.offlineTranslator"), |ui| {
                    let mut enabled = app.data.prefs.offline_translator;
                    if ui.checkbox(&mut enabled, "").changed() {
                        app.data.prefs.offline_translator = enabled;
                        if !enabled {
                            app.data.prefs.argos_as_dict = false;
                        }
                        app.save();
                    }
                });
                let offline_hint = if cfg!(target_os = "android") {
                    app.t_or(
                        "settings.offlineTranslatorHintAndroid",
                        "Enables local Mozilla Firefox Translations (Bergamot) for words and full sentences. Runs fully offline after downloading language packs (~25–42 MB per pair).",
                    )
                } else {
                    app.t("settings.offlineTranslatorHint")
                };
                muted_note(ui, tokens, offline_hint);

                label_row(ui, tokens, &app.t("settings.argosAsDict"), |ui| {
                    let enabled = app.data.prefs.offline_translator
                        && matches!(
                            app.data.prefs.translation_provider.as_str(),
                            "offline" | "argos"
                        );
                    let mut value = app.data.prefs.argos_as_dict;
                    if ui
                        .add_enabled(enabled, egui::Checkbox::new(&mut value, ""))
                        .changed()
                    {
                        app.data.prefs.argos_as_dict = value;
                        app.save();
                    }
                });
                muted_note(ui, tokens, app.t("settings.argosAsDictHint"));

                // --- Offline language packs (Argos on desktop, Bergamot on Android) ---
                {
                    static PACK_DL_RX: OnceLock<
                        Mutex<Option<mpsc::Receiver<Result<String, String>>>>,
                    > = OnceLock::new();
                    static PACK_FROM: OnceLock<Mutex<String>> = OnceLock::new();
                    static PACK_TO: OnceLock<Mutex<String>> = OnceLock::new();
                    let dl_slot = PACK_DL_RX.get_or_init(|| Mutex::new(None));
                    let active_src = crate::offline_translator::norm_argos_lang(
                        &crate::model::effective_learning_language(&app.data.prefs),
                    );
                    let active_tgt =
                        crate::offline_translator::norm_argos_lang(&app.data.prefs.locale);
                    let from_slot = PACK_FROM.get_or_init(|| {
                        let init = if !active_src.is_empty() && active_src != active_tgt {
                            active_src.clone()
                        } else {
                            "de".to_string()
                        };
                        Mutex::new(init)
                    });
                    let to_slot = PACK_TO.get_or_init(|| {
                        let init = if !active_tgt.is_empty() && active_src != active_tgt {
                            active_tgt.clone()
                        } else {
                            "en".to_string()
                        };
                        Mutex::new(init)
                    });
                    let mut dl_done: Option<(bool, String)> = None;
                    let mut dl_busy = false;
                    {
                        let mut g = dl_slot.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(rx) = g.as_ref() {
                            match rx.try_recv() {
                                Ok(Ok(msg)) => {
                                    *g = None;
                                    dl_done = Some((true, msg));
                                }
                                Ok(Err(msg)) => {
                                    *g = None;
                                    dl_done = Some((false, msg));
                                }
                                Err(mpsc::TryRecvError::Disconnected) => *g = None,
                                Err(mpsc::TryRecvError::Empty) => dl_busy = true,
                            }
                        }
                    }
                    if let Some((ok, msg)) = dl_done {
                        if ok {
                            app.data.prefs.offline_translator = true;
                            app.save();
                        }
                        app.set_status(msg);
                    }
                    if dl_busy {
                        ui.ctx().request_repaint_after_secs(0.2);
                    }

                    let offline_only = app.data.prefs.offline_only;
                    let mut install_request: Option<(String, String)> = None;

                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(
                            app.t_or(
                                "settings.offlinePacksHeadingEngine",
                                "Offline Language Packs ({engine})",
                            )
                            .replace("{engine}", offline_engine),
                        )
                        .small()
                        .strong()
                        .color(tokens.ink),
                    );
                    if cfg!(target_os = "android") {
                        muted_note(
                            ui,
                            tokens,
                            app.t_or(
                                "settings.offlinePacksSubtitleAndroid",
                                "Mozilla Firefox Translations (Bergamot), ~25–42 MB per pair, runs locally offline.",
                            ),
                        );
                    }

                    // 1-tap active learning ↔ native language pair quick install
                    if !active_src.is_empty()
                        && !active_tgt.is_empty()
                        && active_src != active_tgt
                    {
                        let fwd_ready = crate::offline_translator::has_pack_or_pivot(
                            &active_src,
                            &active_tgt,
                        );
                        let rev_ready = crate::offline_translator::has_pack_or_pivot(
                            &active_tgt,
                            &active_src,
                        );
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if fwd_ready && rev_ready {
                                ui.label(
                                    egui::RichText::new(
                                        app.t_or(
                                            "settings.offlineActivePairReadyBoth",
                                            "Active pair {from}↔{to} installed",
                                        )
                                        .replace("{from}", &active_src)
                                        .replace("{to}", &active_tgt),
                                    )
                                    .small()
                                    .strong()
                                    .color(tokens.green),
                                );
                            } else {
                                if fwd_ready {
                                    ui.label(
                                        egui::RichText::new(
                                            app.t_or(
                                                "settings.offlineActivePairReady",
                                                "Active pair {from}→{to} ready",
                                            )
                                            .replace("{from}", &active_src)
                                            .replace("{to}", &active_tgt),
                                        )
                                        .small()
                                        .strong()
                                        .color(tokens.green),
                                    );
                                } else if !dl_busy {
                                    let btn_lbl = app
                                        .t_or(
                                            "settings.offlineInstallActivePair",
                                            "Install {from}→{to}",
                                        )
                                        .replace("{from}", &active_src)
                                        .replace("{to}", &active_tgt);
                                    if ui
                                        .add_enabled(
                                            !offline_only,
                                            egui::Button::new(
                                                egui::RichText::new(btn_lbl)
                                                    .strong()
                                                    .color(tokens.accent_ink),
                                            )
                                            .fill(tokens.accent)
                                            .min_size(egui::vec2(
                                                0.0,
                                                if cfg!(target_os = "android") { 38.0 } else { 34.0 },
                                            )),
                                        )
                                        .clicked()
                                    {
                                        install_request =
                                            Some((active_src.clone(), active_tgt.clone()));
                                    }
                                }
                                if !rev_ready && !dl_busy {
                                    let rev_lbl = app
                                        .t_or(
                                            "settings.offlineInstallActivePair",
                                            "Install {from}→{to}",
                                        )
                                        .replace("{from}", &active_tgt)
                                        .replace("{to}", &active_src);
                                    if ui
                                        .add_enabled(
                                            !offline_only,
                                            egui::Button::new(rev_lbl).min_size(egui::vec2(
                                                0.0,
                                                if cfg!(target_os = "android") { 38.0 } else { 34.0 },
                                            )),
                                        )
                                        .clicked()
                                    {
                                        install_request =
                                            Some((active_tgt.clone(), active_src.clone()));
                                    }
                                }
                            }
                        });
                    }

                    // Installed packs list
                    ui.add_space(4.0);
                    let packs = crate::offline_translator::installed_packs();
                    if packs.is_empty() {
                        muted_note(ui, tokens, app.t("settings.offlinePacksEmpty"));
                    } else {
                        let mut del_pair: Option<(String, String)> = None;
                        ui.horizontal_wrapped(|ui| {
                            for pack in &packs {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{}→{} ({})",
                                            pack.from, pack.to, pack.tokenizer
                                        ))
                                        .small()
                                        .color(tokens.ink),
                                    );
                                    if ui
                                        .add_enabled(
                                            !dl_busy,
                                            egui::Button::new(app.t("vocab.btnDelete")).min_size(
                                                egui::vec2(
                                                    0.0,
                                                    if cfg!(target_os = "android") {
                                                        38.0
                                                    } else {
                                                        0.0
                                                    },
                                                ),
                                            ),
                                        )
                                        .clicked()
                                    {
                                        del_pair = Some((pack.from.clone(), pack.to.clone()));
                                    }
                                });
                            }
                        });
                        if let Some((f, t)) = del_pair {
                            match crate::offline_translator::delete_pack(&f, &t) {
                                Ok(()) => app.set_status(
                                    app.t("settings.offlinePackDeleted")
                                        .replace("{from}", &f)
                                        .replace("{to}", &t),
                                ),
                                Err(e) => app.set_status(
                                    app.t("settings.offlinePackDeleteFailed")
                                        .replace("{error}", &e),
                                ),
                            }
                        }
                    }

                    // Download any language pair picker
                    ui.add_space(4.0);
                    let mut picker_langs: Vec<String> = OFFLINE_PAIR_LANGS
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect();
                    for extra in [&active_src, &active_tgt] {
                        if !extra.is_empty() && !picker_langs.iter().any(|c| c == extra) {
                            picker_langs.push(extra.clone());
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        let mut from_code = from_slot
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        let mut to_code = to_slot
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();

                        let mut picked_from: Option<String> = None;
                        egui::ComboBox::from_id_salt("settings-pack-from-combo")
                            .selected_text(offline_lang_label(&from_code))
                            .width(126.0)
                            .show_ui(ui, |ui| {
                                for code in &picker_langs {
                                    if ui
                                        .selectable_label(
                                            from_code == *code,
                                            offline_lang_label(code),
                                        )
                                        .clicked()
                                    {
                                        picked_from = Some(code.clone());
                                    }
                                }
                            });
                        if let Some(code) = picked_from {
                            from_code = code.clone();
                            *from_slot.lock().unwrap_or_else(|e| e.into_inner()) = code;
                        }

                        ui.label("→");

                        let mut picked_to: Option<String> = None;
                        egui::ComboBox::from_id_salt("settings-pack-to-combo")
                            .selected_text(offline_lang_label(&to_code))
                            .width(126.0)
                            .show_ui(ui, |ui| {
                                for code in &picker_langs {
                                    if ui
                                        .selectable_label(
                                            to_code == *code,
                                            offline_lang_label(code),
                                        )
                                        .clicked()
                                    {
                                        picked_to = Some(code.clone());
                                    }
                                }
                            });
                        if let Some(code) = picked_to {
                            to_code = code.clone();
                            *to_slot.lock().unwrap_or_else(|e| e.into_inner()) = code;
                        }

                        if dl_busy {
                            ui.spinner();
                            ui.label(app.t("settings.offlinePackDownloading"));
                        } else {
                            let valid_pair = !from_code.is_empty()
                                && !to_code.is_empty()
                                && from_code != to_code;
                            if ui
                                .add_enabled(
                                    valid_pair && !offline_only,
                                    egui::Button::new(app.t("settings.offlinePackDownload"))
                                        .min_size(egui::vec2(
                                            0.0,
                                            if cfg!(target_os = "android") { 38.0 } else { 30.0 },
                                        )),
                                )
                                .clicked()
                            {
                                install_request = Some((from_code, to_code));
                            }
                        }
                    });

                    if offline_only {
                        ui.add_space(2.0);
                        muted_note(
                            ui,
                            tokens,
                            app.t_or(
                                "settings.offlinePackDownloadBlockedOffline",
                                "Disable Offline-only mode in Privacy to download new language packs.",
                            ),
                        );
                    }

                    if let Some((fc, tc)) = install_request {
                        let (tx, rx) = mpsc::channel();
                        *dl_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
                        let msg_installed = app.t("settings.offlinePackInstalled");
                        let msg_exists = app.t("settings.offlinePackAlreadyInstalled");
                        let msg_fail = app.t("settings.offlinePackInstallFailed");
                        std::thread::spawn(move || {
                            let res = match crate::offline_translator::install_pair(&fc, &tc) {
                                Ok(true) => Ok(msg_installed
                                    .replace("{from}", &fc)
                                    .replace("{to}", &tc)),
                                Ok(false) => Ok(msg_exists
                                    .replace("{from}", &fc)
                                    .replace("{to}", &tc)),
                                Err(e) => Err(msg_fail.replace("{error}", &e)),
                            };
                            let _ = tx.send(res);
                        });
                        ui.ctx().request_repaint_after_secs(0.15);
                    }
                }
                // Show provider-specific fields only for the active provider.
                let is_deepl = app.data.prefs.translation_provider == "deepl";
                let is_lmstudio = app.data.prefs.translation_provider == "lmstudio";
                let mut deepl_key_typed = String::new();
                let mut lm_endpoint_typed = String::new();
                let mut lm_model_typed = String::new();
                let mut tx_save_enter = false;
                if is_deepl {
                    label_row(ui, tokens, &app.t("settings.deeplApiKey"), |ui| {
                        let show_id = egui::Id::unique("settings-deepl-key-visible");
                        let mut show_key = ui
                            .ctx()
                            .data(|d| d.get_temp::<bool>(show_id))
                            .unwrap_or(false);
                        let mut draft = deepl_api_key_draft()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let buf = draft.get_or_insert_with(|| app.data.prefs.deepl_api_key.clone());
                        ui.horizontal_wrapped(|ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(buf)
                                    .id(egui::Id::unique("settings-deepl-apikey"))
                                    .desired_width((ui.available_width() - 72.0).clamp(120.0, 320.0))
                                    .password(!show_key)
                                    .hint_text(app.t("settings.deeplApiKeyPlaceholder")),
                            );
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                tx_save_enter = true;
                            }
                            let show_lbl = if show_key {
                                app.t("vocab.reviewHide")
                            } else {
                                app.t("vocab.reviewShow")
                            };
                            if ui.button(show_lbl).clicked() {
                                show_key = !show_key;
                                ui.ctx().data_mut(|d| d.insert_temp(show_id, show_key));
                            }
                        });
                        deepl_key_typed = buf.clone();
                        drop(draft);
                    });
                }
                if is_lmstudio {
                    stacked_row(ui, tokens, &app.t("settings.lmStudioEndpoint"), |ui| {
                        #[cfg(not(target_os = "android"))]
                        let (local_scanning, local_scanned, local_found) =
                            poll_local_endpoints_scan(ui.ctx());
                        #[cfg(not(target_os = "android"))]
                        let detect_lbl = if local_scanning {
                            tr(app, "settings.aiDetectLocalScanning", "Scanning…")
                        } else {
                            tr(app, "settings.aiDetectLocal", "Detect local")
                        };
                        #[cfg(not(target_os = "android"))]
                        let detect_tip = tr(
                            app,
                            "settings.aiDetectLocalTooltip",
                            "Scan 127.0.0.1 for running Ollama, LM Studio, llama-server, Unsloth Studio, vLLM, and similar OpenAI-compatible servers",
                        );
                        let mut draft = lmstudio_endpoint_draft()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let buf =
                            draft.get_or_insert_with(|| app.data.prefs.lmstudio_endpoint.clone());
                        #[cfg(not(target_os = "android"))]
                        let mut trigger_scan = false;
                        ui.horizontal_wrapped(|ui| {
                            let reserve = if cfg!(target_os = "android") {
                                0.0
                            } else {
                                140.0
                            };
                            let field_w = (ui.available_width() - reserve).clamp(140.0, 500.0);
                            let r = ui.add(
                                egui::TextEdit::singleline(buf)
                                    .id(egui::Id::unique("settings-lmstudio-endpoint"))
                                    .desired_width(field_w)
                                    .hint_text(if cfg!(target_os = "android") {
                                        "http://192.168.x.x:1234/v1"
                                    } else {
                                        "http://127.0.0.1:1234/v1/chat/completions"
                                    }),
                            );
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                tx_save_enter = true;
                            }
                            #[cfg(not(target_os = "android"))]
                            if ui
                                .add_enabled(!local_scanning, egui::Button::new(detect_lbl))
                                .on_hover_text(detect_tip)
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                trigger_scan = true;
                            }
                        });
                        lm_endpoint_typed = buf.clone();
                        drop(draft);
                        #[cfg(target_os = "android")]
                        {
                            ui.add_space(3.0);
                            muted_note(
                                ui,
                                tokens,
                                tr(
                                    app,
                                    "settings.lmStudioLanHint",
                                    "Enter your desktop PC's Wi-Fi LAN IP (e.g. http://192.168.x.x:1234/v1 for LM Studio or http://192.168.x.x:11434/v1 for Ollama).",
                                ),
                            );
                        }
                        #[cfg(not(target_os = "android"))]
                        {
                            if trigger_scan {
                                start_local_endpoints_scan(ui.ctx());
                            }
                            if local_scanned && !local_scanning {
                                ui.add_space(4.0);
                                if local_found.is_empty() {
                                    muted_note(
                                        ui,
                                        tokens,
                                        tr(
                                            app,
                                            "settings.aiDetectLocalNone",
                                            "No local OpenAI-compatible servers detected on 127.0.0.1 (checked Ollama, LM Studio, llama-server, Unsloth Studio, vLLM, KoboldCpp, Jan, GPT4All).",
                                        ),
                                    );
                                } else {
                                    let needs_key_lbl = tr(
                                        app,
                                        "settings.aiDetectLocalNeedsKey",
                                        "API key required",
                                    );
                                    let mut picked_local: Option<DetectedLocalEndpoint> = None;
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                                        for item in &local_found {
                                            let chip =
                                                format_local_endpoint_chip(item, &needs_key_lbl);
                                            let tip =
                                                local_endpoint_hover_text(item, &needs_key_lbl);
                                            if ui
                                                .button(chip)
                                                .on_hover_text(tip)
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                picked_local = Some(item.clone());
                                            }
                                        }
                                    });
                                    if let Some(picked) = picked_local {
                                        *lmstudio_endpoint_draft()
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner()) =
                                            Some(picked.endpoint.clone());
                                        lm_endpoint_typed = picked.endpoint.clone();
                                        app.data.prefs.lmstudio_endpoint = picked.endpoint;
                                        if !picked.models.is_empty() {
                                            let first_model = picked.models[0].clone();
                                            *lmstudio_model_draft()
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner()) =
                                                Some(first_model.clone());
                                            lm_model_typed = first_model.clone();
                                            app.data.prefs.lmstudio_model = first_model;
                                        }
                                        app.save();
                                        app.set_status(app.t("settings.translatorSaved"));
                                    }
                                }
                            }
                        }
                    });
                    stacked_row(
                        ui,
                        tokens,
                        &tr(app, "settings.lmStudioModel", "LM Studio model"),
                        |ui| {
                            let mut draft = lmstudio_model_draft()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let buf = draft
                                .get_or_insert_with(|| app.data.prefs.lmstudio_model.clone());
                            let r = ui.add(
                                egui::TextEdit::singleline(buf)
                                    .id(egui::Id::unique("settings-lmstudio-model"))
                                    .desired_width(ui.available_width().clamp(140.0, 440.0))
                                    .hint_text(tr(
                                        app,
                                        "settings.lmStudioModelPlaceholder",
                                        "local-model",
                                    )),
                            );
                            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                tx_save_enter = true;
                            }
                            lm_model_typed = buf.clone();
                            drop(draft);
                        },
                    );
                }
                if (is_deepl || is_lmstudio)
                    && (ui.button(app.t("editBook.save")).clicked() || tx_save_enter)
                {
                    if is_deepl {
                        app.data.prefs.deepl_api_key = deepl_key_typed;
                    }
                    if is_lmstudio {
                        app.data.prefs.lmstudio_endpoint = lm_endpoint_typed;
                        app.data.prefs.lmstudio_model = lm_model_typed;
                    }
                    app.save();
                    app.set_status(app.t("settings.translatorSaved"));
                }
            });

            // --- Privacy and network --------------------------------------------------
            section_card(
                ui,
                tokens,
                &tr(app, "settings.privacyHeading", "Privacy and network"),
                false,
                |ui| {
                    let disclosure = app
                        .t("settings.privacyDisclosure")
                        .replace("<strong>", "")
                        .replace("</strong>", "");
                    muted_note(ui, tokens, disclosure);
                    ui.add_space(6.0);
                    label_row(
                        ui,
                        tokens,
                        &tr(
                            app,
                            "settings.privacyOfflinePreset",
                            "Offline privacy mode",
                        ),
                        |ui| {
                            let mut off = app.data.prefs.offline_only;
                            if toggle_switch(ui, &tokens, &mut off).changed() {
                                app.data.prefs.offline_only = off;
                                app.data.prefs.privacy_choice_made = true;
                                if off {
                                    app.data.prefs.auto_translate_words = false;
                                    app.data.prefs.use_edge_tts = false;
                                    app.data.prefs.tts_engine = "system".to_string();
                                    app.data.prefs.auto_tts_on_word_focus = false;
                                    app.data.prefs.auto_tts_on_flashcard_open = false;
                                    app.data.prefs.ai_explanation_auto_trigger = false;
                                    app.data.prefs.disable_update_check = true;
                                } else {
                                    app.data.prefs.auto_translate_words = true;
                                    app.data.prefs.use_edge_tts = true;
                                    if app.data.prefs.tts_engine == "system"
                                        && !cfg!(target_os = "android")
                                    {
                                        app.data.prefs.tts_engine = "edge".to_string();
                                    }
                                    app.data.prefs.auto_tts_on_word_focus = true;
                                    app.data.prefs.auto_tts_on_flashcard_open = true;
                                    app.data.prefs.disable_update_check = false;
                                }
                                crate::app::sync_ocr_runtime_prefs(&app.data.prefs);
                                app.save();
                                app.set_status(if off {
                                    app.privacy_offline_applied_msg()
                                } else {
                                    tr(
                                        app,
                                        "toast.privacyOnlineConfirmed",
                                        "Online features enabled.",
                                    )
                                });
                            }
                        },
                    );
                    muted_note(
                        ui,
                        tokens,
                        tr(
                            app,
                            "settings.privacyOfflineToggleHint",
                            "When enabled, disables automatic online translation, Edge TTS, automatic speech, AI auto-explanations, and update checks. Turn off to restore online features.",
                        ),
                    );
                },
            );

            // --- OCR & Scanned Documents (desktop & Android) -------------------------
            maybe_scroll(ui, "ocr");
            #[cfg(not(target_os = "android"))]
            section_card(
                ui,
                tokens,
                &tr(app, "settings.ocrHeadingDesktop", "OCR & Scanned Documents"),
                false,
                |ui| {
                    static DESKTOP_OCR_DL_RX: OnceLock<
                        Mutex<Option<(String, mpsc::Receiver<Result<String, String>>)>>,
                    > = OnceLock::new();
                    static DESKTOP_OCR_DEL_RX: OnceLock<
                        Mutex<Option<mpsc::Receiver<Result<String, String>>>>,
                    > = OnceLock::new();
                    static DESKTOP_GPU_PROBE_RX: OnceLock<
                        Mutex<Option<mpsc::Receiver<Result<(String, String), String>>>>,
                    > = OnceLock::new();
                    static DESKTOP_GPU_STATUS_LABEL: OnceLock<Mutex<Option<String>>> =
                        OnceLock::new();

                    let dl_slot = DESKTOP_OCR_DL_RX.get_or_init(|| Mutex::new(None));
                    let del_slot = DESKTOP_OCR_DEL_RX.get_or_init(|| Mutex::new(None));
                    let gpu_rx_slot = DESKTOP_GPU_PROBE_RX.get_or_init(|| Mutex::new(None));
                    let gpu_label_slot =
                        DESKTOP_GPU_STATUS_LABEL.get_or_init(|| Mutex::new(None));

                    let mut dl_done: Option<String> = None;
                    let mut dl_active_id: Option<String> = None;
                    {
                        let mut g = dl_slot.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some((active_id, rx)) = g.as_ref() {
                            match rx.try_recv() {
                                Ok(Ok(msg)) | Ok(Err(msg)) => {
                                    *g = None;
                                    dl_done = Some(msg);
                                }
                                Err(mpsc::TryRecvError::Disconnected) => *g = None,
                                Err(mpsc::TryRecvError::Empty) => {
                                    dl_active_id = Some(active_id.clone());
                                }
                            }
                        }
                    }
                    if let Some(msg) = dl_done {
                        app.set_status(msg);
                    }

                    let mut del_done: Option<String> = None;
                    let mut del_busy = false;
                    {
                        let mut g = del_slot.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(rx) = g.as_ref() {
                            match rx.try_recv() {
                                Ok(Ok(msg)) | Ok(Err(msg)) => {
                                    *g = None;
                                    del_done = Some(msg);
                                }
                                Err(mpsc::TryRecvError::Disconnected) => *g = None,
                                Err(mpsc::TryRecvError::Empty) => del_busy = true,
                            }
                        }
                    }
                    if let Some(msg) = del_done {
                        app.set_status(msg);
                    }

                    let mut gpu_probing = false;
                    {
                        let mut g = gpu_rx_slot.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(rx) = g.as_ref() {
                            match rx.try_recv() {
                                Ok(res) => {
                                    *g = None;
                                    let text = match res {
                                        Ok((status, provider)) if status == "ready" => tr(
                                            app,
                                            "settings.ocrGpuStatusReady",
                                            "GPU acceleration ready ({provider})",
                                        )
                                        .replace("{provider}", &provider),
                                        Ok(_) => tr(
                                            app,
                                            "settings.ocrGpuStatusUnavailable",
                                            "GPU unavailable — using CPU",
                                        ),
                                        Err(e) => format!(
                                            "{} ({e})",
                                            tr(
                                                app,
                                                "settings.ocrGpuStatusUnavailable",
                                                "GPU unavailable — using CPU",
                                            )
                                        ),
                                    };
                                    *gpu_label_slot
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner()) = Some(text);
                                }
                                Err(mpsc::TryRecvError::Disconnected) => *g = None,
                                Err(mpsc::TryRecvError::Empty) => gpu_probing = true,
                            }
                        }
                    }

                    let pack_busy = dl_active_id.is_some() || del_busy;
                    if pack_busy || gpu_probing {
                        ui.ctx().request_repaint_after_secs(0.2);
                    }

                    // Quick OCR presets at top of section: Accurate / Default / Fast
                    {
                        let cur_tier_p =
                            crate::model::normalize_ocr_model_tier(&app.data.prefs.ocr_model_tier);
                        let cur_quality_p =
                            crate::model::normalize_ocr_quality(&app.data.prefs.ocr_quality);
                        let cur_engine_p =
                            crate::model::normalize_ocr_engine(&app.data.prefs.ocr_engine);
                        let is_accurate = cur_tier_p == "medium"
                            && cur_quality_p == "high"
                            && cur_engine_p == "auto"
                            && app.data.prefs.ocr_angle
                            && app.data.prefs.ocr_layout;
                        let is_default = cur_tier_p != "medium"
                            && cur_quality_p == "balanced"
                            && cur_engine_p == "auto"
                            && !app.data.prefs.ocr_angle
                            && !app.data.prefs.ocr_layout;
                        let is_fast = cur_tier_p != "medium"
                            && cur_quality_p == "fast"
                            && cur_engine_p == "auto"
                            && !app.data.prefs.ocr_angle
                            && !app.data.prefs.ocr_layout;

                        let presets: [(&str, bool, String, String); 3] = [
                            (
                                "accurate",
                                is_accurate,
                                tr(app, "settings.ocrPresetAccurate", "Accurate"),
                                tr(
                                    app,
                                    "settings.ocrPresetAccurateDesc",
                                    "PP-OCRv6 Medium, high resolution, line rotation correction & PP-DocLayoutV4.",
                                ),
                            ),
                            (
                                "default",
                                is_default,
                                tr(app, "settings.ocrPresetDefault", "Default"),
                                tr(
                                    app,
                                    "settings.ocrPresetDefaultDesc",
                                    "Balanced speed and accuracy (PP-OCRv6 Small, balanced resolution).",
                                ),
                            ),
                            (
                                "fast",
                                is_fast,
                                tr(app, "settings.ocrPresetFast", "Fast"),
                                tr(
                                    app,
                                    "settings.ocrPresetFastDesc",
                                    "Lightest and fastest mode (PP-OCRv6 Small, fast resolution, minimal extra passes).",
                                ),
                            ),
                        ];

                        ui.label(
                            egui::RichText::new(tr(
                                app,
                                "settings.ocrPresetLabel",
                                "OCR preset",
                            ))
                            .strong()
                            .color(tokens.ink),
                        );
                        ui.add_space(4.0);
                        let mut picked_preset: Option<(&str, String)> = None;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                            for (code, active, label, desc) in &presets {
                                let fill = if *active {
                                    tokens.accent.gamma_multiply(0.22)
                                } else {
                                    crate::app::glass_control_fill(&tokens, false, false)
                                };
                                let stroke = if *active {
                                    egui::Stroke::new(1.2, tokens.accent)
                                } else {
                                    crate::app::glass_control_stroke(&tokens, false, false)
                                };
                                let text_col = tokens.ink;
                                let btn = egui::Button::new(
                                    egui::RichText::new(label)
                                        .size(13.0)
                                        .strong()
                                        .color(text_col),
                                )
                                .fill(fill)
                                .stroke(stroke)
                                .corner_radius(egui::CornerRadius::same(8))
                                .min_size(egui::vec2(96.0, 32.0));
                                if ui.add(btn).on_hover_text(desc).clicked() {
                                    picked_preset = Some((*code, label.clone()));
                                }
                            }
                        });
                        muted_note(
                            ui,
                            tokens,
                            tr(
                                app,
                                "settings.ocrPresetHint",
                                "Pick a quick profile or customize individual OCR options below.",
                            ),
                        );
                        if let Some((code, label)) = picked_preset {
                            match code {
                                "accurate" => {
                                    app.data.prefs.ocr_model_tier = "medium".to_string();
                                    app.data.prefs.ocr_quality = "high".to_string();
                                    app.data.prefs.ocr_engine = "auto".to_string();
                                    app.data.prefs.ocr_angle = true;
                                    app.data.prefs.ocr_layout = true;
                                }
                                "fast" => {
                                    app.data.prefs.ocr_model_tier = "small".to_string();
                                    app.data.prefs.ocr_quality = "fast".to_string();
                                    app.data.prefs.ocr_engine = "auto".to_string();
                                    app.data.prefs.ocr_angle = false;
                                    app.data.prefs.ocr_layout = false;
                                }
                                _ => {
                                    app.data.prefs.ocr_model_tier = "small".to_string();
                                    app.data.prefs.ocr_quality = "balanced".to_string();
                                    app.data.prefs.ocr_engine = "auto".to_string();
                                    app.data.prefs.ocr_angle = false;
                                    app.data.prefs.ocr_layout = false;
                                }
                            }
                            crate::app::sync_ocr_runtime_prefs(&app.data.prefs);
                            app.save();
                            app.set_status(
                                tr(
                                    app,
                                    "settings.ocrPresetApplied",
                                    "Applied OCR preset: {preset}",
                                )
                                .replace("{preset}", &label),
                            );
                        }
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(4.0);
                    }

                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(
                                app.t("settings.ocrEngine").replace(
                                    "{status}",
                                    &crate::import_formats::detected_ocr_status(),
                                ),
                            )
                            .small()
                            .color(tokens.muted),
                        );
                        if gpu_probing {
                            ui.spinner();
                            ui.label(
                                egui::RichText::new(tr(
                                    app,
                                    "settings.ocrGpuChecking",
                                    "Checking GPU acceleration…",
                                ))
                                .small()
                                .color(tokens.muted),
                            );
                        } else if ui
                            .button(tr(app, "settings.ocrGpuCheckBtn", "Check GPU"))
                            .clicked()
                        {
                            let (tx, rx) = mpsc::channel();
                            *gpu_rx_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
                            std::thread::spawn(move || {
                                let _ = tx.send(crate::desktop_ocr_models::probe_gpu_status());
                            });
                            ui.ctx().request_repaint_after_secs(0.15);
                        }
                    });
                    if let Some(gpu_txt) = gpu_label_slot
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                    {
                        muted_note(ui, tokens, gpu_txt);
                    }

                    ui.add_space(6.0);
                    let mut prefs_changed = false;

                    // Model tier selector (Small vs Medium)
                    let cur_tier =
                        crate::model::normalize_ocr_model_tier(&app.data.prefs.ocr_model_tier);
                    let desktop_tier = if cur_tier == "medium" { "medium" } else { "small" };
                    let tier_opts = [
                        (
                            "small",
                            tr(
                                app,
                                "settings.ocrModelSmallDesktop",
                                "PP-OCRv6 Small (bundled, fast)",
                            ),
                        ),
                        (
                            "medium",
                            tr(
                                app,
                                "settings.ocrModelMediumDesktop",
                                "PP-OCRv6 Medium (high accuracy)",
                            ),
                        ),
                    ];
                    label_row(
                        ui,
                        tokens,
                        &tr(app, "settings.ocrModelLabel", "OCR model"),
                        |ui| {
                            let selected_lbl = tier_opts
                                .iter()
                                .find(|(code, _)| *code == desktop_tier)
                                .map(|(_, l)| l.as_str())
                                .unwrap_or(tier_opts[0].1.as_str());
                            let mut next: Option<&'static str> = None;
                            egui::ComboBox::from_id_salt("settings-desktop-ocr-tier")
                                .selected_text(selected_lbl)
                                .width(280.0)
                                .show_ui(ui, |ui| {
                                    for (code, label) in &tier_opts {
                                        if ui
                                            .selectable_label(desktop_tier == *code, label)
                                            .clicked()
                                        {
                                            next = Some(*code);
                                        }
                                    }
                                });
                            if let Some(code) = next {
                                if code != app.data.prefs.ocr_model_tier {
                                    app.data.prefs.ocr_model_tier = code.to_string();
                                    prefs_changed = true;
                                }
                            }
                        },
                    );
                    if desktop_tier == "medium"
                        && !crate::desktop_ocr_models::is_pack_installed("v6_medium")
                    {
                        muted_note(
                            ui,
                            tokens,
                            tr(
                                app,
                                "settings.ocrModelMediumNotInstalled",
                                "Download PP-OCRv6 Medium below to activate it; until then the bundled Small model is used.",
                            ),
                        );
                    }

                    // Quality / resolution preset
                    let cur_quality =
                        crate::model::normalize_ocr_quality(&app.data.prefs.ocr_quality);
                    let quality_opts = [
                        (
                            "fast",
                            tr(app, "settings.ocrQualityFast", "Fast (lower resolution)"),
                        ),
                        (
                            "balanced",
                            tr(app, "settings.ocrQualityBalanced", "Balanced (default)"),
                        ),
                        (
                            "high",
                            tr(app, "settings.ocrQualityHigh", "High detail (small print)"),
                        ),
                    ];
                    label_row(
                        ui,
                        tokens,
                        &tr(app, "settings.ocrQualityLabel", "Scan quality & resolution"),
                        |ui| {
                            let selected_lbl = quality_opts
                                .iter()
                                .find(|(code, _)| *code == cur_quality)
                                .map(|(_, l)| l.as_str())
                                .unwrap_or(quality_opts[1].1.as_str());
                            let mut next: Option<&'static str> = None;
                            egui::ComboBox::from_id_salt("settings-desktop-ocr-quality")
                                .selected_text(selected_lbl)
                                .width(280.0)
                                .show_ui(ui, |ui| {
                                    for (code, label) in &quality_opts {
                                        if ui
                                            .selectable_label(cur_quality == *code, label)
                                            .clicked()
                                        {
                                            next = Some(*code);
                                        }
                                    }
                                });
                            if let Some(code) = next {
                                if code != app.data.prefs.ocr_quality {
                                    app.data.prefs.ocr_quality = code.to_string();
                                    prefs_changed = true;
                                }
                            }
                        },
                    );

                    // Compute device selector
                    let gpu_provider_name = if cfg!(windows) {
                        "DirectML"
                    } else if cfg!(target_os = "macos") {
                        "CoreML"
                    } else {
                        "WebGPU"
                    };
                    let cur_device =
                        crate::model::normalize_ocr_device(&app.data.prefs.ocr_device);
                    let device_opts = [
                        (
                            "auto",
                            tr(
                                app,
                                "settings.ocrDeviceAuto",
                                "Auto (GPU with CPU fallback)",
                            ),
                        ),
                        ("cpu", tr(app, "settings.ocrDeviceCpu", "CPU only")),
                        (
                            "gpu",
                            tr(
                                app,
                                "settings.ocrDeviceGpu",
                                "GPU acceleration ({provider})",
                            )
                            .replace("{provider}", gpu_provider_name),
                        ),
                    ];
                    label_row(
                        ui,
                        tokens,
                        &tr(app, "settings.ocrDeviceLabel", "Compute device"),
                        |ui| {
                            let selected_lbl = device_opts
                                .iter()
                                .find(|(code, _)| *code == cur_device)
                                .map(|(_, l)| l.as_str())
                                .unwrap_or(device_opts[0].1.as_str());
                            let mut next: Option<&'static str> = None;
                            egui::ComboBox::from_id_salt("settings-desktop-ocr-device")
                                .selected_text(selected_lbl)
                                .width(280.0)
                                .show_ui(ui, |ui| {
                                    for (code, label) in &device_opts {
                                        if ui
                                            .selectable_label(cur_device == *code, label)
                                            .clicked()
                                        {
                                            next = Some(*code);
                                        }
                                    }
                                });
                            if let Some(code) = next {
                                if code != app.data.prefs.ocr_device {
                                    app.data.prefs.ocr_device = code.to_string();
                                    prefs_changed = true;
                                }
                            }
                        },
                    );

                    // Engine selector (Bundled PP-OCRv6 vs System Tesseract)
                    let cur_engine =
                        crate::model::normalize_ocr_engine(&app.data.prefs.ocr_engine);
                    let engine_opts = [
                        (
                            "auto",
                            tr(app, "settings.ocrEngineAuto", "Bundled PP-OCRv6 (default)"),
                        ),
                        (
                            "tesseract",
                            tr(
                                app,
                                "settings.ocrEngineTesseract",
                                "System Tesseract (fallback)",
                            ),
                        ),
                    ];
                    label_row(
                        ui,
                        tokens,
                        &tr(app, "settings.ocrEngineChoiceLabel", "OCR engine"),
                        |ui| {
                            let selected_lbl = engine_opts
                                .iter()
                                .find(|(code, _)| *code == cur_engine)
                                .map(|(_, l)| l.as_str())
                                .unwrap_or(engine_opts[0].1.as_str());
                            let mut next: Option<&'static str> = None;
                            egui::ComboBox::from_id_salt("settings-desktop-ocr-engine")
                                .selected_text(selected_lbl)
                                .width(280.0)
                                .show_ui(ui, |ui| {
                                    for (code, label) in &engine_opts {
                                        if ui
                                            .selectable_label(cur_engine == *code, label)
                                            .clicked()
                                        {
                                            next = Some(*code);
                                        }
                                    }
                                });
                            if let Some(code) = next {
                                if code != app.data.prefs.ocr_engine {
                                    app.data.prefs.ocr_engine = code.to_string();
                                    prefs_changed = true;
                                }
                            }
                        },
                    );

                    // Text-line orientation correction (--angle)
                    label_row(
                        ui,
                        tokens,
                        &tr(app, "settings.ocrAngleLabel", "Correct rotated text lines"),
                        |ui| {
                            if ui.checkbox(&mut app.data.prefs.ocr_angle, "").changed() {
                                prefs_changed = true;
                            }
                        },
                    );
                    muted_note(
                        ui,
                        tokens,
                        tr(
                            app,
                            "settings.ocrAngleHint",
                            "Runs text-line orientation classification for tilted or upside-down scans (slightly slower).",
                        ),
                    );

                    // Optional PP-DocLayoutV4 layout analysis
                    label_row(
                        ui,
                        tokens,
                        &tr(
                            app,
                            "settings.ocrLayoutLabel",
                            "Advanced page layout (PP-DocLayoutV4)",
                        ),
                        |ui| {
                            if ui.checkbox(&mut app.data.prefs.ocr_layout, "").changed() {
                                prefs_changed = true;
                            }
                        },
                    );
                    muted_note(
                        ui,
                        tokens,
                        tr(
                            app,
                            "settings.ocrLayoutHint",
                            "Uses PP-DocLayoutV4 for multi-column magazines, footnotes, and tables (requires download below).",
                        ),
                    );

                    if prefs_changed {
                        crate::app::sync_ocr_runtime_prefs(&app.data.prefs);
                        app.save();
                    }

                    // Optional larger desktop model packs
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new(tr(
                            app,
                            "settings.ocrOptionalModelsHeading",
                            "Optional larger models (high accuracy)",
                        ))
                        .strong()
                        .color(tokens.ink),
                    );
                    muted_note(
                        ui,
                        tokens,
                        tr(
                            app,
                            "settings.ocrOptionalModelsHint",
                            "Downloaded once into your data folder and verified by SHA-256. You can switch between models anytime without deleting them.",
                        ),
                    );

                    let offline_only = app.data.prefs.offline_only;
                    if offline_only {
                        muted_note(
                            ui,
                            tokens,
                            tr(
                                app,
                                "settings.ocrPackOfflineBlocked",
                                "Disable Offline-only mode in Privacy to download OCR packs.",
                            ),
                        );
                    }
                    if del_busy {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                egui::RichText::new(tr(
                                    app,
                                    "settings.ocrPackDeleting",
                                    "Deleting OCR pack…",
                                ))
                                .small()
                                .color(tokens.muted),
                            );
                        });
                    }

                    let mut start_dl: Option<&'static crate::desktop_ocr_models::DesktopOcrPackInfo> =
                        None;
                    let mut start_del: Option<&'static crate::desktop_ocr_models::DesktopOcrPackInfo> =
                        None;
                    ui.add_space(4.0);
                    for pack in crate::desktop_ocr_models::all_packs() {
                        let installed = crate::desktop_ocr_models::is_pack_installed(pack.id);
                        let is_this_dl = dl_active_id.as_deref() == Some(pack.id);
                        let label = tr(app, pack.label_key, pack.label_fallback);
                        let desc = tr(app, pack.desc_key, pack.desc_fallback);
                        egui::Frame::new()
                            .fill(tokens.panel_strong)
                            .stroke(crate::app::glass_card_stroke(&tokens))
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{label} (~{:.0} MB)",
                                            pack.approx_mb
                                        ))
                                        .strong()
                                        .color(tokens.ink),
                                    );
                                    if installed {
                                        ui.label(
                                            egui::RichText::new(tr(
                                                app,
                                                "settings.ocrPackInstalledBadge",
                                                "Installed",
                                            ))
                                            .small()
                                            .strong()
                                            .color(tokens.green),
                                        );
                                        if ui
                                            .add_enabled(
                                                !pack_busy,
                                                egui::Button::new(app.t("vocab.btnDelete")),
                                            )
                                            .clicked()
                                        {
                                            start_del = Some(pack);
                                        }
                                    } else if is_this_dl {
                                        ui.spinner();
                                        ui.label(
                                            egui::RichText::new(tr(
                                                app,
                                                "settings.ocrPackDownloading",
                                                "Downloading OCR pack…",
                                            ))
                                            .small()
                                            .color(tokens.muted),
                                        );
                                    } else {
                                        let btn_lbl = tr(
                                            app,
                                            "settings.ocrPackDownloadSize",
                                            "Download (~{mb} MB)",
                                        )
                                        .replace("{mb}", &format!("{:.0}", pack.approx_mb));
                                        if ui
                                            .add_enabled(
                                                !pack_busy && !offline_only,
                                                egui::Button::new(btn_lbl),
                                            )
                                            .clicked()
                                        {
                                            start_dl = Some(pack);
                                        }
                                    }
                                });
                                muted_note(ui, tokens, desc);
                            });
                        ui.add_space(4.0);
                    }

                    if let Some(pack) = start_dl {
                        let (tx, rx) = mpsc::channel();
                        *dl_slot.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some((pack.id.to_string(), rx));
                        let pack_id = pack.id;
                        let pack_label = tr(app, pack.label_key, pack.label_fallback);
                        let msg_ok = tr(
                            app,
                            "settings.ocrPackInstalled",
                            "Installed OCR pack: {pack}.",
                        );
                        let msg_err = tr(
                            app,
                            "settings.ocrPackInstallFailed",
                            "OCR pack download failed: {error}",
                        );
                        std::thread::spawn(move || {
                            let res = match crate::desktop_ocr_models::download_pack(pack_id) {
                                Ok(()) => Ok(msg_ok.replace("{pack}", &pack_label)),
                                Err(e) => Err(msg_err.replace("{error}", &e)),
                            };
                            let _ = tx.send(res);
                        });
                        ui.ctx().request_repaint_after_secs(0.15);
                    } else if let Some(pack) = start_del {
                        let (tx, rx) = mpsc::channel();
                        *del_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
                        let pack_id = pack.id;
                        let pack_label = tr(app, pack.label_key, pack.label_fallback);
                        let msg_ok =
                            tr(app, "settings.ocrPackDeleted", "Deleted OCR pack: {pack}.");
                        let msg_err = tr(
                            app,
                            "settings.ocrPackDeleteFailed",
                            "Could not delete OCR pack: {error}",
                        );
                        std::thread::spawn(move || {
                            let res = match crate::desktop_ocr_models::delete_pack(pack_id) {
                                Ok(()) => Ok(msg_ok.replace("{pack}", &pack_label)),
                                Err(e) => Err(msg_err.replace("{error}", &e)),
                            };
                            let _ = tx.send(res);
                        });
                        ui.ctx().request_repaint_after_secs(0.15);
                    }
                },
            );

            #[cfg(target_os = "android")]
            section_card(
                ui,
                tokens,
                &app.t_or("settings.ocrHeadingDesktop", "OCR & Scanned Documents"),
                false,
                |ui| {
                    enum AndroidOcrJobTarget {
                        Script(&'static str, String),
                        Tier(&'static str, String),
                    }
                    static OCR_DL_RX: OnceLock<
                        Mutex<Option<(String, mpsc::Receiver<Result<String, String>>)>>,
                    > = OnceLock::new();
                    static OCR_DEL_RX: OnceLock<
                        Mutex<Option<mpsc::Receiver<Result<String, String>>>>,
                    > = OnceLock::new();
                    let dl_slot = OCR_DL_RX.get_or_init(|| Mutex::new(None));
                    let del_slot = OCR_DEL_RX.get_or_init(|| Mutex::new(None));
                    let mut dl_done: Option<String> = None;
                    let mut dl_active_id: Option<String> = None;
                    {
                        let mut g = dl_slot.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some((active_id, rx)) = g.as_ref() {
                            match rx.try_recv() {
                                Ok(Ok(msg)) | Ok(Err(msg)) => {
                                    *g = None;
                                    dl_done = Some(msg);
                                }
                                Err(mpsc::TryRecvError::Disconnected) => *g = None,
                                Err(mpsc::TryRecvError::Empty) => {
                                    dl_active_id = Some(active_id.clone());
                                }
                            }
                        }
                    }
                    if let Some(msg) = dl_done {
                        app.set_status(msg);
                    }
                    let mut del_done: Option<String> = None;
                    let mut del_busy = false;
                    {
                        let mut g = del_slot.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(rx) = g.as_ref() {
                            match rx.try_recv() {
                                Ok(Ok(msg)) | Ok(Err(msg)) => {
                                    *g = None;
                                    del_done = Some(msg);
                                }
                                Err(mpsc::TryRecvError::Disconnected) => *g = None,
                                Err(mpsc::TryRecvError::Empty) => {
                                    del_busy = true;
                                }
                            }
                        }
                    }
                    if let Some(msg) = del_done {
                        app.set_status(msg);
                    }
                    let ocr_pack_busy = dl_active_id.is_some() || del_busy;
                    if ocr_pack_busy {
                        ui.ctx().request_repaint_after_secs(0.2);
                    }

                    // Quick OCR presets at top of section: Accurate / Default / Fast
                    {
                        let cur_tier_p =
                            crate::model::normalize_ocr_model_tier(&app.data.prefs.ocr_model_tier);
                        let cur_quality_p =
                            crate::model::normalize_ocr_quality(&app.data.prefs.ocr_quality);
                        let is_accurate = cur_tier_p == "medium" && cur_quality_p == "high";
                        let is_default = matches!(cur_tier_p, "small" | "v6_small")
                            && cur_quality_p == "balanced";
                        let is_fast = cur_tier_p == "small" && cur_quality_p == "fast";

                        let presets: [(&str, bool, String, String); 3] = [
                            (
                                "accurate",
                                is_accurate,
                                app.t_or("settings.ocrPresetAccurate", "Accurate"),
                                app.t_or(
                                    "settings.ocrPresetAccurateAndroidDesc",
                                    "PP-OCRv6 Medium with high-resolution scan detail.",
                                ),
                            ),
                            (
                                "default",
                                is_default,
                                app.t_or("settings.ocrPresetDefault", "Default"),
                                app.t_or(
                                    "settings.ocrPresetDefaultDesc",
                                    "Balanced speed and accuracy.",
                                ),
                            ),
                            (
                                "fast",
                                is_fast,
                                app.t_or("settings.ocrPresetFast", "Fast"),
                                app.t_or(
                                    "settings.ocrPresetFastAndroidDesc",
                                    "Compact PP-OCRv5 Mobile with fast scan resolution.",
                                ),
                            ),
                        ];

                        ui.label(
                            egui::RichText::new(app.t_or("settings.ocrPresetLabel", "OCR preset"))
                                .strong()
                                .color(tokens.ink),
                        );
                        ui.add_space(4.0);
                        let mut picked_preset: Option<(&str, String)> = None;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                            for (code, active, label, desc) in &presets {
                                let fill = if *active {
                                    tokens.accent.gamma_multiply(0.22)
                                } else {
                                    crate::app::glass_control_fill(&tokens, false, false)
                                };
                                let stroke = if *active {
                                    egui::Stroke::new(1.2, tokens.accent)
                                } else {
                                    crate::app::glass_control_stroke(&tokens, false, false)
                                };
                                let text_col = tokens.ink;
                                let btn = egui::Button::new(
                                    egui::RichText::new(label)
                                        .size(13.0)
                                        .strong()
                                        .color(text_col),
                                )
                                .fill(fill)
                                .stroke(stroke)
                                .corner_radius(egui::CornerRadius::same(8))
                                .min_size(egui::vec2(88.0, 36.0));
                                if ui.add(btn).on_hover_text(desc).clicked() {
                                    picked_preset = Some((*code, label.clone()));
                                }
                            }
                        });
                        muted_note(
                            ui,
                            tokens,
                            app.t_or(
                                "settings.ocrPresetHint",
                                "Pick a quick profile or customize individual OCR options below.",
                            ),
                        );
                        if let Some((code, label)) = picked_preset {
                            match code {
                                "accurate" => {
                                    app.data.prefs.ocr_model_tier = "medium".to_string();
                                    app.data.prefs.ocr_quality = "high".to_string();
                                }
                                "fast" => {
                                    app.data.prefs.ocr_model_tier = "small".to_string();
                                    app.data.prefs.ocr_quality = "fast".to_string();
                                }
                                _ => {
                                    app.data.prefs.ocr_model_tier = if crate::android_ocr::is_tier_pack_installed("v6_small") {
                                        "v6_small".to_string()
                                    } else {
                                        "small".to_string()
                                    };
                                    app.data.prefs.ocr_quality = "balanced".to_string();
                                }
                            }
                            crate::app::sync_ocr_runtime_prefs(&app.data.prefs);
                            app.save();
                            app.set_status(
                                app.t_or(
                                    "settings.ocrPresetApplied",
                                    "Applied OCR preset: {preset}",
                                )
                                .replace("{preset}", &label),
                            );
                        }
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(4.0);
                    }

                    muted_note(
                        ui,
                        tokens,
                        app.t("settings.ocrEngine")
                            .replace("{status}", &crate::android_ocr::status_label()),
                    );
                    muted_note(
                        ui,
                        tokens,
                        app.t_or(
                            "settings.androidOcrHint",
                            "Recognizes text in scanned PDFs and photos directly on your device. Language packs (~6–10 MB each) auto-download on first import when online.",
                        ),
                    );

                    ui.add_space(6.0);
                    let mut ocr_prefs_changed = false;
                    let cur_tier =
                        crate::model::normalize_ocr_model_tier(&app.data.prefs.ocr_model_tier);
                    let tier_opts = [
                        (
                            "small",
                            app.t_or(
                                "settings.ocrModelCompactAndroid",
                                "Compact — PP-OCRv5 Mobile (~6–10 MB per script)",
                            ),
                        ),
                        (
                            "v6_small",
                            app.t_or(
                                "settings.ocrModelV6SmallAndroid",
                                "Universal — PP-OCRv6 Small (~15 MB, 50 languages)",
                            ),
                        ),
                        (
                            "medium",
                            app.t_or(
                                "settings.ocrModelV6MediumAndroid",
                                "High accuracy — PP-OCRv6 Medium (~66 MB, 50 languages)",
                            ),
                        ),
                    ];
                    stacked_row(
                        ui,
                        tokens,
                        &app.t_or("settings.ocrModelLabel", "OCR model"),
                        |ui| {
                            let selected_lbl = tier_opts
                                .iter()
                                .find(|(code, _)| *code == cur_tier)
                                .map(|(_, l)| l.as_str())
                                .unwrap_or(tier_opts[0].1.as_str());
                            let mut next: Option<&'static str> = None;
                            egui::ComboBox::from_id_salt("settings-android-ocr-tier")
                                .selected_text(selected_lbl)
                                .width(ui.available_width().min(360.0))
                                .show_ui(ui, |ui| {
                                    for (code, label) in &tier_opts {
                                        if ui.selectable_label(cur_tier == *code, label).clicked() {
                                            next = Some(*code);
                                        }
                                    }
                                });
                            if let Some(code) = next {
                                if code != app.data.prefs.ocr_model_tier {
                                    app.data.prefs.ocr_model_tier = code.to_string();
                                    ocr_prefs_changed = true;
                                }
                            }
                        },
                    );
                    if (cur_tier == "v6_small"
                        && !crate::android_ocr::is_tier_pack_installed("v6_small"))
                        || (cur_tier == "medium"
                            && !crate::android_ocr::is_tier_pack_installed("v6_medium"))
                    {
                        muted_note(
                            ui,
                            tokens,
                            app.t_or(
                                "settings.ocrModelAndroidNotInstalled",
                                "Download this PP-OCRv6 model below to use it; until then compact PP-OCRv5 packs are used.",
                            ),
                        );
                    }

                    let cur_quality =
                        crate::model::normalize_ocr_quality(&app.data.prefs.ocr_quality);
                    let quality_opts = [
                        (
                            "fast",
                            app.t_or("settings.ocrQualityFast", "Fast (lower resolution)"),
                        ),
                        (
                            "balanced",
                            app.t_or("settings.ocrQualityBalanced", "Balanced (default)"),
                        ),
                        (
                            "high",
                            app.t_or("settings.ocrQualityHigh", "High detail (small print)"),
                        ),
                    ];
                    stacked_row(
                        ui,
                        tokens,
                        &app.t_or("settings.ocrQualityLabel", "Scan quality & resolution"),
                        |ui| {
                            let selected_lbl = quality_opts
                                .iter()
                                .find(|(code, _)| *code == cur_quality)
                                .map(|(_, l)| l.as_str())
                                .unwrap_or(quality_opts[1].1.as_str());
                            let mut next: Option<&'static str> = None;
                            egui::ComboBox::from_id_salt("settings-android-ocr-quality")
                                .selected_text(selected_lbl)
                                .width(ui.available_width().min(360.0))
                                .show_ui(ui, |ui| {
                                    for (code, label) in &quality_opts {
                                        if ui
                                            .selectable_label(cur_quality == *code, label)
                                            .clicked()
                                        {
                                            next = Some(*code);
                                        }
                                    }
                                });
                            if let Some(code) = next {
                                if code != app.data.prefs.ocr_quality {
                                    app.data.prefs.ocr_quality = code.to_string();
                                    ocr_prefs_changed = true;
                                }
                            }
                        },
                    );

                    label_row(
                        ui,
                        tokens,
                        &app.t_or(
                            "settings.ocrAutoDownloadLabel",
                            "Auto-download OCR pack on first import",
                        ),
                        |ui| {
                            if ui.checkbox(&mut app.data.prefs.ocr_auto_download, "").changed() {
                                ocr_prefs_changed = true;
                            }
                        },
                    );

                    if ocr_prefs_changed {
                        crate::app::sync_ocr_runtime_prefs(&app.data.prefs);
                        app.save();
                    }

                    let offline_only = app.data.prefs.offline_only;
                    if offline_only {
                        ui.add_space(4.0);
                        muted_note(
                            ui,
                            tokens,
                            app.t_or(
                                "settings.ocrPackOfflineBlocked",
                                "Disable Offline-only mode in Privacy to download OCR packs.",
                            ),
                        );
                    }

                    let mut start_download: Option<AndroidOcrJobTarget> = None;
                    let mut delete_target: Option<AndroidOcrJobTarget> = None;

                    // Optional larger PP-OCRv6 universal models
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(app.t_or(
                            "settings.ocrAndroidLargerModelsHeading",
                            "Optional larger models (PP-OCRv6, 50 languages)",
                        ))
                        .small()
                        .strong()
                        .color(tokens.ink),
                    );
                    muted_note(
                        ui,
                        tokens,
                        app.t_or(
                            "settings.ocrAndroidLargerModelsHint",
                            "Universal PP-OCRv6 improves accuracy for Latin, German, Polish, Japanese, and Chinese. For Cyrillic/Greek/Arabic/Korean, its stronger detector pairs automatically with your script pack.",
                        ),
                    );
                    ui.add_space(4.0);
                    for tier in crate::android_ocr::tier_packs() {
                        let installed = crate::android_ocr::is_tier_pack_installed(tier.id);
                        let key_id = format!("tier:{}", tier.id);
                        let is_this_dl = dl_active_id.as_deref() == Some(key_id.as_str());
                        let label = match tier.id {
                            "v6_small" => app.t_or(
                                "settings.ocrAndroidV6SmallLabel",
                                "PP-OCRv6 Small (50 languages)",
                            ),
                            "v6_medium" => app.t_or(
                                "settings.ocrAndroidV6MediumLabel",
                                "PP-OCRv6 Medium — High accuracy (50 languages)",
                            ),
                            _ => tier.label.to_string(),
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{label} (~{:.1} MB)",
                                    tier.approx_mb
                                ))
                                .size(13.5)
                                .color(tokens.ink),
                            );
                            if installed {
                                ui.label(
                                    egui::RichText::new(app.t_or(
                                        "settings.ocrPackInstalledBadge",
                                        "Installed",
                                    ))
                                    .small()
                                    .strong()
                                    .color(tokens.green),
                                );
                                if ui
                                    .add_enabled(
                                        !ocr_pack_busy,
                                        egui::Button::new(app.t("vocab.btnDelete"))
                                            .min_size(egui::vec2(0.0, 38.0)),
                                    )
                                    .clicked()
                                {
                                    delete_target =
                                        Some(AndroidOcrJobTarget::Tier(tier.id, label.clone()));
                                }
                            } else if is_this_dl {
                                ui.spinner();
                                ui.label(
                                    egui::RichText::new(app.t_or(
                                        "settings.ocrPackDownloading",
                                        "Downloading OCR pack…",
                                    ))
                                    .small()
                                    .color(tokens.muted),
                                );
                            } else if ui
                                .add_enabled(
                                    !ocr_pack_busy && !offline_only,
                                    egui::Button::new(
                                        app.t_or("settings.ocrPackDownloadSize", "Download (~{mb} MB)")
                                            .replace("{mb}", &format!("{:.0}", tier.approx_mb)),
                                    )
                                    .min_size(egui::vec2(0.0, 38.0)),
                                )
                                .clicked()
                            {
                                start_download =
                                    Some(AndroidOcrJobTarget::Tier(tier.id, label.clone()));
                            }
                        });
                        ui.add_space(4.0);
                    }

                    let all_packs = crate::android_ocr::all_packs();
                    let eff_lang = crate::model::effective_learning_language(&app.data.prefs);
                    let rec_id = crate::android_ocr::pack_id_for_lang(&eff_lang);

                    if let Some(rec) = all_packs.iter().find(|p| p.id == rec_id) {
                        ui.add_space(6.0);
                        egui::Frame::new()
                            .fill(tokens.panel_strong)
                            .stroke(crate::app::glass_card_stroke(&tokens))
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                let lang_name = locale_display_name(&eff_lang);
                                ui.label(
                                    egui::RichText::new(
                                        app.t_or(
                                            "settings.androidOcrRecommended",
                                            "Recommended for {lang}: {pack}",
                                        )
                                        .replace("{lang}", lang_name)
                                        .replace("{pack}", rec.label),
                                    )
                                    .strong()
                                    .color(tokens.ink),
                                );
                                ui.add_space(6.0);
                                if crate::android_ocr::is_pack_installed(rec.id) {
                                    ui.label(
                                        egui::RichText::new(app.t_or(
                                            "settings.ocrPackInstalledBadge",
                                            "Installed",
                                        ))
                                        .strong()
                                        .color(tokens.green),
                                    );
                                } else if dl_active_id.as_deref() == Some(rec.id) {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label(
                                            egui::RichText::new(app.t_or(
                                                "settings.ocrPackDownloading",
                                                "Downloading OCR pack…",
                                            ))
                                            .color(tokens.muted),
                                        );
                                    });
                                } else {
                                    let btn_text = app
                                        .t_or("settings.ocrPackDownloadSize", "Download (~{mb} MB)")
                                        .replace("{mb}", &format!("{:.1}", rec.approx_mb));
                                    if ui
                                        .add_enabled(
                                            !ocr_pack_busy && !offline_only,
                                            egui::Button::new(
                                                egui::RichText::new(btn_text)
                                                    .strong()
                                                    .color(tokens.accent_ink),
                                            )
                                            .fill(tokens.accent)
                                            .min_size(egui::vec2(
                                                ui.available_width().min(260.0),
                                                38.0,
                                            )),
                                        )
                                        .clicked()
                                    {
                                        start_download = Some(AndroidOcrJobTarget::Script(
                                            rec.id,
                                            rec.label.to_string(),
                                        ));
                                    }
                                }
                            });
                    }

                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(
                            app.t_or("settings.androidOcrAllPacks", "Available OCR packs"),
                        )
                        .small()
                        .strong()
                        .color(tokens.ink),
                    );
                    ui.add_space(4.0);
                    if del_busy {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                egui::RichText::new(app.t_or(
                                    "settings.ocrPackDeleting",
                                    "Deleting OCR pack…",
                                ))
                                .small()
                                .color(tokens.muted),
                            );
                        });
                        ui.add_space(4.0);
                    }
                    for pack in all_packs {
                        let installed = crate::android_ocr::is_pack_installed(pack.id);
                        let is_this_dl = dl_active_id.as_deref() == Some(pack.id);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} (~{:.1} MB)",
                                    pack.label, pack.approx_mb
                                ))
                                .size(13.5)
                                .color(tokens.ink),
                            );
                            if installed {
                                ui.label(
                                    egui::RichText::new(app.t_or(
                                        "settings.ocrPackInstalledBadge",
                                        "Installed",
                                    ))
                                    .small()
                                    .strong()
                                    .color(tokens.green),
                                );
                                if ui
                                    .add_enabled(
                                        !ocr_pack_busy,
                                        egui::Button::new(app.t("vocab.btnDelete"))
                                            .min_size(egui::vec2(0.0, 38.0)),
                                    )
                                    .clicked()
                                {
                                    delete_target = Some(AndroidOcrJobTarget::Script(
                                        pack.id,
                                        pack.label.to_string(),
                                    ));
                                }
                            } else if is_this_dl {
                                ui.spinner();
                                ui.label(
                                    egui::RichText::new(app.t_or(
                                        "settings.ocrPackDownloading",
                                        "Downloading OCR pack…",
                                    ))
                                    .small()
                                    .color(tokens.muted),
                                );
                            } else if ui
                                .add_enabled(
                                    !ocr_pack_busy && !offline_only,
                                    egui::Button::new(
                                        app.t_or("settings.argosDownloadConfirm", "Download"),
                                    )
                                    .min_size(egui::vec2(0.0, 38.0)),
                                )
                                .clicked()
                            {
                                start_download = Some(AndroidOcrJobTarget::Script(
                                    pack.id,
                                    pack.label.to_string(),
                                ));
                            }
                        });
                        ui.add_space(4.0);
                    }

                    if let Some(target) = start_download {
                        let (tx, rx) = mpsc::channel();
                        let (active_key, pack_label) = match &target {
                            AndroidOcrJobTarget::Script(id, lbl) => {
                                ((*id).to_string(), lbl.clone())
                            }
                            AndroidOcrJobTarget::Tier(id, lbl) => {
                                (format!("tier:{id}"), lbl.clone())
                            }
                        };
                        *dl_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((active_key, rx));
                        let msg_ok =
                            app.t_or("settings.ocrPackInstalled", "Installed OCR pack: {pack}.");
                        let msg_err = app.t_or(
                            "settings.ocrPackInstallFailed",
                            "OCR pack download failed: {error}",
                        );
                        std::thread::spawn(move || {
                            let res = match target {
                                AndroidOcrJobTarget::Script(id, _) => {
                                    crate::android_ocr::download_pack(id)
                                }
                                AndroidOcrJobTarget::Tier(id, _) => {
                                    crate::android_ocr::download_tier_pack(id)
                                }
                            };
                            let out = match res {
                                Ok(()) => Ok(msg_ok.replace("{pack}", &pack_label)),
                                Err(e) => Err(msg_err.replace("{error}", &e)),
                            };
                            let _ = tx.send(out);
                        });
                        ui.ctx().request_repaint_after_secs(0.15);
                    } else if let Some(target) = delete_target {
                        let (tx, rx) = mpsc::channel();
                        *del_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(rx);
                        let pack_label = match &target {
                            AndroidOcrJobTarget::Script(_, lbl)
                            | AndroidOcrJobTarget::Tier(_, lbl) => lbl.clone(),
                        };
                        let msg_ok =
                            app.t_or("settings.ocrPackDeleted", "Deleted OCR pack: {pack}.");
                        let msg_err = app.t_or(
                            "settings.ocrPackDeleteFailed",
                            "Could not delete OCR pack: {error}",
                        );
                        std::thread::spawn(move || {
                            let res = match target {
                                AndroidOcrJobTarget::Script(id, _) => {
                                    crate::android_ocr::delete_pack(id)
                                }
                                AndroidOcrJobTarget::Tier(id, _) => {
                                    crate::android_ocr::delete_tier_pack(id)
                                }
                            };
                            let out = match res {
                                Ok(()) => Ok(msg_ok.replace("{pack}", &pack_label)),
                                Err(e) => Err(msg_err.replace("{error}", &e)),
                            };
                            let _ = tx.send(out);
                        });
                        ui.ctx().request_repaint_after_secs(0.15);
                    }
                },
            );

            // --- Data -----------------------------------------------------------------
            maybe_scroll(ui, "data");
            section_card(ui, tokens, &app.t("settings.dataEyebrow"), false, |ui| {
                let current = app.current_lang();
                let path = app.store.path().display().to_string();
                let words_count = app.data.profile().map(|p| p.vocab.len()).unwrap_or(0);
                let texts_count = app.data.texts.len();
                muted_note(
                    ui,
                    tokens,
                    format!(
                        "{}: {}",
                        app.t("settings.learningLanguageTitle"),
                        locale_display_name(&current)
                    ),
                );
                muted_note(
                    ui,
                    tokens,
                    app.t("settings.dataFolderPath").replace("{path}", &path),
                );
                muted_note(
                    ui,
                    tokens,
                    tr(
                        app,
                        "settings.storageSummary",
                        "Status: {words} words, {texts} custom texts.",
                    )
                    .replace("{words}", &words_count.to_string())
                    .replace("{texts}", &texts_count.to_string()),
                );
                #[cfg(not(target_os = "android"))]
                {
                    ui.add_space(6.0);
                    static RELOCATE_PENDING: OnceLock<Mutex<Option<std::path::PathBuf>>> = OnceLock::new();
                    static RELOCATE_RX: OnceLock<
                        Mutex<Option<(std::path::PathBuf, bool, std::sync::mpsc::Receiver<Result<crate::store::Store, String>>)>>,
                    > = OnceLock::new();
                    let pending_slot = RELOCATE_PENDING.get_or_init(|| Mutex::new(None));
                    let rx_slot = RELOCATE_RX.get_or_init(|| Mutex::new(None));
                    let mut relocate_done: Option<(bool, std::path::PathBuf, Result<crate::store::Store, String>)> = None;
                    let mut relocate_busy = false;
                    {
                        let mut g = rx_slot.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some((target, copy_flag, rx)) = g.as_ref() {
                            match rx.try_recv() {
                                Ok(res) => {
                                    relocate_done = Some((*copy_flag, target.clone(), res));
                                    *g = None;
                                }
                                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                    *g = None;
                                }
                                Err(std::sync::mpsc::TryRecvError::Empty) => {
                                    relocate_busy = true;
                                }
                            }
                        }
                    }
                    if let Some((copy_flag, target_dir, res)) = relocate_done {
                        match res {
                            Ok(new_store) => {
                                app.store = new_store;
                                clear_all_drafts();
                                app.reload_from_disk();
                                let path_str = target_dir.display().to_string();
                                app.set_status(if copy_flag {
                                    app.t("settings.relocatedTo").replace("{path}", &path_str)
                                } else {
                                    app.t("settings.switchedDataFolder")
                                        .replace("{path}", &path_str)
                                });
                            }
                            Err(e) => app.set_status(format!(
                                "{} {e}",
                                tr(
                                    app,
                                    "settings.dataFolderChangeFailed",
                                    "Could not change data folder."
                                )
                            )),
                        }
                    }
                    let pending_dir = pending_slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if relocate_busy {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(app.t("settings.relocatingData"));
                        });
                        ui.ctx().request_repaint_after_secs(0.15);
                    } else if let Some(target_dir) = pending_dir {
                        egui::Frame::new()
                            .fill(tokens.panel_strong)
                            .stroke(egui::Stroke::new(1.0, tokens.accent))
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.label(
                                    app.t("settings.relocateConfirm")
                                        .replace("{path}", &target_dir.display().to_string()),
                                );
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button(app.t("settings.relocateCopySwitch")).clicked() {
                                        *pending_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
                                        let mut worker_store = app.store.clone_for_relocate();
                                        let target_bg = target_dir.clone();
                                        let (tx, rx) = std::sync::mpsc::channel();
                                        *rx_slot.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some((target_dir.clone(), true, rx));
                                        std::thread::spawn(move || {
                                            let res = worker_store
                                                .relocate(&target_bg, true)
                                                .map(|()| worker_store);
                                            let _ = tx.send(res);
                                        });
                                        ui.ctx().request_repaint_after_secs(0.15);
                                    }
                                    if ui.button(app.t("settings.relocateSwitchOnly")).clicked() {
                                        *pending_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
                                        let mut worker_store = app.store.clone_for_relocate();
                                        let target_bg = target_dir.clone();
                                        let (tx, rx) = std::sync::mpsc::channel();
                                        *rx_slot.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some((target_dir.clone(), false, rx));
                                        std::thread::spawn(move || {
                                            let res = worker_store
                                                .relocate(&target_bg, false)
                                                .map(|()| worker_store);
                                            let _ = tx.send(res);
                                        });
                                        ui.ctx().request_repaint_after_secs(0.15);
                                    }
                                    if ui.button(app.t("dialog.cancel")).clicked() {
                                        *pending_slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
                                    }
                                });
                            });
                    } else if ui
                        .button(tr(
                            app,
                            "settings.chooseDataFolder",
                            "Choose local data folder",
                        ))
                        .clicked()
                    {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            *pending_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
                        }
                    }
                }
                // Recovery & Sync diagnostics readout.
                {
                    let diag = crate::store::store_diagnostics();
                    ui.add_space(6.0);
                    egui::Frame::new()
                        .fill(tokens.panel_strong)
                        .stroke(crate::app::glass_card_stroke(&tokens))
                        .corner_radius(egui::CornerRadius::same(6))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(app.t("settings.recoveryDiagnosticsHeading"))
                                    .small()
                                    .strong()
                                    .color(tokens.ink),
                            );
                            ui.label(
                                egui::RichText::new(
                                    app.t("settings.recoveryDiagnosticsSummary")
                                        .replace("{skipped}", &diag.skipped_records.to_string())
                                        .replace("{conflicts}", &diag.sync_conflicts.to_string()),
                                )
                                .small()
                                .color(tokens.muted),
                            );
                            if let Some(err) = diag.last_error {
                                ui.label(egui::RichText::new(err).small().color(tokens.red));
                            }
                        });
                }
                #[cfg(target_os = "android")]
                {
                    ui.add_space(4.0);
                    muted_note(
                        ui,
                        tokens,
                        tr(
                            app,
                            "settings.androidDataFolderFixed",
                            "On Android, local data stays in the protected app folder. Use Export to move it to another device.",
                        ),
                    );
                }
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
                label_row(ui, tokens, &app.t("settings.disableUpdateChecks"), |ui| {
                    let r = ui.checkbox(&mut app.data.prefs.disable_update_check, "");
                    if r.changed() {
                        app.save();
                    }
                });
                let hidden_count = app
                    .data
                    .profile()
                    .map(|p| p.hidden_built_in_books.len())
                    .unwrap_or(0);
                if hidden_count > 0 {
                    ui.add_space(6.0);
                    label_row(ui, tokens, &app.t("settings.starterBooksLabel"), |ui| {
                        if ui
                            .button(
                                app.t("settings.restoreStarterBooks")
                                    .replace("{count}", &hidden_count.to_string()),
                            )
                            .clicked()
                        {
                            app.data.profile_mut().hidden_built_in_books.clear();
                            app.save();
                            app.set_status(
                                app.t("settings.restoredStarterBooks")
                                    .replace("{count}", &hidden_count.to_string()),
                            );
                        }
                    });
                }
            });

            // --- Production data import (desktop only) -------------------------------
            #[cfg(not(target_os = "android"))]
            section_card(ui, tokens, &app.t("settings.productionDataHeading"), false, |ui| {
                let mut path_str = String::new();
                label_row(ui, tokens, &app.t("settings.productionDataDir"), |ui| {
                    let mut draft = production_dir_draft()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let buf =
                        draft.get_or_insert_with(|| default_production_dir().display().to_string());
                    let field_w = ui.available_width().min(320.0);
                    ui.add(
                        egui::TextEdit::singleline(buf)
                            .id(egui::Id::unique("settings-production-dir"))
                            .desired_width(field_w)
                            .hint_text(app.t("settings.productionDataDir")),
                    );
                    path_str = buf.clone();
                    drop(draft);
                });
                muted_note(ui, tokens, app.t("settings.productionDataHint"));
                ui.add_space(6.0);
                let mut do_import = false;
                {
                    let mut armed = import_armed().lock().unwrap_or_else(|e| e.into_inner());
                    if *armed {
                        ui.label(app.t("settings.productionImportWarn"));
                        do_import = ui.button(app.t("settings.productionImportConfirm")).clicked();
                        if ui.button(app.t("dialog.cancel")).clicked() {
                            *armed = false;
                        }
                        if do_import {
                            *armed = false;
                        }
                    } else if ui.button(app.t("settings.productionImportButton")).clicked() {
                        *armed = true;
                    }
                }
                if do_import {
                    let dir = std::path::Path::new(&path_str);
                    match crate::store::import_production(dir) {
                        Ok((data, report)) => {
                            let src_dir = crate::store::live_data_dir_from_records_dir(dir);
                            if let Some(dst_dir) = app.store.path().parent() {
                                if src_dir != dst_dir {
                                    crate::store::sync_book_images_dir(&src_dir, dst_dir);
                                }
                            }
                            app.data = data;
                            app.last_applied_theme = None;
                            app.reload_locale();
                            app.reader.show_word_panel = app.data.prefs.reader_word_panel_visible;
                            app.notify_data_replaced();
                            app.save();
                            app.set_status(
                                app.t("settings.productionImportDone")
                                    .replace("{texts}", &report.texts.to_string())
                                    .replace("{words}", &report.vocab_words.to_string())
                                    .replace("{profiles}", &report.profiles.to_string()),
                            );
                        }
                        Err(e) => {
                            app.set_status(
                                app.t("settings.productionImportFailed").replace("{error}", &e),
                            );
                        }
                    }
                }
            });

            // --- Restore settings (non-destructive) -----------------------------------
            section_card(
                ui,
                tokens,
                &tr(app, "settings.resetTitle", "Restore settings"),
                true,
                |ui| {
                    muted_note(
                        ui,
                        tokens,
                        tr(
                            app,
                            "settings.resetHint",
                            "Resets theme, reader, dictionary, TTS, and other preferences to defaults. It does not delete words or texts.",
                        ),
                    );
                    ui.add_space(6.0);
                    let mut armed = reset_armed().lock().unwrap_or_else(|e| e.into_inner());
                    let mut do_reset = false;
                    if *armed {
                        ui.label(tr(
                            app,
                            "settings.confirmResetMessage",
                            "This resets the theme, fonts, dictionary address and API keys to their defaults. This cannot be undone.",
                        ));
                        ui.horizontal_wrapped(|ui| {
                            do_reset = ui
                                .button(tr(app, "settings.resetPrefs", "Reset Preferences"))
                                .clicked();
                            if ui.button(tr(app, "library.moveCancel", "Cancel")).clicked() {
                                *armed = false;
                            }
                        });
                    } else if ui
                        .button(tr(app, "settings.resetPrefs", "Reset Preferences"))
                        .clicked()
                    {
                        *armed = true;
                    }
                    if do_reset {
                        *armed = false;
                        drop(armed);
                        app.data.prefs.reset_to_defaults_preserving_user_state();
                        crate::app::sync_ocr_runtime_prefs(&app.data.prefs);
                        app.last_applied_theme = None;
                        app.reload_locale();
                        app.reader.show_word_panel = app.data.prefs.reader_word_panel_visible;
                        app.save();
                        app.set_status(tr(
                            app,
                            "toast.prefsReset",
                            "Settings restored to defaults.",
                        ));
                        clear_all_drafts();
                    }
                },
            );
            #[cfg(target_os = "android")]
            {
                ui.add_space(6.0);
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(app.t("settings.openHelpGuide"))
                                .strong()
                                .color(tokens.ink),
                        )
                        .fill(tokens.panel_strong)
                        .stroke(crate::app::glass_card_stroke(&tokens))
                        .min_size(egui::vec2(ui.available_width(), 44.0)),
                    )
                    .clicked()
                {
                    app.goto(crate::app::View::Help);
                }
            }
                });
            });
            crate::app::scroll_focused_into_view(ui, app.ime_scroll_needed);
        });
}
