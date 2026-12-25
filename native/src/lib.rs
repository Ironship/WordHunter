#[cfg(target_os = "android")]
mod android_jni;
pub mod android_ocr;
pub mod anim;
mod app;
#[cfg(not(target_os = "android"))]
pub mod desktop_ocr_models;
pub mod gestures;
pub mod import_formats;
mod model;
pub mod offline_translator;
pub mod profiler;
mod srs;
pub mod starter_books;
mod store;
mod svg_assets;
mod tokenizer;
pub mod tts;
pub mod video_player;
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
                "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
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
                "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
                "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            ],
        ),
        (
            "reader-serif",
            &[
                r"C:\Windows\Fonts\georgia.ttf",
                r"C:\Windows\Fonts\times.ttf",
                "/system/fonts/NotoSerif-Regular.ttf",
                "/System/Library/Fonts/Supplemental/Georgia.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf",
                "/usr/share/fonts/TTF/DejaVuSerif.ttf",
            ],
        ),
        (
            "reader-serif-bold",
            &[
                r"C:\Windows\Fonts\georgiab.ttf",
                r"C:\Windows\Fonts\timesbd.ttf",
                "/system/fonts/NotoSerif-Bold.ttf",
                "/System/Library/Fonts/Supplemental/Georgia Bold.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Bold.ttf",
                "/usr/share/fonts/TTF/DejaVuSerif-Bold.ttf",
            ],
        ),
        (
            "reader-serif-italic",
            &[
                r"C:\Windows\Fonts\georgiai.ttf",
                r"C:\Windows\Fonts\timesi.ttf",
                "/system/fonts/NotoSerif-Italic.ttf",
                "/System/Library/Fonts/Supplemental/Georgia Italic.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSerif-Italic.ttf",
                "/usr/share/fonts/TTF/DejaVuSerif-Italic.ttf",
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
            "inter-semibold",
            include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
        ),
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
    fn with_smooth_hinting(mut data: egui::FontData) -> egui::FontData {
        data.tweak.hinting_target = egui::epaint::text::HintingTarget::Smooth(
            egui::epaint::text::SmoothHinting {
                light: true,
                symmetric_rendering: true,
                preserve_linear_metrics: true,
            },
        );
        data
    }
    for (name, bytes) in bundled {
        let data = egui::FontData::from_static(bytes);
        let data = if *name == "pixelify" || *name == "pixelify-bold" {
            data
        } else {
            with_smooth_hinting(data)
        };
        fonts.font_data.insert(name.to_string(), Arc::new(data));
    }
    if profiler::enabled() {
        eprintln!(
            "loaded bundled fonts: inter, inter-bold, atkinson, atkinson-bold, \
             opendyslexic, opendyslexic-bold, pixelify, pixelify-bold"
        );
    }

    // Bundled primary at the front of Proportional (position 0); egui's
    // defaults stay after it for glyph fallback, CJK is appended at the
    // end by the loop below, as before. Monospace is left untouched.
    let proportional_primary = if pixel { "pixelify" } else { "inter" };
    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        list.insert(0, proportional_primary.to_string());
    }

    // Cache resolved system font bytes across theme toggles and share a
    // single FontData Arc when two logical slots (e.g. cjk-ja & cjk-zh on
    // Linux/Android) resolve to the exact same .ttc file (~20-36 MB saved).
    struct CachedSystemFont {
        path: String,
        data: Arc<egui::FontData>,
    }
    static SYSTEM_FONT_CACHE: std::sync::OnceLock<
        std::collections::HashMap<&'static str, Option<CachedSystemFont>>,
    > = std::sync::OnceLock::new();
    let cached_fonts = SYSTEM_FONT_CACHE.get_or_init(|| {
        let mut by_path: std::collections::HashMap<String, Arc<egui::FontData>> =
            std::collections::HashMap::new();
        let mut map = std::collections::HashMap::new();
        for (name, paths) in candidates {
            let mut found = None;
            for path in *paths {
                if let Some(existing) = by_path.get(*path) {
                    found = Some(CachedSystemFont {
                        path: (*path).to_string(),
                        data: existing.clone(),
                    });
                    break;
                }
                if let Ok(bytes) = std::fs::read(path) {
                    let data = Arc::new(with_smooth_hinting(egui::FontData::from_owned(bytes)));
                    by_path.insert((*path).to_string(), data.clone());
                    if profiler::enabled() {
                        eprintln!("loaded system font {name} from {path}");
                    }
                    found = Some(CachedSystemFont {
                        path: (*path).to_string(),
                        data,
                    });
                    break;
                }
            }
            map.insert(*name, found);
        }
        map
    });

    let mut loaded_cjk: Vec<String> = Vec::new();
    let mut loaded_cjk_paths: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut reader_serif_loaded = false;
    let mut reader_serif_bold_loaded = false;
    let mut reader_serif_italic_loaded = false;

    for (name, _paths) in candidates {
        let entry = cached_fonts.get(*name).and_then(|o| o.as_ref());
        let loaded = entry.is_some();
        if let Some(cf) = entry {
            if name.starts_with("cjk-") {
                if let Some(existing_name) = loaded_cjk_paths.get(&cf.path) {
                    if !loaded_cjk.contains(existing_name) {
                        loaded_cjk.push(existing_name.clone());
                    }
                    continue;
                }
                loaded_cjk_paths.insert(cf.path.clone(), (*name).to_string());
            }
            fonts.font_data.insert((*name).to_string(), cf.data.clone());
        }
        if name.starts_with("cjk-") {
            if loaded {
                loaded_cjk.push((*name).to_string());
                // Lowest priority: only used for glyphs the primary fonts lack.
                if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                    list.push((*name).to_string());
                }
                if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                    list.push((*name).to_string());
                }
            }
        } else if *name == "reader-serif-bold" {
            reader_serif_bold_loaded = loaded;
        } else if *name == "reader-serif-italic" {
            reader_serif_italic_loaded = loaded;
        } else if *name == "reader-serif" {
            reader_serif_loaded = loaded;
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
        "reader-serif-bold-italic",
        named_family(
            if reader_serif_italic_loaded {
                &["reader-serif-italic"]
            } else if reader_serif_bold_loaded {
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
    insert_named(
        &mut fonts,
        "reader-atkinson",
        named_family(
            &["atkinson"],
            &[serif_fallback.clone()],
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );
    insert_named(
        &mut fonts,
        "reader-atkinson-bold",
        named_family(
            &["atkinson-bold", "atkinson"],
            &[serif_fallback.clone()],
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );
    insert_named(
        &mut fonts,
        "reader-atkinson-italic",
        named_family(
            if reader_serif_italic_loaded {
                &["reader-serif-italic", "atkinson"]
            } else {
                &["atkinson"]
            },
            &[serif_fallback.clone()],
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );
    insert_named(
        &mut fonts,
        "reader-atkinson-bold-italic",
        named_family(
            if reader_serif_italic_loaded {
                &["atkinson-bold", "reader-serif-italic", "atkinson"]
            } else {
                &["atkinson-bold", "atkinson"]
            },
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
    insert_named(
        &mut fonts,
        "reader-dyslexia-italic",
        named_family(
            if reader_serif_italic_loaded {
                &["reader-serif-italic", "opendyslexic"]
            } else {
                &["opendyslexic"]
            },
            &dyslexia_middle,
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );
    insert_named(
        &mut fonts,
        "reader-dyslexia-bold-italic",
        named_family(
            if reader_serif_italic_loaded {
                &["opendyslexic-bold", "reader-serif-italic", "opendyslexic"]
            } else {
                &["opendyslexic-bold", "opendyslexic"]
            },
            &dyslexia_middle,
            &default_proportional_chain,
            &loaded_cjk,
        ),
    );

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
        "inter-semibold",
        named_family(
            &["inter-semibold", "inter"],
            &[],
            &default_proportional_chain,
            &loaded_cjk,
        ),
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
                return 0;
            }
            1
        }
    }

    /// Logical (point) position centering a window of the given inner size
    /// on an explicitly requested monitor (`WORDHUNTER_NATIVE_MONITOR`).
    /// Returns `None` by default so users get standard OS placement.
    pub fn position(inner_w: f32, inner_h: f32) -> Option<(f32, f32)> {
        if std::env::var_os("WORDHUNTER_NATIVE_NO_PREFERRED_MONITOR").is_some() {
            return None;
        }
        let needles = match std::env::var("WORDHUNTER_NATIVE_MONITOR") {
            Ok(v) if !v.trim().is_empty() => vec![v.trim().to_lowercase()],
            _ => return None,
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

#[cfg(not(target_os = "android"))]
fn load_window_icon() -> Option<Arc<egui::IconData>> {
    let bytes = include_bytes!("../assets/icons/icon-256.png");
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Some(Arc::new(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    }))
}

#[cfg(not(target_os = "android"))]
fn probe_backends(backends: wgpu::Backends, power_preference: wgpu::PowerPreference) -> bool {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::from_build_config().with_env(),
        backend_options: wgpu::BackendOptions::from_env_or_default(),
        memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
        display: None,
    });
    let adapters = pollster::block_on(instance.enumerate_adapters(backends));
    if adapters.is_empty() {
        return false;
    }
    pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference,
        compatible_surface: None,
        force_fallback_adapter: false,
        apply_limit_buckets: false,
    }))
    .is_ok()
}

#[cfg(not(target_os = "android"))]
fn select_wgpu_backends(power_preference: wgpu::PowerPreference) -> Option<wgpu::Backends> {
    if let Some(env_b) = wgpu::Backends::from_env() {
        return probe_backends(env_b, power_preference).then_some(env_b);
    }
    #[cfg(windows)]
    {
        if probe_backends(wgpu::Backends::DX12, power_preference) {
            return Some(wgpu::Backends::DX12);
        }
    }
    let fallback = wgpu::Backends::PRIMARY | wgpu::Backends::GL;
    probe_backends(fallback, power_preference).then_some(fallback)
}

/// Acquire a desktop single-instance lock so two processes never race on the
/// shared `records/v1/` store. Returns `Some(guard)` to hold until exit, or
/// `None` if another instance is already running (focusing it on Windows).
#[cfg(not(target_os = "android"))]
struct SingleInstanceGuard {
    #[cfg(windows)]
    _handle: usize,
    #[cfg(windows)]
    pid_path: Option<std::path::PathBuf>,
    #[cfg(unix)]
    path: std::path::PathBuf,
}

#[cfg(not(target_os = "android"))]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            if self._handle != 0 {
                unsafe {
                    let _ = windows::Win32::Foundation::CloseHandle(
                        windows::Win32::Foundation::HANDLE(self._handle as *mut core::ffi::c_void),
                    );
                }
            }
            if let Some(pid_path) = self.pid_path.take() {
                let _ = std::fs::remove_file(pid_path);
            }
        }
        #[cfg(unix)]
        {
            if !self.path.as_os_str().is_empty() {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

pub(crate) static LEGACY_TAURI_DETECTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(not(target_os = "android"))]
fn is_headless_isolated() -> bool {
    std::env::var("WORDHUNTER_NATIVE_DATA")
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
}

#[cfg(not(target_os = "android"))]
fn startup_log_path() -> std::path::PathBuf {
    store::default_production_dir().join("native-startup.log")
}

pub(crate) fn log_startup_error(msg: &str) {
    eprintln!("{msg}");
    #[cfg(not(target_os = "android"))]
    {
        use std::io::Write as _;
        let path = startup_log_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "[{secs} pid={}] {msg}", std::process::id());
        }
    }
}

#[cfg(not(target_os = "android"))]
fn show_startup_error(title: &str, message: &str) {
    if is_headless_isolated() {
        return;
    }
    let _ = rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(title)
        .set_description(message)
        .show();
}

#[cfg(not(target_os = "android"))]
fn install_startup_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log_startup_error(&format!("panic: {info}"));
        default_hook(info);
    }));
}

#[cfg(not(target_os = "android"))]
enum SingleInstanceOutcome {
    Acquired(SingleInstanceGuard),
    AlreadyRunning,
    Failed(String),
}

#[cfg(windows)]
static MAIN_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

#[cfg(windows)]
fn find_main_hwnd() -> Option<windows::Win32::Foundation::HWND> {
    use std::ffi::c_void;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
    };
    #[link(name = "user32")]
    extern "system" {
        fn IsWindow(hwnd: HWND) -> i32;
    }

    let cached = MAIN_HWND.load(std::sync::atomic::Ordering::Relaxed);
    if cached != 0 {
        let h = HWND(cached as *mut c_void);
        if unsafe { IsWindow(h) != 0 && IsWindowVisible(h).as_bool() } {
            return Some(h);
        }
        MAIN_HWND.store(0, std::sync::atomic::Ordering::Relaxed);
    }

    struct Search {
        pid: u32,
        hwnd: HWND,
    }
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let search = &mut *(lparam.0 as *mut Search);
        let mut wp = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut wp));
        if wp != search.pid || !IsWindowVisible(hwnd).as_bool() {
            return windows::core::BOOL(1);
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok()
            && (rect.right - rect.left) > 200
            && (rect.bottom - rect.top) > 200
        {
            search.hwnd = hwnd;
            return windows::core::BOOL(0);
        }
        windows::core::BOOL(1)
    }

    let mut search = Search {
        pid: std::process::id(),
        hwnd: HWND::default(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut search as *mut Search as isize));
    }
    if search.hwnd.0.is_null() {
        None
    } else {
        MAIN_HWND.store(search.hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
        Some(search.hwnd)
    }
}

#[cfg(windows)]
fn windows_transparency_effects_enabled() -> bool {
    use std::ffi::c_void;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
    }
    // HKEY_CURRENT_USER = (HKEY)(LONG)0x80000001
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let value: Vec<u16> = "EnableTransparency\0".encode_utf16().collect();
    let mut data: u32 = 1;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    if status == 0 {
        data != 0
    } else {
        true
    }
}

#[cfg(windows)]
pub(crate) fn windows_os_transparency_enabled() -> bool {
    windows_transparency_effects_enabled()
}

/// Zeroes the Win32 GDI redirection bitmap behind wgpu's DX12 DirectComposition
/// visual (`BLACKNESS` writes `0x00000000` ARGB so DWM treats uncovered pixels
/// as fully transparent instead of showing the unzeroed white GDI surface).
#[cfg(windows)]
pub(crate) fn clear_window_redirection_surface() -> bool {
    use std::ffi::c_void;
    use windows::Win32::Foundation::{HWND, RECT};
    #[link(name = "user32")]
    extern "system" {
        fn GetDC(hwnd: HWND) -> *mut c_void;
        fn ReleaseDC(hwnd: HWND, hdc: *mut c_void) -> i32;
        fn GetClientRect(hwnd: HWND, lp_rect: *mut RECT) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn PatBlt(hdc: *mut c_void, x: i32, y: i32, w: i32, h: i32, rop: u32) -> i32;
    }
    const BLACKNESS: u32 = 0x0000_0042;

    let Some(hwnd) = find_main_hwnd() else {
        return false;
    };
    unsafe {
        let mut cr = RECT::default();
        if GetClientRect(hwnd, &mut cr) == 0 {
            return false;
        }
        let w = (cr.right - cr.left).max(0);
        let h = (cr.bottom - cr.top).max(0);
        if w == 0 || h == 0 {
            return false;
        }
        let hdc = GetDC(hwnd);
        if hdc.is_null() {
            return false;
        }
        let _ = PatBlt(hdc, 0, 0, w, h, BLACKNESS);
        let _ = ReleaseDC(hwnd, hdc);
    }
    true
}

#[cfg(windows)]
pub(crate) fn apply_window_appearance(dark: bool, glass: bool, backdrop_id: u8, win_alpha: u8) -> bool {
    use std::ffi::c_void;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_LAYERED,
    };

    #[repr(C)]
    struct Margins {
        left: i32,
        right: i32,
        top: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct DwmBlurBehind {
        dw_flags: u32,
        f_enable: i32,
        h_rgn_blur: *mut c_void,
        f_transition_on_maximized: i32,
    }
    #[repr(C)]
    struct AccentPolicy {
        accent_state: u32,
        accent_flags: u32,
        gradient_color: u32,
        animation_id: u32,
    }
    #[repr(C)]
    struct WindowCompositionAttribData {
        attribute: u32,
        data: *mut c_void,
        size_of_data: usize,
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: HWND,
            dw_attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
        fn DwmExtendFrameIntoClientArea(hwnd: HWND, p_mar_inset: *const Margins) -> i32;
        fn DwmEnableBlurBehindWindow(hwnd: HWND, p_blur_behind: *const DwmBlurBehind) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateRectRgn(x1: i32, y1: i32, x2: i32, y2: i32) -> *mut c_void;
        fn DeleteObject(ho: *mut c_void) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleA(lp_module_name: *const u8) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    }

    unsafe fn set_accent_policy(hwnd: HWND, enable: bool) -> bool {
        let user32 = GetModuleHandleA(b"user32.dll\0".as_ptr());
        if user32.is_null() {
            return false;
        }
        let proc = GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr());
        if proc.is_null() {
            return false;
        }
        type SetWcaFn = unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;
        let set_wca: SetWcaFn = std::mem::transmute(proc);
        // WCA_ACCENT_POLICY = 19, ACCENT_DISABLED = 0, ACCENT_ENABLE_ACRYLICBLURBEHIND = 4
        let mut policy = AccentPolicy {
            accent_state: if enable { 4 } else { 0 },
            accent_flags: 0,
            gradient_color: if enable { 0x3812_0B05 } else { 0 },
            animation_id: 0,
        };
        let mut data = WindowCompositionAttribData {
            attribute: 19,
            data: (&mut policy as *mut AccentPolicy).cast(),
            size_of_data: std::mem::size_of::<AccentPolicy>(),
        };
        set_wca(hwnd, &mut data) != 0
    }

    unsafe fn enable_empty_rgn_transparency(hwnd: HWND) {
        let rgn = CreateRectRgn(0, 0, -1, -1);
        let bb = DwmBlurBehind {
            dw_flags: 3, // DWM_BB_ENABLE | DWM_BB_BLURREGION
            f_enable: 1,
            h_rgn_blur: rgn,
            f_transition_on_maximized: 0,
        };
        let _ = DwmEnableBlurBehindWindow(hwnd, &bb);
        if !rgn.is_null() {
            let _ = DeleteObject(rgn);
        }
    }

    unsafe fn disable_blur_behind(hwnd: HWND) {
        let bb = DwmBlurBehind {
            dw_flags: 1, // DWM_BB_ENABLE
            f_enable: 0,
            h_rgn_blur: std::ptr::null_mut(),
            f_transition_on_maximized: 0,
        };
        let _ = DwmEnableBlurBehindWindow(hwnd, &bb);
    }

    let Some(hwnd) = find_main_hwnd() else {
        return false;
    };

    unsafe {
        const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
        const DWMWA_BORDER_COLOR: u32 = 34;
        const DWMWA_CAPTION_COLOR: u32 = 35;
        const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
        const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;
        const DWMSBT_NONE: i32 = 1;
        const DWMSBT_TRANSIENTWINDOW: i32 = 3; // Windows 11 Acrylic

        // Always strip legacy WS_EX_LAYERED so text stays crisp and DWM Acrylic works.
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let layered_bit = WS_EX_LAYERED.0 as isize;
        if (ex & layered_bit) != 0 {
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !layered_bit);
        }

        if glass {
            let dark_val: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark_val as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            if crate::app::os_glass_blur_supported() && win_alpha < 254 {
                if windows_transparency_effects_enabled() {
                    // Disable winit's legacy empty-region DwmEnableBlurBehindWindow so Win11 Acrylic applies cleanly.
                    disable_blur_behind(hwnd);
                    let margins = Margins {
                        left: -1,
                        right: -1,
                        top: -1,
                        bottom: -1,
                    };
                    let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
                    let backdrop: i32 = DWMSBT_TRANSIENTWINDOW;
                    let hr = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_SYSTEMBACKDROP_TYPE,
                        (&backdrop as *const i32).cast(),
                        std::mem::size_of::<i32>() as u32,
                    );
                    if hr < 0 && !set_accent_policy(hwnd, true) {
                        let zero_margins = Margins {
                            left: 0,
                            right: 0,
                            top: 0,
                            bottom: 0,
                        };
                        let _ = DwmExtendFrameIntoClientArea(hwnd, &zero_margins);
                        enable_empty_rgn_transparency(hwnd);
                    }
                } else {
                    // OS Transparency Effects are disabled: DWM Acrylic/WCA would force an opaque slab.
                    // Use pure per-pixel DirectComposition alpha translucency instead.
                    let backdrop: i32 = DWMSBT_NONE;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_SYSTEMBACKDROP_TYPE,
                        (&backdrop as *const i32).cast(),
                        std::mem::size_of::<i32>() as u32,
                    );
                    let _ = set_accent_policy(hwnd, false);
                    let margins = Margins {
                        left: 0,
                        right: 0,
                        top: 0,
                        bottom: 0,
                    };
                    let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
                    enable_empty_rgn_transparency(hwnd);
                }
                let _ = clear_window_redirection_surface();
            } else {
                let backdrop: i32 = DWMSBT_NONE;
                let hr = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    (&backdrop as *const i32).cast(),
                    std::mem::size_of::<i32>() as u32,
                );
                if hr < 0 {
                    let _ = set_accent_policy(hwnd, false);
                }
                let margins = Margins {
                    left: 0,
                    right: 0,
                    top: 0,
                    bottom: 0,
                };
                let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
                disable_blur_behind(hwnd);
            }
            let caption_color: u32 = DWMWA_COLOR_DEFAULT;
            let border_color: u32 = match backdrop_id {
                1 => 0x00F0_C94C, // Ocean: BGR arctic cyan border
                2 => 0x00F7_5E84, // Dusk: BGR amethyst border
                _ => 0x00E9_AE3D, // Aurora: BGR KDE Breeze cyan border
            };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                (&caption_color as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&border_color as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        } else {
            let dark_val: i32 = if dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark_val as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            let backdrop: i32 = DWMSBT_NONE;
            let hr = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&backdrop as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            if hr < 0 {
                set_accent_policy(hwnd, false);
            }
            let margins = Margins {
                left: 0,
                right: 0,
                top: 0,
                bottom: 0,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
            disable_blur_behind(hwnd);
            let default_col: u32 = DWMWA_COLOR_DEFAULT;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                (&default_col as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&default_col as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
    true
}

#[cfg(windows)]
fn focus_existing_native_window(expected_pid: Option<u32>) -> bool {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    struct Search {
        expected_pid: Option<u32>,
        self_pid: u32,
        hwnd: HWND,
    }

    unsafe fn is_native_exe_pid(pid: u32) -> bool {
        let Ok(proc_handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc_handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(proc_handle);
        if !ok {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
        path.ends_with("\\wordhunter-native.exe")
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let search = &mut *(lparam.0 as *mut Search);
        if !IsWindowVisible(hwnd).as_bool() {
            return windows::core::BOOL(1);
        }
        let mut wp = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut wp));
        if wp == 0 || wp == search.self_pid {
            return windows::core::BOOL(1);
        }
        let pid_matches = search.expected_pid.is_some_and(|p| p == wp);
        if !pid_matches && !is_native_exe_pid(wp) {
            return windows::core::BOOL(1);
        }
        if !IsIconic(hwnd).as_bool() {
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_err()
                || (rect.right - rect.left) <= 120
                || (rect.bottom - rect.top) <= 120
            {
                return windows::core::BOOL(1);
            }
        }
        search.hwnd = hwnd;
        windows::core::BOOL(0)
    }

    let mut search = Search {
        expected_pid,
        self_pid: std::process::id(),
        hwnd: HWND::default(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut search as *mut Search as isize));
        if !search.hwnd.0.is_null() {
            if IsIconic(search.hwnd).as_bool() {
                let _ = ShowWindow(search.hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(search.hwnd);
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn is_legacy_tauri_running() -> bool {
    unsafe {
        use windows::core::w;
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_ACCESS_RIGHTS};
        const SYNCHRONIZE: u32 = 0x0010_0000;
        if let Ok(h) = OpenMutexW(
            SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZE),
            false,
            w!("com.wordhunter.app-sim"),
        ) {
            let _ = CloseHandle(h);
            true
        } else {
            false
        }
    }
}

#[cfg(not(target_os = "android"))]
fn acquire_single_instance() -> SingleInstanceOutcome {
    // Allow explicit isolated multi-instance smoke tests via WORDHUNTER_NATIVE_DATA.
    if is_headless_isolated() {
        #[cfg(windows)]
        return SingleInstanceOutcome::Acquired(SingleInstanceGuard {
            _handle: 0,
            pid_path: None,
        });
        #[cfg(unix)]
        return SingleInstanceOutcome::Acquired(SingleInstanceGuard {
            path: std::path::PathBuf::new(),
        });
    }
    #[cfg(windows)]
    unsafe {
        use windows::core::w;
        use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows::Win32::System::Threading::CreateMutexW;

        let pid_path = std::env::temp_dir().join("wordhunter-native.pid");
        let handle = match CreateMutexW(None, false, w!("Local\\WordHunterNativeSingleInstance")) {
            Ok(h) => h,
            Err(e) => {
                return SingleInstanceOutcome::Failed(format!(
                    "Could not create single-instance mutex: {e}"
                ));
            }
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            let self_pid = std::process::id();
            let expected_pid = std::fs::read_to_string(&pid_path)
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .filter(|&p| p != 0 && p != self_pid);
            let mut focused = false;
            for attempt in 0..6 {
                if focus_existing_native_window(expected_pid) {
                    focused = true;
                    break;
                }
                if attempt < 5 {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            }
            if !focused {
                let detail = match expected_pid {
                    Some(pid) => format!(
                        "Another Word Hunter Native process (wordhunter-native.exe, PID {pid}) is already running in the background without a visible window yet.\n\nWait a moment for it to finish loading, or end it in Task Manager -> Details and try again."
                    ),
                    None => "Another Word Hunter Native process (wordhunter-native.exe) is already running in the background without a visible window yet.\n\nWait a moment for it to finish loading, or end it in Task Manager -> Details and try again.".to_string(),
                };
                log_startup_error(&format!("single-instance conflict: {detail}"));
                show_startup_error("Word Hunter is already running", &detail);
            }
            return SingleInstanceOutcome::AlreadyRunning;
        }
        let _ = std::fs::write(&pid_path, format!("{}", std::process::id()));
        SingleInstanceOutcome::Acquired(SingleInstanceGuard {
            _handle: handle.0 as usize,
            pid_path: Some(pid_path),
        })
    }
    #[cfg(unix)]
    {
        let dir = std::env::var("XDG_RUNTIME_DIR")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let lock_path = dir.join("wordhunter-native.lock");
        if let Ok(pid_str) = std::fs::read_to_string(&lock_path) {
            if let Ok(pid) = pid_str.trim().parse::<u32>() {
                if std::path::Path::new(&format!("/proc/{pid}")).exists() {
                    return SingleInstanceOutcome::AlreadyRunning;
                }
            }
        }
        let _ = std::fs::write(&lock_path, format!("{}", std::process::id()));
        SingleInstanceOutcome::Acquired(SingleInstanceGuard { path: lock_path })
    }
}

#[cfg(not(target_os = "android"))]
fn build_native_options(
    renderer: eframe::Renderer,
    power_preference: wgpu::PowerPreference,
    wgpu_backends: wgpu::Backends,
) -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1240.0, 820.0])
        .with_min_inner_size([380.0, 520.0])
        .with_title("Word Hunter");
    if renderer == eframe::Renderer::Wgpu {
        viewport = viewport.with_transparent(true);
    }
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(icon);
    }
    #[cfg(windows)]
    if let Some((x, y)) = preferred_monitor::position(1240.0, 820.0) {
        viewport = viewport.with_position(egui::pos2(x, y));
    }
    let mut options = eframe::NativeOptions {
        viewport,
        renderer,
        run_and_return: true,
        ..Default::default()
    };
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(ref mut setup) =
        options.wgpu_options.wgpu_setup
    {
        setup.power_preference = power_preference;
        setup.instance_descriptor.backends = wgpu_backends;
        #[cfg(windows)]
        {
            setup.instance_descriptor.backend_options.dx12.presentation_system =
                wgpu::Dx12SwapchainKind::from_env()
                    .unwrap_or(wgpu::Dx12SwapchainKind::DxgiFromVisual);
        }
    }
    options
}

#[cfg(not(target_os = "android"))]
fn launch_eframe(options: eframe::NativeOptions) -> eframe::Result {
    eframe::run_native(
        "com.wordhunter.native",
        options,
        Box::new(|cc| {
            if let Some(rs) = cc.wgpu_render_state.as_ref() {
                let info = rs.adapter.get_info();
                #[cfg(windows)]
                app::set_os_glass_blur_supported(info.backend == wgpu::Backend::Dx12);
                #[cfg(not(windows))]
                app::set_os_glass_blur_supported(true);
                profiler::set_gpu_info(format!(
                    "Wgpu/{:?} | {} | {:?} | {} ({})",
                    info.backend, info.name, info.device_type, info.driver, info.driver_info
                ));
            } else {
                app::set_os_glass_blur_supported(false);
            }
            if profiler::gpu_info_empty() {
                if let Some(gl) = cc.gl.as_ref() {
                    use eframe::glow::HasContext as _;
                    let vendor = unsafe { gl.get_parameter_string(eframe::glow::VENDOR) };
                    let renderer = unsafe { gl.get_parameter_string(eframe::glow::RENDERER) };
                    let version = unsafe { gl.get_parameter_string(eframe::glow::VERSION) };
                    profiler::set_gpu_info(format!(
                        "Glow/OpenGL | {vendor} | {renderer} | {version}"
                    ));
                }
            }
            install_system_fonts(&cc.egui_ctx);
            Ok(Box::new(app::WordHunterApp::new()))
        }),
    )
}

/// Desktop entry point (called by the thin binary in `main.rs`).
pub fn run_desktop() -> eframe::Result {
    #[cfg(not(target_os = "android"))]
    install_startup_panic_hook();
    #[cfg(not(target_os = "android"))]
    let _single_instance = match acquire_single_instance() {
        SingleInstanceOutcome::Acquired(g) => g,
        SingleInstanceOutcome::AlreadyRunning => {
            log_startup_error("Word Hunter Native is already running.");
            return Ok(());
        }
        SingleInstanceOutcome::Failed(err) => {
            log_startup_error(&err);
            show_startup_error("Word Hunter could not start", &err);
            return Ok(());
        }
    };
    #[cfg(windows)]
    if !is_headless_isolated() && is_legacy_tauri_running() {
        LEGACY_TAURI_DETECTED.store(true, std::sync::atomic::Ordering::Relaxed);
        log_startup_error(
            "Detected running classic Tauri Word Hunter (com.wordhunter.app-sim) sharing the same data folder.",
        );
    }
    #[cfg(not(target_os = "android"))]
    let _ = ctrlc::set_handler(|| {
        store::flush_global_writer();
        std::process::exit(0);
    });
    #[cfg(not(target_os = "android"))]
    {
        let local_meta = store::load_local_meta();
        let requested = std::env::var("WORDHUNTER_NATIVE_RENDERER")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(local_meta.graphics_renderer);
        let power_preference =
            wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower);
        let (renderer, wgpu_backends) = match requested.trim().to_ascii_lowercase().as_str() {
            "glow" | "gl" | "opengl" => (eframe::Renderer::Glow, wgpu::Backends::empty()),
            _ => {
                if let Some(b) = select_wgpu_backends(power_preference) {
                    (eframe::Renderer::Wgpu, b)
                } else {
                    log_startup_error("wgpu adapter unavailable; falling back to OpenGL (Glow)");
                    (eframe::Renderer::Glow, wgpu::Backends::empty())
                }
            }
        };
        let mut result = launch_eframe(build_native_options(
            renderer,
            power_preference,
            wgpu_backends,
        ));
        if let Err(ref wgpu_err) = result {
            if renderer == eframe::Renderer::Wgpu {
                log_startup_error(&format!(
                    "wgpu startup failed ({wgpu_err}); retrying with OpenGL (Glow)"
                ));
                result = launch_eframe(build_native_options(
                    eframe::Renderer::Glow,
                    power_preference,
                    wgpu::Backends::empty(),
                ));
            }
        }
        if let Err(ref err) = result {
            log_startup_error(&format!("startup failed: {err}"));
            show_startup_error(
                "Word Hunter could not start",
                &format!(
                    "Word Hunter could not start:\n\n{err}\n\nDiagnostic log:\n{}",
                    startup_log_path().display()
                ),
            );
        }
        result
    }
    #[cfg(target_os = "android")]
    {
        let options = eframe::NativeOptions {
            renderer: eframe::Renderer::Glow,
            ..Default::default()
        };
        eframe::run_native(
            "com.wordhunter.native",
            options,
            Box::new(|cc| {
                install_system_fonts(&cc.egui_ctx);
                Ok(Box::new(app::WordHunterApp::new()))
            }),
        )
    }
}

/// Android entry point, called by `android-activity` (via winit's
/// `android-native-activity` feature) when the `NativeActivity` starts.
/// The cdylib produced for `aarch64-linux-android` exports this symbol;
/// `main.rs`/`run_desktop` are never invoked on Android.
#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;

    // Pass app-private paths via thread-safe OnceLocks (never mutate process
    // environ with set_var once JVM/ART threads are running).
    if let Some(p) = app.internal_data_path() {
        let tmp = p.join("tmp");
        let _ = std::fs::create_dir_all(&tmp);
        store::set_android_paths(p.join("state.yaml"), tmp);
    }
    // Seed the JNI bridge (ACTION_VIEW intents + PdfRenderer).
    android_jni::init(app.vm_as_ptr() as usize, app.activity_as_ptr() as usize);

    let mut builder = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event();
    builder.with_android_app(app);
    let event_loop = builder
        .build()
        .expect("failed to create winit event loop on Android");

    // NativeOptions::default(): glow renderer is the compiled-in default.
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
                    "Glow/OpenGL | {vendor} | {renderer} | {version}"
                ));
            }
            install_system_fonts(&cc.egui_ctx);
            Ok(Box::new(app::WordHunterApp::new()))
        }),
        &event_loop,
    );
    if let Err(err) = event_loop.run_app(&mut winit_app) {
        android_jni::jlog(6, format!("WordHunter event loop exited with error: {err}"));
    }
    android_jni::shutdown();
}
