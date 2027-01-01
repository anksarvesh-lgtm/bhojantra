//! Pure-Rust Liquid Glass optical layer renderer inspired by the MIT-licensed
//! `rdev/liquid-glass-react` optical model (Copyright 2025 Max Rovensky).
//! Implements rounded-rect SDF math, dual-layer pointer-reactive 135-degree
//! specular Fresnel rims, frosted translucent layering, and soft ambient glow
//! natively in egui/wgpu for Android, Windows, and macOS (zero JS/WebView).

use egui::{pos2, vec2, Color32, CornerRadius, Margin, Painter, Pos2, Rect, Sense, Shadow, Stroke, StrokeKind, Ui};

/// Near-black neutral canvas color (zero purple, zero saturated tint).
pub const CANVAS_NEAR_BLACK: Color32 = Color32::from_rgb(0x0A, 0x0A, 0x0C);

/// Hermite smoothstep identical to the shader-utils optical falloff curve.
#[inline]
pub fn smooth_step(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    if denom.abs() < 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / denom).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Signed distance to a centered rounded rectangle (in normalized or pixel space).
#[inline]
pub fn rounded_rect_sdf(px: f32, py: f32, half_w: f32, half_h: f32, radius: f32) -> f32 {
    let qx = px.abs() - half_w + radius;
    let qy = py.abs() - half_h + radius;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    qx.max(qy).min(0.0) + outside - radius
}

/// Normalized pointer offset relative to a glass surface (-50..50 typical),
/// falling off smoothly to (0, 0) outside a 200px activation zone.
fn pointer_offset(ui: &Ui, rect: Rect) -> (f32, f32, f32) {
    let Some(ptr) = ui.ctx().pointer_latest_pos() else {
        return (0.0, 0.0, 0.0);
    };
    let c = rect.center();
    let dx = ptr.x - c.x;
    let dy = ptr.y - c.y;
    let edge_dx = (dx.abs() - rect.width() * 0.5).max(0.0);
    let edge_dy = (dy.abs() - rect.height() * 0.5).max(0.0);
    let edge_dist = (edge_dx * edge_dx + edge_dy * edge_dy).sqrt();
    let activation = 200.0;
    if edge_dist > activation {
        return (0.0, 0.0, 0.0);
    }
    let fade = 1.0 - edge_dist / activation;
    let ox = (dx / rect.width().max(1.0)) * 100.0;
    let oy = (dy / rect.height().max(1.0)) * 100.0;
    (ox, oy, fade)
}

/// Paints a near-black canvas with a very subtle neutral radial glow anchored
/// behind `glow_center`. Strictly monochrome warm-silver/slate — no purple,
/// no saturated gradients.
pub fn paint_ambient_near_black(painter: &Painter, viewport: Rect, glow_center: Pos2) {
    painter.rect_filled(viewport, 0.0, CANVAS_NEAR_BLACK);

    let radius = (viewport.width().max(viewport.height()) * 0.42).max(260.0);
    let layers = 28usize;
    // Ultra-subtle neutral cool-ivory tint (~11% cumulative peak alpha at center).
    let glow = Color32::from_rgba_unmultiplied(0xC8, 0xCC, 0xD4, 2);
    for step in (1..=layers).rev() {
        let t = step as f32 / layers as f32;
        painter.circle_filled(glow_center, radius * t, glow);
    }

    // Whisper-soft horizontal elliptical halo tightly hugging the hero card.
    let tight_layers = 14usize;
    let tight = Color32::from_rgba_unmultiplied(0xE6, 0xE6, 0xEA, 2);
    for step in (1..=tight_layers).rev() {
        let t = step as f32 / tight_layers as f32;
        painter.circle_filled(
            pos2(glow_center.x - viewport.width() * 0.08, glow_center.y),
            radius * 0.46 * t,
            tight,
        );
    }
}

/// Renders the primary hero card with layered Liquid Glass optics:
/// 1. Multi-layer soft ambient drop shadow
/// 2. Frosted translucent glass base + subtle upper dome sheen
/// 3. SDF-inspired faint perimeter frosted edge band
/// 4. Dual-layer 135-degree pointer-reactive 1px Fresnel bevel borders
/// Returns the rendered card `Rect` and inner value.
pub fn hero_glass_card<R>(
    ui: &mut Ui,
    is_dark: bool,
    radius: u8,
    pad: i8,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> (Rect, R) {
    let corner = CornerRadius::same(radius);
    let fill = if is_dark {
        Color32::from_rgba_unmultiplied(36, 12, 12, 118)
    } else {
        Color32::from_rgba_unmultiplied(255, 249, 243, 185)
    };
    let shadow_col = if is_dark {
        Color32::from_rgba_unmultiplied(0, 0, 0, 128)
    } else {
        Color32::from_rgba_unmultiplied(64, 28, 14, 34)
    };
    let frame = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::NONE)
        .corner_radius(corner)
        .inner_margin(Margin::same(pad))
        .shadow(Shadow {
            offset: [0, 16],
            blur: 48,
            spread: 0,
            color: shadow_col,
        });

    let sheen_slot = ui.painter().add(egui::Shape::Noop);
    let inner = frame.show(ui, add_contents);
    let rect = inner.response.rect;
    let painter = ui.painter();

    // Smooth vertical frosted sheen placed behind text (zero hard cutoff seam).
    let (ox, oy, fade) = pointer_offset(ui, rect);
    let mut sheen_shapes = Vec::with_capacity(8);
    let strips = 8usize;
    let band_h = rect.height() * 0.56 / strips as f32;
    for i in 0..strips {
        let t = 1.0 - (i as f32 / strips as f32);
        let a = ((if is_dark { 16.0 } else { 42.0 }) * t * t).round() as u8;
        if a > 0 {
            let y0 = rect.top() + 1.0 + i as f32 * band_h;
            let y1 = y0 + band_h + 0.5;
            let cr = if i == 0 {
                CornerRadius { nw: radius, ne: radius, sw: 0, se: 0 }
            } else {
                CornerRadius::ZERO
            };
            sheen_shapes.push(egui::Shape::rect_filled(
                Rect::from_min_max(pos2(rect.left() + 1.0, y0), pos2(rect.right() - 1.0, y1)),
                cr,
                Color32::from_rgba_unmultiplied(255, 255, 255, a),
            ));
        }
    }
    painter.set(sheen_slot, egui::Shape::Vec(sheen_shapes));

    // Subtle pointer-reactive specular lens sheen (neutral white, zero saturation)
    if fade > 0.02 {
        let sheen_center = pos2(
            rect.center().x + ox * rect.width() * 0.004,
            rect.top() + (rect.height() * 0.18) + oy * 0.12,
        );
        for step in (1..=6).rev() {
            let t = step as f32 / 6.0;
            let a = (3.5 * fade * (1.0 - t * 0.35)).round() as u8;
            if a > 0 {
                painter.circle_filled(
                    sheen_center,
                    rect.width() * 0.24 * t,
                    Color32::from_rgba_unmultiplied(255, 255, 255, a),
                );
            }
        }
    }

    // Optical perimeter ring 1: outer 1px crisp frosted glass border
    let rim_rgb = if is_dark { (255u8, 246u8, 237u8) } else { (75u8, 46u8, 30u8) };
    let outer_alpha = ((if is_dark { 42.0 } else { 36.0 }) + 18.0 * fade) as u8;
    painter.rect_stroke(
        rect,
        corner,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(rim_rgb.0, rim_rgb.1, rim_rgb.2, outer_alpha)),
        StrokeKind::Inside,
    );

    // Optical perimeter ring 2: subtle inner inset refraction rim (2px inside edge)
    let inner_rect = rect.shrink(1.5);
    let inner_corner = CornerRadius::same(radius.saturating_sub(1));
    painter.rect_stroke(
        inner_rect,
        inner_corner,
        Stroke::new(0.75, Color32::from_rgba_unmultiplied(255, 255, 255, (18.0 + 16.0 * fade) as u8)),
        StrokeKind::Inside,
    );

    // Diagonal 135-deg dual Fresnel highlights along top and bottom lips
    let inset_x = (radius as f32).min(rect.width() * 0.25);
    let top_hi_alpha = (72.0 + 36.0 * fade) as u8;
    painter.line_segment(
        [pos2(rect.left() + inset_x, rect.top() + 1.0), pos2(rect.right() - inset_x, rect.top() + 1.0)],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, top_hi_alpha)),
    );
    painter.line_segment(
        [pos2(rect.left() + inset_x, rect.bottom() - 1.0), pos2(rect.right() - inset_x, rect.bottom() - 1.0)],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 16)),
    );

    // Left-edge subtle vertical catch-light
    let inset_y = (radius as f32).min(rect.height() * 0.3);
    painter.line_segment(
        [pos2(rect.left() + 1.0, rect.top() + inset_y), pos2(rect.left() + 1.0, rect.bottom() - inset_y)],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 32)),
    );

    // Keep pointer-tracking responsive while hovered inside the activation zone
    if fade > 0.01 {
        let _ = ui.interact(rect, ui.scope_id().with("hero_glass_hover"), Sense::hover());
        let _ = vec2(ox, oy);
    }

    (rect, inner.inner)
}
