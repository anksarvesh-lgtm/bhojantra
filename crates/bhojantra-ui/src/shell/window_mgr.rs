//! Window Manager renderer for Phase 1 solid windows (16 px radius everywhere,
//! edge-to-edge 216 px sidebar with coloured icons, 52 px flat toolbar with title & search,
//! >= 44 x 44 px hit areas on all window buttons, drag, resize, and bring-to-front).

use crate::shell::apps::{AppRegistry, ShellAppCtx};
use crate::shell::dock::{DockInsets, ShellDockInfo};
use crate::shell::glass::GlassBackdrop;
use crate::shell::icons::IconCache;
use crate::shell::{DesktopShellPrefs, ShellActions, ShellColors, ShellWallpaperInfo, WindowState, MENU_BAR_H};
use crate::theme::bold_font;
use bhojantra_core::AppState;
use egui::{
    pos2, vec2, Align2, Area, Color32, Context, CornerRadius, Frame, Id, LayerId, Margin, Order,
    Pos2, Rect, RichText, ScrollArea, Sense, Shadow, Stroke, StrokeKind, TextEdit,
};

pub const CORNER_RADIUS: u8 = 16;
pub const SIDEBAR_W: f32 = 216.0;
pub const SIDEBAR_NARROW_W: f32 = 172.0;
pub const SIDEBAR_COLLAPSED_W: f32 = 68.0;
pub const TOOLBAR_H: f32 = 52.0;
pub const MIN_WIN_W: f32 = 500.0;
pub const MIN_WIN_H: f32 = 260.0;
pub const HIT_MIN: f32 = 44.0;

pub fn zoomed_window_rect(screen: Rect) -> Rect {
    Rect::from_min_max(
        pos2(screen.left() + 4.0, screen.top() + MENU_BAR_H + 2.0),
        pos2(screen.right() - 4.0, screen.bottom() - 4.0),
    )
}

pub fn clamp_window_rect(rect: Rect, screen: Rect, insets: DockInsets) -> Rect {
    let avail_w = (screen.width() - insets.left - insets.right - 16.0).max(MIN_WIN_W);
    let avail_h = (screen.height() - MENU_BAR_H - insets.bottom - 16.0).max(MIN_WIN_H);
    let w = rect.width().clamp(MIN_WIN_W.min(avail_w), avail_w);
    let h = rect.height().clamp(MIN_WIN_H.min(avail_h), avail_h);
    let min_x = screen.left() + insets.left + 8.0;
    let max_x = (screen.right() - insets.right - w - 8.0).max(min_x);
    let min_y = screen.top() + MENU_BAR_H + 8.0;
    let max_y = (screen.bottom() - insets.bottom - h - 8.0).max(min_y);
    Rect::from_min_size(pos2(rect.left().clamp(min_x, max_x), rect.top().clamp(min_y, max_y)), vec2(w, h))
}

/// Automatically arranges all open, non-minimized windows into a balanced,
/// zero-overlap layout respecting Menu Bar and Dock safe margins.
pub fn auto_arrange_windows(prefs: &mut DesktopShellPrefs, screen: Rect, insets: DockInsets) {
    let ids: Vec<String> = prefs
        .z_order
        .iter()
        .filter(|id| prefs.windows.get(*id).is_some_and(|w| w.open && !w.minimized))
        .cloned()
        .collect();
    let n = ids.len();
    if n == 0 {
        return;
    }

    let pad_x = 14.0f32;
    let gap = 12.0f32;
    let work = Rect::from_min_max(
        pos2(screen.left() + insets.left + pad_x, screen.top() + MENU_BAR_H + 12.0),
        pos2(screen.right() - insets.right - pad_x, screen.bottom() - insets.bottom - 12.0),
    );
    let aw = work.width().max(MIN_WIN_W);
    let ah = work.height().max(MIN_WIN_H);

    let set_rect = |prefs: &mut DesktopShellPrefs, id: &str, r: Rect| {
        if let Some(w) = prefs.windows.get_mut(id) {
            w.pos = [r.min.x, r.min.y];
            w.size = [r.width(), r.height()];
            w.zoomed = false;
        }
    };

    match n {
        1 => {
            let tw = aw.min(1120.0);
            let th = ah.min(690.0);
            let r = Rect::from_center_size(work.center(), vec2(tw, th));
            set_rect(prefs, &ids[0], r);
        }
        2 => {
            let hw = (aw - gap) * 0.5;
            set_rect(prefs, &ids[0], Rect::from_min_size(work.min, vec2(hw, ah)));
            set_rect(prefs, &ids[1], Rect::from_min_size(pos2(work.left() + hw + gap, work.top()), vec2(hw, ah)));
        }
        3 => {
            let lw = (aw - gap) * 0.52;
            let rw = aw - gap - lw;
            let hh = (ah - gap) * 0.5;
            set_rect(prefs, &ids[0], Rect::from_min_size(work.min, vec2(lw, ah)));
            set_rect(prefs, &ids[1], Rect::from_min_size(pos2(work.left() + lw + gap, work.top()), vec2(rw, hh)));
            set_rect(prefs, &ids[2], Rect::from_min_size(pos2(work.left() + lw + gap, work.top() + hh + gap), vec2(rw, hh)));
        }
        _ => {
            let cols = (n as f32).sqrt().ceil() as usize;
            let rows = (n + cols - 1) / cols;
            let ch = (ah - gap * (rows.saturating_sub(1) as f32)) / rows as f32;
            for (i, id) in ids.iter().enumerate() {
                let row = i / cols;
                let col = i % cols;
                let items_in_row = if row + 1 == rows { n - row * cols } else { cols };
                let cw = (aw - gap * (items_in_row.saturating_sub(1) as f32)) / items_in_row as f32;
                let x = work.left() + col as f32 * (cw + gap);
                let y = work.top() + row as f32 * (ch + gap);
                set_rect(prefs, id, Rect::from_min_size(pos2(x, y), vec2(cw, ch)));
            }
        }
    }
    prefs.dirty = true;
}

#[allow(clippy::too_many_arguments)]
pub fn render_windows(
    ctx: &Context,
    screen: Rect,
    registry: &AppRegistry,
    prefs: &mut DesktopShellPrefs,
    icons: &IconCache,
    state: &mut AppState,
    colors: &ShellColors,
    wp_info: &ShellWallpaperInfo,
    dock_info: &ShellDockInfo,
    dock_insets: DockInsets,
    backdrop: Option<GlassBackdrop<'_>>,
    actions: &mut ShellActions,
) {
    let role = state.active_role;
    let order: Vec<String> = prefs
        .z_order
        .iter()
        .filter(|id| {
            let Some(app) = registry.get(id) else { return false };
            if !app.allowed_roles().contains(&role) {
                return false;
            }
            prefs.windows.get(*id).is_some_and(|w| w.open && !w.minimized)
        })
        .cloned()
        .collect();

    let active_id = order.last().cloned();
    prefs.active_app = active_id.clone();

    let mut bring_to_front: Option<String> = None;
    let mut dirty = false;
    let mut sb_hover_tip: Option<(Pos2, &'static str)> = None;

    // Non-stealing topmost hit detection: clicking anywhere on an unfocused window brings it to front.
    if let Some(click_pos) = ctx.input(|i| i.pointer.primary_pressed().then(|| i.pointer.interact_pos()).flatten()) {
        for id in order.iter().rev() {
            let Some(app) = registry.get(id) else { continue };
            let Some(w) = prefs.windows.get(id) else { continue };
            let r = if w.zoomed {
                zoomed_window_rect(screen)
            } else {
                clamp_window_rect(
                    Rect::from_min_size(pos2(w.pos[0], w.pos[1]), vec2(w.size[0], w.size[1])),
                    screen,
                    dock_insets,
                )
            };
            if r.contains(click_pos) {
                let _ = app;
                if active_id.as_deref() != Some(id.as_str()) {
                    bring_to_front = Some(id.clone());
                }
                break;
            }
        }
    }

    for (idx, id) in order.iter().enumerate() {
        let Some(app) = registry.get(id) else { continue };
        let is_active = active_id.as_deref() == Some(id.as_str());

        let win_state = prefs.windows.entry(id.clone()).or_insert_with(|| {
            WindowState::default_for(app.default_size(), idx, screen)
        });
        let raw_rect = if win_state.zoomed {
            zoomed_window_rect(screen)
        } else {
            clamp_window_rect(
                Rect::from_min_size(
                    pos2(win_state.pos[0], win_state.pos[1]),
                    vec2(win_state.size[0], win_state.size[1]),
                ),
                screen,
                dock_insets,
            )
        };

        let area_id = Id::unique(("desktop_win", id.as_str()));
        // Keep exact z_order layering (back-to-front).
        ctx.move_to_top(LayerId::new(Order::Middle, area_id));
        let mut requested_close = false;
        let mut requested_min = false;
        let mut requested_zoom = false;
        let mut next_rect = raw_rect;
        let mut dragged_or_resized = false;
        let mut clicked_inside = false;
        let expanded_target = if raw_rect.width() < 740.0 {
            SIDEBAR_NARROW_W
        } else {
            SIDEBAR_W
        };
        let target_sb_w = if win_state.sidebar_collapsed {
            SIDEBAR_COLLAPSED_W
        } else {
            expanded_target
        };
        let anim_id = area_id.with("sb_anim_w");
        let prev_sb_w: f32 = ctx
            .data(|d| d.get_temp(anim_id))
            .unwrap_or(target_sb_w);
        let cur_sb_w = if state.settings.reduced_motion {
            target_sb_w
        } else {
            let delta = target_sb_w - prev_sb_w;
            if delta.abs() > 0.5 {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
                prev_sb_w + delta * 0.30
            } else {
                target_sb_w
            }
        };
        ctx.data_mut(|d| d.insert_temp(anim_id, cur_sb_w));

        // Paint each window on its own Area in strict stacking order (z_order index).
        Area::new(area_id)
            .fixed_pos(raw_rect.min)
            .order(Order::Middle)
            .interactable(true)
            .show(ctx, |ui| {
                let p = ui.painter();
                let shadow = if is_active {
                    Shadow {
                        offset: [0, 18],
                        blur: 38,
                        spread: 0,
                        color: Color32::from_black_alpha(120),
                    }
                } else {
                    Shadow {
                        offset: [0, 8],
                        blur: 18,
                        spread: 0,
                        color: Color32::from_black_alpha(52),
                    }
                };
                p.add(shadow.as_shape(raw_rect, CornerRadius::same(CORNER_RADIUS)));

                // Outer frame clip container (solid fill, 16 px radius everywhere).
                let frame_stroke = if is_active {
                    Stroke::new(1.5, colors.win_active_border)
                } else {
                    Stroke::new(1.0, colors.win_inactive_border)
                };
                ui.scope_builder(egui::UiBuilder::new().max_rect(raw_rect), |ui| {
                    // Animated collapsible sidebar width (68 px icons-only <-> 216/172 px expanded).
                    let sb_w = cur_sb_w.clamp(SIDEBAR_COLLAPSED_W, SIDEBAR_W);
                    let collapse_t = ((sb_w - SIDEBAR_COLLAPSED_W)
                        / (expanded_target - SIDEBAR_COLLAPSED_W).max(1.0))
                    .clamp(0.0, 1.0);
                    let label_alpha = ((sb_w - 110.0) / 52.0).clamp(0.0, 1.0);
                    let show_icons_only = label_alpha < 0.08;

                    // ── Left Sidebar (edge-to-edge Liquid Glass frosted wallpaper + calibrated tint) ──
                    let sb_rect = Rect::from_min_max(
                        raw_rect.min,
                        pos2(raw_rect.left() + sb_w, raw_rect.bottom()),
                    );
                    let sb_cr = CornerRadius {
                        nw: CORNER_RADIUS,
                        sw: CORNER_RADIUS,
                        ne: 0,
                        se: 0,
                    };
                    if let Some(bd) = backdrop {
                        let uv = bd.uv_for(sb_rect);
                        let bg_a = ((0.70 + (1.0 - wp_info.glass_solidity) * 0.25)
                            * if is_active { 1.0 } else { 0.86 })
                        .clamp(0.45, 0.96);
                        ui.painter().image(
                            bd.blurred_tex.id(),
                            sb_rect,
                            uv,
                            Color32::from_white_alpha((bg_a * 255.0) as u8),
                        );
                    }
                    let sb_tint_alpha = {
                        let s = ((wp_info.glass_solidity - 0.25) / 0.70).clamp(0.0, 1.0);
                        let base = if colors.is_dark { 0.34 + s * 0.42 } else { 0.48 + s * 0.38 };
                        (if is_active { base } else { (base + 0.12).min(0.92) }).clamp(0.30, 0.92)
                    };
                    let sb_base = if is_active { colors.sidebar_bg } else { colors.sidebar_bg_inactive };
                    let sb_tint = Color32::from_rgba_unmultiplied(
                        sb_base.r(),
                        sb_base.g(),
                        sb_base.b(),
                        (sb_tint_alpha * 255.0) as u8,
                    );
                    ui.painter().rect_filled(sb_rect, sb_cr, sb_tint);
                    // Vertical hairline divider between glass sidebar & solid content.
                    ui.painter().line_segment(
                        [pos2(sb_rect.right(), sb_rect.top()), pos2(sb_rect.right(), sb_rect.bottom())],
                        Stroke::new(1.0, colors.border),
                    );
                    // Drag the sidebar divider to expand or shrink smoothly!
                    let sb_div_hit = Rect::from_center_size(
                        pos2(sb_rect.right(), sb_rect.center().y),
                        vec2(10.0, sb_rect.height()),
                    );
                    let sb_div_resp = ui
                        .interact(sb_div_hit, area_id.with("sb_div_drag"), Sense::drag())
                        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                    if sb_div_resp.dragged() {
                        clicked_inside = true;
                        let dx = sb_div_resp.drag_delta().x;
                        let next_w = (sb_w + dx).clamp(SIDEBAR_COLLAPSED_W, SIDEBAR_W);
                        ctx.data_mut(|d| d.insert_temp(anim_id, next_w));
                        if next_w < 116.0 && !win_state.sidebar_collapsed {
                            win_state.sidebar_collapsed = true;
                            dirty = true;
                        } else if next_w >= 116.0 && win_state.sidebar_collapsed {
                            win_state.sidebar_collapsed = false;
                            dirty = true;
                        }
                    }

                    // ── Authentic macOS Traffic Light Buttons (12 px spheres, adapts cleanly when collapsed to 68 px) ──
                    let dot_start_x = 16.0 + 4.0 * collapse_t;
                    let dot_step_x = 18.0 + 2.0 * collapse_t;
                    let dot_radius = 5.5 + 0.5 * collapse_t;
                    let cluster_rect = Rect::from_min_size(
                        pos2(sb_rect.left() + 6.0, sb_rect.top() + 8.0),
                        vec2(sb_w.min(78.0) - 8.0, 28.0),
                    );
                    let pointer_pos = ctx.pointer_hover_pos();
                    let cluster_hovered = pointer_pos.is_some_and(|pp| cluster_rect.contains(pp));
                    let controls = [
                        (
                            "close",
                            Color32::from_rgb(0xFF, 0x5F, 0x57),
                            Color32::from_rgb(0xE0, 0x44, 0x3E),
                            Color32::from_rgb(0x6D, 0x05, 0x03),
                            "Close window",
                        ),
                        (
                            "min",
                            Color32::from_rgb(0xFE, 0xBC, 0x2E),
                            Color32::from_rgb(0xDE, 0xA1, 0x23),
                            Color32::from_rgb(0x74, 0x4A, 0x00),
                            "Minimize window",
                        ),
                        (
                            "zoom",
                            Color32::from_rgb(0x28, 0xC8, 0x40),
                            Color32::from_rgb(0x1A, 0xAB, 0x29),
                            Color32::from_rgb(0x00, 0x54, 0x0A),
                            "Zoom window",
                        ),
                    ];
                    let cy_dots = sb_rect.top() + 21.0;
                    for (ci, (kind, fill_col, rim_col, glyph_col, tip)) in controls.iter().enumerate() {
                        let cx_dot = sb_rect.left() + dot_start_x + ci as f32 * dot_step_x;
                        let hit = Rect::from_center_size(pos2(cx_dot, cy_dots), vec2(dot_step_x - 1.0, 34.0));
                        let resp = ui.interact(hit, area_id.with(("ctl", *kind)), Sense::click())
                            .on_hover_text(*tip);
                        let c_pt = pos2(cx_dot, cy_dots);
                        let lit = is_active || cluster_hovered;
                        if lit {
                            // Saturated core + subtle inner dark border + crisp glossy top-left specular sheen
                            ui.painter().circle_filled(c_pt, dot_radius, *fill_col);
                            ui.painter().circle_stroke(c_pt, dot_radius - 0.3, Stroke::new(0.7, *rim_col));
                            ui.painter().circle_filled(
                                pos2(cx_dot - 1.2, cy_dots - 1.6),
                                dot_radius * 0.38,
                                Color32::from_white_alpha(72),
                            );
                        } else {
                            let off_col = if colors.is_dark {
                                Color32::from_rgb(0x56, 0x56, 0x5A)
                            } else {
                                Color32::from_rgb(0xC9, 0xC7, 0xC4)
                            };
                            ui.painter().circle_filled(c_pt, dot_radius, off_col);
                            ui.painter().circle_stroke(c_pt, dot_radius - 0.3, Stroke::new(0.6, Color32::from_black_alpha(48)));
                        }
                        if cluster_hovered {
                            let gs = Stroke::new(1.2, *glyph_col);
                            match *kind {
                                "close" => {
                                    ui.painter().line_segment([pos2(cx_dot - 2.4, cy_dots - 2.4), pos2(cx_dot + 2.4, cy_dots + 2.4)], gs);
                                    ui.painter().line_segment([pos2(cx_dot - 2.4, cy_dots + 2.4), pos2(cx_dot + 2.4, cy_dots - 2.4)], gs);
                                }
                                "min" => {
                                    ui.painter().line_segment([pos2(cx_dot - 3.0, cy_dots), pos2(cx_dot + 3.0, cy_dots)], gs);
                                }
                                _ => {
                                    ui.painter().line_segment([pos2(cx_dot - 2.4, cy_dots + 2.4), pos2(cx_dot + 2.4, cy_dots - 2.4)], gs);
                                    ui.painter().line_segment([pos2(cx_dot + 0.4, cy_dots - 2.4), pos2(cx_dot + 2.4, cy_dots - 2.4)], gs);
                                    ui.painter().line_segment([pos2(cx_dot + 2.4, cy_dots - 2.4), pos2(cx_dot + 2.4, cy_dots - 0.4)], gs);
                                    ui.painter().line_segment([pos2(cx_dot - 2.4, cy_dots + 2.4), pos2(cx_dot - 0.4, cy_dots + 2.4)], gs);
                                    ui.painter().line_segment([pos2(cx_dot - 2.4, cy_dots + 2.4), pos2(cx_dot - 2.4, cy_dots + 0.4)], gs);
                                }
                            }
                        }
                        if resp.clicked() {
                            clicked_inside = true;
                            match *kind {
                                "close" => requested_close = true,
                                "min" => requested_min = true,
                                "zoom" => requested_zoom = true,
                                _ => {}
                            }
                        }
                    }

                    // Sidebar app identity + items (>= 44 px row height; icons-only when collapsed!)
                    let sb_pad_x = 8.0 + 2.0 * collapse_t;
                    let sb_body = Rect::from_min_max(
                        pos2(sb_rect.left() + sb_pad_x, sb_rect.top() + TOOLBAR_H + 6.0),
                        pos2(sb_rect.right() - sb_pad_x, sb_rect.bottom() - 12.0),
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(sb_body), |ui| {
                        ui.set_clip_rect(sb_rect.intersect(ui.clip_rect()));
                        if show_icons_only {
                            let (hr, hresp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
                            if let Some(tex) = icons.get(app.icon()) {
                                let ir = Rect::from_center_size(hr.center(), vec2(28.0, 28.0));
                                ui.painter().image(
                                    tex.id(),
                                    ir,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                            if hresp.hovered() {
                                sb_hover_tip = Some((pos2(sb_rect.right() + 10.0, hr.center().y), app.title()));
                            }
                            ui.add_space(6.0);
                            let (sr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                            ui.painter().line_segment(
                                [pos2(sr.left() + 8.0, sr.center().y), pos2(sr.right() - 8.0, sr.center().y)],
                                Stroke::new(1.0, colors.border_subtle),
                            );
                            ui.add_space(8.0);
                        } else {
                            ui.horizontal(|ui| {
                                if let Some(tex) = icons.get(app.icon()) {
                                    ui.image((tex.id(), vec2(26.0, 26.0)));
                                }
                                let t_col = (if is_active { colors.ink } else { colors.muted }).gamma_multiply(label_alpha);
                                ui.label(RichText::new(app.title()).font(bold_font(14.5)).color(t_col));
                            });
                            ui.add_space(10.0);
                        }

                        ScrollArea::vertical()
                            .id_salt(("shell_sb_scroll", id.as_str()))
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let items = app.sidebar_items();
                                if !app.is_sidebar_allowed(win_state.active_sidebar, state) {
                                    if let Some(first_ok) = (0..items.len()).find(|&idx| app.is_sidebar_allowed(idx, state)) {
                                        win_state.active_sidebar = first_ok;
                                        dirty = true;
                                    }
                                }
                                for (si, item) in items.iter().enumerate() {
                                    if !app.is_sidebar_allowed(si, state) {
                                        continue;
                                    }
                                    let selected = win_state.active_sidebar == si;
                                    let (rr, rresp) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), HIT_MIN),
                                        Sense::click(),
                                    );
                                    let bg = if selected {
                                        colors.sidebar_selected
                                    } else if rresp.hovered() {
                                        colors.sidebar_hover
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    if bg != Color32::TRANSPARENT {
                                        ui.painter().rect_filled(rr, CornerRadius::same(12), bg);
                                    }
                                    // Coloured squircle badge with unique crisp white vector glyph!
                                    let badge_sz = 28.0 - 4.0 * collapse_t;
                                    let badge_cx = if show_icons_only {
                                        rr.center().x
                                    } else {
                                        let collapsed_cx = rr.center().x;
                                        let expanded_cx = rr.left() + 20.0;
                                        collapsed_cx + (expanded_cx - collapsed_cx) * collapse_t
                                    };
                                    let badge = Rect::from_center_size(
                                        pos2(badge_cx, rr.center().y),
                                        vec2(badge_sz, badge_sz),
                                    );
                                    ui.painter().rect_filled(badge, CornerRadius::same(8), item.badge_color);
                                    if selected {
                                        ui.painter().rect_stroke(
                                            badge,
                                            CornerRadius::same(8),
                                            Stroke::new(1.0, Color32::from_white_alpha(95)),
                                            StrokeKind::Inside,
                                        );
                                    }
                                    paint_sidebar_glyph(ui.painter(), badge.center(), badge_sz * 0.56, item.label, Color32::WHITE);

                                    if !show_icons_only {
                                        let l_col = if selected && is_active {
                                            colors.ink
                                        } else if selected {
                                            colors.muted
                                        } else {
                                            colors.ink.gamma_multiply(0.88)
                                        }
                                        .gamma_multiply(label_alpha);
                                        ui.painter().text(
                                            pos2(rr.left() + 40.0, rr.center().y),
                                            Align2::LEFT_CENTER,
                                            item.label,
                                            if selected { bold_font(13.5) } else { egui::FontId::proportional(13.5) },
                                            l_col,
                                        );
                                    } else if rresp.hovered() {
                                        sb_hover_tip = Some((pos2(sb_rect.right() + 10.0, rr.center().y), item.label));
                                    }
                                    if rresp.clicked() {
                                        win_state.active_sidebar = si;
                                        clicked_inside = true;
                                        dirty = true;
                                    }
                                    ui.add_space(4.0);
                                }
                            });
                    });

                    // ── Flat Top Toolbar (52 px, sidebar toggle [◧] + title + search + drag handle) ──
                    let tb_rect = Rect::from_min_max(
                        pos2(sb_rect.right() + 1.0, raw_rect.top()),
                        pos2(raw_rect.right(), raw_rect.top() + TOOLBAR_H),
                    );
                    ui.painter().rect_filled(
                        tb_rect,
                        CornerRadius {
                            nw: 0,
                            sw: 0,
                            ne: CORNER_RADIUS,
                            se: 0,
                        },
                        if is_active { colors.toolbar_bg } else { colors.toolbar_bg_inactive },
                    );
                    ui.painter().line_segment(
                        [pos2(tb_rect.left(), tb_rect.bottom()), pos2(tb_rect.right(), tb_rect.bottom())],
                        Stroke::new(1.0, colors.border),
                    );

                    // Sidebar Expand / Shrink toggle button (macOS Finder / Settings style [◧])
                    let tog_rect = Rect::from_center_size(
                        pos2(tb_rect.left() + 26.0, tb_rect.center().y),
                        vec2(34.0, 32.0),
                    );
                    let tog_tip = if win_state.sidebar_collapsed {
                        "Expand sidebar"
                    } else {
                        "Collapse sidebar to icons"
                    };
                    let tog_resp = ui
                        .interact(tog_rect, area_id.with("sb_toggle"), Sense::click())
                        .on_hover_text(tog_tip);
                    if tog_resp.hovered() {
                        ui.painter().rect_filled(
                            tog_rect,
                            CornerRadius::same(8),
                            colors.sidebar_hover,
                        );
                    }
                    let icon_col = if is_active { colors.ink } else { colors.muted };
                    let sb_ico = Rect::from_center_size(tog_rect.center(), vec2(17.0, 13.0));
                    ui.painter().rect_stroke(sb_ico, CornerRadius::same(3), Stroke::new(1.3, icon_col), StrokeKind::Inside);
                    let pane_w = if win_state.sidebar_collapsed { 4.2 } else { 6.2 };
                    let pane_rect = Rect::from_min_size(
                        pos2(sb_ico.left() + 1.5, sb_ico.top() + 1.5),
                        vec2(pane_w, sb_ico.height() - 3.0),
                    );
                    ui.painter().rect_filled(
                        pane_rect,
                        CornerRadius::same(1),
                        if win_state.sidebar_collapsed { icon_col.gamma_multiply(0.55) } else { icon_col },
                    );
                    if tog_resp.clicked() {
                        win_state.sidebar_collapsed = !win_state.sidebar_collapsed;
                        clicked_inside = true;
                        dirty = true;
                    }

                    // Drag handle covering toolbar area except toggle button and search box
                    let search_w = (tb_rect.width() * 0.34).clamp(150.0, 260.0);
                    let drag_rect = Rect::from_min_max(
                        pos2(tog_rect.right() + 6.0, tb_rect.top()),
                        pos2(tb_rect.right() - search_w - 22.0, tb_rect.bottom()),
                    );
                    let drag_resp = ui.interact(drag_rect, area_id.with("drag"), Sense::click_and_drag());
                    if drag_resp.clicked() || drag_resp.drag_started() {
                        clicked_inside = true;
                    }
                    if drag_resp.double_clicked() {
                        requested_zoom = true;
                    }
                    if drag_resp.dragged() && !win_state.zoomed {
                        next_rect = next_rect.translate(drag_resp.drag_delta());
                        dragged_or_resized = true;
                    }

                    ui.painter().text(
                        pos2(tog_rect.right() + 12.0, tb_rect.center().y),
                        Align2::LEFT_CENTER,
                        if app.is_planned() {
                            format!("{} (Planned)", app.title())
                        } else {
                            app.title().to_owned()
                        },
                        bold_font(15.5),
                        if is_active { colors.ink } else { colors.muted },
                    );

                    let search_rect = Rect::from_center_size(
                        pos2(tb_rect.right() - search_w * 0.5 - 14.0, tb_rect.center().y),
                        vec2(search_w, 34.0),
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(search_rect), |ui| {
                        Frame::new()
                            .fill(colors.content_elev)
                            .stroke(Stroke::new(1.0, colors.border))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                let te = ui.add_sized(
                                    vec2(ui.available_width(), 20.0),
                                    TextEdit::singleline(&mut win_state.search)
                                        .hint_text("Search…")
                                        .frame(Frame::NONE)
                                        .font(egui::FontId::proportional(13.0)),
                                );
                                if te.gained_focus() {
                                    clicked_inside = true;
                                }
                                if te.changed() {
                                    dirty = true;
                                }
                            });
                    });

                    // ── Solid Content Area ──
                    let content_rect = Rect::from_min_max(
                        pos2(sb_rect.right() + 1.0, tb_rect.bottom() + 1.0),
                        pos2(raw_rect.right(), raw_rect.bottom()),
                    );
                    ui.painter().rect_filled(
                        content_rect,
                        CornerRadius {
                            nw: 0,
                            sw: 0,
                            ne: 0,
                            se: CORNER_RADIUS,
                        },
                        colors.content_bg,
                    );

                    let inner_rect = content_rect.shrink2(vec2(18.0, 18.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect), |ui| {
                        ui.set_clip_rect(content_rect.intersect(ui.clip_rect()));
                        let mut render_body = |ui: &mut egui::Ui| {
                            let mut app_ctx = ShellAppCtx {
                                state,
                                active_sidebar: win_state.active_sidebar,
                                search_query: &win_state.search,
                                colors,
                                wallpaper: wp_info,
                                dock: dock_info,
                                actions,
                            };
                            app.ui(ui, &mut app_ctx);
                        };
                        if app.handles_own_scroll(win_state.active_sidebar) {
                            ui.set_min_size(inner_rect.size());
                            render_body(ui);
                        } else {
                            ScrollArea::vertical()
                                .id_salt(("shell_win_scroll", id.as_str()))
                                .auto_shrink([false, false])
                                .show(ui, render_body);
                        }
                    });

                    // ── Bottom-right resize grip (44 x 44 px hit zone) ──
                    if !win_state.zoomed {
                        let grip_rect = Rect::from_min_max(
                            pos2(raw_rect.right() - HIT_MIN, raw_rect.bottom() - HIT_MIN),
                            Pos2::new(raw_rect.right(), raw_rect.bottom()),
                        );
                        let gresp = ui.interact(grip_rect, area_id.with("resize"), Sense::drag())
                            .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
                        if gresp.dragged() {
                            clicked_inside = true;
                            let d = gresp.drag_delta();
                            next_rect.max = pos2(next_rect.max.x + d.x, next_rect.max.y + d.y);
                            dragged_or_resized = true;
                        }
                        // Subtle visual diagonal grip ticks
                        let c_col = colors.muted.gamma_multiply(0.55);
                        let br = raw_rect.right_bottom();
                        for o in [10.0, 16.0] {
                            ui.painter().line_segment(
                                [pos2(br.x - o, br.y - 4.0), pos2(br.x - 4.0, br.y - o)],
                                Stroke::new(1.5, c_col),
                            );
                        }
                    }

                    // Single clean continuous macOS hairline border drawn on top so corners never clip or double-step.
                    ui.painter().rect_stroke(
                        raw_rect,
                        CornerRadius::same(CORNER_RADIUS),
                        frame_stroke,
                        StrokeKind::Outside,
                    );
                    ui.painter().rect_stroke(
                        raw_rect.shrink(0.5),
                        CornerRadius::same(CORNER_RADIUS),
                        Stroke::new(0.8, Color32::from_white_alpha(if colors.is_dark { 36 } else { 110 })),
                        StrokeKind::Inside,
                    );
                });
            });

        // Update persisted state cleanly after Area borrow ends.
        if dragged_or_resized {
            let clamped = clamp_window_rect(next_rect, screen, dock_insets);
            win_state.pos = [clamped.min.x, clamped.min.y];
            win_state.size = [clamped.width(), clamped.height()];
            dirty = true;
        }
        if requested_close {
            win_state.open = false;
            win_state.minimized = false;
            dirty = true;
        } else if requested_min {
            win_state.minimized = true;
            dirty = true;
        } else if requested_zoom {
            win_state.zoomed = !win_state.zoomed;
            dirty = true;
        } else if clicked_inside && !is_active {
            bring_to_front = Some(id.clone());
        }
    }

    if let Some((tip_pos, tip_text)) = sb_hover_tip {
        let fg = if colors.is_dark { Color32::WHITE } else { colors.ink };
        let bg = if colors.is_dark {
            Color32::from_rgba_unmultiplied(28, 28, 32, 236)
        } else {
            Color32::from_rgba_unmultiplied(248, 246, 242, 242)
        };
        let g = ctx.fonts_mut(|f| f.layout_no_wrap(tip_text.to_owned(), bold_font(12.2), fg));
        let tw = g.size().x + 20.0;
        let th = 28.0;
        let tr = Rect::from_min_size(pos2(tip_pos.x, tip_pos.y - th * 0.5), vec2(tw, th));
        Area::new(area_id_tip(active_id.as_deref()))
            .fixed_pos(tr.min)
            .order(Order::Tooltip)
            .interactable(false)
            .show(ctx, |ui| {
                ui.painter().rect(
                    tr,
                    CornerRadius::same(10),
                    bg,
                    Stroke::new(1.0, Color32::from_white_alpha(if colors.is_dark { 58 } else { 90 })),
                    StrokeKind::Inside,
                );
                ui.painter().galley(
                    pos2(tr.center().x - g.size().x * 0.5, tr.center().y - g.size().y * 0.5),
                    g,
                    fg,
                );
            });
    }

    if let Some(id) = bring_to_front {
        prefs.bring_to_front(&id);
        dirty = true;
    }
    if dirty {
        prefs.dirty = true;
    }
}

fn area_id_tip(active: Option<&str>) -> Id {
    Id::unique(("sb_collapsed_tip", active.unwrap_or("none")))
}

/// Crisp vector white symbols for every sidebar badge (unmistakable in icons-only mode!).
fn paint_sidebar_glyph(painter: &egui::Painter, c: Pos2, sz: f32, label: &str, col: Color32) {
    let r = sz * 0.5;
    let st = Stroke::new(1.5, col);
    let low = label.to_ascii_lowercase();
    if low.contains("register") || low.contains("pos") {
        let box_r = Rect::from_center_size(pos2(c.x, c.y + 1.0), vec2(sz * 0.85, sz * 0.62));
        painter.rect_stroke(box_r, CornerRadius::same(2), st, StrokeKind::Inside);
        painter.line_segment([pos2(c.x - r * 0.55, c.y - r * 0.25), pos2(c.x + r * 0.55, c.y - r * 0.25)], st);
        painter.rect_filled(Rect::from_center_size(pos2(c.x, c.y - r * 0.62), vec2(r * 0.72, 2.5)), CornerRadius::same(1), col);
    } else if low.contains("online") {
        painter.circle_stroke(c, r * 0.80, st);
        painter.line_segment([pos2(c.x - r * 0.80, c.y), pos2(c.x + r * 0.80, c.y)], Stroke::new(1.1, col));
        painter.line_segment([pos2(c.x, c.y - r * 0.80), pos2(c.x, c.y + r * 0.80)], Stroke::new(1.1, col));
    } else if low.contains("bill") || low.contains("order") {
        let doc = Rect::from_center_size(c, vec2(sz * 0.66, sz * 0.86));
        painter.rect_stroke(doc, CornerRadius::same(2), st, StrokeKind::Inside);
        for dy in [-r * 0.36, 0.0, r * 0.36] {
            painter.line_segment([pos2(doc.left() + 2.5, c.y + dy), pos2(doc.right() - 2.5, c.y + dy)], Stroke::new(1.2, col));
        }
    } else if low.contains("cash") || low.contains("finance") || low.contains("tax") || low.contains("gst") {
        let card = Rect::from_center_size(c, vec2(sz * 0.90, sz * 0.60));
        painter.rect_stroke(card, CornerRadius::same(2), st, StrokeKind::Inside);
        painter.circle_filled(c, r * 0.22, col);
    } else if low.contains("kds") || low.contains("kitchen") {
        let pot = Rect::from_center_size(pos2(c.x, c.y + 1.2), vec2(sz * 0.82, sz * 0.56));
        painter.rect_stroke(pot, CornerRadius::same(2), st, StrokeKind::Inside);
        painter.line_segment([pos2(pot.left() - 1.5, pot.top()), pos2(pot.right() + 1.5, pot.top())], st);
        painter.line_segment([pos2(c.x - 2.2, pot.top() - 2.4), pos2(c.x + 2.2, pot.top() - 2.4)], st);
    } else if low.contains("catalog") || low.contains("qr") || low.contains("menu") {
        let s = r * 0.42;
        for (dx, dy) in [(-s, -s), (s, -s), (-s, s), (s, s)] {
            painter.rect_stroke(Rect::from_center_size(pos2(c.x + dx, c.y + dy), vec2(r * 0.62, r * 0.62)), CornerRadius::same(1), st, StrokeKind::Inside);
        }
    } else if low.contains("table") || low.contains("room") {
        painter.line_segment([pos2(c.x - r * 0.8, c.y - 1.0), pos2(c.x + r * 0.8, c.y - 1.0)], st);
        painter.line_segment([pos2(c.x - r * 0.45, c.y - 1.0), pos2(c.x - r * 0.45, c.y + r * 0.7)], st);
        painter.line_segment([pos2(c.x + r * 0.45, c.y - 1.0), pos2(c.x + r * 0.45, c.y + r * 0.7)], st);
    } else if low.contains("inventory") || low.contains("backup") || low.contains("stack") || low.contains("service") {
        for dy in [-r * 0.52, 0.0, r * 0.52] {
            let b = Rect::from_center_size(pos2(c.x, c.y + dy), vec2(sz * 0.82, sz * 0.24));
            painter.rect_stroke(b, CornerRadius::same(1), Stroke::new(1.2, col), StrokeKind::Inside);
        }
    } else if low.contains("report") {
        for (i, h) in [0.42f32, 0.82, 0.62].iter().enumerate() {
            let x = c.x - r * 0.55 + i as f32 * r * 0.55;
            painter.line_segment([pos2(x, c.y + r * 0.62), pos2(x, c.y + r * 0.62 - sz * 0.66 * h)], Stroke::new(2.2, col));
        }
    } else if low.contains("whatsapp") || low.contains("email") || low.contains("sms") || low.contains("notification") {
        let bub = Rect::from_center_size(pos2(c.x, c.y - 0.8), vec2(sz * 0.84, sz * 0.64));
        painter.rect_stroke(bub, CornerRadius::same(3), st, StrokeKind::Inside);
        painter.line_segment([pos2(bub.left() + 3.0, bub.bottom()), pos2(bub.left() + 1.0, bub.bottom() + 2.8)], st);
    } else if low.contains("staff") || low.contains("hr") || low.contains("role") || low.contains("security") {
        painter.circle_filled(pos2(c.x, c.y - r * 0.34), r * 0.32, col);
        painter.line_segment([pos2(c.x - r * 0.56, c.y + r * 0.58), pos2(c.x + r * 0.56, c.y + r * 0.58)], Stroke::new(2.4, col));
        painter.line_segment([pos2(c.x - r * 0.44, c.y + r * 0.32), pos2(c.x + r * 0.44, c.y + r * 0.32)], Stroke::new(2.4, col));
    } else if low.contains("lock") || low.contains("kiosk") {
        let body = Rect::from_center_size(pos2(c.x, c.y + r * 0.22), vec2(sz * 0.70, sz * 0.52));
        painter.rect_stroke(body, CornerRadius::same(2), st, StrokeKind::Inside);
        painter.circle_stroke(pos2(c.x, body.top() - 1.5), r * 0.30, Stroke::new(1.3, col));
    } else if low.contains("dock") {
        let bar = Rect::from_center_size(pos2(c.x, c.y + r * 0.42), vec2(sz * 0.90, sz * 0.32));
        painter.rect_stroke(bar, CornerRadius::same(3), st, StrokeKind::Inside);
        for dx in [-r * 0.36, 0.0, r * 0.36] {
            painter.circle_filled(pos2(c.x + dx, bar.center().y), 1.4, col);
        }
    } else if low.contains("wallpaper") || low.contains("appearance") {
        let frame = Rect::from_center_size(c, vec2(sz * 0.86, sz * 0.72));
        painter.rect_stroke(frame, CornerRadius::same(2), st, StrokeKind::Inside);
        painter.line_segment([pos2(frame.left() + 2.0, frame.bottom() - 2.5), pos2(c.x - 1.0, c.y + 0.2)], st);
        painter.line_segment([pos2(c.x - 1.0, c.y + 0.2), pos2(frame.right() - 2.0, frame.bottom() - 2.5)], st);
    } else if low.contains("print") {
        let body = Rect::from_center_size(pos2(c.x, c.y + 0.8), vec2(sz * 0.82, sz * 0.48));
        painter.rect_stroke(body, CornerRadius::same(2), st, StrokeKind::Inside);
        painter.rect_stroke(Rect::from_center_size(pos2(c.x, c.y - r * 0.48), vec2(sz * 0.50, sz * 0.30)), CornerRadius::same(1), Stroke::new(1.2, col), StrokeKind::Inside);
    } else if low.contains("ai") || low.contains("llm") || low.contains("voice") {
        painter.line_segment([pos2(c.x, c.y - r * 0.72), pos2(c.x, c.y + r * 0.72)], st);
        painter.line_segment([pos2(c.x - r * 0.72, c.y), pos2(c.x + r * 0.72, c.y)], st);
        painter.circle_filled(c, 2.2, col);
    } else if low.contains("lang") || low.contains("founder") || low.contains("franchise") || low.contains("overview") {
        painter.circle_stroke(c, r * 0.68, st);
        painter.line_segment([pos2(c.x - r * 0.66, c.y), pos2(c.x + r * 0.66, c.y)], Stroke::new(1.1, col));
        painter.line_segment([pos2(c.x, c.y - r * 0.66), pos2(c.x, c.y + r * 0.66)], Stroke::new(1.1, col));
    } else if low.contains("ops") || low.contains("approval") || low.contains("module") || low.contains("about") {
        painter.line_segment([pos2(c.x - r * 0.55, c.y + 0.5), pos2(c.x - r * 0.12, c.y + r * 0.46)], st);
        painter.line_segment([pos2(c.x - r * 0.12, c.y + r * 0.46), pos2(c.x + r * 0.60, c.y - r * 0.46)], st);
    } else if low.contains("general") || low.contains("setup") {
        painter.circle_stroke(c, r * 0.42, st);
        for k in 0..4 {
            let a = k as f32 * std::f32::consts::FRAC_PI_2;
            painter.line_segment(
                [pos2(c.x + a.cos() * r * 0.45, c.y + a.sin() * r * 0.45), pos2(c.x + a.cos() * r * 0.78, c.y + a.sin() * r * 0.78)],
                Stroke::new(1.5, col),
            );
        }
    } else {
        painter.circle_filled(c, 3.2, col);
    }
}
