mod app;
mod model;
mod srs;
mod store;
mod tokenizer;
mod views;

use eframe::egui;
use std::sync::Arc;

/// egui's bundled fonts have no CJK glyphs (JA/ZH reader text would render as
/// tofu). Load a system CJK font as a fallback family instead of embedding
/// one — zero binary-size cost, at the price of RAM for the parsed font.
/// Missing files are skipped silently (Latin/Cyrillic/Greek work regardless).
fn install_cjk_fallbacks(ctx: &egui::Context) {
    // (font name, candidate paths in preference order)
    let candidates: &[(&str, &[&str])] = &[
        (
            "cjk-ja",
            &[
                r"C:\Windows\Fonts\msgothic.ttc",
                "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            ],
        ),
        (
            "cjk-zh",
            &[
                r"C:\Windows\Fonts\msyh.ttc",
                "/System/Library/Fonts/PingFang.ttc",
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            ],
        ),
    ];

    let mut fonts = egui::FontDefinitions::default();
    for (name, paths) in candidates {
        for path in *paths {
            match std::fs::read(path) {
                Ok(bytes) => {
                    fonts
                        .font_data
                        .insert(name.to_string(), Arc::new(egui::FontData::from_owned(bytes)));
                    // Lowest priority: only used for glyphs the primary fonts lack.
                    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                        list.push(name.to_string());
                    }
                    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                        list.push(name.to_string());
                    }
                    eprintln!("loaded CJK fallback font {name} from {path}");
                    break;
                }
                Err(_) => continue,
            }
        }
    }
    ctx.set_fonts(fonts);
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1240.0, 840.0])
            .with_min_inner_size([760.0, 520.0])
            .with_title("Word Hunter — native experiment"),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Word Hunter (native experiment)",
        options,
        Box::new(|cc| {
            install_cjk_fallbacks(&cc.egui_ctx);
            Ok(Box::new(app::WordHunterApp::new()))
        }),
    )
}
