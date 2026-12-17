//! Translator view (oneshot scope): no online translation is performed here.
//! The typed text is handed to external sites — the configured dictionary
//! and Google Translate — in the system browser.

use crate::app::WordHunterApp;
use eframe::egui;
use std::sync::{Mutex, OnceLock};

fn input_buf() -> &'static Mutex<String> {
    static BUF: OnceLock<Mutex<String>> = OnceLock::new();
    BUF.get_or_init(|| Mutex::new(String::new()))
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
    #[cfg(all(unix, not(target_os = "macos")))]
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

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    // Page title/eyebrow come from the app shell header.
    ui.label(
        "Online translation is out of scope for this experiment — \
         the buttons below open external sites in your browser.",
    );

    let from = app.current_lang();
    let to = app.data.prefs.locale.clone();
    ui.horizontal(|ui| {
        ui.label(format!("From: {from}"));
        ui.label("→");
        ui.label(format!("To: {to}"));
    });

    let hint = app.t("translator.sourcePlaceholder");
    let text = {
        let mut buf = input_buf().lock().unwrap();
        ui.add(
            egui::TextEdit::multiline(&mut *buf)
                .desired_rows(4)
                .hint_text(hint),
        );
        buf.clone()
    };
    let trimmed = text.trim().to_string();
    let can_open = !trimmed.is_empty();

    ui.horizontal(|ui| {
        if ui
            .add_enabled(can_open, egui::Button::new("Open dictionary"))
            .clicked()
        {
            let url = app
                .data
                .prefs
                .dictionary_url
                .replace("{{word}}", &percent_encode(&trimmed));
            if open_url(&url) {
                app.set_status("Opened dictionary in browser.");
            } else {
                app.set_status(format!("Could not open browser for: {url}"));
            }
        }
        if ui
            .add_enabled(can_open, egui::Button::new("Open Google Translate"))
            .clicked()
        {
            let url = format!(
                "https://translate.google.com/?sl={}&tl={}&text={}",
                from,
                to,
                percent_encode(&trimmed)
            );
            if open_url(&url) {
                app.set_status("Opened Google Translate in browser.");
            } else {
                app.set_status(format!("Could not open browser for: {url}"));
            }
        }
    });

    if can_open {
        ui.label("Text is sent to the opened site by your browser.");
    }
}
