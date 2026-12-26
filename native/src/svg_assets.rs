//! Embedded production SVG flags, UI icons (1:1 from `index.html` / `icons.ts`),
//! and starter book cover rasterization via `resvg`.

use eframe::egui;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

const FLAG_EN: &[u8] = include_bytes!("../../src/web/flags/en.svg");
const FLAG_DE: &[u8] = include_bytes!("../../src/web/flags/de.svg");
const FLAG_ES: &[u8] = include_bytes!("../../src/web/flags/es.svg");
const FLAG_FR: &[u8] = include_bytes!("../../src/web/flags/fr.svg");
const FLAG_IT: &[u8] = include_bytes!("../../src/web/flags/it.svg");
const FLAG_PL: &[u8] = include_bytes!("../../src/web/flags/pl.svg");
const FLAG_UK: &[u8] = include_bytes!("../../src/web/flags/uk.svg");
const FLAG_RU: &[u8] = include_bytes!("../../src/web/flags/ru.svg");
const FLAG_JA: &[u8] = include_bytes!("../../src/web/flags/ja.svg");
const FLAG_ZH: &[u8] = include_bytes!("../../src/web/flags/zh.svg");
const FLAG_LA: &[u8] = include_bytes!("../../src/web/flags/la.svg");
const FLAG_GRC: &[u8] = include_bytes!("../../src/web/flags/grc.svg");
const FLAG_OTHER: &[u8] = include_bytes!("../../src/web/flags/other.svg");

fn flag_svg_bytes(code: &str) -> (&'static str, &'static [u8]) {
    let lower = code.trim().to_ascii_lowercase();
    let base = lower.split(['-', '_']).next().unwrap_or("");
    match base {
        "en" | "gb" => ("en", FLAG_EN),
        "de" => ("de", FLAG_DE),
        "es" => ("es", FLAG_ES),
        "fr" => ("fr", FLAG_FR),
        "it" => ("it", FLAG_IT),
        "pl" => ("pl", FLAG_PL),
        "uk" => ("uk", FLAG_UK),
        "ru" => ("ru", FLAG_RU),
        "ja" => ("ja", FLAG_JA),
        "zh" => ("zh", FLAG_ZH),
        "la" => ("la", FLAG_LA),
        "grc" => ("grc", FLAG_GRC),
        _ => ("other", FLAG_OTHER),
    }
}

fn shared_fontdb() -> Arc<resvg::usvg::fontdb::Database> {
    static FONTDB: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    FONTDB
        .get_or_init(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            db.load_font_data(include_bytes!("../assets/fonts/Inter-Regular.ttf").to_vec());
            db.load_font_data(include_bytes!("../assets/fonts/Inter-Bold.ttf").to_vec());
            db.load_font_data(
                include_bytes!("../assets/fonts/AtkinsonHyperlegible-Regular.ttf").to_vec(),
            );
            db.load_font_data(
                include_bytes!("../assets/fonts/AtkinsonHyperlegible-Bold.ttf").to_vec(),
            );
            db.load_system_fonts();
            db.set_sans_serif_family("Inter");
            Arc::new(db)
        })
        .clone()
}

fn empty_fontdb() -> Arc<resvg::usvg::fontdb::Database> {
    static EMPTY: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    EMPTY
        .get_or_init(|| Arc::new(resvg::usvg::fontdb::Database::new()))
        .clone()
}

fn svg_has_text(svg_bytes: &[u8]) -> bool {
    svg_bytes.windows(5).any(|w| w.eq_ignore_ascii_case(b"<text"))
}

/// Rasterize an SVG document into an egui `ColorImage` (premultiplied RGBA).
/// When `cover_crop` is true the image fills `(width_px, height_px)` centered,
/// cropping any excess aspect-ratio margin; otherwise it fits inside.
pub fn rasterize_svg(
    svg_bytes: &[u8],
    width_px: u32,
    height_px: u32,
    cover_crop: bool,
) -> Option<egui::ColorImage> {
    if width_px == 0 || height_px == 0 {
        return None;
    }
    let opts = resvg::usvg::Options {
        fontdb: if svg_has_text(svg_bytes) {
            shared_fontdb()
        } else {
            empty_fontdb()
        },
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_data(svg_bytes, &opts).ok()?;
    let tree_size = tree.size();
    let tw = tree_size.width();
    let th = tree_size.height();
    if tw <= 0.0 || th <= 0.0 {
        return None;
    }
    let sx = width_px as f32 / tw;
    let sy = height_px as f32 / th;
    let scale = if cover_crop { sx.max(sy) } else { sx.min(sy) };
    let dx = (width_px as f32 - tw * scale) * 0.5;
    let dy = (height_px as f32 - th * scale) * 0.5;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(dx, dy);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width_px, height_px)?;
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Some(egui::ColorImage::from_rgba_premultiplied(
        [width_px as usize, height_px as usize],
        pixmap.data(),
    ))
}

#[derive(Clone, Default)]
struct SvgTextureCache {
    flags: HashMap<String, Option<egui::TextureHandle>>,
    icons: HashMap<UiIcon, Option<egui::TextureHandle>>,
    covers: HashMap<String, (u64, Option<egui::TextureHandle>)>,
    tick: u64,
}

const MAX_COVER_TEXTURES: usize = 48;

fn svg_cache_id() -> egui::Id {
    egui::Id::unique("wh-svg-texture-cache")
}

/// 1:1 Lucide-style UI icons copied verbatim from `src/web/index.html` and
/// `src/web/js/icons.ts` (`currentColor` replaced with `#ffffff` for GPU tinting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(dead_code)]
pub enum UiIcon {
    // Sidebar navigation (src/web/index.html)
    NavLibrary,
    NavReader,
    NavTranslator,
    NavDiscover,
    NavVocabulary,
    NavFlashcards,
    NavGraphs,
    NavExport,
    NavSettings,
    NavHelp,
    // Shell / topbar / sort
    Menu,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    Reload,
    ThemeFamiliar,
    ThemeAlternativeFamiliar,
    ThemeClassicAuto,
    ThemeClassicLight,
    ThemeClassicDark,
    ThemePixel,
    ThemeGlass,
    // Shared action icons (src/web/js/icons.ts & index.html)
    Play,
    Pause,
    Stop,
    Book,
    Speaker,
    VolumeOff,
    Video,
    EyeOff,
    Eye,
    Trash,
    Edit,
    Pencil,
    Check,
    Star,
    Plus,
    Minus,
    Search,
    Bookmark,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    ChevronUp,
    Swap,
    Sparkles,
    FileText,
    FileImage,
    SentenceEdit,
    Cards,
    Image,
    Copy,
    X,
    MoreHorizontal,
    LayoutEdit,
    Move,
    MergeLeft,
    MergeRight,
    Split,
    Undo,
    Redo,
}

impl UiIcon {
    fn svg_bytes(self) -> &'static [u8] {
        match self {
            UiIcon::NavLibrary => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 5a2 2 0 0 1 2-2h12v18H6a2 2 0 0 1-2-2z"/><path d="M4 17h14"/><path d="M9 7h6"/></svg>"##,
            UiIcon::NavReader => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 5h7a3 3 0 0 1 3 3v12a2 2 0 0 0-2-2H2z"/><path d="M22 5h-7a3 3 0 0 0-3 3v12a2 2 0 0 1 2-2h8z"/></svg>"##,
            UiIcon::NavTranslator => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 8 6 6"/><path d="m4 14 6-6 2-3"/><path d="M2 5h12"/><path d="M7 2h1"/><path d="m22 22-5-10-5 10"/><path d="M14 18h6"/></svg>"##,
            UiIcon::NavDiscover => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>"##,
            UiIcon::NavVocabulary => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6h13"/><path d="M4 12h13"/><path d="M4 18h9"/><circle cx="20" cy="18" r="2"/></svg>"##,
            UiIcon::NavFlashcards => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7v13c0 .6.4 1 1 1h14"/><path d="M7 3h13c.6 0 1 .4 1 1v13c0 .6-.4 1-1 1H7c-.6 0-1-.4-1-1V4c0-.6.4-1 1-1z"/></svg>"##,
            UiIcon::NavGraphs => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="12" width="3" height="9" rx="1"/><rect x="10" y="7" width="3" height="14" rx="1"/><rect x="17" y="3" width="3" height="18" rx="1"/></svg>"##,
            UiIcon::NavExport => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v12"/><path d="m7 10 5 5 5-5"/><path d="M5 21h14"/></svg>"##,
            UiIcon::NavSettings => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.6 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.6a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>"##,
            UiIcon::NavHelp => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M9.5 9a2.5 2.5 0 1 1 4.2 1.8c-.7.6-1.7 1-1.7 2.2"/><circle cx="12" cy="17" r=".6" fill="#ffffff"/></svg>"##,
            UiIcon::Menu => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.5" stroke-linecap="round"><path d="M4 6h16M4 12h16M4 18h16"/></svg>"##,
            UiIcon::ArrowRight => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/><path d="m12 5 7 7-7 7"/></svg>"##,
            UiIcon::ArrowUp => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19V5"/><path d="m5 12 7-7 7 7"/></svg>"##,
            UiIcon::ArrowDown => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14"/><path d="m19 12-7 7-7-7"/></svg>"##,
            UiIcon::Reload => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="23 4 23 10 17 10"></polyline><path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10"></path></svg>"##,
            UiIcon::ThemeFamiliar => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2"><circle cx="8" cy="8" r="3" fill="#ffffff" opacity=".85"></circle><circle cx="16" cy="8" r="3"></circle><circle cx="8" cy="16" r="3"></circle><circle cx="16" cy="16" r="3" fill="#ffffff" opacity=".35"></circle></svg>"##,
            UiIcon::ThemeAlternativeFamiliar => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linejoin="round"><path d="m12 3 5 5-5 5-5-5 5-5Z" fill="#ffffff" opacity=".28"></path><path d="m12 11 5 5-5 5-5-5 5-5Z"></path></svg>"##,
            UiIcon::ThemeClassicAuto => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="8"></circle><path d="M12 4a8 8 0 0 0 0 16Z" fill="#ffffff" stroke="none" opacity=".32"></path><path d="M4 12h16"></path></svg>"##,
            UiIcon::ThemeClassicLight => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="4" fill="#ffffff" opacity=".25"></circle><path d="M12 2v2M12 20v2M4.93 4.93l1.42 1.42M17.66 17.66l1.41 1.41M2 12h2M20 12h2M4.93 19.07l1.42-1.42M17.66 6.34l1.41-1.41"></path></svg>"##,
            UiIcon::ThemeClassicDark => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 15.2A8.5 8.5 0 0 1 8.8 4a8.5 8.5 0 1 0 11.2 11.2Z" fill="#ffffff" opacity=".28"></path></svg>"##,
            UiIcon::ThemePixel => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="#ffffff" shape-rendering="crispEdges"><path d="M7 5h10v2h2v2h2v6h-2v2h-2v2H7v-2H5v-2H3V9h2V7h2V5Zm0 4H5v6h2v2h2v2h6v-2h2v-2h2v-6h-2V9h-2V7H9v2H7Zm2 1h2v4H9V10Zm4 0h2v4h-2v-4Z"></path></svg>"##,
            UiIcon::ThemeGlass => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="13" height="13" rx="3" fill="#ffffff" fill-opacity=".22"/><rect x="8" y="8" width="13" height="13" rx="3" fill="#ffffff" fill-opacity=".14"/><path d="M6.5 8.5 9.5 6.5"/></svg>"##,
            UiIcon::Play => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="5 3 19 12 5 21 5 3"></polygon></svg>"##,
            UiIcon::Pause => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="4" width="4" height="16"></rect><rect x="14" y="4" width="4" height="16"></rect></svg>"##,
            UiIcon::Stop => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16"></rect></svg>"##,
            UiIcon::Book => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 19.5v-15A2.5 2.5 0 0 1 6.5 2H20v20H6.5a2.5 2.5 0 0 1 0-5H20"></path></svg>"##,
            UiIcon::Speaker => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"></polygon><path d="M15.54 8.46a5 5 0 0 1 0 7.07"></path><path d="M19.07 4.93a10 10 0 0 1 0 14.14"></path></svg>"##,
            UiIcon::VolumeOff => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"></polygon><line x1="22" y1="9" x2="16" y2="15"></line><line x1="16" y1="9" x2="22" y2="15"></line></svg>"##,
            UiIcon::Video => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m22 8-6 4 6 4V8Z"></path><rect width="14" height="12" x="2" y="6" rx="2" ry="2"></rect></svg>"##,
            UiIcon::EyeOff => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19m-6.72-1.07a3 3 0 1 1-4.24-4.24"></path><line x1="1" y1="1" x2="23" y2="23"></line></svg>"##,
            UiIcon::Eye => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"></path><circle cx="12" cy="12" r="3"></circle></svg>"##,
            UiIcon::Trash => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="3 6 5 6 21 6"></polyline><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 1 1 2 2v2"></path></svg>"##,
            UiIcon::Edit => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4H4a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7"></path><path d="M18.5 2.5a2.121 2.121 0 0 1 3 3L12 15l-4 1 1-4 9.5-9.5z"></path></svg>"##,
            UiIcon::Pencil => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17 3a2.828 2.828 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5L17 3z"></path></svg>"##,
            UiIcon::Check => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="20 6 9 17 4 12"></polyline></svg>"##,
            UiIcon::Star => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"></polygon></svg>"##,
            UiIcon::Plus => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="5" x2="12" y2="19"></line><line x1="5" y1="12" x2="19" y2="12"></line></svg>"##,
            UiIcon::Minus => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="5" y1="12" x2="19" y2="12"></line></svg>"##,
            UiIcon::Search => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="8"></circle><line x1="21" y1="21" x2="16.65" y2="16.65"></line></svg>"##,
            UiIcon::Bookmark => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3h12v18l-6-4-6 4V3z"></path></svg>"##,
            UiIcon::ChevronLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"></polyline></svg>"##,
            UiIcon::ChevronRight => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"></polyline></svg>"##,
            UiIcon::ChevronDown => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"></polyline></svg>"##,
            UiIcon::ChevronUp => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="18 15 12 9 6 15"></polyline></svg>"##,
            UiIcon::Swap => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="17 1 21 5 17 9"></polyline><path d="M3 11V9a4 4 0 0 1 4-4h14"></path><polyline points="7 23 3 19 7 15"></polyline><path d="M21 13v2a4 4 0 0 1-4 4H3"></path></svg>"##,
            UiIcon::Sparkles => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z"></path><path d="M20 3v4"></path><path d="M22 5h-4"></path><path d="M4 17v2"></path><path d="M5 18H3"></path></svg>"##,
            UiIcon::FileText => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"></path><path d="M14 2v6h6"></path><path d="M8 13h8"></path><path d="M8 17h6"></path></svg>"##,
            UiIcon::FileImage => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"></path><path d="M14 2v6h6"></path><circle cx="10" cy="13" r="2"></circle><path d="m20 17-2.1-2.1a2 2 0 0 0-2.8 0L9 21"></path></svg>"##,
            UiIcon::SentenceEdit => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h12M3 11h9M3 16h6"></path><path d="m14 17 5.6-5.6a1.4 1.4 0 0 1 2 2L16 19l-3 1 1-3Z"></path></svg>"##,
            UiIcon::Cards => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="7" y="3" width="14" height="14" rx="2"></rect><path d="M3 7v12a2 2 0 0 0 2 2h12"></path><path d="M11 9h6"></path><path d="M11 13h4"></path></svg>"##,
            UiIcon::Image => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="18" height="18" rx="2" ry="2"></rect><circle cx="8.5" cy="8.5" r="1.5"></circle><polyline points="21 15 16 10 5 21"></polyline></svg>"##,
            UiIcon::Copy => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="13" height="13" rx="2" ry="2"></rect><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"></path></svg>"##,
            UiIcon::X => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="18" y1="6" x2="6" y2="18"></line><line x1="6" y1="6" x2="18" y2="18"></line></svg>"##,
            UiIcon::MoreHorizontal => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="#ffffff" stroke="none"><circle cx="5" cy="12" r="1.75"/><circle cx="12" cy="12" r="1.75"/><circle cx="19" cy="12" r="1.75"/></svg>"##,
            UiIcon::LayoutEdit => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="2" stroke-dasharray="3 2"></rect><rect x="2" y="2" width="4" height="4" rx="0.5" fill="#ffffff"></rect><rect x="18" y="2" width="4" height="4" rx="0.5" fill="#ffffff"></rect><rect x="2" y="18" width="4" height="4" rx="0.5" fill="#ffffff"></rect><rect x="18" y="18" width="4" height="4" rx="0.5" fill="#ffffff"></rect><line x1="8" y1="12" x2="16" y2="12"></line></svg>"##,
            UiIcon::Move => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="5 9 2 12 5 15"></polyline><polyline points="9 5 12 2 15 5"></polyline><polyline points="15 19 12 22 9 19"></polyline><polyline points="19 9 22 12 19 15"></polyline><line x1="2" y1="12" x2="22" y2="12"></line><line x1="12" y1="2" x2="12" y2="22"></line></svg>"##,
            UiIcon::MergeLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 5v14"></path><path d="M20 12H9"></path><path d="m13 8-4 4 4 4"></path></svg>"##,
            UiIcon::MergeRight => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19 5v14"></path><path d="M4 12h11"></path><path d="m11 8 4 4-4 4"></path></svg>"##,
            UiIcon::Split => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4v16"></path><path d="M8 12H3"></path><path d="m6 9-3 3 3 3"></path><path d="M16 12h5"></path><path d="m18 9 3 3-3 3"></path></svg>"##,
            UiIcon::Undo => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7v6h6"></path><path d="M21 17a9 9 0 0 0-9-9 9 9 0 0 0-6 2.3L3 13"></path></svg>"##,
            UiIcon::Redo => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 7v6h-6"></path><path d="M3 17a9 9 0 0 1 9-9 9 9 0 0 1 6 2.3l3 2.7"></path></svg>"##,
        }
    }
}

/// Map a theme id to its production icon (verbatim from `THEME_ICONS` in `src/web/js/icons.ts`).
pub fn theme_icon(theme: &str) -> UiIcon {
    match theme {
        "alt" | "alternative-familiar" => UiIcon::ThemeAlternativeFamiliar,
        "classic-auto" => UiIcon::ThemeClassicAuto,
        "classic-light" => UiIcon::ThemeClassicLight,
        "classic-dark" => UiIcon::ThemeClassicDark,
        "pixel" => UiIcon::ThemePixel,
        "glass" => UiIcon::ThemeGlass,
        _ => UiIcon::ThemeFamiliar,
    }
}

fn load_icon_texture(ctx: &egui::Context, icon: UiIcon) -> Option<egui::TextureHandle> {
    // Borrow in-place via `data_mut` so we never deep-clone `SvgTextureCache`
    // (its icons/flags/covers HashMaps) on every icon draw call.
    let cached = ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<SvgTextureCache>(svg_cache_id())
            .icons
            .get(&icon)
            .cloned()
    });
    if let Some(entry) = cached {
        return entry;
    }
    let handle = rasterize_svg(icon.svg_bytes(), 64, 64, false).map(|img| {
        ctx.load_texture(
            format!("wh-icon-{icon:?}"),
            img,
            egui::TextureOptions::LINEAR,
        )
    });
    ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<SvgTextureCache>(svg_cache_id());
        cache.icons.insert(icon, handle.clone());
    });
    handle
}

/// Paint a cached 1:1 production SVG icon centered as a square inside `rect`,
/// GPU-tinted to `tint`.
pub fn paint_icon(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    icon: UiIcon,
    tint: egui::Color32,
) {
    let side = rect.width().min(rect.height());
    let sq = egui::Rect::from_center_size(rect.center(), egui::vec2(side, side));
    if let Some(tex) = load_icon_texture(ctx, icon) {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        painter.image(tex.id(), sq, uv, tint);
    }
}

/// Paint a cached 1:1 production SVG icon centered at `center` with square edge `size`.
pub fn paint_icon_at(
    ctx: &egui::Context,
    painter: &egui::Painter,
    center: egui::Pos2,
    size: f32,
    icon: UiIcon,
    tint: egui::Color32,
) {
    let rect = egui::Rect::from_center_size(center, egui::vec2(size, size));
    paint_icon(ctx, painter, rect, icon, tint);
}

/// Allocate an inline square slot and paint `icon` into it tinted with `tint`.
pub fn inline_icon(
    ui: &mut egui::Ui,
    size: f32,
    icon: UiIcon,
    tint: egui::Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    paint_icon(ui.ctx(), ui.painter(), rect, icon, tint);
    resp
}

/// Paint one of the 13 embedded production SVG flags into `rect`, rasterized
/// once at HiDPI resolution (`66×45` px) and cached as a GPU texture.
pub fn paint_svg_flag(ctx: &egui::Context, painter: &egui::Painter, rect: egui::Rect, code: &str) {
    let (norm_code, svg_bytes) = flag_svg_bytes(code);
    let cached = ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<SvgTextureCache>(svg_cache_id())
            .flags
            .get(norm_code)
            .cloned()
    });
    let texture = match cached {
        Some(entry) => entry,
        None => {
            // `en.svg` is 2:1, most others are 3:2 or 1:1; cover-crop fills the
            // flag frame cleanly with no empty bars.
            let handle = rasterize_svg(svg_bytes, 66, 45, true).map(|img| {
                ctx.load_texture(
                    format!("wh-flag-{norm_code}"),
                    img,
                    egui::TextureOptions::LINEAR,
                )
            });
            ctx.data_mut(|d| {
                let cache = d.get_temp_mut_or_default::<SvgTextureCache>(svg_cache_id());
                cache.flags.insert(norm_code.to_string(), handle.clone());
            });
            handle
        }
    };

    if let Some(tex) = texture {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        painter.image(tex.id(), rect, uv, egui::Color32::WHITE);
    } else {
        paint_flag_fallback(painter, rect, norm_code);
    }
    painter.rect_stroke(
        rect,
        egui::CornerRadius::same(2),
        egui::Stroke::new(0.5, egui::Color32::from_white_alpha(45)),
        egui::StrokeKind::Inside,
    );
}

/// Paint an embedded starter-book SVG cover into `rect` (`240×360` px cached).
/// Returns `true` if a texture was painted.
pub fn paint_svg_cover_lazy(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    cache_key: &str,
    load_bytes: impl FnOnce() -> Option<Arc<[u8]>>,
) -> bool {
    let cached = ctx.data_mut(|d| {
        let cache = d.get_temp_mut_or_default::<SvgTextureCache>(svg_cache_id());
        cache.tick = cache.tick.wrapping_add(1);
        let tick = cache.tick;
        cache.covers.get_mut(cache_key).map(|entry| {
            entry.0 = tick;
            entry.1.clone()
        })
    });
    let texture = match cached {
        Some(entry) => entry,
        None => {
            let handle = load_bytes()
                .and_then(|bytes| rasterize_svg(&bytes, 240, 360, true))
                .map(|img| {
                    ctx.load_texture(
                        format!("wh-cover-{cache_key}"),
                        img,
                        egui::TextureOptions::LINEAR,
                    )
                });
            ctx.data_mut(|d| {
                let cache = d.get_temp_mut_or_default::<SvgTextureCache>(svg_cache_id());
                if cache.covers.len() >= MAX_COVER_TEXTURES {
                    if let Some(evict) = cache
                        .covers
                        .iter()
                        .min_by_key(|(_, (t, _))| *t)
                        .map(|(k, _)| k.clone())
                    {
                        cache.covers.remove(&evict);
                    }
                }
                cache.tick = cache.tick.wrapping_add(1);
                let tick = cache.tick;
                cache
                    .covers
                    .insert(cache_key.to_string(), (tick, handle.clone()));
            });
            handle
        }
    };

    if let Some(tex) = texture {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let clipped = painter.with_clip_rect(rect);
        clipped.image(tex.id(), rect, uv, egui::Color32::WHITE);
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(4),
            egui::Stroke::new(0.5, egui::Color32::from_white_alpha(30)),
            egui::StrokeKind::Inside,
        );
        true
    } else {
        false
    }
}

#[allow(dead_code)]
pub fn paint_svg_cover(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    cache_key: &str,
    svg_bytes: &[u8],
) -> bool {
    paint_svg_cover_lazy(ctx, painter, rect, cache_key, || Some(Arc::from(svg_bytes)))
}

/// Clipped, corrected geometric fallback if SVG rasterization ever fails.
fn paint_flag_fallback(painter: &egui::Painter, rect: egui::Rect, code: &str) {
    let c = |hex: u32| {
        egui::Color32::from_rgb(
            ((hex >> 16) & 0xff) as u8,
            ((hex >> 8) & 0xff) as u8,
            (hex & 0xff) as u8,
        )
    };
    let clipped = painter.with_clip_rect(rect);
    let fill = |r: egui::Rect, col: egui::Color32| {
        clipped.rect_filled(r, egui::CornerRadius::ZERO, col);
    };
    let w = rect.width();
    let h = rect.height();
    let sub = |x1: f32, y1: f32, x2: f32, y2: f32| {
        egui::Rect::from_min_max(
            rect.min + egui::vec2(w * x1, h * y1),
            rect.min + egui::vec2(w * x2, h * y2),
        )
    };
    match code {
        "de" => {
            fill(sub(0.0, 0.0, 1.0, 0.34), c(0x000000));
            fill(sub(0.0, 0.34, 1.0, 0.67), c(0xdd0000));
            fill(sub(0.0, 0.67, 1.0, 1.0), c(0xffce00));
        }
        "pl" => {
            fill(sub(0.0, 0.0, 1.0, 0.5), c(0xffffff));
            fill(sub(0.0, 0.5, 1.0, 1.0), c(0xdc143c));
        }
        "fr" => {
            fill(sub(0.0, 0.0, 0.34, 1.0), c(0x0055a5));
            fill(sub(0.34, 0.0, 0.67, 1.0), c(0xffffff));
            fill(sub(0.67, 0.0, 1.0, 1.0), c(0xef4135));
        }
        "it" => {
            fill(sub(0.0, 0.0, 0.34, 1.0), c(0x009246));
            fill(sub(0.34, 0.0, 0.67, 1.0), c(0xffffff));
            fill(sub(0.67, 0.0, 1.0, 1.0), c(0xce2b37));
        }
        "es" => {
            fill(sub(0.0, 0.0, 1.0, 0.25), c(0xaa151b));
            fill(sub(0.0, 0.25, 1.0, 0.75), c(0xf1bf00));
            fill(sub(0.0, 0.75, 1.0, 1.0), c(0xaa151b));
        }
        "en" => {
            fill(rect, c(0x012169));
            let white_diag = egui::Stroke::new(h * 0.22, c(0xffffff));
            clipped.line_segment([rect.left_top(), rect.right_bottom()], white_diag);
            clipped.line_segment([rect.right_top(), rect.left_bottom()], white_diag);
            let red_diag = egui::Stroke::new(h * 0.11, c(0xc8102e));
            clipped.line_segment([rect.left_top(), rect.right_bottom()], red_diag);
            clipped.line_segment([rect.right_top(), rect.left_bottom()], red_diag);
            fill(sub(0.40, 0.0, 0.60, 1.0), c(0xffffff));
            fill(sub(0.0, 0.34, 1.0, 0.66), c(0xffffff));
            fill(sub(0.44, 0.0, 0.56, 1.0), c(0xc8102e));
            fill(sub(0.0, 0.42, 1.0, 0.58), c(0xc8102e));
        }
        "ja" => {
            fill(rect, c(0xffffff));
            clipped.circle_filled(rect.center(), h * 0.3, c(0xbc002d));
        }
        "zh" => {
            fill(rect, c(0xde2910));
            clipped.circle_filled(
                rect.min + egui::vec2(w * 0.22, h * 0.28),
                h * 0.11,
                c(0xffde00),
            );
        }
        "uk" => {
            fill(sub(0.0, 0.0, 1.0, 0.5), c(0x005bbb));
            fill(sub(0.0, 0.5, 1.0, 1.0), c(0xffd500));
        }
        "ru" => {
            fill(sub(0.0, 0.0, 1.0, 0.34), c(0xffffff));
            fill(sub(0.0, 0.34, 1.0, 0.67), c(0x0039a6));
            fill(sub(0.0, 0.67, 1.0, 1.0), c(0xd52b1e));
        }
        _ => fill(rect, c(0x607d8b)),
    }
}
