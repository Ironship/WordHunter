//! Help view: shortcuts, support matrix, SM-2 grades, tips, credits and
//! contact — mirrors the production `help-view` sections in
//! `src/web/index.html` as a single scrolling column of cards.

use crate::app::{tokens_for, ThemeTokens, WordHunterApp};
use eframe::egui;

fn section<F: FnOnce(&mut egui::Ui)>(
    ui: &mut egui::Ui,
    app: &WordHunterApp,
    tokens: &ThemeTokens,
    eyebrow_key: &str,
    title_key: &str,
    body: F,
) {
    egui::Frame::new()
        .fill(tokens.panel)
        .stroke(crate::app::glass_card_stroke(tokens))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new(app.t(eyebrow_key))
                    .small()
                    .strong()
                    .color(tokens.muted),
            );
            ui.label(
                egui::RichText::new(app.t(title_key))
                    .strong()
                    .font(crate::app::heading_font(16.0, tokens.name))
                    .size(16.0)
                    .color(tokens.ink),
            );
            ui.add_space(10.0);
            body(ui);
        });
    ui.add_space(12.0);
}

fn subheading(ui: &mut egui::Ui, tokens: &ThemeTokens, app: &WordHunterApp, key: &str) {
    ui.label(
        egui::RichText::new(app.t(key))
            .strong()
            .size(14.0)
            .color(tokens.ink),
    );
    ui.add_space(4.0);
}

fn para(ui: &mut egui::Ui, tokens: &ThemeTokens, app: &WordHunterApp, key: &str) {
    ui.label(
        egui::RichText::new(app.t(key))
            .size(14.0)
            .color(tokens.muted),
    );
    ui.add_space(8.0);
}

fn bullets(ui: &mut egui::Ui, tokens: &ThemeTokens, app: &WordHunterApp, keys: &[&str]) {
    for key in keys {
        ui.label(
            egui::RichText::new(format!("•  {}", app.t(key)))
                .size(13.5)
                .color(tokens.ink),
        );
        ui.add_space(2.0);
    }
    ui.add_space(6.0);
}

pub fn show(app: &mut WordHunterApp, ui: &mut egui::Ui) {
    // Page title/eyebrow come from the app shell header.
    let tokens = tokens_for(&app.data.prefs.theme);
    egui::ScrollArea::vertical()
        .id_salt("help-scroll")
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
                    // Pocket guidance (Android only).
                    if cfg!(target_os = "android") {
                        section(
                            ui,
                            app,
                            &tokens,
                            "help.pocketEyebrow",
                            "help.pocketHeading",
                            |ui| {
                                para(ui, &tokens, app, "help.pocketIntro");
                                subheading(ui, &tokens, app, "help.pocketControlsTitle");
                                para(ui, &tokens, app, "help.pocketControlsBody");
                                subheading(ui, &tokens, app, "help.pocketTransferTitle");
                                para(ui, &tokens, app, "help.pocketTransferBody");
                                ui.label(
                                    egui::RichText::new(app.t("transfer.mergeHint"))
                                        .size(13.0)
                                        .color(tokens.muted),
                                );
                                ui.add_space(6.0);
                                subheading(ui, &tokens, app, "help.pocketLimitsTitle");
                                para(ui, &tokens, app, "help.pocketLimitsBody");
                            },
                        );
                    }

                    #[cfg(not(target_os = "android"))]
                    section(ui, app, &tokens, "help.eyebrow", "help.heading", |ui| {
                        para(ui, &tokens, app, "help.shortcutScope");
                        subheading(ui, &tokens, app, "help.navTitle");
                        bullets(
                            ui,
                            &tokens,
                            app,
                            &[
                                "help.navKeys.library",
                                "help.navKeys.reader",
                                "help.navKeys.translator",
                                "help.navKeys.discover",
                                "help.navKeys.vocab",
                                "help.navKeys.flashcards",
                                "help.navKeys.graphs",
                                "help.navKeys.export",
                                "help.navKeys.settings",
                                "help.navKeys.help",
                                "help.navKeys.search",
                                "help.navKeys.theme",
                                "help.navKeys.offlineDictionary",
                                "help.navKeys.escape",
                            ],
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "•  Alt+Q / Ctrl+Shift+M — {} · F5 — Reload from disk",
                                app.t_or("topbar.quickTranslator", "Quick Translator")
                            ))
                                .size(13.5)
                                .color(tokens.ink),
                        );
                        ui.add_space(4.0);
                        subheading(ui, &tokens, app, "help.readerTitle");
                        bullets(
                            ui,
                            &tokens,
                            app,
                            &[
                                "help.readerKeys.select",
                                "help.readerKeys.font",
                                "help.readerKeys.focus",
                                "help.readerKeys.page",
                                "help.readerKeys.imgSuggest",
                                "help.readerKeys.inTextReview",
                                "help.readerKeys.activate",
                                "help.readerKeys.continuousTts",
                                "help.readerKeys.bookmark",
                            ],
                        );
                        ui.label(
                            egui::RichText::new("•  Ctrl+F / F3 / Shift+F3 — Find in text · R — Toggle in-text review · Ctrl+E — AI explanation · Continuous Scroll with clickable bookmark ticks")
                                .size(13.5)
                                .color(tokens.ink),
                        );
                        ui.add_space(4.0);
                        subheading(ui, &tokens, app, "help.focusTitle");
                        bullets(
                            ui,
                            &tokens,
                            app,
                            &[
                                "help.focusKeys.prevNext",
                                "help.focusKeys.line",
                                "help.focusKeys.escape",
                                "help.focusKeys.selectMultiple",
                                "help.focusKeys.panel",
                                "help.focusKeys.firstLast",
                            ],
                        );
                        subheading(ui, &tokens, app, "help.actionTitle");
                        bullets(
                            ui,
                            &tokens,
                            app,
                            &[
                                "help.actionKeys.merge",
                                "help.actionKeys.smartSuggest",
                                "help.actionKeys.ttsWord",
                                "help.actionKeys.ttsSentence",
                                "help.actionKeys.dict",
                                "help.actionKeys.youglish",
                                "help.actionKeys.status",
                                "help.actionKeys.editFields",
                                "help.actionKeys.copyWord",
                                "help.actionKeys.removeStatus",
                            ],
                        );
                        subheading(ui, &tokens, app, "help.flashcardsTitle");
                        bullets(
                            ui,
                            &tokens,
                            app,
                            &[
                                "help.flashcardsKeys.flip",
                                "help.flashcardsKeys.prevNext",
                                "help.flashcardsKeys.score",
                                "help.flashcardsKeys.ttsWord",
                                "help.flashcardsKeys.ttsSentence",
                                "help.flashcardsKeys.dict",
                                "help.flashcardsKeys.youglish",
                                "help.flashcardsKeys.searchImage",
                            ],
                        );
                        ui.label(
                            egui::RichText::new("•  Swipe left/right on flashcards (Grade when revealed or Navigate only — configurable in Settings)")
                                .size(13.5)
                                .color(tokens.ink),
                        );
                        ui.add_space(4.0);
                        subheading(ui, &tokens, app, "help.editorTitle");
                        bullets(
                            ui,
                            &tokens,
                            app,
                            &["help.editorKeys.word", "help.editorKeys.book"],
                        );
                    });

                    section(
                        ui,
                        app,
                        &tokens,
                        "help.supportEyebrow",
                        "help.supportTitle",
                        |ui| {
                            para(ui, &tokens, app, "help.supportIntro");
                            bullets(
                                ui,
                                &tokens,
                                app,
                                &[
                                    "help.supportWindows",
                                    "help.supportMac",
                                    "help.supportAndroid",
                                    "help.supportExternal",
                                ],
                            );
                            ui.label(
                                egui::RichText::new("•  Linux (native): runs natively with OpenGL/Vulkan via eframe/egui (no WebKitGTK 4.1 needed). Local data is stored in YAML records (native-state.yaml + records/v1) and native-ui-state.json.")
                                    .size(13.5)
                                    .color(tokens.ink),
                            );
                            #[cfg(not(target_os = "android"))]
                            ui.label(
                                egui::RichText::new("•  TTS engines: 4-tier speech support — Edge Neural (online), Piper neural (.onnx offline), OpenAI-compatible endpoint (e.g. Kokoro), and OS native speech (WinRT / Android / say / espeak-ng).")
                                    .size(13.5)
                                    .color(tokens.ink),
                            );
                        },
                    );

                    section(ui, app, &tokens, "help.sm2Eyebrow", "help.sm2Title", |ui| {
                        para(ui, &tokens, app, "help.sm2Body1");
                        para(ui, &tokens, app, "help.sm2BodyFsrs");
                        para(ui, &tokens, app, "help.sm2Body2");
                        bullets(
                            ui,
                            &tokens,
                            app,
                            &[
                                "help.sm2Grade02",
                                "help.sm2Grade3",
                                "help.sm2Grade4",
                                "help.sm2Grade5",
                            ],
                        );
                    });

                    section(
                        ui,
                        app,
                        &tokens,
                        "help.tipsEyebrow",
                        "help.tipsTitle",
                        |ui| {
                            bullets(
                                ui,
                                &tokens,
                                app,
                                &[
                                    "help.tip1",
                                    "help.tip2",
                                    "help.tip3",
                                    "help.tip4",
                                    "help.tip5",
                                    "help.tip6",
                                    "help.tip7",
                                    "help.tip8",
                                ],
                            );
                        },
                    );

                    section(
                        ui,
                        app,
                        &tokens,
                        "help.creditsEyebrow",
                        "help.creditsTitle",
                        |ui| {
                            bullets(
                                ui,
                                &tokens,
                                app,
                                &[
                                    "help.creditWikipedia",
                                    "help.creditYouglish",
                                    "help.creditSrs",
                                    "help.creditSqlite",
                                    "help.creditOfflineTranslator",
                                    "help.creditInter",
                                    "help.creditFonts",
                                    "help.creditNotices",
                                ],
                            );
                            ui.label(
                                egui::RichText::new(
                                    "•  Built natively in Rust with eframe / egui, wgpu / Glow, and resvg (no WebView2/Chromium runtime).",
                                )
                                .size(13.5)
                                .color(tokens.ink),
                            );
                            ui.add_space(2.0);
                        },
                    );

                    let mut open_failed_url: Option<String> = None;
                    section(
                        ui,
                        app,
                        &tokens,
                        "help.contactEyebrow",
                        "help.contactTitle",
                        |ui| {
                            for (label, short, url) in [
                                (
                                    "GitHub:",
                                    "github.com/Ironship/WordHunter",
                                    "https://github.com/Ironship/WordHunter",
                                ),
                                (
                                    "Discussions:",
                                    "GitHub Discussions",
                                    "https://github.com/Ironship/WordHunter/discussions",
                                ),
                                (
                                    "Issues:",
                                    "GitHub Issues",
                                    "https://github.com/Ironship/WordHunter/issues",
                                ),
                                (
                                    "License (AGPL-3.0-or-later):",
                                    "LICENSE",
                                    "https://github.com/Ironship/WordHunter/blob/main/LICENSE",
                                ),
                            ] {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        egui::RichText::new(format!("•  {label}"))
                                            .size(13.5)
                                            .color(tokens.ink),
                                    );
                                    if ui
                                        .link(
                                            egui::RichText::new(short)
                                                .size(13.5)
                                                .color(tokens.accent),
                                        )
                                        .on_hover_text(url)
                                        .clicked()
                                        && !crate::views::reader::open_url(url)
                                    {
                                        open_failed_url = Some(url.to_string());
                                    }
                                });
                                ui.add_space(2.0);
                            }
                            bullets(
                                ui,
                                &tokens,
                                app,
                                &[
                                    "help.contactAuthor",
                                    "help.whatsNew",
                                ],
                            );
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new("•").color(tokens.muted));
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Word Hunter Native v{}",
                                        env!("CARGO_PKG_VERSION")
                                    ))
                                    .color(tokens.ink),
                                );
                            });
                        },
                    );
                    if let Some(url) = open_failed_url {
                        app.set_status(format!("Could not open link: {url}"));
                    }
                });
            });
        });
}
