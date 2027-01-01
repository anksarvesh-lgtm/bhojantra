//! Native Windows entrypoint for BHOJANTRA (wgpu DX12 / Vulkan backend).
//! Supports `BHOJANTRA_APP_PROFILE` env var or `--app management|employee|kitchen`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod kiosk_win32;
mod openwa_windows;

use bhojantra_core::app_suite::AppProfile;
use bhojantra_core::{brand, AppState};
use bhojantra_ui::BhojantraApp;

struct WindowsHostApp {
    inner: BhojantraApp,
}

impl eframe::App for WindowsHostApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.inner.draw_frame(ui);
    }
}

impl Drop for WindowsHostApp {
    fn drop(&mut self) {
        bhojantra_ui::openwa_bridge::stop_openwa_sync();
        #[cfg(windows)]
        if self.inner.state.kiosk_cfg.active && self.inner.state.kiosk_cfg.auto_restore_on_exit {
            let _ = kiosk_win32::restore(&self.inner.state.kiosk_cfg);
        }
    }
}

fn build_state() -> AppState {
    let mut state = AppState::new();
    if let Ok(env_p) = std::env::var("BHOJANTRA_APP_PROFILE") {
        if let Some(prof) = AppProfile::from_slug(&env_p) {
            state.apply_app_profile(prof);
        }
    }
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--app" {
            if let Some(slug) = args.next() {
                if let Some(prof) = AppProfile::from_slug(&slug) {
                    state.apply_app_profile(prof);
                }
            }
        }
    }
    state
}

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    {
        kiosk_win32::auto_restore_if_leftover();
        bhojantra_ui::kiosk_bridge::register_kiosk_hooks(kiosk_win32::hooks());
    }
    #[allow(unused_mut)]
    let mut state = build_state();
    #[cfg(windows)]
    {
        kiosk_win32::auto_restore_if_leftover();
        state.kiosk_status = kiosk_win32::hooks().probe.clone()(&state.kiosk_cfg);
    }
    openwa_windows::init_tray_and_hooks();
    if std::env::var("BHOJANTRA_DISABLE_OPENWA_AUTOSTART").as_deref() != Ok("1") {
        bhojantra_ui::openwa_bridge::start_once_in_background();
    }
    let title = format!("{} — Windows", state.app_profile.display_name());
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([360.0, 620.0]);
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
        Box::new(|_cc| Ok(Box::new(WindowsHostApp { inner: BhojantraApp::new(state) }))),
    )
}
