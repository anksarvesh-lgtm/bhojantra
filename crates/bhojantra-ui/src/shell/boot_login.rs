//! Authentic macOS 26/27-style App Start (Boot Splash) & Lock / Login Screen.
//! Pure Rust, original Bhojanantra / Campus wali coffee artwork (zero Apple logos/assets),
//! desktop-only (`#[cfg(not(target_os = "android"))]`).

use crate::shell::glass::{paint_liquid_glass, GlassBackdrop};
use crate::shell::icons::IconCache;
use crate::shell::wallpaper::{WallpaperEngine, WallpaperMode};
use crate::shell::ShellColors;
use crate::theme::bold_font;
use bhojantra_core::state::AuthTab;
use bhojantra_core::{brand, AppState, Role, ThemeMode, ToastKind};
use egui::{
    pos2, vec2, Align, Align2, Area, Color32, Context, CornerRadius, FontId, Id, Key, Margin,
    Order, Rect, RichText, Sense, Stroke, StrokeKind, TextEdit, Ui,
};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const BOOT_DURATION_SECS: f32 = 1.65;
const BOOT_FADE_SECS: f32 = 0.35;

struct BootState {
    started_at: Option<Instant>,
    finished: bool,
}

fn boot_store() -> &'static Mutex<BootState> {
    static STORE: OnceLock<Mutex<BootState>> = OnceLock::new();
    STORE.get_or_init(|| {
        let force_boot = std::env::var("BHOJANTRA_SHOW_BOOT").as_deref() == Ok("1");
        let is_snapshot = std::env::args().any(|a| a == "--snapshot");
        let skip = is_snapshot && !force_boot;
        Mutex::new(BootState {
            started_at: if skip { None } else { Some(Instant::now()) },
            finished: skip,
        })
    })
}

/// Renders the minimal pure-black macOS-style startup splash with the original
/// Bhojanantra emblem and smooth thin progress bar (plays once on launch, then fades out).
/// Returns `true` while the boot splash fully covers the screen (blocking underlying UI).
pub fn render_boot_splash(
    ctx: &Context,
    screen: Rect,
    icons: &mut IconCache,
    reduced_motion: bool,
) -> bool {
    if reduced_motion && std::env::var("BHOJANTRA_SHOW_BOOT").as_deref() != Ok("1") {
        let mut g = boot_store().lock().unwrap_or_else(|e| e.into_inner());
        g.finished = true;
        return false;
    }

    let (elapsed, finished) = {
        let mut g = boot_store().lock().unwrap_or_else(|e| e.into_inner());
        if g.finished {
            return false;
        }
        let start = *g.started_at.get_or_insert_with(Instant::now);
        let el = start.elapsed().as_secs_f32();
        if el >= BOOT_DURATION_SECS + BOOT_FADE_SECS {
            g.finished = true;
            return false;
        }
        (el, false)
    };
    let _ = finished;

    // Allow deterministic boot screenshot capture at a crisp mid-bar frame (~65%).
    let forced_progress = std::env::var("BHOJANTRA_BOOT_PROGRESS")
        .ok()
        .and_then(|s| s.parse::<f32>().ok())
        .map(|v| v.clamp(0.0, 1.0));

    let raw_p = forced_progress.unwrap_or_else(|| (elapsed / BOOT_DURATION_SECS).clamp(0.0, 1.0));
    let eased_p = 1.0 - (1.0 - raw_p).powf(2.4);
    let alpha = if forced_progress.is_some() {
        1.0
    } else if elapsed <= BOOT_DURATION_SECS {
        1.0
    } else {
        1.0 - ((elapsed - BOOT_DURATION_SECS) / BOOT_FADE_SECS).clamp(0.0, 1.0)
    };

    if forced_progress.is_none() {
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    // Click or Enter/Space skips immediately.
    let skip_now = forced_progress.is_none()
        && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space) || i.key_pressed(Key::Escape));

    icons.ensure_loaded(ctx);

    Area::new(Id::unique("macos_boot_splash"))
        .fixed_pos(screen.min)
        .order(Order::Tooltip)
        .interactable(true)
        .show(ctx, |ui| {
            let resp = ui.allocate_rect(screen, Sense::click());
            if resp.clicked() || skip_now {
                let mut g = boot_store().lock().unwrap_or_else(|e| e.into_inner());
                g.finished = true;
                return;
            }
            let p = ui.painter();
            let a = (alpha * 255.0) as u8;
            p.rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(4, 5, 7, a));

            let cx = screen.center().x;
            let cy = screen.center().y - 16.0;

            // Clean ultra-subtle concentric ambient glow (zero hard ring edges)
            for (r, a_mul) in [(112.0f32, 4.0f32), (88.0, 6.0), (66.0, 9.0), (48.0, 12.0)] {
                p.circle_filled(pos2(cx, cy - 26.0), r, Color32::from_rgba_unmultiplied(217, 149, 79, (a_mul * alpha) as u8));
            }

            // Original Bhojanantra coffee emblem (zero Apple logo!)
            let icon_rect = Rect::from_center_size(pos2(cx, cy - 26.0), vec2(84.0, 84.0));
            if let Some(tex) = icons.get_themed("app", true) {
                p.image(
                    tex.id(),
                    icon_rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE.gamma_multiply(alpha),
                );
            }

            // Sleek macOS-style thin progress capsule (220 × 5 px)
            let bar_w = 220.0;
            let bar_h = 5.0;
            let bar_rect = Rect::from_center_size(pos2(cx, cy + 56.0), vec2(bar_w, bar_h));
            p.rect_filled(
                bar_rect,
                CornerRadius::same(3),
                Color32::from_rgba_unmultiplied(255, 255, 255, (48.0 * alpha) as u8),
            );
            let fill_w = (bar_w * eased_p).max(6.0);
            let fill_rect = Rect::from_min_size(bar_rect.min, vec2(fill_w, bar_h));
            p.rect_filled(
                fill_rect,
                CornerRadius::same(3),
                Color32::from_rgba_unmultiplied(255, 255, 255, (242.0 * alpha) as u8),
            );

            // Subtle brand footer
            p.text(
                pos2(cx, screen.bottom() - 34.0),
                Align2::CENTER_CENTER,
                format!("{}  ·  {}", brand::OUTLET_APP_NAME, brand::APP_DISPLAY_BRAND),
                FontId::proportional(12.2),
                Color32::from_rgba_unmultiplied(220, 224, 232, (148.0 * alpha) as u8),
            );
        });

    alpha > 0.99 && forced_progress.is_some() || elapsed < BOOT_DURATION_SECS
}

/// Top-level macOS 26/27-style Login Screen shown when `!state.authenticated` on desktop.
pub fn render_login_screen(ui: &mut Ui, state: &mut AppState) {
    let ctx = ui.ctx().clone();
    let screen = ctx.content_rect();
    let mut shell = super::shell_store().lock().unwrap_or_else(|e| e.into_inner());
    shell.icons.ensure_loaded(&ctx);

    let mode = shell.prefs.wallpaper_mode;
    let custom = shell.prefs.custom_wallpaper_path.clone();
    let solidity = shell.prefs.glass_solidity;
    let is_dark = state.theme == ThemeMode::Dark;

    // Schedule repaint cleanly on the next minute for the giant lock-screen clock.
    let now = chrono::Local::now();
    let wait_secs = (60u64.saturating_sub(chrono::Timelike::second(&now) as u64)).max(1);
    ctx.request_repaint_after(Duration::from_secs(wait_secs));

    // Draw the live 4K / QHD / custom wallpaper full-bleed behind the login experience.
    shell.wallpaper.paint(
        &ctx,
        &ctx.layer_painter(egui::LayerId::background()),
        screen,
        mode,
        &custom,
        state.settings.reduced_motion,
    );
    let backdrop = shell.wallpaper.backdrop(screen);

    paint_login_or_lock(
        &ctx,
        screen,
        &shell.icons,
        state,
        backdrop,
        solidity,
        is_dark,
        &now,
        false,
    );

    // Release shell lock before showing overlays/toasts.
    drop(shell);

    let p = crate::theme::Palette::for_mode(state.theme, state.settings.glass_intensity);
    if state.show_onboarding_wizard {
        crate::views::onboarding::render_onboarding_wizard(&ctx, state, &p);
    }
    if !state.toasts.is_empty() {
        crate::widgets::draw_toasts(&ctx, &state.toasts, &p);
    }
}

/// Top-level macOS 26/27-style Lock Overlay shown when `state.screen_locked` inside the Desktop Shell.
pub fn render_lock_overlay(
    ctx: &Context,
    screen: Rect,
    icons: &IconCache,
    wallpaper: &mut WallpaperEngine,
    state: &mut AppState,
    wp_mode: WallpaperMode,
    custom_path: &str,
    solidity: f32,
) {
    let is_dark = state.theme == ThemeMode::Dark;
    let now = chrono::Local::now();
    let wait_secs = (60u64.saturating_sub(chrono::Timelike::second(&now) as u64)).max(1);
    ctx.request_repaint_after(Duration::from_secs(wait_secs));

    wallpaper.paint(
        ctx,
        &ctx.layer_painter(egui::LayerId::background()),
        screen,
        wp_mode,
        custom_path,
        state.settings.reduced_motion,
    );
    let backdrop = wallpaper.backdrop(screen);

    paint_login_or_lock(ctx, screen, icons, state, backdrop, solidity, is_dark, &now, true);
}

fn paint_login_or_lock(
    ctx: &Context,
    screen: Rect,
    icons: &IconCache,
    state: &mut AppState,
    backdrop: Option<GlassBackdrop<'_>>,
    solidity: f32,
    is_dark: bool,
    now: &chrono::DateTime<chrono::Local>,
    is_lock_only: bool,
) {
    let date_str = now.format("%A, %d %B").to_string();
    let time_str = now.format("%H:%M").to_string();
    let wa_phase = crate::openwa_bridge::snapshot().phase;
    let wa_colors = ShellColors::for_mode(state.theme);
    let (wa_tip, wa_dot) = super::whatsapp_menu_badge(&wa_phase, &wa_colors);

    let white_hi = Color32::from_rgba_unmultiplied(255, 255, 255, 246);
    let white_mid = Color32::from_rgba_unmultiplied(240, 242, 248, 208);
    let white_soft = Color32::from_rgba_unmultiplied(228, 232, 242, 168);

    Area::new(Id::unique(if is_lock_only { "macos_lock_surface" } else { "macos_login_surface" }))
        .fixed_pos(screen.min)
        .order(Order::Foreground)
        .interactable(true)
        .show(ctx, |ui| {
            let _ = ui.allocate_rect(screen, Sense::hover());
            let p_own = ui.painter().clone();
            let p = &p_own;

            // Gentle cinematic top & bottom radial darkening so the giant glass clock & avatar
            // read effortlessly (>7:1 contrast) while the 4K hero wallpaper shines right through the centre.
            p.rect_filled(screen, 0.0, Color32::from_black_alpha(if is_dark { 72 } else { 52 }));
            paint_soft_band(p, Rect::from_min_max(screen.min, pos2(screen.right(), screen.top() + 260.0)), Color32::from_black_alpha(118), Color32::TRANSPARENT);
            paint_soft_band(p, Rect::from_min_max(pos2(screen.left(), screen.bottom() - 290.0), screen.max), Color32::TRANSPARENT, Color32::from_black_alpha(162));

            let cx = screen.center().x;

            // ── Top-right minimal macOS Lock-Screen status strip (real live status only!) ──
            let status_rect = Rect::from_min_max(pos2(screen.right() - 220.0, screen.top() + 10.0), pos2(screen.right() - 18.0, screen.top() + 36.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(status_rect), |ui| {
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    // Theme toggle moon/sun glyph
                    let t_lbl = if is_dark { "Light" } else { "Dark" };
                    let (tr, tresp) = ui.allocate_exact_size(vec2(46.0, 22.0), Sense::click());
                    let tresp = tresp.on_hover_text("Switch Light / Dark tint");
                    if tresp.hovered() {
                        ui.painter().rect_filled(tr, CornerRadius::same(11), Color32::from_white_alpha(32));
                    }
                    ui.painter().text(tr.center(), Align2::CENTER_CENTER, t_lbl, FontId::proportional(11.8), white_mid);
                    if tresp.clicked() {
                        state.toggle_theme();
                    }

                    // Live OpenWA status dot + label
                    let wa_short = if wa_tip.contains("Ready") { "WA Ready" } else if wa_tip.contains("Starting") { "WA Starting" } else { "CWC WA" };
                    let wg = ui.painter().layout_no_wrap(wa_short.to_owned(), FontId::proportional(12.0), white_mid);
                    let (wr, _) = ui.allocate_exact_size(vec2(wg.size().x + 16.0, 22.0), Sense::hover());
                    ui.painter().circle_filled(pos2(wr.left() + 4.0, wr.center().y), 3.4, wa_dot);
                    ui.painter().galley(pos2(wr.left() + 12.0, wr.center().y - wg.size().y * 0.5), wg, white_mid);
                });
            });

            // ── Iconic Top-Center Giant Liquid Glass Clock (exact macOS 26/27 lock screen silhouette!) ──
            let date_y = screen.top() + (screen.height() * 0.115).clamp(54.0, 108.0);
            p.text(
                pos2(cx, date_y),
                Align2::CENTER_CENTER,
                &date_str,
                bold_font(21.0),
                white_mid,
            );
            // Soft outer depth shadow + frosted luminous numerals
            let clock_y = date_y + 68.0;
            p.text(
                pos2(cx, clock_y + 4.0),
                Align2::CENTER_CENTER,
                &time_str,
                bold_font(104.0),
                Color32::from_black_alpha(78),
            );
            p.text(
                pos2(cx, clock_y),
                Align2::CENTER_CENTER,
                &time_str,
                bold_font(104.0),
                Color32::from_rgba_unmultiplied(255, 255, 255, 212),
            );

            // ── Bottom-Center User Avatar, Name & Liquid Glass Password Capsule ──
            let has_secondary = !is_lock_only && matches!(state.auth_tab, AuthTab::StaffLogin | AuthTab::EmployeePin | AuthTab::InviteSignup);
            let avatar_y = screen.bottom() - (if is_lock_only { 246.0 } else if has_secondary { 340.0 } else { 294.0 });
            let av_center = pos2(cx, avatar_y);
            let av_r = 34.0;

            // Circular soft shadow + Liquid Glass rim + Bhojanantra round emblem avatar
            p.circle_filled(pos2(cx, avatar_y + 4.0), av_r + 1.0, Color32::from_black_alpha(96));
            p.circle_filled(av_center, av_r, Color32::from_rgba_unmultiplied(24, 28, 34, 225));
            let av_rect = Rect::from_center_size(av_center, vec2(av_r * 1.92, av_r * 1.92));
            if let Some(tex) = icons.get_themed("app", true) {
                p.image(
                    tex.id(),
                    av_rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            p.circle_stroke(av_center, av_r, Stroke::new(1.5, Color32::from_white_alpha(128)));

            // Display Name + Role badge (clean vertical spacing — zero overlap with capsule!)
            let name_y = avatar_y + 50.0;
            p.text(pos2(cx, name_y), Align2::CENTER_CENTER, &state.user_name, bold_font(18.5), white_hi);

            if !is_lock_only {
                let role_rect = Rect::from_center_size(pos2(cx, name_y + 24.0), vec2(210.0, 22.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(role_rect), |ui| {
                    ui.vertical_centered(|ui| {
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::NONE;
                        ui.visuals_mut().widgets.hovered.weak_bg_fill = Color32::from_white_alpha(26);
                        let sub = format!("{}  ·  {}", state.active_role.label(), brand::OUTLET_APP_NAME);
                        ui.menu_button(RichText::new(sub).size(12.2).color(white_mid), |ui| {
                            ui.set_min_width(180.0);
                            for role in Role::ALL {
                                if ui.selectable_label(state.active_role == role, role.label()).clicked() {
                                    state.active_role = role;
                                    ui.close();
                                }
                            }
                        });
                    });
                });
            } else {
                p.text(
                    pos2(cx, name_y + 22.0),
                    Align2::CENTER_CENTER,
                    format!("{} · Session Locked", state.active_role.label()),
                    FontId::proportional(12.2),
                    white_soft,
                );
            }

            // Secondary compact input above the main capsule when needed (Email / Emp ID / Invite Code)
            let cap_w = 282.0f32;
            let cap_h = 40.0f32;
            let mut submit_now = false;
            let cap_center_y = if has_secondary {
                let sec_y = name_y + 58.0;
                let sec_rect = Rect::from_center_size(pos2(cx, sec_y), vec2(cap_w, 34.0));
                paint_liquid_glass(p, sec_rect, 17.0, true, (solidity * 0.85).clamp(0.30, 0.85), backdrop, 0.96);
                ui.scope_builder(egui::UiBuilder::new().max_rect(sec_rect.shrink2(vec2(16.0, 5.0))), |ui| {
                    let (buf, hint) = match state.auth_tab {
                        AuthTab::EmployeePin => (&mut state.login_emp_id, "Employee ID"),
                        AuthTab::InviteSignup => (&mut state.invite_code, "Invite Code (INV-2026-...)"),
                        _ => (&mut state.login_email, "Email or Login ID"),
                    };
                    let te = ui.add_sized(
                        vec2(ui.available_width(), 22.0),
                        TextEdit::singleline(buf)
                            .hint_text(RichText::new(hint).size(12.5).color(white_soft))
                            .frame(egui::Frame::NONE)
                            .text_color(white_hi)
                            .font(FontId::proportional(13.0)),
                    );
                    if te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        submit_now = true;
                    }
                });
                sec_y + 44.0
            } else {
                name_y + 56.0
            };

            let cap_rect = Rect::from_center_size(pos2(cx, cap_center_y), vec2(cap_w, cap_h));
            paint_password_capsule(
                ui,
                cap_rect,
                backdrop,
                solidity,
                white_hi,
                white_soft,
                state,
                is_lock_only,
                &mut submit_now,
            );

            let below_y = cap_center_y + 30.0;

            if let Some(err) = &state.lock_error {
                p.text(pos2(cx, below_y), Align2::CENTER_CENTER, err, bold_font(12.2), Color32::from_rgb(255, 130, 120));
            } else {
                let hint_txt = if is_lock_only {
                    "Enter any 6-digit PIN or TOTP code to unlock"
                } else {
                    match state.auth_tab {
                        AuthTab::StaffLogin => "Press Enter or click arrow to sign in",
                        AuthTab::EmployeePin => "Enter Employee ID & 6-digit PIN",
                        AuthTab::TwoFactor => "Enter 6-digit TOTP authenticator code",
                        AuthTab::InviteSignup => "Founder / Owner / Admin approval required",
                    }
                };
                p.text(pos2(cx, below_y), Align2::CENTER_CENTER, hint_txt, FontId::proportional(11.8), white_soft);
            }

            // Sleek minimal glass auth-mode pills (Login only) OR Sign Out (Lock only)
            let pills_y = below_y + 28.0;
            if is_lock_only {
                let so_rect = Rect::from_center_size(pos2(cx, pills_y), vec2(118.0, 28.0));
                let sresp = ui.interact(so_rect, Id::unique("macos_lock_signout"), Sense::click());
                paint_liquid_glass(p, so_rect, 14.0, true, 0.50, backdrop, if sresp.hovered() { 1.0 } else { 0.85 });
                p.text(so_rect.center(), Align2::CENTER_CENTER, "Sign Out", bold_font(12.0), white_hi);
                if sresp.clicked() {
                    state.screen_locked = false;
                    state.authenticated = false;
                    state.lock_error = None;
                }
            } else {
                let tabs = [
                    (AuthTab::StaffLogin, "Password"),
                    (AuthTab::EmployeePin, "PIN"),
                    (AuthTab::TwoFactor, "2FA"),
                    (AuthTab::InviteSignup, "Invite"),
                ];
                let total_w = 4.0 * 74.0 + 3.0 * 8.0;
                let mut x = cx - total_w * 0.5;
                for (tab, lbl) in tabs {
                    let active = state.auth_tab == tab;
                    let tr = Rect::from_min_size(pos2(x, pills_y - 13.0), vec2(74.0, 26.0));
                    x += 82.0;
                    let resp = ui.interact(tr, Id::unique(("macos_auth_tab", lbl)), Sense::click());
                    let bg = if active {
                        Color32::from_white_alpha(64)
                    } else if resp.hovered() {
                        Color32::from_white_alpha(34)
                    } else {
                        Color32::from_white_alpha(18)
                    };
                    let rim = if active { Color32::from_white_alpha(120) } else { Color32::from_white_alpha(48) };
                    p.rect(tr, CornerRadius::same(13), bg, Stroke::new(0.8, rim), StrokeKind::Inside);
                    p.text(tr.center(), Align2::CENTER_CENTER, lbl, if active { bold_font(11.8) } else { FontId::proportional(11.8) }, if active { white_hi } else { white_mid });
                    if resp.clicked() {
                        state.auth_tab = tab;
                        state.lock_error = None;
                    }
                }
            }

            if submit_now {
                if is_lock_only {
                    state.unlock_screen();
                } else {
                    state.sign_in_demo();
                }
            }

            // ── Minimal bottom footer bar (real working actions only, crisp vector glyphs!) ──
            if !is_lock_only {
                let foot_y = screen.bottom() - 48.0;
                let actions = [("Setup", "setup"), ("Theme", "theme"), ("Support", "support")];
                let sp = 88.0;
                let sx0 = cx - sp;
                for (i, (lbl, kind)) in actions.iter().enumerate() {
                    let bx = sx0 + i as f32 * sp;
                    let br = Rect::from_center_size(pos2(bx, foot_y - 12.0), vec2(34.0, 34.0));
                    let resp = ui.interact(br, Id::unique(("macos_login_foot", *kind)), Sense::click());
                    p.circle_filled(br.center(), 17.0, Color32::from_white_alpha(if resp.hovered() { 46 } else { 24 }));
                    p.circle_stroke(br.center(), 17.0, Stroke::new(0.9, Color32::from_white_alpha(68)));
                    match *kind {
                        "setup" => {
                            let s = Stroke::new(1.8, white_hi);
                            p.line_segment([pos2(br.center().x - 6.0, br.center().y), pos2(br.center().x + 6.0, br.center().y)], s);
                            p.line_segment([pos2(br.center().x, br.center().y - 6.0), pos2(br.center().x, br.center().y + 6.0)], s);
                        }
                        "theme" => {
                            // Crisp vector half-circle theme icon (zero missing font glyphs!)
                            p.circle_stroke(br.center(), 6.5, Stroke::new(1.5, white_hi));
                            p.circle_filled(pos2(br.center().x - 2.0, br.center().y), 3.2, white_hi);
                        }
                        _ => {
                            p.text(br.center(), Align2::CENTER_CENTER, "?", bold_font(15.0), white_hi);
                        }
                    }
                    p.text(pos2(bx, foot_y + 15.0), Align2::CENTER_CENTER, *lbl, FontId::proportional(11.0), white_soft);
                    if resp.clicked() {
                        match *kind {
                            "setup" => state.open_onboarding_wizard(),
                            "theme" => state.toggle_theme(),
                            _ => {
                                ctx.copy_text(brand::SUPPORT_EMAIL.to_owned());
                                state.push_toast(ToastKind::Success, "Copied info@agrigence.in");
                            }
                        }
                    }
                }
                p.text(
                    pos2(cx, screen.bottom() - 12.0),
                    Align2::CENTER_CENTER,
                    format!("{}  ·  {}", brand::COPYRIGHT_NOTICE, brand::SUPPORT_EMAIL),
                    FontId::proportional(10.8),
                    Color32::from_rgba_unmultiplied(220, 224, 232, 128),
                );
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn paint_password_capsule(
    ui: &mut Ui,
    rect: Rect,
    backdrop: Option<GlassBackdrop<'_>>,
    solidity: f32,
    fg: Color32,
    hint_col: Color32,
    state: &mut AppState,
    is_lock_only: bool,
    submit_now: &mut bool,
) {
    let p_own = ui.painter().clone();
    let p = &p_own;
    paint_liquid_glass(p, rect, rect.height() * 0.5, true, (solidity * 0.85).clamp(0.32, 0.88), backdrop, 1.0);

    let btn_r = 13.5;
    let btn_center = pos2(rect.right() - 21.0, rect.center().y);
    let btn_rect = Rect::from_center_size(btn_center, vec2(btn_r * 2.0, btn_r * 2.0));
    let text_rect = Rect::from_min_max(pos2(rect.left() + 18.0, rect.top() + 5.0), pos2(btn_rect.left() - 6.0, rect.bottom() - 5.0));

    let (buf, is_pw, hint) = if is_lock_only {
        (&mut state.lock_pin_input, true, "Enter PIN / 6-Digit Code")
    } else {
        match state.auth_tab {
            AuthTab::StaffLogin => (&mut state.login_password, true, "Enter Password"),
            AuthTab::EmployeePin => (&mut state.login_pin_code, true, "6-Digit PIN"),
            AuthTab::TwoFactor => (&mut state.totp_code, false, "6-Digit TOTP Code"),
            AuthTab::InviteSignup => (&mut state.invite_name, false, "Full Name"),
        }
    };

    ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
        ui.vertical_centered(|ui| {
            let te = ui.add_sized(
                vec2(ui.available_width(), 28.0),
                TextEdit::singleline(buf)
                    .password(is_pw)
                    .hint_text(RichText::new(hint).size(13.2).color(hint_col))
                    .frame(egui::Frame::NONE)
                    .text_color(fg)
                    .font(FontId::proportional(13.8))
                    .margin(Margin::symmetric(0, 4)),
            );
            if te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                *submit_now = true;
            }
        });
    });

    // Circular translucent macOS submit arrow button
    let bresp = ui.interact(btn_rect, Id::unique(if is_lock_only { "lock_submit_arrow" } else { "login_submit_arrow" }), Sense::click());
    p.circle_filled(btn_center, btn_r, Color32::from_white_alpha(if bresp.hovered() { 78 } else { 44 }));
    p.circle_stroke(btn_center, btn_r, Stroke::new(0.9, Color32::from_white_alpha(96)));
    // Crisp vector right arrow (no missing glyph risk in Hind font!)
    let stroke = Stroke::new(1.8, fg);
    p.line_segment([pos2(btn_center.x - 5.0, btn_center.y), pos2(btn_center.x + 4.5, btn_center.y)], stroke);
    p.line_segment([pos2(btn_center.x + 0.5, btn_center.y - 4.0), pos2(btn_center.x + 4.8, btn_center.y)], stroke);
    p.line_segment([pos2(btn_center.x + 0.5, btn_center.y + 4.0), pos2(btn_center.x + 4.8, btn_center.y)], stroke);
    if bresp.clicked() {
        *submit_now = true;
    }
}

fn paint_soft_band(painter: &egui::Painter, rect: Rect, top_col: Color32, bot_col: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top_col);
    mesh.colored_vertex(rect.right_top(), top_col);
    mesh.colored_vertex(rect.right_bottom(), bot_col);
    mesh.colored_vertex(rect.left_bottom(), bot_col);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}
