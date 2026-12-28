//! Application shell: sidebar navigation, page header, theming, i18n.
//!
//! The visual design mirrors the production web UI (see
//! `docs/screenshots/pc-*.png` and `src/web/theme.css`): left sidebar with
//! Alt+letter shortcut chips, eyebrow + page-title header, dark navy panels
//! (`--bg #081923`, `--panel #0d2635`, sidebar `#00395d`, accent `#65c8f5`
//! in the familiar dark theme).

use crate::model::AppData;
use crate::store::Store;
use crate::views::{flashcards::FlashcardState, reader::ReaderState};
use eframe::egui;
use std::collections::HashMap;
use std::sync::mpsc::Receiver;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Library,
    Reader,
    Translator,
    Discover,
    Vocabulary,
    Flashcards,
    Graphs,
    Export,
    Settings,
    Help,
}

impl View {
    pub fn all() -> [View; 10] {
        [
            View::Library,
            View::Reader,
            View::Translator,
            View::Discover,
            View::Vocabulary,
            View::Flashcards,
            View::Graphs,
            View::Export,
            View::Settings,
            View::Help,
        ]
    }

    pub fn i18n_key(self) -> &'static str {
        match self {
            View::Library => "nav.library",
            View::Reader => "nav.reader",
            View::Translator => "nav.translator",
            View::Discover => "nav.discover",
            View::Vocabulary => "nav.vocabulary",
            View::Flashcards => "nav.flashcards",
            View::Graphs => "nav.graphs",
            View::Export => "nav.export",
            View::Settings => "nav.settings",
            View::Help => "nav.help",
        }
    }

    /// Small-caps section label above the page title (production eyebrow).
    pub fn eyebrow_key(self) -> &'static str {
        match self {
            View::Library => "topbar.sectionLibrary",
            View::Reader => "topbar.sectionReader",
            View::Translator => "topbar.sectionTranslator",
            View::Discover => "topbar.sectionDiscover",
            View::Vocabulary => "topbar.sectionVocabulary",
            View::Flashcards => "topbar.sectionFlashcards",
            View::Graphs => "topbar.sectionGraphs",
            View::Export => "topbar.sectionExport",
            View::Settings => "topbar.sectionSettings",
            View::Help => "topbar.sectionHelp",
        }
    }

    /// Parse a view name for `WORDHUNTER_NATIVE_INITIAL_VIEW` (CI
    /// screenshot smoke / scripting); unknown names yield `None`.
    pub fn from_name(name: &str) -> Option<View> {
        match name.trim().to_ascii_lowercase().as_str() {
            "library" => Some(View::Library),
            "reader" => Some(View::Reader),
            "translator" => Some(View::Translator),
            "discover" => Some(View::Discover),
            "vocabulary" | "vocab" => Some(View::Vocabulary),
            "flashcards" => Some(View::Flashcards),
            "graphs" => Some(View::Graphs),
            "export" => Some(View::Export),
            "settings" => Some(View::Settings),
            "help" => Some(View::Help),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            View::Library => "library",
            View::Reader => "reader",
            View::Translator => "translator",
            View::Discover => "discover",
            View::Vocabulary => "vocabulary",
            View::Flashcards => "flashcards",
            View::Graphs => "graphs",
            View::Export => "export",
            View::Settings => "settings",
            View::Help => "help",
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            View::Library => "Alt+B",
            View::Reader => "Alt+R",
            View::Translator => "Alt+T",
            View::Discover => "Alt+D",
            View::Vocabulary => "Alt+V",
            View::Flashcards => "Alt+F",
            View::Graphs => "Alt+G",
            View::Export => "Alt+Y",
            View::Settings => "Alt+S",
            View::Help => "Alt+?",
        }
    }

    pub fn icon(self) -> crate::svg_assets::UiIcon {
        use crate::svg_assets::UiIcon;
        match self {
            View::Library => UiIcon::NavLibrary,
            View::Reader => UiIcon::NavReader,
            View::Translator => UiIcon::NavTranslator,
            View::Discover => UiIcon::NavDiscover,
            View::Vocabulary => UiIcon::NavVocabulary,
            View::Flashcards => UiIcon::NavFlashcards,
            View::Graphs => UiIcon::NavGraphs,
            View::Export => UiIcon::NavExport,
            View::Settings => UiIcon::NavSettings,
            View::Help => UiIcon::NavHelp,
        }
    }
}

/// Design tokens ported from `src/web/theme.css` (familiar/alt/classic dark
/// and light on desktop, pixel from `pixel-theme.css`).
#[derive(Debug, Clone, Copy)]
pub struct ThemeTokens {
    pub bg: egui::Color32,
    pub panel: egui::Color32,
    pub panel_strong: egui::Color32,
    pub ink: egui::Color32,
    pub muted: egui::Color32,
    pub line: egui::Color32,
    /// Primary action color (production `--control-accent`).
    pub accent: egui::Color32,
    /// Text color on top of `accent` fills.
    pub accent_ink: egui::Color32,
    pub sidebar_bg: egui::Color32,
    pub sidebar_active: egui::Color32,
    pub sidebar_ink: egui::Color32,
    pub green: egui::Color32,
    pub green_soft: egui::Color32,
    pub amber: egui::Color32,
    pub amber_soft: egui::Color32,
    pub red: egui::Color32,
    pub red_soft: egui::Color32,
    pub blue: egui::Color32,
    pub blue_soft: egui::Color32,
    pub purple: egui::Color32,
    pub toast_bg: egui::Color32,
    pub toast_ink: egui::Color32,
    pub dark: bool,
    pub glass: bool,
    /// Theme name (for heading_font selection in helpers without app scope).
    pub name: &'static str,
}

fn c(hex: u32) -> egui::Color32 {
    egui::Color32::from_rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

/// Runtime `#rrggbb` parse (production color prefs); invalid input
/// falls back, mirroring production's per-slot fallback semantics.
pub(crate) fn parse_hex_color(s: &str, fallback: egui::Color32) -> egui::Color32 {
    let hex = s.trim().strip_prefix('#').unwrap_or("");
    if hex.len() == 6 && hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        if let Ok(value) = u32::from_str_radix(hex, 16) {
            return c(value);
        }
    }
    fallback
}

/// Format a color as `#rrggbb` for the settings color pickers.
pub(crate) fn color_to_hex(color: egui::Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b())
}

/// True-bold heading font (egui `RichText::strong()` is color-only and
/// font selection is family-order based, so headings must name the bold
/// face family registered by `set_app_fonts` in lib.rs).
pub fn heading_font(size: f32, theme: &str) -> egui::FontId {
    if theme == "pixel" {
        egui::FontId::new(size, egui::FontFamily::Name("pixelify-bold".into()))
    } else {
        egui::FontId::new(size, egui::FontFamily::Name("inter-bold".into()))
    }
}

/// True semi-bold font (weight 600) for labels, buttons, tabs, and counters
/// where CSS uses `font-weight: 500/600` (egui's `.strong()` is color-only).
pub fn semibold_font(size: f32, theme: &str) -> egui::FontId {
    if theme == "pixel" {
        egui::FontId::new(size, egui::FontFamily::Name("pixelify-bold".into()))
    } else {
        egui::FontId::new(size, egui::FontFamily::Name("inter-semibold".into()))
    }
}

/// Linear RGB blend mirroring CSS `color-mix(in srgb, tint (alpha*100%), base)`.
/// Preserves `base`'s alpha so translucent glass surfaces stay translucent.
pub(crate) fn blend_color(
    base: egui::Color32,
    tint: egui::Color32,
    alpha: f32,
) -> egui::Color32 {
    let a = alpha.clamp(0.0, 1.0);
    let [br, bg, bb, ba] = base.to_srgba_unmultiplied();
    let [tr, tg, tb, _] = tint.to_srgba_unmultiplied();
    let mix = |b: u8, t: u8| ((b as f32) * (1.0 - a) + (t as f32) * a).round().clamp(0.0, 255.0) as u8;
    egui::Color32::from_rgba_unmultiplied(mix(br, tr), mix(bg, tg), mix(bb, tb), ba)
}

/// Raises the alpha floor of a glass surface without touching opaque themes.
pub(crate) fn glass_elevated_fill(tokens: &ThemeTokens, min_alpha: u8) -> egui::Color32 {
    if !tokens.glass {
        return tokens.panel;
    }
    let [r, g, b, a] = tokens.panel.to_srgba_unmultiplied();
    egui::Color32::from_rgba_unmultiplied(r, g, b, a.max(min_alpha))
}

/// Smooth card border stroke: `1.25px` in KDE Glass so `epaint` keeps `inner_rad > 0`
/// along both straight edges and rounded corners at 100% DPI (1.0× scale).
pub(crate) fn glass_card_stroke(tokens: &ThemeTokens) -> egui::Stroke {
    egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, tokens.line)
}

/// Frosted translucent fill for buttons, pills, and toolbar icon circles in KDE Glass.
/// Leaves non-Glass themes unchanged.
pub(crate) fn glass_control_fill(
    tokens: &ThemeTokens,
    hovered: bool,
    active: bool,
) -> egui::Color32 {
    if !tokens.glass {
        if active {
            return tokens.accent;
        }
        if hovered {
            return tokens.accent.gamma_multiply(0.30);
        }
        return tokens.panel_strong;
    }
    let [ar, ag, ab, _] = tokens.accent.to_srgba_unmultiplied();
    if active {
        egui::Color32::from_rgba_unmultiplied(ar, ag, ab, 92)
    } else if hovered {
        egui::Color32::from_rgba_unmultiplied(ar, ag, ab, 58)
    } else {
        match GLASS_BACKDROP_ID.load(std::sync::atomic::Ordering::Relaxed) {
            1 => egui::Color32::from_rgba_unmultiplied(170, 228, 255, 30),
            2 => egui::Color32::from_rgba_unmultiplied(210, 192, 255, 30),
            _ => egui::Color32::from_rgba_unmultiplied(182, 224, 255, 28),
        }
    }
}

/// Frosted rim stroke for buttons, pills, and interactive controls in KDE Glass.
pub(crate) fn glass_control_stroke(
    tokens: &ThemeTokens,
    hovered: bool,
    active: bool,
) -> egui::Stroke {
    if !tokens.glass {
        return egui::Stroke::new(
            1.0,
            if active || hovered {
                tokens.accent
            } else {
                tokens.line
            },
        );
    }
    let [ar, ag, ab, _] = tokens.accent.to_srgba_unmultiplied();
    let color = if active {
        egui::Color32::from_rgba_unmultiplied(ar, ag, ab, 215)
    } else if hovered {
        egui::Color32::from_rgba_unmultiplied(ar, ag, ab, 170)
    } else {
        egui::Color32::from_rgba_unmultiplied(190, 230, 255, 50)
    };
    egui::Stroke::new(1.25, color)
}

/// Recessed translucent dark well for text inputs in KDE Glass.
pub(crate) fn glass_input_fill(tokens: &ThemeTokens) -> egui::Color32 {
    if tokens.glass {
        egui::Color32::from_rgba_unmultiplied(5, 13, 25, 122)
    } else {
        tokens.bg
    }
}

/// Nested translucent frosted surface (e.g., context quote card inside the Word Panel).
pub(crate) fn glass_subpanel_fill(tokens: &ThemeTokens) -> egui::Color32 {
    if tokens.glass {
        egui::Color32::from_rgba_unmultiplied(178, 222, 252, 20)
    } else {
        tokens.panel_strong
    }
}

/// Subtle translucent keycap fill in KDE Glass.
pub(crate) fn glass_keycap_fill(tokens: &ThemeTokens) -> egui::Color32 {
    if tokens.glass {
        egui::Color32::from_rgba_unmultiplied(205, 234, 255, 24)
    } else {
        tokens.panel_strong
    }
}

/// Paints an attached edge toggle tab (`<` / `>`) with rounded outer corners and
/// a stroke along ONLY the 3 exposed sides (never along the attached edge), so
/// translucent Glass edge tabs never show a double-painted vertical seam.
pub(crate) fn paint_edge_tab(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    open_right: bool,
    fill: egui::Color32,
    stroke: egui::Stroke,
) {
    let r = radius
        .min(rect.width() * 0.9)
        .min(rect.height() * 0.45)
        .max(0.0);
    let r_u8 = r.round().clamp(0.0, 255.0) as u8;
    let cr = if open_right {
        egui::CornerRadius {
            nw: r_u8,
            sw: r_u8,
            ne: 0,
            se: 0,
        }
    } else {
        egui::CornerRadius {
            nw: 0,
            sw: 0,
            ne: r_u8,
            se: r_u8,
        }
    };
    painter.rect_filled(rect, cr, fill);
    if stroke.width <= 0.0 || stroke.color == egui::Color32::TRANSPARENT {
        return;
    }
    let inset = stroke.width * 0.5;
    let top = rect.top() + inset;
    let bot = rect.bottom() - inset;
    let left = rect.left() + inset;
    let right = rect.right() - inset;
    let arc_r = (r - inset).max(0.0);
    let segs = 6usize;
    let mut pts = Vec::with_capacity(2 + (segs + 1) * 2);
    if open_right {
        // Attached on the right: stroke top -> top-left arc -> left -> bottom-left arc -> bottom.
        pts.push(egui::pos2(rect.right(), top));
        let cx_l = left + arc_r;
        let cy_t = top + arc_r;
        for i in 0..=segs {
            let ang = -std::f32::consts::FRAC_PI_2
                - (i as f32 / segs as f32) * std::f32::consts::FRAC_PI_2;
            pts.push(egui::pos2(cx_l + ang.cos() * arc_r, cy_t + ang.sin() * arc_r));
        }
        let cy_b = bot - arc_r;
        for i in 0..=segs {
            let ang = -std::f32::consts::PI
                - (i as f32 / segs as f32) * std::f32::consts::FRAC_PI_2;
            pts.push(egui::pos2(cx_l + ang.cos() * arc_r, cy_b + ang.sin() * arc_r));
        }
        pts.push(egui::pos2(rect.right(), bot));
    } else {
        // Attached on the left: stroke top -> top-right arc -> right -> bottom-right arc -> bottom.
        pts.push(egui::pos2(rect.left(), top));
        let cx_r = right - arc_r;
        let cy_t = top + arc_r;
        for i in 0..=segs {
            let ang = -std::f32::consts::FRAC_PI_2
                + (i as f32 / segs as f32) * std::f32::consts::FRAC_PI_2;
            pts.push(egui::pos2(cx_r + ang.cos() * arc_r, cy_t + ang.sin() * arc_r));
        }
        let cy_b = bot - arc_r;
        for i in 0..=segs {
            let ang = (i as f32 / segs as f32) * std::f32::consts::FRAC_PI_2;
            pts.push(egui::pos2(cx_r + ang.cos() * arc_r, cy_b + ang.sin() * arc_r));
        }
        pts.push(egui::pos2(rect.left(), bot));
    }
    painter.add(egui::Shape::line(pts, stroke));
}

/// Paints an attached top-edge toggle tab (`^` / `v`) with a flat top edge,
/// rounded bottom corners, and a stroke along ONLY the 3 exposed sides so
/// translucent Glass edge tabs never show a double-painted horizontal seam.
pub(crate) fn paint_top_edge_tab(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: f32,
    fill: egui::Color32,
    stroke: egui::Stroke,
) {
    let r = radius
        .min(rect.height() * 0.9)
        .min(rect.width() * 0.45)
        .max(0.0);
    let r_u8 = r.round().clamp(0.0, 255.0) as u8;
    let cr = egui::CornerRadius {
        nw: 0,
        ne: 0,
        sw: r_u8,
        se: r_u8,
    };
    painter.rect_filled(rect, cr, fill);
    if stroke.width <= 0.0 || stroke.color == egui::Color32::TRANSPARENT {
        return;
    }
    let inset = stroke.width * 0.5;
    let left = rect.left() + inset;
    let right = rect.right() - inset;
    let bot = rect.bottom() - inset;
    let arc_r = (r - inset).max(0.0);
    let segs = 6usize;
    let mut pts = Vec::with_capacity(2 + (segs + 1) * 2);
    // Attached on the top: stroke left -> bottom-left arc -> bottom -> bottom-right arc -> right.
    pts.push(egui::pos2(left, rect.top()));
    let cx_l = left + arc_r;
    let cy_b = bot - arc_r;
    for i in 0..=segs {
        let ang = std::f32::consts::PI
            - (i as f32 / segs as f32) * std::f32::consts::FRAC_PI_2;
        pts.push(egui::pos2(cx_l + ang.cos() * arc_r, cy_b + ang.sin() * arc_r));
    }
    let cx_r = right - arc_r;
    for i in 0..=segs {
        let ang = std::f32::consts::FRAC_PI_2
            - (i as f32 / segs as f32) * std::f32::consts::FRAC_PI_2;
        pts.push(egui::pos2(cx_r + ang.cos() * arc_r, cy_b + ang.sin() * arc_r));
    }
    pts.push(egui::pos2(right, rect.top()));
    painter.add(egui::Shape::line(pts, stroke));
}

#[allow(clippy::too_many_arguments)]
fn paint_circle_icon_btn(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    icon: crate::svg_assets::UiIcon,
    icon_size: f32,
    btn_size: f32,
    on_dark_sidebar: bool,
    hover: &str,
) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(btn_size, btn_size), egui::Sense::click());
    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hover);
    let ht = crate::anim::hover_t(ui.ctx(), ui.scope_id().with(id_salt), resp.hovered());
    let radius = egui::CornerRadius::same((btn_size * 0.5).round().clamp(0.0, 255.0) as u8);
    let (fill, stroke, icon_color) = if tokens.glass {
        let [ar, ag, ab, _] = tokens.accent.to_srgba_unmultiplied();
        let fill = crate::anim::lerp_color(
            egui::Color32::from_rgba_unmultiplied(18, 38, 62, 118),
            egui::Color32::from_rgba_unmultiplied(ar, ag, ab, 72),
            ht,
        );
        let idle = glass_control_stroke(tokens, false, false).color;
        let hov = glass_control_stroke(tokens, true, false).color;
        (
            fill,
            egui::Stroke::new(1.25, crate::anim::lerp_color(idle, hov, ht)),
            tokens.ink,
        )
    } else if on_dark_sidebar {
        let fill = crate::anim::lerp_color(
            egui::Color32::from_white_alpha(22),
            tokens.sidebar_active,
            ht,
        );
        let stroke = egui::Stroke::new(
            1.0,
            crate::anim::lerp_color(egui::Color32::from_white_alpha(44), tokens.accent, ht),
        );
        (fill, stroke, tokens.sidebar_ink)
    } else {
        let fill = crate::anim::lerp_color(
            tokens.panel_strong,
            tokens.sidebar_active,
            ht * 0.45,
        );
        let stroke = egui::Stroke::new(
            1.0,
            crate::anim::lerp_color(tokens.line, tokens.accent, ht),
        );
        (fill, stroke, tokens.ink)
    };
    ui.painter().rect_filled(rect, radius, fill);
    ui.painter()
        .rect_stroke(rect, radius, stroke, egui::StrokeKind::Inside);
    crate::svg_assets::paint_icon_at(
        ui.ctx(),
        ui.painter(),
        rect.center(),
        icon_size,
        icon,
        icon_color,
    );
    resp.clicked()
}

/// Shared card frame: keeps opaque themes unchanged and gives KDE Glass cards
/// rounded corners, smooth anti-aliased 1.25px rims, and frosted translucent fills
/// (no outer drop shadow so ScrollAreas / tight column clips never slice shadows).
pub(crate) fn card_frame(tokens: &ThemeTokens, radius: u8, margin: egui::Margin) -> egui::Frame {
    if tokens.glass {
        egui::Frame::new()
            .fill(tokens.panel)
            .stroke(glass_card_stroke(tokens))
            .corner_radius(egui::CornerRadius::same(radius.max(10)))
            .inner_margin(margin)
    } else {
        egui::Frame::new()
            .fill(tokens.panel)
            .stroke(egui::Stroke::new(1.0, tokens.line))
            .corner_radius(egui::CornerRadius::same(radius))
            .inner_margin(margin)
    }
}

/// No-op for KDE Glass: real OS Acrylic + smooth 1.25px AA rims provide crisp
/// frosted depth without any unrounded mesh leak or hard horizontal cutoff band.
pub(crate) fn paint_glass_sheen(
    _painter: &egui::Painter,
    _rect: egui::Rect,
    _radius: u8,
    _tokens: &ThemeTokens,
) {
}

static OS_GLASS_BLUR_SUPPORTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn set_os_glass_blur_supported(supported: bool) {
    OS_GLASS_BLUR_SUPPORTED.store(supported, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn os_glass_blur_supported() -> bool {
    OS_GLASS_BLUR_SUPPORTED.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone, Default)]
struct CachedGlassBackdrop {
    key: (u8, bool, u8, i32),
    texture: Option<egui::TextureHandle>,
}

fn bake_kde_glass_backdrop_image(
    backdrop_id: u8,
    opaque_mode: bool,
    veil_pct: u8,
    aspect: f32,
) -> egui::ColorImage {
    let (tex_w, tex_h) = if aspect >= 1.0 {
        (160usize, ((160.0 / aspect).round() as usize).clamp(64, 160))
    } else {
        (((160.0 * aspect).round() as usize).clamp(64, 160), 160usize)
    };
    let (base_a, orb_scale, wash_hi, wash_mid): (f32, f32, f32, f32) = if opaque_mode {
        (1.0, 1.0, 16.0 / 255.0, 6.0 / 255.0)
    } else {
        let t = ((veil_pct as f32 / 100.0 - 0.20) / 0.80).clamp(0.0, 1.0);
        let veil = 0.36 + t * 0.54;
        (veil, 0.28 + t * 0.28, 10.0 / 255.0, 4.0 / 255.0)
    };
    let rgb = |hex: u32| -> [f32; 3] {
        [
            ((hex >> 16) & 0xFF) as f32 / 255.0,
            ((hex >> 8) & 0xFF) as f32 / 255.0,
            (hex & 0xFF) as f32 / 255.0,
        ]
    };
    let (c_tl, c_tr, c_br, c_bl, orbs): (
        [f32; 3],
        [f32; 3],
        [f32; 3],
        [f32; 3],
        [(f32, f32, f32, f32, f32, f32, f32); 4],
    ) = match backdrop_id {
        1 => (
            // Ocean
            rgb(0x05111f),
            rgb(0x061b2c),
            rgb(0x041522),
            rgb(0x07122a),
            [
                (0.14, 0.16, 0.56, 0x29 as f32 / 255.0, 0x80 as f32 / 255.0, 0xb9 as f32 / 255.0, 126.0 / 255.0),
                (0.86, 0.18, 0.52, 0x4c as f32 / 255.0, 0xc9 as f32 / 255.0, 0xf0 as f32 / 255.0, 102.0 / 255.0),
                (0.80, 0.86, 0.52, 0x16 as f32 / 255.0, 0xa0 as f32 / 255.0, 0x85 as f32 / 255.0, 86.0 / 255.0),
                (0.20, 0.82, 0.46, 0x1e as f32 / 255.0, 0x3a as f32 / 255.0, 0x8a as f32 / 255.0, 102.0 / 255.0),
            ],
        ),
        2 => (
            // Dusk
            rgb(0x0e081a),
            rgb(0x180a1f),
            rgb(0x0b0d1f),
            rgb(0x110722),
            [
                (0.15, 0.16, 0.56, 0x84 as f32 / 255.0, 0x5e as f32 / 255.0, 0xf7 as f32 / 255.0, 124.0 / 255.0),
                (0.84, 0.18, 0.52, 0xe0 as f32 / 255.0, 0x6c as f32 / 255.0, 0x9f as f32 / 255.0, 100.0 / 255.0),
                (0.78, 0.86, 0.52, 0x3d as f32 / 255.0, 0xae as f32 / 255.0, 0xe9 as f32 / 255.0, 92.0 / 255.0),
                (0.22, 0.82, 0.46, 0x5f as f32 / 255.0, 0x3d as f32 / 255.0, 0xc4 as f32 / 255.0, 98.0 / 255.0),
            ],
        ),
        _ => (
            // Aurora (default KDE Plasma Breeze)
            rgb(0x050e1c),
            rgb(0x061726),
            rgb(0x0b0e21),
            rgb(0x051226),
            [
                (0.14, 0.16, 0.56, 0x3d as f32 / 255.0, 0xae as f32 / 255.0, 0xe9 as f32 / 255.0, 124.0 / 255.0),
                (0.84, 0.18, 0.52, 0x1c as f32 / 255.0, 0xdc as f32 / 255.0, 0x9a as f32 / 255.0, 86.0 / 255.0),
                (0.78, 0.86, 0.54, 0x7c as f32 / 255.0, 0x5c as f32 / 255.0, 0xff as f32 / 255.0, 104.0 / 255.0),
                (0.22, 0.82, 0.44, 0x1d as f32 / 255.0, 0x99 as f32 / 255.0, 0xf3 as f32 / 255.0, 82.0 / 255.0),
            ],
        ),
    };

    let w_f = aspect.max(0.25);
    let h_f = 1.0_f32;
    let diag = (w_f * w_f + h_f * h_f).sqrt();
    let inv_w = 1.0 / (tex_w.saturating_sub(1).max(1) as f32);
    let inv_h = 1.0 / (tex_h.saturating_sub(1).max(1) as f32);
    let mut pixels = vec![0u8; tex_w * tex_h * 4];

    for y in 0..tex_h {
        let v = y as f32 * inv_h;
        for x in 0..tex_w {
            let u = x as f32 * inv_w;
            let b_r = (c_tl[0] * (1.0 - u) + c_tr[0] * u) * (1.0 - v)
                + (c_bl[0] * (1.0 - u) + c_br[0] * u) * v;
            let b_g = (c_tl[1] * (1.0 - u) + c_tr[1] * u) * (1.0 - v)
                + (c_bl[1] * (1.0 - u) + c_br[1] * u) * v;
            let b_b = (c_tl[2] * (1.0 - u) + c_tr[2] * u) * (1.0 - v)
                + (c_bl[2] * (1.0 - u) + c_br[2] * u) * v;

            // Premultiplied RGBA accumulator (matches GPU `GL_ONE, GL_ONE_MINUS_SRC_ALPHA`).
            let mut pr = b_r * base_a;
            let mut pg = b_g * base_a;
            let mut pb = b_b * base_a;
            let mut pa = base_a;

            let px = u * w_f;
            let py = v * h_f;
            for (fx, fy, fr, r, g, b, a) in orbs {
                let dx = px - fx * w_f;
                let dy = py - fy * h_f;
                let rad = fr * diag;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist < rad {
                    let norm = dist / rad;
                    let falloff = if norm <= 0.42 {
                        1.0 - (norm / 0.42) * 0.58
                    } else {
                        0.42 * (1.0 - (norm - 0.42) / 0.58)
                    };
                    let sa = (a * orb_scale * falloff).clamp(0.0, 1.0);
                    let inv = 1.0 - sa;
                    pr = r * sa + pr * inv;
                    pg = g * sa + pg * inv;
                    pb = b * sa + pb * inv;
                    pa = sa + pa * inv;
                }
            }

            // Subtle diagonal frosted light wash.
            let wa = ((wash_hi * (1.0 - u) + wash_mid * u) * (1.0 - v)).clamp(0.0, 1.0);
            if wa > 0.0 {
                let inv = 1.0 - wa;
                pr = (220.0 / 255.0) * wa + pr * inv;
                pg = (244.0 / 255.0) * wa + pg * inv;
                pb = 1.0 * wa + pb * inv;
                pa = wa + pa * inv;
            }

            let idx = (y * tex_w + x) * 4;
            pixels[idx] = (pr.clamp(0.0, 1.0) * 255.0).round() as u8;
            pixels[idx + 1] = (pg.clamp(0.0, 1.0) * 255.0).round() as u8;
            pixels[idx + 2] = (pb.clamp(0.0, 1.0) * 255.0).round() as u8;
            pixels[idx + 3] = (pa.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    egui::ColorImage::from_rgba_premultiplied([tex_w, tex_h], &pixels)
}

/// GPU multi-ring KDE Plasma aurora wallpaper rendered beneath translucent glass panels.
/// Baked once per `(backdrop_id, opaque_mode, veil_pct, aspect_bucket)` into a small
/// bilinear-filtered GPU texture so every frame draws 1 single textured quad (1x fill rate)
/// instead of 6 overlapping full-screen alpha-blended meshes on mobile tile GPUs.
fn paint_kde_glass_backdrop(
    ctx: &egui::Context,
    rect: egui::Rect,
    backdrop_id: u8,
    window_opacity: f32,
) {
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    let opaque_mode =
        cfg!(target_os = "android") || !os_glass_blur_supported() || window_opacity >= 0.995;
    let veil_pct = if opaque_mode {
        100u8
    } else {
        (window_opacity.clamp(0.20, 1.0) * 100.0).round() as u8
    };
    let aspect = (w / h).clamp(0.35, 3.0);
    let aspect_bucket = (aspect * 4.0).round() as i32;
    let key = (backdrop_id, opaque_mode, veil_pct, aspect_bucket);
    let cache_id = egui::Id::unique("wh-kde-glass-backdrop-tex");
    let cached = ctx.data_mut(|d| {
        let entry = d.get_temp_mut_or_default::<CachedGlassBackdrop>(cache_id);
        if entry.key == key {
            entry.texture.clone()
        } else {
            None
        }
    });
    let tex = match cached {
        Some(t) => t,
        None => {
            let img = bake_kde_glass_backdrop_image(backdrop_id, opaque_mode, veil_pct, aspect);
            let handle =
                ctx.load_texture("wh-kde-glass-backdrop", img, egui::TextureOptions::LINEAR);
            ctx.data_mut(|d| {
                let entry = d.get_temp_mut_or_default::<CachedGlassBackdrop>(cache_id);
                entry.key = key;
                entry.texture = Some(handle.clone());
            });
            handle
        }
    };
    let painter = ctx.layer_painter(egui::LayerId::background());
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    painter.image(tex.id(), rect, uv, egui::Color32::WHITE);
}

static SYSTEM_DARK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static GLASS_OPACITY_PCT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(62);
static GLASS_BACKDROP_ID: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn tokens_for(theme: &str) -> ThemeTokens {
    let sys_dark = SYSTEM_DARK.load(std::sync::atomic::Ordering::Relaxed);
    tokens_for_with_system(theme, sys_dark)
}

pub fn tokens_for_with_system(theme: &str, system_dark: bool) -> ThemeTokens {
    let resolved = if theme == "classic-auto" {
        if system_dark {
            "classic-dark"
        } else {
            "classic-light"
        }
    } else {
        theme
    };
    let mut tokens = match resolved {
        "alt" => ThemeTokens {
            bg: c(0x160b13),
            panel: c(0x21101c),
            panel_strong: c(0x2d1727),
            ink: c(0xfff4fb),
            muted: c(0xc9afc0),
            line: c(0x523349),
            accent: c(0xff9b77),
            accent_ink: c(0x2c001e),
            sidebar_bg: c(0x2c001e),
            sidebar_active: c(0x5e2750),
            sidebar_ink: c(0xffffff),
            green: c(0x7edb91),
            green_soft: c(0x173821),
            amber: c(0xffb38f),
            amber_soft: c(0x48251a),
            red: c(0xff9494),
            red_soft: c(0x471e25),
            blue: c(0xe7a7da),
            blue_soft: c(0x42213a),
            purple: c(0xe7a7df),
            toast_bg: c(0x2c001e),
            toast_ink: c(0xffffff),
            dark: true,
            glass: false,
            name: "",
        },
        "classic-light" | "classic-auto" => ThemeTokens {
            bg: c(0xf7f9f6),
            panel: c(0xffffff),
            panel_strong: c(0xf0f3ef),
            ink: c(0x1a201d),
            muted: c(0x626b65),
            line: c(0xe2e8e4),
            accent: c(0x4fb38e),
            accent_ink: c(0xffffff),
            sidebar_bg: c(0x17201c),
            sidebar_active: c(0x26352f),
            sidebar_ink: c(0xf7faf5),
            green: c(0x23694d),
            green_soft: c(0xe5ebe8),
            amber: c(0x8a5700),
            amber_soft: c(0xf5f0e5),
            red: c(0xa4262c),
            red_soft: c(0xf4edec),
            blue: c(0x2d6b9e),
            blue_soft: c(0xe8ebef),
            purple: c(0x6f59a8),
            toast_bg: c(0x17201c),
            toast_ink: c(0xffffff),
            dark: false,
            glass: false,
            name: "",
        },
        "classic-dark" => ThemeTokens {
            bg: c(0x0d1114),
            panel: c(0x151a1e),
            panel_strong: c(0x1e252a),
            ink: c(0xeaeff2),
            muted: c(0x8b98a0),
            line: c(0x29343d),
            accent: c(0x4fb38e),
            accent_ink: c(0x082018),
            sidebar_bg: c(0x17201c),
            sidebar_active: c(0x26352f),
            sidebar_ink: c(0xf7faf5),
            green: c(0x4fb38e),
            green_soft: c(0x1b2c25),
            amber: c(0xe6b361),
            amber_soft: c(0x322b1e),
            red: c(0xe37e76),
            red_soft: c(0x302321),
            blue: c(0x6faae0),
            blue_soft: c(0x1b2936),
            purple: c(0xa99bdb),
            toast_bg: c(0x17201c),
            toast_ink: c(0xffffff),
            dark: true,
            glass: false,
            name: "",
        },
        "pixel" => ThemeTokens {
            bg: c(0x071622),
            panel: c(0x0d2233),
            panel_strong: c(0x14304a),
            ink: c(0xfbf3dc),
            muted: c(0xa9c2d4),
            line: c(0x2d5675),
            accent: c(0x4dd0e1),
            accent_ink: c(0x071622),
            sidebar_bg: c(0x050f19),
            sidebar_active: c(0x0f2a40),
            sidebar_ink: c(0xfbf3dc),
            green: c(0x7ee2a0),
            green_soft: c(0x113b31),
            amber: c(0xffd23f),
            amber_soft: c(0x3d2d12),
            red: c(0xff8d8d),
            red_soft: c(0x43202b),
            blue: c(0x6ad7ff),
            blue_soft: c(0x10334f),
            purple: c(0xc6a8ff),
            toast_bg: c(0x081a2a),
            toast_ink: c(0xfbf3dc),
            dark: true,
            glass: false,
            name: "",
        },
        "glass" => {
            let pct = GLASS_OPACITY_PCT
                .load(std::sync::atomic::Ordering::Relaxed)
                .clamp(25, 90);
            let op = pct as f32 / 100.0;
            let bd = GLASS_BACKDROP_ID.load(std::sync::atomic::Ordering::Relaxed);
            let panel_a = (op * 245.0).round().clamp(62.0, 222.0) as u8;
            let sidebar_a = ((op - 0.08).max(0.28) * 245.0).round().clamp(68.0, 210.0) as u8;
            let (bg_rgb, p_rgb, ps_rgba, sb_rgb, accent, sb_active, line_rgb) = match bd {
                1 => (
                    (5, 17, 31),
                    (10, 26, 44),
                    (168, 226, 255, 30),
                    (6, 18, 34),
                    c(0x4cc9f0),
                    egui::Color32::from_rgba_unmultiplied(76, 201, 240, 68),
                    (180, 232, 255),
                ),
                2 => (
                    (14, 8, 26),
                    (24, 17, 42),
                    (206, 188, 255, 30),
                    (16, 11, 30),
                    c(0x7cc4fa),
                    egui::Color32::from_rgba_unmultiplied(132, 94, 247, 74),
                    (216, 198, 255),
                ),
                _ => (
                    (5, 14, 28),
                    (13, 24, 41),
                    (176, 220, 252, 28),
                    (8, 16, 30),
                    c(0x3daee9),
                    egui::Color32::from_rgba_unmultiplied(61, 174, 233, 66),
                    (182, 226, 255),
                ),
            };
            ThemeTokens {
                bg: egui::Color32::from_rgb(bg_rgb.0, bg_rgb.1, bg_rgb.2),
                panel: egui::Color32::from_rgba_unmultiplied(p_rgb.0, p_rgb.1, p_rgb.2, panel_a),
                panel_strong: egui::Color32::from_rgba_unmultiplied(
                    ps_rgba.0, ps_rgba.1, ps_rgba.2, ps_rgba.3,
                ),
                ink: c(0xf1f7fd),
                muted: c(0xa8c7de),
                line: egui::Color32::from_rgba_unmultiplied(line_rgb.0, line_rgb.1, line_rgb.2, 44),
                accent,
                accent_ink: c(0x041524),
                sidebar_bg: egui::Color32::from_rgba_unmultiplied(
                    sb_rgb.0, sb_rgb.1, sb_rgb.2, sidebar_a,
                ),
                sidebar_active: sb_active,
                sidebar_ink: c(0xf3f9ff),
                green: c(0x4ee0a0),
                green_soft: egui::Color32::from_rgba_unmultiplied(26, 124, 84, 84),
                amber: c(0xf5c163),
                amber_soft: egui::Color32::from_rgba_unmultiplied(148, 98, 28, 88),
                red: c(0xff7a85),
                red_soft: egui::Color32::from_rgba_unmultiplied(154, 44, 60, 88),
                blue: c(0x58c7ff),
                blue_soft: egui::Color32::from_rgba_unmultiplied(28, 120, 182, 88),
                purple: c(0xc0aaff),
                toast_bg: egui::Color32::from_rgba_unmultiplied(12, 24, 42, 204),
                toast_ink: c(0xf3f9ff),
                dark: true,
                glass: true,
                name: "",
            }
        }
        // familiar (dark on desktop, as in the production screenshots)
        _ => ThemeTokens {
            bg: c(0x081923),
            panel: c(0x0d2635),
            panel_strong: c(0x123449),
            ink: c(0xeff8fd),
            muted: c(0xa8c6d8),
            line: c(0x28536b),
            accent: c(0x65c8f5),
            accent_ink: c(0x00395d),
            sidebar_bg: c(0x00395d),
            sidebar_active: c(0x005a95),
            sidebar_ink: c(0xffffff),
            green: c(0x5fd39a),
            green_soft: c(0x173028),
            amber: c(0xf2be63),
            amber_soft: c(0x352e20),
            red: c(0xff8d8d),
            red_soft: c(0x332526),
            blue: c(0x65c8f5),
            blue_soft: c(0x17303f),
            purple: c(0xb3a2dc),
            toast_bg: c(0x00395d),
            toast_ink: c(0xffffff),
            dark: true,
            glass: false,
            name: "",
        },
    };
    tokens.name = match resolved {
        "alt" => "alt",
        "classic-light" => "classic-light",
        "classic-dark" => "classic-dark",
        "pixel" => "pixel",
        "glass" => "glass",
        _ => "familiar",
    };
    tokens
}

pub fn theme_names() -> [&'static str; 7] {
    [
        "glass",
        "familiar",
        "alt",
        "classic-auto",
        "classic-light",
        "classic-dark",
        "pixel",
    ]
}

pub fn theme_display_name(app: &WordHunterApp, theme: &str) -> String {
    let key = match theme {
        "alt" | "alternative-familiar" => "settings.themeAlternativeFamiliar",
        "classic-auto" => "settings.themeClassicAuto",
        "classic-light" => "settings.themeClassicLight",
        "classic-dark" => "settings.themeClassicDark",
        "pixel" => "settings.themePixel",
        "glass" => "settings.themeGlass",
        _ => "settings.themeFamiliar",
    };
    let fallback = match theme {
        "alt" | "alternative-familiar" => "Alternative Familiar",
        "classic-auto" => "Classic (Auto)",
        "classic-light" => "Classic Light",
        "classic-dark" => "Classic Dark",
        "pixel" => "Pixel Art",
        "glass" => "KDE Glass",
        _ => "Familiar",
    };
    app.t_or(key, fallback)
}

fn apply_theme(ctx: &egui::Context, theme: &str, touch_controls: bool, text_smoothing: &str) {
    let t = tokens_for(theme);
    let radius = if theme == "pixel" {
        2
    } else if t.glass {
        8
    } else {
        6
    };
    let corner = egui::CornerRadius::same(radius);

    let mut visuals = if t.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    if theme == "pixel" {
        visuals.text_options.font_hinting = true;
        visuals.text_options.subpixel_binning = false;
        visuals.text_options.color_transfer_function =
            egui::epaint::FontColorTransferFunction::DARK_MODE_DEFAULT;
    } else {
        match text_smoothing {
            "soft" => {
                visuals.text_options.font_hinting = false;
                visuals.text_options.subpixel_binning = true;
                visuals.text_options.color_transfer_function =
                    egui::epaint::FontColorTransferFunction::Off;
            }
            "sharp" => {
                visuals.text_options.font_hinting = true;
                visuals.text_options.subpixel_binning = false;
                visuals.text_options.color_transfer_function = if t.dark {
                    egui::epaint::FontColorTransferFunction::TwoCoverageMinusCoverageSq
                } else {
                    egui::epaint::FontColorTransferFunction::Off
                };
            }
            _ => {
                // "smooth" (default): light vertical-only hinting + balanced dark-mode gamma
                // avoids TwoCoverageMinusCoverageSq edge clipping and uneven subpixel stem widths.
                visuals.text_options.font_hinting = true;
                visuals.text_options.subpixel_binning = false;
                visuals.text_options.color_transfer_function = if t.dark {
                    egui::epaint::FontColorTransferFunction::Gamma(0.82)
                } else {
                    egui::epaint::FontColorTransferFunction::Off
                };
            }
        }
    }
    visuals.panel_fill = t.panel;
    if t.glass {
        let [pr, pg, pb, _] = t.panel.to_srgba_unmultiplied();
        visuals.window_fill = egui::Color32::from_rgba_unmultiplied(pr, pg, pb, 214);
        visuals.window_stroke =
            egui::Stroke::new(1.25, egui::Color32::from_rgba_unmultiplied(185, 228, 255, 56));
        visuals.window_shadow = egui::Shadow {
            offset: [0, 10],
            blur: 26,
            spread: 0,
            color: egui::Color32::from_black_alpha(118),
        };
        visuals.popup_shadow = egui::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: egui::Color32::from_black_alpha(102),
        };
        visuals.window_corner_radius = egui::CornerRadius::same(12);
        visuals.menu_corner_radius = egui::CornerRadius::same(10);
        visuals.extreme_bg_color = glass_input_fill(&t);
    } else {
        visuals.window_fill = t.panel;
        visuals.extreme_bg_color = t.bg;
    }
    visuals.faint_bg_color = t.panel_strong;
    visuals.hyperlink_color = t.accent;
    visuals.selection.bg_fill = t.accent.gamma_multiply(0.45);
    visuals.selection.stroke = egui::Stroke::new(2.0, t.accent);

    let line_stroke = glass_card_stroke(&t);
    let widget =
        |fill: egui::Color32, weak: egui::Color32, fg: egui::Color32| egui::style::WidgetVisuals {
            bg_fill: fill,
            weak_bg_fill: weak,
            bg_stroke: line_stroke,
            fg_stroke: egui::Stroke::new(1.0, fg),
            corner_radius: corner,
            expansion: 0.0,
        };
    visuals.widgets.noninteractive = widget(t.panel, t.panel_strong, t.ink);
    visuals.widgets.noninteractive.bg_stroke = if t.glass {
        glass_card_stroke(&t)
    } else {
        egui::Stroke::new(1.0, blend_color(t.panel, t.line, 0.65))
    };
    if t.glass {
        let [ar, ag, ab, _] = t.accent.to_srgba_unmultiplied();
        visuals.widgets.inactive = widget(
            glass_control_fill(&t, false, false),
            glass_subpanel_fill(&t),
            t.ink,
        );
        visuals.widgets.inactive.bg_stroke = glass_control_stroke(&t, false, false);
        visuals.widgets.hovered = widget(
            glass_control_fill(&t, true, false),
            glass_control_fill(&t, true, false),
            t.ink,
        );
        visuals.widgets.hovered.bg_stroke = glass_control_stroke(&t, true, false);
        visuals.widgets.open = widget(
            egui::Color32::from_rgba_unmultiplied(ar, ag, ab, 48),
            glass_control_fill(&t, true, false),
            t.ink,
        );
        visuals.widgets.open.bg_stroke = egui::Stroke::new(1.25, t.accent);
    } else {
        visuals.widgets.inactive = widget(t.panel_strong, t.panel, t.ink);
        visuals.widgets.hovered = widget(t.accent.gamma_multiply(0.30), t.panel_strong, t.ink);
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.2, t.accent.gamma_multiply(0.65));
        visuals.widgets.open = widget(t.panel_strong, t.panel_strong, t.ink);
    }
    visuals.widgets.active = widget(t.accent, t.accent, t.accent_ink);
    visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);

    let mut style = egui::Style::default();
    style.visuals = visuals;
    // Production type scale (styles.css: body .9375rem = 15px at a 16px root,
    // buttons 14.5px semibold, small 12.5px, heading 26px bold).
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, semibold_font(14.5, theme));
    style
        .text_styles
        .insert(egui::TextStyle::Small, egui::FontId::proportional(12.5));
    style
        .text_styles
        .insert(egui::TextStyle::Heading, heading_font(26.0, theme));
    style
        .text_styles
        .insert(egui::TextStyle::Monospace, egui::FontId::proportional(13.5));
    if touch_controls {
        // Production `touchControls` (desktop): roomier targets
        // (min 44px heights, 46px icon buttons).
        style.spacing.item_spacing = egui::vec2(14.0, 12.0);
        style.spacing.button_padding = egui::vec2(16.0, 11.0);
        style.spacing.interact_size = egui::vec2(44.0, 32.0);
    } else if cfg!(target_os = "android") {
        style.spacing.item_spacing = egui::vec2(12.0, 10.0);
        style.spacing.button_padding = egui::vec2(14.0, 9.0);
        style.spacing.interact_size = egui::vec2(44.0, 38.0);
    } else {
        style.spacing.item_spacing = egui::vec2(12.0, 10.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
        style.spacing.interact_size = egui::vec2(40.0, 22.0);
    }
    style.spacing.indent = 18.0;
    ctx.global_style_mut(|s| *s = style);
}

pub struct WordHunterApp {
    pub data: AppData,
    pub store: Store,
    pub view: View,
    pub selected_text_id: Option<String>,
    pub selected_word_key: Option<String>,
    pub status: Option<String>,
    status_at: Option<std::time::Instant>,
    pub reader: ReaderState,
    pub flashcards: FlashcardState,
    pub gestures: crate::gestures::TouchGestureState,
    pub ui_state: crate::store::PersistedUiState,
    /// Logical safe-area insets `(top, bottom, left, right, ime_bottom)` in points.
    pub safe_insets: (f32, f32, f32, f32, f32),
    /// True on frames where Android IME opened/grew or focus moved to another text input,
    /// telling scrollable views to scroll the focused widget into view above the keyboard.
    pub(crate) ime_scroll_needed: bool,
    #[cfg(target_os = "android")]
    android_last_ime: Option<(egui::Id, egui::output::IMEOutput)>,
    #[cfg(target_os = "android")]
    android_ime_bridge_state: Option<(u64, i32)>,
    #[cfg(target_os = "android")]
    android_last_ime_bot: f32,
    #[cfg(target_os = "android")]
    android_ime_opened_at: Option<f64>,
    #[cfg(target_os = "android")]
    android_last_focused: Option<egui::Id>,
    #[cfg(target_os = "android")]
    android_ime_bar_height: f32,
    #[cfg(target_os = "android")]
    android_ime_bar_rect: Option<egui::Rect>,
    #[cfg(target_os = "android")]
    android_last_pause_snap: Option<(View, Option<String>, u64, String)>,
    #[cfg(target_os = "android")]
    android_last_pause_snap_at: Option<std::time::Instant>,
    /// Compact-layout drawer state (hamburger) — ignored on desktop widths.
    pub sidebar_open: bool,
    /// True whenever the compact drawer was open at any point during this frame
    /// (including the frame it closed via nav tap, scrim tap, swipe, or Back),
    /// so views underneath never receive the closing click.
    pub(crate) drawer_was_open_this_frame: bool,
    /// True on the exact frame `self.view` transitioned to a new view,
    /// preventing same-frame click-through or stale key activation in the new view.
    pub(crate) view_switched_this_frame: bool,
    /// Single source of truth for compact (Pocket) layout shared across views.
    pub(crate) compact_layout: bool,
    /// Tracks narrow-desktop band (`720 <= window_w < 1080`) for auto-collapsing sidebar.
    last_narrow_desktop: Option<bool>,
    /// Temporary user override for sidebar collapsed state inside the narrow-desktop band.
    runtime_sidebar_override: Option<bool>,
    /// First-run language onboarding (Android/Pocket only, production
    /// `showLanguageOnboardingIfNeeded`): true until dismissed once.
    pub(crate) show_onboarding: bool,
    onboarding_locale_draft: String,
    onboarding_lang_draft: String,
    /// Non-empty when `store.load()` failed; blocks destructive saves until user acts.
    pub load_error: Option<String>,
    /// True when classic Tauri Word Hunter was detected running on the same data folder.
    legacy_tauri_warning: bool,
    /// Bumped whenever profile switches, data reloads/imports, or resets occur.
    pub reset_epoch: u64,
    /// Whether pixel font is currently installed (`install_system_fonts` starts false).
    last_pixel_font: bool,
    /// Last applied `uiScale` percent; the egui zoom factor is
    /// reapplied only when the pref changes.
    last_ui_scale: f64,
    /// Monotonic revision bumped whenever `self.data` mutates (saves, reloads,
    /// language switches) so view caches invalidate in O(1).
    pub data_rev: u64,
    /// Last applied `(theme, touch_controls)` so `apply_theme` skips
    /// `ctx.global_style_mut` on unchanged frames.
    pub(crate) last_applied_theme: Option<(String, bool)>,
    last_applied_glass: Option<(u32, u8)>,
    last_applied_rendering: Option<(&'static str, bool)>,
    #[cfg(windows)]
    last_win_appearance: Option<(bool, bool, u8, bool, bool)>,
    #[cfg(windows)]
    last_glass_surface_key: Option<(u32, u32, u32)>,
    #[cfg(windows)]
    glass_clear_frames_left: u8,
    #[cfg(windows)]
    last_win_focused: bool,
    #[cfg(windows)]
    last_os_trans_check: Option<(std::time::Instant, bool)>,
    /// Cached topbar vocabulary summary `(lang, data_rev, total_non_ignored, known, learning, session_added)`.
    topbar_counts_cache: Option<(String, u64, usize, usize, usize, usize)>,
    /// Vocabulary keys already present at app boot / last full data replace (used by
    /// the topbar ☆ session counter and Vocabulary session-added highlight).
    pub initial_vocab_keys: std::collections::HashSet<(String, String)>,
    /// Set by global `Ctrl+E` (consumed by Reader, Flashcards, Translator, or Graphs).
    pub global_ai_explain_requested: bool,
    /// Set by global `F5` or explicit reload requests.
    strings: HashMap<String, String>,
    /// Pending GitHub latest-release check (background thread, polled
    /// every frame like the Discover view's workers).
    pending_update_check: Option<Receiver<Result<String, String>>>,
    /// Whether the in-flight update check was triggered manually
    /// (Settings button) rather than at startup.
    update_check_manual: bool,
    /// Latest release tag when the update dialog should be shown.
    pub update_available: Option<String>,
    /// URL received via Android `ACTION_SEND` share intent, consumed by Discover view.
    pub pending_shared_url: Option<String>,
    /// Quick Translator popup state (`Alt+Q` / `Ctrl+Shift+M`; `M` in Reader when offline/Argos).
    pub quick_translator: QuickTranslatorState,
    /// Shared OCR regeneration modal state (callable from Reader & Library on Desktop & Android).
    pub ocr_regen: OcrRegenState,
    /// KDE Breeze gliding sidebar active-row indicator position.
    nav_indicator_y: crate::anim::Tween,
    /// Last view rendered for Kirigami-style entrance transition.
    last_animated_view: View,
    /// Timestamp (`ctx.input(|i| i.time)`) of the last view change.
    view_transition_at: f64,
}

#[derive(Default)]
pub struct QuickTranslatorState {
    pub open: bool,
    pub input: String,
    pub output: String,
    pub error: Option<String>,
    pub busy: bool,
    pub from_lang: String,
    pub to_lang: String,
    pub rx: Option<Receiver<Result<String, String>>>,
    pub focus_input: bool,
    pub gen: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OcrRegenScope {
    #[default]
    SinglePage,
    WholeBook,
}

enum OcrRegenJobResult {
    SinglePage {
        text_id: String,
        page_1based: u32,
        quality: String,
        result: Result<(crate::model::PdfOcrPage, String), String>,
    },
    WholeBook {
        text_id: String,
        quality: String,
        result: Result<(String, Vec<crate::model::PdfOcrPage>, String), String>,
    },
}

pub(crate) fn can_regenerate_ocr_for_doc(doc: &crate::model::TextDoc) -> bool {
    !doc.pdf_ocr_pages.is_empty()
        || doc
            .source_path
            .trim()
            .to_ascii_lowercase()
            .ends_with(".pdf")
}

#[derive(Default)]
pub struct OcrRegenState {
    pub open: bool,
    pub text_id: String,
    pub book_title: String,
    pub total_pages: u32,
    pub scope: OcrRegenScope,
    pub page: u32,
    pub page_input: String,
    pub quality: String,
    pub use_medium_model: bool,
    pub correct_angle: bool,
    pub use_layout: bool,
    pub busy: bool,
    pub started_at: Option<std::time::Instant>,
    pub error: Option<String>,
    rx: Option<Receiver<OcrRegenJobResult>>,
}

/// Interface locales shipped by production (order from
/// `APP_LOCALES` in `src/web/js/constants.ts`, matching the settings
/// template's locale `<option>` list). Used by the onboarding window
/// and the settings locale dropdown.
pub const SUPPORTED_LOCALES: &[&str] =
    &["pl", "en", "de", "es", "fr", "it", "uk", "ru", "ja", "zh"];

/// Learning-language (profile) codes offered by production
/// (`LEARNING_LANGUAGES` in `src/web/js/constants.ts`, same order as the
/// settings template's learning-language `<option>` list).
pub const LEARNING_LANGUAGES: &[&str] = &[
    "en", "de", "es", "it", "fr", "pl", "uk", "ru", "ja", "zh", "la", "grc", "other",
];

/// Display name for a locale code, from the production settings
/// template's locale `<option>` labels; unknown codes show themselves.
pub fn locale_display_name(code: &str) -> &str {
    match code {
        "pl" => "Polish",
        "en" => "English",
        "de" => "German",
        "es" => "Spanish",
        "fr" => "French",
        "it" => "Italian",
        "uk" => "Українська",
        "ru" => "Russian",
        "ja" => "Japanese",
        "zh" => "Chinese (Simplified)",
        "la" => "Latin",
        "grc" => "Ancient Greek",
        "other" => "Other",
        other => other,
    }
}

const EN_JSON: &str = include_str!("../../src/web/i18n/en.json");
const PL_JSON: &str = include_str!("../../src/web/i18n/pl.json");
const DE_JSON: &str = include_str!("../../src/web/i18n/de.json");
const ES_JSON: &str = include_str!("../../src/web/i18n/es.json");
const FR_JSON: &str = include_str!("../../src/web/i18n/fr.json");
const IT_JSON: &str = include_str!("../../src/web/i18n/it.json");
const UK_JSON: &str = include_str!("../../src/web/i18n/uk.json");
const RU_JSON: &str = include_str!("../../src/web/i18n/ru.json");
const JA_JSON: &str = include_str!("../../src/web/i18n/ja.json");
const ZH_JSON: &str = include_str!("../../src/web/i18n/zh.json");

fn locale_json(locale: &str) -> Option<&'static str> {
    match locale {
        "pl" => Some(PL_JSON),
        "en" => Some(EN_JSON),
        "de" => Some(DE_JSON),
        "es" => Some(ES_JSON),
        "fr" => Some(FR_JSON),
        "it" => Some(IT_JSON),
        "uk" => Some(UK_JSON),
        "ru" => Some(RU_JSON),
        "ja" => Some(JA_JSON),
        "zh" => Some(ZH_JSON),
        _ => None,
    }
}

/// Production locale strings are authored for `innerHTML` and may carry
/// simple markup (`<code>`, `<kbd>`, `<strong>`, `<br>`) plus `&amp;`
/// entities. egui paints plain text, so strip the tags at load time:
/// `<br...>` becomes a newline, other tags are dropped keeping their inner
/// text, and a `<` that does not open a plausible tag is kept literally
/// (e.g. the `<< Word panel` settings string).
fn strip_markup(s: &str) -> String {
    if !s.contains('<') && !s.contains("&amp;") {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let tag_end = after.find('>');
        let is_tag = match tag_end {
            Some(end) => {
                let tag = &after[..end];
                !tag.contains('<')
                    && tag
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == '/')
            }
            None => false,
        };
        if is_tag {
            let end = tag_end.unwrap();
            let tag = &after[..end];
            let name = tag
                .trim_start_matches('/')
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or("");
            if name.eq_ignore_ascii_case("br") {
                out.push('\n');
            }
            rest = &after[end + 1..];
        } else {
            out.push('<');
            rest = after;
        }
    }
    out.push_str(rest);
    out.replace("&amp;", "&")
}

fn flatten(value: &serde_json::Value, prefix: &str, out: &mut HashMap<String, String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, val) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(val, &path, out);
            }
        }
        serde_json::Value::String(s) => {
            out.insert(prefix.to_string(), strip_markup(s));
        }
        _ => {}
    }
}

fn load_strings(locale: &str) -> HashMap<String, String> {
    // English is the base map and the target locale overlays it, so a
    // key missing in the target locale falls back to English. An
    // unknown locale keeps the English map (production's fallback).
    let mut out = HashMap::new();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(EN_JSON) {
        flatten(&v, "", &mut out);
    }
    if locale != "en" {
        if let Some(json) = locale_json(locale) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(json) {
                flatten(&v, "", &mut out);
            }
        }
    }
    out
}

/// Port of production `parseVersion` (`src/web/js/update-checker.ts`):
/// strip a leading `v`/`V`, drop `+build` metadata, split off the
/// `-prerelease` suffix, map non-numeric core parts to 0.
struct ParsedVersion {
    core: Vec<u64>,
    prerelease: Option<Vec<String>>,
}

fn parse_version(v: &str) -> ParsedVersion {
    let trimmed = v.trim();
    let normalized = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let normalized = normalized.split('+').next().unwrap_or("");
    let (core, prerelease) = match normalized.find('-') {
        Some(sep) => (
            &normalized[..sep],
            Some(
                normalized[sep + 1..]
                    .split('.')
                    .filter(|p| !p.is_empty())
                    .map(str::to_string)
                    .collect(),
            ),
        ),
        None => (normalized, None),
    };
    let core = core
        .split('.')
        .map(|part| {
            if !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) {
                part.parse::<u64>().unwrap_or(0)
            } else {
                0
            }
        })
        .collect();
    ParsedVersion { core, prerelease }
}

/// Port of production `comparePrerelease` (latest vs current).
fn compare_prerelease(latest: &[String], current: &[String]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let is_numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    for index in 0..latest.len().max(current.len()) {
        if index >= latest.len() {
            return Ordering::Less;
        }
        if index >= current.len() {
            return Ordering::Greater;
        }
        let left = &latest[index];
        let right = &current[index];
        let left_numeric = is_numeric(left);
        let right_numeric = is_numeric(right);
        if left_numeric && right_numeric {
            let ln: u64 = left.parse().unwrap_or(0);
            let rn: u64 = right.parse().unwrap_or(0);
            match ln.cmp(&rn) {
                Ordering::Equal => {}
                other => return other,
            }
        } else if left_numeric != right_numeric {
            return if left_numeric {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        } else {
            match left.cmp(right) {
                Ordering::Equal => {}
                other => return other,
            }
        }
    }
    Ordering::Equal
}

/// Port of production `isNewer(latest, current)`.
fn is_newer(latest: &str, current: &str) -> bool {
    use std::cmp::Ordering;
    let a = parse_version(latest);
    let b = parse_version(current);
    for i in 0..a.core.len().max(b.core.len()) {
        let an = a.core.get(i).copied().unwrap_or(0);
        let bn = b.core.get(i).copied().unwrap_or(0);
        if an > bn {
            return true;
        }
        if an < bn {
            return false;
        }
    }
    match (&a.prerelease, &b.prerelease) {
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (Some(x), Some(y)) => compare_prerelease(x, y) == Ordering::Greater,
        (None, None) => false,
    }
}

const LATEST_RELEASE_URL: &str = "https://api.github.com/repos/Ironship/WordHunter/releases/latest";
const RELEASES_URL: &str = "https://github.com/Ironship/WordHunter/releases";

fn normalize_release_version(tag: &str) -> String {
    let t = tag.trim();
    t.strip_prefix('v')
        .or_else(|| t.strip_prefix('V'))
        .unwrap_or(t)
        .to_string()
}

/// Runs on a background thread: GET the latest GitHub release and
/// return its normalized `tag_name` (strips leading `v`/`V` to match Tauri).
fn fetch_latest_release_tag() -> Result<String, String> {
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    static CACHE: OnceLock<Mutex<Option<(Instant, String)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Some((at, tag)) = cache.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if at.elapsed() < Duration::from_secs(3600) {
            return Ok(tag.clone());
        }
    }
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .build();
    let resp = agent
        .get(LATEST_RELEASE_URL)
        .set("User-Agent", "wordhunter-native")
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?;
    let body = resp.into_string().map_err(|e| e.to_string())?;
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid release response: {e}"))?;
    let raw_tag = value
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing release version".to_string())?;
    let re = regex::Regex::new(r"\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?").ok();
    let tag = re
        .and_then(|r| r.find(raw_tag).map(|m| m.as_str().to_string()))
        .unwrap_or_else(|| normalize_release_version(raw_tag));
    if tag.is_empty() {
        return Err("missing release version".to_string());
    }
    *cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), tag.clone()));
    Ok(tag)
}

/// One message from an AI-explain worker: cumulative partial text while
/// streaming, or the final text when done (the non-streaming fallback
/// sends a single `Done`).
#[derive(Debug, Clone)]
pub enum AiStreamMsg {
    Partial(String),
    Done(String),
}

/// Run one chat-completions explain request on a worker thread: asks for
/// `stream: true` and forwards cumulative SSE deltas as `Partial`s when
/// the endpoint streams `text/event-stream`, falling back to parsing a
/// plain JSON body in one shot (production `explainWord` in
/// `ai-explainer.ts`, minus its Tauri proxy). Exactly one terminal
/// message (`Done` or `Err`) is sent last.
/// Normalize an OpenAI-compatible chat endpoint URL so bare local base URLs
/// (e.g. Ollama `http://localhost:11434` or `http://localhost:11434/v1`) resolve
/// to `/v1/chat/completions` instead of returning 404 (discussion #295).
pub(crate) fn normalize_ai_chat_endpoint(endpoint: &str) -> String {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.ends_with("/chat/completions") || trimmed.ends_with("/completions") {
        return trimmed.to_string();
    }
    if trimmed.ends_with("/v1") {
        return format!("{trimmed}/chat/completions");
    }
    if let Some((_scheme, rest)) = trimmed.split_once("://") {
        if !rest.contains('/') {
            return format!("{trimmed}/v1/chat/completions");
        }
    }
    trimmed.to_string()
}

/// Allowlist external URLs passed to OS handlers on desktop (issue #93):
/// reject empty strings, whitespace/shell-sensitive chars, control chars, and non-`http(s)` schemes.
pub(crate) fn is_allowed_external_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '<' | '>'))
    {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
}

pub(crate) fn max_ui_scale() -> f64 {
    if cfg!(target_os = "android") {
        130.0
    } else {
        150.0
    }
}

pub(crate) fn is_loopback_http_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    if let Some(after) = authority.strip_prefix("[::1]") {
        return after.is_empty()
            || after
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(p) = port {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    matches!(host, "localhost" | "127.0.0.1")
}

pub(crate) fn is_private_lan_http_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if is_loopback_http_url(&lower) {
        return true;
    }
    let Some(rest) = lower.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.starts_with('[') {
        return false;
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if host.is_empty() {
        return false;
    }
    if let Some(p) = port {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    if let Ok(ip) = <std::net::Ipv4Addr as std::str::FromStr>::from_str(host) {
        return ip.is_loopback() || ip.is_private();
    }
    if let Some(prefix) = host.strip_suffix(".local") {
        return !prefix.is_empty()
            && !prefix.starts_with('.')
            && !prefix.ends_with('.')
            && !prefix.contains("..")
            && prefix
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.');
    }
    false
}

pub(crate) fn is_safe_ai_endpoint(url: &str) -> bool {
    if !is_allowed_external_url(url) {
        return false;
    }
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || is_private_lan_http_url(&lower)
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub(crate) fn extract_shared_url(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        let start_offset = if lower.starts_with("https://") || lower.starts_with("http://") {
            Some(0)
        } else {
            let stripped =
                token.trim_start_matches(|c: char| matches!(c, '(' | '[' | '<' | '"' | '\''));
            let sl = stripped.to_ascii_lowercase();
            if sl.starts_with("https://") || sl.starts_with("http://") {
                Some(token.len() - stripped.len())
            } else {
                None
            }
        };
        let Some(offset) = start_offset else {
            continue;
        };
        let mut candidate = &token[offset..];
        loop {
            let next = candidate.trim_end_matches(|c: char| {
                matches!(c, '.' | ',' | ';' | ']' | '>' | '"' | '\'' | '!' | '?')
            });
            if next.len() != candidate.len() {
                candidate = next;
                continue;
            }
            if candidate.ends_with(')') {
                let opens = candidate.bytes().filter(|&b| b == b'(').count();
                let closes = candidate.bytes().filter(|&b| b == b')').count();
                if closes > opens {
                    candidate = &candidate[..candidate.len() - 1];
                    continue;
                }
            }
            break;
        }
        if is_allowed_external_url(candidate) {
            return Some(candidate.to_string());
        }
    }
    None
}

pub(crate) fn ai_explain_worker(
    endpoint: &str,
    model: &str,
    api_key: &str,
    effort: &str,
    system: &str,
    user: &str,
    tx: &std::sync::mpsc::Sender<Result<AiStreamMsg, String>>,
) {
    ai_explain_worker_with_image(endpoint, model, api_key, effort, system, user, None, tx);
}

pub(crate) fn extract_ai_error_detail(raw: &str, max_chars: usize) -> String {
    let extracted = serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|value| {
            value
                .pointer("/error/message")
                .and_then(|v| v.as_str())
                .or_else(|| value.get("error").and_then(|v| v.as_str()))
                .or_else(|| value.get("message").and_then(|v| v.as_str()))
                .map(str::to_string)
        })
        .unwrap_or_else(|| raw.trim().to_string());
    let collapsed = extracted
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

pub(crate) fn format_ureq_ai_error(err: ureq::Error, max_chars: usize) -> String {
    match err {
        ureq::Error::Status(code, response) => {
            let body = response.into_string().unwrap_or_default();
            let detail = extract_ai_error_detail(&body, max_chars);
            if detail.is_empty() {
                format!("HTTP {code}")
            } else {
                format!("HTTP {code}: {detail}")
            }
        }
        ureq::Error::Transport(t) => format!("AI endpoint unreachable: {t}"),
    }
}

fn extract_ai_text_field(value: &serde_json::Value) -> String {
    if let Some(s) = value.as_str() {
        return s.to_string();
    }
    if let Some(arr) = value.as_array() {
        let mut out = String::new();
        for item in arr {
            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                out.push_str(t);
            }
        }
        return out;
    }
    String::new()
}

fn strip_think_blocks(text: &str) -> String {
    const OPEN: &str = "<think>";
    const CLOSE: &str = "</think>";
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(rel_open) = lower[pos..].find(OPEN) else {
            out.push_str(&text[pos..]);
            break;
        };
        let open_idx = pos + rel_open;
        out.push_str(&text[pos..open_idx]);
        let after_open = open_idx + OPEN.len();
        if let Some(rel_close) = lower[after_open..].find(CLOSE) {
            pos = after_open + rel_close + CLOSE.len();
        } else {
            break;
        }
    }
    out
}

pub(crate) fn ai_explain_worker_with_image(
    endpoint: &str,
    model: &str,
    api_key: &str,
    effort: &str,
    system: &str,
    user: &str,
    image_data_url: Option<&str>,
    tx: &std::sync::mpsc::Sender<Result<AiStreamMsg, String>>,
) {
    use std::io::{BufRead as _, Read as _};
    const MAX_AI_OUTPUT_BYTES: usize = 256 * 1024;
    const MAX_AI_STREAM_BYTES: u64 = 16 * 1024 * 1024;
    const MAX_AI_JSON_BYTES: u64 = 4 * 1024 * 1024;
    let empty_explanation_err = |saw_reasoning: bool, finish_reason: Option<&str>| -> String {
        if saw_reasoning && finish_reason == Some("length") {
            "Model ran out of tokens while reasoning before answering — try lowering Reasoning effort (e.g. Low or Minimal).".to_string()
        } else if saw_reasoning {
            "Model returned reasoning only without a final explanation — try lowering Reasoning effort (e.g. Low or Minimal).".to_string()
        } else {
            "AI endpoint returned no explanation".to_string()
        }
    };
    let run = || -> Result<String, String> {
        let normalized = normalize_ai_chat_endpoint(endpoint);
        if !is_safe_ai_endpoint(&normalized) {
            return Err("AI endpoint must use https:// (or http:// on localhost, private LAN, or .local).".to_string());
        }
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(180))
            .redirects(0)
            .build();
        let make_body = |with_img: bool,
                         include_temperature: bool,
                         use_max_completion_tokens: bool,
                         include_effort: bool|
         -> String {
            let user_content = if with_img {
                if let Some(url) = image_data_url {
                    serde_json::json!([
                        {"type": "text", "text": user},
                        {"type": "image_url", "image_url": {"url": url}}
                    ])
                } else {
                    serde_json::json!(user)
                }
            } else {
                serde_json::json!(user)
            };
            let mut body = serde_json::json!({
                "model": model,
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": user_content},
                ],
                "stream": true,
            });
            if include_temperature {
                body["temperature"] = serde_json::json!(0.2);
            }
            if use_max_completion_tokens {
                body["max_completion_tokens"] = serde_json::json!(4096);
            } else {
                body["max_tokens"] = serde_json::json!(4096);
            }
            let effort = effort.trim();
            if include_effort && ["minimal", "low", "medium", "high", "max"].contains(&effort) {
                body["reasoning_effort"] = serde_json::json!(effort);
            }
            body.to_string()
        };
        let send = |payload: String| {
            let mut request = agent
                .post(&normalized)
                .set("User-Agent", concat!("WordHunter/", env!("CARGO_PKG_VERSION")))
                .set("Content-Type", "application/json");
            let trimmed_key = api_key.trim();
            if !trimmed_key.is_empty() {
                request = request.set("Authorization", &format!("Bearer {trimmed_key}"));
            }
            request.send_string(&payload)
        };
        let initial_resp = match send(make_body(image_data_url.is_some(), true, false, true)) {
            Ok(resp) => Ok(resp),
            Err(ureq::Error::Status(code, _))
                if image_data_url.is_some() && matches!(code, 400 | 415 | 422) =>
            {
                // Transparent fallback to text-only when the server rejects multimodal parts.
                send(make_body(false, true, false, true))
            }
            Err(e) => Err(e),
        };
        let response = match initial_resp {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code2, resp2)) if matches!(code2, 400 | 422) => {
                let body_text = resp2.into_string().unwrap_or_default();
                let lower = body_text.to_ascii_lowercase();
                let drop_temp = lower.contains("temperature");
                let swap_max = lower.contains("max_completion_tokens")
                    || (lower.contains("max_tokens") && lower.contains("unsupported"));
                let drop_effort = !effort.trim().is_empty() && lower.contains("reasoning_effort");
                if drop_temp || swap_max || drop_effort {
                    send(make_body(false, !drop_temp, swap_max, !drop_effort))
                        .map_err(|e| format_ureq_ai_error(e, 240))?
                } else {
                    let detail = extract_ai_error_detail(&body_text, 240);
                    return Err(if detail.is_empty() {
                        format!("HTTP {code2}")
                    } else {
                        format!("HTTP {code2}: {detail}")
                    });
                }
            }
            Err(e) => return Err(format_ureq_ai_error(e, 240)),
        };
        let content_type = response.content_type().to_ascii_lowercase();
        if content_type.contains("text/event-stream") {
            let reader = std::io::BufReader::new(response.into_reader().take(MAX_AI_STREAM_BYTES));
            let mut full = String::new();
            let mut saw_reasoning = false;
            let mut finish_reason: Option<String> = None;
            let mut last_emit = std::time::Instant::now();
            for line in reader.lines() {
                let line = line.map_err(|e| e.to_string())?;
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data == "[DONE]" {
                    break;
                }
                if data.is_empty() {
                    continue;
                }
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(data) {
                    if value.get("error").is_some() {
                        let detail = extract_ai_error_detail(data, 240);
                        return Err(if detail.is_empty() {
                            "AI endpoint returned an error".to_string()
                        } else {
                            detail
                        });
                    }
                    if value
                        .pointer("/choices/0/delta/reasoning_content")
                        .or_else(|| value.pointer("/choices/0/delta/reasoning"))
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| !s.is_empty())
                    {
                        saw_reasoning = true;
                    }
                    if let Some(fr) = value
                        .pointer("/choices/0/finish_reason")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        finish_reason = Some(fr.to_string());
                    }
                    let delta = value
                        .pointer("/choices/0/delta/content")
                        .map(extract_ai_text_field)
                        .or_else(|| {
                            value
                                .pointer("/choices/0/delta")
                                .is_none()
                                .then(|| {
                                    value
                                        .pointer("/choices/0/message/content")
                                        .map(extract_ai_text_field)
                                })
                                .flatten()
                        })
                        .unwrap_or_default();
                    if !delta.is_empty() {
                        if full.len() + delta.len() > MAX_AI_OUTPUT_BYTES {
                            break;
                        }
                        full.push_str(&delta);
                        if last_emit.elapsed().as_millis() >= 60 {
                            let visible = strip_think_blocks(&full);
                            if !visible.trim().is_empty() {
                                last_emit = std::time::Instant::now();
                                let _ = tx.send(Ok(AiStreamMsg::Partial(visible)));
                            }
                        }
                    }
                }
            }
            let final_text = strip_think_blocks(&full).trim().to_string();
            if final_text.is_empty() {
                return Err(empty_explanation_err(saw_reasoning, finish_reason.as_deref()));
            }
            return Ok(final_text);
        }
        let mut text = String::new();
        response
            .into_reader()
            .take(MAX_AI_JSON_BYTES)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        if value.get("error").is_some() {
            let detail = extract_ai_error_detail(&text, 240);
            return Err(if detail.is_empty() {
                "AI endpoint returned an error".to_string()
            } else {
                detail
            });
        }
        let saw_reasoning = value
            .pointer("/choices/0/message/reasoning_content")
            .or_else(|| value.pointer("/choices/0/message/reasoning"))
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        let finish_reason = value
            .pointer("/choices/0/finish_reason")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let final_text = value
            .pointer("/choices/0/message/content")
            .map(extract_ai_text_field)
            .map(|raw| strip_think_blocks(&raw).trim().to_string())
            .unwrap_or_default();
        if final_text.is_empty() {
            return Err(empty_explanation_err(saw_reasoning, finish_reason));
        }
        Ok(final_text)
    };
    match run() {
        Ok(text) => {
            let _ = tx.send(Ok(AiStreamMsg::Done(text)));
        }
        Err(error) => {
            let _ = tx.send(Err(error));
        }
    }
}

/// Outcome of `WordHunterApp::persist_ai_explanation` (production
/// `persistAiExplanationToNote`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiNotePersist {
    /// Appended into the (previously empty) note and saved.
    Written,
    /// The identical explanation block was already in the note (or the
    /// explanation was empty): nothing written.
    Duplicate,
    /// The note has other content: the caller must ask Append/Replace/Cancel.
    NeedsChoice,
    /// No such profile/entry.
    NotFound,
}

pub fn snapshot_vocab_keys(data: &AppData) -> std::collections::HashSet<(String, String)> {
    let mut set = std::collections::HashSet::new();
    for (lang, profile) in &data.profiles {
        for key in profile.vocab.keys() {
            set.insert((lang.clone(), key.clone()));
        }
    }
    set
}

pub fn resolve_selected_text_for_lang(data: &AppData, lang: &str) -> Option<String> {
    if let Some(last_id) = data.prefs.last_read_text_ids.get(lang) {
        let exists = data.text(last_id).is_some() || AppData::is_builtin_text(last_id);
        if exists {
            return Some(last_id.clone());
        }
    }
    data.texts
        .iter()
        .find(|t| t.language.trim().is_empty() || t.language == lang)
        .map(|t| t.id.clone())
        .or_else(|| {
            crate::starter_books::for_lang(lang)
                .first()
                .map(|b| b.id.clone())
        })
}

pub fn sync_ocr_runtime_prefs(prefs: &crate::model::Prefs) {
    crate::android_ocr::set_runtime_config(
        &prefs.ocr_model_tier,
        &prefs.ocr_quality,
        !prefs.offline_only && prefs.ocr_auto_download,
    );
    crate::import_formats::set_desktop_ocr_config(crate::import_formats::DesktopOcrRuntimeConfig {
        model_tier: prefs.ocr_model_tier.clone(),
        quality: prefs.ocr_quality.clone(),
        device: prefs.ocr_device.clone(),
        angle: prefs.ocr_angle,
        layout: prefs.ocr_layout,
        engine: prefs.ocr_engine.clone(),
    });
}

impl WordHunterApp {
    pub fn new() -> Self {
        let store = Store::new();
        let (data, load_error) = match store.load() {
            Ok(d) => (d, None),
            Err(e) => {
                crate::log_startup_error(&format!("failed to load native store: {e}"));
                (crate::model::seed_data(), Some(e))
            }
        };
        sync_ocr_runtime_prefs(&data.prefs);
        let ui_state = store.load_ui_state();
        let strings = load_strings(&data.prefs.locale);
        let show_onboarding = cfg!(target_os = "android") && !data.prefs.language_onboarding_done;
        let onboarding_locale_draft = data.prefs.locale.clone();
        let onboarding_lang_draft = data.prefs.learning_language.clone();
        let lang = data.current_lang();
        let selected_text_id = ui_state
            .current_text_id
            .clone()
            .filter(|id| {
                data.texts.iter().any(|t| &t.id == id)
                    || crate::starter_books::text_for(id).is_some()
            })
            .or_else(|| resolve_selected_text_for_lang(&data, &lang));
        let restored_view = View::from_name(&ui_state.active_view).unwrap_or(View::Library);
        let initial_vocab_keys = snapshot_vocab_keys(&data);
        let mut reader = ReaderState::default();
        if ui_state.pdf_zoom >= crate::views::reader::PDF_ZOOM_MIN
            && ui_state.pdf_zoom <= crate::views::reader::PDF_ZOOM_MAX
        {
            reader.pdf_zoom = ui_state.pdf_zoom;
        }
        if matches!(ui_state.pdf_view_mode.as_str(), "overlay" | "text") {
            reader.pdf_view_mode = ui_state.pdf_view_mode.clone();
        }
        let mut app = WordHunterApp {
            data,
            store,
            view: restored_view,
            selected_text_id,
            selected_word_key: None,
            status: load_error.as_ref().map(|e| format!("Load failed (read-only): {e}")),
            status_at: load_error.as_ref().map(|_| std::time::Instant::now()),
            reader,
            flashcards: FlashcardState::default(),
            gestures: crate::gestures::TouchGestureState::default(),
            ui_state,
            safe_insets: (0.0, 0.0, 0.0, 0.0, 0.0),
            ime_scroll_needed: false,
            #[cfg(target_os = "android")]
            android_last_ime: None,
            #[cfg(target_os = "android")]
            android_ime_bridge_state: None,
            #[cfg(target_os = "android")]
            android_last_ime_bot: 0.0,
            #[cfg(target_os = "android")]
            android_ime_opened_at: None,
            #[cfg(target_os = "android")]
            android_last_focused: None,
            #[cfg(target_os = "android")]
            android_ime_bar_height: 0.0,
            #[cfg(target_os = "android")]
            android_ime_bar_rect: None,
            #[cfg(target_os = "android")]
            android_last_pause_snap: None,
            #[cfg(target_os = "android")]
            android_last_pause_snap_at: None,
            sidebar_open: false,
            drawer_was_open_this_frame: false,
            view_switched_this_frame: false,
            compact_layout: false,
            last_narrow_desktop: None,
            runtime_sidebar_override: None,
            show_onboarding,
            onboarding_locale_draft,
            onboarding_lang_draft,
            load_error,
            legacy_tauri_warning: crate::LEGACY_TAURI_DETECTED
                .load(std::sync::atomic::Ordering::Relaxed),
            reset_epoch: 1,
            last_pixel_font: false,
            last_ui_scale: 0.0,
            data_rev: 1,
            last_applied_theme: None,
            last_applied_glass: None,
            last_applied_rendering: None,
            #[cfg(windows)]
            last_win_appearance: None,
            #[cfg(windows)]
            last_glass_surface_key: None,
            #[cfg(windows)]
            glass_clear_frames_left: 0,
            #[cfg(windows)]
            last_win_focused: false,
            #[cfg(windows)]
            last_os_trans_check: None,
            topbar_counts_cache: None,
            initial_vocab_keys,
            global_ai_explain_requested: false,
            strings,
            pending_update_check: None,
            update_check_manual: false,
            update_available: None,
            pending_shared_url: None,
            quick_translator: QuickTranslatorState::default(),
            ocr_regen: OcrRegenState::default(),
            nav_indicator_y: crate::anim::Tween::new(0.0),
            last_animated_view: restored_view,
            view_transition_at: -10.0,
        };
        // Word-panel visibility is persisted (production
        // readerWordPanelVisible); seed the session state from it.
        app.reader.show_word_panel = app.data.prefs.reader_word_panel_visible;
        // Optional initial view (CI screenshot smoke / scripting):
        // WORDHUNTER_NATIVE_INITIAL_VIEW=library|reader|settings|...
        if let Ok(name) = std::env::var("WORDHUNTER_NATIVE_INITIAL_VIEW") {
            if let Some(view) = View::from_name(&name) {
                app.view = view;
            }
        }
        // Optional benchmark text override (WORDHUNTER_NATIVE_BENCH_TEXT matches
        // user text or bundled starter-book id/title substring and opens Reader).
        if let Some(needle) = crate::profiler::bench_text_filter() {
            let needle_lc = needle.to_lowercase();
            let matched_user = app
                .data
                .texts
                .iter()
                .find(|t| {
                    t.id.to_lowercase().contains(&needle_lc)
                        || t.title.to_lowercase().contains(&needle_lc)
                })
                .map(|t| t.id.clone());
            let matched_builtin = matched_user.or_else(|| {
                crate::starter_books::catalog()
                    .iter()
                    .find(|b| {
                        b.id.to_lowercase().contains(&needle_lc)
                            || b.title.to_lowercase().contains(&needle_lc)
                    })
                    .map(|b| b.id.clone())
            });
            if let Some(id) = matched_builtin {
                app.selected_text_id = Some(id);
                app.view = View::Reader;
            }
        }
        // Startup update check (production gate: checks wait for the
        // explicit privacy choice and stay off when disabled).
        if !app.data.prefs.disable_update_check && app.data.prefs.privacy_choice_made {
            app.start_update_check(false);
        }
        app
    }

    /// Localized string by dotted key (e.g. `nav.library`); falls back to the key.
    pub fn t(&self, key: &str) -> String {
        self.strings
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    /// Localized string by dotted key; returns `fallback` when the key is missing.
    pub fn t_or(&self, key: &str, fallback: &str) -> String {
        self.strings
            .get(key)
            .cloned()
            .unwrap_or_else(|| fallback.to_string())
    }

    /// Localized toast message when the offline privacy preset/mode is applied.
    pub fn privacy_offline_applied_msg(&self) -> String {
        if cfg!(target_os = "android") {
            self.t_or(
                "toast.privacyOfflineAppliedAndroid",
                "Offline privacy preset applied: online translation, automatic speech and update checks are off.",
            )
        } else {
            self.t_or(
                "toast.privacyOfflineApplied",
                "Offline privacy preset applied: online translation, Edge TTS, automatic speech and update checks are off.",
            )
        }
    }

    pub fn reload_locale(&mut self) {
        self.strings = load_strings(&self.data.prefs.locale);
    }

    /// Try to persist a finished AI explanation into the entry's note
    /// (production `persistAiExplanationToNote`): silent append into an
    /// empty note, dedupe when the identical block is already present,
    /// `NeedsChoice` when the note has other content (the caller shows
    /// the Append/Replace/Cancel dialog via `show_ai_note_choice_dialog`).
    pub fn persist_ai_explanation(&mut self, lang: &str, key: &str, text: &str) -> AiNotePersist {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return AiNotePersist::Duplicate;
        }
        let marker = self.t("reader.aiNoteMarker");
        let mut new_note: Option<String> = None;
        let mut outcome = AiNotePersist::NotFound;
        if let Some(profile) = self.data.profiles.get_mut(lang) {
            if let Some(entry) = profile.vocab.get_mut(key) {
                if crate::model::note_has_ai_block(&entry.note, trimmed) {
                    outcome = AiNotePersist::Duplicate;
                } else if entry.note.trim().is_empty() {
                    new_note = Some(crate::model::apply_ai_note(
                        &entry.note,
                        &marker,
                        trimmed,
                        false,
                    ));
                    outcome = AiNotePersist::Written;
                } else {
                    outcome = AiNotePersist::NeedsChoice;
                }
            }
        }
        if let Some(note) = new_note {
            if let Some(entry) = self
                .data
                .profiles
                .get_mut(lang)
                .and_then(|profile| profile.vocab.get_mut(key))
            {
                entry.note = note;
                entry.updated_at = crate::model::now_iso();
            }
            self.save();
        }
        outcome
    }

    /// Apply the user's Append/Replace choice from
    /// `show_ai_note_choice_dialog`.
    pub fn apply_ai_note_choice(&mut self, lang: &str, key: &str, text: &str, replace: bool) {
        let marker = self.t("reader.aiNoteMarker");
        let mut new_note: Option<String> = None;
        if let Some(entry) = self
            .data
            .profiles
            .get_mut(lang)
            .and_then(|profile| profile.vocab.get_mut(key))
        {
            new_note = Some(crate::model::apply_ai_note(
                &entry.note.clone(),
                &marker,
                text,
                replace,
            ));
        }
        if let Some(note) = new_note {
            if let Some(entry) = self
                .data
                .profiles
                .get_mut(lang)
                .and_then(|profile| profile.vocab.get_mut(key))
            {
                entry.note = note;
                entry.updated_at = crate::model::now_iso();
            }
            self.save();
        }
    }

    /// Remove a rejected AI explanation block from an entry's note if present.
    pub fn dismiss_ai_explanation_from_note(&mut self, lang: &str, key: &str, text: &str) -> bool {
        let updated = self
            .data
            .profiles
            .get(lang)
            .and_then(|profile| profile.vocab.get(key))
            .and_then(|entry| crate::model::remove_ai_note_block(&entry.note, text));
        if let Some(new_note) = updated {
            if let Some(entry) = self
                .data
                .profiles
                .get_mut(lang)
                .and_then(|profile| profile.vocab.get_mut(key))
            {
                entry.note = new_note;
                entry.updated_at = crate::model::now_iso();
            }
            self.save();
            true
        } else {
            false
        }
    }

    /// Safe viewport rectangle excluding Android system bars, display cutout,
    /// soft keyboard (`ime_bottom`), and the Android IME accessory bar.
    pub(crate) fn modal_safe_rect(&self, ctx: &egui::Context) -> egui::Rect {
        let screen = ctx.content_rect();
        let (safe_top, safe_bot, safe_left, safe_right, ime_bot) = self.safe_insets;
        #[cfg(target_os = "android")]
        let bar_h = self.android_ime_bar_height;
        #[cfg(not(target_os = "android"))]
        let bar_h = 0.0_f32;
        let bottom = safe_bot.max(ime_bot) + bar_h;
        let min = egui::pos2(screen.min.x + safe_left, screen.min.y + safe_top);
        let max = egui::pos2(
            (screen.max.x - safe_right).max(min.x + 220.0),
            (screen.max.y - bottom).max(min.y + 180.0),
        );
        egui::Rect::from_min_max(min, max)
    }

    /// Anchor offset from `Align2::CENTER_CENTER` that centers a modal inside
    /// `modal_safe_rect` (above the Android keyboard and below the status bar).
    pub(crate) fn modal_center_offset(&self, ctx: &egui::Context) -> egui::Vec2 {
        self.modal_safe_rect(ctx).center() - ctx.content_rect().center()
    }

    /// True when `pos` lies inside the Android IME accessory bar (prevents
    /// modals with click-outside dismissal from closing when tapping Paste/Copy).
    pub(crate) fn is_in_ime_bar(&self, pos: egui::Pos2) -> bool {
        #[cfg(target_os = "android")]
        {
            return self
                .android_ime_bar_rect
                .is_some_and(|r| r.expand(4.0).contains(pos));
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = pos;
            false
        }
    }

    /// Stop active Reader media (desktop inline video + TTS + Android TTS effects).
    pub(crate) fn stop_reader_media(&mut self) {
        crate::video_player::stop();
        crate::views::reader::stop_tts(self);
    }

    /// Flush any pending debounced Reader saves (scroll position & word panel edits).
    pub(crate) fn flush_reader_debounced_saves(&mut self) {
        let mut need_vocab_rev = false;
        if self.reader.panel_save_due.take().is_some() {
            need_vocab_rev = true;
        }
        let had_scroll = self.reader.scroll_save_due.take().is_some();
        if need_vocab_rev {
            self.save();
        } else if had_scroll {
            self.save_without_vocab_rev();
        }
    }

    /// Modal Append/Replace/Cancel choice for a pending AI-note write
    /// (production `showChoiceDialog` in `ai-note-append.ts`). `pending`
    /// holds `(key, lang, text)`; it is cleared on any choice (Cancel
    /// writes nothing), and kept while the dialog is merely open.
    pub fn show_ai_note_choice_dialog(
        &mut self,
        ctx: &egui::Context,
        pending: &mut Option<(String, String, String)>,
    ) {
        let Some((key, lang, text)) = pending.clone() else {
            return;
        };
        let mut choice: Option<bool> = None;
        let mut cancelled = false;
        let safe = self.modal_safe_rect(ctx);
        let modal_w = (safe.width() - 32.0).clamp(240.0, 380.0);
        if let Some(resp) = egui::Window::new(self.t("reader.aiNoteChoiceTitle"))
            .id(egui::Id::unique("ai-note-choice-modal"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, self.modal_center_offset(ctx))
            .max_width(modal_w)
            .show(ctx, |ui| {
                ui.set_max_width(modal_w);
                ui.label(self.t("reader.aiNoteChoiceMessage"));
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(self.t("dialog.cancel")).clicked() {
                        cancelled = true;
                    }
                    if ui.button(self.t("reader.aiNoteReplace")).clicked() {
                        choice = Some(true);
                    }
                    if ui.button(self.t("reader.aiNoteAppend")).clicked() {
                        choice = Some(false);
                    }
                });
            })
        {
            bring_modal_to_front(ctx, resp.response.layer_id);
        }
        match choice {
            Some(replace) => {
                self.apply_ai_note_choice(&lang, &key, &text, replace);
                *pending = None;
            }
            None if cancelled => *pending = None,
            None => {}
        }
    }

    /// Start a background latest-release check (manual checks ignore
    /// the disable/privacy gates, like production `manual: true`).
    /// A manual request while a startup check is in flight upgrades
    /// that check to manual so the result is reported.
    pub fn start_update_check(&mut self, manual: bool) {
        if self.pending_update_check.is_some() {
            if manual {
                self.update_check_manual = true;
            }
            return;
        }
        self.update_check_manual = manual;
        let (tx, rx) = std::sync::mpsc::channel();
        self.pending_update_check = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(fetch_latest_release_tag());
        });
    }

    pub fn is_update_check_pending(&self) -> bool {
        self.pending_update_check.is_some()
    }

    /// Poll the pending update check once per frame. On a newer
    /// (non-skipped, unless manual) release, arms the update dialog;
    /// manual checks report up-to-date/failure via the status bar.
    /// Startup-check errors are logged only (production parity).
    fn poll_update_check(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.pending_update_check.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(latest)) => {
                let manual = self.update_check_manual;
                self.update_check_manual = false;
                let current = env!("CARGO_PKG_VERSION");
                let skipped_norm = normalize_release_version(&self.data.prefs.skipped_version);
                if !is_newer(&latest, current) {
                    if manual {
                        self.set_status(self.t("update.upToDate").replace("{current}", current));
                    }
                } else if !manual && !skipped_norm.is_empty() && skipped_norm == latest {
                    // Production: `if (!manual && skipped === latest) return`.
                } else {
                    self.update_available = Some(latest);
                }
            }
            Ok(Err(e)) => {
                let manual = self.update_check_manual;
                self.update_check_manual = false;
                eprintln!("update check failed: {e}");
                if manual {
                    self.set_status(self.t("update.checkFailed"));
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.pending_update_check = Some(rx);
                ctx.request_repaint_after_secs(0.2);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let manual = self.update_check_manual;
                self.update_check_manual = false;
                eprintln!("update check failed: worker stopped");
                if manual {
                    self.set_status(self.t("update.checkFailed"));
                }
            }
        }
    }

    /// Update-available dialog (production `#update-dialog`): Later,
    /// Skip this version, Don't remind me again, See what's new.
    /// Note the comparison is against this native crate's version
    /// (`CARGO_PKG_VERSION`), which may lag production releases.
    pub fn open_quick_translator(&mut self, prefill: Option<String>) {
        let from_lang = crate::model::effective_learning_language(&self.data.prefs);
        let to_lang = crate::views::reader::effective_translation_target(&self.data.prefs);
        let lang_changed = self.quick_translator.from_lang != from_lang
            || self.quick_translator.to_lang != to_lang;
        if lang_changed {
            self.quick_translator.output.clear();
            self.quick_translator.rx = None;
            self.quick_translator.busy = false;
            self.quick_translator.gen = self.quick_translator.gen.wrapping_add(1);
        }
        self.quick_translator.open = true;
        self.quick_translator.from_lang = from_lang;
        self.quick_translator.to_lang = to_lang;
        self.quick_translator.error = None;
        self.quick_translator.focus_input = true;
        if let Some(text) = prefill {
            let trimmed = text.trim().to_string();
            if !trimmed.is_empty() {
                self.quick_translator.input = trimmed;
                self.quick_translator.output.clear();
                self.trigger_quick_translate();
            }
        }
    }

    fn close_quick_translator(&mut self) {
        self.quick_translator.open = false;
        self.quick_translator.busy = false;
        self.quick_translator.rx = None;
        self.quick_translator.gen = self.quick_translator.gen.wrapping_add(1);
    }

    pub fn open_ocr_regen_modal(&mut self, text_id: &str, preferred_page: Option<u32>) {
        let Some(doc) = self.data.text(text_id).cloned() else {
            return;
        };
        if self.ocr_regen.busy {
            self.ocr_regen.open = true;
            return;
        }
        let seg_count = doc.content.split('\u{C}').count();
        let total_pages = if !doc.pdf_ocr_pages.is_empty() {
            doc.pdf_ocr_pages.len()
        } else {
            seg_count
        }
        .max(1) as u32;
        let page = preferred_page.unwrap_or(1).clamp(1, total_pages);
        let default_scope = if preferred_page.is_some() || total_pages == 1 {
            OcrRegenScope::SinglePage
        } else {
            OcrRegenScope::WholeBook
        };
        let default_quality = if preferred_page.is_some() {
            "high".to_string()
        } else {
            crate::model::normalize_ocr_quality(&self.data.prefs.ocr_quality).to_string()
        };
        self.ocr_regen.open = true;
        self.ocr_regen.text_id = doc.id;
        self.ocr_regen.book_title = doc.title;
        self.ocr_regen.total_pages = total_pages;
        self.ocr_regen.scope = default_scope;
        self.ocr_regen.page = page;
        self.ocr_regen.page_input = page.to_string();
        self.ocr_regen.quality = default_quality;
        self.ocr_regen.use_medium_model =
            crate::model::normalize_ocr_model_tier(&self.data.prefs.ocr_model_tier) == "medium";
        self.ocr_regen.correct_angle = self.data.prefs.ocr_angle;
        self.ocr_regen.use_layout = self.data.prefs.ocr_layout;
        self.ocr_regen.error = None;
    }

    fn start_ocr_regen(&mut self) {
        if self.ocr_regen.busy {
            return;
        }
        sync_ocr_runtime_prefs(&self.data.prefs);
        let text_id = self.ocr_regen.text_id.clone();
        let Some(doc) = self.data.text(&text_id).cloned() else {
            self.ocr_regen.error = Some(self.t_or("ocrRegen.bookNotFound", "Book not found."));
            return;
        };
        let lang = if doc.language.trim().is_empty() {
            self.current_lang()
        } else {
            doc.language.clone()
        };
        let pdf_path = {
            let trimmed = doc.source_path.trim();
            if trimmed.is_empty() {
                None
            } else {
                let pb = std::path::PathBuf::from(trimmed);
                pb.is_file().then_some(pb)
            }
        };
        let native_dir = self.store.path().parent().map(std::path::Path::to_path_buf);
        let fallback_images: Vec<Option<std::path::PathBuf>> = doc
            .pdf_ocr_pages
            .iter()
            .map(|p| {
                let name = p.image_name.trim();
                if name.is_empty() {
                    None
                } else {
                    native_dir
                        .as_deref()
                        .and_then(|d| crate::store::book_image_path(d, &doc.id, name))
                        .filter(|path| path.is_file())
                }
            })
            .collect();

        let quality = crate::model::normalize_ocr_quality(&self.ocr_regen.quality).to_string();
        let model_tier = if self.ocr_regen.use_medium_model {
            Some("medium".to_string())
        } else if cfg!(target_os = "android") {
            let pref_tier =
                crate::model::normalize_ocr_model_tier(&self.data.prefs.ocr_model_tier);
            if pref_tier == "medium" {
                Some("small".to_string())
            } else {
                Some(pref_tier.to_string())
            }
        } else {
            Some("small".to_string())
        };
        let overrides = crate::import_formats::OcrRegenOverrides {
            quality: Some(quality.clone()),
            model_tier,
            angle: Some(self.ocr_regen.correct_angle),
            layout: Some(self.ocr_regen.use_layout),
        };
        let scope = self.ocr_regen.scope;
        let page_1based = self.ocr_regen.page.clamp(1, self.ocr_regen.total_pages.max(1));

        let (tx, rx) = std::sync::mpsc::channel();
        self.ocr_regen.busy = true;
        self.ocr_regen.started_at = Some(std::time::Instant::now());
        self.ocr_regen.error = None;
        self.ocr_regen.rx = Some(rx);

        std::thread::spawn(move || {
            let outcome = match scope {
                OcrRegenScope::SinglePage => {
                    let page_idx = page_1based.saturating_sub(1) as usize;
                    let fallback = fallback_images.get(page_idx).and_then(|o| o.as_deref());
                    let result = crate::import_formats::pdf_ocr_single_page_with_overrides(
                        pdf_path.as_deref(),
                        fallback,
                        page_1based,
                        &lang,
                        &overrides,
                    );
                    OcrRegenJobResult::SinglePage {
                        text_id,
                        page_1based,
                        quality,
                        result,
                    }
                }
                OcrRegenScope::WholeBook => {
                    let result = crate::import_formats::pdf_ocr_regenerate_book_with_overrides(
                        pdf_path.as_deref(),
                        &fallback_images,
                        &lang,
                        &overrides,
                    );
                    OcrRegenJobResult::WholeBook {
                        text_id,
                        quality,
                        result,
                    }
                }
            };
            let _ = tx.send(outcome);
        });
    }

    fn poll_ocr_regen_worker(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.ocr_regen.rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(outcome) => {
                self.ocr_regen.busy = false;
                self.ocr_regen.started_at = None;
                self.ocr_regen.rx = None;
                let q_fast = self.t_or("settings.ocrQualityFast", "Fast");
                let q_bal = self.t_or("settings.ocrQualityBalanced", "Balanced");
                let q_high = self.t_or("settings.ocrQualityHigh", "High detail");
                let quality_label = |q: &str| match q {
                    "fast" => q_fast.as_str(),
                    "high" => q_high.as_str(),
                    _ => q_bal.as_str(),
                };
                match outcome {
                    OcrRegenJobResult::SinglePage {
                        text_id,
                        page_1based,
                        quality,
                        result,
                    } => match result {
                        Ok((mut new_page, engine)) => {
                            let idx = page_1based.saturating_sub(1) as usize;
                            let mut applied_meta: Option<(String, String)> = None;
                            if let Some(doc) = self.data.text_mut(&text_id) {
                                let mut segments: Vec<String> = doc
                                    .content
                                    .split('\u{C}')
                                    .map(|s| s.trim_matches('\n').to_string())
                                    .collect();
                                if segments.is_empty() {
                                    segments.push(String::new());
                                }
                                while segments.len() <= idx {
                                    segments.push(String::new());
                                }
                                if doc.pdf_ocr_pages.len() <= idx {
                                    let existing_len = doc.pdf_ocr_pages.len();
                                    for seg in segments.iter().take(idx + 1).skip(existing_len) {
                                        doc.pdf_ocr_pages.push(crate::model::PdfOcrPage {
                                            image_name: String::new(),
                                            width: 0.0,
                                            height: 0.0,
                                            text: seg.clone(),
                                            corrected_text: None,
                                            words: Vec::new(),
                                            lines: Vec::new(),
                                            bounds_version: String::new(),
                                        });
                                    }
                                }
                                let preserved_img = doc.pdf_ocr_pages[idx].image_name.clone();
                                new_page.image_name = preserved_img;
                                new_page.text =
                                    crate::import_formats::sanitize_pdf_page_text(&new_page.text);
                                new_page.corrected_text = None;
                                segments[idx] = new_page.text.trim().to_string();
                                doc.pdf_ocr_pages[idx] = new_page;
                                doc.content =
                                    segments.join(crate::import_formats::PDF_PAGE_SEPARATOR);
                                if !engine.is_empty() {
                                    doc.pdf_ocr_engine = engine;
                                }
                                doc.updated_at = crate::model::now_iso();
                                applied_meta = Some((doc.kind.clone(), doc.language.clone()));
                            }
                            if let Some((doc_kind, doc_lang)) = applied_meta {
                                self.store
                                    .invalidate_text_raw_cache(&text_id, &doc_kind, &doc_lang);
                                crate::views::reader::invalidate_book_images(&text_id);
                                if self.selected_text_id.as_deref() == Some(text_id.as_str()) {
                                    self.reader.clear_selection_and_caches();
                                    self.reader.pdf_page_override =
                                        Some((text_id.clone(), page_1based));
                                    self.reader.ocr_box_editor = None;
                                    self.reader.pdf_selected_word_ctx = None;
                                    self.reader.pdf_quick_edit_target = None;
                                    self.selected_word_key = None;
                                }
                                self.save();
                                self.ocr_regen.open = false;
                                self.ocr_regen.error = None;
                                let msg = self
                                    .t_or(
                                        "ocrRegen.donePage",
                                        "Regenerated OCR for page {page} ({quality}).",
                                    )
                                    .replace("{page}", &page_1based.to_string())
                                    .replace("{quality}", &quality_label(&quality));
                                self.set_status(msg);
                            }
                        }
                        Err(err) if err == "OCR cancelled." => {
                            self.ocr_regen.error = None;
                            let msg = self.t_or("ocrRegen.cancelled", "OCR regeneration cancelled.");
                            self.set_status(msg);
                        }
                        Err(err) => {
                            self.ocr_regen.error = Some(err.clone());
                            self.set_status(err);
                        }
                    },
                    OcrRegenJobResult::WholeBook {
                        text_id,
                        quality,
                        result,
                    } => match result {
                        Ok((new_content, mut new_pages, engine)) => {
                            let page_count = new_pages.len().max(1);
                            let mut applied_meta: Option<(String, String)> = None;
                            if let Some(doc) = self.data.text_mut(&text_id) {
                                for (i, page) in new_pages.iter_mut().enumerate() {
                                    page.text =
                                        crate::import_formats::sanitize_pdf_page_text(&page.text);
                                    if page.image_name.trim().is_empty() {
                                        if let Some(old) = doc.pdf_ocr_pages.get(i) {
                                            page.image_name = old.image_name.clone();
                                        }
                                    }
                                }
                                doc.content = new_content;
                                doc.pdf_ocr_pages = new_pages;
                                if !engine.is_empty() {
                                    doc.pdf_ocr_engine = engine;
                                }
                                doc.updated_at = crate::model::now_iso();
                                applied_meta = Some((doc.kind.clone(), doc.language.clone()));
                            }
                            if let Some((doc_kind, doc_lang)) = applied_meta {
                                self.store
                                    .invalidate_text_raw_cache(&text_id, &doc_kind, &doc_lang);
                                crate::views::reader::invalidate_book_images(&text_id);
                                if self.selected_text_id.as_deref() == Some(text_id.as_str()) {
                                    self.reader.clear_selection_and_caches();
                                    self.reader.ocr_box_editor = None;
                                    self.reader.pdf_selected_word_ctx = None;
                                    self.reader.pdf_quick_edit_target = None;
                                    self.selected_word_key = None;
                                }
                                self.save();
                                self.ocr_regen.open = false;
                                self.ocr_regen.error = None;
                                let msg = self
                                    .t_or(
                                        "ocrRegen.doneBook",
                                        "Regenerated OCR for all {pages} pages ({quality}).",
                                    )
                                    .replace("{pages}", &page_count.to_string())
                                    .replace("{quality}", &quality_label(&quality));
                                self.set_status(msg);
                            }
                        }
                        Err(err) if err == "OCR cancelled." => {
                            self.ocr_regen.error = None;
                            let msg = self.t_or("ocrRegen.cancelled", "OCR regeneration cancelled.");
                            self.set_status(msg);
                        }
                        Err(err) => {
                            self.ocr_regen.error = Some(err.clone());
                            self.set_status(err);
                        }
                    },
                }
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after_secs(0.15);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.ocr_regen.busy = false;
                self.ocr_regen.started_at = None;
                self.ocr_regen.rx = None;
            }
        }
    }

    fn show_ocr_regen_window(&mut self, ctx: &egui::Context) {
        let tokens = tokens_for(&self.data.prefs.theme);
        let safe = self.modal_safe_rect(ctx);
        let modal_w = (safe.width() - 32.0).clamp(260.0, 460.0);
        let title_str = self.t_or("ocrRegen.title", "Regenerate OCR");
        let scope_label = self.t_or("ocrRegen.scopeLabel", "Scope");
        let scope_page_lbl = self.t_or("ocrRegen.scopeSinglePage", "Single page");
        let scope_book_lbl = self.t_or("ocrRegen.scopeWholeBook", "Entire book");
        let page_label = self.t_or("ocrRegen.pageLabel", "Page");
        let quality_label = self.t_or("ocrRegen.qualityLabel", "OCR quality");
        let q_fast_lbl = self.t_or("settings.ocrPresetFast", "Fast");
        let q_bal_lbl = self.t_or("ocrRegen.qualityBalanced", "Balanced");
        let q_high_lbl = self.t_or("ocrRegen.qualityHigh", "High detail");
        let medium_lbl = self.t_or("ocrRegen.useMediumModel", "Use PP-OCRv6 Medium (high accuracy)");
        let angle_lbl = self.t_or("settings.ocrAngleLabel", "Correct rotated text lines");
        let layout_lbl = self.t_or(
            "settings.ocrLayoutLabel",
            "Advanced page layout (PP-DocLayoutV4)",
        );
        let hint_lbl = self.t_or(
            "ocrRegen.hint",
            "Re-runs OCR with the selected quality without changing your global Settings. Useful when a single page has difficult print or layout.",
        );
        let start_lbl = self.t_or("ocrRegen.startBtn", "Regenerate OCR");
        let cancel_lbl = self.t_or("editBook.cancel", "Cancel");
        let running_lbl = self.t_or("ocrRegen.running", "Running OCR… ({secs}s)");

        let has_medium_pack = {
            #[cfg(target_os = "android")]
            {
                crate::android_ocr::is_tier_pack_installed("v6_medium")
            }
            #[cfg(not(target_os = "android"))]
            {
                crate::desktop_ocr_models::is_pack_installed("v6_medium")
            }
        };
        #[cfg(not(target_os = "android"))]
        let has_layout_pack = crate::desktop_ocr_models::is_pack_installed("doclayout_v4");

        let mut win_open = true;
        let mut start_clicked = false;
        let mut cancel_clicked = false;

        let busy = self.ocr_regen.busy;
        let total_pages = self.ocr_regen.total_pages.max(1);
        let book_title = self.ocr_regen.book_title.clone();
        let elapsed_secs = self
            .ocr_regen
            .started_at
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);

        let pill_btn = |ui: &mut egui::Ui, label: &str, active: bool, enabled: bool| -> bool {
            let fill = if active {
                tokens.accent.gamma_multiply(0.22)
            } else {
                glass_control_fill(&tokens, false, false)
            };
            let stroke = if active {
                egui::Stroke::new(1.2, tokens.accent)
            } else {
                glass_control_stroke(&tokens, false, false)
            };
            let col = tokens.ink;
            ui.add_enabled(
                enabled,
                egui::Button::new(egui::RichText::new(label).size(13.0).strong().color(col))
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(egui::CornerRadius::same(8))
                    .min_size(egui::vec2(84.0, 32.0)),
            )
            .clicked()
        };

        if let Some(resp) = egui::Window::new(&title_str)
            .id(egui::Id::unique("ocr-regen-modal"))
            .open(&mut win_open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, self.modal_center_offset(ctx))
            .default_width(modal_w)
            .show(ctx, |ui| {
                ui.set_width((modal_w - 20.0).max(240.0));
                if !book_title.is_empty() {
                    ui.label(
                        egui::RichText::new(format!("{book_title} ({total_pages})"))
                            .strong()
                            .color(tokens.ink),
                    );
                    ui.add_space(6.0);
                }

                if total_pages > 1 {
                    ui.label(egui::RichText::new(&scope_label).small().color(tokens.muted));
                    ui.add_space(3.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                        if pill_btn(
                            ui,
                            &scope_page_lbl,
                            self.ocr_regen.scope == OcrRegenScope::SinglePage,
                            !busy,
                        ) {
                            self.ocr_regen.scope = OcrRegenScope::SinglePage;
                        }
                        if pill_btn(
                            ui,
                            &format!("{scope_book_lbl} ({total_pages})"),
                            self.ocr_regen.scope == OcrRegenScope::WholeBook,
                            !busy,
                        ) {
                            self.ocr_regen.scope = OcrRegenScope::WholeBook;
                        }
                    });
                    ui.add_space(6.0);

                    if self.ocr_regen.scope == OcrRegenScope::SinglePage {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(&page_label)
                                    .size(13.5)
                                    .color(tokens.ink),
                            );
                            if ui
                                .add_enabled(
                                    !busy && self.ocr_regen.page > 1,
                                    egui::Button::new("-").min_size(egui::vec2(30.0, 28.0)),
                                )
                                .clicked()
                            {
                                self.ocr_regen.page = self.ocr_regen.page.saturating_sub(1).max(1);
                                self.ocr_regen.page_input = self.ocr_regen.page.to_string();
                            }
                            let resp = ui.add_enabled(
                                !busy,
                                egui::TextEdit::singleline(&mut self.ocr_regen.page_input)
                                    .desired_width(54.0),
                            );
                            if resp.changed() {
                                if let Ok(p) = self.ocr_regen.page_input.trim().parse::<u32>() {
                                    self.ocr_regen.page = p.clamp(1, total_pages);
                                }
                            }
                            if resp.lost_focus() {
                                self.ocr_regen.page_input = self.ocr_regen.page.to_string();
                            }
                            if ui
                                .add_enabled(
                                    !busy && self.ocr_regen.page < total_pages,
                                    egui::Button::new("+").min_size(egui::vec2(30.0, 28.0)),
                                )
                                .clicked()
                            {
                                self.ocr_regen.page = (self.ocr_regen.page + 1).min(total_pages);
                                self.ocr_regen.page_input = self.ocr_regen.page.to_string();
                            }
                            ui.label(
                                egui::RichText::new(format!("/ {total_pages}"))
                                    .small()
                                    .color(tokens.muted),
                            );
                        });
                        ui.add_space(6.0);
                    }
                }

                ui.label(
                    egui::RichText::new(&quality_label)
                        .small()
                        .color(tokens.muted),
                );
                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                    for (code, lbl) in [
                        ("fast", q_fast_lbl.as_str()),
                        ("balanced", q_bal_lbl.as_str()),
                        ("high", q_high_lbl.as_str()),
                    ] {
                        if pill_btn(ui, lbl, self.ocr_regen.quality == code, !busy) {
                            self.ocr_regen.quality = code.to_string();
                        }
                    }
                });
                ui.add_space(6.0);

                if has_medium_pack {
                    ui.add_enabled(
                        !busy,
                        egui::Checkbox::new(&mut self.ocr_regen.use_medium_model, &medium_lbl),
                    );
                }
                #[cfg(not(target_os = "android"))]
                {
                    ui.add_enabled(
                        !busy,
                        egui::Checkbox::new(&mut self.ocr_regen.correct_angle, &angle_lbl),
                    );
                    if has_layout_pack {
                        ui.add_enabled(
                            !busy,
                            egui::Checkbox::new(&mut self.ocr_regen.use_layout, &layout_lbl),
                        );
                    }
                }
                #[cfg(target_os = "android")]
                {
                    let _ = (&angle_lbl, &layout_lbl);
                }

                ui.add_space(4.0);
                ui.label(egui::RichText::new(&hint_lbl).small().color(tokens.muted));

                if let Some(err) = self.ocr_regen.error.as_deref() {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(err).small().color(tokens.red));
                }

                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if busy {
                        ui.spinner();
                        ui.label(
                            egui::RichText::new(
                                running_lbl.replace("{secs}", &elapsed_secs.to_string()),
                            )
                            .small()
                            .color(tokens.muted),
                        );
                        if ui.button(&cancel_lbl).clicked() {
                            cancel_clicked = true;
                        }
                    } else {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(&start_lbl)
                                        .strong()
                                        .color(tokens.accent_ink),
                                )
                                .fill(tokens.accent),
                            )
                            .clicked()
                        {
                            start_clicked = true;
                        }
                        if ui.button(&cancel_lbl).clicked() {
                            cancel_clicked = true;
                        }
                    }
                });
            })
        {
            bring_modal_to_front(ctx, resp.response.layer_id);
        }

        if start_clicked {
            self.start_ocr_regen();
        } else if cancel_clicked {
            if self.ocr_regen.busy {
                crate::import_formats::cancel_active_ocr();
            } else {
                self.ocr_regen.open = false;
            }
        } else if !win_open {
            if self.ocr_regen.busy {
                crate::import_formats::cancel_active_ocr();
            }
            self.ocr_regen.open = false;
        }
    }

    fn trigger_quick_translate(&mut self) {
        if self.quick_translator.busy {
            return;
        }
        let text = self.quick_translator.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        let provider = self.data.prefs.translation_provider.clone();
        let deepl_key = self.data.prefs.deepl_api_key.clone();
        let lm_endpoint = self.data.prefs.lmstudio_endpoint.clone();
        let lm_model = self.data.prefs.lmstudio_model.clone();
        let src = self.quick_translator.from_lang.clone();
        let dst = self.quick_translator.to_lang.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.quick_translator.gen = self.quick_translator.gen.wrapping_add(1);
        self.quick_translator.busy = true;
        self.quick_translator.error = None;
        self.quick_translator.rx = Some(rx);
        std::thread::spawn(move || {
            let res = crate::views::reader::translate_text(
                &provider,
                &deepl_key,
                &lm_endpoint,
                &lm_model,
                &text,
                &src,
                &dst,
            );
            let _ = tx.send(res);
        });
    }

    fn show_quick_translator_window(&mut self, ctx: &egui::Context) {
        // Poll worker result.
        if let Some(rx) = &self.quick_translator.rx {
            match rx.try_recv() {
                Ok(Ok(translated)) => {
                    self.quick_translator.output = translated;
                    self.quick_translator.error = None;
                    self.quick_translator.busy = false;
                    self.quick_translator.rx = None;
                }
                Ok(Err(err)) => {
                    self.quick_translator.error = Some(err);
                    self.quick_translator.busy = false;
                    self.quick_translator.rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.quick_translator.busy = false;
                    self.quick_translator.rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(80));
                }
            }
        }
        let tokens = tokens_for(&self.data.prefs.theme);
        let mut open = self.quick_translator.open;
        let mut do_translate = false;
        let mut do_copy = false;
        let mut close_clicked = false;
        let from_badge = self.quick_translator.from_lang.to_ascii_uppercase();
        let to_badge = self.quick_translator.to_lang.to_ascii_uppercase();
        let safe = self.modal_safe_rect(ctx);
        let max_w = (safe.width() - 24.0).clamp(240.0, 440.0);
        let max_h = (safe.height() - 24.0).max(160.0);
        let qt_title = self.t_or("topbar.quickTranslator", "Quick Translator");
        let qt_placeholder = self.t_or("quickTranslator.placeholder", "Type a word or phrase…");
        let qt_translating = self.t_or("translator.translating", "Translating…");
        let qt_translate_btn = self.t_or("translator.translateBtn", "Translate");
        let qt_copy_btn = self.t_or("translator.copy", "Copy");
        let qt_close_btn = self.t_or("reader.close", "Close");
        if let Some(resp) = egui::Window::new(&qt_title)
            .id(egui::Id::unique("quick-translator-modal"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, self.modal_center_offset(ctx))
            .default_width(max_w)
            .max_width(max_w)
            .max_height(max_h)
            .show(ctx, |ui| {
                ui.set_width((max_w - 20.0).max(200.0));
                egui::ScrollArea::vertical()
                    .id_salt("quick-translator-scroll")
                    .max_height((max_h - 48.0).max(120.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("{from_badge} → {to_badge}"))
                                    .strong()
                                    .small()
                                    .color(tokens.accent),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    egui::RichText::new(&self.data.prefs.translation_provider)
                                        .small()
                                        .color(tokens.muted),
                                );
                            });
                        });
                        ui.add_space(6.0);
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.quick_translator.input)
                                .id(egui::Id::unique("quick-translator-input"))
                                .hint_text(&qt_placeholder)
                                .desired_width(f32::INFINITY),
                        );
                        if self.quick_translator.focus_input {
                            resp.request_focus();
                            self.quick_translator.focus_input = false;
                        }
                        if resp.lost_focus()
                            && !self.quick_translator.busy
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            do_translate = true;
                        }
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if self.quick_translator.busy {
                                ui.spinner();
                                ui.label(
                                    egui::RichText::new(&qt_translating)
                                        .small()
                                        .color(tokens.muted),
                                );
                            } else if ui.button(&qt_translate_btn).clicked() {
                                do_translate = true;
                            }
                            if !self.quick_translator.output.is_empty()
                                && ui.button(&qt_copy_btn).clicked()
                            {
                                do_copy = true;
                            }
                            if ui.button(&qt_close_btn).clicked() {
                                close_clicked = true;
                            }
                        });
                        if let Some(err) = &self.quick_translator.error {
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new(err).small().color(tokens.red));
                        }
                        if !self.quick_translator.output.is_empty() {
                            ui.add_space(8.0);
                            egui::Frame::new()
                                .fill(tokens.panel_strong)
                                .stroke(egui::Stroke::new(1.0, tokens.line))
                                .corner_radius(egui::CornerRadius::same(6))
                                .inner_margin(egui::Margin::same(10))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    let mut ro = self.quick_translator.output.as_str();
                                    ui.add(
                                        egui::TextEdit::multiline(&mut ro)
                                            .id(egui::Id::unique("quick-translator-output"))
                                            .desired_rows(3)
                                            .desired_width(f32::INFINITY),
                                    );
                                });
                        }
                    });
            })
        {
            bring_modal_to_front(ctx, resp.response.layer_id);
        }
        if !open || close_clicked {
            self.close_quick_translator();
            return;
        }
        if do_translate {
            self.trigger_quick_translate();
        }
        if do_copy {
            let copied = self.quick_translator.output.clone();
            ctx.copy_text(copied);
            self.set_status("Copied translation.");
        }
    }

    fn show_update_window(&mut self, ctx: &egui::Context) {
        let Some(latest) = self.update_available.clone() else {
            return;
        };
        let tokens = tokens_for(&self.data.prefs.theme);
        let current = env!("CARGO_PKG_VERSION");
        let message = self
            .t("update.message")
            .replace("{version}", &latest)
            .replace("{current}", current);
        let mut later = false;
        let mut skip = false;
        let mut disable = false;
        let mut open = false;
        let safe = self.modal_safe_rect(ctx);
        let update_modal_w = (safe.width() - 32.0).clamp(240.0, 340.0);
        if let Some(resp) = egui::Window::new(self.t("update.title"))
            .id(egui::Id::unique("update-available-modal"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, self.modal_center_offset(ctx))
            .default_width(update_modal_w + 20.0)
            .show(ctx, |ui| {
                ui.set_width(update_modal_w);
                ui.label(message);
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(self.t("update.dismiss")).clicked() {
                        later = true;
                    }
                    if ui.button(self.t("update.skipLabel")).clicked() {
                        skip = true;
                    }
                    if ui.button(self.t("update.disableUpdates")).clicked() {
                        disable = true;
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(self.t("update.openReleases"))
                                    .strong()
                                    .color(tokens.accent_ink),
                            )
                            .fill(tokens.accent),
                        )
                        .clicked()
                    {
                        open = true;
                    }
                });
            })
        {
            bring_modal_to_front(ctx, resp.response.layer_id);
        }
        if later {
            self.update_available = None;
        }
        if skip {
            self.data.prefs.skipped_version = latest.clone();
            self.save();
            self.update_available = None;
        }
        if disable {
            self.data.prefs.disable_update_check = true;
            self.save();
            self.update_available = None;
        }
        if open {
            crate::views::reader::open_url(RELEASES_URL);
            self.update_available = None;
        }
    }

    /// Pocket first-run language onboarding (production
    /// `renderLanguageOnboardingDialog` + `presentLanguageOnboarding`):
    /// choose the app locale and the learning-language profile once.
    /// Continue persists `languageOnboardingDone`; there is no cancel
    /// (production prevents dialog cancel the same way). Rendered only
    /// while `show_onboarding` (seeded in `new()` for Android).
    fn show_onboarding_window(&mut self, ctx: &egui::Context) {
        let tokens = tokens_for(&self.data.prefs.theme);
        let mut confirmed = false;
        let mut profile_codes: Vec<String> =
            LEARNING_LANGUAGES.iter().map(|s| s.to_string()).collect();
        for extra in self.data.profiles.keys() {
            if !profile_codes.iter().any(|c| c == extra) {
                profile_codes.push(extra.clone());
            }
        }
        let safe = self.modal_safe_rect(ctx);
        let max_w = (safe.width() - 28.0).clamp(240.0, 340.0);
        if let Some(resp) = egui::Window::new(self.t("onboarding.languageHeading"))
            .id(egui::Id::unique("onboarding-language-modal"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, self.modal_center_offset(ctx))
            .default_width(max_w)
            .show(ctx, |ui| {
                ui.set_width((max_w - 20.0).max(220.0));
                ui.label(
                    egui::RichText::new(self.t("onboarding.languageEyebrow"))
                        .small()
                        .strong()
                        .color(tokens.muted),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(self.t("onboarding.languageHeading"))
                        .size(20.0)
                        .strong()
                        .color(tokens.ink),
                );
                ui.add_space(4.0);
                ui.label(self.t("onboarding.languageCopy"));
                ui.add_space(12.0);
                ui.label(
                    egui::RichText::new(self.t("settings.interfaceLanguageTitle"))
                        .small()
                        .color(tokens.muted),
                );
                let cur_locale = self.onboarding_locale_draft.clone();
                egui::ComboBox::from_id_salt("onboarding-locale")
                    .selected_text(locale_display_name(&cur_locale))
                    .show_ui(ui, |ui| {
                        for code in SUPPORTED_LOCALES {
                            if ui
                                .selectable_label(cur_locale == *code, locale_display_name(code))
                                .clicked()
                            {
                                self.onboarding_locale_draft = (*code).to_string();
                            }
                        }
                    });
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(self.t("settings.learningLanguageTitle"))
                        .small()
                        .color(tokens.muted),
                );
                let cur_lang = self.onboarding_lang_draft.clone();
                egui::ComboBox::from_id_salt("onboarding-lang")
                    .selected_text(locale_display_name(&cur_lang))
                    .show_ui(ui, |ui| {
                        for code in &profile_codes {
                            if ui
                                .selectable_label(&cur_lang == code, locale_display_name(code))
                                .clicked()
                            {
                                self.onboarding_lang_draft = code.clone();
                            }
                        }
                    });
                ui.add_space(16.0);
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(self.t("onboarding.continue"))
                                .strong()
                                .color(tokens.accent_ink),
                        )
                        .fill(tokens.accent)
                        .min_size(egui::vec2(140.0, 38.0)),
                    )
                    .clicked()
                {
                    confirmed = true;
                }
            })
        {
            bring_modal_to_front(ctx, resp.response.layer_id);
        }
        if confirmed {
            self.data.prefs.locale = self.onboarding_locale_draft.clone();
            self.reload_locale();
            let code = self.onboarding_lang_draft.trim().to_lowercase();
            if !code.is_empty() {
                self.switch_learning_language(&code);
            }
            self.data.prefs.language_onboarding_done = true;
            self.show_onboarding = false;
            self.save();
        }
    }

    /// Returns `true` when any modal window is currently open across the app
    /// or the active view, so floating chrome/sheets drop behind modals and
    /// stop stealing clicks.
    pub fn any_modal_open(&self) -> bool {
        self.show_onboarding
            || self.update_available.is_some()
            || self.quick_translator.open
            || self.ocr_regen.open
            || (self.view == View::Reader
                && (self.reader.bookmarks_modal_open
                    || self.reader.edit_modal_open
                    || self.reader.delete_confirm_open
                    || self.reader.ocr_correction_open
                    || self.reader.ocr_box_editor.is_some()
                    || self.reader.image_picker_open
                    || self.reader.ai_note_choice.is_some()))
            || (self.view == View::Flashcards
                && (self.flashcards.image_picker_open
                    || self.flashcards.ai_note_choice.is_some()))
            || (self.view == View::Library && crate::views::library::has_open_modal())
            || (self.view == View::Vocabulary && crate::views::vocab::has_open_modal())
    }

    pub fn current_lang(&self) -> String {
        self.data.current_lang()
    }

    pub fn bump_data_rev(&mut self) {
        self.data_rev = self.data_rev.wrapping_add(1).max(1);
    }

    pub fn is_session_added(&self, lang: &str, key: &str) -> bool {
        !self.initial_vocab_keys.contains(&(lang.to_string(), key.to_string()))
    }

    /// Switch active learning profile while persisting/restoring per-profile
    /// dictionary URL & mode (matching classic `preferences.ts`).
    pub fn switch_learning_language(&mut self, next_lang: &str) {
        let prev_lang = self.current_lang();
        if next_lang == prev_lang {
            return;
        }
        let cur_url = self.data.prefs.dictionary_url.clone();
        let cur_mode = self.data.prefs.dictionary_mode.clone();
        let cur_target = self.data.prefs.translation_target_language.clone();
        let cur_yg = self.data.prefs.youglish_mode.clone();
        if let Some(prev) = self.data.profiles.get_mut(&prev_lang) {
            if !cur_url.trim().is_empty() {
                prev.dictionary_url = cur_url;
            }
            if !cur_mode.trim().is_empty() {
                prev.dictionary_mode = cur_mode;
            }
            if !cur_target.trim().is_empty() {
                prev.translation_target_language = cur_target;
            }
            if !cur_yg.trim().is_empty() {
                prev.youglish_mode = cur_yg;
            }
        }
        self.data
            .ensure_profile(next_lang, locale_display_name(next_lang));
        self.data.prefs.learning_language = next_lang.to_string();
        let (next_url, next_mode, next_target, next_yg) = self
            .data
            .profiles
            .get(next_lang)
            .map(|p| {
                (
                    p.dictionary_url.clone(),
                    p.dictionary_mode.clone(),
                    p.translation_target_language.clone(),
                    p.youglish_mode.clone(),
                )
            })
            .unwrap_or_default();
        self.data.prefs.dictionary_url = if next_url.trim().is_empty() {
            crate::model::default_dictionary_url(next_lang).to_string()
        } else {
            next_url
        };
        if !next_mode.trim().is_empty() {
            self.data.prefs.dictionary_mode = next_mode;
        }
        if !next_target.trim().is_empty() {
            self.data.prefs.translation_target_language = next_target;
        }
        if !next_yg.trim().is_empty() {
            self.data.prefs.youglish_mode = next_yg;
        }
        self.notify_data_replaced();
        self.save();
        let msg = self
            .t("toast.learningLanguageChanged")
            .replace("{lang}", locale_display_name(next_lang));
        self.set_status(if msg == "toast.learningLanguageChanged" {
            format!("Learning language: {}", locale_display_name(next_lang))
        } else {
            msg
        });
    }

    pub fn reload_from_disk(&mut self) {
        self.store.flush();
        match self.store.load() {
            Ok(data) => {
                self.data = data;
                sync_ocr_runtime_prefs(&self.data.prefs);
                self.ui_state = self.store.load_ui_state();
                crate::views::settings::clear_all_drafts();
                self.load_error = None;
                self.reload_locale();
                self.initial_vocab_keys = snapshot_vocab_keys(&self.data);
                self.notify_data_replaced();
                let msg = self.t_or("toast.reloaded", "Data reloaded");
                self.set_status(msg);
            }
            Err(e) => {
                self.set_status(format!("Reload failed: {e}"));
            }
        }
    }

    pub fn notify_data_replaced(&mut self) {
        self.reset_epoch = self.reset_epoch.wrapping_add(1).max(1);
        self.bump_data_rev();
        sync_ocr_runtime_prefs(&self.data.prefs);
        crate::views::settings::clear_all_drafts();
        self.selected_word_key = None;
        self.reader.clear_selection_and_caches();
        self.flashcards = FlashcardState::default();
        self.topbar_counts_cache = None;
        self.initial_vocab_keys = snapshot_vocab_keys(&self.data);
        let lang = self.current_lang();
        self.selected_text_id = resolve_selected_text_for_lang(&self.data, &lang);
    }

    pub fn save(&mut self) {
        if self.load_error.is_some() {
            return;
        }
        self.bump_data_rev();
        match self.store.save(&self.data) {
            Ok(()) => {}
            Err(e) => self.set_status(format!("Save failed: {e}")),
        }
    }

    pub fn save_without_vocab_rev(&mut self) {
        if self.load_error.is_some() {
            return;
        }
        match self.store.save(&self.data) {
            Ok(()) => {}
            Err(e) => self.set_status(format!("Save failed: {e}")),
        }
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some(msg.into());
        self.status_at = Some(std::time::Instant::now());
    }

    pub fn goto(&mut self, view: View) {
        if view != self.view && (view == View::Flashcards || self.view == View::Flashcards) {
            self.flashcards.revealed = false;
            self.flashcards.last_card_rect = None;
        }
        if view != View::Reader {
            self.flush_reader_debounced_saves();
            self.stop_reader_media();
        }
        self.view = view;
    }

    fn cycle_theme(&mut self) {
        let names = theme_names();
        let cur = names
            .iter()
            .position(|n| *n == self.data.prefs.theme)
            .unwrap_or(0);
        let next = names[(cur + 1) % names.len()];
        self.data.prefs.theme = next.to_string();
        self.last_applied_theme = None;
        self.save();
        let label = theme_display_name(self, next);
        let msg = self
            .t_or("toast.themeChanged", "Theme: {name}")
            .replace("{name}", &label);
        self.set_status(msg);
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // Universal Ctrl+E (AI explain), Ctrl+Shift+M / Alt+Q (Quick Translator), and Ctrl+Shift+T (theme).
        let (ai_explain_key, quick_tx_key, alt_q_key, esc_key, cycle_theme_key) = ctx.input(|i| {
            let cmd = i.modifiers.ctrl || i.modifiers.mac_cmd || i.modifiers.command;
            let ai = cmd && !i.modifiers.alt && !i.modifiers.shift && i.key_pressed(egui::Key::E);
            let qtx = cmd && i.modifiers.shift && !i.modifiers.alt && i.key_pressed(egui::Key::M);
            let alt_q =
                i.modifiers.alt && !cmd && !i.modifiers.shift && i.key_pressed(egui::Key::Q);
            let esc = i.key_pressed(egui::Key::Escape);
            let theme_k = cmd && i.modifiers.shift && !i.modifiers.alt && i.key_pressed(egui::Key::T);
            (ai, qtx, alt_q, esc, theme_k)
        });
        if quick_tx_key
            || (alt_q_key && (self.quick_translator.open || !ctx.egui_wants_keyboard_input()))
        {
            if self.quick_translator.open {
                self.close_quick_translator();
            } else {
                self.open_quick_translator(None);
            }
            return;
        }
        if esc_key && self.quick_translator.open {
            self.close_quick_translator();
            return;
        }
        if esc_key && self.ocr_regen.open && !self.ocr_regen.busy {
            self.ocr_regen.open = false;
            return;
        }
        if ai_explain_key {
            let modal_blocking_ai = self.quick_translator.open
                || self.ocr_regen.open
                || self.update_available.is_some()
                || self.show_onboarding
                || self.reader.bookmarks_modal_open
                || self.reader.edit_modal_open
                || self.reader.delete_confirm_open
                || self.reader.ocr_correction_open
                || self.reader.ocr_box_editor.is_some()
                || self.reader.image_picker_open
                || self.reader.ai_note_choice.is_some()
                || self.flashcards.image_picker_open
                || self.flashcards.ai_note_choice.is_some();
            if !modal_blocking_ai {
                self.global_ai_explain_requested = true;
            }
            return;
        }
        if cycle_theme_key {
            self.cycle_theme();
            return;
        }
        // Ignore AltGr (Ctrl+Alt on European keyboards, e.g. Polish `ś` = AltGr+S,
        // German `}` = AltGr+0) and avoid stealing keys while typing in text inputs.
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if !cfg!(target_os = "android") {
            let (sidebar_toggle_key, topbar_toggle_key, f11_key) = ctx.input(|i| {
                let cmd = i.modifiers.ctrl || i.modifiers.mac_cmd || i.modifiers.command;
                let toggle_sb = (cmd
                    && !i.modifiers.alt
                    && !i.modifiers.shift
                    && i.key_pressed(egui::Key::Backslash))
                    || (cmd
                        && i.modifiers.shift
                        && !i.modifiers.alt
                        && i.key_pressed(egui::Key::B));
                let toggle_tb = cmd
                    && i.modifiers.shift
                    && !i.modifiers.alt
                    && i.key_pressed(egui::Key::H);
                let f11 = !cmd && !i.modifiers.alt && !i.modifiers.shift && i.key_pressed(egui::Key::F11);
                (toggle_sb, toggle_tb, f11)
            });
            if sidebar_toggle_key {
                if self.view == View::Reader && self.data.prefs.reader_focus_mode {
                    self.data.prefs.reader_focus_mode = false;
                    self.ui_state.sidebar_collapsed = false;
                    self.runtime_sidebar_override = Some(false);
                    self.save_without_vocab_rev();
                    self.store.save_ui_state(&self.ui_state);
                    let msg = self.t("toast.exitedFocusMode");
                    self.set_status(msg);
                } else if self.last_narrow_desktop == Some(true) {
                    let cur = self.runtime_sidebar_override.unwrap_or(true);
                    self.runtime_sidebar_override = Some(!cur);
                } else {
                    self.ui_state.sidebar_collapsed = !self.ui_state.sidebar_collapsed;
                    self.store.save_ui_state(&self.ui_state);
                }
                return;
            }
            if topbar_toggle_key {
                if self.view == View::Reader && self.data.prefs.reader_focus_mode {
                    self.data.prefs.reader_focus_mode = false;
                    self.ui_state.topbar_collapsed = false;
                    self.save_without_vocab_rev();
                    self.store.save_ui_state(&self.ui_state);
                    let msg = self.t("toast.exitedFocusMode");
                    self.set_status(msg);
                } else {
                    self.ui_state.topbar_collapsed = !self.ui_state.topbar_collapsed;
                    self.store.save_ui_state(&self.ui_state);
                }
                return;
            }
            if f11_key {
                if self.view == View::Reader {
                    self.data.prefs.reader_focus_mode = !self.data.prefs.reader_focus_mode;
                    if !self.data.prefs.reader_focus_mode {
                        self.ui_state.sidebar_collapsed = false;
                        self.runtime_sidebar_override = Some(false);
                        self.store.save_ui_state(&self.ui_state);
                        let msg = self.t("toast.exitedFocusMode");
                        self.set_status(msg);
                    }
                    self.save_without_vocab_rev();
                } else if self.last_narrow_desktop == Some(true) {
                    let cur = self.runtime_sidebar_override.unwrap_or(true);
                    self.runtime_sidebar_override = Some(!cur);
                } else {
                    self.ui_state.sidebar_collapsed = !self.ui_state.sidebar_collapsed;
                    self.store.save_ui_state(&self.ui_state);
                }
                return;
            }
            let reader_modal_open = self.reader.bookmarks_modal_open
                || self.reader.edit_modal_open
                || self.reader.delete_confirm_open
                || self.reader.ocr_correction_open
                || self.reader.ocr_box_editor.is_some()
                || self.reader.image_picker_open
                || self.reader.ai_note_choice.is_some();
            if esc_key
                && self.view == View::Reader
                && self.data.prefs.reader_focus_mode
                && !self.reader.find_open
                && !reader_modal_open
                && self.selected_word_key.is_none()
                && self.reader.transient_range.is_none()
            {
                self.data.prefs.reader_focus_mode = false;
                self.ui_state.sidebar_collapsed = false;
                self.save_without_vocab_rev();
                self.store.save_ui_state(&self.ui_state);
                let msg = self.t("toast.exitedFocusMode");
                    self.set_status(msg);
                return;
            }
        }
        let (reload_key, scale_delta) = ctx.input(|i| {
            let cmd = i.modifiers.ctrl || i.modifiers.mac_cmd || i.modifiers.command;
            let f5 = !cmd && !i.modifiers.alt && i.key_pressed(egui::Key::F5);
            let scale = if cmd && i.modifiers.alt && !i.modifiers.shift {
                if i.key_pressed(egui::Key::Equals) || i.key_pressed(egui::Key::Plus) {
                    Some(5.0_f64)
                } else if i.key_pressed(egui::Key::Minus) {
                    Some(-5.0_f64)
                } else if i.key_pressed(egui::Key::Num0) {
                    Some(0.0_f64)
                } else {
                    None
                }
            } else {
                None
            };
            (f5, scale)
        });
        if reload_key {
            self.reload_from_disk();
            return;
        }
        if let Some(delta) = scale_delta {
            let max_scale = max_ui_scale();
            let next = if delta == 0.0 {
                100.0
            } else {
                (self.data.prefs.ui_scale + delta).clamp(80.0, max_scale)
            };
            if (next - self.data.prefs.ui_scale).abs() > 0.01 {
                self.data.prefs.ui_scale = next;
                self.save_without_vocab_rev();
                self.set_status(format!("UI scale: {:.0}%", next));
            }
            return;
        }
        let (target_view, help_pressed) = ctx.input(|i| {
            let pure_alt = i.modifiers.alt && !i.modifiers.ctrl && !i.modifiers.mac_cmd && !i.modifiers.command;
            let help = pure_alt
                && (i.key_pressed(egui::Key::Questionmark)
                    || (i.modifiers.shift && i.key_pressed(egui::Key::Slash)));
            let v = if !pure_alt {
                None
            } else if i.key_pressed(egui::Key::B) {
                Some(View::Library)
            } else if i.key_pressed(egui::Key::R) {
                Some(View::Reader)
            } else if i.key_pressed(egui::Key::V) {
                Some(View::Vocabulary)
            } else if i.key_pressed(egui::Key::F) {
                Some(View::Flashcards)
            } else if i.key_pressed(egui::Key::G) {
                Some(View::Graphs)
            } else if i.key_pressed(egui::Key::T) {
                Some(View::Translator)
            } else if i.key_pressed(egui::Key::D) {
                Some(View::Discover)
            } else if i.key_pressed(egui::Key::Y) {
                Some(View::Export)
            } else if i.key_pressed(egui::Key::S) {
                Some(View::Settings)
            } else {
                None
            };
            (v, help)
        });
        if help_pressed {
            self.goto(View::Help);
        } else if let Some(v) = target_view {
            if v == View::Reader && self.selected_text_id.is_none() {
                let lang = self.current_lang();
                self.selected_text_id = resolve_selected_text_for_lang(&self.data, &lang);
            }
            self.goto(v);
        }
    }

    fn topbar_vocab_counts(&mut self) -> (usize, usize, usize, usize) {
        let cur_lang = self.current_lang();
        match &self.topbar_counts_cache {
            Some((cached_lang, cached_rev, w, k, l, n))
                if cached_lang == &cur_lang && *cached_rev == self.data_rev =>
            {
                (*w, *k, *l, *n)
            }
            _ => {
                let computed = match self.data.profiles.get(&cur_lang) {
                    Some(p) => {
                        let mut known = 0usize;
                        let mut learning = 0usize;
                        let mut non_ignored = 0usize;
                        let mut session_added = 0usize;
                        for (k, w) in &p.vocab {
                            if w.status != crate::model::VocabStatus::Ignored {
                                non_ignored += 1;
                            }
                            if self.is_session_added(&cur_lang, k) {
                                session_added += 1;
                            }
                            match w.status.as_str() {
                                "known" => known += 1,
                                "learning" => learning += 1,
                                _ => {}
                            }
                        }
                        (non_ignored, known, learning, session_added)
                    }
                    None => (0, 0, 0, 0),
                };
                self.topbar_counts_cache = Some((
                    cur_lang,
                    self.data_rev,
                    computed.0,
                    computed.1,
                    computed.2,
                    computed.3,
                ));
                computed
            }
        }
    }

    fn view_eyebrow_text(&self) -> String {
        let key = self.view.eyebrow_key();
        let fallback = match self.view {
            View::Library => "CATALOGUE",
            View::Reader => "READING",
            View::Translator => "TRANSLATOR",
            View::Discover => "DISCOVER",
            View::Vocabulary => "VOCABULARY",
            View::Flashcards => "REVIEW",
            View::Graphs => "PROGRESS",
            View::Export => "EXPORT",
            View::Settings => "SETTINGS",
            View::Help => "HELP",
        };
        self.t_or(key, fallback).to_uppercase()
    }

    /// Sidebar content shared by the desktop panel and the compact
    /// (Pocket) overlay drawer: title, language row, nav rows, and (on desktop
    /// when the topbar is collapsed) the relocated section/stats footer card.
    /// `compact` is passed in because the nav-click handler closes the
    /// drawer only in the compact layout (the available width inside a
    /// panel/area cannot be used to derive it).
    fn sidebar_content(
        &mut self,
        ui: &mut egui::Ui,
        tokens: &ThemeTokens,
        compact: bool,
        footer_t: f32,
        min_content_h: f32,
    ) {
        ui.vertical(|ui| {
            let top_y = ui.cursor().top();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 9.0;
                if let Some(tex) = app_brand_icon_texture(ui.ctx()) {
                    ui.add(
                        egui::Image::new(egui::load::SizedTexture::new(
                            tex.id(),
                            egui::vec2(26.0, 26.0),
                        ))
                        .fit_to_exact_size(egui::vec2(26.0, 26.0)),
                    );
                }
                ui.label(
                    egui::RichText::new(self.t("app.title"))
                        .strong()
                        .font(crate::app::heading_font(17.0, &self.data.prefs.theme))
                        .size(17.0)
                        .color(tokens.sidebar_ink),
                );
            });
            ui.add_space(6.0);
            // Language row: clickable native (interface lang) -> learning lang flags.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let lang = self.current_lang();
                let flag_size = egui::vec2(28.0, 20.0);

                // Left flag: interface language (all 10 locales).
                let (locale_rect, locale_resp) =
                    ui.allocate_exact_size(flag_size, egui::Sense::click());
                paint_flag(ui.painter(), locale_rect, &self.data.prefs.locale);
                if locale_resp.hovered() {
                    ui.painter().rect_stroke(
                        locale_rect.expand(2.0),
                        egui::CornerRadius::same(3),
                        egui::Stroke::new(1.5, tokens.accent),
                        egui::StrokeKind::Outside,
                    );
                }
                let locale_resp = locale_resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(self.t("settings.interfaceLanguageTitle"));
                let mut picked_locale: Option<String> = None;
                egui::Popup::menu(&locale_resp).show(|ui| {
                    ui.set_min_width(180.0);
                    for code in SUPPORTED_LOCALES {
                        let is_cur = self.data.prefs.locale == *code;
                        ui.horizontal(|ui| {
                            let (r, _) = ui
                                .allocate_exact_size(egui::vec2(20.0, 14.0), egui::Sense::hover());
                            paint_flag(ui.painter(), r, code);
                            if ui
                                .selectable_label(is_cur, locale_display_name(code))
                                .clicked()
                            {
                                picked_locale = Some((*code).to_string());
                            }
                        });
                    }
                });
                if let Some(code) = picked_locale {
                    if code != self.data.prefs.locale {
                        self.data.prefs.locale = code.clone();
                        self.reload_locale();
                        self.save();
                        let msg = self
                            .t("toast.languageChanged")
                            .replace("{name}", locale_display_name(&code));
                        self.set_status(if msg == "toast.languageChanged" {
                            format!("Interface language: {}", locale_display_name(&code))
                        } else {
                            msg
                        });
                    }
                }

                crate::svg_assets::inline_icon(
                    ui,
                    14.0,
                    crate::svg_assets::UiIcon::ArrowRight,
                    tokens.muted,
                );

                // Right flag: learning language / profile (all 13 languages + custom profiles).
                let (learn_rect, learn_resp) =
                    ui.allocate_exact_size(flag_size, egui::Sense::click());
                paint_flag(ui.painter(), learn_rect, &lang);
                if learn_resp.hovered() {
                    ui.painter().rect_stroke(
                        learn_rect.expand(2.0),
                        egui::CornerRadius::same(3),
                        egui::Stroke::new(1.5, tokens.accent),
                        egui::StrokeKind::Outside,
                    );
                }
                let learn_resp = learn_resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(self.t("settings.learningLanguageTitle"));
                let mut learn_codes: Vec<String> = LEARNING_LANGUAGES
                    .iter()
                    .map(|c| (*c).to_string())
                    .collect();
                for extra in self.data.profiles.keys() {
                    if !learn_codes.contains(extra) {
                        learn_codes.push(extra.clone());
                    }
                }
                let mut picked_lang: Option<String> = None;
                egui::Popup::menu(&learn_resp).show(|ui| {
                    ui.set_min_width(190.0);
                    egui::ScrollArea::vertical()
                        .id_salt("sidebar-learning-langs")
                        .max_height(520.0)
                        .show(ui, |ui| {
                            for code in &learn_codes {
                                let is_cur = &lang == code;
                                ui.horizontal(|ui| {
                                    let (r, _) = ui.allocate_exact_size(
                                        egui::vec2(20.0, 14.0),
                                        egui::Sense::hover(),
                                    );
                                    paint_flag(ui.painter(), r, code);
                                    if ui
                                        .selectable_label(is_cur, locale_display_name(code))
                                        .clicked()
                                    {
                                        picked_lang = Some(code.clone());
                                    }
                                });
                            }
                        });
                });
                if let Some(code) = picked_lang {
                    if code != lang {
                        self.switch_learning_language(&code);
                    }
                }
            });
            ui.add_space(14.0);
            let active_bg_slot = ui.painter().add(egui::Shape::Noop);
            let active_bar_slot = ui.painter().add(egui::Shape::Noop);
            let mut selected_rect: Option<egui::Rect> = None;
            for view in View::all() {
                let selected = self.view == view;
                let (rect, response) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 42.0),
                    egui::Sense::click(),
                );
                let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                let h_t = crate::anim::hover_t(
                    ui.ctx(),
                    ui.scope_id().with(("nav-row-hover", view as u8)),
                    response.hovered(),
                );
                let painter = ui.painter().clone();
                if selected {
                    selected_rect = Some(rect);
                } else if h_t > 0.005 {
                    painter.rect_filled(
                        rect,
                        egui::CornerRadius::same(6),
                        tokens.sidebar_active.gamma_multiply(0.45 * h_t),
                    );
                }
                let ink_color = if selected {
                    tokens.sidebar_ink
                } else {
                    crate::anim::lerp_color(
                        tokens.sidebar_ink.gamma_multiply(0.90),
                        tokens.sidebar_ink,
                        h_t,
                    )
                };
                // 20px panel padding + ~6px to the center of the 30px icon
                // column (production sidebar metrics).
                paint_nav_icon(
                    &painter,
                    rect.min + egui::vec2(26.0, 21.0),
                    view,
                    ink_color,
                );
                let nav_font = if selected {
                    crate::app::semibold_font(15.0, &self.data.prefs.theme)
                } else {
                    egui::FontId::proportional(15.0)
                };
                painter.text(
                    rect.min + egui::vec2(52.0, 21.0),
                    egui::Align2::LEFT_CENTER,
                    self.t(view.i18n_key()),
                    nav_font,
                    ink_color,
                );
                if !compact && !cfg!(target_os = "android") {
                    // Shortcut chip: translucent rounded rect sized to the text,
                    // right-aligned with an 8px inset (production .shortcut-badge).
                    let chip_galley = painter.layout_no_wrap(
                        view.shortcut().to_string(),
                        egui::FontId::proportional(10.0),
                        tokens.muted,
                    );
                    let chip_width = chip_galley.size().x + 16.0;
                    let chip_rect = egui::Rect::from_min_max(
                        egui::pos2(rect.right() - 8.0 - chip_width, rect.center().y - 9.0),
                        egui::pos2(rect.right() - 8.0, rect.center().y + 9.0),
                    );
                    painter.rect_filled(
                        chip_rect,
                        egui::CornerRadius::same(if tokens.glass { 5 } else { 4 }),
                        if tokens.glass {
                            glass_keycap_fill(tokens)
                        } else {
                            egui::Color32::from_white_alpha(26)
                        },
                    );
                    if tokens.glass {
                        painter.rect_stroke(
                            chip_rect,
                            egui::CornerRadius::same(5),
                            glass_card_stroke(tokens),
                            egui::StrokeKind::Inside,
                        );
                    }
                    painter.text(
                        chip_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        view.shortcut(),
                        egui::FontId::proportional(10.0),
                        tokens.muted,
                    );
                }
                if response.clicked() {
                    if view == View::Reader && self.selected_text_id.is_none() {
                        let lang = self.current_lang();
                        self.selected_text_id = resolve_selected_text_for_lang(&self.data, &lang);
                    }
                    self.goto(view);
                    if self.sidebar_open {
                        self.sidebar_open = false;
                        self.gestures.suppress_clicks(0.18);
                    }
                }
                if view == View::Translator {
                    // Quick Translator indented sub-tab directly under Translator:
                    // uses smaller typography and fits within the fixed sidebar width.
                    let translator_bottom = rect.max.y;
                    let qt_label = self.t_or("topbar.quickTranslator", "Quick Translator");
                    let qt_open = self.quick_translator.open;
                    let sub_h = if compact { 36.0 } else { 30.0 };
                    // Tighten gap under Translator from default 10px to 4px so the
                    // sub-tab visually groups with its parent tab.
                    let target_top = translator_bottom + 4.0;
                    let cur_top = ui.cursor().top();
                    if cur_top > target_top {
                        ui.add_space(target_top - cur_top);
                    }
                    let (row_rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), sub_h),
                        egui::Sense::hover(),
                    );
                    let sub_indent = 34.0_f32;
                    let sub_rect = egui::Rect::from_min_max(
                        egui::pos2(row_rect.min.x + sub_indent, row_rect.min.y),
                        row_rect.max,
                    );
                    let qt_resp = ui
                        .interact(
                            sub_rect,
                            ui.scope_id().with("nav-quick-translator"),
                            egui::Sense::click(),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    let qt_resp = if !cfg!(target_os = "android") {
                        qt_resp.on_hover_text(format!("{qt_label} (Alt+Q)"))
                    } else {
                        qt_resp
                    };
                    let qt_h = crate::anim::hover_t(
                        ui.ctx(),
                        ui.scope_id().with("nav-quick-translator-hover"),
                        qt_resp.hovered(),
                    );
                    let painter = ui.painter().clone();
                    // Subtle tree branch connector aligned under Translator's icon.
                    let branch_x = row_rect.min.x + 26.0;
                    let branch_color = if qt_open {
                        tokens.accent.gamma_multiply(0.65)
                    } else {
                        tokens.sidebar_ink.gamma_multiply(0.24)
                    };
                    let branch_stroke = egui::Stroke::new(1.25, branch_color);
                    painter.line_segment(
                        [
                            egui::pos2(branch_x, translator_bottom),
                            egui::pos2(branch_x, sub_rect.center().y),
                        ],
                        branch_stroke,
                    );
                    painter.line_segment(
                        [
                            egui::pos2(branch_x, sub_rect.center().y),
                            egui::pos2(sub_rect.min.x - 2.0, sub_rect.center().y),
                        ],
                        branch_stroke,
                    );
                    let sub_radius = egui::CornerRadius::same(if tokens.glass { 7 } else { 5 });
                    if qt_open {
                        let open_border = if tokens.glass {
                            egui::Color32::from_rgba_unmultiplied(130, 220, 255, 115)
                        } else {
                            egui::Color32::from_white_alpha(48)
                        };
                        painter.rect_filled(
                            sub_rect,
                            sub_radius,
                            tokens.sidebar_active.gamma_multiply(0.85),
                        );
                        painter.rect_stroke(
                            sub_rect,
                            sub_radius,
                            egui::Stroke::new(1.0, open_border),
                            egui::StrokeKind::Inside,
                        );
                        let accent_bar = egui::Rect::from_center_size(
                            egui::pos2(sub_rect.min.x + 1.5, sub_rect.center().y),
                            egui::vec2(2.5, 16.0),
                        );
                        painter.rect_filled(
                            accent_bar,
                            egui::CornerRadius::same(2),
                            tokens.accent,
                        );
                    } else if qt_h > 0.005 {
                        painter.rect_filled(
                            sub_rect,
                            sub_radius,
                            tokens.sidebar_active.gamma_multiply(0.45 * qt_h),
                        );
                    }
                    let sub_ink = if qt_open {
                        tokens.sidebar_ink
                    } else {
                        crate::anim::lerp_color(
                            tokens.sidebar_ink.gamma_multiply(0.80),
                            tokens.sidebar_ink,
                            qt_h,
                        )
                    };
                    crate::svg_assets::paint_icon_at(
                        ui.ctx(),
                        &painter,
                        egui::pos2(sub_rect.min.x + 12.0, sub_rect.center().y),
                        12.5,
                        crate::svg_assets::UiIcon::NavTranslator,
                        if qt_open {
                            tokens.accent
                        } else {
                            sub_ink.gamma_multiply(0.88)
                        },
                    );
                    let show_chip = !compact && !cfg!(target_os = "android");
                    let chip_left = if show_chip {
                        let qt_shortcut = "Alt+Q";
                        let chip_font = egui::FontId::proportional(9.5);
                        let chip_galley =
                            painter.layout_no_wrap(qt_shortcut.to_string(), chip_font.clone(), tokens.muted);
                        let chip_width = chip_galley.size().x + 10.0;
                        let chip_rect = egui::Rect::from_min_max(
                            egui::pos2(
                                sub_rect.right() - 8.0 - chip_width,
                                sub_rect.center().y - 8.0,
                            ),
                            egui::pos2(sub_rect.right() - 8.0, sub_rect.center().y + 8.0),
                        );
                        painter.rect_filled(
                            chip_rect,
                            egui::CornerRadius::same(if tokens.glass { 5 } else { 4 }),
                            if tokens.glass {
                                glass_keycap_fill(tokens)
                            } else {
                                egui::Color32::from_white_alpha(24)
                            },
                        );
                        if tokens.glass {
                            painter.rect_stroke(
                                chip_rect,
                                egui::CornerRadius::same(5),
                                glass_card_stroke(tokens),
                                egui::StrokeKind::Inside,
                            );
                        }
                        painter.text(
                            chip_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            qt_shortcut,
                            chip_font,
                            tokens.muted,
                        );
                        chip_rect.left() - 4.0
                    } else {
                        sub_rect.right() - 8.0
                    };
                    let text_x = sub_rect.min.x + 23.0;
                    let avail_text_w = (chip_left - text_x).max(20.0);
                    let base_sz = if compact { 13.0 } else { 12.0 };
                    let make_font = |sz: f32| {
                        if qt_open {
                            crate::app::semibold_font(sz, &self.data.prefs.theme)
                        } else {
                            egui::FontId::proportional(sz)
                        }
                    };
                    let mut chosen_sz = base_sz;
                    for &candidate in &[base_sz, 11.0, 10.5] {
                        if candidate > base_sz {
                            continue;
                        }
                        let g = painter.layout_no_wrap(
                            qt_label.clone(),
                            make_font(candidate),
                            sub_ink,
                        );
                        chosen_sz = candidate;
                        if g.size().x <= avail_text_w {
                            break;
                        }
                    }
                    let mut job = egui::text::LayoutJob::single_section(
                        qt_label.clone(),
                        egui::TextFormat {
                            font_id: make_font(chosen_sz),
                            color: sub_ink,
                            ..Default::default()
                        },
                    );
                    job.wrap = egui::text::TextWrapping {
                        max_width: avail_text_w,
                        max_rows: 1,
                        break_anywhere: true,
                        overflow_character: Some('…'),
                    };
                    let text_galley = painter.layout_job(job);
                    let text_y = sub_rect.center().y - text_galley.size().y * 0.5;
                    painter.galley(egui::pos2(text_x, text_y), text_galley, sub_ink);
                    if qt_resp.clicked() {
                        if self.sidebar_open {
                            self.sidebar_open = false;
                            self.gestures.suppress_clicks(0.18);
                            self.open_quick_translator(None);
                        } else if self.quick_translator.open {
                            self.close_quick_translator();
                        } else {
                            self.open_quick_translator(None);
                        }
                    }
                }
                ui.add_space(5.0);
            }
            if let Some(sr) = selected_rect {
                let now = ui.ctx().input(|i| i.time);
                self.nav_indicator_y
                    .set_target(sr.min.y, now, crate::anim::LONG_DUR);
                let anim_y = self.nav_indicator_y.value(ui.ctx(), now);
                let pill_rect = egui::Rect::from_min_size(egui::pos2(sr.min.x, anim_y), sr.size());
                let painter = ui.painter();
                let pill_border = if tokens.glass {
                    egui::Color32::from_rgba_unmultiplied(130, 220, 255, 130)
                } else {
                    egui::Color32::from_white_alpha(56)
                };
                painter.set(
                    active_bg_slot,
                    egui::epaint::RectShape::new(
                        pill_rect,
                        egui::CornerRadius::same(if tokens.glass { 8 } else { 6 }),
                        tokens.sidebar_active,
                        egui::Stroke::new(1.0, pill_border),
                        egui::StrokeKind::Inside,
                    ),
                );
                let bar_rect = egui::Rect::from_center_size(
                    egui::pos2(pill_rect.min.x + 2.0, pill_rect.center().y),
                    egui::vec2(3.5, 24.0),
                );
                if tokens.glass {
                    painter.rect_filled(
                        bar_rect.expand2(egui::vec2(3.0, 2.0)),
                        egui::CornerRadius::same(4),
                        tokens.accent.gamma_multiply(0.32),
                    );
                }
                painter.set(
                    active_bar_slot,
                    egui::epaint::RectShape::filled(
                        bar_rect,
                        egui::CornerRadius::same(2),
                        tokens.accent,
                    ),
                );
            }
            if !compact && footer_t > 0.002 {
                let (words, known, learning, new_words) = self.topbar_vocab_counts();
                let theme_name = self.data.prefs.theme.clone();
                let active_theme_icon = crate::svg_assets::theme_icon(&theme_name);
                let total_label = self
                    .t_or("topbar.total", "{count} in vocab")
                    .replace("{count}", &words.to_string())
                    .replace("{n}", &words.to_string());
                let reload_tip = self.t_or("topbar.reload", "Reload data (F5)");
                let theme_tip = self.t_or("topbar.themeToggle", "Switch theme (Ctrl+Shift+T)");
                let known_tip = self.t("topbar.knownTooltip");
                let learning_tip = self.t("topbar.learningTooltip");
                let new_tip = self.t("topbar.newTooltip");
                let total_tip = self.t("topbar.totalTooltip");
                let nav_used_h = (ui.cursor().top() - top_y).max(0.0);
                let footer_h_id = egui::Id::unique("sidebar-topbar-footer-h");
                let last_footer_h = ui
                    .ctx()
                    .data(|d| d.get_temp::<f32>(footer_h_id))
                    .unwrap_or(76.0);
                ui.add_space((min_content_h - nav_used_h - last_footer_h).max(12.0));
                ui.add_space((1.0 - footer_t) * 10.0);
                let mut footer_reload = false;
                let mut footer_theme = false;
                let mut measured_footer_h = None;
                let (known_c, learning_c, new_c) = if tokens.dark {
                    (tokens.green, tokens.blue, tokens.purple)
                } else {
                    (
                        egui::Color32::from_rgb(0x5f, 0xd3, 0x9a),
                        egui::Color32::from_rgb(0x6f, 0xaa, 0xe0),
                        egui::Color32::from_rgb(0xb7, 0xa6, 0xe8),
                    )
                };
                let footer_frame = egui::Frame::new()
                    .fill(if tokens.glass {
                        glass_subpanel_fill(tokens)
                    } else {
                        egui::Color32::from_white_alpha(16)
                    })
                    .stroke(if tokens.glass {
                        glass_card_stroke(tokens)
                    } else {
                        egui::Stroke::new(1.0, egui::Color32::from_white_alpha(32))
                    })
                    .corner_radius(egui::CornerRadius::same(if tokens.glass { 10 } else { 8 }))
                    .inner_margin(egui::Margin::symmetric(10, 9));
                ui.scope(|ui| {
                    ui.multiply_opacity(footer_t.powf(0.65));
                    let frame_resp = footer_frame.show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let left_max_w = (ui.available_width() - 64.0).max(70.0);
                            ui.add_sized(
                                egui::vec2(left_max_w, 26.0),
                                egui::Label::new(
                                    egui::RichText::new(&total_label)
                                        .font(crate::app::heading_font(12.5, &theme_name))
                                        .color(tokens.sidebar_ink),
                                )
                                .truncate(),
                            )
                            .on_hover_text(total_tip.as_str());
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if paint_circle_icon_btn(
                                        ui,
                                        tokens,
                                        ("sidebar-footer-circle-hover", active_theme_icon as u8),
                                        active_theme_icon,
                                        15.0,
                                        26.0,
                                        true,
                                        &theme_tip,
                                    ) {
                                        footer_theme = true;
                                    }
                                    if paint_circle_icon_btn(
                                        ui,
                                        tokens,
                                        (
                                            "sidebar-footer-circle-hover",
                                            crate::svg_assets::UiIcon::Reload as u8,
                                        ),
                                        crate::svg_assets::UiIcon::Reload,
                                        14.0,
                                        26.0,
                                        true,
                                        &reload_tip,
                                    ) {
                                        footer_reload = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(5.0);
                        let (div_rect, _) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), 1.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().hline(
                            div_rect.x_range(),
                            div_rect.center().y,
                            egui::Stroke::new(
                                1.0,
                                if tokens.glass {
                                    tokens.line
                                } else {
                                    egui::Color32::from_white_alpha(28)
                                },
                            ),
                        );
                        ui.add_space(5.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.spacing_mut().item_spacing.y = 4.0;
                            for (icon, count, color, tip) in [
                                (
                                    crate::svg_assets::UiIcon::Check,
                                    known,
                                    known_c,
                                    known_tip.as_str(),
                                ),
                                (
                                    crate::svg_assets::UiIcon::Pencil,
                                    learning,
                                    learning_c,
                                    learning_tip.as_str(),
                                ),
                                (
                                    crate::svg_assets::UiIcon::Star,
                                    new_words,
                                    new_c,
                                    new_tip.as_str(),
                                ),
                            ] {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    crate::svg_assets::inline_icon(ui, 12.5, icon, color);
                                    ui.label(
                                        egui::RichText::new(format!("{count}"))
                                            .font(crate::app::semibold_font(12.5, &theme_name))
                                            .color(color),
                                    )
                                    .on_hover_text(tip);
                                });
                            }
                        });
                    });
                    measured_footer_h = Some(frame_resp.response.rect.height());
                });
                if footer_t >= 0.99 {
                    if let Some(h) = measured_footer_h {
                        ui.ctx().data_mut(|d| d.insert_temp(footer_h_id, h));
                    }
                }
                if footer_reload {
                    self.reload_from_disk();
                }
                if footer_theme {
                    self.cycle_theme();
                }
            }
        });
    }
}

fn app_brand_icon_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let tex_id = egui::Id::unique("wh-native-brand-icon-tex");
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(tex_id)) {
        return Some(tex);
    }
    let bytes = include_bytes!("../assets/icons/icon-128.png");
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    let tex = ctx.load_texture(
        "wh-native-brand-icon",
        color_image,
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(tex_id, tex.clone()));
    Some(tex)
}

/// Paints a 1:1 production Lucide SVG navigation icon centered at `center`.
fn paint_nav_icon(painter: &egui::Painter, center: egui::Pos2, view: View, color: egui::Color32) {
    crate::svg_assets::paint_icon_at(painter.ctx(), painter, center, 18.0, view.icon(), color);
}

/// Paint a subtle `/` keyboard-shortcut keycap inside the right edge of a Search field.
pub(crate) fn paint_search_slash_badge(ui: &egui::Ui, rect: egui::Rect, tokens: &ThemeTokens) {
    if cfg!(target_os = "android") {
        return;
    }
    if rect.width() < 90.0 {
        return;
    }
    let badge = egui::Rect::from_center_size(
        egui::pos2(rect.right() - 14.0, rect.center().y),
        egui::vec2(17.0, 17.0),
    );
    ui.painter().rect_filled(
        badge,
        egui::CornerRadius::same(if tokens.glass { 5 } else { 4 }),
        glass_keycap_fill(tokens),
    );
    ui.painter().rect_stroke(
        badge,
        egui::CornerRadius::same(if tokens.glass { 5 } else { 4 }),
        if tokens.glass {
            glass_card_stroke(tokens)
        } else {
            egui::Stroke::new(0.8, tokens.line)
        },
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        badge.center(),
        egui::Align2::CENTER_CENTER,
        "/",
        egui::FontId::proportional(10.5),
        tokens.muted,
    );
}

/// Raise an active modal `egui::Window` to the top of `Order::Middle` so it
/// is never trapped beneath Pocket sheets, floating chrome, or drawers.
/// `ComboBox` and menu popups render on `Order::Foreground`, so raising an
/// `Order::Middle` window never occludes its own dropdowns.
pub(crate) fn bring_modal_to_front(ctx: &egui::Context, layer_id: egui::LayerId) {
    ctx.move_to_top(layer_id);
}

/// Scroll the enclosing `ScrollArea` so a focused text input stays visible
/// above the Android soft keyboard when the IME opens or focus changes.
pub(crate) fn scroll_focused_into_view(ui: &egui::Ui, scroll_needed: bool) {
    if !scroll_needed {
        return;
    }
    let Some(fid) = ui.ctx().memory(|m| m.focused()) else {
        return;
    };
    let Some(resp) = ui.ctx().read_response(fid) else {
        return;
    };
    if resp.layer_id == ui.layer_id() && resp.rect.is_positive() && resp.rect.is_finite() {
        let clip = ui.clip_rect();
        if resp.rect.center().x >= clip.min.x - 4.0
            && resp.rect.center().x <= clip.max.x + 4.0
            && (resp.rect.max.y > clip.max.y - 12.0 || resp.rect.min.y < clip.min.y + 8.0)
        {
            ui.scroll_to_rect(
                resp.rect.expand2(egui::vec2(0.0, 20.0)),
                Some(egui::Align::Center),
            );
        }
    }
}

/// Paints the production SVG flag for `code` (rasterized once and cached).
pub(crate) fn paint_flag(painter: &egui::Painter, rect: egui::Rect, code: &str) {
    crate::svg_assets::paint_svg_flag(painter.ctx(), painter, rect, code);
}

impl eframe::App for WordHunterApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        #[cfg(not(target_os = "android"))]
        if self.data.prefs.theme == "glass"
            && os_glass_blur_supported()
            && self.data.prefs.glass_window_opacity < 0.995
        {
            return [0.0, 0.0, 0.0, 0.0];
        }
        tokens_for(&self.data.prefs.theme).bg.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_reader_debounced_saves();
        self.stop_reader_media();
        self.ui_state.active_view = self.view.as_str().to_string();
        self.ui_state.current_text_id = self.selected_text_id.clone();
        self.ui_state.pdf_zoom = self.reader.pdf_zoom;
        self.ui_state.pdf_view_mode = self.reader.pdf_view_mode.clone();
        self.store.save_ui_state(&self.ui_state);
        self.store.flush();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        crate::profiler::begin_frame();
        let ctx = ui.ctx().clone();
        crate::anim::set_enabled(self.ui_state.animations_enabled());
        let anim_now = ctx.input(|i| i.time);
        #[cfg(target_os = "android")]
        crate::android_jni::register_repaint_ctx(ctx.clone());
        let os_dark = ctx
            .system_theme()
            .map(|t| t == egui::Theme::Dark)
            .unwrap_or(true);
        let prev_sys_dark = SYSTEM_DARK.swap(os_dark, std::sync::atomic::Ordering::Relaxed);
        let theme = self.data.prefs.theme.clone();
        if prev_sys_dark != os_dark && theme == "classic-auto" {
            self.last_applied_theme = None;
        }
        let want_pixel = theme == "pixel";
        if want_pixel != self.last_pixel_font {
            crate::set_app_fonts(&ctx, want_pixel);
            self.last_pixel_font = want_pixel;
        }
        let glass_pct = (self.data.prefs.glass_opacity.clamp(0.25, 0.90) * 100.0).round() as u32;
        let glass_bd_id = match crate::model::normalize_glass_backdrop(&self.data.prefs.glass_backdrop) {
            "ocean" => 1u8,
            "dusk" => 2u8,
            _ => 0u8,
        };
        GLASS_OPACITY_PCT.store(glass_pct, std::sync::atomic::Ordering::Relaxed);
        GLASS_BACKDROP_ID.store(glass_bd_id, std::sync::atomic::Ordering::Relaxed);
        let touch_flag = self.data.prefs.touch_controls && !cfg!(target_os = "android");
        let text_smoothing = self.ui_state.text_smoothing_mode();
        let ui_aa = self.ui_state.ui_antialiasing_enabled();
        let need_theme = self
            .last_applied_theme
            .as_ref()
            .is_none_or(|(prev_theme, prev_touch)| {
                prev_theme != &theme || *prev_touch != touch_flag
            })
            || (theme == "glass" && self.last_applied_glass != Some((glass_pct, glass_bd_id)))
            || self.last_applied_rendering != Some((text_smoothing, ui_aa));
        if need_theme {
            apply_theme(&ctx, &theme, touch_flag, text_smoothing);
            ctx.tessellation_options_mut(|opts| {
                opts.feathering = ui_aa;
                opts.round_text_to_pixels = theme == "pixel" || text_smoothing != "soft";
            });
            self.last_applied_theme = Some((theme.clone(), touch_flag));
            self.last_applied_glass = Some((glass_pct, glass_bd_id));
            self.last_applied_rendering = Some((text_smoothing, ui_aa));
        }
        let tokens = tokens_for(&theme);
        #[cfg(windows)]
        {
            let focused = ctx.input(|i| i.viewport().focused.unwrap_or(false));
            let focus_gained = focused && !self.last_win_focused;
            let os_trans = match self.last_os_trans_check {
                Some((when, val))
                    if !focus_gained && when.elapsed() < std::time::Duration::from_secs(2) =>
                {
                    val
                }
                _ => {
                    let val = crate::windows_os_transparency_enabled();
                    self.last_os_trans_check = Some((std::time::Instant::now(), val));
                    val
                }
            };
            let opaque_100 = !tokens.glass || self.data.prefs.glass_window_opacity >= 0.995;
            let win_alpha = if opaque_100 {
                255
            } else {
                (self.data.prefs.glass_window_opacity.clamp(0.20, 1.0) * 255.0).round() as u8
            };
            let key = (tokens.dark, tokens.glass, glass_bd_id, opaque_100, os_trans);
            if self.last_win_appearance != Some(key) {
                let applied =
                    crate::apply_window_appearance(tokens.dark, tokens.glass, glass_bd_id, win_alpha);
                if applied {
                    self.last_win_appearance = Some(key);
                    if tokens.glass && !opaque_100 {
                        self.glass_clear_frames_left = 4;
                    }
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
            }
            if tokens.glass && !opaque_100 && os_glass_blur_supported() {
                let rect = ctx.content_rect();
                let ppp = ctx.pixels_per_point().max(0.5);
                let phys_w = (rect.width() * ppp).round().max(0.0) as u32;
                let phys_h = (rect.height() * ppp).round().max(0.0) as u32;
                let surf_key = (phys_w, phys_h, ppp.to_bits());
                if self.last_glass_surface_key != Some(surf_key)
                    || focus_gained
                    || self.glass_clear_frames_left > 0
                {
                    if crate::clear_window_redirection_surface() {
                        self.last_glass_surface_key = Some(surf_key);
                        self.glass_clear_frames_left =
                            self.glass_clear_frames_left.saturating_sub(1);
                        if self.glass_clear_frames_left > 0 {
                            ctx.request_repaint_after(std::time::Duration::from_millis(40));
                        }
                    }
                }
            }
            self.last_win_focused = focused;
        }
        if tokens.glass {
            paint_kde_glass_backdrop(
                &ctx,
                ctx.content_rect(),
                glass_bd_id,
                self.data.prefs.glass_window_opacity,
            );
        }
        // Interface scale (production `uiScale`, percent): 80-130% on Android, 80-150% on desktop.
        let max_scale = max_ui_scale();
        let raw_scale = self.data.prefs.ui_scale;
        let ui_scale = if !raw_scale.is_finite() || raw_scale <= 0.0 {
            100.0
        } else {
            raw_scale.clamp(80.0, max_scale)
        };
        if (ui_scale - self.last_ui_scale).abs() > 0.01 {
            ctx.set_zoom_factor((ui_scale / 100.0) as f32);
            self.last_ui_scale = ui_scale;
        }
        #[cfg(target_os = "android")]
        {
            let ppp = ctx.pixels_per_point().max(1.0);
            let px = crate::android_jni::get_insets_px();
            self.safe_insets = (
                px[0] as f32 / ppp,
                px[1] as f32 / ppp,
                px[2] as f32 / ppp,
                px[3] as f32 / ppp,
                px[4] as f32 / ppp,
            );
            let cur_ime_bot = self.safe_insets.4;
            if cur_ime_bot > 20.0 {
                self.android_ime_opened_at.get_or_insert(anim_now);
            } else if cur_ime_bot <= 0.5 {
                if self
                    .android_ime_opened_at
                    .is_some_and(|opened_at| anim_now - opened_at >= 0.35)
                {
                    // User dismissed the Android soft keyboard (Back / keyboard chevron):
                    // clear focus so tapping the field again cleanly re-opens the keyboard.
                    ctx.memory_mut(|m| m.stop_text_input());
                    self.android_last_ime = None;
                }
                self.android_ime_opened_at = None;
            }
            let cur_focused = ctx.memory(|m| m.focused());
            let ime_grew = cur_ime_bot > self.android_last_ime_bot + 8.0;
            let focus_moved = cur_focused.is_some() && cur_focused != self.android_last_focused;
            self.ime_scroll_needed = ime_grew || (cur_ime_bot > 20.0 && focus_moved);
            self.android_last_ime_bot = cur_ime_bot;
            self.android_last_focused = cur_focused;

            // Drain structured IME operations from MainActivity's ImeBridgeInputConnection
            // (diacritics, glide typing, composing preedit, CJK, backspace, enter, paste).
            let ime_ops = crate::android_jni::drain_pending_ime_events();
            if !ime_ops.is_empty() {
                use crate::android_jni::{AndroidImeKey, AndroidImeOp};
                let push_key = |events: &mut Vec<egui::Event>, key: egui::Key, mods: egui::Modifiers| {
                    events.push(egui::Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed: true,
                        repeat: false,
                        modifiers: mods,
                    });
                };
                ctx.input_mut(|i| {
                    for op in ime_ops {
                        match op {
                            AndroidImeOp::Preedit(text) => {
                                i.events.push(egui::Event::Ime(egui::ImeEvent::Preedit {
                                    text,
                                    active_range_chars: None,
                                }));
                            }
                            AndroidImeOp::Commit(text) => {
                                let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                                if normalized.is_empty() {
                                    i.events.push(egui::Event::Ime(egui::ImeEvent::Commit(
                                        String::new(),
                                    )));
                                } else if normalized == "\n" {
                                    push_key(&mut i.events, egui::Key::Enter, egui::Modifiers::NONE);
                                } else if !normalized.contains('\n') {
                                    i.events.push(egui::Event::Ime(egui::ImeEvent::Commit(
                                        normalized,
                                    )));
                                } else {
                                    for (idx, part) in normalized.split('\n').enumerate() {
                                        if idx > 0 {
                                            push_key(
                                                &mut i.events,
                                                egui::Key::Enter,
                                                egui::Modifiers::NONE,
                                            );
                                        }
                                        if !part.is_empty() {
                                            i.events.push(egui::Event::Ime(
                                                egui::ImeEvent::Commit(part.to_string()),
                                            ));
                                        }
                                    }
                                }
                            }
                            AndroidImeOp::DeleteSurrounding { before, after } => {
                                i.events.push(egui::Event::Ime(
                                    egui::ImeEvent::DeleteSurrounding {
                                        before_chars: before,
                                        after_chars: after,
                                    },
                                ));
                            }
                            AndroidImeOp::Paste(text) => {
                                let normalized = text.replace("\r\n", "\n");
                                if !normalized.is_empty() {
                                    i.events.push(egui::Event::Paste(normalized));
                                }
                            }
                            AndroidImeOp::Key(k) => match k {
                                AndroidImeKey::Backspace => {
                                    push_key(&mut i.events, egui::Key::Backspace, egui::Modifiers::NONE)
                                }
                                AndroidImeKey::Delete => {
                                    push_key(&mut i.events, egui::Key::Delete, egui::Modifiers::NONE)
                                }
                                AndroidImeKey::Enter => {
                                    push_key(&mut i.events, egui::Key::Enter, egui::Modifiers::NONE)
                                }
                                AndroidImeKey::Tab => {
                                    push_key(&mut i.events, egui::Key::Tab, egui::Modifiers::NONE)
                                }
                                AndroidImeKey::Left => {
                                    push_key(&mut i.events, egui::Key::ArrowLeft, egui::Modifiers::NONE)
                                }
                                AndroidImeKey::Right => {
                                    push_key(&mut i.events, egui::Key::ArrowRight, egui::Modifiers::NONE)
                                }
                                AndroidImeKey::Up => {
                                    push_key(&mut i.events, egui::Key::ArrowUp, egui::Modifiers::NONE)
                                }
                                AndroidImeKey::Down => {
                                    push_key(&mut i.events, egui::Key::ArrowDown, egui::Modifiers::NONE)
                                }
                                AndroidImeKey::Home => {
                                    push_key(&mut i.events, egui::Key::Home, egui::Modifiers::NONE)
                                }
                                AndroidImeKey::End => {
                                    push_key(&mut i.events, egui::Key::End, egui::Modifiers::NONE)
                                }
                                AndroidImeKey::SelectAll => {
                                    push_key(&mut i.events, egui::Key::A, egui::Modifiers::COMMAND)
                                }
                                AndroidImeKey::Copy => i.events.push(egui::Event::Copy),
                                AndroidImeKey::Cut => i.events.push(egui::Event::Cut),
                            },
                        }
                    }
                });
            }

            // Handle text or URLs shared from other Android apps via ACTION_SEND.
            if let Some(shared) = crate::android_jni::consume_shared_text() {
                let trimmed = shared.trim();
                if !trimmed.is_empty() {
                    self.sidebar_open = false;
                    if let Some(url) = extract_shared_url(trimmed) {
                        self.close_quick_translator();
                        self.pending_shared_url = Some(url);
                        self.goto(View::Discover);
                        let msg =
                            self.t_or("toast.sharedUrlOpening", "Opening shared link in Discover…");
                        self.set_status(msg);
                    } else {
                        self.open_quick_translator(Some(trimmed.to_string()));
                    }
                }
            }

            let snap_key = (
                self.view,
                self.selected_text_id.clone(),
                self.reader.pdf_zoom.to_bits(),
                self.reader.pdf_view_mode.clone(),
            );
            let snap_stale = self.android_last_pause_snap.as_ref() != Some(&snap_key)
                || self
                    .android_last_pause_snap_at
                    .is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2));
            if snap_stale {
                self.ui_state.active_view = self.view.as_str().to_string();
                self.ui_state.current_text_id = self.selected_text_id.clone();
                self.ui_state.pdf_zoom = self.reader.pdf_zoom;
                self.ui_state.pdf_view_mode = self.reader.pdf_view_mode.clone();
                crate::android_jni::update_pause_ui_snapshot(&self.store, &self.ui_state);
                self.android_last_pause_snap = Some(snap_key);
                self.android_last_pause_snap_at = Some(std::time::Instant::now());
            }
            if crate::android_jni::consume_pause_flush() {
                self.flush_reader_debounced_saves();
                self.store.save_ui_state(&self.ui_state);
                crate::store::flush_global_writer_bounded(std::time::Duration::from_millis(1500));
            }
            if crate::android_jni::consume_back_requested() {
                if self.sidebar_open {
                    self.sidebar_open = false;
                } else if self.quick_translator.open {
                    self.close_quick_translator();
                } else if self.ocr_regen.open {
                    if !self.ocr_regen.busy {
                        self.ocr_regen.open = false;
                    }
                } else if self.update_available.is_some() {
                    self.update_available = None;
                } else if self.view == View::Library && crate::views::library::try_close_modal_on_back() {
                } else if self.view == View::Vocabulary && crate::views::vocab::try_close_modal_on_back() {
                } else if self.view == View::Flashcards && self.flashcards.image_picker_open {
                    crate::views::flashcards::clear_flashcard_image_picker(self);
                } else if self.view == View::Flashcards && self.flashcards.ai_note_choice.is_some() {
                    self.flashcards.ai_note_choice = None;
                } else if self.view == View::Reader && self.reader.bookmarks_modal_open {
                    self.reader.bookmarks_modal_open = false;
                } else if self.view == View::Reader && self.reader.ocr_correction_open {
                    self.reader.ocr_correction_open = false;
                } else if self.view == View::Reader && self.reader.ocr_box_editor.is_some() {
                    if let Some(ed) = self.reader.ocr_box_editor.as_mut() {
                        if ed.dirty {
                            ed.confirm_discard = true;
                        } else {
                            self.reader.ocr_box_editor = None;
                        }
                    }
                } else if self.view == View::Reader && self.reader.image_picker_open {
                    self.reader.image_picker_open = false;
                } else if self.view == View::Reader && self.reader.ai_note_choice.is_some() {
                    self.reader.ai_note_choice = None;
                } else if self.view == View::Reader && self.reader.edit_modal_open {
                    self.reader.edit_modal_open = false;
                } else if self.view == View::Reader && self.reader.delete_confirm_open {
                    self.reader.delete_confirm_open = false;
                } else if self.view == View::Reader && self.reader.pocket_options_open {
                    self.reader.pocket_options_open = false;
                } else if self.view == View::Reader && self.reader.find_open {
                    self.reader.find_open = false;
                } else if self.view == View::Reader
                    && (self.selected_word_key.is_some() || self.reader.transient_range.is_some())
                {
                    self.selected_word_key = None;
                    self.reader.transient_range = None;
                    self.reader.phrase_anchor = None;
                } else if self.view == View::Reader
                    && self.compact_layout
                    && self.reader.pocket_chrome_hidden
                {
                    self.reader.pocket_chrome_hidden = false;
                } else if self.view != View::Library {
                    self.goto(View::Library);
                } else {
                    crate::android_jni::move_app_to_back();
                }
            }
        }
        if let Some(bg_err) = crate::store::take_bg_save_error() {
            self.set_status(bg_err);
        }
        self.poll_update_check(&ctx);
        crate::tts::set_status_sound_volume(self.data.prefs.status_sound_volume);
        self.handle_shortcuts(&ctx);
        self.gestures.begin_frame(&ctx);
        let sidebar_open_before = self.sidebar_open;
        self.view_switched_this_frame = false;
        // Compact (Pocket-like) layout below this width: hamburger drawer
        // overlay instead of the desktop sidebar. Stored on `self` so views
        // (especially Reader) use the exact same viewport breakpoint.
        let window_w = ui.available_width();
        let compact = window_w < 720.0;
        self.compact_layout = compact;
        let narrow_desktop = !compact && window_w < 1080.0;
        if self.last_narrow_desktop != Some(narrow_desktop) {
            self.runtime_sidebar_override = None;
            self.last_narrow_desktop = Some(narrow_desktop);
        }
        let effective_sidebar_collapsed = if narrow_desktop {
            self.runtime_sidebar_override.unwrap_or(true)
        } else {
            self.ui_state.sidebar_collapsed
        };
        // Reader owns the full viewport on both focus mode and compact/Pocket widths.
        let focus_reader =
            (self.view == View::Reader) && (compact || self.data.prefs.reader_focus_mode);

        let (safe_top, safe_bot, safe_left, safe_right, ime_bot) = self.safe_insets;
        let modal_open_before = self.any_modal_open();
        let overlay_sig_before = (
            modal_open_before,
            self.sidebar_open,
            self.reader.pocket_options_open,
            self.selected_word_key.is_some(),
            self.reader.transient_range.is_some(),
        );

        // ---- Left sidebar (desktop animated column + Breeze edge chevron; Pocket drawer when compact) ----
        let sidebar_target_open = !compact && !effective_sidebar_collapsed && !focus_reader;
        let sidebar_t = if compact {
            0.0
        } else {
            crate::anim::bool_t(
                &ctx,
                egui::Id::unique("anim-desktop-sidebar"),
                sidebar_target_open,
                crate::anim::LONG_DUR,
            )
        };
        let sidebar_full_w = 240.0_f32 + if compact { 0.0 } else { safe_left };
        let sidebar_visible_w = (sidebar_full_w * sidebar_t).round();
        let topbar_target_open = !focus_reader && (compact || !self.ui_state.topbar_collapsed);
        let topbar_t = if compact {
            if focus_reader { 0.0 } else { 1.0 }
        } else {
            crate::anim::bool_t(
                &ctx,
                egui::Id::unique("anim-desktop-topbar"),
                topbar_target_open,
                crate::anim::LONG_DUR,
            )
        };
        let sidebar_footer_t = if compact {
            0.0
        } else {
            crate::anim::bool_t(
                &ctx,
                egui::Id::unique("anim-sidebar-topbar-footer"),
                self.ui_state.topbar_collapsed && !focus_reader,
                crate::anim::LONG_DUR,
            )
        };
        if !compact && sidebar_visible_w >= 1.0 {
            egui::Panel::left("sidebar")
                .exact_size(sidebar_visible_w)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(tokens.sidebar_bg)
                        .inner_margin(egui::Margin::ZERO),
                )
                .show(ui, |ui| {
                    let panel_rect = ui.max_rect();
                    ui.set_clip_rect(panel_rect);
                    let slide_rect = egui::Rect::from_min_size(
                        egui::pos2(panel_rect.min.x - (sidebar_full_w - sidebar_visible_w), panel_rect.min.y),
                        egui::vec2(sidebar_full_w, panel_rect.height()),
                    );
                    let inner_min_y = slide_rect.min.y + 20.0 + safe_top;
                    let inner_rect = egui::Rect::from_min_max(
                        egui::pos2(slide_rect.min.x + 20.0 + safe_left, inner_min_y),
                        egui::pos2(
                            slide_rect.max.x - 20.0,
                            (slide_rect.max.y - 20.0 - safe_bot).max(inner_min_y),
                        ),
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect), |ui| {
                        ui.set_clip_rect(panel_rect);
                        ui.multiply_opacity(sidebar_t.powf(0.55));
                        egui::ScrollArea::vertical()
                            .id_salt("desktop-sidebar-scroll")
                            .auto_shrink([false, false])
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                            )
                            .show(ui, |ui| {
                                self.sidebar_content(
                                    ui,
                                    &tokens,
                                    false,
                                    sidebar_footer_t,
                                    inner_rect.height(),
                                );
                            });
                    });
                    if tokens.glass {
                        paint_glass_sheen(ui.painter(), panel_rect, 0, &tokens);
                    }
                    let divider_color = if tokens.glass {
                        egui::Color32::from_rgba_unmultiplied(175, 218, 248, 30)
                    } else {
                        tokens.line.gamma_multiply(0.7)
                    };
                    ui.painter().vline(
                        panel_rect.right() - 0.5,
                        panel_rect.y_range(),
                        egui::Stroke::new(1.0, divider_color),
                    );
                });
        }
        if !compact {
            let screen = ctx.content_rect();
            let toggle_tip = if focus_reader {
                self.t("nav.exitFocusShowSidebar")
            } else if effective_sidebar_collapsed {
                self.t("nav.showSidebar")
            } else {
                self.t("nav.hideSidebar")
            };
            let handle_area = egui::Area::new(egui::Id::unique("desktop-sidebar-toggle"))
                .order(if modal_open_before {
                    egui::Order::Middle
                } else {
                    egui::Order::Foreground
                })
                .interactable(!modal_open_before)
                .fixed_pos(egui::pos2(
                    screen.min.x + sidebar_visible_w.max(safe_left),
                    screen.min.y + safe_top + 24.0,
                ))
                .movable(false)
                .constrain(false)
                .show(&ctx, |ui| {
                    let (hit_rect, resp) = ui.allocate_exact_size(
                        egui::vec2(22.0, 38.0),
                        egui::Sense::click(),
                    );
                    let resp = resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(&toggle_tip);
                    let ht = crate::anim::hover_t(
                        &ctx,
                        egui::Id::unique("anim-sidebar-handle-hover"),
                        resp.hovered(),
                    );
                    let tab_w = crate::anim::lerp(16.0, 20.0, ht);
                    let tab_rect = egui::Rect::from_min_size(
                        hit_rect.min,
                        egui::vec2(tab_w, hit_rect.height()),
                    );
                    let alpha = if sidebar_target_open {
                        crate::anim::lerp(0.88, 1.0, ht)
                    } else {
                        crate::anim::lerp(0.84, 1.0, ht)
                    };
                    let base_fill = if tokens.glass {
                        egui::Color32::from_rgba_unmultiplied(20, 40, 64, 136)
                    } else {
                        tokens.panel_strong
                    };
                    let fill = crate::anim::lerp_color(base_fill, tokens.sidebar_active, ht * 0.45)
                        .gamma_multiply(alpha);
                    let stroke_c = crate::anim::lerp_color(
                        if tokens.glass {
                            glass_control_stroke(&tokens, false, false).color
                        } else {
                            tokens.line
                        },
                        tokens.accent,
                        ht,
                    )
                    .gamma_multiply(alpha);
                    paint_edge_tab(
                        ui.painter(),
                        tab_rect,
                        7.0,
                        false,
                        fill,
                        egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, stroke_c),
                    );
                    let icon = if sidebar_target_open {
                        crate::svg_assets::UiIcon::ChevronLeft
                    } else {
                        crate::svg_assets::UiIcon::ChevronRight
                    };
                    let icon_c = crate::anim::lerp_color(tokens.muted, tokens.ink, ht);
                    crate::svg_assets::paint_icon_at(
                        &ctx,
                        ui.painter(),
                        tab_rect.center(),
                        12.5,
                        icon,
                        icon_c,
                    );
                    resp.clicked()
                });
            if handle_area.inner {
                if focus_reader {
                    self.data.prefs.reader_focus_mode = false;
                    self.ui_state.sidebar_collapsed = false;
                    self.runtime_sidebar_override = Some(false);
                    self.save_without_vocab_rev();
                    self.store.save_ui_state(&self.ui_state);
                    let msg = self.t("toast.exitedFocusMode");
                    self.set_status(msg);
                } else if narrow_desktop {
                    self.runtime_sidebar_override = Some(!effective_sidebar_collapsed);
                } else {
                    self.ui_state.sidebar_collapsed = !self.ui_state.sidebar_collapsed;
                    self.store.save_ui_state(&self.ui_state);
                }
            }
            let topbar_tip = if focus_reader {
                self.t("topbar.exitFocusShowTopbar")
            } else if topbar_target_open {
                self.t("topbar.hideTopbar")
            } else {
                self.t("topbar.showTopbar")
            };
            let tb_tab_w = 44.0_f32;
            let main_left = screen.min.x + sidebar_visible_w.max(safe_left);
            let main_right = (screen.max.x - safe_right).max(main_left);
            let main_w = (main_right - main_left).max(0.0);
            let max_x = (main_right - tb_tab_w - 8.0).max(main_left);
            let min_x = (main_left + 26.0).min(max_x);
            let handle_x = (main_left + (main_w - tb_tab_w) * 0.5).clamp(min_x, max_x);
            let tb_handle_area = egui::Area::new(egui::Id::unique("desktop-topbar-toggle"))
                .order(if modal_open_before {
                    egui::Order::Middle
                } else {
                    egui::Order::Foreground
                })
                .interactable(!modal_open_before)
                .fixed_pos(egui::pos2(handle_x, screen.min.y + safe_top))
                .movable(false)
                .constrain(false)
                .show(&ctx, |ui| {
                    let (hit_rect, resp) = ui.allocate_exact_size(
                        egui::vec2(tb_tab_w, 22.0),
                        egui::Sense::click(),
                    );
                    let resp = resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(&topbar_tip);
                    let ht = crate::anim::hover_t(
                        &ctx,
                        egui::Id::unique("anim-topbar-handle-hover"),
                        resp.hovered(),
                    );
                    let tab_h = crate::anim::lerp(16.0, 20.0, ht);
                    let tab_rect = egui::Rect::from_min_size(
                        hit_rect.min,
                        egui::vec2(tb_tab_w, tab_h),
                    );
                    let alpha = if topbar_target_open {
                        crate::anim::lerp(0.88, 1.0, ht)
                    } else {
                        crate::anim::lerp(0.84, 1.0, ht)
                    };
                    let base_fill = if tokens.glass {
                        egui::Color32::from_rgba_unmultiplied(20, 40, 64, 136)
                    } else {
                        tokens.panel_strong
                    };
                    let fill = crate::anim::lerp_color(base_fill, tokens.sidebar_active, ht * 0.45)
                        .gamma_multiply(alpha);
                    let stroke_c = crate::anim::lerp_color(
                        if tokens.glass {
                            glass_control_stroke(&tokens, false, false).color
                        } else {
                            tokens.line
                        },
                        tokens.accent,
                        ht,
                    )
                    .gamma_multiply(alpha);
                    paint_top_edge_tab(
                        ui.painter(),
                        tab_rect,
                        7.0,
                        fill,
                        egui::Stroke::new(if tokens.glass { 1.25 } else { 1.0 }, stroke_c),
                    );
                    let icon = if topbar_target_open {
                        crate::svg_assets::UiIcon::ChevronUp
                    } else {
                        crate::svg_assets::UiIcon::ChevronDown
                    };
                    let icon_c = crate::anim::lerp_color(tokens.muted, tokens.ink, ht);
                    crate::svg_assets::paint_icon_at(
                        &ctx,
                        ui.painter(),
                        tab_rect.center(),
                        12.5,
                        icon,
                        icon_c,
                    );
                    resp.clicked()
                });
            if tb_handle_area.inner {
                if focus_reader {
                    self.data.prefs.reader_focus_mode = false;
                    self.ui_state.topbar_collapsed = false;
                    self.save_without_vocab_rev();
                    self.store.save_ui_state(&self.ui_state);
                    let msg = self.t("toast.exitedFocusMode");
                    self.set_status(msg);
                } else {
                    self.ui_state.topbar_collapsed = !self.ui_state.topbar_collapsed;
                    self.store.save_ui_state(&self.ui_state);
                }
            }
        } else {
            let drawer_t = crate::anim::bool_t(
                &ctx,
                egui::Id::unique("anim-pocket-drawer"),
                self.sidebar_open,
                crate::anim::LONG_DUR,
            );
            if drawer_t > 0.002 {
                // Pocket drawer: overlay area with smooth fade scrim and slide-in motion.
                let screen = ctx.content_rect();
                let drag_dx = if self.sidebar_open {
                    self.gestures
                        .live_horizontal_drag(screen, 1.1)
                        .map(|dx| dx.clamp(-264.0, 0.0))
                        .unwrap_or(0.0)
                } else {
                    0.0
                };
                let (safe_top_d, safe_bot_d, safe_left_d, _, _) = self.safe_insets;
                let drawer_outer_w = (288.0 + safe_left_d).min((screen.width() * 0.86).max(240.0));
                let drawer_inner_w = (drawer_outer_w - 24.0 - safe_left_d).max(180.0);
                let drawer_x = screen.min.x - drawer_outer_w * (1.0 - drawer_t) + drag_dx;
                let drawer_rect = egui::Rect::from_min_size(
                    egui::pos2(drawer_x, screen.min.y),
                    egui::vec2(drawer_outer_w, screen.height()),
                );
                let scrim_left = drawer_rect.max.x.clamp(screen.min.x, screen.max.x);
                let scrim_rect = egui::Rect::from_min_max(
                    egui::pos2(scrim_left, screen.min.y),
                    screen.max,
                );
                // Render scrim and drawer inside ONE Area layer with disjoint rects so the
                // scrim can never jump above the drawer in egui's Foreground Z-order, never
                // dims the menu items, and never steals taps from navigation buttons.
                let overlay = egui::Area::new(egui::Id::unique("pocket-drawer-overlay"))
                    .fixed_pos(screen.min)
                    .constrain(false)
                    .order(if modal_open_before {
                        egui::Order::Middle
                    } else {
                        egui::Order::Foreground
                    })
                    .interactable(self.sidebar_open && !modal_open_before)
                    .movable(false)
                    .show(&ctx, |ui| {
                        ui.set_clip_rect(screen);
                        ui.set_min_size(screen.size());
                        let mut scrim_clicked = false;
                        if scrim_rect.width() > 0.5 {
                            ui.painter().rect_filled(
                                scrim_rect,
                                egui::CornerRadius::ZERO,
                                egui::Color32::from_black_alpha((135.0 * drawer_t).round() as u8),
                            );
                            if self.sidebar_open {
                                let scrim_resp = ui.interact(
                                    scrim_rect,
                                    egui::Id::unique("pocket-drawer-scrim-hit"),
                                    egui::Sense::click(),
                                );
                                scrim_clicked = scrim_resp.clicked();
                            }
                        }
                        ui.scope_builder(egui::UiBuilder::new().max_rect(drawer_rect), |ui| {
                            egui::Frame::new()
                                .fill(if tokens.glass {
                                    let [r, g, b, _] = tokens.sidebar_bg.to_srgba_unmultiplied();
                                    egui::Color32::from_rgba_unmultiplied(r, g, b, 242)
                                } else {
                                    tokens.sidebar_bg
                                })
                                .stroke(if tokens.glass {
                                    egui::Stroke::new(
                                        1.0,
                                        egui::Color32::from_rgba_unmultiplied(190, 232, 255, 68),
                                    )
                                } else {
                                    egui::Stroke::NONE
                                })
                                .inner_margin(egui::Margin {
                                    left: (12.0 + safe_left_d).round().clamp(0.0, 127.0) as i8,
                                    right: 12,
                                    top: (12.0 + safe_top_d).round().clamp(0.0, 127.0) as i8,
                                    bottom: (12.0 + safe_bot_d).round().clamp(0.0, 127.0) as i8,
                                })
                                .show(ui, |ui| {
                                    ui.set_width(drawer_inner_w);
                                    ui.set_height(
                                        (screen.height() - 24.0 - safe_top_d - safe_bot_d).max(0.0),
                                    );
                                    egui::ScrollArea::vertical()
                                        .id_salt("pocket-drawer-scroll")
                                        .show(ui, |ui| {
                                            self.sidebar_content(ui, &tokens, compact, 0.0, 0.0)
                                        });
                                });
                        });
                        scrim_clicked
                    });
                if self.sidebar_open && !egui::Popup::is_any_open(&ctx) {
                    ctx.move_to_top(overlay.response.layer_id);
                }
                if self.sidebar_open {
                    // Swipe left closes the open Pocket drawer (matches classic Android).
                    if self.gestures.horizontal_swipe_dir(screen, 48.0, 1.15, 150.0) == Some(1) {
                        self.gestures.take_completed();
                        self.gestures.suppress_clicks(0.25);
                        self.sidebar_open = false;
                        ctx.request_repaint();
                    } else if overlay.inner
                        && !egui::Popup::is_any_open(&ctx)
                        && !self.gestures.clicks_suppressed()
                    {
                        self.sidebar_open = false;
                        self.gestures.suppress_clicks(0.18);
                    }
                }
            }
        }
        self.drawer_was_open_this_frame = sidebar_open_before || self.sidebar_open;

        // Compact (Pocket) layout navigates via the hamburger drawer in
        // the header, mirroring the production Android app — there is no
        // bottom tab bar.

        // ---- Main column: page header + active view ----
        let base_pad = if compact && focus_reader {
            6.0
        } else if compact {
            12.0
        } else {
            18.0
        };
        let top_pad = if compact && focus_reader {
            6.0
        } else if compact {
            if safe_top > 1.0 { 4.0 } else { 8.0 }
        } else {
            18.0
        };
        let bottom_pad = if compact && focus_reader {
            0.0
        } else if compact {
            if safe_bot > 1.0 { 6.0 } else { 10.0 }
        } else {
            18.0
        };
        let desktop_left_pad = if compact { base_pad } else { 28.0 };
        let central_safe_left = if compact {
            safe_left
        } else {
            (safe_left - sidebar_visible_w).max(0.0)
        };
        // Reserve full Android soft-keyboard height without egui::Margin's i8 (127pt) cap!
        if ime_bot > 0.0 {
            egui::Panel::bottom("ime-spacer")
                .exact_size(ime_bot)
                .frame(egui::Frame::NONE)
                .show(ui, |_| {});
        }
        // Android touch clipboard / editing accessory bar directly above the soft keyboard
        // whenever a text field has focus (enables 1-tap Paste, Select All, Copy, Cut, Done
        // across every TextEdit in the app without surrendering focus).
        #[cfg(target_os = "android")]
        let mut restore_surrender_focus: Option<egui::SurrenderFocusOn> = None;
        #[cfg(target_os = "android")]
        {
            let focused_id = ctx.memory(|m| m.focused());
            let show_ime_bar = focused_id.is_some()
                && self
                    .android_last_ime
                    .as_ref()
                    .is_some_and(|(id, _)| Some(*id) == focused_id);
            if show_ime_bar {
                const BAR_H: f32 = 42.0;
                self.android_ime_bar_height = BAR_H;
                let mut bar_interacted = false;
                let mut paste_clicked = false;
                let mut select_all_clicked = false;
                let mut copy_clicked = false;
                let mut cut_clicked = false;
                let mut done_clicked = false;
                let bar_resp = egui::Panel::bottom("android-ime-bar")
                    .exact_size(BAR_H)
                    .frame(
                        egui::Frame::new()
                            .fill(tokens.panel_strong)
                            .stroke(egui::Stroke::new(1.0, tokens.line))
                            .inner_margin(egui::Margin {
                                left: (8.0 + safe_left).round().clamp(0.0, 127.0) as i8,
                                right: (8.0 + safe_right).round().clamp(0.0, 127.0) as i8,
                                top: 4,
                                bottom: 4,
                            }),
                    )
                    .show(ui, |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let mut pill =
                                |ui: &mut egui::Ui, label: &str, primary: bool| -> bool {
                                    let text = if primary {
                                        egui::RichText::new(label)
                                            .size(13.0)
                                            .strong()
                                            .color(tokens.accent_ink)
                                    } else {
                                        egui::RichText::new(label).size(13.0).color(tokens.ink)
                                    };
                                    let btn = egui::Button::new(text)
                                        .fill(if primary { tokens.accent } else { tokens.panel })
                                        .min_size(egui::vec2(0.0, 32.0));
                                    let r = ui.add(btn);
                                    if r.is_pointer_button_down_on() || r.clicked() {
                                        bar_interacted = true;
                                    }
                                    r.clicked()
                                };
                            let (paste_lbl, all_lbl, cut_lbl) = match self
                                .data
                                .prefs
                                .locale
                                .split(['-', '_'])
                                .next()
                                .unwrap_or("en")
                            {
                                "pl" => ("Wklej", "Wszystko", "Wytnij"),
                                "de" => ("Einfügen", "Alle", "Ausschneiden"),
                                "es" => ("Pegar", "Todo", "Cortar"),
                                "fr" => ("Coller", "Tout", "Couper"),
                                "it" => ("Incolla", "Tutto", "Taglia"),
                                "uk" => ("Вставити", "Усе", "Вирізати"),
                                "ru" => ("Вставить", "Всё", "Вырезать"),
                                "ja" => ("貼付", "全選択", "切取"),
                                "zh" => ("粘贴", "全选", "剪切"),
                                _ => ("Paste", "All", "Cut"),
                            };
                            let copy_lbl = self.t_or("reader.copySelection", "Copy");
                            if pill(ui, paste_lbl, true) {
                                paste_clicked = true;
                            }
                            if pill(ui, all_lbl, false) {
                                select_all_clicked = true;
                            }
                            if pill(ui, &copy_lbl, false) {
                                copy_clicked = true;
                            }
                            if pill(ui, cut_lbl, false) {
                                cut_clicked = true;
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if pill(ui, "✓", false) {
                                    done_clicked = true;
                                }
                            });
                        });
                    });
                self.android_ime_bar_rect = Some(bar_resp.response.rect);
                let pointer_in_bar = ctx.input(|i| {
                    i.pointer
                        .interact_pos()
                        .or_else(|| i.pointer.press_origin())
                        .is_some_and(|p| bar_resp.response.rect.contains(p))
                });
                if done_clicked {
                    ctx.memory_mut(|m| m.stop_text_input());
                    self.android_last_ime = None;
                    self.android_ime_opened_at = None;
                } else if bar_interacted || pointer_in_bar {
                    let prev = ctx.options(|o| o.input_options.surrender_focus_on);
                    restore_surrender_focus = Some(prev);
                    ctx.options_mut(|o| {
                        o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Never;
                    });
                    if paste_clicked {
                        match crate::android_jni::get_clipboard_text() {
                            Some(clip) => {
                                let normalized = clip.replace("\r\n", "\n");
                                if !normalized.is_empty() {
                                    ctx.input_mut(|i| i.events.push(egui::Event::Paste(normalized)));
                                    if let Some((fid, purpose)) = self.android_ime_bridge_state {
                                        crate::android_jni::set_ime_focus(fid, true, purpose, true);
                                    }
                                }
                            }
                            None => {
                                self.set_status("Clipboard is empty.");
                            }
                        }
                    } else if select_all_clicked {
                        ctx.input_mut(|i| {
                            i.events.push(egui::Event::Key {
                                key: egui::Key::A,
                                physical_key: Some(egui::Key::A),
                                pressed: true,
                                repeat: false,
                                modifiers: egui::Modifiers::COMMAND,
                            });
                        });
                        if let Some((fid, purpose)) = self.android_ime_bridge_state {
                            crate::android_jni::set_ime_focus(fid, true, purpose, true);
                        }
                    } else if copy_clicked {
                        ctx.input_mut(|i| i.events.push(egui::Event::Copy));
                    } else if cut_clicked {
                        ctx.input_mut(|i| i.events.push(egui::Event::Cut));
                        if let Some((fid, purpose)) = self.android_ime_bridge_state {
                            crate::android_jni::set_ime_focus(fid, true, purpose, true);
                        }
                    }
                }
            } else {
                self.android_ime_bar_height = 0.0;
                self.android_ime_bar_rect = None;
            }
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(if tokens.glass {
                        egui::Color32::TRANSPARENT
                    } else {
                        tokens.bg
                    })
                    .inner_margin(egui::Margin {
                        left: (desktop_left_pad + central_safe_left).round().clamp(0.0, 127.0) as i8,
                        right: (base_pad + safe_right).round().clamp(0.0, 127.0) as i8,
                        top: (top_pad + safe_top).round().clamp(0.0, 127.0) as i8,
                        bottom: (bottom_pad + if ime_bot > 0.0 { 0.0 } else { safe_bot })
                            .round()
                            .clamp(0.0, 127.0) as i8,
                    }),
            )
            .show(ui, |ui| {
                if (!compact && topbar_t > 0.002) || (compact && !focus_reader) {
                    let (words, known, learning, new_words) = self.topbar_vocab_counts();
                    let active_theme_icon = crate::svg_assets::theme_icon(&theme);
                    let total_label = self
                        .t_or("topbar.total", "{count} in vocab")
                        .replace("{count}", &words.to_string())
                        .replace("{n}", &words.to_string());
                    let reload_tip = self.t_or("topbar.reload", "Reload data (F5)");
                    let theme_tip = self.t_or("topbar.themeToggle", "Switch theme (Ctrl+Shift+T)");
                    let qt_base = self.t_or("topbar.quickTranslator", "Quick Translator");
                    let quick_tx_tip = if cfg!(target_os = "android") {
                        qt_base
                    } else {
                        format!("{qt_base} (Alt+Q)")
                    };
                    let known_tip = self.t("topbar.knownTooltip");
                    let learning_tip = self.t("topbar.learningTooltip");
                    let new_tip = self.t("topbar.newTooltip");
                    let total_tip = self.t("topbar.totalTooltip");
                    let eyebrow_text = self.view_eyebrow_text();
                    if compact {
                        // Compact Pocket header: [☰] + title on left and action icons on right
                        // of row 1, with a slim vocabulary counts strip directly underneath.
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (rect, response) = ui
                                .allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::click());
                            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                            let p = ui.painter().clone();
                            p.rect_filled(rect, egui::CornerRadius::same(6), tokens.sidebar_bg);
                            p.rect_stroke(
                                rect,
                                egui::CornerRadius::same(6),
                                egui::Stroke::new(1.0, egui::Color32::from_white_alpha(36)),
                                egui::StrokeKind::Inside,
                            );
                            crate::svg_assets::paint_icon_at(
                                ui.ctx(),
                                &p,
                                rect.center(),
                                18.0,
                                crate::svg_assets::UiIcon::Menu,
                                tokens.sidebar_ink,
                            );
                            if response.clicked() {
                                self.sidebar_open = !self.sidebar_open;
                            }
                            let actions_w = 3.0 * 32.0 + 2.0 * 5.0 + 6.0;
                            let title_max_w = (ui.available_width() - actions_w).max(60.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(title_max_w, 34.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.set_max_width(title_max_w);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(self.t(self.view.i18n_key()))
                                                .size(19.0)
                                                .font(crate::app::heading_font(
                                                    19.0,
                                                    &self.data.prefs.theme,
                                                ))
                                                .color(tokens.ink),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    if paint_circle_icon_btn(
                                        ui,
                                        &tokens,
                                        ("topbar-circle-hover", active_theme_icon as u8),
                                        active_theme_icon,
                                        15.5,
                                        32.0,
                                        false,
                                        &theme_tip,
                                    ) {
                                        self.cycle_theme();
                                    }
                                    if paint_circle_icon_btn(
                                        ui,
                                        &tokens,
                                        (
                                            "topbar-circle-hover",
                                            crate::svg_assets::UiIcon::Reload as u8,
                                        ),
                                        crate::svg_assets::UiIcon::Reload,
                                        15.0,
                                        32.0,
                                        false,
                                        &reload_tip,
                                    ) {
                                        self.reload_from_disk();
                                    }
                                    if paint_circle_icon_btn(
                                        ui,
                                        &tokens,
                                        (
                                            "topbar-circle-hover",
                                            crate::svg_assets::UiIcon::NavTranslator as u8,
                                        ),
                                        crate::svg_assets::UiIcon::NavTranslator,
                                        15.5,
                                        32.0,
                                        false,
                                        &quick_tx_tip,
                                    ) {
                                        self.open_quick_translator(None);
                                    }
                                },
                            );
                        });
                        ui.scope(|ui| {
                            ui.spacing_mut().interact_size.y = 16.0;
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(8.0, 2.0);
                                for (icon, count, color, tip) in [
                                    (
                                        crate::svg_assets::UiIcon::Check,
                                        known,
                                        tokens.green,
                                        known_tip.as_str(),
                                    ),
                                    (
                                        crate::svg_assets::UiIcon::Pencil,
                                        learning,
                                        tokens.blue,
                                        learning_tip.as_str(),
                                    ),
                                    (
                                        crate::svg_assets::UiIcon::Star,
                                        new_words,
                                        tokens.purple,
                                        new_tip.as_str(),
                                    ),
                                ] {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 2.5;
                                        crate::svg_assets::inline_icon(ui, 12.0, icon, color);
                                        ui.label(
                                            egui::RichText::new(format!("{count}"))
                                                .font(crate::app::semibold_font(
                                                    11.5,
                                                    &self.data.prefs.theme,
                                                ))
                                                .color(color),
                                        )
                                        .on_hover_text(tip);
                                    });
                                }
                                ui.label(
                                    egui::RichText::new(&total_label)
                                        .font(crate::app::heading_font(
                                            11.5,
                                            &self.data.prefs.theme,
                                        ))
                                        .color(tokens.ink),
                                )
                                .on_hover_text(total_tip.as_str());
                            });
                        });
                    } else {
                        let mut topbar_reload = false;
                        let mut topbar_theme = false;
                        let topbar_avail_w = ui.available_width();
                        let topbar_narrow = topbar_avail_w < 640.0;
                        let stat_gap = if topbar_avail_w < 780.0 { 8.0 } else { 12.0 };
                        let mut render_desktop_topbar = |ui: &mut egui::Ui| {
                            let render_title = |ui: &mut egui::Ui, max_w: f32| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(max_w, 44.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_max_width(max_w);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&eyebrow_text)
                                                    .font(crate::app::semibold_font(
                                                        11.5,
                                                        &self.data.prefs.theme,
                                                    ))
                                                    .color(tokens.muted),
                                            )
                                            .truncate(),
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(self.t(self.view.i18n_key()))
                                                    .size(26.0)
                                                    .font(crate::app::heading_font(
                                                        26.0,
                                                        &self.data.prefs.theme,
                                                    ))
                                                    .color(tokens.ink),
                                            )
                                            .truncate(),
                                        );
                                    },
                                );
                            };
                            if topbar_narrow {
                                ui.horizontal(|ui| {
                                    let title_w = (ui.available_width() - 80.0).max(100.0);
                                    render_title(ui, title_w);
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if paint_circle_icon_btn(
                                                ui,
                                                &tokens,
                                                ("topbar-circle-hover", active_theme_icon as u8),
                                                active_theme_icon,
                                                17.0,
                                                32.0,
                                                false,
                                                &theme_tip,
                                            ) {
                                                topbar_theme = true;
                                            }
                                            if paint_circle_icon_btn(
                                                ui,
                                                &tokens,
                                                (
                                                    "topbar-circle-hover",
                                                    crate::svg_assets::UiIcon::Reload as u8,
                                                ),
                                                crate::svg_assets::UiIcon::Reload,
                                                16.0,
                                                32.0,
                                                false,
                                                &reload_tip,
                                            ) {
                                                topbar_reload = true;
                                            }
                                        },
                                    );
                                });
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    for (icon, count, color, tip) in [
                                        (crate::svg_assets::UiIcon::Check, known, tokens.green, known_tip.as_str()),
                                        (crate::svg_assets::UiIcon::Pencil, learning, tokens.blue, learning_tip.as_str()),
                                        (crate::svg_assets::UiIcon::Star, new_words, tokens.purple, new_tip.as_str()),
                                    ] {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 3.0;
                                            crate::svg_assets::inline_icon(ui, 13.5, icon, color);
                                            ui.label(
                                                egui::RichText::new(format!("{count}"))
                                                    .font(crate::app::semibold_font(
                                                        13.0,
                                                        &self.data.prefs.theme,
                                                    ))
                                                    .color(color),
                                            )
                                            .on_hover_text(tip);
                                        });
                                    }
                                    ui.label(
                                        egui::RichText::new(&total_label)
                                            .font(crate::app::heading_font(
                                                13.5,
                                                &self.data.prefs.theme,
                                            ))
                                            .color(tokens.ink),
                                    )
                                    .on_hover_text(total_tip.as_str());
                                });
                            } else {
                                ui.horizontal(|ui| {
                                    let total_est = total_label.chars().count() as f32 * 7.8;
                                    let stats_reserve = (76.0 + 3.0 * (48.0 + stat_gap) + total_est + 28.0)
                                        .min(ui.available_width() * 0.62);
                                    let title_w = (ui.available_width() - stats_reserve).max(110.0);
                                    render_title(ui, title_w);
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if paint_circle_icon_btn(
                                                ui,
                                                &tokens,
                                                ("topbar-circle-hover", active_theme_icon as u8),
                                                active_theme_icon,
                                                17.0,
                                                32.0,
                                                false,
                                                &theme_tip,
                                            ) {
                                                topbar_theme = true;
                                            }
                                            if paint_circle_icon_btn(
                                                ui,
                                                &tokens,
                                                (
                                                    "topbar-circle-hover",
                                                    crate::svg_assets::UiIcon::Reload as u8,
                                                ),
                                                crate::svg_assets::UiIcon::Reload,
                                                16.0,
                                                32.0,
                                                false,
                                                &reload_tip,
                                            ) {
                                                topbar_reload = true;
                                            }
                                            ui.add_space(6.0);
                                            ui.label(
                                                egui::RichText::new(&total_label)
                                                    .font(crate::app::heading_font(
                                                        14.0,
                                                        &self.data.prefs.theme,
                                                    ))
                                                    .color(tokens.ink),
                                            )
                                            .on_hover_text(total_tip.as_str());
                                            ui.add_space(stat_gap);
                                            ui.label(
                                                egui::RichText::new(format!("{new_words}"))
                                                    .font(crate::app::semibold_font(
                                                        13.5,
                                                        &self.data.prefs.theme,
                                                    ))
                                                    .color(tokens.purple),
                                            )
                                            .on_hover_text(new_tip.as_str());
                                            crate::svg_assets::inline_icon(
                                                ui,
                                                14.0,
                                                crate::svg_assets::UiIcon::Star,
                                                tokens.purple,
                                            );
                                            ui.add_space(stat_gap);
                                            ui.label(
                                                egui::RichText::new(format!("{learning}"))
                                                    .font(crate::app::semibold_font(
                                                        13.5,
                                                        &self.data.prefs.theme,
                                                    ))
                                                    .color(tokens.blue),
                                            )
                                            .on_hover_text(learning_tip.as_str());
                                            crate::svg_assets::inline_icon(
                                                ui,
                                                14.0,
                                                crate::svg_assets::UiIcon::Pencil,
                                                tokens.blue,
                                            );
                                            ui.add_space(stat_gap);
                                            ui.label(
                                                egui::RichText::new(format!("{known}"))
                                                    .font(crate::app::semibold_font(
                                                        13.5,
                                                        &self.data.prefs.theme,
                                                    ))
                                                    .color(tokens.green),
                                            )
                                            .on_hover_text(known_tip.as_str());
                                            crate::svg_assets::inline_icon(
                                                ui,
                                                14.0,
                                                crate::svg_assets::UiIcon::Check,
                                                tokens.green,
                                            );
                                        },
                                    );
                                });
                            }
                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(10.0);
                        };
                        if topbar_t >= 0.999 {
                            render_desktop_topbar(ui);
                        } else {
                            let full_h = if topbar_narrow { 92.0_f32 } else { 66.0_f32 };
                            let vis_h = (full_h * topbar_t).round();
                            let avail_w = ui.available_width();
                            let (clip_rect, _) = ui.allocate_exact_size(
                                egui::vec2(avail_w, vis_h),
                                egui::Sense::hover(),
                            );
                            let child_rect = egui::Rect::from_min_size(
                                egui::pos2(clip_rect.min.x, clip_rect.min.y - (full_h - vis_h)),
                                egui::vec2(avail_w, full_h),
                            );
                            ui.scope_builder(egui::UiBuilder::new().max_rect(child_rect), |ui| {
                                ui.set_clip_rect(clip_rect);
                                ui.multiply_opacity(topbar_t.powf(0.6));
                                render_desktop_topbar(ui);
                            });
                        }
                        if topbar_reload {
                            self.reload_from_disk();
                        }
                        if topbar_theme {
                            self.cycle_theme();
                        }
                    }
                    if compact {
                        ui.add_space(1.0);
                        ui.separator();
                        ui.add_space(2.0);
                    }
                }

                // Read-only recovery banner if store.load() failed (blocks destructive saves).
                if let Some(err) = self.load_error.clone() {
                    let mut retry = false;
                    let mut unlock = false;
                    egui::Frame::new()
                        .fill(tokens.panel_strong)
                        .stroke(egui::Stroke::new(1.5, tokens.red))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(format!("Could not load saved data (saves paused to protect your files): {err}"))
                                    .color(tokens.red)
                                    .strong(),
                            );
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .button(self.t_or("app.retryReload", "Retry reload"))
                                    .clicked()
                                {
                                    retry = true;
                                }
                                if ui
                                    .button(self.t_or("app.startFreshAnyway", "Start fresh anyway"))
                                    .clicked()
                                {
                                    unlock = true;
                                }
                            });
                        });
                    ui.add_space(10.0);
                    if retry {
                        match self.store.load() {
                            Ok(data) => {
                                self.data = data;
                                self.load_error = None;
                                self.reload_locale();
                                self.notify_data_replaced();
                                self.set_status("Data reloaded");
                            }
                            Err(e) => {
                                self.load_error = Some(e.clone());
                                self.set_status(format!("Reload failed: {e}"));
                            }
                        }
                    } else if unlock {
                        self.load_error = None;
                        self.set_status("Unlocked saving for current session.");
                    }
                }

                // Warn when classic Tauri Word Hunter is also running on the shared data folder.
                if self.legacy_tauri_warning {
                    let mut dismiss = false;
                    egui::Frame::new()
                        .fill(tokens.panel_strong)
                        .stroke(egui::Stroke::new(1.5, tokens.amber))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new(
                                        "Classic Word Hunter (Tauri) is also running on the shared data folder. Close one copy before editing to avoid save conflicts.",
                                    )
                                    .color(tokens.amber),
                                );
                                if ui
                                    .button(self.t_or("reader.aiDismiss", "Dismiss"))
                                    .clicked()
                                {
                                    dismiss = true;
                                }
                            });
                        });
                    ui.add_space(8.0);
                    if dismiss {
                        self.legacy_tauri_warning = false;
                    }
                }

                // First-run privacy & network transparency banner (production D4).
                if !focus_reader && !self.data.prefs.privacy_choice_made {
                    let banner_title = self.t("privacy.bannerTitle");
                    let banner_body = self.t("privacy.bannerBody");
                    let offline_label = self.t("privacy.offlineChoice");
                    let online_label = self.t("privacy.onlineChoice");
                    let settings_label = self.t("privacy.reviewSettings");
                    let mut action: Option<u8> = None;
                    egui::Frame::new()
                        .fill(tokens.panel)
                        .stroke(egui::Stroke::new(1.0, tokens.line))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(14))
                        .show(ui, |ui| {
                            let wide = ui.available_width() >= 820.0;
                            let mut draw_btn = |ui: &mut egui::Ui, id: u8| {
                                let resp = match id {
                                    1 => ui.add(
                                        egui::Button::new(
                                            egui::RichText::new(&offline_label)
                                                .strong()
                                                .color(tokens.accent_ink),
                                        )
                                        .fill(tokens.accent)
                                        .min_size(egui::vec2(0.0, 34.0)),
                                    ),
                                    2 => ui.add(
                                        egui::Button::new(
                                            egui::RichText::new(&online_label).color(tokens.ink),
                                        )
                                        .fill(tokens.panel_strong)
                                        .stroke(egui::Stroke::new(1.0, tokens.line))
                                        .min_size(egui::vec2(0.0, 34.0)),
                                    ),
                                    _ => ui.add(
                                        egui::Button::new(
                                            egui::RichText::new(&settings_label)
                                                .color(tokens.muted),
                                        )
                                        .fill(egui::Color32::TRANSPARENT)
                                        .stroke(egui::Stroke::new(1.0, tokens.line))
                                        .min_size(egui::vec2(0.0, 34.0)),
                                    ),
                                };
                                if resp.clicked() {
                                    action = Some(id);
                                }
                            };
                            if wide {
                                ui.horizontal(|ui| {
                                    let copy_w = (ui.available_width() - 390.0).max(200.0);
                                    ui.vertical(|ui| {
                                        ui.set_width(copy_w);
                                        ui.label(
                                            egui::RichText::new(&banner_title)
                                                .strong()
                                                .color(tokens.ink),
                                        );
                                        ui.add_space(2.0);
                                        ui.label(
                                            egui::RichText::new(&banner_body)
                                                .small()
                                                .color(tokens.muted),
                                        );
                                    });
                                    ui.add_space(16.0);
                                    // Place in reverse under right_to_left so buttons read
                                    // left-to-right: Stay offline | Keep online features | Settings.
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            draw_btn(ui, 3);
                                            draw_btn(ui, 2);
                                            draw_btn(ui, 1);
                                        },
                                    );
                                });
                            } else {
                                ui.vertical(|ui| {
                                    ui.label(
                                        egui::RichText::new(&banner_title)
                                            .strong()
                                            .color(tokens.ink),
                                    );
                                    ui.add_space(2.0);
                                    ui.label(
                                        egui::RichText::new(&banner_body)
                                            .small()
                                            .color(tokens.muted),
                                    );
                                    ui.add_space(8.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        draw_btn(ui, 1);
                                        draw_btn(ui, 2);
                                        draw_btn(ui, 3);
                                    });
                                });
                            }
                        });
                    ui.add_space(10.0);
                    match action {
                        Some(1) => {
                            self.data.prefs.auto_translate_words = false;
                            self.data.prefs.offline_only = true;
                            self.data.prefs.use_edge_tts = false;
                            self.data.prefs.tts_engine = "system".to_string();
                            self.data.prefs.auto_tts_on_word_focus = false;
                            self.data.prefs.auto_tts_on_flashcard_open = false;
                            self.data.prefs.ai_explanation_auto_trigger = false;
                            self.data.prefs.disable_update_check = true;
                            self.data.prefs.privacy_choice_made = true;
                            sync_ocr_runtime_prefs(&self.data.prefs);
                            self.save();
                            let msg = self.privacy_offline_applied_msg();
                            self.set_status(msg);
                        }
                        Some(2) => {
                            self.data.prefs.offline_only = false;
                            self.data.prefs.privacy_choice_made = true;
                            sync_ocr_runtime_prefs(&self.data.prefs);
                            self.save();
                            let msg = self.t("toast.privacyOnlineConfirmed");
                            self.set_status(msg);
                        }
                        Some(3) => {
                            self.data.prefs.privacy_choice_made = true;
                            self.save();
                            self.goto(View::Settings);
                        }
                        _ => {}
                    }
                }

                crate::views::flashcards::set_allow_online_images(
                    self.data.prefs.online_auto_allowed(),
                );
                if self.view != self.last_animated_view {
                    if self.view != View::Reader {
                        self.flush_reader_debounced_saves();
                        self.stop_reader_media();
                    }
                    if self.view == View::Flashcards || self.last_animated_view == View::Flashcards {
                        self.flashcards.revealed = false;
                        self.flashcards.last_card_rect = None;
                    }
                    self.last_animated_view = self.view;
                    self.view_transition_at = anim_now;
                    self.view_switched_this_frame = true;
                }
                let view_dur = crate::anim::dur(crate::anim::MED_DUR);
                let v_t = if view_dur <= 0.0 {
                    1.0
                } else {
                    ((anim_now - self.view_transition_at) as f32 / view_dur).clamp(0.0, 1.0)
                };
                if v_t < 1.0 {
                    ctx.request_repaint();
                    let e = crate::anim::ease_out_cubic(v_t);
                    ui.add_space((1.0 - e) * 8.0);
                    ui.multiply_opacity(0.50 + 0.50 * e);
                }
                // Explicit root Id isolates every view's widget auto-IDs from conditional
                // panels (ime-spacer, android-ime-bar, desktop sidebar, topbar, banners)
                // so toggling the soft keyboard or sidebar never drops TextEdit focus.
                let view_rect = ui.available_rect_before_wrap();
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .scope_id(egui::Id::unique(("wh-view-root", self.view as u8)))
                        .max_rect(view_rect),
                    |ui| match self.view {
                        View::Library => crate::views::library::show(self, ui),
                        View::Reader => crate::views::reader::show(self, ui),
                        View::Translator => crate::views::translator::show(self, ui),
                        View::Discover => crate::views::discover::show(self, ui),
                        View::Vocabulary => crate::views::vocab::show(self, ui),
                        View::Flashcards => crate::views::flashcards::show(self, ui),
                        View::Graphs => crate::views::graphs::show(self, ui),
                        View::Export => crate::views::export::show(self, ui),
                        View::Settings => crate::views::settings::show(self, ui),
                        View::Help => crate::views::help::show(self, ui),
                    },
                );
                self.global_ai_explain_requested = false;
            });

        // Transient floating toast overlay (KDE Plasma pop-in/fade-out).
        let toast_ttl = std::time::Duration::from_millis(4500);
        if let (Some(msg), Some(shown_at)) = (self.status.clone(), self.status_at) {
            let elapsed = shown_at.elapsed();
            if elapsed >= toast_ttl {
                self.status = None;
                self.status_at = None;
            } else {
                let remaining = toast_ttl - elapsed;
                let enter_dur = crate::anim::dur(0.18);
                let exit_dur = crate::anim::dur(0.25);
                let in_t = if enter_dur <= 0.0 {
                    1.0
                } else {
                    (elapsed.as_secs_f32() / enter_dur).clamp(0.0, 1.0)
                };
                let out_t = if exit_dur <= 0.0 {
                    1.0
                } else {
                    (remaining.as_secs_f32() / exit_dur).clamp(0.0, 1.0)
                };
                if in_t < 1.0 || out_t < 1.0 {
                    ctx.request_repaint();
                } else {
                    let next_wake = remaining.saturating_sub(std::time::Duration::from_millis(260));
                    ctx.request_repaint_after(next_wake.max(std::time::Duration::from_millis(16)));
                }
                let alpha = crate::anim::ease_out_cubic(in_t) * crate::anim::ease_out_cubic(out_t);
                let slide_y = (1.0 - alpha) * 12.0;
                let pocket_sheet_open =
                    compact && self.view == View::Reader && self.reader.pocket_sheet_rect.is_some();
                let (align, offset) = if pocket_sheet_open || self.safe_insets.4 > 10.0 {
                    (
                        egui::Align2::CENTER_TOP,
                        egui::vec2(0.0, self.safe_insets.0 + 70.0 - slide_y),
                    )
                } else if compact {
                    (
                        egui::Align2::CENTER_BOTTOM,
                        egui::vec2(0.0, -(64.0 + self.safe_insets.1) + slide_y),
                    )
                } else {
                    (
                        egui::Align2::RIGHT_BOTTOM,
                        egui::vec2(
                            -(20.0 + self.safe_insets.3),
                            -(20.0 + self.safe_insets.1) + slide_y,
                        ),
                    )
                };
                let toast_area = egui::Area::new(egui::Id::unique("toast-overlay"))
                    .order(egui::Order::Foreground)
                    .anchor(align, offset)
                    .show(&ctx, |ui| {
                        ui.multiply_opacity(alpha);
                        let toast_frame = egui::Frame::new()
                            .fill(tokens.toast_bg)
                            .stroke(glass_card_stroke(&tokens))
                            .corner_radius(egui::CornerRadius::same(if tokens.glass { 10 } else { 8 }))
                            .shadow(if tokens.glass {
                                egui::Shadow {
                                    offset: [0, 8],
                                    blur: 22,
                                    spread: 0,
                                    color: egui::Color32::from_black_alpha(110),
                                }
                            } else {
                                egui::Shadow::NONE
                            })
                            .inner_margin(egui::Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_max_width(
                                    (ctx.content_rect().width() - 48.0).clamp(200.0, 420.0),
                                );
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(msg)
                                            .font(crate::app::semibold_font(
                                                13.5,
                                                &self.data.prefs.theme,
                                            ))
                                            .color(tokens.toast_ink),
                                    )
                                    .wrap()
                                    .sense(egui::Sense::click()),
                                )
                            });
                        paint_glass_sheen(ui.painter(), toast_frame.response.rect, 10, &tokens);
                        toast_frame.inner
                    });
                if toast_area.inner.clicked() {
                    self.status = None;
                    self.status_at = None;
                }
            }
        }

        self.poll_ocr_regen_worker(ui.ctx());
        if self.show_onboarding {
            self.show_onboarding_window(ui.ctx());
        }
        if self.update_available.is_some() {
            self.show_update_window(ui.ctx());
        }
        if self.quick_translator.open {
            self.show_quick_translator_window(ui.ctx());
        }
        if self.ocr_regen.open {
            self.show_ocr_regen_window(ui.ctx());
        }
        let overlay_sig_after = (
            self.any_modal_open(),
            self.sidebar_open,
            self.reader.pocket_options_open,
            self.selected_word_key.is_some(),
            self.reader.transient_range.is_some(),
        );
        if overlay_sig_after != overlay_sig_before {
            ctx.request_repaint();
        }
        #[cfg(target_os = "android")]
        {
            if let Some(prev) = restore_surrender_focus {
                ctx.options_mut(|o| o.input_options.surrender_focus_on = prev);
            }
            // Keep our Android IME bridge synced with the focused TextEdit while
            // suppressing egui-winit's own PlatformOutput.ime handling (which calls
            // InputMethodManager.showSoftInput on decorView and breaks diacritics).
            let prev_had_ime = self.android_last_ime.is_some();
            let focused_after = ctx.memory(|m| m.focused());
            let cur_ime = ctx.output(|o| o.ime.clone());
            match (focused_after, cur_ime.clone()) {
                (Some(fid), Some(ime_out)) => {
                    self.android_last_ime = Some((fid, ime_out));
                }
                (Some(fid), None) => {
                    if let Some((cached_id, _)) = &self.android_last_ime {
                        if *cached_id != fid {
                            self.android_last_ime = None;
                        }
                    }
                }
                (None, _) => {
                    self.android_last_ime = None;
                }
            }
            ctx.output_mut(|o| o.ime = None);
            let desired_bridge = self.android_last_ime.as_ref().map(|(fid, ime_out)| {
                let purpose = match ime_out.purpose {
                    egui::IMEPurpose::Password => 1,
                    _ => 0,
                };
                (fid.value(), purpose)
            });
            let interrupt = cur_ime
                .as_ref()
                .is_some_and(|ime_out| ime_out.should_interrupt_composition);
            let retap_reopen = self.safe_insets.4 <= 0.5
                && desired_bridge.is_some()
                && desired_bridge == self.android_ime_bridge_state
                && ctx.input(|i| i.pointer.any_released());
            if desired_bridge != self.android_ime_bridge_state
                || (desired_bridge.is_some() && (interrupt || retap_reopen))
            {
                match desired_bridge {
                    Some((fid, purpose)) => {
                        let restart = interrupt
                            || self.android_ime_bridge_state.is_some_and(|(pf, pp)| {
                                pf != fid || pp != purpose
                            });
                        crate::android_jni::set_ime_focus(fid, true, purpose, restart);
                    }
                    None => {
                        crate::android_jni::set_ime_focus(0, false, 0, false);
                    }
                }
                self.android_ime_bridge_state = desired_bridge;
            }
            if prev_had_ime != self.android_last_ime.is_some() {
                ctx.request_repaint();
            }
            // Forward every egui CopyText command to Android's system ClipboardManager.
            ctx.output(|o| {
                for cmd in &o.commands {
                    if let egui::OutputCommand::CopyText(text) = cmd {
                        crate::android_jni::set_clipboard_text(text);
                    }
                }
            });
        }
        crate::profiler::end_frame(ui.ctx());
    }
}
