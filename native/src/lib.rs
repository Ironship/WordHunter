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

/// Install the production webfonts (bundled, converted from the woff2 files
/// in `src/web/fonts/` — Inter/Pixelify Sans variable fonts pinned to static
/// wght 400/700 instances with their latin + latin-ext + cyrillic slices
/// merged into one TTF per weight) plus the system CJK/serif faces, which
/// egui's bundled fonts lack (JA/ZH reader text would render as tofu and
/// there is no serif face for the reader body).
///
/// Call on startup and whenever the pixel theme toggles (`pixel` swaps the
/// `Proportional` primary face between Inter and Pixelify Sans). This
/// rebuilds the whole `FontDefinitions`, re-reading any system font files,
/// so callers should not invoke it per frame.
///
/// Families installed, on top of egui's defaults (kept after the bundled
/// primary for symbol/emoji glyph fallback, CJK faces appended last):
/// `Proportional` (Inter, or Pixelify Sans when `pixel`), `Monospace`
/// (defaults unchanged), `reader-serif` (system Georgia/Times/DejaVu Serif,
/// falling back to the default proportional face), `atkinson` and
/// `reader-dyslexia` (bundled faces, production CSS fallback order:
/// Atkinson → Georgia → sans; OpenDyslexic → Atkinson → Georgia → sans,
/// with the bundled faces lacking some scripts falling through to Georgia/
/// Ubuntu-Light and finally CJK). Bold companions (`inter-bold`,
/// `atkinson-bold`, `opendyslexic-bold`/`reader-dyslexia-bold`,
/// `pixelify-bold`, plus `inter`/`pixelify`/`opendyslexic` regular aliases)
/// are registered as their own `Name` families — see the weight note below.
pub fn set_app_fonts(ctx: &egui::Context, pixel: bool) {
    // (font name, candidate paths in preference order). Only the
    // non-bundled faces (CJK, reader serif) are loaded from the system;
    // missing files are skipped silently (Latin/Cyrillic/Greek work
    // regardless).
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
    ];

    let mut fonts = egui::FontDefinitions::default();
    // Captured before the bundled primary is inserted at the front, so
    // the no-serif-file fallback below stays the font it always was.
    let default_proportional_first = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .and_then(|v| v.first().cloned())
        .unwrap_or_else(|| "Ubuntu-Light".to_string());
    let default_proportional_chain: Vec<String> = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    // Bundled production fonts. epaint 0.38.1 cannot select by weight:
    // `FontId` carries only size + family (weight is a TODO there) and a
    // family resolves each char to the *first* face in its chain whose
    // charmap has the glyph, so a bold face listed after its regular
    // twin would never be picked (and `RichText::strong()` is color-only
    // in egui — no face or faux-stroke change). The regulars therefore
    // head the main families, and the bold faces get their own `Name`
    // families below for callers that want true bold; `strong()` text
    // keeps rendering in the regular face.
    let bundled: &[(&str, &[u8])] = &[
        ("inter", include_bytes!("../assets/fonts/Inter-Regular.ttf")),
        (
            "inter-bold",
            include_bytes!("../assets/fonts/Inter-Bold.ttf"),
        ),
        (
            "atkinson",
            include_bytes!("../assets/fonts/AtkinsonHyperlegible-Regular.ttf"),
        ),
        (
            "atkinson-bold",
            include_bytes!("../assets/fonts/AtkinsonHyperlegible-Bold.ttf"),
        ),
        (
            "opendyslexic",
            include_bytes!("../assets/fonts/OpenDyslexic-Regular.ttf"),
        ),
        (
            "opendyslexic-bold",
            include_bytes!("../assets/fonts/OpenDyslexic-Bold.ttf"),
        ),
        (
            "pixelify",
            include_bytes!("../assets/fonts/PixelifySans-Regular.ttf"),
        ),
        (
            "pixelify-bold",
            include_bytes!("../assets/fonts/PixelifySans-Bold.ttf"),
        ),
    ];
    for (name, bytes) in bundled {
        fonts.font_data.insert(
            name.to_string(),
            Arc::new(egui::FontData::from_static(bytes)),
        );
    }
    eprintln!(
        "loaded bundled fonts: inter, inter-bold, atkinson, atkinson-bold, \
         opendyslexic, opendyslexic-bold, pixelify, pixelify-bold"
    );

    // Bundled primary at the front of Proportional (position 0); egui's
    // defaults stay after it for glyph fallback, CJK is appended at the
    // end by the loop below, as before. Monospace is left untouched.
    let proportional_primary = if pixel { "pixelify" } else { "inter" };
    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        list.insert(0, proportional_primary.to_string());
    }

    let mut loaded_cjk: Vec<String> = Vec::new();
    let mut reader_serif_loaded = false;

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
        } else if *name == "reader-serif" {
            reader_serif_loaded = loaded;
            // Reader serif body: the loaded face first, CJK fallbacks
            // after it so Japanese/Chinese reader text still resolves
            // glyphs; when no face file was found the default
            // proportional font stands in (same fallback this family
            // has always used).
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

    // Bundled reader families, mirroring the production CSS stacks
    // (`"Atkinson Hyperlegible", Georgia, sans-serif` and
    // `"OpenDyslexic", "Atkinson Hyperlegible", Georgia, sans-serif`):
    // the loaded Georgia face (or the default proportional face when no
    // serif file was found) covers glyphs the bundled subset lacks
    // (e.g. Polish/Cyrillic in the Atkinson latin subset), then the
    // default proportional chain, then any loaded CJK faces.
    fn named_family(
        primaries: &[&str],
        middle: &[String],
        default_chain: &[String],
        cjk: &[String],
    ) -> Vec<String> {
        let mut family: Vec<String> = primaries.iter().map(|s| (*s).to_string()).collect();
        family.extend(middle.iter().cloned());
        family.extend(default_chain.iter().cloned());
        family.extend(cjk.iter().cloned());
        family
    }

    let serif_fallback = if reader_serif_loaded {
        "reader-serif".to_string()
    } else {
        default_proportional_first.clone()
    };
    let insert_named = |fonts: &mut egui::FontDefinitions, name: &str, family: Vec<String>| {
        fonts
            .families
            .insert(egui::FontFamily::Name(name.into()), family);
    };

    insert_named(
        &mut fonts,
        "atkinson",
        named_family(
            &["atkinson"],
            &[serif_fallback.clone()],
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );
    insert_named(
        &mut fonts,
        "atkinson-bold",
        named_family(
            &["atkinson-bold", "atkinson"],
            &[serif_fallback.clone()],
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );
    let dyslexia_middle = vec!["atkinson".to_string(), serif_fallback.clone()];
    let dyslexia_family = named_family(
        &["opendyslexic"],
        &dyslexia_middle,
        &default_proportional_chain,
        &loaded_cjk,
    );
    insert_named(&mut fonts, "reader-dyslexia", dyslexia_family.clone());
    insert_named(&mut fonts, "opendyslexic", dyslexia_family);
    let dyslexia_bold_family = named_family(
        &["opendyslexic-bold", "opendyslexic"],
        &dyslexia_middle,
        &default_proportional_chain,
        &loaded_cjk,
    );
    insert_named(
        &mut fonts,
        "reader-dyslexia-bold",
        dyslexia_bold_family.clone(),
    );
    insert_named(&mut fonts, "opendyslexic-bold", dyslexia_bold_family);

    // The UI faces as named families too (the pixel theme only needs the
    // Proportional swap above, but explicit names cost nothing — epaint
    // parses a family lazily, on first use).
    insert_named(
        &mut fonts,
        "inter",
        named_family(&["inter"], &[], &default_proportional_chain, &loaded_cjk),
    );
    insert_named(
        &mut fonts,
        "inter-bold",
        named_family(
            &["inter-bold", "inter"],
            &[],
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );
    insert_named(
        &mut fonts,
        "pixelify",
        named_family(&["pixelify"], &[], &default_proportional_chain, &loaded_cjk),
    );
    insert_named(
        &mut fonts,
        "pixelify-bold",
        named_family(
            &["pixelify-bold", "pixelify"],
            &[],
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );

    ctx.set_fonts(fonts);
}

/// Startup font install with the default (non-pixel) UI face; the pixel
/// theme toggle should call [`set_app_fonts`] with `pixel: true` instead.
pub fn install_system_fonts(ctx: &egui::Context) {
    set_app_fonts(ctx, false);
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
