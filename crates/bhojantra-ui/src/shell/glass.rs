//! Real-time optical Liquid Glass renderer (pure Rust, desktop-only).
//! Transparency & refraction curve calibrated against `liquidGL/scripts/liquidGL.js`
//! (`WEBGPU_LENS_WGSL`, MIT) and `StarKnightt/macos-web` (MIT):
//! crystal-clear frosted wallpaper bleed-through, curved SDF bevel lens UV distortion,
//! delicate chromatic edge dispersion highlights, curved meniscus top/bottom sheen,
//! and multi-stop bright Fresnel perimeter rim.

use egui::{pos2, Color32, CornerRadius, Painter, Rect, Shadow, Stroke, StrokeKind, TextureHandle};

/// Optional live silk-frosted wallpaper backing supplied by `WallpaperEngine`.
#[derive(Clone, Copy)]
pub struct GlassBackdrop<'a> {
    pub blurred_tex: &'a TextureHandle,
    pub screen: Rect,
    pub uv_cover: Rect,
}

impl<'a> GlassBackdrop<'a> {
    pub fn uv_for(&self, rect: Rect) -> Rect {
        let sw = self.screen.width().max(1.0);
        let sh = self.screen.height().max(1.0);
        let u0 = ((rect.left() - self.screen.left()) / sw).clamp(0.0, 1.0);
        let u1 = ((rect.right() - self.screen.left()) / sw).clamp(0.0, 1.0);
        let v0 = ((rect.top() - self.screen.top()) / sh).clamp(0.0, 1.0);
        let v1 = ((rect.bottom() - self.screen.top()) / sh).clamp(0.0, 1.0);

        let base_w = self.uv_cover.width();
        let base_h = self.uv_cover.height();
        Rect::from_min_max(
            pos2(self.uv_cover.left() + u0 * base_w, self.uv_cover.top() + v0 * base_h),
            pos2(self.uv_cover.left() + u1 * base_w, self.uv_cover.top() + v1 * base_h),
        )
    }
}

/// Maps the user's `solidity` slider (`0.25..=0.95`, default `0.70`) to crystal-clear
/// smoked tint alpha so the background remains vividly legible behind Liquid Glass.
fn calibrated_tint_alpha(solidity: f32, is_dark: bool) -> f32 {
    let s = ((solidity - 0.25) / 0.70).clamp(0.0, 1.0);
    if is_dark {
        // Default s=0.64 (solidity 0.70) => ~0.27 tint (true optical glass, NOT opaque black slab!)
        0.06 + s * s * 0.52
    } else {
        // Default s=0.64 => ~0.47 airy frosted milk crystal (stays bright over dark wallpaper)
        0.26 + s * s * 0.50
    }
}

/// Paints a rounded Liquid Glass panel matching the user's crystal-clear macOS 26/27 reference.
pub fn paint_liquid_glass(
    painter: &Painter,
    rect: Rect,
    radius: f32,
    is_dark: bool,
    solidity: f32,
    backdrop: Option<GlassBackdrop<'_>>,
    alpha_mul: f32,
) {
    let a = alpha_mul.clamp(0.0, 1.0);
    let r = radius.clamp(0.0, rect.height().min(rect.width()) * 0.5);
    let cr = CornerRadius::same(r.round().clamp(0.0, 255.0) as u8);

    // 1. Soft multi-layer floating ambient shadow
    let sh_outer = Shadow {
        offset: [0, 16],
        blur: 42,
        spread: 0,
        color: Color32::from_black_alpha(((if is_dark { 135.0 } else { 52.0 }) * a) as u8),
    };
    painter.add(sh_outer.as_shape(rect, cr));

    // 2. Crystal-clear frosted wallpaper sample with `liquidGL`-style radial edge bevel refraction
    let tint_alpha = calibrated_tint_alpha(solidity, is_dark) * a;
    if let Some(bd) = backdrop {
        let uv = bd.uv_for(rect);
        // Slightly lower backdrop alpha lets bright live wallpaper glow through with real clarity
        let bg_a = ((0.76 + (1.0 - calibrated_tint_alpha(solidity, is_dark)) * 0.22) * a).clamp(0.0, 1.0);
        paint_refracted_rounded_texture(
            painter,
            bd.blurred_tex,
            rect,
            r,
            uv,
            Color32::from_white_alpha((bg_a * 255.0) as u8),
        );
    }

    // 3. Light smoked obsidian (dark) or airy frosted milk (light) glass tint
    let base_tint = if is_dark {
        Color32::from_rgba_unmultiplied(14, 15, 20, (tint_alpha * 255.0) as u8)
    } else {
        Color32::from_rgba_unmultiplied(248, 246, 242, (tint_alpha * 255.0) as u8)
    };
    painter.rect_filled(rect, cr, base_tint);

    // 4. Subtle curved top specular sheen + bottom edge light bounce (macOS-web specular feel)
    let top_h = (rect.height() * 0.22).clamp(10.0, 36.0);
    let top_band = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + top_h));
    let top_glaze = Color32::from_rgba_unmultiplied(
        255,
        255,
        255,
        ((if is_dark { 22.0 } else { 54.0 }) * a) as u8,
    );
    paint_vertical_fade_strip(painter, top_band, r, top_glaze, Color32::TRANSPARENT);

    let bot_h = (rect.height() * 0.14).clamp(8.0, 22.0);
    let bot_band = Rect::from_min_max(pos2(rect.left(), rect.bottom() - bot_h), rect.max);
    let bot_glaze = Color32::from_rgba_unmultiplied(
        255,
        255,
        255,
        ((if is_dark { 13.0 } else { 28.0 }) * a) as u8,
    );
    paint_vertical_fade_strip(painter, bot_band, r, Color32::TRANSPARENT, bot_glaze);

    // 5. Inner curved bevel glow + subtle chromatic prism edge tint (`liquidGL` aberration hint)
    let inner_bevel = rect.shrink(1.6);
    let inner_cr = CornerRadius::same((r - 1.6).max(0.0).round().clamp(0.0, 255.0) as u8);
    let bevel_col = Color32::from_rgba_unmultiplied(
        255,
        255,
        255,
        ((if is_dark { 28.0 } else { 88.0 }) * a) as u8,
    );
    painter.rect_stroke(inner_bevel, inner_cr, Stroke::new(2.0, bevel_col), StrokeKind::Inside);

    if is_dark {
        // Ultra-subtle cool cyan-top / warm-amber-bottom inner dispersion edge
        let prism_top = Rect::from_min_max(pos2(rect.left() + r * 0.5, rect.top() + 1.0), pos2(rect.right() - r * 0.5, rect.top() + 3.0));
        painter.rect_filled(prism_top, CornerRadius::same(1), Color32::from_rgba_unmultiplied(180, 220, 255, (20.0 * a) as u8));
        let prism_bot = Rect::from_min_max(pos2(rect.left() + r * 0.5, rect.bottom() - 3.0), pos2(rect.right() - r * 0.5, rect.bottom() - 1.0));
        painter.rect_filled(prism_bot, CornerRadius::same(1), Color32::from_rgba_unmultiplied(255, 210, 170, (16.0 * a) as u8));
    }

    // 6. Multi-stop Fresnel specular perimeter ring
    paint_fresnel_rim(painter, rect, r, is_dark, a);

    // 7. Fine dark outer hairline for razor contrast over bright flames / sparks
    let outer_edge = Color32::from_rgba_unmultiplied(0, 0, 0, ((if is_dark { 115.0 } else { 38.0 }) * a) as u8);
    painter.rect_stroke(rect, cr, Stroke::new(0.85, outer_edge), StrokeKind::Outside);
}

fn paint_vertical_fade_strip(painter: &Painter, rect: Rect, radius: f32, top_col: Color32, bot_col: Color32) {
    let inset = (radius * 0.45).min(rect.width() * 0.25);
    let x0 = rect.left() + inset;
    let x1 = rect.right() - inset;
    if x1 <= x0 {
        return;
    }
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(pos2(x0, rect.top()), top_col);
    mesh.colored_vertex(pos2(x1, rect.top()), top_col);
    mesh.colored_vertex(pos2(x1, rect.bottom()), bot_col);
    mesh.colored_vertex(pos2(x0, rect.bottom()), bot_col);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// Samples the frosted wallpaper through a concentric rounded-rect mesh that bends UVs
/// gently outward inside the outer bevel ring (approximating `liquidGL` `edgeFactor` + `pow(edge, 10)`).
fn paint_refracted_rounded_texture(
    painter: &Painter,
    tex: &TextureHandle,
    rect: Rect,
    radius: f32,
    uv: Rect,
    tint: Color32,
) {
    let segs_per_corner = 10usize;
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    let rw = rect.width().max(1.0);
    let rh = rect.height().max(1.0);
    let center = rect.center();
    let c_uv = pos2((uv.left() + uv.right()) * 0.5, (uv.top() + uv.bottom()) * 0.5);

    let ring_points = |rr_scale: f32| -> Vec<(egui::Pos2, egui::Pos2)> {
        let ir = rect.shrink2(vec2_scale(rw, rh, rr_scale));
        let rad = (r * (1.0 - rr_scale)).clamp(0.0, ir.width().min(ir.height()) * 0.5);
        let corners = [
            (pos2(ir.right() - rad, ir.top() + rad), -std::f32::consts::FRAC_PI_2, 0.0),
            (pos2(ir.right() - rad, ir.bottom() - rad), 0.0, std::f32::consts::FRAC_PI_2),
            (pos2(ir.left() + rad, ir.bottom() - rad), std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
            (pos2(ir.left() + rad, ir.top() + rad), std::f32::consts::PI, std::f32::consts::PI * 1.5),
        ];
        // Outer ring (rr_scale == 0.0) pulls UVs inward subtly like a real convex lens bevel!
        let refract_pull = if rr_scale == 0.0 { 0.032 } else { 0.008 };
        let mut pts = Vec::with_capacity(4 * (segs_per_corner + 1));
        for (cc, a0, a1) in corners {
            for s in 0..=segs_per_corner {
                let t = s as f32 / segs_per_corner as f32;
                let ang = a0 + (a1 - a0) * t;
                let p = pos2(cc.x + ang.cos() * rad, cc.y + ang.sin() * rad);
                let nx = ((p.x - rect.left()) / rw) - 0.5;
                let ny = ((p.y - rect.top()) / rh) - 0.5;
                let pu = (uv.left() + ((nx + 0.5) - nx * refract_pull) * uv.width()).clamp(0.0, 1.0);
                let pv = (uv.top() + ((ny + 0.5) - ny * refract_pull) * uv.height()).clamp(0.0, 1.0);
                pts.push((p, pos2(pu, pv)));
            }
        }
        pts
    };

    let outer = ring_points(0.0);
    let inner = ring_points(0.11);
    let n = outer.len() as u32;

    let mut mesh = egui::Mesh::with_texture(tex.id());
    mesh.vertices.push(egui::epaint::Vertex { pos: center, uv: c_uv, color: tint });
    for (p, u) in &inner {
        mesh.vertices.push(egui::epaint::Vertex { pos: *p, uv: *u, color: tint });
    }
    for (p, u) in &outer {
        mesh.vertices.push(egui::epaint::Vertex { pos: *p, uv: *u, color: tint });
    }

    for i in 0..n {
        let next = (i + 1) % n;
        let in0 = 1 + i;
        let in1 = 1 + next;
        let out0 = 1 + n + i;
        let out1 = 1 + n + next;
        mesh.add_triangle(0, in0, in1);
        mesh.add_triangle(in0, out0, out1);
        mesh.add_triangle(in0, out1, in1);
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn vec2_scale(w: f32, h: f32, frac: f32) -> egui::Vec2 {
    let m = w.min(h) * frac;
    egui::vec2(m, m)
}

/// Multi-stop Fresnel specular perimeter ring (strong top + bottom arcs, delicate curved sides).
fn paint_fresnel_rim(painter: &Painter, rect: Rect, radius: f32, is_dark: bool, alpha_mul: f32) {
    let segs_per_corner = 10usize;
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    let corners = [
        (pos2(rect.right() - r, rect.top() + r), -std::f32::consts::FRAC_PI_2, 0.0),
        (pos2(rect.right() - r, rect.bottom() - r), 0.0, std::f32::consts::FRAC_PI_2),
        (pos2(rect.left() + r, rect.bottom() - r), std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
        (pos2(rect.left() + r, rect.top() + r), std::f32::consts::PI, std::f32::consts::PI * 1.5),
    ];

    let mut pts = Vec::with_capacity(4 * (segs_per_corner + 1));
    for (cc, a0, a1) in corners {
        for s in 0..=segs_per_corner {
            let t = s as f32 / segs_per_corner as f32;
            let ang = a0 + (a1 - a0) * t;
            pts.push(pos2(cc.x + ang.cos() * r, cc.y + ang.sin() * r));
        }
    }

    let rh = rect.height().max(1.0);
    let n = pts.len();
    for i in 0..n {
        let p0 = pts[i];
        let p1 = pts[(i + 1) % n];
        let mid_y = ((p0.y + p1.y) * 0.5 - rect.top()) / rh;
        let top_factor = (1.0 - (mid_y / 0.28)).clamp(0.0, 1.0);
        let bot_factor = ((mid_y - 0.72) / 0.28).clamp(0.0, 1.0);
        let base = if is_dark { 0.16 } else { 0.34 };
        let strength = (base + top_factor * (if is_dark { 0.44 } else { 0.52 }) + bot_factor * (if is_dark { 0.26 } else { 0.30 })).clamp(0.0, 0.96);
        let col = Color32::from_rgba_unmultiplied(255, 255, 255, (strength * 255.0 * alpha_mul) as u8);
        painter.line_segment([p0, p1], Stroke::new(1.3, col));
    }
}
