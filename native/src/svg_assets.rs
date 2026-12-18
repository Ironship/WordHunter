//! Embedded production SVG flags and starter book cover rasterization via `resvg`.

use eframe::egui;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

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
        fontdb: shared_fontdb(),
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

fn flag_cache() -> &'static Mutex<HashMap<String, Option<egui::TextureHandle>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<egui::TextureHandle>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cover_cache() -> &'static Mutex<HashMap<String, Option<egui::TextureHandle>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<egui::TextureHandle>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Paint one of the 13 embedded production SVG flags into `rect`, rasterized
/// once at HiDPI resolution (`66×45` px) and cached as a GPU texture.
pub fn paint_svg_flag(ctx: &egui::Context, painter: &egui::Painter, rect: egui::Rect, code: &str) {
    let (norm_code, svg_bytes) = flag_svg_bytes(code);
    let texture = {
        let mut cache = flag_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.get(norm_code) {
            entry.clone()
        } else {
            // `en.svg` is 2:1, most others are 3:2 or 1:1; cover-crop fills the
            // flag frame cleanly with no empty bars.
            let handle = rasterize_svg(svg_bytes, 66, 45, true).map(|img| {
                ctx.load_texture(
                    format!("wh-flag-{norm_code}"),
                    img,
                    egui::TextureOptions::LINEAR,
                )
            });
            cache.insert(norm_code.to_string(), handle.clone());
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
#[allow(dead_code)] // Used by Phase 2 starter book cards
pub fn paint_svg_cover(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    cache_key: &str,
    svg_bytes: &[u8],
) -> bool {
    let texture = {
        let mut cache = cover_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.get(cache_key) {
            entry.clone()
        } else {
            let handle = rasterize_svg(svg_bytes, 240, 360, true).map(|img| {
                ctx.load_texture(
                    format!("wh-cover-{cache_key}"),
                    img,
                    egui::TextureOptions::LINEAR,
                )
            });
            cache.insert(cache_key.to_string(), handle.clone());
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
