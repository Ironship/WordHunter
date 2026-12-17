mod app;
pub mod import_formats;
mod model;
mod srs;
mod store;
mod tokenizer;
pub mod tts;
mod views;

use eframe::egui;
use std::sync::Arc;

/// egui's bundled fonts have no CJK glyphs (JA/ZH reader text would render as
/// tofu) and no serif face for the reader body. Load system fonts as extra
/// families instead of embedding them — zero binary-size cost, at the price
/// of RAM for the parsed fonts. Missing files are skipped silently (Latin/
/// Cyrillic/Greek work regardless); `reader-serif` and `reader-dyslexia`
/// fall back to the default proportional font when no face is found.
fn install_system_fonts(ctx: &egui::Context) {
    // (font name, candidate paths in preference order)
    let candidates: &[(&str, &[&str])] = &[
        (
            "cjk-ja",
            &[
                r"C:\Windows\Fonts\msgothic.ttc",
                "/system/fonts/NotoSansCJK-Regular.ttc",
                "/system/fonts/NotoSerifCJK-Regular.ttc",
                "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            ],
        ),
        (
            "cjk-zh",
            &[
                r"C:\Windows\Fonts\msyh.ttc",
                "/system/fonts/NotoSansCJK-Regular.ttc",
                "/system/fonts/NotoSerifCJK-Regular.ttc",
                "/System/Library/Fonts/PingFang.ttc",
                "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            ],
        ),
        (
            "reader-serif",
            &[
                r"C:\Windows\Fonts\georgia.ttf",
                r"C:\Windows\Fonts\times.ttf",
                "/System/Library/Fonts/Supplemental/Georgia.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf",
            ],
        ),
        // Atkinson Hyperlegible (dyslexia-friendly design): the reader's
        // optional "dyslexia" body family (`reader_font_family` pref).
        // The macOS user font dir is ~/Library/Fonts; candidates are read
        // with fs::read, which does not expand "~" (same limitation as the
        // other entries), so the system-wide /Library/Fonts path is used.
        (
            "reader-dyslexia",
            &[
                r"C:\Windows\Fonts\AtkinsonHyperlegible-Regular.ttf",
                "/usr/share/fonts/truetype/atkynson/AtkinsonHyperlegible-Regular.ttf",
                "/usr/share/fonts/truetype/atkinson/AtkinsonHyperlegible-Regular.ttf",
                "/usr/share/fonts/opentype/atkinson/AtkinsonHyperlegible-Regular.ttf",
                "/Library/Fonts/AtkinsonHyperlegible-Regular.ttf",
                "/system/fonts/AtkinsonHyperlegible-Regular.ttf",
            ],
        ),
    ];

    let mut fonts = egui::FontDefinitions::default();
    let default_proportional_first = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .and_then(|v| v.first().cloned())
        .unwrap_or_else(|| "Ubuntu-Light".to_string());
    let mut loaded_cjk: Vec<String> = Vec::new();

    for (name, paths) in candidates {
        let mut loaded = false;
        for path in *paths {
            match std::fs::read(path) {
                Ok(bytes) => {
                    fonts.font_data.insert(
                        name.to_string(),
                        Arc::new(egui::FontData::from_owned(bytes)),
                    );
                    loaded = true;
                    eprintln!("loaded system font {name} from {path}");
                    break;
                }
                Err(_) => continue,
            }
        }
        if name.starts_with("cjk-") {
            if loaded {
                loaded_cjk.push(name.to_string());
                // Lowest priority: only used for glyphs the primary fonts lack.
                if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                    list.push(name.to_string());
                }
                if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                    list.push(name.to_string());
                }
            }
        } else if *name == "reader-serif" || *name == "reader-dyslexia" {
            // Reader body families (serif / dyslexia): the loaded face
            // first, CJK fallbacks after it so Japanese/Chinese reader
            // text still resolves glyphs; when no face file was found the
            // default proportional font stands in (same fallback the
            // serif family has always used).
            let mut family = vec![if loaded {
                (*name).to_string()
            } else {
                default_proportional_first.clone()
            }];
            family.extend(loaded_cjk.iter().cloned());
            fonts
                .families
                .insert(egui::FontFamily::Name((*name).into()), family);
        }
    }
    ctx.set_fonts(fonts);
}

/// Desktop entry point (called by the thin binary in `main.rs`).
pub fn run_desktop() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([380.0, 520.0])
            .with_title("Word Hunter — native experiment"),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Word Hunter (native experiment)",
        options,
        Box::new(|cc| {
            install_system_fonts(&cc.egui_ctx);
            Ok(Box::new(app::WordHunterApp::new()))
        }),
    )
}

/// Android entry point, called by `android-activity` (via winit's
/// `android-native-activity` feature) when the `NativeActivity` starts.
/// The cdylib produced for `aarch64-linux-android` exports this symbol;
/// `main.rs`/`run_desktop` are never invoked on Android.
#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;

    // Point the store at the app-private internal data directory before the
    // app is constructed (WordHunterApp::new() reads WORDHUNTER_NATIVE_DATA).
    // Done here, from the AndroidApp we own: in eframe 0.38.1 `CreationContext`
    // has no `android_app` field (it lives on `NativeOptions`, which the
    // `create_native` path ignores in favour of the event loop passed in).
    if let Some(p) = app.internal_data_path() {
        std::env::set_var("WORDHUNTER_NATIVE_DATA", p.join("state.yaml"));
    }

    let mut builder = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event();
    builder.with_android_app(app);
    let event_loop = builder
        .build()
        .expect("failed to create winit event loop on Android");

    // NativeOptions::default(): glow renderer is the compiled-in default.
    // `simulated_physical_width` is left at its default on Android for now.
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let mut winit_app = eframe::create_native(
        "Word Hunter",
        options,
        Box::new(|cc| {
            install_system_fonts(&cc.egui_ctx);
            Ok(Box::new(app::WordHunterApp::new()))
        }),
        &event_loop,
    );
    let _ = event_loop.run_app(&mut winit_app);
}
