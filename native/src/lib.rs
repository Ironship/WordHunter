mod android_jni;
mod app;
pub mod import_formats;
mod model;
pub mod profiler;
mod srs;
pub mod starter_books;
mod store;
mod svg_assets;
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
        (
            "reader-serif-bold",
            &[
                r"C:\Windows\Fonts\georgiab.ttf",
                r"C:\Windows\Fonts\timesbd.ttf",
                "/System/Library/Fonts/Supplemental/Georgia Bold.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Bold.ttf",
            ],
        ),
        (
            "reader-serif-italic",
            &[
                r"C:\Windows\Fonts\georgiai.ttf",
                r"C:\Windows\Fonts\timesi.ttf",
                "/System/Library/Fonts/Supplemental/Georgia Italic.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Italic.ttf",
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
    let mut reader_serif_bold_loaded = false;
    let mut reader_serif_italic_loaded = false;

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
        } else if *name == "reader-serif-bold" {
            reader_serif_bold_loaded = loaded;
        } else if *name == "reader-serif-italic" {
            reader_serif_italic_loaded = loaded;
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

    // Reader-serif bold/italic companions for **bold** / *italic*
    // format markers: system Georgia/Times faces when present,
    // falling back to the regular serif chain otherwise.
    insert_named(
        &mut fonts,
        "reader-serif-bold",
        named_family(
            if reader_serif_bold_loaded {
                &["reader-serif-bold"]
            } else {
                &[]
            },
            std::slice::from_ref(&serif_fallback),
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );
    insert_named(
        &mut fonts,
        "reader-serif-italic",
        named_family(
            if reader_serif_italic_loaded {
                &["reader-serif-italic"]
            } else {
                &[]
            },
            std::slice::from_ref(&serif_fallback),
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );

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

/// Windows monitor lookup for the default window placement: find the
/// monitor whose EDID instance id / description matches the preferred
/// needle (by default Dell, EDID manufacturer code `DEL`) and center the
/// window in its work area. Override the needle with
/// `WORDHUNTER_NATIVE_MONITOR` (case-insensitive substring, e.g. `ACR` for
/// Acer, `SAM` for Samsung) or disable the placement with
/// `WORDHUNTER_NATIVE_NO_PREFERRED_MONITOR=1`. Without a match the OS
/// default placement is kept. Desktop Windows only; other platforms are
/// unchanged.
#[cfg(windows)]
mod preferred_monitor {
    use std::ffi::c_void;

    #[repr(C)]
    #[allow(dead_code)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct MonitorInfoExW {
        cb_size: u32,
        monitor: Rect,
        work: Rect,
        flags: u32,
        device: [u16; 32],
    }

    #[repr(C)]
    struct DisplayDeviceW {
        cb: u32,
        name: [u16; 32],
        string: [u16; 128],
        state_flags: u32,
        id: [u16; 128],
        key: [u16; 128],
    }

    extern "system" {
        fn EnumDisplayMonitors(
            hdc: *mut c_void,
            clip: *const Rect,
            callback: extern "system" fn(*mut c_void, *mut c_void, *const Rect, *mut c_void) -> i32,
            data: *mut c_void,
        ) -> i32;
        fn GetMonitorInfoW(hmonitor: *mut c_void, info: *mut MonitorInfoExW) -> i32;
        fn EnumDisplayDevicesW(
            device: *const u16,
            dev_num: u32,
            display_device: *mut DisplayDeviceW,
            flags: u32,
        ) -> i32;
    }

    #[link(name = "shcore")]
    extern "system" {
        fn GetDpiForMonitor(
            hmonitor: *mut c_void,
            dpi_type: u32,
            dpi_x: *mut u32,
            dpi_y: *mut u32,
        ) -> i32;
    }

    struct Search {
        needles: Vec<String>,
        // (work left, top, right, bottom, effective dpi x)
        found: Option<(i32, i32, i32, i32, u32)>,
    }

    fn wide_to_string(value: &[u16]) -> String {
        let end = value.iter().position(|&c| c == 0).unwrap_or(value.len());
        String::from_utf16_lossy(&value[..end])
    }

    extern "system" fn enumerate(
        hmonitor: *mut c_void,
        _hdc: *mut c_void,
        _rect: *const Rect,
        data: *mut c_void,
    ) -> i32 {
        unsafe {
            let search = &mut *(data as *mut Search);
            let mut info = MonitorInfoExW {
                cb_size: std::mem::size_of::<MonitorInfoExW>() as u32,
                monitor: Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                work: Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                flags: 0,
                device: [0; 32],
            };
            if GetMonitorInfoW(hmonitor, &mut info) == 0 {
                return 1;
            }
            let device_name = wide_to_string(&info.device);
            let mut haystack = device_name.clone();
            if !device_name.is_empty() {
                let mut dd = DisplayDeviceW {
                    cb: std::mem::size_of::<DisplayDeviceW>() as u32,
                    name: [0; 32],
                    string: [0; 128],
                    state_flags: 0,
                    id: [0; 128],
                    key: [0; 128],
                };
                let device_wide: Vec<u16> = device_name
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                // EDD_GET_DEVICE_INTERFACE_NAME (1): `id` is the
                // `\\?\DISPLAY#<EDID>#...` interface path.
                if EnumDisplayDevicesW(device_wide.as_ptr(), 0, &mut dd, 1) != 0 {
                    haystack.push(' ');
                    haystack.push_str(&wide_to_string(&dd.id));
                    haystack.push(' ');
                    haystack.push_str(&wide_to_string(&dd.string));
                }
            }
            let haystack = haystack.to_lowercase();
            if search
                .needles
                .iter()
                .any(|n| !n.is_empty() && haystack.contains(n.as_str()))
            {
                let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
                let _ = GetDpiForMonitor(hmonitor, 0, &mut dpi_x, &mut dpi_y);
                search.found = Some((
                    info.work.left,
                    info.work.top,
                    info.work.right,
                    info.work.bottom,
                    dpi_x.max(72),
                ));
            }
            1
        }
    }

    /// Logical (point) position centering a window of the given inner size
    /// on the preferred monitor, or `None` to keep the OS default.
    pub fn position(inner_w: f32, inner_h: f32) -> Option<(f32, f32)> {
        if std::env::var_os("WORDHUNTER_NATIVE_NO_PREFERRED_MONITOR").is_some() {
            return None;
        }
        let needles = match std::env::var("WORDHUNTER_NATIVE_MONITOR") {
            Ok(v) if !v.trim().is_empty() => vec![v.trim().to_lowercase()],
            // Default (user preference, 2026-12-18): Dell, EDID code `DEL`.
            _ => vec!["del".to_string(), "dell".to_string()],
        };
        let mut search = Search {
            needles,
            found: None,
        };
        unsafe {
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                enumerate,
                &mut search as *mut Search as *mut c_void,
            );
        }
        let (left, top, right, bottom, dpi) = search.found?;
        let scale = dpi as f32 / 96.0;
        let work_left = left as f32 / scale;
        let work_top = top as f32 / scale;
        let work_w = (right - left) as f32 / scale;
        let work_h = (bottom - top) as f32 / scale;
        let x = work_left + ((work_w - inner_w) / 2.0).max(8.0);
        let y = work_top + ((work_h - inner_h) / 2.0).max(8.0);
        Some((x, y))
    }
}

/// Desktop entry point (called by the thin binary in `main.rs`).
pub fn run_desktop() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([380.0, 520.0])
        .with_title("Word Hunter");
    #[cfg(windows)]
    if let Some((x, y)) = preferred_monitor::position(1440.0, 900.0) {
        viewport = viewport.with_position(egui::pos2(x, y));
    }
    #[cfg(not(target_os = "android"))]
    let renderer = match std::env::var("WORDHUNTER_NATIVE_RENDERER")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "glow" | "gl" | "opengl" => eframe::Renderer::Glow,
        _ => eframe::Renderer::Wgpu,
    };
    #[cfg(target_os = "android")]
    let renderer = eframe::Renderer::Glow;
    let options = eframe::NativeOptions {
        viewport,
        renderer,
        ..Default::default()
    };
    eframe::run_native(
        "Word Hunter",
        options,
        Box::new(|cc| {
            #[cfg(not(target_os = "android"))]
            if let Some(rs) = cc.wgpu_render_state.as_ref() {
                let info = rs.adapter.get_info();
                profiler::set_gpu_info(format!(
                    "Wgpu/{:?} | adapter={} | type={:?} | driver={} ({})",
                    info.backend, info.name, info.device_type, info.driver, info.driver_info
                ));
            }
            if profiler::gpu_info_empty() {
                if let Some(gl) = cc.gl.as_ref() {
                    use eframe::glow::HasContext as _;
                    let vendor = unsafe { gl.get_parameter_string(eframe::glow::VENDOR) };
                    let renderer = unsafe { gl.get_parameter_string(eframe::glow::RENDERER) };
                    let version = unsafe { gl.get_parameter_string(eframe::glow::VERSION) };
                    profiler::set_gpu_info(format!(
                        "Glow/OpenGL | vendor={vendor} | renderer={renderer} | version={version}"
                    ));
                }
            }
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
        let tmp = p.join("tmp");
        let _ = std::fs::create_dir_all(&tmp);
        std::env::set_var("TMPDIR", &tmp);
    }
    // Seed the JNI bridge (ACTION_VIEW intents + PdfRenderer).
    android_jni::init(app.vm_as_ptr() as usize, app.activity_as_ptr() as usize);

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
            #[cfg(feature = "glow")]
            if let Some(gl) = cc.gl.as_ref() {
                use eframe::glow::HasContext as _;
                let vendor = unsafe { gl.get_parameter_string(eframe::glow::VENDOR) };
                let renderer = unsafe { gl.get_parameter_string(eframe::glow::RENDERER) };
                let version = unsafe { gl.get_parameter_string(eframe::glow::VERSION) };
                profiler::set_gpu_info(format!(
                    "Glow/OpenGL | vendor={vendor} | renderer={renderer} | version={version}"
                ));
            }
            install_system_fonts(&cc.egui_ctx);
            Ok(Box::new(app::WordHunterApp::new()))
        }),
        &event_loop,
    );
    let _ = event_loop.run_app(&mut winit_app);
}
