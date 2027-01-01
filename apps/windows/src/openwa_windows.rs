//! Pure-Rust Windows OpenWA OS bridge (parity with `apps/macos/src/openwa_macos.rs`).
//! Provides:
//! - Real Win32 `Shell_NotifyIconW` system tray icon ("CWC WA") with right-click menu:
//!   Show Campus wali coffee / Open WhatsApp Panel / Restart OpenWA Engine / Quit (Stops OpenWA)
//! - Saved main-window `HWND` so `show_main_window()` reliably restores a hidden window
//! - Live tooltip updates (`update_tray_status`)
//! - `SetConsoleCtrlHandler` + `atexit` shutdown cleanup stopping OpenWA cleanly
//! - Tracked loopback Edge/Chrome `--app=` dashboard window (`close_dashboard()` terminates it)
//!
//! Note: Windows OpenWA Node 22 + Python 3.12 runtime bundling must be staged on Windows x64
//! via `scripts/package_windows_openwa.ps1`. Cookie auto-sign-in inside an embedded window
//! requires WebView2 COM (not linked yet); Edge/Chrome opens the loopback dashboard directly.

#[cfg(windows)]
mod win {
    use bhojantra_ui::openwa_bridge::{self, OpenWaOsHooks};
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;
    use std::process::{Child, Command};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    type HWND = *mut c_void;
    type HINSTANCE = *mut c_void;
    type HICON = *mut c_void;
    type HMENU = *mut c_void;
    type BOOL = i32;
    type UINT = u32;
    type DWORD = u32;
    type WPARAM = usize;
    type LPARAM = isize;
    type LRESULT = isize;

    const SW_HIDE: i32 = 0;
    const SW_RESTORE: i32 = 9;
    const WM_DESTROY: UINT = 0x0002;
    const WM_COMMAND: UINT = 0x0111;
    const WM_RBUTTONUP: UINT = 0x0205;
    const WM_LBUTTONDBLCLK: UINT = 0x0203;
    const WM_APP_TRAY: UINT = 0x8001;
    const WM_CLOSE: UINT = 0x0010;

    const NIM_ADD: DWORD = 0x0000_0000;
    const NIM_MODIFY: DWORD = 0x0000_0001;
    const NIM_DELETE: DWORD = 0x0000_0002;
    const NIF_MESSAGE: UINT = 0x0000_0001;
    const NIF_ICON: UINT = 0x0000_0002;
    const NIF_TIP: UINT = 0x0000_0004;

    const MF_STRING: UINT = 0x0000_0000;
    const MF_SEPARATOR: UINT = 0x0000_0800;
    const TPM_BOTTOMALIGN: UINT = 0x0020;
    const TPM_LEFTALIGN: UINT = 0x0000;
    const TPM_RIGHTBUTTON: UINT = 0x0002;

    const IDI_APPLICATION: usize = 32512;
    const TRAY_UID: UINT = 101;
    const ID_SHOW: usize = 1001;
    const ID_PANEL: usize = 1002;
    const ID_RESTART: usize = 1003;
    const ID_QUIT: usize = 1004;

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct MSG {
        hwnd: HWND,
        message: UINT,
        w_param: WPARAM,
        l_param: LPARAM,
        time: DWORD,
        pt: POINT,
        l_private: DWORD,
    }

    #[repr(C)]
    struct WNDCLASSW {
        style: UINT,
        lpfn_wnd_proc: extern "system" fn(HWND, UINT, WPARAM, LPARAM) -> LRESULT,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: HINSTANCE,
        h_icon: HICON,
        h_cursor: *mut c_void,
        hbr_background: *mut c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[repr(C)]
    struct NOTIFYICONDATAW {
        cb_size: DWORD,
        hwnd: HWND,
        u_id: UINT,
        u_flags: UINT,
        u_callback_message: UINT,
        h_icon: HICON,
        sz_tip: [u16; 128],
        dw_state: DWORD,
        dw_state_mask: DWORD,
        sz_info: [u16; 256],
        u_timeout_or_version: UINT,
        sz_info_title: [u16; 64],
        dw_info_flags: DWORD,
        guid_item: [u8; 16],
        h_balloon_icon: HICON,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetActiveWindow() -> HWND;
        fn GetForegroundWindow() -> HWND;
        fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut DWORD) -> DWORD;
        fn IsWindow(hwnd: HWND) -> BOOL;
        fn ShowWindow(hwnd: HWND, n_cmd_show: i32) -> BOOL;
        fn SetForegroundWindow(hwnd: HWND) -> BOOL;
        fn PostMessageW(hwnd: HWND, msg: UINT, w_param: WPARAM, l_param: LPARAM) -> BOOL;
        fn RegisterClassW(wc: *const WNDCLASSW) -> u16;
        fn CreateWindowExW(
            ex_style: DWORD,
            class_name: *const u16,
            window_name: *const u16,
            style: DWORD,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: HWND,
            menu: HMENU,
            instance: HINSTANCE,
            param: *mut c_void,
        ) -> HWND;
        fn DefWindowProcW(hwnd: HWND, msg: UINT, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
        fn GetMessageW(msg: *mut MSG, hwnd: HWND, min: UINT, max: UINT) -> BOOL;
        fn TranslateMessage(msg: *const MSG) -> BOOL;
        fn DispatchMessageW(msg: *const MSG) -> LRESULT;
        fn PostQuitMessage(exit_code: i32);
        fn LoadIconW(instance: HINSTANCE, icon_name: *const u16) -> HICON;
        fn CreatePopupMenu() -> HMENU;
        fn AppendMenuW(menu: HMENU, flags: UINT, id: usize, item: *const u16) -> BOOL;
        fn DestroyMenu(menu: HMENU) -> BOOL;
        fn TrackPopupMenu(menu: HMENU, flags: UINT, x: i32, y: i32, reserved: i32, hwnd: HWND, rect: *const c_void) -> BOOL;
        fn GetCursorPos(pt: *mut POINT) -> BOOL;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(message: DWORD, data: *mut NOTIFYICONDATAW) -> BOOL;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
        fn GetCurrentProcessId() -> DWORD;
        fn SetConsoleCtrlHandler(handler: Option<extern "system" fn(DWORD) -> BOOL>, add: BOOL) -> BOOL;
    }

    extern "C" {
        fn atexit(cb: extern "C" fn()) -> i32;
    }

    static MAIN_HWND: AtomicUsize = AtomicUsize::new(0);
    static TRAY_HWND: AtomicUsize = AtomicUsize::new(0);
    static TRAY_INITIALIZED: AtomicBool = AtomicBool::new(false);
    static DASH_CHILD: OnceLock<Mutex<Option<Child>>> = OnceLock::new();

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn copy_tip(dst: &mut [u16; 128], text: &str) {
        dst.fill(0);
        for (i, unit) in text.encode_utf16().take(127).enumerate() {
            dst[i] = unit;
        }
    }

    fn owned_by_self(hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        unsafe {
            if IsWindow(hwnd) == 0 {
                return false;
            }
            let mut pid: DWORD = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            pid == GetCurrentProcessId()
        }
    }

    pub fn capture_current_window_hwnd() {
        unsafe {
            let fg = GetActiveWindow();
            let cand = if !fg.is_null() { fg } else { GetForegroundWindow() };
            if owned_by_self(cand) && cand as usize != TRAY_HWND.load(Ordering::Relaxed) {
                MAIN_HWND.store(cand as usize, Ordering::Relaxed);
            }
        }
    }

    pub fn main_hwnd() -> HWND {
        let h = MAIN_HWND.load(Ordering::Relaxed) as HWND;
        if owned_by_self(h) { h } else { ptr::null_mut() }
    }

    extern "C" fn on_process_atexit() {
        remove_tray_icon();
        openwa_bridge::stop_openwa_sync();
    }

    extern "system" fn on_console_ctrl(_ctrl_type: DWORD) -> BOOL {
        remove_tray_icon();
        openwa_bridge::request_quit_with_openwa_stop();
        1
    }

    fn install_shutdown_handlers() {
        unsafe {
            let _ = atexit(on_process_atexit);
            let _ = SetConsoleCtrlHandler(Some(on_console_ctrl), 1);
        }
    }

    fn remove_tray_icon() {
        let th = TRAY_HWND.load(Ordering::Relaxed) as HWND;
        if th.is_null() {
            return;
        }
        unsafe {
            let mut nid: NOTIFYICONDATAW = core::mem::zeroed();
            nid.cb_size = core::mem::size_of::<NOTIFYICONDATAW>() as DWORD;
            nid.hwnd = th;
            nid.u_id = TRAY_UID;
            let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
        }
    }

    pub fn show_main_window() {
        unsafe {
            let hwnd = main_hwnd();
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
        }
    }

    pub fn hide_main_window() {
        unsafe {
            let hwnd = main_hwnd();
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    pub fn quit_application() {
        remove_tray_icon();
        close_dashboard();
        unsafe {
            let mh = main_hwnd();
            if !mh.is_null() {
                let _ = PostMessageW(mh, WM_CLOSE, 0, 0);
            } else {
                PostQuitMessage(0);
            }
        }
        std::process::exit(0);
    }

    pub fn open_dashboard(url: &str, _cookie_token: Option<&str>) -> Result<(), String> {
        if !(url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:")) {
            return Err("Refusing to open non-loopback dashboard URL".to_owned());
        }
        close_dashboard();
        let app_arg = format!("--app={url}");
        let child = Command::new("msedge")
            .arg(&app_arg)
            .spawn()
            .or_else(|_| Command::new("chrome").arg(&app_arg).spawn())
            .or_else(|_| {
                use std::os::windows::process::CommandExt;
                Command::new("cmd")
                    .args(["/C", "start", "", url])
                    .creation_flags(0x0800_0000)
                    .spawn()
            })
            .map_err(|e| format!("Failed to open dashboard window ({url}): {e}"))?;
        let slot = DASH_CHILD.get_or_init(|| Mutex::new(None));
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
        Ok(())
    }

    pub fn close_dashboard() {
        if let Some(slot) = DASH_CHILD.get() {
            if let Some(mut ch) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = ch.kill();
                let _ = ch.wait();
            }
        }
    }

    pub fn update_tray_status(label: &str) {
        let th = TRAY_HWND.load(Ordering::Relaxed) as HWND;
        if th.is_null() {
            return;
        }
        unsafe {
            let mut nid: NOTIFYICONDATAW = core::mem::zeroed();
            nid.cb_size = core::mem::size_of::<NOTIFYICONDATAW>() as DWORD;
            nid.hwnd = th;
            nid.u_id = TRAY_UID;
            nid.u_flags = NIF_TIP;
            copy_tip(&mut nid.sz_tip, label);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
        }
    }

    extern "system" fn tray_wnd_proc(hwnd: HWND, msg: UINT, w_param: WPARAM, l_param: LPARAM) -> LRESULT {
        match msg {
            WM_APP_TRAY => {
                let ev = (l_param & 0xffff) as UINT;
                if ev == WM_LBUTTONDBLCLK {
                    show_main_window();
                } else if ev == WM_RBUTTONUP {
                    unsafe {
                        let menu = CreatePopupMenu();
                        if !menu.is_null() {
                            AppendMenuW(menu, MF_STRING, ID_SHOW, wide("Show Campus wali coffee").as_ptr());
                            AppendMenuW(menu, MF_STRING, ID_PANEL, wide("Open WhatsApp Panel").as_ptr());
                            AppendMenuW(menu, MF_STRING, ID_RESTART, wide("Restart OpenWA Engine").as_ptr());
                            AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
                            AppendMenuW(menu, MF_STRING, ID_QUIT, wide("Quit (Stops OpenWA)").as_ptr());
                            let mut pt = POINT::default();
                            GetCursorPos(&mut pt);
                            SetForegroundWindow(hwnd);
                            TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, ptr::null());
                            DestroyMenu(menu);
                        }
                    }
                }
                0
            }
            WM_COMMAND => {
                match w_param & 0xffff {
                    ID_SHOW => show_main_window(),
                    ID_PANEL => openwa_bridge::request_open_whatsapp_panel(),
                    ID_RESTART => openwa_bridge::restart_openwa(false),
                    ID_QUIT => openwa_bridge::request_quit_with_openwa_stop(),
                    _ => {}
                }
                0
            }
            WM_DESTROY => {
                remove_tray_icon();
                unsafe { PostQuitMessage(0) };
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) },
        }
    }

    fn spawn_tray_thread() {
        std::thread::spawn(|| unsafe {
            let hinst = GetModuleHandleW(ptr::null());
            let cls_name = wide("BhojantraOpenWaTrayWin");
            let wc = WNDCLASSW {
                style: 0,
                lpfn_wnd_proc: tray_wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: ptr::null_mut(),
                h_cursor: ptr::null_mut(),
                hbr_background: ptr::null_mut(),
                lpsz_menu_name: ptr::null(),
                lpsz_class_name: cls_name.as_ptr(),
            };
            let _ = RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                0,
                cls_name.as_ptr(),
                wide("CWC WA Tray").as_ptr(),
                0,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null_mut(),
            );
            if hwnd.is_null() {
                return;
            }
            TRAY_HWND.store(hwnd as usize, Ordering::Relaxed);

            // Load embedded icon resource ID 1 from app.rc, fallback to IDI_APPLICATION.
            let mut icon = LoadIconW(hinst, 1usize as *const u16);
            if icon.is_null() {
                icon = LoadIconW(ptr::null_mut(), IDI_APPLICATION as *const u16);
            }

            let mut nid: NOTIFYICONDATAW = core::mem::zeroed();
            nid.cb_size = core::mem::size_of::<NOTIFYICONDATAW>() as DWORD;
            nid.hwnd = hwnd;
            nid.u_id = TRAY_UID;
            nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.u_callback_message = WM_APP_TRAY;
            nid.h_icon = icon;
            copy_tip(&mut nid.sz_tip, "Campus wali coffee - OpenWA WhatsApp");
            let _ = Shell_NotifyIconW(NIM_ADD, &mut nid);

            let mut msg: MSG = core::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
    }

    pub fn init_tray_and_hooks() {
        if TRAY_INITIALIZED.swap(true, Ordering::SeqCst) {
            return;
        }
        install_shutdown_handlers();
        spawn_tray_thread();
        openwa_bridge::register_os_hooks(OpenWaOsHooks {
            show_main_window,
            hide_main_window,
            quit_application,
            open_dashboard,
            close_dashboard,
            update_tray_status,
        });
    }
}

#[cfg(windows)]
pub use win::{capture_current_window_hwnd, init_tray_and_hooks, main_hwnd};

#[cfg(not(windows))]
pub fn capture_current_window_hwnd() {}

#[cfg(not(windows))]
pub fn init_tray_and_hooks() {}
