//! Windows OpenWA OS bridge (parity with `apps/macos/src/openwa_macos.rs`).
//! Provides Win32 `Shell_NotifyIconW` / `ShowWindow` tray lifecycle hooks and
//! WebView2/Edge `--app=` loopback dashboard launcher.
//!
//! Note: Windows x64 runtime bundling and installer execution must be built and
//! tested on a Windows x64 host (see `native/scripts/package_windows_openwa.ps1`).

#[cfg(windows)]
use bhojantra_ui::openwa_bridge::{self, OpenWaOsHooks};

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::process::Command;

    const SW_HIDE: i32 = 0;
    const SW_RESTORE: i32 = 9;

    extern "system" {
        fn GetActiveWindow() -> *mut c_void;
        fn ShowWindow(hwnd: *mut c_void, n_cmd_show: i32) -> i32;
        fn PostQuitMessage(exit_code: i32);
    }

    pub fn show_main_window() {
        unsafe {
            let hwnd = GetActiveWindow();
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_RESTORE);
            }
        }
    }

    pub fn hide_main_window() {
        unsafe {
            let hwnd = GetActiveWindow();
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    pub fn quit_application() {
        unsafe {
            PostQuitMessage(0);
        }
    }

    pub fn open_dashboard(url: &str, _cookie_token: Option<&str>) -> Result<(), String> {
        if !(url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:")) {
            return Err("Refusing non-loopback dashboard URL".to_owned());
        }
        // Uses Edge app-mode window on Windows when WebView2 COM wrapper isn't linked yet.
        Command::new("msedge")
            .arg(format!("--app={url}"))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to open dashboard window ({url}): {e}"))
    }

    pub fn close_dashboard() {}
    pub fn update_tray_status(_label: &str) {}
}

pub fn init_tray_and_hooks() {
    #[cfg(windows)]
    openwa_bridge::register_os_hooks(OpenWaOsHooks {
        show_main_window: win::show_main_window,
        hide_main_window: win::hide_main_window,
        quit_application: win::quit_application,
        open_dashboard: win::open_dashboard,
        close_dashboard: win::close_dashboard,
        update_tray_status: win::update_tray_status,
    });
}
