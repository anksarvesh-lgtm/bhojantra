//! Reusable Liquid Glass 3D widgets: ambient glow backdrop, glass cards,
//! hover-lift KPI tiles, pills, charts, buttons, QR matrix preview, and brand mark.

use crate::theme::{Palette, R_LG, R_MD, R_SM};
use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Frame, Margin, Rect,
    Response, RichText, Sense, Shadow, Stroke, StrokeKind, Ui,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillTone {
    Ok,
    Warn,
    Bad,
    Info,
    Neutral,
}

impl PillTone {
    pub fn colors(self, p: &Palette) -> (Color32, Color32, Color32) {
        match self {
            PillTone::Ok => (p.ok_bg, p.ok_ink, p.ok),
            PillTone::Warn => (p.warn_bg, p.warn_ink, p.warn),
            PillTone::Bad => (p.bad_bg, p.bad_ink, p.bad),
            PillTone::Info => (p.info_bg, p.info_ink, p.info),
            PillTone::Neutral => (p.surface_elev, p.muted, p.line_strong),
        }
    }
}

/// Paints one hardware-interpolated radial gradient disc (zero banding, 1 draw call).
fn paint_radial_glow(painter: &egui::Painter, center: egui::Pos2, radius: f32, color: Color32) {
    let segs: u32 = 48;
    let mut mesh = egui::Mesh::default();
    let edge = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 0);
    // Mid-stop smooths perceptual falloff matching CSS `transparent 54%`.
    let mid_r = radius * 0.52;
    let mid_c = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), (color.a() as f32 * 0.42) as u8);

    mesh.colored_vertex(center, color);
    for i in 0..segs {
        let ang = (i as f32 / segs as f32) * std::f32::consts::TAU;
        mesh.colored_vertex(center + vec2(ang.cos() * mid_r, ang.sin() * mid_r), mid_c);
    }
    for i in 0..segs {
        let ang = (i as f32 / segs as f32) * std::f32::consts::TAU;
        mesh.colored_vertex(center + vec2(ang.cos() * radius, ang.sin() * radius), edge);
    }

    for i in 0..segs {
        let next = (i + 1) % segs;
        let m0 = 1 + i;
        let m1 = 1 + next;
        let o0 = 1 + segs + i;
        let o1 = 1 + segs + next;
        mesh.add_triangle(0, m0, m1);
        mesh.add_triangle(m0, o0, o1);
        mesh.add_triangle(m0, o1, m1);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Paints a living **Liquid Glass** atmospheric canvas: 5 softly morphing
/// organic fluid blobs (multi-harmonic GPU radial meshes) + 2 flowing caustic
/// silk wave ribbons + pointer/touch-following liquid lens glow.
pub fn paint_ambient_backdrop(painter: &egui::Painter, rect: Rect, p: &Palette) {
    let ctx = painter.ctx().clone();
    let reduced = crate::motion::is_reduced_motion(&ctx);
    let t = if reduced {
        0.0
    } else {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
        crate::motion::anim_time(&ctx) as f32
    };

    let prev_clip = painter.clip_rect();
    let clipped = painter.with_clip_rect(rect);
    clipped.rect_filled(rect, 0.0, p.paper);

    let scale = (rect.width().max(rect.height()) / 1280.0).clamp(0.55, 1.45);
    let w = rect.width();
    let h = rect.height();

    // 5 continuously orbiting & morphing organic liquid blobs
    crate::motion::paint_liquid_blob(
        &clipped,
        pos2(rect.left() + w * (0.16 + 0.12 * (t * 0.42).sin()), rect.top() + h * (0.18 + 0.10 * (t * 0.31).cos())),
        420.0 * scale,
        t,
        0.0,
        p.glow_1,
    );
    crate::motion::paint_liquid_blob(
        &clipped,
        pos2(rect.left() + w * (0.82 + 0.11 * (t * 0.36 + 1.8).cos()), rect.top() + h * (0.24 + 0.12 * (t * 0.44 + 0.6).sin())),
        380.0 * scale,
        t * 1.1,
        2.1,
        p.glow_2,
    );
    crate::motion::paint_liquid_blob(
        &clipped,
        pos2(rect.left() + w * (0.68 + 0.14 * (t * 0.28 + 3.1).sin()), rect.top() + h * (0.78 + 0.10 * (t * 0.39 + 1.2).cos())),
        400.0 * scale,
        t * 0.9,
        4.3,
        p.glow_3,
    );
    crate::motion::paint_liquid_blob(
        &clipped,
        pos2(rect.left() + w * (0.24 + 0.13 * (t * 0.33 + 4.5).cos()), rect.top() + h * (0.76 + 0.09 * (t * 0.29 + 2.4).sin())),
        320.0 * scale,
        t * 1.05,
        6.0,
        p.glow_4,
    );
    // Warm liquid pearl highlight drifting through center-upper glass
    let pearl = if p.is_dark {
        Color32::from_rgba_unmultiplied(255, 224, 198, 28)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 86)
    };
    crate::motion::paint_liquid_blob(
        &clipped,
        pos2(rect.left() + w * (0.50 + 0.22 * (t * 0.47).sin()), rect.top() + h * (0.46 + 0.16 * (t * 0.37).cos())),
        280.0 * scale,
        t * 1.25,
        3.4,
        pearl,
    );

    // 2 flowing caustic silk light ribbons
    let rib1 = if p.is_dark {
        Color32::from_rgba_unmultiplied(255, 168, 120, 26)
    } else {
        Color32::from_rgba_unmultiplied(255, 145, 95, 34)
    };
    let rib2 = if p.is_dark {
        Color32::from_rgba_unmultiplied(255, 238, 222, 18)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 68)
    };
    crate::motion::paint_caustic_ribbon(&clipped, rect, t, 0.0, 0.34, 48.0 * scale, rib1);
    crate::motion::paint_caustic_ribbon(&clipped, rect, t * 1.15, 2.3, 0.68, 42.0 * scale, rib2);

    // Living warm floating particles across the entire canvas
    if !reduced {
        crate::motion::paint_living_particles(&clipped, rect, t, p.is_dark);
    }

    // Pointer / touch-tracking liquid lens halo
    if !reduced {
        if let Some(ptr) = ctx.pointer_latest_pos() {
            if rect.contains(ptr) {
                let spot = if p.is_dark {
                    Color32::from_rgba_unmultiplied(0xFF, 0x90, 0x62, 34)
                } else {
                    Color32::from_rgba_unmultiplied(0xFF, 0x9B, 0x6B, 42)
                };
                paint_radial_glow(&clipped, ptr, 240.0 * scale.clamp(0.7, 1.15), spot);
            }
        }
    }
    let _ = prev_clip;
}

/// Crisp vector navigation icon drawn directly on the canvas (zero missing-glyph boxes).
pub fn nav_icon(ui: &mut Ui, sec: bhojantra_core::NavSection, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
    let pt = ui.painter();
    let s = Stroke::new(1.5, color);
    let c = rect.center();
    match sec {
        bhojantra_core::NavSection::Dashboard => {
            for (dx, dy) in [(-3.6, -3.6), (3.6, -3.6), (-3.6, 3.6), (3.6, 3.6)] {
                pt.rect_stroke(Rect::from_center_size(c + vec2(dx, dy), vec2(5.2, 5.2)), CornerRadius::same(1), s, StrokeKind::Inside);
            }
        }
        bhojantra_core::NavSection::Pos => {
            pt.rect_stroke(Rect::from_center_size(c, vec2(12.5, 11.0)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.line_segment([pos2(rect.left() + 2.0, c.y - 1.2), pos2(rect.right() - 2.0, c.y - 1.2)], s);
            pt.circle_filled(pos2(c.x - 2.8, c.y + 2.4), 1.1, color);
            pt.circle_filled(pos2(c.x + 2.8, c.y + 2.4), 1.1, color);
        }
        bhojantra_core::NavSection::KitchenKds => {
            pt.rect_stroke(Rect::from_center_size(c + vec2(0.0, 0.8), vec2(13.0, 9.6)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.line_segment([pos2(c.x - 3.5, c.y - 5.2), pos2(c.x + 3.5, c.y - 5.2)], s);
            pt.line_segment([pos2(c.x - 3.5, c.y + 1.0), pos2(c.x + 3.5, c.y + 1.0)], s);
        }
        bhojantra_core::NavSection::Orders => {
            for dy in [-4.0, 0.0, 4.0] {
                pt.line_segment([pos2(rect.left() + 2.5, c.y + dy), pos2(rect.right() - 2.5, c.y + dy)], s);
            }
        }
        bhojantra_core::NavSection::Cashbook => {
            pt.rect_stroke(Rect::from_center_size(c, vec2(13.5, 9.5)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.circle_stroke(c, 2.5, s);
        }
        bhojantra_core::NavSection::TablesRooms => {
            pt.rect_stroke(Rect::from_center_size(c - vec2(0.0, 1.5), vec2(12.5, 4.5)), CornerRadius::same(1), s, StrokeKind::Inside);
            pt.line_segment([pos2(c.x - 4.5, c.y + 0.8), pos2(c.x - 4.5, c.y + 5.5)], s);
            pt.line_segment([pos2(c.x + 4.5, c.y + 0.8), pos2(c.x + 4.5, c.y + 5.5)], s);
        }
        bhojantra_core::NavSection::Catalog => {
            pt.circle_stroke(c, 5.5, s);
            pt.circle_filled(c, 1.8, color);
        }
        bhojantra_core::NavSection::Reports => {
            pt.line_segment([pos2(c.x - 4.5, c.y + 5.0), pos2(c.x - 4.5, c.y + 0.5)], Stroke::new(2.0, color));
            pt.line_segment([pos2(c.x, c.y + 5.0), pos2(c.x, c.y - 3.5)], Stroke::new(2.0, color));
            pt.line_segment([pos2(c.x + 4.5, c.y + 5.0), pos2(c.x + 4.5, c.y - 1.5)], Stroke::new(2.0, color));
        }
        bhojantra_core::NavSection::StaffPortal => {
            pt.circle_stroke(c - vec2(0.0, 3.0), 3.0, s);
            pt.line_segment([pos2(c.x - 5.0, c.y + 5.2), pos2(c.x + 5.0, c.y + 5.2)], s);
            pt.line_segment([pos2(c.x - 5.0, c.y + 5.2), pos2(c.x - 3.2, c.y + 1.5)], s);
            pt.line_segment([pos2(c.x + 5.0, c.y + 5.2), pos2(c.x + 3.2, c.y + 1.5)], s);
        }
        bhojantra_core::NavSection::Inventory => {
            pt.rect_stroke(Rect::from_center_size(c + vec2(0.0, 1.0), vec2(12.5, 10.0)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.line_segment([pos2(c.x - 6.0, c.y - 1.5), pos2(c.x + 6.0, c.y - 1.5)], s);
            pt.line_segment([pos2(c.x, c.y - 1.5), pos2(c.x, c.y + 5.8)], s);
        }
        bhojantra_core::NavSection::OpsTasks => {
            pt.rect_stroke(Rect::from_center_size(c, vec2(12.0, 12.5)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.line_segment([pos2(c.x - 3.5, c.y), pos2(c.x - 1.0, c.y + 2.5)], s);
            pt.line_segment([pos2(c.x - 1.0, c.y + 2.5), pos2(c.x + 3.8, c.y - 2.6)], s);
        }
        bhojantra_core::NavSection::Finance => {
            pt.line_segment([pos2(c.x - 5.2, c.y + 4.5), pos2(c.x - 1.2, c.y + 0.5)], Stroke::new(1.8, color));
            pt.line_segment([pos2(c.x - 1.2, c.y + 0.5), pos2(c.x + 1.8, c.y + 2.5)], Stroke::new(1.8, color));
            pt.line_segment([pos2(c.x + 1.8, c.y + 2.5), pos2(c.x + 5.5, c.y - 3.5)], Stroke::new(1.8, color));
        }
        bhojantra_core::NavSection::Franchise => {
            pt.circle_stroke(pos2(c.x - 3.5, c.y + 2.0), 2.5, s);
            pt.circle_stroke(pos2(c.x + 3.5, c.y + 2.0), 2.5, s);
            pt.circle_stroke(pos2(c.x, c.y - 3.5), 2.5, s);
        }
        bhojantra_core::NavSection::HrPayroll => {
            pt.circle_stroke(pos2(c.x - 2.0, c.y - 2.8), 2.5, s);
            pt.line_segment([pos2(c.x - 6.0, c.y + 5.0), pos2(c.x + 2.0, c.y + 5.0)], s);
            pt.line_segment([pos2(c.x + 3.5, c.y - 2.0), pos2(c.x + 6.5, c.y - 2.0)], s);
            pt.line_segment([pos2(c.x + 5.0, c.y - 3.5), pos2(c.x + 5.0, c.y - 0.5)], s);
        }
        bhojantra_core::NavSection::Comms => {
            pt.rect_stroke(Rect::from_center_size(c, vec2(13.0, 9.5)), CornerRadius::same(2), s, StrokeKind::Inside);
            pt.line_segment([pos2(c.x - 6.0, c.y - 4.0), pos2(c.x, c.y + 0.8)], s);
            pt.line_segment([pos2(c.x, c.y + 0.8), pos2(c.x + 6.0, c.y - 4.0)], s);
        }
        bhojantra_core::NavSection::Settings => {
            pt.circle_stroke(c, 4.4, s);
            pt.circle_filled(c, 1.6, color);
            for i in 0..6 {
                let a = i as f32 * std::f32::consts::TAU / 6.0;
                pt.line_segment(
                    [pos2(c.x + a.cos() * 4.5, c.y + a.sin() * 4.5), pos2(c.x + a.cos() * 6.5, c.y + a.sin() * 6.5)],
                    Stroke::new(1.6, color),
                );
            }
        }
    }
}

/// Loads the embedded CWC brand logo PNG once per egui context and caches its GPU texture.
fn brand_logo_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let key = egui::Id::unique("bhojanantra_brand_logo_tex");
    if let Some(cached) = ctx.data(|d| d.get_temp::<Option<egui::TextureHandle>>(key)) {
        return cached;
    }
    let bytes = include_bytes!("../assets/brand-logo.png");
    let loaded = image::load_from_memory(bytes).ok().map(|img| {
        let rgba = img.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let color_img = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        ctx.load_texture("bhojanantra_brand_logo", color_img, egui::TextureOptions::LINEAR)
    });
    ctx.data_mut(|d| d.insert_temp(key, loaded.clone()));
    loaded
}

/// Decodes the embedded round transparent CWC brand logo as `egui::IconData`
/// for native macOS Dock / window and Windows taskbar / titlebar icons.
pub fn window_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../assets/brand-logo.png");
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(egui::IconData {
        rgba: rgba.into_raw(),
        width,
        height,
    })
}

/// Brand mark rendering the crisp round transparent CWC circular medallion (with vector fallback).
pub fn brand_mark(ui: &mut Ui, size: f32, p: &Palette) -> Rect {
    if let Some(tex) = brand_logo_texture(ui.ctx()) {
        let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
        ui.painter().image(
            tex.id(),
            rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        return rect;
    }

    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same((size * 0.28) as u8), p.espresso_deep);
    painter.rect_stroke(
        rect,
        CornerRadius::same((size * 0.28) as u8),
        Stroke::new(1.2, p.coral.gamma_multiply(0.75)),
        StrokeKind::Inside,
    );

    // Subtle inner warm glow circle
    painter.circle_filled(rect.center() + vec2(0.0, size * 0.06), size * 0.34, p.coral.gamma_multiply(0.24));

    // Stylized BHOJANTRA geometric hospitality cloche & platter crest
    let cx = rect.center().x;
    let base_y = rect.center().y + size * 0.19;
    let platter_half = size * 0.30;
    let dome_r = size * 0.23;

    // Cloche dome arch (approximated with smooth polyline + filled semicircular fan)
    let segments = 16usize;
    let mut dome_pts = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let angle = std::f32::consts::PI * (i as f32 / segments as f32);
        dome_pts.push(pos2(cx - angle.cos() * dome_r, base_y - size * 0.045 - angle.sin() * dome_r * 0.92));
    }
    painter.add(egui::Shape::convex_polygon(dome_pts.clone(), p.brand_primary, Stroke::NONE));

    // Inner warm specular highlight arc on upper-left of dome
    let mut hl_pts = Vec::with_capacity(6);
    for i in 2..=7 {
        let angle = std::f32::consts::PI * (i as f32 / segments as f32);
        hl_pts.push(pos2(
            cx - angle.cos() * (dome_r * 0.66),
            base_y - size * 0.045 - angle.sin() * (dome_r * 0.62),
        ));
    }
    painter.add(egui::Shape::line(hl_pts, Stroke::new((size * 0.042).max(1.2), Color32::WHITE.gamma_multiply(0.55))));

    // Top crown finial (coral ring + amber spark dot)
    let finial_c = pos2(cx, base_y - size * 0.045 - dome_r * 0.92 - size * 0.055);
    painter.circle_filled(finial_c, (size * 0.062).max(1.8), p.coral);
    painter.circle_filled(finial_c - vec2(0.0, size * 0.012), (size * 0.025).max(0.9), p.amber);

    // Serving platter rim & subtle foot
    painter.line_segment(
        [pos2(cx - platter_half, base_y), pos2(cx + platter_half, base_y)],
        Stroke::new((size * 0.068).max(2.0), p.coral),
    );
    painter.line_segment(
        [pos2(cx - platter_half * 0.62, base_y + size * 0.085), pos2(cx + platter_half * 0.62, base_y + size * 0.085)],
        Stroke::new((size * 0.042).max(1.2), p.amber.gamma_multiply(0.85)),
    );
    rect
}

pub fn glass_frame(p: &Palette, radius: u8, pad: i8) -> Frame {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(radius))
        .inner_margin(Margin::same(pad))
        .shadow(Shadow {
            offset: [0, 8],
            blur: 22,
            spread: 0,
            color: p.shadow_soft,
        })
}

pub fn glass_card<R>(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    glass_card_custom(ui, p, R_LG, 18, add)
}

pub fn glass_card_compact<R>(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui) -> R) -> R {
    glass_card_custom(ui, p, R_MD, 14, add)
}

pub fn glass_card_custom<R>(ui: &mut Ui, p: &Palette, radius: u8, pad: i8, add: impl FnOnce(&mut Ui) -> R) -> R {
    let ctx = ui.ctx().clone();
    let reduced = crate::motion::is_reduced_motion(&ctx);
    let inner = glass_frame(p, radius, pad).show(ui, add);
    let r = inner.response.rect;
    let ptr = ctx.pointer_latest_pos();
    // Subtle pointer-proximity rim glow so every glass card reacts alive to movement
    if !reduced {
        if let Some(mp) = ptr {
            if r.expand(72.0).contains(mp) {
                let d = (mp - r.center()).length();
                let proximity = (1.0 - d / (r.width().max(r.height()) * 0.72 + 72.0)).clamp(0.0, 1.0);
                if proximity > 0.02 {
                    ui.painter().rect_stroke(
                        r,
                        CornerRadius::same(radius),
                        Stroke::new(1.2, p.coral.gamma_multiply(0.45 * proximity)),
                        StrokeKind::Inside,
                    );
                }
            }
        }
    }
    // Living liquid specular rim glint + subtle diagonal sheen sweep
    let phase = ((r.top() * 0.0031 + r.left() * 0.0017).fract()).abs();
    crate::motion::paint_glass_shimmer_edge(&ctx, ui.painter(), r, radius as f32, phase, p.is_dark, reduced);
    inner.inner
}

pub fn pill(ui: &mut Ui, text: &str, tone: PillTone, p: &Palette) {
    let (bg, fg, border) = tone.colors(p);
    Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, border.gamma_multiply(0.35)))
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).font(crate::theme::bold_font(11.5)).color(fg)).wrap_mode(egui::TextWrapMode::Extend));
        });
}

pub fn section_header(ui: &mut Ui, title: &str, subtitle: &str, p: &Palette) {
    let ctx = ui.ctx().clone();
    let reduced = crate::motion::is_reduced_motion(&ctx);
    let pulse = crate::motion::pulse_phase(&ctx, 2.2, reduced);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (dr, _) = ui.allocate_exact_size(vec2(10.0, 22.0), Sense::hover());
            let dc = pos2(dr.center().x, dr.center().y + 1.0);
            if !reduced {
                ui.painter().circle_filled(dc, 3.8 + pulse * 3.2, p.coral.gamma_multiply(0.32 * (1.0 - pulse)));
            }
            ui.painter().circle_filled(dc, 3.4, p.coral);
            ui.label(RichText::new(title).font(crate::theme::bold_font(25.0)).color(p.ink));
        });
        let (line_r, _) = ui.allocate_exact_size(vec2(92.0, 3.0), Sense::hover());
        ui.painter().rect_filled(line_r, CornerRadius::same(2), p.coral.gamma_multiply(0.28));
        crate::motion::paint_liquid_border_line(&ctx, ui.painter(), line_r.left(), line_r.right(), line_r.center().y, p.coral, reduced);
        if !subtitle.is_empty() {
            ui.label(RichText::new(subtitle).size(13.8).color(p.muted));
        }
    });
}

/// Interactive KPI card with smooth spring hover lift, border glow, pointer sheen,
/// and measured badge width (honors `reduced_motion`).
pub fn kpi_card(
    ui: &mut Ui,
    p: &Palette,
    reduced_motion: bool,
    label: &str,
    value: &str,
    delta: &str,
    tone: PillTone,
    width: f32,
) -> Response {
    let height = 118.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let hovered = resp.hovered();
    let (hv, _) = crate::motion::animate_hover_press(ui.ctx(), resp.id.with(label), hovered, false, reduced_motion);
    let lift = -4.2 * hv;
    let draw_rect = rect.translate(vec2(0.0, lift));

    let border_col = crate::motion::lerp_color(p.line, p.coral.gamma_multiply(0.85), hv);
    let bg_col = crate::motion::lerp_color(p.surface, p.surface_elev, hv);
    let painter = ui.painter();
    if hv > 0.02 {
        let glow_alpha = ((if p.is_dark { 58.0 } else { 32.0 }) * hv).round() as u8;
        painter.rect_filled(
            draw_rect.expand(2.0 + 3.0 * hv),
            CornerRadius::same(R_LG + 2),
            p.coral.gamma_multiply((glow_alpha as f32 / 255.0) * 0.25),
        );
    }
    painter.rect(
        draw_rect,
        CornerRadius::same(R_LG),
        bg_col,
        Stroke::new(1.0 + 0.35 * hv, border_col),
        StrokeKind::Inside,
    );
    crate::motion::paint_hover_sheen(painter, draw_rect, R_LG, hv, ui.ctx().pointer_latest_pos());
    // Specular edge
    let hi_alpha = ((if p.is_dark { 40.0 } else { 160.0 }) + 38.0 * hv).min(255.0) as u8;
    painter.line_segment(
        [
            pos2(draw_rect.left() + 20.0, draw_rect.top() + 1.0),
            pos2(draw_rect.right() - 20.0, draw_rect.top() + 1.0),
        ],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 246, 237, hi_alpha)),
    );

    let inner = draw_rect.shrink2(vec2(18.0, 14.0));
    painter.text(inner.left_top(), Align2::LEFT_TOP, label, FontId::proportional(13.5), p.muted);
    let display_val = crate::motion::animate_kpi_text(ui.ctx(), label, value, reduced_motion);
    painter.text(
        pos2(inner.left(), inner.center().y + 4.0),
        Align2::LEFT_CENTER,
        &display_val,
        crate::theme::bold_font(27.0),
        p.ink,
    );

    let (bg, fg, border) = tone.colors(p);
    let galley = painter.layout_no_wrap(delta.to_owned(), crate::theme::bold_font(11.5), fg);
    let badge_w = (galley.size().x + 20.0).clamp(58.0, inner.width());
    let badge_rect = Rect::from_min_size(pos2(inner.left(), inner.bottom() - 24.0), vec2(badge_w, 24.0));
    painter.rect(
        badge_rect,
        CornerRadius::same(12),
        bg,
        Stroke::new(1.0, border.gamma_multiply(0.35 + 0.3 * hv)),
        StrokeKind::Inside,
    );
    painter.with_clip_rect(badge_rect.shrink2(vec2(6.0, 0.0))).galley(
        pos2(badge_rect.center().x - galley.size().x * 0.5, badge_rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    resp
}

fn tactile_button(
    ui: &mut Ui,
    label: &str,
    font: FontId,
    base_fill: Color32,
    hover_fill: Color32,
    fg: Color32,
    border: Color32,
    radius: u8,
    min_h: f32,
    ripple_col: Color32,
) -> Response {
    let ctx = ui.ctx().clone();
    let reduced = crate::motion::is_reduced_motion(&ctx);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let pad_x = 14.0;
    let desired = vec2((galley.size().x + pad_x * 2.0).max(min_h), min_h.max(galley.size().y + 10.0));
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let enabled = ui.is_enabled();
    let (hv, pr) = crate::motion::animate_hover_press(
        &ctx,
        resp.id,
        enabled && resp.hovered(),
        enabled && resp.is_pointer_button_down_on(),
        reduced,
    );
    if enabled && resp.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        let origin = resp.interact_pointer_pos().unwrap_or(rect.center());
        crate::motion::trigger_ripple(&ctx, resp.id, origin);
    }
    let scale_shrink = 1.6 * pr;
    let draw_rect = rect.shrink2(vec2(scale_shrink * 1.4, scale_shrink * 0.9)).translate(vec2(0.0, -0.8 * hv + 1.0 * pr));
    let fill = crate::motion::lerp_color(base_fill, hover_fill, hv);
    let stroke_col = crate::motion::lerp_color(border, border.gamma_multiply(1.35), hv);
    let painter = ui.painter();
    painter.rect(draw_rect, CornerRadius::same(radius), fill, Stroke::new(1.0, stroke_col), StrokeKind::Inside);
    crate::motion::paint_hover_sheen(painter, draw_rect, radius, hv * 0.85, ctx.pointer_latest_pos());
    crate::motion::paint_ripple(&ctx, painter, resp.id, draw_rect, ripple_col, reduced);
    // Subtle top specular lip
    painter.line_segment(
        [
            pos2(draw_rect.left() + radius as f32, draw_rect.top() + 1.0),
            pos2(draw_rect.right() - radius as f32, draw_rect.top() + 1.0),
        ],
        Stroke::new(0.8, Color32::from_rgba_unmultiplied(255, 255, 255, (28.0 + 36.0 * hv) as u8)),
    );
    painter.galley(
        pos2(draw_rect.center().x - galley.size().x * 0.5, draw_rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );
    resp
}

pub fn btn_primary(ui: &mut Ui, label: &str, p: &Palette, min_h: f32) -> Response {
    tactile_button(
        ui,
        label,
        crate::theme::bold_font(14.0),
        p.coral,
        p.coral_hover,
        Color32::WHITE,
        p.coral_hover,
        R_SM,
        min_h,
        Color32::WHITE,
    )
}

pub fn btn_secondary(ui: &mut Ui, label: &str, p: &Palette, min_h: f32) -> Response {
    let hover = crate::motion::lerp_color(p.surface_elev, p.coral.gamma_multiply(0.22), 0.55);
    tactile_button(
        ui,
        label,
        FontId::proportional(13.5),
        p.surface_elev,
        hover,
        p.ink,
        p.line_strong,
        R_SM,
        min_h,
        p.coral,
    )
}

pub fn btn_success(ui: &mut Ui, label: &str, p: &Palette, min_h: f32) -> Response {
    let hover = crate::motion::lerp_color(p.ok, Color32::WHITE, 0.14);
    tactile_button(
        ui,
        label,
        crate::theme::bold_font(14.0),
        p.ok,
        hover,
        Color32::WHITE,
        p.ok.gamma_multiply(0.9),
        R_SM,
        min_h,
        Color32::WHITE,
    )
}

pub fn btn_danger(ui: &mut Ui, label: &str, p: &Palette, min_h: f32) -> Response {
    let hover = crate::motion::lerp_color(p.bad_bg, p.bad, 0.25);
    tactile_button(
        ui,
        label,
        crate::theme::bold_font(13.5),
        p.bad_bg,
        hover,
        p.bad_ink,
        p.bad.gamma_multiply(0.65),
        R_SM,
        min_h,
        p.bad,
    )
}

pub fn chip_tab(ui: &mut Ui, label: &str, active: bool, p: &Palette) -> Response {
    let (fill, hover, fg, border, ripple) = if active {
        (p.coral, p.coral_hover, Color32::WHITE, p.coral, Color32::WHITE)
    } else {
        (
            p.surface_elev,
            crate::motion::lerp_color(p.surface_elev, p.coral.gamma_multiply(0.20), 0.55),
            p.muted,
            p.line,
            p.coral,
        )
    };
    tactile_button(ui, label, crate::theme::bold_font(12.5), fill, hover, fg, border, 18, 32.0, ripple)
}

/// Paired monthly sales bar chart rendered natively with crisp rounded bars.
pub fn sales_bar_chart(ui: &mut Ui, current: &[f32], previous: &[f32], labels: &[&str], p: &Palette, height: f32) {
    let desired = vec2(ui.available_width().max(260.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter();

    let max_val = current
        .iter()
        .chain(previous.iter())
        .copied()
        .fold(1.0f32, f32::max)
        * 1.15;

    let plot = Rect::from_min_max(pos2(rect.left() + 8.0, rect.top() + 12.0), pos2(rect.right() - 8.0, rect.bottom() - 26.0));

    // Horizontal guide lines
    for i in 0..=4 {
        let y = plot.top() + plot.height() * (i as f32 / 4.0);
        painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0, p.line));
    }

    let n = current.len().max(1);
    let group_w = plot.width() / n as f32;
    let bar_w = (group_w * 0.28).clamp(5.0, 18.0);
    let gap = 3.0;

    let reduced = crate::motion::is_reduced_motion(ui.ctx());
    let reveal = crate::motion::chart_reveal(ui.ctx(), "sales_bar_chart", 0.58, reduced);
    for i in 0..n {
        let cx = plot.left() + group_w * (i as f32 + 0.5);
        let prev_v = previous.get(i).copied().unwrap_or(0.0);
        let cur_v = current.get(i).copied().unwrap_or(0.0);
        let stagger = ((reveal * 1.35) - (i as f32 / n.max(1) as f32) * 0.35).clamp(0.0, 1.0);
        let k = crate::motion::ease_out_cubic(stagger);

        let ph = (prev_v / max_val) * plot.height() * k;
        let ch = (cur_v / max_val) * plot.height() * k;

        let prev_rect = Rect::from_min_max(pos2(cx - bar_w - gap * 0.5, plot.bottom() - ph), pos2(cx - gap * 0.5, plot.bottom()));
        let cur_rect = Rect::from_min_max(pos2(cx + gap * 0.5, plot.bottom() - ch), pos2(cx + bar_w + gap * 0.5, plot.bottom()));

        painter.rect_filled(prev_rect, CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, p.muted.gamma_multiply(0.32));
        painter.rect_filled(cur_rect, CornerRadius { nw: 4, ne: 4, sw: 0, se: 0 }, p.coral);

        if let Some(lbl) = labels.get(i) {
            painter.text(
                pos2(cx, rect.bottom() - 10.0),
                Align2::CENTER_CENTER,
                *lbl,
                FontId::proportional(11.0),
                p.muted,
            );
        }
    }
}

/// Vector donut chart with crisp legend rows.
pub fn donut_breakdown(ui: &mut Ui, segments: &[(&str, f32, Color32)], center_title: &str, center_val: &str, p: &Palette) {
    let total: f32 = segments.iter().map(|s| s.1.max(0.0)).sum::<f32>().max(0.001);
    ui.horizontal(|ui| {
        let size = 148.0;
        let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
        let painter = ui.painter();
        let center = rect.center();
        let radius = size * 0.39;
        let thickness = 18.0;

        let reduced = crate::motion::is_reduced_motion(ui.ctx());
        let reveal = crate::motion::chart_reveal(ui.ctx(), center_title, 0.62, reduced);
        let mut start = -std::f32::consts::FRAC_PI_2;
        for (_, val, col) in segments {
            let sweep = (*val / total) * std::f32::consts::TAU * reveal;
            let steps = ((sweep * 24.0).ceil() as usize).max(4);
            let mut pts = Vec::with_capacity(steps + 1);
            for s in 0..=steps {
                let ang = start + sweep * (s as f32 / steps as f32);
                pts.push(pos2(center.x + ang.cos() * radius, center.y + ang.sin() * radius));
            }
            painter.add(egui::Shape::line(pts, Stroke::new(thickness, *col)));
            start += sweep;
        }
        painter.text(center - vec2(0.0, 9.0), Align2::CENTER_CENTER, center_title, FontId::proportional(11.0), p.muted);
        painter.text(center + vec2(0.0, 9.0), Align2::CENTER_CENTER, center_val, FontId::proportional(16.0), p.ink);

        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            for (name, val, col) in segments {
                let pct = (*val / total * 100.0).round();
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4.5, *col);
                    ui.label(RichText::new(*name).color(p.ink).size(12.5));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(format!("{pct:.0}%")).color(p.muted).size(12.0).strong());
                    });
                });
            }
        });
    });
}

/// Deterministic high-contrast QR visual matrix with finder patterns, dark espresso modules, and quiet zone.
pub fn qr_matrix_preview(ui: &mut Ui, seed: &str, size: f32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let painter = ui.painter();
    let dark = Color32::from_rgb(0x3A, 0x1F, 0x14);
    painter.rect_filled(rect, CornerRadius::same(12), Color32::WHITE);
    painter.rect_stroke(rect, CornerRadius::same(12), Stroke::new(1.0, Color32::from_rgb(0xE6, 0xD7, 0xCB)), StrokeKind::Inside);

    let cells = 21usize;
    let quiet = size * 0.09;
    let inner = rect.shrink(quiet);
    let step = inner.width() / cells as f32;

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in seed.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x1000_0000_1b3);
    }

    let draw_finder = |gx: usize, gy: usize| {
        let r = Rect::from_min_size(pos2(inner.left() + gx as f32 * step, inner.top() + gy as f32 * step), vec2(step * 7.0, step * 7.0));
        painter.rect_filled(r, CornerRadius::same(2), dark);
        painter.rect_filled(r.shrink(step), CornerRadius::same(1), Color32::WHITE);
        painter.rect_filled(r.shrink(step * 2.0), CornerRadius::same(1), dark);
    };

    draw_finder(0, 0);
    draw_finder(cells - 7, 0);
    draw_finder(0, cells - 7);

    let in_finder = |x: usize, y: usize| -> bool {
        (x < 8 && y < 8) || (x >= cells - 8 && y < 8) || (x < 8 && y >= cells - 8)
    };
    let in_center_badge = |x: usize, y: usize| -> bool {
        x >= 8 && x <= 12 && y >= 8 && y <= 12
    };

    for y in 0..cells {
        for x in 0..cells {
            if in_finder(x, y) || in_center_badge(x, y) {
                continue;
            }
            hash = hash.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407 ^ ((x * 31 + y * 17) as u64));
            if (hash >> 32) & 1 == 1 {
                let cr = Rect::from_min_size(
                    pos2(inner.left() + x as f32 * step, inner.top() + y as f32 * step),
                    vec2(step + 0.3, step + 0.3),
                );
                painter.rect_filled(cr, CornerRadius::same(1), dark);
            }
        }
    }

    // Center badge
    let badge = Rect::from_center_size(rect.center(), vec2(step * 4.8, step * 4.8));
    painter.rect_filled(badge, CornerRadius::same(6), Color32::WHITE);
    painter.rect_filled(badge.shrink(2.0), CornerRadius::same(4), Color32::from_rgb(0xFF, 0x78, 0x52));
    painter.text(badge.center(), Align2::CENTER_CENTER, "CWC", FontId::proportional((step * 1.35).max(8.0)), Color32::WHITE);
    rect
}

/// Floating glass toast notifications with slide-in & TTL progress bar.
pub fn draw_toasts(ctx: &egui::Context, toasts: &[bhojantra_core::Toast], p: &Palette) {
    if toasts.is_empty() {
        return;
    }
    let reduced = crate::motion::is_reduced_motion(ctx);
    egui::Area::new(egui::Id::unique("toast_overlay"))
        .anchor(Align2::RIGHT_TOP, vec2(-20.0, 74.0))
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            ui.set_max_width(340.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                for (_idx, t) in toasts.iter().rev().enumerate() {
                    let (_bg, _fg, border) = match t.kind {
                        bhojantra_core::ToastKind::Success => (p.ok_bg, p.ok_ink, p.ok),
                        bhojantra_core::ToastKind::Warning => (p.warn_bg, p.warn_ink, p.warn),
                        bhojantra_core::ToastKind::Error => (p.bad_bg, p.bad_ink, p.bad),
                        bhojantra_core::ToastKind::Info => (p.info_bg, p.info_ink, p.info),
                    };
                    let (_pr, y_slide, alpha_in) = crate::motion::view_transition(
                        ctx,
                        &format!("toast_{}", t.id),
                        "shown",
                        0.22,
                        reduced,
                    );
                    let fade_out = (t.ttl_secs / 0.45).clamp(0.0, 1.0);
                    let ttl_frac = (t.ttl_secs / 3.4).clamp(0.0, 1.0);
                    ui.add_space(y_slide * 0.4);
                    ui.multiply_opacity((alpha_in * fade_out).clamp(0.0, 1.0));
                    let inner = Frame::new()
                        .fill(p.glass_solid)
                        .stroke(Stroke::new(1.2, border.gamma_multiply(0.78)))
                        .corner_radius(CornerRadius::same(R_MD))
                        .inner_margin(Margin::symmetric(14, 10))
                        .shadow(Shadow { offset: [0, 10], blur: 24, spread: 0, color: p.shadow_soft })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (d, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
                                let pulse = crate::motion::pulse_phase(ctx, 1.4, reduced);
                                ui.painter().circle_filled(d.center(), 4.0 + pulse * 2.4, border.gamma_multiply(0.28));
                                ui.painter().circle_filled(d.center(), 3.8, border);
                                ui.label(RichText::new(&t.message).color(p.ink).size(12.5));
                            });
                        });
                    // Shrinking TTL progress bar hugging bottom edge of toast
                    let r = inner.response.rect;
                    let bar_w = (r.width() - 12.0).max(0.0) * ttl_frac;
                    let bar = Rect::from_min_size(pos2(r.left() + 6.0, r.bottom() - 3.0), vec2(bar_w, 2.2));
                    ui.painter().rect_filled(bar, CornerRadius::same(1), border.gamma_multiply(0.85));
                }
            });
        });
}

/// Auto-arranging two-column row that NEVER overlaps text or buttons at any width.
/// - Below `stack_below`: stacks `left` cleanly above a wrapped `right` row.
/// - At or above `stack_below`: caps `left` width and renders `right` flush-right in its own region.
pub fn responsive_row(
    ui: &mut Ui,
    stack_below: f32,
    right_reserve: f32,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) {
    let avail = ui.available_width();
    if avail < stack_below {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            left(ui);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                right(ui);
            });
        });
    } else {
        let rw = right_reserve.min((avail * 0.50).max(110.0));
        let lw = (avail - rw - 12.0).max(140.0);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(vec2(lw, 0.0), egui::Layout::top_down(Align::LEFT), |ui| {
                left(ui);
            });
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width().max(80.0), 0.0),
                egui::Layout::right_to_left(Align::Center),
                |ui| {
                    right(ui);
                },
            );
        });
    }
}

/// Centered Liquid Glass modal dialog with smooth scrim fade & spring pop-in.
pub fn modal_backdrop(ctx: &egui::Context, id: &str, max_w: f32, p: &Palette, add: impl FnOnce(&mut Ui)) {
    let reduced = crate::motion::is_reduced_motion(ctx);
    let (_prog, y_off, alpha) = crate::motion::view_transition(ctx, id, id, 0.22, reduced);
    let screen = ctx.content_rect();
    let w = (screen.width() - 32.0).min(max_w).max(260.0);
    let max_body_h = (screen.height() - 120.0).max(220.0);
    let max_outer_h = (max_body_h + 44.0).min((screen.height() - 32.0).max(240.0));
    let modal_fill = if p.is_dark {
        Color32::from_rgba_unmultiplied(0x1F, 0x0C, 0x0A, 246)
    } else {
        Color32::from_rgba_unmultiplied(0xFF, 0xF8, 0xF2, 248)
    };
    egui::Area::new(egui::Id::unique(format!("{id}_scrim")))
        .fixed_pos(screen.min)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
            let sc = p.modal_scrim.gamma_multiply(alpha);
            ui.painter().rect_filled(rect, 0.0, sc);
        });

    egui::Area::new(egui::Id::unique(id))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, y_off * 1.15))
        .constrain_to(screen)
        .default_size(vec2(w, max_outer_h))
        .fade_in(false)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let origin = ui.next_widget_position();
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(Rect::from_min_size(origin, vec2(w, max_outer_h))),
                |ui| {
                    ui.set_width(w);
                    ui.multiply_opacity(alpha);
                    Frame::new()
                        .fill(modal_fill)
                        .stroke(Stroke::new(1.2, p.line_strong))
                        .corner_radius(CornerRadius::same(R_LG))
                        .inner_margin(Margin::same(22))
                        .shadow(Shadow { offset: [0, 18], blur: 44, spread: 0, color: p.shadow_soft })
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt((id, "modal_scroll"))
                                .max_height(max_body_h)
                                .auto_shrink([false, true])
                                .show(ui, add);
                        });
                },
            );
        });
}
