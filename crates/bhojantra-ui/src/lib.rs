//! Shared native UI application (`BhojantraApp`) compiled identically for
//! Android, Windows, and macOS using strictly Rust + egui/eframe.

pub mod face_bridge;
pub mod kiosk_bridge;
pub mod layout;
#[cfg(not(target_os = "android"))]
pub mod local_menu_server;
#[cfg(not(target_os = "android"))]
pub mod openwa_bridge;
#[cfg(not(target_os = "android"))]
pub mod shell;
pub mod liquid_glass;
pub mod motion;
pub mod theme;
pub mod views;
pub mod widgets;

use crate::layout::{is_compact_width, render_left_rail, render_top_bar};
use crate::theme::{apply_egui_theme, install_fonts, Palette};
use crate::widgets::{draw_toasts, paint_ambient_backdrop};
use egui::{Frame, Margin, ScrollArea};
use bhojantra_core::{AppState, NavSection};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

static BACK_REQUESTED: AtomicBool = AtomicBool::new(false);
static CAN_GO_BACK: AtomicBool = AtomicBool::new(false);
static LAST_CTX: OnceLock<Mutex<Option<egui::Context>>> = OnceLock::new();

fn remember_ctx(ctx: &egui::Context) {
    let cell = LAST_CTX.get_or_init(|| Mutex::new(None));
    let mut g = cell.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = Some(ctx.clone());
    }
}

/// Called by Android `MainActivity.onBackPressed()` via JNI.
/// Returns `true` when the app can consume Back internally, `false` to let Android exit/minimize.
pub fn request_android_back() -> bool {
    if CAN_GO_BACK.load(Ordering::Relaxed) {
        BACK_REQUESTED.store(true, Ordering::Relaxed);
        if let Some(cell) = LAST_CTX.get() {
            if let Some(ctx) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                ctx.request_repaint();
            }
        }
        true
    } else {
        false
    }
}

pub struct BhojantraApp {
    pub state: AppState,
    last_theme: Option<(bhojantra_core::ThemeMode, u8)>,
    fonts_installed: bool,
}

impl Default for BhojantraApp {
    fn default() -> Self {
        Self::new(AppState::new())
    }
}

impl BhojantraApp {
    pub fn new(state: AppState) -> Self {
        Self { state, last_theme: None, fonts_installed: false }
    }

    /// Single-frame render entrypoint (reusable across eframe desktop, Android, and headless QA).
    pub fn draw_frame(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        remember_ctx(&ctx);
        face_bridge::remember_ui_ctx(&ctx);
        while let Some(ev) = face_bridge::poll_face_capture_event() {
            self.state.apply_live_face_capture(ev);
        }
        // Cross-platform Kiosk Lockdown window enforcement (fullscreen, always-on-top, block close)
        kiosk_bridge::enforce_viewport_lockdown(
            &ctx,
            self.state.kiosk_cfg.active,
            self.state.kiosk_cfg.fullscreen_always_on_top,
        );
        // Desktop OpenWA system-tray actions, hide-on-close & auto WhatsApp bill share
        #[cfg(not(target_os = "android"))]
        {
            if !self.state.pending_whatsapp_bills.is_empty() {
                let pending = std::mem::take(&mut self.state.pending_whatsapp_bills);
                let outlet_name = self
                    .state
                    .active_outlet()
                    .map(|o| o.name.clone())
                    .unwrap_or_else(|| "Campus wali coffee · Main".to_owned());
                let outlet_addr = self.state.settings.address.clone();
                let outlet_phone = self.state.comms.whatsapp_sender.clone();
                let gstin = (!self.state.settings.tax_id.trim().is_empty())
                    .then(|| self.state.settings.tax_id.clone());
                let gst_split = self.state.settings.gst_cgst_sgst_split;
                let currency = self.state.settings.currency_symbol.clone();
                let now_ist = chrono::Local::now().format("%d %b %Y, %I:%M %p IST").to_string();
                for ord in pending {
                    if ord.customer_phone.trim().is_empty() {
                        continue;
                    }
                    let tpl = bhojantra_core::bill_template::CwcBillTemplateData::from_order_record(
                        &ord,
                        &outlet_name,
                        &outlet_addr,
                        &outlet_phone,
                        gstin.as_deref(),
                        &now_ist,
                    );
                    let bill_text = bhojantra_core::bill_template::format_cwc_whatsapp_bill(&tpl);
                    let pdf_bytes = bhojantra_core::export::order_to_pdf_bytes(
                        &ord,
                        &outlet_name,
                        gstin.as_deref(),
                        gst_split,
                        &currency,
                    );
                    openwa_bridge::auto_share_bill_whatsapp(
                        ord.customer_phone,
                        ord.tracking,
                        bill_text,
                        pdf_bytes,
                    );
                }
            }
            for (ok, msg) in openwa_bridge::poll_share_notifications() {
                self.state.push_toast(
                    if ok {
                        bhojantra_core::ToastKind::Success
                    } else {
                        bhojantra_core::ToastKind::Warning
                    },
                    msg,
                );
            }
            // Keep local QR ordering test server & WhatsApp Bot FSM synced with live menu/GST (every ~2s)
            {
                use std::sync::atomic::{AtomicU64, Ordering};
                static LAST_SYNC_SECS: AtomicU64 = AtomicU64::new(0);
                let now_s = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let prev = LAST_SYNC_SECS.load(Ordering::Relaxed);
                if now_s.saturating_sub(prev) >= 2 {
                    LAST_SYNC_SECS.store(now_s, Ordering::Relaxed);
                    let outlet_name = self
                        .state
                        .active_outlet()
                        .map(|o| o.name.clone())
                        .unwrap_or_else(|| "Campus wali coffee · Main".to_owned());
                    let outlet_code = self
                        .state
                        .active_outlet()
                        .map(|o| o.code.clone())
                        .unwrap_or_else(|| "BJ-01".to_owned());
                    let gst_enabled = self.state.settings.tax_enabled && self.state.settings.default_tax.rate > 0.0;
                    let gst_bps = if gst_enabled {
                        (self.state.settings.default_tax.rate * 100.0).round() as i64
                    } else {
                        0
                    };
                    let wa_digits = openwa_bridge::cached_paired_phone_digits();
                    openwa_bridge::sync_bot_menu_from_products(&self.state.products, gst_bps);
                    let active_ot = self.state.active_outlet();
                    let (ot_lat, ot_lng, ot_rad) = active_ot
                        .map(|o| (o.lat, o.lng, o.geofence_radius_m))
                        .unwrap_or((26.7485718, 83.3806005, 150.0));
                    let enabled_ots: Vec<String> = self
                        .state
                        .enabled_order_types()
                        .into_iter()
                        .map(|ot| match ot {
                            bhojantra_core::models::OrderType::Dining => "DINEIN".to_owned(),
                            bhojantra_core::models::OrderType::Takeaway => "TAKEAWAY".to_owned(),
                            bhojantra_core::models::OrderType::Pickup => "PICKUP".to_owned(),
                            bhojantra_core::models::OrderType::Delivery => "DELIVERY".to_owned(),
                            bhojantra_core::models::OrderType::RoomService => "ROOMSERVICE".to_owned(),
                        })
                        .collect();
                    openwa_bridge::sync_bot_context(
                        &outlet_code,
                        &outlet_name,
                        ot_lat,
                        ot_lng,
                        ot_rad,
                        enabled_ots,
                        &self.state.orders,
                    );
                    local_menu_server::sync_from_products(
                        &outlet_name,
                        &outlet_code,
                        &self.state.settings.address,
                        &self.state.comms.whatsapp_sender,
                        (!self.state.settings.tax_id.trim().is_empty()).then_some(self.state.settings.tax_id.as_str()),
                        gst_enabled,
                        self.state.settings.default_tax.rate,
                        self.state.settings.gst_cgst_sgst_split,
                        self.state.settings.default_tax.is_included,
                        &wa_digits,
                        &self.state.products,
                    );
                }
            }
            for incoming in local_menu_server::drain_incoming_orders() {
                self.state.push_incoming_online_order(incoming);
            }
            if openwa_bridge::take_pending_open_panel() {
                self.state.founder_hub.show_founder_sidebar = false;
                self.state.active_section = NavSection::Comms;
                self.state.comms_tab = 0;
                ctx.request_repaint();
            }
            if !self.state.kiosk_cfg.active
                && openwa_bridge::tray_is_bound()
                && !openwa_bridge::is_quit_requested()
                && ctx.input(|i| i.viewport().close_requested())
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                openwa_bridge::hide_main_window();
            }
        }
        #[cfg(target_os = "android")]
        if !self.state.pending_whatsapp_bills.is_empty() {
            let drained = std::mem::take(&mut self.state.pending_whatsapp_bills);
            if let Some(last) = drained.last() {
                self.state.push_toast(
                    bhojantra_core::ToastKind::Info,
                    format!("Bill {} saved ({}) — desktop gateway handles WhatsApp auto-share", last.tracking, last.customer_phone),
                );
            }
        }
        motion::set_reduced_motion(&ctx, self.state.settings.reduced_motion);
        if !self.fonts_installed {
            install_fonts(&ctx);
            self.fonts_installed = true;
        }
        let dt = ctx.input(|i| i.predicted_dt).clamp(0.0, 0.1);
        self.state.tick_toasts(dt);
        if !self.state.toasts.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(if self.state.settings.reduced_motion { 250 } else { 16 }));
        }

        let key = (self.state.theme, (self.state.settings.glass_intensity * 100.0) as u8);
        let p = Palette::for_mode(self.state.theme, self.state.settings.glass_intensity);
        if self.last_theme != Some(key) {
            apply_egui_theme(&ctx, &p);
            self.last_theme = Some(key);
        }

        let compact = is_compact_width(&ctx);
        let compact_founder = compact && crate::layout::using_founder_sidebar(&self.state);
        // Handle Android hardware/gesture Back press OR Escape/Alt+Left/Cmd+[/BrowserBack shortcut
        let back_key = ctx.input(|i| {
            i.key_pressed(egui::Key::Escape)
                || i.key_pressed(egui::Key::BrowserBack)
                || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft))
                || (i.modifiers.command && i.key_pressed(egui::Key::OpenBracket))
        });
        if BACK_REQUESTED.swap(false, Ordering::Relaxed) || back_key {
            if !self.state.kiosk_cfg.active {
                self.state.navigate_back(compact_founder);
                ctx.request_repaint();
            } else {
                self.state.push_toast(
                    bhojantra_core::ToastKind::Warning,
                    "Kiosk Lockdown active — unlock with Supervisor PIN in Settings",
                );
            }
        }
        CAN_GO_BACK.store(
            self.state.kiosk_cfg.active || self.state.can_go_back(compact_founder),
            Ordering::Relaxed,
        );

        // ── Kitchen App: Keep existing KDS untouched; sole addition is pasted Manager/Admin URL gate + Back button
        if self.state.app_profile == bhojantra_core::app_suite::AppProfile::KitchenApp {
            if !self.state.kitchen_url_verified {
                views::kitchen_gate::render(ui, &mut self.state, &p);
            } else {
                let top_pad: i8 = if cfg!(target_os = "android") { 42 } else { 10 };
                egui::Panel::top("kitchen_back_bar")
                    .frame(Frame::new().fill(p.glass_solid).stroke(egui::Stroke::new(1.0, p.line)).inner_margin(Margin { left: 14, right: 14, top: top_pad, bottom: 8 }))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if crate::widgets::btn_secondary(ui, "< Back", &p, 32.0).clicked() {
                                self.state.navigate_back(false);
                            }
                            ui.label(egui::RichText::new(format!("{} · Kitchen Display", bhojantra_core::brand::OUTLET_APP_NAME)).font(theme::bold_font(15.0)).color(p.ink));
                        });
                    });
                egui::CentralPanel::default()
                    .frame(Frame::new().fill(p.paper).inner_margin(Margin::same(18)))
                    .show(ui, |ui| {
                        paint_ambient_backdrop(ui.painter(), ui.max_rect(), &p);
                        ScrollArea::vertical()
                            .id_salt("kitchen_only_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                views::kds::render(ui, &mut self.state, &p);
                            });
                    });
            }
            draw_toasts(&ctx, &self.state.toasts, &p);
            return;
        }

        if !self.state.authenticated {
            #[cfg(not(target_os = "android"))]
            {
                shell::boot_login::render_login_screen(ui, &mut self.state);
                draw_toasts(&ctx, &self.state.toasts, &p);
                return;
            }
            #[cfg(target_os = "android")]
            {
                views::auth::render_auth_screen(ui, &mut self.state, &p);
                draw_toasts(&ctx, &self.state.toasts, &p);
                return;
            }
        }

        // ── Dedicated Attendance App (Mobile App 3)
        if self.state.app_profile == bhojantra_core::app_suite::AppProfile::AttendanceMobile {
            views::attendance_app::render(ui, &mut self.state, &p);
            draw_toasts(&ctx, &self.state.toasts, &p);
            return;
        }

        // ── Desktop Shell (macOS & Windows only; Classic UI behind toggle)
        #[cfg(not(target_os = "android"))]
        {
            shell::notifications::remember_ctx(&ctx);
            shell::notifications::sync_from_state_orders(&self.state);
            if shell::render(ui, &mut self.state) {
                return;
            }
        }

        let is_finance = self.state.active_section == NavSection::Finance;
        let panel_margin = if is_finance {
            if compact { 16 } else { 32 }
        } else if compact {
            12
        } else {
            20
        };
        if !compact {
            render_left_rail(ui, &mut self.state, &p);
        }
        render_top_bar(ui, &mut self.state, &p, compact);
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.paper).inner_margin(Margin::same(panel_margin)))
            .show(ui, |ui| {
                paint_ambient_backdrop(ui.painter(), ui.max_rect(), &p);

                ScrollArea::vertical()
                    .id_salt(("main_scroll", compact_founder, self.state.founder_hub.founder_home_open, crate::layout::using_founder_sidebar(&self.state), self.state.founder_hub.active_tool, self.state.active_section))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let reduced = self.state.settings.reduced_motion;
                        let route_key = format!(
                            "{}:{}:{}:{:?}:{:?}",
                            compact_founder,
                            self.state.founder_hub.founder_home_open,
                            crate::layout::using_founder_sidebar(&self.state),
                            self.state.founder_hub.active_tool,
                            self.state.active_section
                        );
                        let (_prog, y_off, alpha) =
                            motion::view_transition(&ctx, "main_content", &route_key, 0.24, reduced);
                        motion::reset_stagger_if_changed(&ctx, "founder_grid", &route_key);
                        if y_off > 0.2 {
                            ui.add_space(y_off);
                        }
                        if alpha < 0.999 {
                            ui.multiply_opacity(alpha);
                        }

                        if compact_founder && self.state.founder_hub.founder_home_open {
                            views::founder_tools::render_mobile_home_grid(ui, &mut self.state, &p);
                        } else if crate::layout::using_founder_sidebar(&self.state) {
                            views::founder_tools::render(ui, &mut self.state, &p);
                        } else {
                        match self.state.active_section {
                            NavSection::Dashboard => views::dashboard::render(ui, &mut self.state, &p),
                            NavSection::Pos => views::pos::render(ui, &mut self.state, &p),
                            NavSection::KitchenKds => views::kds::render(ui, &mut self.state, &p),
                            NavSection::Orders => views::orders::render(ui, &mut self.state, &p),
                            NavSection::TablesRooms => views::tables::render(ui, &mut self.state, &p),
                            NavSection::Catalog => views::catalog::render(ui, &mut self.state, &p),
                            NavSection::Inventory => views::inventory::render(ui, &mut self.state, &p),
                            NavSection::OpsTasks => views::ops::render(ui, &mut self.state, &p),
                            NavSection::Cashbook => views::cashbook::render(ui, &mut self.state, &p),
                            NavSection::Finance => views::finance::render(ui, &mut self.state, &p),
                            NavSection::Franchise => views::franchise::render(ui, &mut self.state, &p),
                            NavSection::Reports => views::reports::render(ui, &mut self.state, &p),
                            NavSection::HrPayroll => views::hr::render(ui, &mut self.state, &p),
                            NavSection::StaffPortal => views::staff::render(ui, &mut self.state, &p),
                            NavSection::Comms => views::comms::render(ui, &mut self.state, &p),
                            NavSection::Settings => views::settings::render(ui, &mut self.state, &p),
                        }
                        }
                        ui.add_space(24.0);
                    });
            });

        if self.state.show_onboarding_wizard {
            views::onboarding::render_onboarding_wizard(&ctx, &mut self.state, &p);
        }
        if self.state.screen_locked {
            views::auth::render_lock_overlay(&ctx, &mut self.state, &p);
        }
        draw_toasts(&ctx, &self.state.toasts, &p);
        #[cfg(not(target_os = "android"))]
        {
            let sc = shell::ShellColors::for_mode(self.state.theme);
            let _ = shell::notifications::render_banners(&ctx, ctx.content_rect(), None, &sc, None, 0.70, 0.0, false);
        }
        motion::paint_pointer_trail(&ctx, p.coral, self.state.settings.reduced_motion);
        motion::draw_theme_crossfade(&ctx, self.state.theme == bhojantra_core::ThemeMode::Dark, self.state.settings.reduced_motion);
    }
}

impl eframe::App for BhojantraApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw_frame(ui);
    }
}
