//! Liquid Glass 3D Design System tokens (Dark espresso/coral default + Warm cream light).
//! Radii: r-sm=10, r-md=14, r-lg=22, r-xl=28.
//! Breakpoints: rail collapses < 860px, charts collapse < 1020px, KDS collapses < 980px.

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle, Visuals};
use std::sync::Arc;
use bhojantra_core::ThemeMode;

pub const FONT_SERIF_BOLD: &str = "cwc_sans_bold";

/// Returns CWC brand bold humanist sans-serif (`Hind Bold`, bundled SIL OFL 1.1) at `size`.
pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_SERIF_BOLD.into()))
}

fn read_first_font(candidates: &[&str]) -> Option<Vec<u8>> {
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

/// Installs CWC GKP's bundled humanist sans-serif brand fonts (`Hind-Regular.ttf`
/// & `Hind-Bold.ttf`, SIL OFL 1.1) identically on macOS, Windows, and Android for
/// ultra-legible POS readability across Latin, Devanagari, and `₹` (U+20B9).
/// Preserves true monospace (`Hack`) for IDs, QR tokens, and numeric codes.
pub fn install_fonts(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();
    let default_prop = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    let hind_regular = include_bytes!("../assets/fonts/Hind-Regular.ttf").to_vec();
    let hind_bold = include_bytes!("../assets/fonts/Hind-Bold.ttf").to_vec();

    defs.font_data.insert(
        "cwc_hind_regular".to_owned(),
        Arc::new(FontData::from_owned(hind_regular)),
    );
    defs.font_data.insert(
        "cwc_hind_bold".to_owned(),
        Arc::new(FontData::from_owned(hind_bold)),
    );

    let mut prop_list = vec!["cwc_hind_regular".to_owned()];
    let mut bold_list = vec!["cwc_hind_bold".to_owned(), "cwc_hind_regular".to_owned()];

    // Add Android system fallback only for rare emoji/glyph gaps beyond Hind.
    let mut fallback_keys = Vec::new();
    if cfg!(target_os = "android") {
        for (key, paths) in [
            ("android_roboto", &["/system/fonts/Roboto-Regular.ttf"][..]),
            ("android_deva", &["/system/fonts/NotoSansDevanagari-VF.ttf"][..]),
        ] {
            if let Some(bytes) = read_first_font(paths) {
                defs.font_data.insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
                fallback_keys.push(key.to_owned());
            }
        }
    }
    prop_list.extend(fallback_keys.iter().cloned());
    prop_list.extend(default_prop.clone());
    defs.families.insert(FontFamily::Proportional, prop_list);

    bold_list.extend(fallback_keys);
    bold_list.extend(default_prop);
    defs.families
        .insert(FontFamily::Name(FONT_SERIF_BOLD.into()), bold_list);

    ctx.set_fonts(defs);
}

pub const RAIL_WIDTH: f32 = 252.0;
pub const BREAKPOINT_RAIL_COLLAPSE: f32 = 860.0;
pub const BREAKPOINT_KDS_STACK: f32 = 980.0;
pub const BREAKPOINT_CHARTS_STACK: f32 = 1020.0;

pub const R_SM: u8 = 10;
pub const R_MD: u8 = 14;
pub const R_LG: u8 = 22;
pub const R_XL: u8 = 28;

pub const KDS_MIN_BTN_H: f32 = 48.0;

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub paper: Color32,
    pub glass_solid: Color32,
    pub surface: Color32,
    pub surface_elev: Color32,
    pub surface_input: Color32,
    pub espresso: Color32,
    pub espresso_deep: Color32,
    pub coral: Color32,
    pub coral_hover: Color32,
    pub coral_ink: Color32,
    pub brand_primary: Color32,
    pub brand_accent: Color32,
    pub amber: Color32,
    pub ink: Color32,
    pub muted: Color32,
    pub line: Color32,
    pub line_strong: Color32,
    pub ok: Color32,
    pub ok_bg: Color32,
    pub ok_ink: Color32,
    pub warn: Color32,
    pub warn_bg: Color32,
    pub warn_ink: Color32,
    pub bad: Color32,
    pub bad_bg: Color32,
    pub bad_ink: Color32,
    pub info: Color32,
    pub info_bg: Color32,
    pub info_ink: Color32,
    pub glow_1: Color32, // Top-left amber glow (12% 4%)
    pub glow_2: Color32, // Top-right coral glow (88% 12%)
    pub glow_3: Color32, // Bottom-right crimson-roast glow (72% 88%)
    pub glow_4: Color32, // Bottom-left subtle emerald glow (18% 82%)
    pub modal_scrim: Color32,
    pub shadow_soft: Color32,
}

impl Palette {
    pub fn for_mode(mode: ThemeMode, glass_intensity: f32) -> Self {
        let g = glass_intensity.clamp(0.35, 1.0);
        match mode {
            ThemeMode::Dark => Self {
                is_dark: true,
                // --paper:#120404, --glass-solid:#230B0B, --surface:#240C0C
                paper: Color32::from_rgb(0x12, 0x04, 0x04),
                glass_solid: Color32::from_rgba_unmultiplied(0x23, 0x0B, 0x0B, (186.0 + 36.0 * g) as u8),
                surface: Color32::from_rgba_unmultiplied(0x24, 0x0C, 0x0C, (132.0 + 54.0 * g) as u8),
                surface_elev: Color32::from_rgba_unmultiplied(0x32, 0x13, 0x11, (148.0 + 50.0 * g) as u8),
                surface_input: Color32::from_rgba_unmultiplied(0x0E, 0x04, 0x04, 178),
                espresso: Color32::from_rgb(0x4B, 0x2E, 0x1E),
                espresso_deep: Color32::from_rgb(0x32, 0x1E, 0x13),
                coral: Color32::from_rgb(0xFF, 0x78, 0x52),
                coral_hover: Color32::from_rgb(0xFF, 0x8A, 0x68),
                coral_ink: Color32::from_rgb(0xFF, 0x9A, 0x7D),
                brand_primary: Color32::from_rgb(0xFF, 0xF6, 0xED),
                brand_accent: Color32::from_rgb(0xFF, 0x64, 0x3B),
                amber: Color32::from_rgb(0xF7, 0x9D, 0x3B),
                ink: Color32::from_rgb(0xFF, 0xF8, 0xF2),
                muted: Color32::from_rgb(0xE2, 0xCE, 0xC6),
                line: Color32::from_rgba_unmultiplied(0xFF, 0xF0, 0xE4, 31),
                line_strong: Color32::from_rgba_unmultiplied(0xFF, 0xF0, 0xE4, 58),
                ok: Color32::from_rgb(0x3D, 0xBE, 0x70),
                ok_bg: Color32::from_rgba_unmultiplied(0x3D, 0xBE, 0x70, 42),
                ok_ink: Color32::from_rgb(0x7E, 0xEB, 0xA8),
                warn: Color32::from_rgb(0xF7, 0x9D, 0x3B),
                warn_bg: Color32::from_rgba_unmultiplied(0xF7, 0x9D, 0x3B, 42),
                warn_ink: Color32::from_rgb(0xFF, 0xCC, 0x88),
                bad: Color32::from_rgb(0xFF, 0x8E, 0x6D),
                bad_bg: Color32::from_rgba_unmultiplied(0xFF, 0x64, 0x3B, 48),
                bad_ink: Color32::from_rgb(0xFF, 0xB4, 0xA0),
                info: Color32::from_rgb(0x82, 0xC0, 0xFF),
                info_bg: Color32::from_rgba_unmultiplied(0x82, 0xC0, 0xFF, 38),
                info_ink: Color32::from_rgb(0xB5, 0xDA, 0xFF),
                // Rich atmospheric liquid-mesh colors (amber, coral, crimson-roast, emerald):
                glow_1: Color32::from_rgba_unmultiplied(247, 157, 59, 98),
                glow_2: Color32::from_rgba_unmultiplied(255, 102, 59, 92),
                glow_3: Color32::from_rgba_unmultiplied(178, 36, 52, 90),
                glow_4: Color32::from_rgba_unmultiplied(61, 190, 112, 44),
                modal_scrim: Color32::from_rgba_unmultiplied(0x0A, 0x02, 0x02, 185),
                shadow_soft: Color32::from_rgba_unmultiplied(0, 0, 0, 96),
            },
            ThemeMode::Light => Self {
                is_dark: false,
                // --paper:#F7EFE7, --glass-solid:#FFF7F0, --surface:#FFF9F3
                paper: Color32::from_rgb(0xF7, 0xEF, 0xE7),
                glass_solid: Color32::from_rgba_unmultiplied(0xFF, 0xF7, 0xF0, (206.0 + 32.0 * g) as u8),
                surface: Color32::from_rgba_unmultiplied(0xFF, 0xF9, 0xF3, (162.0 + 52.0 * g) as u8),
                surface_elev: Color32::from_rgba_unmultiplied(0xFF, 0xFB, 0xF6, (176.0 + 48.0 * g) as u8),
                surface_input: Color32::from_rgba_unmultiplied(0xFF, 0xFD, 0xFA, 232),
                espresso: Color32::from_rgb(0x4B, 0x2E, 0x1E),
                espresso_deep: Color32::from_rgb(0x2B, 0x12, 0x0C),
                coral: Color32::from_rgb(0xE0, 0x52, 0x2A),
                coral_hover: Color32::from_rgb(0xC9, 0x43, 0x1E),
                coral_ink: Color32::from_rgb(0xB3, 0x3A, 0x16),
                brand_primary: Color32::from_rgb(0x2B, 0x12, 0x0C),
                brand_accent: Color32::from_rgb(0xDF, 0x4B, 0x22),
                amber: Color32::from_rgb(0xB8, 0x65, 0x0A),
                ink: Color32::from_rgb(0x21, 0x0A, 0x07),
                muted: Color32::from_rgb(0x52, 0x35, 0x2E),
                line: Color32::from_rgba_unmultiplied(0x4B, 0x2E, 0x1E, 32),
                line_strong: Color32::from_rgba_unmultiplied(0x4B, 0x2E, 0x1E, 62),
                ok: Color32::from_rgb(0x16, 0x7A, 0x40),
                ok_bg: Color32::from_rgba_unmultiplied(0x16, 0x7A, 0x40, 26),
                ok_ink: Color32::from_rgb(0x12, 0x62, 0x33),
                warn: Color32::from_rgb(0x9E, 0x54, 0x04),
                warn_bg: Color32::from_rgba_unmultiplied(0xB8, 0x65, 0x0A, 28),
                warn_ink: Color32::from_rgb(0x7A, 0x40, 0x02),
                bad: Color32::from_rgb(0xB0, 0x26, 0x17),
                bad_bg: Color32::from_rgba_unmultiplied(0xB0, 0x26, 0x17, 24),
                bad_ink: Color32::from_rgb(0x8E, 0x1C, 0x10),
                info: Color32::from_rgb(0x17, 0x57, 0xA6),
                info_bg: Color32::from_rgba_unmultiplied(0x17, 0x57, 0xA6, 24),
                info_ink: Color32::from_rgb(0x13, 0x46, 0x88),
                // Light theme 4-glow atmospheric mesh matching warm cream theme:
                // rgba(247,157,59,0.20), rgba(255,120,82,0.18), rgba(148,72,44,0.10), rgba(61,190,112,0.08)
                glow_1: Color32::from_rgba_unmultiplied(247, 157, 59, 86),
                glow_2: Color32::from_rgba_unmultiplied(255, 112, 72, 78),
                glow_3: Color32::from_rgba_unmultiplied(186, 86, 56, 48),
                glow_4: Color32::from_rgba_unmultiplied(61, 190, 112, 36),
                modal_scrim: Color32::from_rgba_unmultiplied(0x24, 0x0B, 0x08, 128),
                shadow_soft: Color32::from_rgba_unmultiplied(0x2B, 0x12, 0x0C, 30),
            },
        }
    }
}

pub fn apply_egui_theme(ctx: &egui::Context, p: &Palette) {
    let mut visuals = if p.is_dark { Visuals::dark() } else { Visuals::light() };
    visuals.panel_fill = p.paper;
    visuals.window_fill = p.glass_solid;
    visuals.extreme_bg_color = p.surface_input;
    visuals.faint_bg_color = p.surface_elev;
    visuals.override_text_color = Some(p.ink);
    visuals.selection.bg_fill = p.coral.gamma_multiply(0.32);
    visuals.selection.stroke = Stroke::new(1.0, p.coral);
    visuals.window_corner_radius = CornerRadius::same(R_LG);
    visuals.window_stroke = Stroke::new(1.0, p.line_strong);
    visuals.window_shadow = Shadow {
        offset: [0, 12],
        blur: 32,
        spread: 0,
        color: p.shadow_soft,
    };

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.ink);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(R_SM);

    visuals.widgets.inactive.bg_fill = p.surface_elev;
    visuals.widgets.inactive.weak_bg_fill = p.surface_elev;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.line);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.ink);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(R_SM);

    visuals.widgets.hovered.bg_fill = p.surface_elev;
    visuals.widgets.hovered.weak_bg_fill = p.coral.gamma_multiply(0.16);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.coral.gamma_multiply(0.75));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.2, p.ink);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(R_SM);

    visuals.widgets.active.bg_fill = p.coral;
    visuals.widgets.active.weak_bg_fill = p.coral;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.coral);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(R_SM);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = egui::vec2(10.0, 10.0);
    style.spacing.button_padding = egui::vec2(14.0, 9.0);
    style.spacing.window_margin = Margin::same(18);
    style.spacing.interact_size = egui::vec2(40.0, 38.0);
    style.text_styles.insert(TextStyle::Heading, bold_font(23.0));
    style.text_styles.insert(TextStyle::Body, FontId::proportional(14.5));
    style.text_styles.insert(TextStyle::Button, bold_font(14.0));
    style.text_styles.insert(TextStyle::Small, FontId::proportional(12.5));
    style.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
    ctx.set_global_style(style);
}
