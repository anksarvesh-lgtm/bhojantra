//! Pure-Rust interruptible motion & visual-effects engine for BHOJANTRA
//! native UI (Android, Windows, and macOS — zero JS/WebView/CSS).
//!
//! Principles:
//! - Critically damped springs & cubic ease-out (`(0.23, 1, 0.32, 1)`) for crisp,
//!   physical response (never sluggish ease-in).
//! - Interruptible: re-targeting preserves live presentation value & velocity.
//! - Honors `reduced_motion`: instantly returns settled resting values.
//! - Smart repaint scheduling: discrete transitions repaint only while moving;
//!   ambient drift ticks gently (~30fps) only when enabled.

use egui::{pos2, vec2, Color32, Context, Id, Painter, Pos2, Rect, Shape, Stroke};
use std::time::Duration;

const AMBIENT_TICK: Duration = Duration::from_millis(33);

#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

#[inline]
pub fn ease_out_quint(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(5)
}

#[inline]
pub fn ease_in_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
    }
}

#[inline]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let k = t.clamp(0.0, 1.0);
    Color32::from_rgba_premultiplied(
        lerp(a.r() as f32, b.r() as f32, k).round() as u8,
        lerp(a.g() as f32, b.g() as f32, k).round() as u8,
        lerp(a.b() as f32, b.b() as f32, k).round() as u8,
        lerp(a.a() as f32, b.a() as f32, k).round() as u8,
    )
}

/// Global reduced-motion flag updated once per frame in `draw_frame`.
pub fn set_reduced_motion(ctx: &Context, reduced: bool) {
    ctx.data_mut(|d| d.insert_temp(Id::unique("bj_reduced_motion"), reduced));
}

pub fn is_reduced_motion(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(Id::unique("bj_reduced_motion")).unwrap_or(false))
}

/// Current animation clock in seconds (monotonically advancing).
#[inline]
pub fn anim_time(ctx: &Context) -> f64 {
    ctx.input(|i| i.time)
}

/// Clamped frame delta (`<= 50ms`) so tab-switch or background resume never explodes springs.
#[inline]
fn frame_dt(ctx: &Context) -> f32 {
    ctx.input(|i| i.unstable_dt).clamp(0.001, 0.05)
}

#[derive(Clone, Copy, Debug)]
struct SpringState {
    value: f32,
    velocity: f32,
    last_time: f64,
}

/// Interruptible damped spring (`response_s` = feel speed in seconds,
/// `damping` = 1.0 critically damped, <1.0 gentle bounce).
pub fn animate_spring(
    ctx: &Context,
    id: Id,
    target: f32,
    response_s: f32,
    damping: f32,
    reduced_motion: bool,
) -> f32 {
    if reduced_motion {
        let now = anim_time(ctx);
        ctx.data_mut(|d| d.insert_temp(id, SpringState { value: target, velocity: 0.0, last_time: now }));
        return target;
    }
    let now = anim_time(ctx);
    let mut st = ctx
        .data(|d| d.get_temp::<SpringState>(id))
        .unwrap_or(SpringState { value: target, velocity: 0.0, last_time: now });

    // Avoid advancing multiple times within the same frame.
    let elapsed = (now - st.last_time) as f32;
    if elapsed > 0.0005 {
        let dt = elapsed.clamp(0.001, 0.05);
        let omega = std::f32::consts::TAU / response_s.max(0.04);
        let zeta = damping.clamp(0.35, 1.5);
        // Semi-implicit Euler in 2 substeps for unconditional stability.
        let sub = dt * 0.5;
        for _ in 0..2 {
            let accel = omega * omega * (target - st.value) - 2.0 * zeta * omega * st.velocity;
            st.velocity += accel * sub;
            st.value += st.velocity * sub;
        }
        st.last_time = now;
        if (st.value - target).abs() < 0.0015 && st.velocity.abs() < 0.004 {
            st.value = target;
            st.velocity = 0.0;
        } else {
            ctx.request_repaint();
        }
        ctx.data_mut(|d| d.insert_temp(id, st));
    } else if (st.value - target).abs() >= 0.0015 || st.velocity.abs() >= 0.004 {
        let _ = frame_dt(ctx);
        ctx.request_repaint();
    }
    st.value
}

/// Smooth hover (0..1) and press compression (0..1) spring pair.
pub fn animate_hover_press(
    ctx: &Context,
    id: Id,
    hovered: bool,
    pressed: bool,
    reduced_motion: bool,
) -> (f32, f32) {
    let h = animate_spring(ctx, id.with("hv"), if hovered { 1.0 } else { 0.0 }, 0.16, 1.0, reduced_motion);
    let pr = animate_spring(ctx, id.with("pr"), if pressed { 1.0 } else { 0.0 }, 0.09, 0.92, reduced_motion);
    (h.clamp(0.0, 1.0), pr.clamp(0.0, 1.0))
}

#[derive(Clone, Debug)]
struct TransitionTracker {
    key_hash: u64,
    start_time: f64,
    last_frame: u64,
}

fn hash_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x1000_0000_1b3);
    }
    h
}

/// Returns eased `(progress 0..1, y_offset_px, alpha 0..1)` whenever `route_key` changes
/// or whenever the element remounts after being hidden for at least one frame.
pub fn view_transition(
    ctx: &Context,
    slot_id: &str,
    route_key: &str,
    duration_s: f32,
    reduced_motion: bool,
) -> (f32, f32, f32) {
    if reduced_motion {
        return (1.0, 0.0, 1.0);
    }
    let now = anim_time(ctx);
    let frame = ctx.cumulative_frame_nr();
    let id = Id::unique(("bj_view_tx", slot_id));
    let kh = hash_str(route_key);
    let prev = ctx.data(|d| d.get_temp::<TransitionTracker>(id));
    let should_restart = match prev {
        None => true,
        Some(ref t) => t.key_hash != kh || frame.saturating_sub(t.last_frame) > 1,
    };
    let mut tr = if should_restart {
        TransitionTracker { key_hash: kh, start_time: now, last_frame: frame }
    } else {
        prev.unwrap()
    };
    tr.last_frame = frame;
    ctx.data_mut(|d| d.insert_temp(id, tr.clone()));

    let raw = ((now - tr.start_time) as f32 / duration_s.max(0.05)).clamp(0.0, 1.0);
    if raw < 1.0 {
        ctx.request_repaint();
    }
    let eased = ease_out_quint(raw);
    let y_offset = (1.0 - eased) * 14.0;
    let alpha = 0.25 + 0.75 * eased;
    (eased, y_offset, alpha.clamp(0.0, 1.0))
}

/// Staggered reveal `(y_offset_px, alpha, scale)` for icon grids & card rows.
pub fn stagger_reveal(
    ctx: &Context,
    group_key: &str,
    index: usize,
    reduced_motion: bool,
) -> (f32, f32, f32) {
    if reduced_motion {
        return (0.0, 1.0, 1.0);
    }
    let now = anim_time(ctx);
    let id = Id::unique(("bj_stagger", group_key));
    let start = match ctx.data(|d| d.get_temp::<f64>(id)) {
        Some(t) => t,
        None => {
            ctx.data_mut(|d| d.insert_temp(id, now));
            now
        }
    };
    let delay = ((index as f32) * 0.022).min(0.32);
    let dur = 0.28f32;
    let raw = (((now - start) as f32) - delay) / dur;
    if raw < 1.0 {
        ctx.request_repaint();
    }
    let eased = ease_out_quint(raw.clamp(0.0, 1.0));
    let y_off = (1.0 - eased) * 12.0;
    let alpha = eased.clamp(0.0, 1.0);
    let scale = 0.94 + 0.06 * eased;
    (y_off, alpha, scale)
}

/// Resets a stagger group so the next time a user enters the view it cascades cleanly again.
pub fn reset_stagger_if_changed(ctx: &Context, group_key: &str, active_token: &str) {
    let tid = Id::unique(("bj_stagger_tok", group_key));
    let kh = hash_str(active_token);
    let prev = ctx.data(|d| d.get_temp::<u64>(tid));
    if prev != Some(kh) {
        let now = anim_time(ctx);
        ctx.data_mut(|d| {
            d.insert_temp(tid, kh);
            d.insert_temp(Id::unique(("bj_stagger", group_key)), now);
        });
    }
}

/// Chart reveal progress `0..=1` driven cleanly on mount / route change.
pub fn chart_reveal(ctx: &Context, chart_id: &str, duration_s: f32, reduced_motion: bool) -> f32 {
    if reduced_motion {
        return 1.0;
    }
    let now = anim_time(ctx);
    let frame = ctx.cumulative_frame_nr();
    let id = Id::unique(("bj_chart_rev", chart_id));
    let prev: Option<(f64, u64)> = ctx.data(|d| d.get_temp(id));
    let start = match prev {
        Some((t0, last_f)) if frame.saturating_sub(last_f) <= 2 => t0,
        _ => now,
    };
    ctx.data_mut(|d| d.insert_temp(id, (start, frame)));
    let raw = ((now - start) as f32 / duration_s.max(0.1)).clamp(0.0, 1.0);
    if raw < 1.0 {
        ctx.request_repaint();
    }
    ease_out_quint(raw)
}

/// Smooth periodic beacon pulse `0.0..=1.0` (schedules gentle 30fps ambient repaint).
pub fn pulse_phase(ctx: &Context, period_s: f32, reduced_motion: bool) -> f32 {
    if reduced_motion {
        return 0.0;
    }
    ctx.request_repaint_after(AMBIENT_TICK);
    let t = anim_time(ctx) as f32;
    ((t / period_s.max(0.4)) * std::f32::consts::TAU).sin() * 0.5 + 0.5
}

/// Ambient slow drift phase `(dx, dy)` in `-1..1` for atmospheric backdrop glow orbs.
pub fn ambient_drift(ctx: &Context, reduced_motion: bool) -> (f32, f32) {
    if reduced_motion {
        return (0.0, 0.0);
    }
    ctx.request_repaint_after(AMBIENT_TICK);
    let t = anim_time(ctx) as f32;
    ((t * 0.34).sin(), (t * 0.26 + 1.1).cos())
}

/// Triggers a brief soft radial ripple halo anchored at `pos` for `id`.
pub fn trigger_ripple(ctx: &Context, id: Id, pos: Pos2) {
    let now = anim_time(ctx);
    ctx.data_mut(|d| d.insert_temp(id.with("ripple"), (now, pos)));
    ctx.request_repaint();
}

/// Paints any active click ripple expanding smoothly inside `clip_rect`.
pub fn paint_ripple(
    ctx: &Context,
    painter: &Painter,
    id: Id,
    clip_rect: Rect,
    color: Color32,
    reduced_motion: bool,
) {
    if reduced_motion {
        return;
    }
    let Some((t0, origin)) = ctx.data(|d| d.get_temp::<(f64, Pos2)>(id.with("ripple"))) else {
        return;
    };
    let elapsed = (anim_time(ctx) - t0) as f32;
    let dur = 0.42f32;
    if elapsed < 0.0 || elapsed > dur {
        return;
    }
    ctx.request_repaint();
    let p = ease_out_cubic(elapsed / dur);
    let max_r = clip_rect.width().max(clip_rect.height()) * 0.9;
    let r = 8.0 + max_r * p;
    let alpha = ((1.0 - p) * 0.34 * 255.0).round().clamp(0.0, 255.0) as u8;
    let clipped = painter.with_clip_rect(clip_rect);
    clipped.circle_filled(
        origin,
        r,
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha),
    );
    // Second Fresnel liquid edge ring trailing behind the main droplet wave
    let ring_a = ((1.0 - p) * 0.52 * 255.0).round().clamp(0.0, 255.0) as u8;
    clipped.circle_stroke(
        origin,
        r,
        Stroke::new(1.8 * (1.0 - p * 0.5), Color32::from_rgba_unmultiplied(255, 250, 244, ring_a)),
    );
    if p > 0.14 {
        let p2 = ((p - 0.14) / 0.86).clamp(0.0, 1.0);
        let r2 = 6.0 + max_r * 0.72 * p2;
        let a2 = ((1.0 - p2) * 0.28 * 255.0).round().clamp(0.0, 255.0) as u8;
        clipped.circle_stroke(
            origin,
            r2,
            Stroke::new(1.2, Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a2)),
        );
    }
}

/// Renders an organic morphing liquid metaball blob as a smooth radial-gradient GPU mesh.
pub fn paint_liquid_blob(
    painter: &Painter,
    center: Pos2,
    base_radius: f32,
    time_s: f32,
    seed: f32,
    color: Color32,
) {
    let segs: u32 = 44;
    let mut mesh = egui::Mesh::default();
    let mid_col = Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        ((color.a() as f32) * 0.44) as u8,
    );
    let edge = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 0);

    mesh.colored_vertex(center, color);
    let mut radii = Vec::with_capacity(segs as usize);
    for i in 0..segs {
        let ang = (i as f32 / segs as f32) * std::f32::consts::TAU;
        // Multi-harmonic organic fluid surface wobble (looks like molten glass / lava lamp)
        let wobble = 1.0
            + 0.16 * (ang * 2.0 + time_s * 0.85 + seed).sin()
            + 0.11 * (ang * 3.0 - time_s * 1.15 + seed * 1.7).cos()
            + 0.06 * (ang * 5.0 + time_s * 0.60 + seed * 0.4).sin();
        let r = base_radius * wobble;
        radii.push((ang, r));
        let rm = r * 0.54;
        mesh.colored_vertex(center + vec2(ang.cos() * rm, ang.sin() * rm), mid_col);
    }
    for (ang, r) in radii {
        mesh.colored_vertex(center + vec2(ang.cos() * r, ang.sin() * r), edge);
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
    painter.add(Shape::mesh(mesh));
}

/// Renders a flowing translucent liquid caustic light wave undulating across `rect`.
pub fn paint_caustic_ribbon(
    painter: &Painter,
    rect: Rect,
    time_s: f32,
    phase: f32,
    y_norm: f32,
    thickness: f32,
    color: Color32,
) {
    let steps: u32 = 34;
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    let base_y = rect.top() + h * y_norm;
    let edge = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 0);
    let mut mesh = egui::Mesh::default();
    for i in 0..=steps {
        let u = i as f32 / steps as f32;
        let x = rect.left() + u * w;
        let cy = base_y
            + (u * 5.2 + time_s * 0.9 + phase).sin() * (h * 0.055)
            + (u * 9.5 - time_s * 0.65 + phase * 1.4).cos() * (h * 0.024);
        let th = thickness * (0.65 + 0.35 * (u * std::f32::consts::PI).sin());
        mesh.colored_vertex(pos2(x, cy - th), edge);
        mesh.colored_vertex(pos2(x, cy), color);
        mesh.colored_vertex(pos2(x, cy + th), edge);
    }
    for i in 0..steps {
        let b = i * 3;
        let n = (i + 1) * 3;
        // Top half triangle strip
        mesh.add_triangle(b, b + 1, n + 1);
        mesh.add_triangle(b, n + 1, n);
        // Bottom half triangle strip
        mesh.add_triangle(b + 1, b + 2, n + 2);
        mesh.add_triangle(b + 1, n + 2, n + 1);
    }
    painter.add(Shape::mesh(mesh));
}

/// Renders a living liquid specular glint sweeping smoothly across a glass card's top rim.
pub fn paint_glass_shimmer_edge(
    ctx: &Context,
    painter: &Painter,
    rect: Rect,
    radius: f32,
    phase: f32,
    is_dark: bool,
    reduced_motion: bool,
) {
    let inset = radius.min(rect.width() * 0.25);
    let x0 = rect.left() + inset;
    let x1 = rect.right() - inset;
    if x1 <= x0 + 8.0 {
        return;
    }
    let y = rect.top() + 1.0;
    let base_a = if is_dark { 38u8 } else { 145u8 };
    painter.line_segment(
        [pos2(x0, y), pos2(x1, y)],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 246, 237, base_a)),
    );
    if reduced_motion {
        return;
    }
    ctx.request_repaint_after(AMBIENT_TICK);
    let t = (anim_time(ctx) as f32 * 0.48 + phase).fract();
    // Gliding liquid light bead along the rounded glass rim
    let span = x1 - x0;
    let cx = x0 + span * (-0.15 + 1.3 * t);
    let half = (span * 0.24).clamp(24.0, 96.0);
    let s0 = (cx - half).clamp(x0, x1);
    let s1 = (cx + half).clamp(x0, x1);
    if s1 > s0 + 2.0 {
        let peak = if is_dark { 175u8 } else { 245u8 };
        let mid = (s0 + s1) * 0.5;
        painter.line_segment(
            [pos2(s0, y), pos2(mid, y)],
            Stroke::new(1.6, Color32::from_rgba_unmultiplied(255, 232, 210, peak / 2)),
        );
        painter.line_segment(
            [pos2(mid, y), pos2(s1, y)],
            Stroke::new(1.6, Color32::from_rgba_unmultiplied(255, 250, 245, peak)),
        );
    }
    // Very faint diagonal liquid glass sheen inside the card
    let clipped = painter.with_clip_rect(rect);
    let diag_x = rect.left() + rect.width() * (-0.35 + 1.7 * t);
    let band = (rect.width() * 0.16).clamp(36.0, 120.0);
    let sheen_a = if is_dark { 10u8 } else { 18u8 };
    let pts = vec![
        pos2(diag_x - band, rect.bottom()),
        pos2(diag_x, rect.bottom()),
        pos2(diag_x + band * 1.4, rect.top()),
        pos2(diag_x + band * 0.4, rect.top()),
    ];
    clipped.add(Shape::convex_polygon(pts, Color32::from_rgba_unmultiplied(255, 248, 242, sheen_a), Stroke::NONE));
}

/// Flowing coral-amber-white specular glint gliding along a horizontal divider (e.g., Top Bar bottom).
pub fn paint_liquid_border_line(
    ctx: &Context,
    painter: &Painter,
    x0: f32,
    x1: f32,
    y: f32,
    accent: Color32,
    reduced_motion: bool,
) {
    if reduced_motion || x1 <= x0 + 20.0 {
        return;
    }
    ctx.request_repaint_after(AMBIENT_TICK);
    let t = (anim_time(ctx) as f32 * 0.24).fract();
    let span = x1 - x0;
    let cx = x0 + span * (-0.2 + 1.4 * t);
    let half = (span * 0.22).clamp(60.0, 220.0);
    let a = (cx - half).clamp(x0, x1);
    let b = (cx + half).clamp(x0, x1);
    if b > a + 4.0 {
        let mid = (a + b) * 0.5;
        painter.line_segment([pos2(a, y), pos2(mid, y)], Stroke::new(1.8, accent.gamma_multiply(0.55)));
        painter.line_segment([pos2(mid, y), pos2(b, y)], Stroke::new(2.0, Color32::from_rgba_unmultiplied(255, 245, 232, 190)));
    }
}

/// Liquid caustic scan beam & pulsing Fresnel ring animating over the 60s Attendance QR card.
pub fn paint_liquid_qr_scan(
    ctx: &Context,
    painter: &Painter,
    rect: Rect,
    accent: Color32,
    reduced_motion: bool,
) {
    if reduced_motion {
        return;
    }
    ctx.request_repaint_after(AMBIENT_TICK);
    let t = anim_time(ctx) as f32;
    let pulse = (t * 2.2).sin() * 0.5 + 0.5;
    painter.rect_stroke(
        rect.expand(3.0 + pulse * 6.0),
        egui::CornerRadius::same(16),
        Stroke::new(1.6, accent.gamma_multiply(0.45 * (1.0 - pulse * 0.5))),
        egui::StrokeKind::Outside,
    );
    let y_norm = (t * 0.72).sin() * 0.5 + 0.5;
    let sy = rect.top() + 14.0 + (rect.height() - 28.0) * y_norm;
    let beam = Rect::from_min_max(pos2(rect.left() + 10.0, sy - 10.0), pos2(rect.right() - 10.0, sy + 10.0));
    painter.with_clip_rect(rect).rect_filled(beam, egui::CornerRadius::same(4), accent.gamma_multiply(0.16));
    painter.with_clip_rect(rect).line_segment(
        [pos2(rect.left() + 12.0, sy), pos2(rect.right() - 12.0, sy)],
        Stroke::new(2.0, accent.gamma_multiply(0.85)),
    );
}

/// Renders 22 soft rising espresso-amber & pearl ambient motes for a living, warm feel.
pub fn paint_living_particles(painter: &Painter, rect: Rect, time_s: f32, is_dark: bool) {
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    for i in 0..22u32 {
        let fi = i as f32;
        let speed = 0.018 + (i % 5) as f32 * 0.006;
        let x_seed = ((fi * 0.618_034) + 0.13).fract();
        let y_prog = (1.0 - (time_s * speed + fi * 0.173).fract()).clamp(0.0, 1.0);
        let sway = (time_s * (0.45 + (i % 3) as f32 * 0.18) + fi * 2.1).sin() * 24.0;
        let x = rect.left() + x_seed * w + sway;
        let y = rect.top() + y_prog * h;
        // Fade gently near top and bottom viewport edges
        let edge_fade = (y_prog * 5.0).min(1.0) * ((1.0 - y_prog) * 4.0).min(1.0);
        let twinkle = (time_s * (1.2 + (i % 4) as f32 * 0.4) + fi).sin() * 0.35 + 0.65;
        let r = 1.6 + (i % 4) as f32 * 1.15;
        let base_a = if is_dark { 58.0 } else { 42.0 };
        let a = (base_a * edge_fade * twinkle).round().clamp(0.0, 90.0) as u8;
        if a == 0 {
            continue;
        }
        let col = match i % 3 {
            0 => Color32::from_rgba_unmultiplied(255, 198, 128, a), // warm amber mote
            1 => Color32::from_rgba_unmultiplied(255, 134, 96, a),  // coral ember
            _ => Color32::from_rgba_unmultiplied(255, 248, 240, a), // pearl dust
        };
        painter.circle_filled(pos2(x, y), r * 2.4, col.gamma_multiply(0.28));
        painter.circle_filled(pos2(x, y), r, col);
    }
}

/// Paints a silky fading wake of translucent liquid droplets trailing the cursor/touch.
pub fn paint_pointer_trail(ctx: &Context, color: Color32, reduced_motion: bool) {
    if reduced_motion {
        return;
    }
    let tid = Id::unique("bj_ptr_trail");
    let now = anim_time(ctx);
    let mut pts: Vec<(Pos2, f64)> = ctx.data(|d| d.get_temp(tid)).unwrap_or_default();
    if let Some(pos) = ctx.pointer_latest_pos() {
        let add = match pts.last() {
            Some((last, _)) => last.distance(pos) > 4.0,
            None => true,
        };
        if add {
            pts.push((pos, now));
            if pts.len() > 9 {
                pts.remove(0);
            }
        }
    }
    pts.retain(|(_, t)| now - *t < 0.34);
    ctx.data_mut(|d| d.insert_temp(tid, pts.clone()));
    if pts.is_empty() {
        return;
    }
    ctx.request_repaint_after(Duration::from_millis(16));
    let screen = ctx.content_rect();
    egui::Area::new(Id::unique("bj_ptr_trail_layer"))
        .fixed_pos(screen.min)
        .order(egui::Order::Tooltip)
        .interactable(false)
        .show(ctx, |ui| {
            let pt = ui.painter();
            for (pos, t0) in &pts {
                let age = ((now - *t0) as f32 / 0.34).clamp(0.0, 1.0);
                let inv = 1.0 - age;
                let r = 3.0 + inv * 7.5;
                let a = (inv * inv * 68.0).round() as u8;
                pt.circle_filled(
                    *pos,
                    r,
                    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), a),
                );
                pt.circle_stroke(
                    *pos,
                    r + 1.0,
                    Stroke::new(0.8, Color32::from_rgba_unmultiplied(255, 250, 244, a / 2)),
                );
            }
        });
}

/// Smoothly counts up the first numeric value inside a formatted KPI string (e.g., `"₹1,24,500"`).
pub fn animate_kpi_text(ctx: &Context, id: &str, target_text: &str, reduced_motion: bool) -> String {
    if reduced_motion {
        return target_text.to_owned();
    }
    let k = chart_reveal(ctx, id, 0.65, reduced_motion);
    if k >= 0.999 {
        return target_text.to_owned();
    }
    let bytes = target_text.as_bytes();
    let Some(start) = bytes.iter().position(|b| b.is_ascii_digit()) else {
        return target_text.to_owned();
    };
    let mut end = start;
    while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b',' || bytes[end] == b'.') {
        end += 1;
    }
    let raw_num = &target_text[start..end];
    let clean: String = raw_num.chars().filter(|&c| c != ',').collect();
    let Ok(val) = clean.parse::<f64>() else {
        return target_text.to_owned();
    };
    let decimals = clean.split_once('.').map(|(_, f)| f.len()).unwrap_or(0);
    let shown = val * k as f64;
    let formatted_num = if decimals > 0 {
        format!("{shown:.prec$}", prec = decimals)
    } else if raw_num.contains(',') {
        let n = shown.round() as i64;
        format_indian_grouping(n)
    } else {
        format!("{:.0}", shown.round())
    };
    format!("{}{}{}", &target_text[..start], formatted_num, &target_text[end..])
}

fn format_indian_grouping(n: i64) -> String {
    let neg = n < 0;
    let s = n.unsigned_abs().to_string();
    if s.len() <= 3 {
        return if neg { format!("-{s}") } else { s };
    }
    let (head, tail) = s.split_at(s.len() - 3);
    let mut parts: Vec<&str> = Vec::new();
    let mut idx = head.len();
    while idx > 2 {
        parts.push(&head[idx - 2..idx]);
        idx -= 2;
    }
    parts.push(&head[..idx]);
    parts.reverse();
    let out = format!("{},{}", parts.join(","), tail);
    if neg { format!("-{out}") } else { out }
}

/// Paints a crisp anti-aliased rotating arc spinner.
pub fn draw_spinner(
    ctx: &Context,
    painter: &Painter,
    center: Pos2,
    radius: f32,
    color: Color32,
    reduced_motion: bool,
) {
    let base_angle = if reduced_motion {
        0.0
    } else {
        ctx.request_repaint_after(Duration::from_millis(16));
        (anim_time(ctx) as f32) * 5.2
    };
    // Faint full ring track
    painter.circle_stroke(center, radius, Stroke::new(2.0, color.gamma_multiply(0.22)));
    // Rotating active arc
    let steps = 14usize;
    let sweep = std::f32::consts::PI * 1.15;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let a = base_angle + sweep * (i as f32 / steps as f32);
        pts.push(pos2(center.x + a.cos() * radius, center.y + a.sin() * radius));
    }
    painter.add(Shape::line(pts, Stroke::new(2.2, color)));
}

/// Paints a subtle diagonal specular sheen sweep across `rect` when `active_0_to_1 > 0`.
pub fn paint_hover_sheen(painter: &Painter, rect: Rect, corner_r: u8, strength: f32, ptr_opt: Option<Pos2>) {
    if strength <= 0.02 {
        return;
    }
    let clipped = painter.with_clip_rect(rect);
    let cx = ptr_opt
        .map(|p| p.x.clamp(rect.left(), rect.right()))
        .unwrap_or(rect.center().x);
    let band_w = rect.width().max(60.0) * 0.42;
    let alpha = (strength * 26.0).round().clamp(0.0, 48.0) as u8;
    if alpha > 0 {
        for layer in (1..=4).rev() {
            let k = layer as f32 / 4.0;
            let r = Rect::from_center_size(pos2(cx, rect.center().y), vec2(band_w * k, rect.height()));
            clipped.rect_filled(
                r,
                egui::CornerRadius::same(corner_r),
                Color32::from_rgba_unmultiplied(255, 248, 240, (alpha as f32 * (1.0 - k * 0.3)) as u8),
            );
        }
    }
}

/// Smooth soft theme crossfade flash when switching Dark <-> Light mode.
pub fn draw_theme_crossfade(ctx: &Context, current_is_dark: bool, reduced_motion: bool) {
    let tid = Id::unique("bj_theme_xfade");
    let prev: Option<(bool, f64)> = ctx.data(|d| d.get_temp(tid));
    let now = anim_time(ctx);
    let start = match prev {
        Some((was_dark, t0)) if was_dark == current_is_dark => t0,
        Some((_was_dark, _)) => {
            ctx.data_mut(|d| d.insert_temp(tid, (current_is_dark, now)));
            now
        }
        None => {
            ctx.data_mut(|d| d.insert_temp(tid, (current_is_dark, now - 1.0)));
            now - 1.0
        }
    };
    if reduced_motion {
        return;
    }
    let elapsed = (now - start) as f32;
    let dur = 0.24f32;
    if elapsed < dur {
        ctx.request_repaint();
        let a = ((1.0 - ease_out_cubic(elapsed / dur)) * 0.38 * 255.0).round() as u8;
        let fade_col = if current_is_dark {
            Color32::from_rgba_unmultiplied(0xF7, 0xEF, 0xE7, a)
        } else {
            Color32::from_rgba_unmultiplied(0x16, 0x07, 0x07, a)
        };
        let screen = ctx.content_rect();
        egui::Area::new(Id::unique("bj_theme_xfade_layer"))
            .fixed_pos(screen.min)
            .order(egui::Order::Tooltip)
            .interactable(false)
            .show(ctx, |ui| {
                ui.painter().rect_filled(screen, 0.0, fade_col);
            });
    }
}
