//! Full-featured macOS 26/27-style Liquid Glass Dock for the BHOJANTRA desktop shell.
//! Strictly desktop-only (`#[cfg(not(target_os = "android"))]`).
//!
//! Real features (zero fake data, zero dead buttons, zero Apple marks):
//! - Size slider (`36..=68 px`), Magnification toggle + strength slider (`1.10..=1.80x`)
//! - Position on screen (`Bottom`, `Left`, `Right`) with symmetric magnification & bounce
//! - Smooth Auto-Hide with edge reveal strip (reclaims window workspace automatically)
//! - Drag-to-reorder pinned apps (10 px hysteresis, 1:1 tracking, persisted order)
//! - Physical opening/restore bounce animation (finite 2-hop damped curve, respects Reduced Motion)
//! - Live notification badges strictly from real `AppState` / `openwa_bridge` counts
//! - Three Dock sections: Pinned Apps | Open/Recent Unpinned | Minimized Window Tiles + All Tools
//! - Full right-click Liquid Glass Context Menu (Open/Focus, Minimize, Zoom, Close, Keep/Remove,
//!   Options toggles, Dock Settings…, Quit) + Dock background options menu
//! - Instant hover tooltip pill calibrated for BOTH Dark & Light Mode contrast
//! - Zero idle CPU once magnification, bounce, and auto-hide transitions settle

#![cfg(not(target_os = "android"))]

use crate::shell::apps::{AppRegistry, DesktopApp};
use crate::shell::drawer::AppDrawerState;
use crate::shell::glass::{paint_liquid_glass, GlassBackdrop};
use crate::shell::icons::IconCache;
use crate::shell::{DesktopShellPrefs, ShellActions, ShellColors, MENU_BAR_H};
use crate::theme::bold_font;
use bhojantra_core::{AppState, Role};
use bhojantra_messaging::supervisor::SupervisorPhase;
use bhojantra_print::PrintJobStatus;
use egui::{
    pos2, vec2, Align2, Area, Color32, Context, CornerRadius, Id, Order, Pos2, Rect,
    RichText, Sense, Shadow, Stroke, StrokeKind,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

pub const DEFAULT_ICON_SIZE: f32 = 28.0;
pub const MIN_ICON_SIZE: f32 = 24.0;
pub const MAX_ICON_SIZE: f32 = 64.0;
pub const DEFAULT_MAG_SCALE: f32 = 1.75;
pub const MIN_MAG_SCALE: f32 = 1.10;
pub const MAX_MAG_SCALE: f32 = 1.80;
const BOUNCE_DURATION_SECS: f32 = 0.78;
const DRAG_HYSTERESIS_PX: f32 = 10.0;
const MAX_RECENTS: usize = 3;
const FLOAT_GAP: f32 = 6.0;
const AUTO_HIDE_STRIP_PX: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DockPosition {
    #[default]
    Bottom,
    Left,
    Right,
}

impl DockPosition {
    pub fn is_horizontal(self) -> bool {
        matches!(self, DockPosition::Bottom)
    }

    pub fn label(self) -> &'static str {
        match self {
            DockPosition::Bottom => "Bottom",
            DockPosition::Left => "Left",
            DockPosition::Right => "Right",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DockInsets {
    pub left: f32,
    pub right: f32,
    pub bottom: f32,
}

/// Safe desktop workspace insets reserved for the visible Dock (reclaimed when auto-hidden).
pub fn insets(prefs: &DesktopShellPrefs) -> DockInsets {
    if prefs.dock_auto_hide {
        return DockInsets {
            left: 8.0,
            right: 8.0,
            bottom: 10.0,
        };
    }
    let thickness = dock_thickness(prefs.dock_icon_size);
    let reserve = (thickness + FLOAT_GAP + 4.0).max(52.0);
    match prefs.dock_position {
        DockPosition::Bottom => DockInsets {
            left: 0.0,
            right: 0.0,
            bottom: reserve,
        },
        DockPosition::Left => DockInsets {
            left: reserve,
            right: 0.0,
            bottom: 12.0,
        },
        DockPosition::Right => DockInsets {
            left: 0.0,
            right: reserve,
            bottom: 12.0,
        },
    }
}

fn dock_thickness(icon_size: f32) -> f32 {
    (icon_size.clamp(MIN_ICON_SIZE, MAX_ICON_SIZE) + 18.0).clamp(42.0, 82.0)
}

#[derive(Debug, Clone)]
pub struct ShellDockInfo {
    pub icon_size: f32,
    pub magnification: bool,
    pub mag_scale: f32,
    pub auto_hide: bool,
    pub position: DockPosition,
    pub show_recents: bool,
    pub animate_opening: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DockMenuTarget {
    App(String),
    Minimized(String),
    Background,
}

#[derive(Debug, Clone)]
struct DockContextMenu {
    target: DockMenuTarget,
    anchor: Pos2,
}

#[derive(Debug, Clone)]
struct DockDragState {
    app_id: String,
    grab_pos: Pos2,
    cur_pos: Pos2,
    active: bool,
    target_idx: usize,
}

pub struct DockRuntime {
    scales: BTreeMap<String, f32>,
    bounces: BTreeMap<String, Instant>,
    auto_hide_t: f32,
    context_menu: Option<DockContextMenu>,
    drag: Option<DockDragState>,
    resize_drag: Option<(Pos2, f32)>,
    env_seeded: bool,
}

impl Default for DockRuntime {
    fn default() -> Self {
        Self {
            scales: BTreeMap::new(),
            bounces: BTreeMap::new(),
            auto_hide_t: 0.0,
            context_menu: None,
            drag: None,
            resize_drag: None,
            env_seeded: false,
        }
    }
}

impl DockRuntime {
    pub fn trigger_bounce(&mut self, id: &str, animate: bool, reduced_motion: bool) {
        if animate && !reduced_motion {
            self.bounces.insert(id.to_owned(), Instant::now());
        }
    }

    pub fn close_context_menu(&mut self) {
        self.context_menu = None;
    }

    pub fn has_context_menu(&self) -> bool {
        self.context_menu.is_some()
    }
}

enum BadgeKind {
    Count(usize),
    Warning,
}

/// Computes strictly real, live badge indicators from `AppState`, `notifications`, and `openwa_bridge`.
fn live_badge_for(app_id: &str, state: &AppState) -> Option<BadgeKind> {
    match app_id {
        "pos" => {
            let n: usize = state.cart.iter().map(|l| l.qty.max(0) as usize).sum();
            (n > 0).then_some(BadgeKind::Count(n))
        }
        "kitchen" => {
            let n = state.active_kds_count();
            (n > 0).then_some(BadgeKind::Count(n))
        }
        "bills" => {
            let pending_print = state
                .print_queue
                .jobs
                .iter()
                .filter(|j| matches!(j.status, PrintJobStatus::Queued | PrintJobStatus::Failed))
                .count();
            let unread_orders = crate::shell::notifications::unread_count();
            let total = pending_print + unread_orders;
            (total > 0).then_some(BadgeKind::Count(total))
        }
        "whatsapp" => match crate::openwa_bridge::snapshot().phase {
            SupervisorPhase::Crashed { .. }
            | SupervisorPhase::Error { .. }
            | SupervisorPhase::PortInUse { .. } => Some(BadgeKind::Warning),
            _ => None,
        },
        "hr" => {
            let n = state
                .leaves
                .iter()
                .filter(|l| l.status == bhojantra_core::ApprovalStatus::Pending)
                .count();
            (n > 0).then_some(BadgeKind::Count(n))
        }
        "workspace" => {
            let n = state.pending_approvals_count();
            (n > 0).then_some(BadgeKind::Count(n))
        }
        _ => None,
    }
}

/// Ensures `prefs.dock_pinned` contains an explicit ordered list before mutating pins.
pub fn materialize_pins(prefs: &mut DesktopShellPrefs, registry: &AppRegistry) {
    if prefs.dock_pinned.is_empty() {
        prefs.dock_pinned = registry
            .all()
            .iter()
            .filter(|a| a.show_in_dock())
            .map(|a| a.id().to_owned())
            .collect();
    }
}

fn resolved_pinned_apps<'a>(
    registry: &'a AppRegistry,
    prefs: &DesktopShellPrefs,
    role: Role,
) -> Vec<&'a dyn DesktopApp> {
    if prefs.dock_pinned.is_empty() {
        return registry.dock_visible_for(role);
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in &prefs.dock_pinned {
        if let Some(app) = registry.get(id) {
            if app.allowed_roles().contains(&role) && seen.insert(id.as_str()) {
                out.push(app);
            }
        }
    }
    out
}

fn resolved_recent_apps<'a>(
    registry: &'a AppRegistry,
    prefs: &DesktopShellPrefs,
    role: Role,
    pinned_ids: &HashSet<&str>,
) -> Vec<&'a dyn DesktopApp> {
    if !prefs.dock_show_recents {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    // 1. Any currently open (non-minimized) unpinned app always appears in Recents.
    for id in &prefs.z_order {
        if pinned_ids.contains(id.as_str()) || !seen.insert(id.clone()) {
            continue;
        }
        if prefs.windows.get(id).is_some_and(|w| w.open && !w.minimized) {
            if let Some(app) = registry.get(id) {
                if app.allowed_roles().contains(&role) {
                    out.push(app);
                }
            }
        }
    }
    // 2. Up to MAX_RECENTS recently closed unpinned apps.
    let mut closed_added = 0usize;
    for id in prefs.dock_recent_unpinned.iter().rev() {
        if closed_added >= MAX_RECENTS {
            break;
        }
        if pinned_ids.contains(id.as_str()) || !seen.insert(id.clone()) {
            continue;
        }
        if let Some(app) = registry.get(id) {
            if app.allowed_roles().contains(&role) {
                out.push(app);
                closed_added += 1;
            }
        }
    }
    out
}

fn resolved_minimized_apps<'a>(
    registry: &'a AppRegistry,
    prefs: &DesktopShellPrefs,
    role: Role,
) -> Vec<&'a dyn DesktopApp> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in &prefs.z_order {
        if prefs.windows.get(id).is_some_and(|w| w.open && w.minimized) && seen.insert(id.as_str()) {
            if let Some(app) = registry.get(id) {
                if app.allowed_roles().contains(&role) {
                    out.push(app);
                }
            }
        }
    }
    out
}

/// Finite 2-hop damped physical bounce offset (inward away from screen edge) and subtle squash.
fn bounce_offset(start: Instant, now: Instant, icon_size: f32) -> Option<(f32, f32)> {
    let t = now.duration_since(start).as_secs_f32();
    if t >= BOUNCE_DURATION_SECS {
        return None;
    }
    let lift = if t < 0.40 {
        let u = t / 0.40;
        (std::f32::consts::PI * u).sin() * icon_size * 0.44
    } else if t < 0.68 {
        let u = (t - 0.40) / 0.28;
        (std::f32::consts::PI * u).sin() * icon_size * 0.21
    } else {
        let u = (t - 0.68) / 0.10;
        (std::f32::consts::PI * u).sin() * icon_size * 0.06
    };
    let stretch = if t < 0.08 {
        0.95 + (t / 0.08) * 0.09
    } else if (0.38..0.44).contains(&t) {
        0.96
    } else {
        1.0
    };
    Some((lift, stretch))
}

#[derive(Clone)]
enum DockItemEntry<'a> {
    Pinned(&'a dyn DesktopApp),
    Recent(&'a dyn DesktopApp),
    Minimized(&'a dyn DesktopApp),
    Drawer,
}

impl<'a> DockItemEntry<'a> {
    fn key(&self) -> String {
        match self {
            DockItemEntry::Pinned(a) => format!("pin:{}", a.id()),
            DockItemEntry::Recent(a) => format!("rec:{}", a.id()),
            DockItemEntry::Minimized(a) => format!("min:{}", a.id()),
            DockItemEntry::Drawer => "__drawer__".to_owned(),
        }
    }

    fn tooltip(&self) -> String {
        match self {
            DockItemEntry::Pinned(a) | DockItemEntry::Recent(a) => a.dock_label().to_owned(),
            DockItemEntry::Minimized(a) => format!("{} (Minimized)", a.dock_label()),
            DockItemEntry::Drawer => "All Tools (Cmd+K)".to_owned(),
        }
    }
}

/// Renders the complete Liquid Glass Dock, drag-to-reorder ghost, tooltip pill, and context menu.
#[allow(clippy::too_many_arguments)]
pub fn render_dock(
    ctx: &Context,
    screen: Rect,
    registry: &AppRegistry,
    prefs: &mut DesktopShellPrefs,
    drawer: &mut AppDrawerState,
    rt: &mut DockRuntime,
    icons: &IconCache,
    state: &AppState,
    colors: &ShellColors,
    backdrop: Option<GlassBackdrop<'_>>,
    actions: &mut ShellActions,
) {
    // One-time optional QA env hooks (never affect normal launches).
    if !rt.env_seeded {
        rt.env_seeded = true;
        if let Ok(pos_s) = std::env::var("BHOJANTRA_DOCK_POS") {
            prefs.dock_position = match pos_s.to_ascii_lowercase().as_str() {
                "left" => DockPosition::Left,
                "right" => DockPosition::Right,
                _ => DockPosition::Bottom,
            };
        }
        if std::env::var("BHOJANTRA_DOCK_AUTOHIDE").as_deref() == Ok("1") {
            prefs.dock_auto_hide = true;
        }
        if let Ok(min_list) = std::env::var("BHOJANTRA_DOCK_MINIMIZE") {
            for id in min_list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(a) = registry.get(id) {
                    prefs.open_or_focus(id, a.default_size(), screen);
                    if let Some(w) = prefs.windows.get_mut(id) {
                        w.minimized = true;
                    }
                }
            }
        }
        if let Ok(id) = std::env::var("BHOJANTRA_DOCK_BOUNCE") {
            rt.bounces.insert(id, Instant::now());
        }
        if let Ok(menu_id) = std::env::var("BHOJANTRA_DOCK_MENU") {
            if !menu_id.is_empty() {
                let target = if menu_id == "bg" {
                    DockMenuTarget::Background
                } else {
                    DockMenuTarget::App(menu_id)
                };
                rt.context_menu = Some(DockContextMenu {
                    target,
                    anchor: pos2(screen.center().x - 160.0, screen.bottom() - 96.0),
                });
            }
        }
    }

    let role = state.active_role;
    let pinned_apps = resolved_pinned_apps(registry, prefs, role);
    let pinned_ids: HashSet<&str> = pinned_apps.iter().map(|a| a.id()).collect();
    let recent_apps = resolved_recent_apps(registry, prefs, role, &pinned_ids);
    let minimized_apps = resolved_minimized_apps(registry, prefs, role);

    let mut entries: Vec<DockItemEntry<'_>> = Vec::new();
    let mut div_after_indices: Vec<usize> = Vec::new();

    for app in &pinned_apps {
        entries.push(DockItemEntry::Pinned(*app));
    }
    if !recent_apps.is_empty() {
        if !entries.is_empty() {
            div_after_indices.push(entries.len() - 1);
        }
        for app in &recent_apps {
            entries.push(DockItemEntry::Recent(*app));
        }
    }
    if !entries.is_empty() {
        div_after_indices.push(entries.len() - 1);
    }
    for app in &minimized_apps {
        entries.push(DockItemEntry::Minimized(*app));
    }
    entries.push(DockItemEntry::Drawer);

    let is_dark = colors.is_dark;
    let pos = prefs.dock_position;
    let horizontal = pos.is_horizontal();
    let icon_base = prefs.dock_icon_size.clamp(MIN_ICON_SIZE, MAX_ICON_SIZE);
    let thickness = dock_thickness(icon_base);
    let dock_radius = thickness * 0.42;
    let pad_along = 10.0f32;
    let divider_gap = 14.0f32;
    let base_slot = (icon_base + 8.0).clamp(32.0, 74.0);
    let max_span = if horizontal {
        (screen.width() - 24.0).max(200.0)
    } else {
        (screen.height() - MENU_BAR_H - 36.0).max(200.0)
    };
    let div_total = div_after_indices.len() as f32 * divider_gap;
    let count = entries.len();
    let actual_slot = ((max_span - pad_along * 2.0 - div_total) / count.max(1) as f32)
        .min(base_slot)
        .max(30.0);
    let actual_icon = icon_base.min(actual_slot - 6.0).max(20.0);
    let rest_span = count as f32 * actual_slot + div_total + pad_along * 2.0;

    let dock_center_rest = match pos {
        DockPosition::Bottom => pos2(screen.center().x, screen.bottom() - thickness * 0.5 - FLOAT_GAP),
        DockPosition::Left => pos2(
            screen.left() + thickness * 0.5 + FLOAT_GAP,
            (screen.top() + MENU_BAR_H + screen.bottom()) * 0.5,
        ),
        DockPosition::Right => pos2(
            screen.right() - thickness * 0.5 - FLOAT_GAP,
            (screen.top() + MENU_BAR_H + screen.bottom()) * 0.5,
        ),
    };
    let dock_size_rest = if horizontal {
        vec2(rest_span, thickness)
    } else {
        vec2(thickness, rest_span)
    };
    let rest_rect = Rect::from_center_size(dock_center_rest, dock_size_rest);

    // ── Auto-Hide edge reveal & smooth slide animation ───────────────────────
    let pointer = ctx.pointer_hover_pos();
    let edge_zone = match pos {
        DockPosition::Bottom => Rect::from_min_max(
            pos2(screen.left(), screen.bottom() - AUTO_HIDE_STRIP_PX),
            screen.max,
        ),
        DockPosition::Left => Rect::from_min_max(
            pos2(screen.left(), screen.top() + MENU_BAR_H),
            pos2(screen.left() + AUTO_HIDE_STRIP_PX, screen.bottom()),
        ),
        DockPosition::Right => Rect::from_min_max(
            pos2(screen.right() - AUTO_HIDE_STRIP_PX, screen.top() + MENU_BAR_H),
            screen.max,
        ),
    };
    let keep_zone = rest_rect.expand(24.0);
    let pinned_open = drawer.open || rt.context_menu.is_some() || rt.drag.is_some() || rt.resize_drag.is_some();
    let pointer_in_edge = pointer.is_some_and(|p| edge_zone.contains(p));
    let pointer_in_dock = pointer.is_some_and(|p| keep_zone.contains(p));
    let want_hidden = prefs.dock_auto_hide
        && !pinned_open
        && !(pointer_in_edge || (rt.auto_hide_t < 0.75 && pointer_in_dock));
    let target_hide = if want_hidden { 1.0 } else { 0.0 };
    let mut animating = false;
    if state.settings.reduced_motion {
        rt.auto_hide_t = target_hide;
    } else {
        let dh = target_hide - rt.auto_hide_t;
        if dh.abs() > 0.004 {
            rt.auto_hide_t += dh * 0.24;
            animating = true;
        } else {
            rt.auto_hide_t = target_hide;
        }
    }

    let slide_dist = rt.auto_hide_t * (thickness + FLOAT_GAP + 14.0);
    let (slide_vec, inward_dir) = match pos {
        DockPosition::Bottom => (vec2(0.0, slide_dist), vec2(0.0, -1.0)),
        DockPosition::Left => (vec2(-slide_dist, 0.0), vec2(1.0, 0.0)),
        DockPosition::Right => (vec2(slide_dist, 0.0), vec2(-1.0, 0.0)),
    };

    // Prune finished bounce animations & tick if active.
    let now = Instant::now();
    rt.bounces.retain(|_, start| now.duration_since(*start).as_secs_f32() < BOUNCE_DURATION_SECS);
    if !rt.bounces.is_empty() {
        animating = true;
    }

    // Keep an invisible reveal sensor when Dock is fully slid offscreen.
    if rt.auto_hide_t > 0.99 {
        Area::new(Id::unique("dock_autohide_sensor"))
            .fixed_pos(edge_zone.min)
            .order(Order::Tooltip)
            .interactable(true)
            .show(ctx, |ui| {
                ui.allocate_rect(edge_zone, Sense::hover());
            });
        if animating {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        return;
    }

    // ── Cosine-bell wave magnification (strictly against rest centres!) ──────
    let mag_band = match pos {
        DockPosition::Bottom => Rect::from_min_max(
            pos2(rest_rect.left() - 18.0, rest_rect.top() - 32.0),
            pos2(rest_rect.right() + 18.0, screen.bottom()),
        ),
        DockPosition::Left => Rect::from_min_max(
            pos2(screen.left(), rest_rect.top() - 18.0),
            pos2(rest_rect.right() + 32.0, rest_rect.bottom() + 18.0),
        ),
        DockPosition::Right => Rect::from_min_max(
            pos2(rest_rect.left() - 32.0, rest_rect.top() - 18.0),
            pos2(screen.right(), rest_rect.bottom() + 18.0),
        ),
    };
    let mag_enabled = prefs.dock_magnification
        && !state.settings.reduced_motion
        && rt.context_menu.is_none()
        && rt.resize_drag.is_none()
        && rt.drag.as_ref().is_none_or(|d| !d.active)
        && pointer.is_some_and(|p| mag_band.contains(p));
    let max_mag = prefs.dock_mag_scale.clamp(MIN_MAG_SCALE, MAX_MAG_SCALE);
    let reach = 2.85 * actual_icon;

    let mut cur_rest = if horizontal {
        rest_rect.left() + pad_along
    } else {
        rest_rect.top() + pad_along
    };
    let mut item_scales: Vec<f32> = Vec::with_capacity(count);
    let mut item_rest_centers: Vec<f32> = Vec::with_capacity(count);

    for (i, entry) in entries.iter().enumerate() {
        let key = entry.key();
        let center_coord = cur_rest + actual_slot * 0.5;
        item_rest_centers.push(center_coord);
        cur_rest += actual_slot;
        if div_after_indices.contains(&i) {
            cur_rest += divider_gap;
        }
        let target = if mag_enabled {
            if let Some(p) = pointer {
                let pc = if horizontal { p.x } else { p.y };
                let d = (pc - center_coord).abs();
                let u = (1.0 - d / reach).clamp(0.0, 1.0);
                1.0 + (max_mag - 1.0) * (0.5 - 0.5 * (std::f32::consts::PI * u).cos()).powf(0.86)
            } else {
                1.0
            }
        } else {
            1.0
        };
        let prev = rt.scales.get(&key).copied().unwrap_or(1.0);
        let delta = target - prev;
        let next = if delta.abs() > 0.001 {
            animating = true;
            prev + delta * 0.38
        } else {
            target
        };
        rt.scales.insert(key, next);
        item_scales.push(next);
    }

    // Symmetrically resize tray along its primary axis as icons magnify.
    let total_scaled: f32 = item_scales.iter().map(|s| actual_slot * s).sum();
    let dock_span = (total_scaled + div_total + pad_along * 2.0).min(max_span + 12.0);
    let dock_size = if horizontal {
        vec2(dock_span, thickness)
    } else {
        vec2(thickness, dock_span)
    };
    let dock_rect = Rect::from_center_size(dock_center_rest + slide_vec, dock_size);

    let mut clicked_app: Option<(&'static str, [f32; 2])> = None;
    let mut clicked_min: Option<(&'static str, [f32; 2])> = None;
    let mut clicked_drawer = false;
    let mut hovered_tip: Option<(Pos2, String)> = None;
    let mut menu_request: Option<DockContextMenu> = None;
    let mut finished_drag_reorder: Option<(String, usize)> = None;

    let pinned_count = pinned_apps.len();
    let dragging_active_id = rt.drag.as_ref().filter(|d| d.active).map(|d| d.app_id.clone());

    Area::new(Id::unique("desktop_shell_dock"))
        .fixed_pos(dock_rect.min)
        .order(Order::Tooltip)
        .interactable(true)
        .show(ctx, |ui| {
            // Paint Dock background capsule (also listens for background right-clicks).
            let bg_resp = ui.interact(dock_rect, Id::unique("dock_bg_ctx"), Sense::click());
            if bg_resp.secondary_clicked() {
                let ap = bg_resp.interact_pointer_pos().unwrap_or(dock_rect.center());
                menu_request = Some(DockContextMenu {
                    target: DockMenuTarget::Background,
                    anchor: ap,
                });
            }
            paint_liquid_glass(
                ui.painter(),
                dock_rect,
                dock_radius,
                is_dark,
                prefs.glass_solidity,
                backdrop,
                1.0,
            );

            let mut cursor = if horizontal {
                dock_rect.left() + pad_along
            } else {
                dock_rect.top() + pad_along
            };

            // Determine live drag insertion slot if dragging a pinned icon.
            if let Some(ref mut d) = rt.drag {
                if let Some(pp) = ctx.pointer_interact_pos() {
                    d.cur_pos = pp;
                    if !d.active && pp.distance(d.grab_pos) >= DRAG_HYSTERESIS_PX {
                        d.active = true;
                        rt.context_menu = None;
                    }
                    if d.active && pinned_count > 0 {
                        let coord = if horizontal { pp.x } else { pp.y };
                        let mut best = 0usize;
                        let mut best_dist = f32::MAX;
                        for pi in 0..pinned_count {
                            let dist = (coord - item_rest_centers[pi]).abs();
                            if dist < best_dist {
                                best_dist = dist;
                                best = pi;
                            }
                        }
                        d.target_idx = best;
                    }
                }
            }

            let drag_slot_info = rt
                .drag
                .as_ref()
                .filter(|d| d.active)
                .and_then(|d| {
                    pinned_apps
                        .iter()
                        .position(|a| a.id() == d.app_id)
                        .map(|orig| (orig, d.target_idx))
                });

            let div_col = if is_dark {
                Color32::from_white_alpha(86)
            } else {
                Color32::from_black_alpha(52)
            };

            for (i, entry) in entries.iter().enumerate() {
                let sc = item_scales[i];
                let slot_span = actual_slot * sc;
                let slot_rect = if horizontal {
                    Rect::from_min_size(pos2(cursor, dock_rect.top()), vec2(slot_span, thickness))
                } else {
                    Rect::from_min_size(pos2(dock_rect.left(), cursor), vec2(thickness, slot_span))
                };
                cursor += slot_span;

                // Subtle live gap shift when another pinned icon is dragged across pinned slots.
                let mut shift_vec = egui::Vec2::ZERO;
                if let Some((orig, tgt)) = drag_slot_info {
                    if i < pinned_count && i != orig {
                        let amt = if orig < tgt && i > orig && i <= tgt {
                            -actual_slot * 0.42
                        } else if orig > tgt && i >= tgt && i < orig {
                            actual_slot * 0.42
                        } else {
                            0.0
                        };
                        shift_vec = if horizontal { vec2(amt, 0.0) } else { vec2(0.0, amt) };
                    }
                }

                let lift_mag = (sc - 1.0) * (actual_icon * 0.62);
                let mut bounce_mag = 0.0f32;
                let mut bounce_stretch = 1.0f32;
                if let DockItemEntry::Pinned(a) | DockItemEntry::Recent(a) = entry {
                    if let Some(&start) = rt.bounces.get(a.id()) {
                        if let Some((bl, bs)) = bounce_offset(start, now, actual_icon) {
                            bounce_mag = bl;
                            bounce_stretch = bs;
                        }
                    }
                }

                let icon_id = Id::unique(("dock_slot", entry.key()));
                let sense = match entry {
                    DockItemEntry::Pinned(_) => Sense::click_and_drag(),
                    _ => Sense::click(),
                };
                let resp = ui.interact(slot_rect, icon_id, sense);

                // Instant pointer-down press feedback (scale 0.93 — Apple Design §1).
                let pressed_scale = if resp.is_pointer_button_down_on() { 0.93 } else { 1.0 };
                let icon_sz = actual_icon * sc * pressed_scale;
                let base_icon_center = match pos {
                    DockPosition::Bottom => pos2(slot_rect.center().x, dock_rect.top() + thickness * 0.45),
                    DockPosition::Left => pos2(dock_rect.left() + thickness * 0.45, slot_rect.center().y),
                    DockPosition::Right => pos2(dock_rect.right() - thickness * 0.45, slot_rect.center().y),
                };
                let icon_center = base_icon_center + shift_vec + inward_dir * (lift_mag + bounce_mag);
                let icon_rect = Rect::from_center_size(
                    icon_center,
                    vec2(icon_sz * (2.0 - bounce_stretch).clamp(0.92, 1.05), icon_sz * bounce_stretch),
                );

                // Indicator dot position along the outer edge of the Dock capsule.
                let dot_pos = match pos {
                    DockPosition::Bottom => pos2(slot_rect.center().x + shift_vec.x, dock_rect.bottom() - 5.5),
                    DockPosition::Left => pos2(dock_rect.left() + 5.5, slot_rect.center().y + shift_vec.y),
                    DockPosition::Right => pos2(dock_rect.right() - 5.5, slot_rect.center().y + shift_vec.y),
                };

                let is_being_dragged = matches!(
                    (entry, dragging_active_id.as_deref()),
                    (DockItemEntry::Pinned(a), Some(did)) if a.id() == did
                );

                match entry {
                    DockItemEntry::Pinned(app) | DockItemEntry::Recent(app) => {
                        if !is_being_dragged {
                            if let Some(tex) = icons.get_themed(app.icon(), is_dark) {
                                ui.painter().image(
                                    tex.id(),
                                    icon_rect,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                            if let Some(badge) = live_badge_for(app.id(), state) {
                                paint_badge(ui.painter(), icon_rect, badge, sc);
                            }
                        }

                        // Authentic running / active / minimized indicator dot.
                        if let Some((true, minimized)) = prefs.windows.get(app.id()).map(|w| (w.open, w.minimized)) {
                            let is_active = prefs.active_app.as_deref() == Some(app.id()) && !minimized;
                            let dot_col = if is_active {
                                if is_dark {
                                    Color32::from_rgb(0xFF, 0xA8, 0x6B)
                                } else {
                                    colors.accent
                                }
                            } else if minimized {
                                if is_dark {
                                    Color32::from_white_alpha(95)
                                } else {
                                    colors.muted.gamma_multiply(0.55)
                                }
                            } else if is_dark {
                                Color32::from_white_alpha(190)
                            } else {
                                colors.ink
                            };
                            let dr = if is_active { 3.5 } else if minimized { 2.6 } else { 3.0 };
                            ui.painter().circle_filled(dot_pos, dr, dot_col);
                        }

                        // Handle drag initiation on pinned apps.
                        if matches!(entry, DockItemEntry::Pinned(_)) && resp.drag_started_by(egui::PointerButton::Primary) {
                            let gp = resp.interact_pointer_pos().unwrap_or(icon_center);
                            rt.drag = Some(DockDragState {
                                app_id: app.id().to_owned(),
                                grab_pos: gp,
                                cur_pos: gp,
                                active: false,
                                target_idx: i,
                            });
                        }

                        if resp.clicked() && dragging_active_id.is_none() {
                            clicked_app = Some((app.id(), app.default_size()));
                        }
                        if resp.secondary_clicked() {
                            menu_request = Some(DockContextMenu {
                                target: DockMenuTarget::App(app.id().to_owned()),
                                anchor: icon_center,
                            });
                        }
                    }
                    DockItemEntry::Minimized(app) => {
                        paint_minimized_tile(ui.painter(), icon_rect, *app, icons, is_dark, colors);
                        if resp.clicked() {
                            clicked_min = Some((app.id(), app.default_size()));
                        }
                        if resp.secondary_clicked() {
                            menu_request = Some(DockContextMenu {
                                target: DockMenuTarget::Minimized(app.id().to_owned()),
                                anchor: icon_center,
                            });
                        }
                    }
                    DockItemEntry::Drawer => {
                        let tile_fill = if drawer.open {
                            Color32::from_rgb(0xC2, 0x57, 0x1A)
                        } else if is_dark {
                            Color32::from_rgba_unmultiplied(36, 38, 44, 235)
                        } else {
                            Color32::from_rgba_unmultiplied(235, 230, 224, 240)
                        };
                        let tile_rim = if is_dark {
                            Color32::from_white_alpha(85)
                        } else {
                            Color32::from_black_alpha(38)
                        };
                        ui.painter().rect(
                            icon_rect,
                            CornerRadius::same((12.0 * sc).round().clamp(6.0, 24.0) as u8),
                            tile_fill,
                            Stroke::new(1.0, tile_rim),
                            StrokeKind::Inside,
                        );
                        let dot_fg = if drawer.open || is_dark { Color32::WHITE } else { colors.ink };
                        let step = icon_sz * 0.23;
                        for ry in -1..=1 {
                            for rx in -1..=1 {
                                ui.painter().circle_filled(
                                    pos2(icon_rect.center().x + rx as f32 * step, icon_rect.center().y + ry as f32 * step),
                                    icon_sz * 0.068,
                                    dot_fg,
                                );
                            }
                        }
                        if drawer.open {
                            ui.painter().circle_filled(dot_pos, 3.5, Color32::from_rgb(0xFF, 0xA8, 0x6B));
                        }
                        if resp.clicked() {
                            clicked_drawer = true;
                        }
                        if resp.secondary_clicked() {
                            menu_request = Some(DockContextMenu {
                                target: DockMenuTarget::Background,
                                anchor: icon_center,
                            });
                        }
                    }
                }

                if resp.hovered() && rt.context_menu.is_none() && dragging_active_id.is_none() {
                    let tip_anchor = match pos {
                        DockPosition::Bottom => pos2(slot_rect.center().x, dock_rect.top() - 28.0 - lift_mag * 0.55),
                        DockPosition::Left => pos2(dock_rect.right() + 14.0 + lift_mag * 0.55, slot_rect.center().y),
                        DockPosition::Right => pos2(dock_rect.left() - 14.0 - lift_mag * 0.55, slot_rect.center().y),
                    };
                    hovered_tip = Some((tip_anchor, entry.tooltip()));
                }

                // Interactive section divider hairline (Pinned | Recents | Minimized + All Tools) — drag to resize Dock!
                if div_after_indices.contains(&i) {
                    let div_c = cursor + divider_gap * 0.5;
                    let handle_rect = if horizontal {
                        Rect::from_center_size(pos2(div_c, dock_rect.center().y), vec2(divider_gap, thickness))
                    } else {
                        Rect::from_center_size(pos2(dock_rect.center().x, div_c), vec2(thickness, divider_gap))
                    };
                    let div_resp = ui.interact(handle_rect, Id::unique(("dock_div_resize", i)), Sense::drag());
                    if div_resp.drag_started() {
                        if let Some(gp) = div_resp.interact_pointer_pos() {
                            rt.resize_drag = Some((gp, prefs.dock_icon_size));
                        }
                    }
                    if let Some((start_pos, start_sz)) = rt.resize_drag {
                        if div_resp.dragged() {
                            if let Some(cp) = ctx.pointer_interact_pos() {
                                let delta = match pos {
                                    DockPosition::Bottom => start_pos.y - cp.y,
                                    DockPosition::Left => cp.x - start_pos.x,
                                    DockPosition::Right => start_pos.x - cp.x,
                                };
                                let next_sz = (start_sz + delta).clamp(MIN_ICON_SIZE, MAX_ICON_SIZE);
                                if (next_sz - prefs.dock_icon_size).abs() > 0.2 {
                                    prefs.dock_icon_size = next_sz;
                                    prefs.dirty = true;
                                }
                                animating = true;
                            }
                        }
                        if ctx.input(|inp| inp.pointer.primary_released()) {
                            rt.resize_drag = None;
                            prefs.save_if_dirty(true);
                        }
                    }
                    let div_hot = div_resp.hovered() || rt.resize_drag.is_some();
                    if div_hot {
                        ctx.set_cursor_icon(if horizontal {
                            egui::CursorIcon::ResizeVertical
                        } else {
                            egui::CursorIcon::ResizeHorizontal
                        });
                        if hovered_tip.is_none() {
                            let tip_anchor = match pos {
                                DockPosition::Bottom => pos2(div_c, dock_rect.top() - 26.0),
                                DockPosition::Left => pos2(dock_rect.right() + 14.0, div_c),
                                DockPosition::Right => pos2(dock_rect.left() - 14.0, div_c),
                            };
                            hovered_tip = Some((tip_anchor, format!("Resize Dock ({:.0} px)", prefs.dock_icon_size)));
                        }
                    }
                    let line_col = if div_hot {
                        if is_dark { Color32::from_white_alpha(180) } else { colors.ink.gamma_multiply(0.7) }
                    } else {
                        div_col
                    };
                    if horizontal {
                        ui.painter().line_segment(
                            [pos2(div_c, dock_rect.top() + 12.0), pos2(div_c, dock_rect.bottom() - 12.0)],
                            Stroke::new(if div_hot { 2.0 } else { 1.2 }, line_col),
                        );
                    } else {
                        ui.painter().line_segment(
                            [pos2(dock_rect.left() + 12.0, div_c), pos2(dock_rect.right() - 12.0, div_c)],
                            Stroke::new(if div_hot { 2.0 } else { 1.2 }, line_col),
                        );
                    }
                    cursor += divider_gap;
                }
            }

            // Finish or paint lifted drag-to-reorder ghost icon.
            if let Some(d) = rt.drag.clone() {
                if ctx.input(|i| i.pointer.primary_released()) {
                    if d.active {
                        finished_drag_reorder = Some((d.app_id, d.target_idx));
                    }
                    rt.drag = None;
                } else if d.active {
                    if let Some(app) = registry.get(&d.app_id) {
                        let gsz = actual_icon * 1.12;
                        let gr = Rect::from_center_size(d.cur_pos, vec2(gsz, gsz));
                        let sh = Shadow {
                            offset: [0, 10],
                            blur: 22,
                            spread: 0,
                            color: Color32::from_black_alpha(120),
                        };
                        ui.painter().add(sh.as_shape(gr, CornerRadius::same(14)));
                        if let Some(tex) = icons.get_themed(app.icon(), is_dark) {
                            ui.painter().image(
                                tex.id(),
                                gr,
                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                    }
                    animating = true;
                }
            }
        });

    // Hover tooltip rendered on its own top Area so it never clips outside the Dock rect!
    if let Some((tip_pos, tip_text)) = hovered_tip {
        let tip_fg = if is_dark { Color32::WHITE } else { colors.ink };
        let g = ctx.fonts_mut(|f| f.layout_no_wrap(tip_text, bold_font(12.2), tip_fg));
        let tw = g.size().x + 22.0;
        let th = 28.0;
        let raw_center = match pos {
            DockPosition::Bottom => tip_pos,
            DockPosition::Left => pos2(tip_pos.x + tw * 0.5, tip_pos.y),
            DockPosition::Right => pos2(tip_pos.x - tw * 0.5, tip_pos.y),
        };
        let cx = raw_center.x.clamp(screen.left() + tw * 0.5 + 8.0, (screen.right() - tw * 0.5 - 8.0).max(screen.left() + tw * 0.5 + 8.0));
        let cy = raw_center.y.clamp(screen.top() + MENU_BAR_H + th * 0.5 + 6.0, screen.bottom() - th * 0.5 - 6.0);
        let tr = Rect::from_center_size(pos2(cx, cy), vec2(tw, th));
        Area::new(Id::unique("dock_hover_tooltip"))
            .fixed_pos(tr.min)
            .order(Order::Tooltip)
            .interactable(false)
            .show(ctx, |ui| {
                paint_liquid_glass(ui.painter(), tr, 14.0, is_dark, prefs.glass_solidity, backdrop, 0.96);
                ui.painter().galley(
                    pos2(tr.center().x - g.size().x * 0.5, tr.center().y - g.size().y * 0.5),
                    g,
                    tip_fg,
                );
            });
    }

    // Apply drag-to-reorder persistence cleanly.
    if let Some((app_id, target_idx)) = finished_drag_reorder {
        materialize_pins(prefs, registry);
        if let Some(cur_idx) = prefs.dock_pinned.iter().position(|x| x == &app_id) {
            if cur_idx != target_idx {
                let item = prefs.dock_pinned.remove(cur_idx);
                let visible_ids: Vec<String> = resolved_pinned_apps(registry, prefs, role)
                    .iter()
                    .map(|a| a.id().to_owned())
                    .collect();
                let insert_at = if target_idx >= visible_ids.len() {
                    prefs.dock_pinned.len()
                } else {
                    prefs
                        .dock_pinned
                        .iter()
                        .position(|x| x == &visible_ids[target_idx])
                        .unwrap_or(prefs.dock_pinned.len())
                };
                prefs.dock_pinned.insert(insert_at, item);
                prefs.dirty = true;
                prefs.save_if_dirty(true);
            }
        }
    }

    // Apply click actions (launch bounce when opening a closed or minimized app!).
    if let Some((id, def_sz)) = clicked_app {
        drawer.close();
        rt.context_menu = None;
        let was_closed_or_min = prefs
            .windows
            .get(id)
            .is_none_or(|w| !w.open || w.minimized);
        prefs.toggle_from_dock(id, def_sz, screen);
        if was_closed_or_min {
            rt.trigger_bounce(id, prefs.dock_animate_opening, state.settings.reduced_motion);
            animating = true;
        }
        record_recent_if_unpinned(prefs, registry, id);
    }
    if let Some((id, def_sz)) = clicked_min {
        drawer.close();
        rt.context_menu = None;
        prefs.open_or_focus(id, def_sz, screen);
        rt.trigger_bounce(id, prefs.dock_animate_opening, state.settings.reduced_motion);
        animating = true;
    }
    if clicked_drawer {
        rt.context_menu = None;
        drawer.toggle();
    }
    if let Some(req) = menu_request {
        drawer.close();
        rt.context_menu = Some(req);
    }

    // Render Liquid Glass right-click context menu popover.
    if let Some(menu) = rt.context_menu.clone() {
        let dismiss = render_context_menu(
            ctx,
            screen,
            registry,
            prefs,
            icons,
            colors,
            backdrop,
            &menu,
            rt,
            state.settings.reduced_motion,
            actions,
        );
        if dismiss {
            rt.context_menu = None;
        }
    }

    if animating {
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

fn record_recent_if_unpinned(prefs: &mut DesktopShellPrefs, registry: &AppRegistry, id: &str) {
    let pinned = if prefs.dock_pinned.is_empty() {
        registry.get(id).is_some_and(|a| a.show_in_dock())
    } else {
        prefs.dock_pinned.iter().any(|x| x == id)
    };
    if !pinned {
        prefs.dock_recent_unpinned.retain(|x| x != id);
        prefs.dock_recent_unpinned.push(id.to_owned());
        if prefs.dock_recent_unpinned.len() > MAX_RECENTS + 2 {
            let excess = prefs.dock_recent_unpinned.len() - (MAX_RECENTS + 2);
            prefs.dock_recent_unpinned.drain(0..excess);
        }
        prefs.dirty = true;
    }
}

fn paint_badge(painter: &egui::Painter, icon_rect: Rect, badge: BadgeKind, scale: f32) {
    let (label, bg) = match badge {
        BadgeKind::Count(n) => (
            if n > 99 { "99+".to_owned() } else { n.to_string() },
            Color32::from_rgb(0xFF, 0x3B, 0x30),
        ),
        BadgeKind::Warning => ("!".to_owned(), Color32::from_rgb(0xE8, 0x5D, 0x04)),
    };
    let h = (18.0 * scale.clamp(0.85, 1.25)).clamp(15.0, 22.0);
    let font_sz = (10.8 * scale.clamp(0.85, 1.22)).clamp(9.5, 13.0);
    let g = painter.layout_no_wrap(label, bold_font(font_sz), Color32::WHITE);
    let w = (g.size().x + 10.0).max(h);
    let br = Rect::from_center_size(pos2(icon_rect.right() - 3.0, icon_rect.top() + 5.0), vec2(w, h));
    let cr = CornerRadius::same((h * 0.5).round() as u8);
    let sh = Shadow {
        offset: [0, 2],
        blur: 6,
        spread: 0,
        color: Color32::from_black_alpha(105),
    };
    painter.add(sh.as_shape(br, cr));
    painter.rect_filled(br, cr, bg);
    painter.rect_stroke(br, cr, Stroke::new(1.0, Color32::from_white_alpha(80)), StrokeKind::Inside);
    painter.galley(
        pos2(br.center().x - g.size().x * 0.5, br.center().y - g.size().y * 0.5),
        g,
        Color32::WHITE,
    );
}

/// Miniature window preview tile for minimized apps (authentic macOS Dock right-section look).
fn paint_minimized_tile(
    painter: &egui::Painter,
    rect: Rect,
    app: &dyn DesktopApp,
    icons: &IconCache,
    is_dark: bool,
    colors: &ShellColors,
) {
    let r = rect.shrink2(vec2(1.0, 4.0));
    let cr = CornerRadius::same(7);
    let card_bg = if is_dark {
        Color32::from_rgba_unmultiplied(36, 33, 31, 240)
    } else {
        Color32::from_rgba_unmultiplied(250, 246, 240, 245)
    };
    let sb_bg = if is_dark {
        Color32::from_rgba_unmultiplied(52, 46, 42, 235)
    } else {
        Color32::from_rgba_unmultiplied(226, 219, 209, 240)
    };
    let rim = if is_dark {
        Color32::from_white_alpha(90)
    } else {
        colors.win_active_border
    };
    painter.rect_filled(r, cr, card_bg);
    let sb = Rect::from_min_max(r.min, pos2(r.left() + r.width() * 0.28, r.bottom()));
    painter.rect_filled(sb, CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 }, sb_bg);
    // Tiny decorative traffic dots
    for (ci, col) in [
        Color32::from_rgb(0xFF, 0x5F, 0x57),
        Color32::from_rgb(0xFE, 0xBC, 0x2E),
        Color32::from_rgb(0x28, 0xC8, 0x40),
    ]
    .iter()
    .enumerate()
    {
        painter.circle_filled(pos2(r.left() + 6.0 + ci as f32 * 5.0, r.top() + 6.0), 1.6, *col);
    }
    // Subtle content skeleton bars matching real minimized app preview feel
    let bar_col = if is_dark { Color32::from_white_alpha(38) } else { Color32::from_black_alpha(28) };
    let cx0 = sb.right() + 4.0;
    let cw = (r.right() - cx0 - 4.0).max(6.0);
    for row in 0..3 {
        let y = r.top() + 12.0 + row as f32 * 7.5;
        let w_mul = if row == 2 { 0.65 } else { 1.0 };
        painter.rect_filled(
            Rect::from_min_size(pos2(cx0, y), vec2(cw * w_mul, 3.2)),
            CornerRadius::same(2),
            bar_col,
        );
    }
    painter.rect_stroke(r, cr, Stroke::new(1.0, rim), StrokeKind::Inside);

    // Real app icon badge tucked at bottom-right corner of the mini window tile.
    let badge_sz = (rect.width() * 0.44).clamp(16.0, 26.0);
    let badge_rect = Rect::from_min_size(
        pos2(r.right() - badge_sz + 3.0, r.bottom() - badge_sz + 3.0),
        vec2(badge_sz, badge_sz),
    );
    if let Some(tex) = icons.get_themed(app.icon(), is_dark) {
        painter.image(
            tex.id(),
            badge_rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_context_menu(
    ctx: &Context,
    screen: Rect,
    registry: &AppRegistry,
    prefs: &mut DesktopShellPrefs,
    icons: &IconCache,
    colors: &ShellColors,
    backdrop: Option<GlassBackdrop<'_>>,
    menu: &DockContextMenu,
    rt: &mut DockRuntime,
    reduced_motion: bool,
    actions: &mut ShellActions,
) -> bool {
    let mut close = false;
    let is_dark = colors.is_dark;
    let ink = if is_dark { Color32::from_rgb(248, 248, 252) } else { colors.ink };
    let muted = if is_dark { Color32::from_rgba_unmultiplied(206, 208, 218, 215) } else { colors.muted };

    // Click-outside scrim dismisses cleanly.
    Area::new(Id::unique("dock_ctx_scrim"))
        .fixed_pos(screen.min)
        .order(Order::Foreground)
        .interactable(true)
        .show(ctx, |ui| {
            let sr = ui.allocate_rect(screen, Sense::click());
            if sr.clicked() || sr.secondary_clicked() {
                close = true;
            }
        });

    let menu_w = 232.0f32;
    let est_h = match &menu.target {
        DockMenuTarget::Background => 324.0,
        DockMenuTarget::Minimized(app_id) => {
            let is_open = prefs.windows.get(app_id).is_some_and(|w| w.open);
            if is_open { 232.0 } else { 150.0 }
        }
        DockMenuTarget::App(app_id) => {
            let (is_open, is_min) = prefs
                .windows
                .get(app_id)
                .map(|w| (w.open, w.minimized))
                .unwrap_or((false, false));
            let mut rows = 5usize; // Open + Keep/Remove + Auto-Hide + Mag + Dock Settings
            if is_open && !is_min {
                rows += 2; // Minimize + Zoom
            }
            if is_open {
                rows += 2; // Close Window + Quit
            }
            // header(38) + 2..3 seps(10) + rows*(28+3) + padding(20)
            54.0 + if is_open { 32.0 } else { 20.0 } + rows as f32 * 30.0
        }
    };
    let pos = prefs.dock_position;
    let raw_origin = match pos {
        DockPosition::Bottom => pos2(menu.anchor.x - menu_w * 0.5, menu.anchor.y - est_h - 32.0),
        DockPosition::Left => pos2(menu.anchor.x + 56.0, menu.anchor.y - est_h * 0.5),
        DockPosition::Right => pos2(menu.anchor.x - menu_w - 56.0, menu.anchor.y - est_h * 0.5),
    };
    let x = raw_origin.x.clamp(screen.left() + 10.0, (screen.right() - menu_w - 10.0).max(screen.left() + 10.0));
    let y = raw_origin.y.clamp(screen.top() + MENU_BAR_H + 8.0, (screen.bottom() - est_h - 14.0).max(screen.top() + MENU_BAR_H + 8.0));
    let menu_rect = Rect::from_min_size(pos2(x, y), vec2(menu_w, est_h));
    let menu_area_id = Id::unique("dock_ctx_menu");
    ctx.move_to_top(egui::LayerId::new(Order::Tooltip, menu_area_id));

    Area::new(menu_area_id)
        .fixed_pos(menu_rect.min)
        .order(Order::Tooltip)
        .interactable(true)
        .show(ctx, |ui| {
            // Opaque-enough frosted backing so busy POS cards never bleed through menu items,
            // topped with subtle Liquid Glass specular bevel & Fresnel rim.
            let menu_plate = if is_dark {
                Color32::from_rgba_unmultiplied(26, 26, 30, 232)
            } else {
                Color32::from_rgba_unmultiplied(248, 246, 243, 240)
            };
            ui.painter().rect_filled(menu_rect, CornerRadius::same(16), menu_plate);
            paint_liquid_glass(ui.painter(), menu_rect, 16.0, is_dark, 0.88, backdrop, 0.45);
            let inner = menu_rect.shrink2(vec2(10.0, 10.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                match &menu.target {
                    DockMenuTarget::App(app_id) | DockMenuTarget::Minimized(app_id) => {
                        let Some(app) = registry.get(app_id) else {
                            close = true;
                            return;
                        };
                        let win_state = prefs.windows.get(app_id).map(|w| (w.open, w.minimized, w.zoomed));
                        let (is_open, is_min, is_zoomed) = win_state.unwrap_or((false, false, false));
                        let status = if is_open && !is_min {
                            "Running"
                        } else if is_open && is_min {
                            "Minimized"
                        } else {
                            "Not Running"
                        };

                        ui.horizontal(|ui| {
                            if let Some(tex) = icons.get_themed(app.icon(), is_dark) {
                                ui.image((tex.id(), vec2(26.0, 26.0)));
                            }
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(RichText::new(app.title()).font(bold_font(13.2)).color(ink));
                                ui.label(RichText::new(status).size(11.0).color(muted));
                            });
                        });
                        menu_sep(ui, is_dark);

                        let open_lbl = if !is_open {
                            "Open"
                        } else if is_min {
                            "Restore Window"
                        } else {
                            "Bring to Front"
                        };
                        if menu_btn(ui, open_lbl, ink, is_dark) {
                            prefs.open_or_focus(app.id(), app.default_size(), screen);
                            if !is_open || is_min {
                                rt.trigger_bounce(app.id(), prefs.dock_animate_opening, reduced_motion);
                            }
                            close = true;
                        }
                        if is_open && !is_min {
                            if menu_btn(ui, "Minimize", ink, is_dark) {
                                if let Some(w) = prefs.windows.get_mut(app.id()) {
                                    w.minimized = true;
                                    prefs.dirty = true;
                                }
                                close = true;
                            }
                            if menu_btn(ui, if is_zoomed { "Restore Size" } else { "Zoom" }, ink, is_dark) {
                                if let Some(w) = prefs.windows.get_mut(app.id()) {
                                    w.zoomed = !w.zoomed;
                                    prefs.dirty = true;
                                }
                                close = true;
                            }
                        }
                        if is_open && menu_btn(ui, "Close Window", ink, is_dark) {
                            if let Some(w) = prefs.windows.get_mut(app.id()) {
                                w.open = false;
                                w.minimized = false;
                                prefs.dirty = true;
                            }
                            close = true;
                        }

                        menu_sep(ui, is_dark);
                        let is_pinned = if prefs.dock_pinned.is_empty() {
                            app.show_in_dock()
                        } else {
                            prefs.dock_pinned.iter().any(|x| x == app_id)
                        };
                        if is_pinned {
                            // Keep Settings always easy to reach (still pinnable via App Drawer if desired).
                            if app.id() != "settings" && menu_btn(ui, "Remove from Dock", ink, is_dark) {
                                materialize_pins(prefs, registry);
                                prefs.dock_pinned.retain(|x| x != app_id);
                                prefs.dirty = true;
                                prefs.save_if_dirty(true);
                                close = true;
                            }
                        } else if menu_btn(ui, "Keep in Dock", ink, is_dark) {
                            materialize_pins(prefs, registry);
                            if !prefs.dock_pinned.iter().any(|x| x == app_id) {
                                prefs.dock_pinned.push(app_id.clone());
                            }
                            prefs.dock_recent_unpinned.retain(|x| x != app_id);
                            prefs.dirty = true;
                            prefs.save_if_dirty(true);
                            close = true;
                        }

                        if matches!(menu.target, DockMenuTarget::App(_)) {
                            let ah_lbl = if prefs.dock_auto_hide {
                                "Turn Auto-Hide Off"
                            } else {
                                "Turn Auto-Hide On"
                            };
                            if menu_btn(ui, ah_lbl, ink, is_dark) {
                                prefs.dock_auto_hide = !prefs.dock_auto_hide;
                                prefs.dirty = true;
                                prefs.save_if_dirty(true);
                                close = true;
                            }
                            let mag_lbl = if prefs.dock_magnification {
                                "Turn Magnification Off"
                            } else {
                                "Turn Magnification On"
                            };
                            if menu_btn(ui, mag_lbl, ink, is_dark) {
                                prefs.dock_magnification = !prefs.dock_magnification;
                                prefs.dirty = true;
                                prefs.save_if_dirty(true);
                                close = true;
                            }
                            if menu_btn(ui, "Dock Settings…", ink, is_dark) {
                                if let Some(sa) = registry.get("settings") {
                                    prefs.open_or_focus("settings", sa.default_size(), screen);
                                    actions.jump_settings_sidebar = Some(15);
                                }
                                close = true;
                            }
                        }

                        if is_open {
                            menu_sep(ui, is_dark);
                            if menu_btn(ui, &format!("Quit {}", app.title()), Color32::from_rgb(0xFF, 0x69, 0x61), is_dark) {
                                if let Some(w) = prefs.windows.get_mut(app.id()) {
                                    w.open = false;
                                    w.minimized = false;
                                    w.zoomed = false;
                                    prefs.dirty = true;
                                }
                                prefs.z_order.retain(|x| x != app.id());
                                close = true;
                            }
                        }
                    }
                    DockMenuTarget::Background => {
                        ui.label(RichText::new("Dock Options").font(bold_font(12.5)).color(muted));
                        menu_sep(ui, is_dark);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(RichText::new(format!("Size {:.0}px", prefs.dock_icon_size)).size(12.0).color(ink));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                if ui.small_button("+").on_hover_text("Larger Dock icons").clicked() {
                                    prefs.dock_icon_size = (prefs.dock_icon_size + 4.0).clamp(MIN_ICON_SIZE, MAX_ICON_SIZE);
                                    prefs.dirty = true;
                                    prefs.save_if_dirty(true);
                                }
                                if ui.small_button("28").on_hover_text("Reset default size (28 px)").clicked() {
                                    prefs.dock_icon_size = DEFAULT_ICON_SIZE;
                                    prefs.dirty = true;
                                    prefs.save_if_dirty(true);
                                }
                                if ui.small_button("−").on_hover_text("Smaller Dock icons").clicked() {
                                    prefs.dock_icon_size = (prefs.dock_icon_size - 4.0).clamp(MIN_ICON_SIZE, MAX_ICON_SIZE);
                                    prefs.dirty = true;
                                    prefs.save_if_dirty(true);
                                }
                            });
                        });
                        menu_sep(ui, is_dark);
                        for target_pos in [DockPosition::Bottom, DockPosition::Left, DockPosition::Right] {
                            let selected = prefs.dock_position == target_pos;
                            if menu_btn_sel(ui, &format!("Position: {}", target_pos.label()), selected, ink, is_dark) {
                                prefs.dock_position = target_pos;
                                prefs.dirty = true;
                                prefs.save_if_dirty(true);
                                close = true;
                            }
                        }
                        menu_sep(ui, is_dark);
                        let ah_lbl = if prefs.dock_auto_hide { "Turn Auto-Hide Off" } else { "Turn Auto-Hide On" };
                        if menu_btn(ui, ah_lbl, ink, is_dark) {
                            prefs.dock_auto_hide = !prefs.dock_auto_hide;
                            prefs.dirty = true;
                            prefs.save_if_dirty(true);
                            close = true;
                        }
                        let mag_lbl = if prefs.dock_magnification { "Turn Magnification Off" } else { "Turn Magnification On" };
                        if menu_btn(ui, mag_lbl, ink, is_dark) {
                            prefs.dock_magnification = !prefs.dock_magnification;
                            prefs.dirty = true;
                            prefs.save_if_dirty(true);
                            close = true;
                        }
                        if menu_btn(ui, "Reset Dock Order", ink, is_dark) {
                            actions.dock_reset_order = true;
                            close = true;
                        }
                        menu_sep(ui, is_dark);
                        if menu_btn(ui, "Dock Settings…", ink, is_dark) {
                            if let Some(sa) = registry.get("settings") {
                                prefs.open_or_focus("settings", sa.default_size(), screen);
                                actions.jump_settings_sidebar = Some(15);
                            }
                            close = true;
                        }
                    }
                }
            });
        });

    close
}

fn menu_sep(ui: &mut egui::Ui, is_dark: bool) {
    ui.add_space(2.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    let col = if is_dark { Color32::from_white_alpha(44) } else { Color32::from_black_alpha(30) };
    ui.painter().line_segment([r.left_center(), r.right_center()], Stroke::new(1.0, col));
    ui.add_space(2.0);
}

fn menu_btn(ui: &mut egui::Ui, label: &str, ink: Color32, is_dark: bool) -> bool {
    menu_btn_sel(ui, label, false, ink, is_dark)
}

fn menu_btn_sel(ui: &mut egui::Ui, label: &str, selected: bool, ink: Color32, is_dark: bool) -> bool {
    let hover = if is_dark {
        Color32::from_white_alpha(38)
    } else {
        Color32::from_black_alpha(22)
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 27.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(8), hover);
    }
    let text_x = if label.starts_with("Position:") {
        if selected {
            ui.painter().circle_filled(pos2(rect.left() + 11.0, rect.center().y), 3.0, ink);
        }
        rect.left() + 22.0
    } else {
        rect.left() + 10.0
    };
    ui.painter().text(
        pos2(text_x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.8),
        ink,
    );
    resp.clicked()
}
