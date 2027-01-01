//! Native Windows entrypoint for BHOJANTRA (wgpu DX12 / Vulkan backend).
//! Full feature & CLI parity with `apps/macos/src/main.rs`:
//! supports `--app`, `--kitchen-url`, `--theme light|dark`, `--view <name>`,
//! `--pin-modal`, `--onboarding`, `--onboarding-step`, `--shell`, `--classic`,
//! `--notif-center`, `--control-center`, `--drawer`, `--drawer-search`,
//! `--wallpaper`, `--test-notification`, `--shell-open`, `--size WxH`,
//! and `--snapshot <file.png>` for single-shot deterministic screenshot QA.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod kiosk_win32;
mod openwa_windows;

use bhojantra_core::{brand, AppState, NavSection, ThemeMode};
use bhojantra_ui::BhojantraApp;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct WindowsHostApp {
    inner: BhojantraApp,
    snapshot_path: Option<PathBuf>,
    wait_frames: u8,
    requested: bool,
    done_flag: Arc<Mutex<bool>>,
    last_autosave: std::time::Instant,
}

impl Drop for WindowsHostApp {
    fn drop(&mut self) {
        if self.snapshot_path.is_none()
            && std::env::var("BHOJANTRA_DISABLE_STATE_PERSIST").as_deref() != Ok("1")
        {
            let _ = self.inner.state.save_persisted_state();
        }
        bhojantra_ui::openwa_bridge::stop_openwa_sync();
        #[cfg(windows)]
        if self.inner.state.kiosk_cfg.active && self.inner.state.kiosk_cfg.auto_restore_on_exit {
            let _ = kiosk_win32::restore(&self.inner.state.kiosk_cfg);
        }
    }
}

impl eframe::App for WindowsHostApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        openwa_windows::capture_current_window_hwnd();
        let ctx = ui.ctx().clone();
        if let Ok(done) = self.done_flag.lock() {
            if *done {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
        }
        let t0 = std::time::Instant::now();
        self.inner.draw_frame(ui);
        if self.snapshot_path.is_none()
            && std::env::var("BHOJANTRA_DISABLE_STATE_PERSIST").as_deref() != Ok("1")
            && self.last_autosave.elapsed() >= std::time::Duration::from_secs(20)
        {
            let _ = self.inner.state.save_persisted_state();
            self.last_autosave = std::time::Instant::now();
        }
        if std::env::var("BHOJANTRA_BENCH_SHELL").as_deref() == Ok("1") && self.wait_frames <= 10 {
            eprintln!("FRAME {} DRAW_MS={:.3}", self.wait_frames, t0.elapsed().as_secs_f64() * 1000.0);
        }
        if let Some(out_path) = self.snapshot_path.clone() {
            if !self.requested {
                self.wait_frames += 1;
                ctx.request_repaint();
                if self.wait_frames >= 8 {
                    self.requested = true;
                    let done_flag = self.done_flag.clone();
                    let ctx_cb = ctx.clone();
                    ctx.request_screenshot(move |img| {
                        let res = img.resolution();
                        let (w, h) = (res[0] as u32, res[1] as u32);
                        let mut buf = Vec::with_capacity((w * h * 4) as usize);
                        for c in img.pixels() {
                            buf.extend_from_slice(&c.to_srgba_unmultiplied());
                        }
                        if let Some(rgba) = image::RgbaImage::from_raw(w, h, buf) {
                            let _ = rgba.save(&out_path);
                            eprintln!("SAVED {} ({}x{})", out_path.display(), w, h);
                        }
                        *done_flag.lock().unwrap_or_else(|e| e.into_inner()) = true;
                        ctx_cb.request_repaint();
                    });
                }
            } else {
                ctx.request_repaint();
            }
        }
    }
}

fn parse_launch() -> (AppState, Option<PathBuf>, [f32; 2]) {
    let mut state = AppState::new();
    let is_snapshot = std::env::args().any(|a| a == "--snapshot");
    if !is_snapshot && std::env::var("BHOJANTRA_DISABLE_STATE_PERSIST").as_deref() != Ok("1") {
        let _ = state.load_persisted_state();
    }
    if let Ok(env_p) = std::env::var("BHOJANTRA_APP_PROFILE") {
        if let Some(prof) = bhojantra_core::app_suite::AppProfile::from_slug(&env_p) {
            state.apply_app_profile(prof);
        }
    }
    let mut snapshot_path = None;
    let mut size = [1360.0f32, 860.0f32];
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--app" => {
                if let Some(slug) = args.next() {
                    if let Some(prof) = bhojantra_core::app_suite::AppProfile::from_slug(&slug) {
                        state.apply_app_profile(prof);
                    }
                }
            }
            "--kitchen-url" => {
                if let Some(url) = args.next() {
                    state.kitchen_url_input = url;
                    state.submit_kitchen_url();
                }
            }
            "--theme" => {
                if let Some(t) = args.next() {
                    if t.eq_ignore_ascii_case("light") {
                        state.theme = ThemeMode::Light;
                    }
                }
            }
            "--view" => {
                if let Some(v) = args.next() {
                    state.active_section = match v.to_lowercase().as_str() {
                        "auth" => {
                            state.authenticated = false;
                            NavSection::Dashboard
                        }
                        "lock" => {
                            state.screen_locked = true;
                            NavSection::Dashboard
                        }
                        "pos" => {
                            state.founder_hub.show_founder_sidebar = false;
                            NavSection::Pos
                        }
                        "kds" => NavSection::KitchenKds,
                        "orders" => NavSection::Orders,
                        "cash" | "cashbook" => NavSection::Cashbook,
                        "tables" => NavSection::TablesRooms,
                        "catalog" | "menu" => {
                            state.founder_hub.show_founder_sidebar = false;
                            NavSection::Catalog
                        }
                        "inventory" | "stock" => NavSection::Inventory,
                        "ops" | "approvals" => NavSection::OpsTasks,
                        "finance" | "pnl" => NavSection::Finance,
                        "franchise" => NavSection::Franchise,
                        "hr" | "payroll" => NavSection::HrPayroll,
                        "comms" | "sync" => {
                            state.founder_hub.show_founder_sidebar = false;
                            NavSection::Comms
                        }
                        "reports" => NavSection::Reports,
                        "staff" => NavSection::StaffPortal,
                        "kiosk" => {
                            state.founder_hub.show_founder_sidebar = false;
                            state.settings_tab = bhojantra_core::state::SettingsTab::Kiosk;
                            NavSection::Settings
                        }
                        "services" => {
                            state.founder_hub.show_founder_sidebar = false;
                            state.settings_tab = bhojantra_core::state::SettingsTab::ServiceHub;
                            NavSection::Settings
                        }
                        "settings" => {
                            state.founder_hub.show_founder_sidebar = false;
                            NavSection::Settings
                        }
                        _ => NavSection::Dashboard,
                    };
                }
            }
            "--pin-modal" => {
                state.active_section = NavSection::TablesRooms;
                state.selected_table_id = Some(1);
                state.show_table_pin_modal = true;
            }
            "--onboarding" => {
                state.show_onboarding_wizard = true;
                state.onboarding_step = 0;
            }
            "--onboarding-step" => {
                state.show_onboarding_wizard = true;
                if let Some(st) = args.next() {
                    state.onboarding_step = st.parse::<u8>().unwrap_or(0).min(2);
                }
            }
            "--shell" => {
                std::env::set_var("BHOJANTRA_DESKTOP_SHELL", "1");
            }
            "--classic" => {
                // Desktop shell is enforced on desktop; flag kept as a no-op for CLI compatibility.
            }
            "--notif-center" => {
                std::env::set_var("BHOJANTRA_DESKTOP_SHELL", "1");
                std::env::set_var("BHOJANTRA_OPEN_NOTIF_CENTER", "1");
            }
            "--control-center" => {
                std::env::set_var("BHOJANTRA_DESKTOP_SHELL", "1");
                std::env::set_var("BHOJANTRA_OPEN_CONTROL_CENTER", "1");
            }
            "--drawer" => {
                std::env::set_var("BHOJANTRA_DESKTOP_SHELL", "1");
                std::env::set_var("BHOJANTRA_OPEN_DRAWER", "1");
            }
            "--drawer-search" => {
                std::env::set_var("BHOJANTRA_DESKTOP_SHELL", "1");
                std::env::set_var("BHOJANTRA_OPEN_DRAWER", "1");
                if let Some(q) = args.next() {
                    std::env::set_var("BHOJANTRA_DRAWER_SEARCH", q);
                }
            }
            "--wallpaper" => {
                if let Some(wm) = args.next() {
                    std::env::set_var("BHOJANTRA_WALLPAPER", wm);
                }
            }
            "--test-notification" => {
                bhojantra_ui::shell::notifications::push_order_notification(
                    "WhatsApp",
                    "whatsapp",
                    "New Order · #QR-104",
                    "Rahul (+91 98765 43210) · 2 items · ₹260.00",
                    "bills",
                );
                bhojantra_ui::shell::notifications::push_order_notification(
                    "POS",
                    "pos",
                    "New Order · #BJ-089",
                    "Walk-in · Cold Coffee, Veg Puff · ₹195.00",
                    "kitchen",
                );
            }
            "--shell-open" => {
                if let Some(list) = args.next() {
                    std::env::set_var("BHOJANTRA_SHELL_OPEN", list);
                }
            }
            "--size" => {
                if let Some(s) = args.next() {
                    if let Some((w, h)) = s.split_once('x') {
                        if let (Ok(wf), Ok(hf)) = (w.parse::<f32>(), h.parse::<f32>()) {
                            size = [wf, hf];
                        }
                    }
                }
            }
            "--snapshot" => {
                if let Some(p) = args.next() {
                    snapshot_path = Some(PathBuf::from(p));
                }
            }
            _ => {}
        }
    }
    (state, snapshot_path, size)
}

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    {
        kiosk_win32::auto_restore_if_leftover();
        bhojantra_ui::kiosk_bridge::register_kiosk_hooks(kiosk_win32::hooks());
    }

    #[allow(unused_mut)]
    let (mut initial, snapshot_path, size) = parse_launch();
    #[cfg(windows)]
    {
        initial.kiosk_status = kiosk_win32::hooks().probe.clone()(&initial.kiosk_cfg);
    }
    if snapshot_path.is_none() {
        openwa_windows::init_tray_and_hooks();
        if std::env::var("BHOJANTRA_DISABLE_OPENWA_AUTOSTART").as_deref() != Ok("1") {
            bhojantra_ui::openwa_bridge::start_once_in_background();
        }
    }
    if let Some(parent) = snapshot_path.as_ref().and_then(|p| p.parent()) {
        let _ = std::fs::create_dir_all(parent);
    }
    let title = format!("{} — Windows", initial.app_profile.display_name());
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(title)
        .with_decorations(false)
        .with_inner_size(size)
        .with_min_inner_size([640.0, 480.0]);
    if let Some(icon) = bhojantra_ui::widgets::window_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        brand::APP_NAME,
        options,
        Box::new(move |_cc| {
            Ok(Box::new(WindowsHostApp {
                inner: BhojantraApp::new(initial),
                snapshot_path,
                wait_frames: 0,
                requested: false,
                done_flag: Arc::new(Mutex::new(false)),
                last_autosave: std::time::Instant::now(),
            }))
        }),
    )
}
