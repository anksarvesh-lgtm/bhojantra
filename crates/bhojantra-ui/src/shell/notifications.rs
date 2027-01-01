//! macOS 26/27-style Liquid Glass Order Notification Banners & Notification Center.
//! Fires on EVERY new order from POS (`AppState.orders`), Localhost QR Menu
//! (`local_menu_server.rs`), and WhatsApp Bot (`openwa_bridge.rs`).
//! Also optionally triggers native macOS Notification Center banners + chime via
//! `/usr/bin/osascript` (pure Rust, toggleable in Settings). Desktop-only.

#![cfg(not(target_os = "android"))]

use crate::shell::glass::{paint_liquid_glass, GlassBackdrop};
use crate::shell::icons::IconCache;
use crate::shell::{ShellColors, MENU_BAR_H};
use crate::theme::bold_font;
use bhojantra_core::AppState;
use egui::{
    pos2, vec2, Align2, Area, Color32, Context, CornerRadius, Id, Order, Rect, ScrollArea, Sense,
    Stroke, StrokeKind,
};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const BANNER_W: f32 = 352.0;
const BANNER_H: f32 = 78.0;
const BANNER_GAP: f32 = 10.0;
const BANNER_TTL_SECS: f32 = 7.0;
const MAX_VISIBLE: usize = 3;
const MAX_HISTORY: usize = 25;

#[derive(Debug, Clone)]
pub struct OrderNotification {
    pub id: u64,
    pub source: &'static str,
    pub icon: &'static str,
    pub title: String,
    pub subtitle: String,
    pub time_label: String,
    pub target_app: &'static str,
    pub created_at: Instant,
    pub dismissed: bool,
}

#[derive(Default)]
struct NotificationStore {
    seeded_orders: bool,
    seen_tracking: HashSet<String>,
    items: Vec<OrderNotification>,
    unread_count: usize,
    ui_ctx: Option<Context>,
}

static STORE: OnceLock<Mutex<NotificationStore>> = OnceLock::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static SYSTEM_NOTIFY_ENABLED: AtomicBool = AtomicBool::new(true);

fn store() -> &'static Mutex<NotificationStore> {
    STORE.get_or_init(|| Mutex::new(NotificationStore::default()))
}

pub fn set_system_notify_enabled(enabled: bool) {
    SYSTEM_NOTIFY_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn system_notify_enabled() -> bool {
    SYSTEM_NOTIFY_ENABLED.load(Ordering::Relaxed)
}

pub fn remember_ctx(ctx: &Context) {
    let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
    if g.ui_ctx.is_none() {
        g.ui_ctx = Some(ctx.clone());
    }
}

pub fn unread_count() -> usize {
    store().lock().unwrap_or_else(|e| e.into_inner()).unread_count
}

pub fn mark_all_read() {
    store().lock().unwrap_or_else(|e| e.into_inner()).unread_count = 0;
}

pub fn clear_all() {
    let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
    g.items.clear();
    g.unread_count = 0;
}

pub fn history_snapshot() -> Vec<OrderNotification> {
    store().lock().unwrap_or_else(|e| e.into_inner()).items.clone()
}

/// Pushes a new order notification from ANY source (POS, QR Menu, WhatsApp Bot, Test)
/// and wakes the UI + triggers native macOS Notification Center if enabled.
pub fn push_order_notification(
    source: &'static str,
    icon: &'static str,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    target_app: &'static str,
) {
    let title = title.into();
    let subtitle = subtitle.into();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let time_label = chrono::Local::now().format("%H:%M").to_string();

    let ctx_opt = {
        let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
        g.items.insert(
            0,
            OrderNotification {
                id,
                source,
                icon,
                title: title.clone(),
                subtitle: subtitle.clone(),
                time_label,
                target_app,
                created_at: Instant::now(),
                dismissed: false,
            },
        );
        if g.items.len() > MAX_HISTORY {
            g.items.truncate(MAX_HISTORY);
        }
        g.unread_count += 1;
        g.ui_ctx.clone()
    };

    if let Some(ctx) = ctx_opt {
        ctx.request_repaint();
    }

    #[cfg(target_os = "macos")]
    if SYSTEM_NOTIFY_ENABLED.load(Ordering::Relaxed)
        && std::env::var("BHOJANTRA_DISABLE_SYS_NOTIFY").as_deref() != Ok("1")
    {
        let sys_title = title.replace('\\', "\\\\").replace('"', "\\\"");
        let sys_body = format!("{source} — {subtitle}")
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        std::thread::spawn(move || {
            let script = format!(
                "display notification \"{sys_body}\" with title \"{sys_title}\" sound name \"Glass\""
            );
            let _ = std::process::Command::new("/usr/bin/osascript")
                .args(["-e", &script])
                .output();
        });
    }

    #[cfg(target_os = "windows")]
    if SYSTEM_NOTIFY_ENABLED.load(Ordering::Relaxed)
        && std::env::var("BHOJANTRA_DISABLE_SYS_NOTIFY").as_deref() != Ok("1")
    {
        let esc = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('\'', "''")
        };
        let sys_title = esc(&title);
        let sys_body = esc(&format!("{source} - {subtitle}"));
        std::thread::spawn(move || {
            let ps = format!(
                "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
                 $xml = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
                 $t = $xml.GetElementsByTagName('text'); \
                 $t.Item(0).AppendChild($xml.CreateTextNode('{sys_title}')) | Out-Null; \
                 $t.Item(1).AppendChild($xml.CreateTextNode('{sys_body}')) | Out-Null; \
                 $toast = [Windows.UI.Notifications.ToastNotification]::new($xml); \
                 [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('BHOJANTRA').Show($toast)"
            );
            let mut cmd = std::process::Command::new("powershell");
            cmd.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps]);
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let _ = cmd.output();
        });
    }
}

/// Observes `state.orders` and raises a banner for every newly created POS/app order.
/// Seeds silently on first frame so pre-existing sample orders do not spam on startup.
pub fn sync_from_state_orders(state: &AppState) {
    let mut to_notify = Vec::new();
    {
        let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
        if !g.seeded_orders {
            for o in &state.orders {
                g.seen_tracking.insert(o.tracking.clone());
            }
            g.seeded_orders = true;
            return;
        }
        for o in &state.orders {
            if g.seen_tracking.insert(o.tracking.clone()) {
                let qty: u32 = o.items.iter().map(|l| l.qty.max(1) as u32).sum();
                let money = bhojantra_core::math::format_money(o.total_amount, &state.settings);
                let who = if o.customer_name.trim().is_empty() {
                    if o.customer_phone.trim().is_empty() {
                        "Walk-in".to_owned()
                    } else {
                        o.customer_phone.clone()
                    }
                } else if o.customer_phone.trim().is_empty() {
                    o.customer_name.clone()
                } else {
                    format!("{} ({})", o.customer_name, o.customer_phone)
                };
                let (source, icon) = if o.is_digital_menu {
                    ("QR Menu", "menu_qr")
                } else {
                    ("POS", "pos")
                };
                to_notify.push((
                    source,
                    icon,
                    format!("New Order · #{}", o.tracking),
                    format!("{who} · {qty} item{} · {money}", if qty == 1 { "" } else { "s" }),
                ));
            }
        }
    }
    for (src, ic, t, s) in to_notify {
        push_order_notification(src, ic, t, s, "bills");
    }
}

/// Renders active sliding Liquid Glass notification banners in the top-right corner.
/// Returns `Some(target_app_id)` if the user clicks a banner to jump to that order.
pub fn render_banners(
    ctx: &Context,
    screen: Rect,
    icons: Option<&IconCache>,
    colors: &ShellColors,
    backdrop: Option<GlassBackdrop<'_>>,
    solidity: f32,
    right_inset: f32,
    suppress: bool,
) -> Option<&'static str> {
    if suppress {
        return None;
    }
    let now = Instant::now();
    let visible: Vec<OrderNotification> = {
        let g = store().lock().unwrap_or_else(|e| e.into_inner());
        g.items
            .iter()
            .filter(|n| !n.dismissed && now.duration_since(n.created_at).as_secs_f32() < BANNER_TTL_SECS)
            .take(MAX_VISIBLE)
            .cloned()
            .collect()
    };
    if visible.is_empty() {
        return None;
    }

    let mut need_fast_anim = false;
    let mut min_remaining = Duration::from_secs_f32(BANNER_TTL_SECS);
    for n in &visible {
        let age = now.duration_since(n.created_at).as_secs_f32();
        if age < 0.28 || age > BANNER_TTL_SECS - 0.28 {
            need_fast_anim = true;
        }
        let rem = Duration::from_secs_f32((BANNER_TTL_SECS - age).max(0.05));
        if rem < min_remaining {
            min_remaining = rem;
        }
    }
    ctx.request_repaint_after(if need_fast_anim {
        Duration::from_millis(16)
    } else {
        min_remaining
    });

    let is_dark = colors.is_dark;
    let mut dismiss_ids = Vec::new();
    let mut clicked_target: Option<&'static str> = None;

    for (idx, n) in visible.iter().enumerate() {
        let age = now.duration_since(n.created_at).as_secs_f32();
        let enter = (age / 0.24).clamp(0.0, 1.0);
        let enter_ease = 1.0 - (1.0 - enter).powi(3);
        let exit = ((BANNER_TTL_SECS - age) / 0.24).clamp(0.0, 1.0);
        let slide = enter_ease * exit;

        let x_target = screen.right() - right_inset - BANNER_W - 14.0;
        let x_pos = x_target + (1.0 - slide) * (BANNER_W + right_inset + 24.0);
        let y_pos = screen.top() + MENU_BAR_H + 10.0 + idx as f32 * (BANNER_H + BANNER_GAP);
        let rect = Rect::from_min_size(pos2(x_pos, y_pos), vec2(BANNER_W, BANNER_H));

        let alpha = slide.clamp(0.0, 1.0);
        let ink = if is_dark {
            Color32::from_rgba_unmultiplied(248, 248, 252, (255.0 * alpha) as u8)
        } else {
            colors.ink.gamma_multiply(alpha)
        };
        let muted = if is_dark {
            Color32::from_rgba_unmultiplied(206, 208, 218, (220.0 * alpha) as u8)
        } else {
            Color32::from_rgba_unmultiplied(36, 28, 22, (238.0 * alpha) as u8)
        };

        Area::new(Id::unique(("order_notif", n.id)))
            .fixed_pos(rect.min)
            .order(Order::Tooltip)
            .interactable(true)
            .show(ctx, |ui| {
                let p = ui.painter();
                paint_liquid_glass(p, rect, 22.0, is_dark, solidity.max(0.74), backdrop, alpha);

                // Close button (generous hit box)
                let x_rect = Rect::from_min_size(pos2(rect.right() - 36.0, rect.top() + 4.0), vec2(32.0, 32.0));
                let x_resp = ui.interact(x_rect, Id::unique(("order_notif_x", n.id)), Sense::click());
                if x_resp.hovered() {
                    p.circle_filled(x_rect.center(), 11.0, Color32::from_white_alpha(30));
                }
                p.text(x_rect.center(), Align2::CENTER_CENTER, "×", bold_font(14.5), muted);

                let body_rect = Rect::from_min_max(rect.min, pos2(x_rect.left(), rect.bottom()));
                let body_resp = ui.interact(body_rect, Id::unique(("order_notif_body", n.id)), Sense::click());

                let icon_rect = Rect::from_center_size(pos2(rect.left() + 32.0, rect.center().y), vec2(44.0, 44.0));
                if let Some(cache) = icons {
                    if let Some(tex) = cache.get_themed(n.icon, is_dark) {
                        p.image(
                            tex.id(),
                            icon_rect,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE.gamma_multiply(alpha),
                        );
                    }
                } else {
                    p.rect_filled(icon_rect, CornerRadius::same(11), colors.accent.gamma_multiply(alpha));
                }

                let text_x = icon_rect.right() + 12.0;
                p.text(pos2(text_x, rect.top() + 24.0), Align2::LEFT_CENTER, &n.title, bold_font(13.5), ink);
                p.text(pos2(x_rect.left() - 2.0, rect.top() + 24.0), Align2::RIGHT_CENTER, "now", egui::FontId::proportional(11.5), muted);

                let sub_galley = p.layout(
                    n.subtitle.clone(),
                    egui::FontId::proportional(12.3),
                    muted,
                    rect.right() - text_x - 16.0,
                );
                p.galley(pos2(text_x, rect.top() + 38.0), sub_galley, muted);

                if x_resp.clicked() {
                    dismiss_ids.push(n.id);
                } else if body_resp.clicked() {
                    clicked_target = Some(n.target_app);
                    dismiss_ids.push(n.id);
                }
            });
    }

    if !dismiss_ids.is_empty() {
        let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
        for item in &mut g.items {
            if dismiss_ids.contains(&item.id) {
                item.dismissed = true;
            }
        }
    }
    clicked_target
}

/// Renders the floating macOS 26/27-style Liquid Glass Notification Center panel
/// right beneath the top-right date/time menu bar trigger.
/// Returns `(close_panel, open_app_opt, send_test_opt)`.
pub fn render_notification_center(
    ctx: &Context,
    screen: Rect,
    icons: &IconCache,
    colors: &ShellColors,
    backdrop: Option<GlassBackdrop<'_>>,
    solidity: f32,
    right_inset: f32,
) -> (bool, Option<&'static str>, bool) {
    let is_dark = colors.is_dark;
    let panel_w = 368.0f32;
    let hist = history_snapshot();
    let shown = hist.len().min(4);
    let scroll_h = shown as f32 * 76.0;
    let panel_h = if hist.is_empty() {
        198.0
    } else {
        (124.0 + scroll_h).min(screen.height() - 150.0)
    };
    let rect = Rect::from_min_size(
        pos2(screen.right() - right_inset - panel_w - 14.0, screen.top() + MENU_BAR_H + 10.0),
        vec2(panel_w, panel_h),
    );

    let mut close_panel = false;
    let mut open_app = None;
    let mut send_test = false;

    // Click-outside transparent scrim closes popover cleanly.
    Area::new(Id::unique("notif_center_scrim"))
        .fixed_pos(screen.min)
        .order(Order::Foreground)
        .interactable(true)
        .show(ctx, |ui| {
            let r = ui.allocate_rect(Rect::from_min_max(pos2(screen.left(), screen.top() + MENU_BAR_H), screen.max), Sense::click());
            if r.clicked() {
                close_panel = true;
            }
        });

    let ink = if is_dark { Color32::from_rgb(248, 248, 252) } else { colors.ink };
    let muted = if is_dark {
        Color32::from_rgba_unmultiplied(206, 208, 218, 215)
    } else {
        Color32::from_rgba_unmultiplied(36, 28, 22, 238)
    };
    let pill_bg = if is_dark { Color32::from_rgba_unmultiplied(255, 255, 255, 34) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 18) };
    let pill_rim = if is_dark { Color32::from_rgba_unmultiplied(255, 255, 255, 68) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 32) };

    Area::new(Id::unique("notif_center_panel"))
        .fixed_pos(rect.min)
        .order(Order::Tooltip)
        .interactable(true)
        .show(ctx, |ui| {
            paint_liquid_glass(ui.painter(), rect, 28.0, is_dark, solidity, backdrop, 1.0);
            let inner = rect.shrink2(vec2(18.0, 18.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if hist.is_empty() {
                    ui.add_space(34.0);
                    ui.vertical_centered(|ui| {
                        ui.label(egui::RichText::new("No recent notifications").font(bold_font(17.5)).color(ink));
                        ui.add_space(28.0);
                        let g = ui.painter().layout_no_wrap("Send Test Order".to_owned(), bold_font(13.0), ink);
                        let br_sz = vec2(g.size().x + 36.0, 36.0);
                        let (br, bresp) = ui.allocate_exact_size(br_sz, Sense::click());
                        let bg = if bresp.hovered() { Color32::from_white_alpha(52) } else { pill_bg };
                        ui.painter().rect(br, CornerRadius::same(18), bg, Stroke::new(1.0, pill_rim), StrokeKind::Inside);
                        ui.painter().galley(pos2(br.center().x - g.size().x * 0.5, br.center().y - g.size().y * 0.5), g, ink);
                        if bresp.clicked() {
                            send_test = true;
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Order Notifications").font(bold_font(14.5)).color(ink));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let g = ui.painter().layout_no_wrap("Clear".to_owned(), bold_font(12.0), muted);
                            let (cr, cresp) = ui.allocate_exact_size(vec2(g.size().x + 20.0, 26.0), Sense::click());
                            ui.painter().rect(cr, CornerRadius::same(13), if cresp.hovered() { Color32::from_white_alpha(44) } else { pill_bg }, Stroke::new(1.0, pill_rim), StrokeKind::Inside);
                            ui.painter().galley(pos2(cr.center().x - g.size().x * 0.5, cr.center().y - g.size().y * 0.5), g, ink);
                            if cresp.clicked() {
                                clear_all();
                            }
                        });
                    });
                    ui.add_space(10.0);

                    ScrollArea::vertical()
                        .id_salt("notif_center_scroll")
                        .max_height((scroll_h).max(76.0))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for item in &hist {
                                let (cr, cresp) = ui.allocate_exact_size(vec2(ui.available_width(), 68.0), Sense::click());
                                let card_bg = if cresp.hovered() {
                                    if is_dark { Color32::from_white_alpha(30) } else { Color32::from_black_alpha(18) }
                                } else if is_dark {
                                    Color32::from_white_alpha(16)
                                } else {
                                    Color32::from_black_alpha(10)
                                };
                                ui.painter().rect(cr, CornerRadius::same(16), card_bg, Stroke::new(1.0, pill_rim.gamma_multiply(0.75)), StrokeKind::Inside);
                                let ir = Rect::from_center_size(pos2(cr.left() + 30.0, cr.center().y), vec2(40.0, 40.0));
                                if let Some(tex) = icons.get_themed(item.icon, is_dark) {
                                    ui.painter().image(tex.id(), ir, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                                }
                                let tx = ir.right() + 10.0;
                                ui.painter().text(pos2(tx, cr.top() + 21.0), Align2::LEFT_CENTER, &item.title, bold_font(12.8), ink);
                                ui.painter().text(pos2(cr.right() - 12.0, cr.top() + 21.0), Align2::RIGHT_CENTER, &item.time_label, egui::FontId::proportional(11.0), muted);
                                let sub = ui.painter().layout(item.subtitle.clone(), egui::FontId::proportional(11.8), muted, cr.right() - tx - 14.0);
                                ui.painter().galley(pos2(tx, cr.top() + 33.0), sub, muted);
                                if cresp.clicked() {
                                    open_app = Some(item.target_app);
                                    close_panel = true;
                                }
                                ui.add_space(8.0);
                            }
                        });

                    ui.add_space(6.0);
                    ui.vertical_centered(|ui| {
                        let g = ui.painter().layout_no_wrap("Send Test Order".to_owned(), bold_font(12.5), ink);
                        let (br, bresp) = ui.allocate_exact_size(vec2(g.size().x + 32.0, 32.0), Sense::click());
                        ui.painter().rect(br, CornerRadius::same(16), if bresp.hovered() { Color32::from_white_alpha(52) } else { pill_bg }, Stroke::new(1.0, pill_rim), StrokeKind::Inside);
                        ui.painter().galley(pos2(br.center().x - g.size().x * 0.5, br.center().y - g.size().y * 0.5), g, ink);
                        if bresp.clicked() {
                            send_test = true;
                        }
                    });
                }
            });
        });

    (close_panel, open_app, send_test)
}
