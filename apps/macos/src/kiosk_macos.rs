//! Pure-Rust macOS Kiosk Lockdown binding using the Objective-C C runtime ABI
//! (zero Swift / Objective-C source files).
//!
//! Binds:
//! - `NSApplication.sharedApplication.presentationOptions` (HideDock, HideMenuBar,
//!   DisableAppleMenu, DisableProcessSwitching / Cmd+Tab, DisableForceQuit,
//!   DisableSessionTermination, DisableHideApplication / Cmd+H, FullScreen)
//! - `NSWindow.sharingType` (`NSWindowSharingNone` when `block_screen_capture` is on)
//! - `NSScreen.screens.count` (display count monitoring matching SEB `DisplayMonitor`)
//! - `ps -Ao comm=` (read-only forbidden-process audit matching SEB `ApplicationMonitor`)
//! - Atomic backup JSON in `~/Library/Application Support/CampusWaliCoffee/kiosk_backup.json`
//!   with automatic crash recovery on startup and clean restore on exit/Drop.

use bhojantra_core::kiosk_lockdown::{KioskBackupSnapshot, KioskPlatformStatus, KioskPolicyConfig};
use bhojantra_ui::kiosk_bridge::KioskPlatformHooks;
use std::ffi::{c_char, c_void, CString};
use std::path::PathBuf;
use std::process::Command;

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_msgSend();
}

// NSApplicationPresentationOptions bitflags (Apple AppKit ABI)
const PRES_HIDE_DOCK: u64 = 1 << 1;
const PRES_HIDE_MENU_BAR: u64 = 1 << 3;
const PRES_DISABLE_APPLE_MENU: u64 = 1 << 4;
const PRES_DISABLE_PROCESS_SWITCHING: u64 = 1 << 5;
const PRES_DISABLE_FORCE_QUIT: u64 = 1 << 6;
const PRES_DISABLE_SESSION_TERM: u64 = 1 << 7;
const PRES_DISABLE_HIDE_APP: u64 = 1 << 8;
const PRES_FULL_SCREEN: u64 = 1 << 10;

fn backup_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home)
        .join("Library/Application Support/CampusWaliCoffee")
        .join("kiosk_backup.json")
}

#[inline]
unsafe fn msg0_ptr(obj: *mut c_void, sel: *mut c_void) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel)
}

#[inline]
unsafe fn msg0_u64(obj: *mut c_void, sel: *mut c_void) -> u64 {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> u64 =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel)
}

#[inline]
unsafe fn msg1_void_u64(obj: *mut c_void, sel: *mut c_void, val: u64) {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, u64) =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel, val);
}

#[inline]
unsafe fn msg1_ptr_u64(obj: *mut c_void, sel: *mut c_void, idx: u64) -> *mut c_void {
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, u64) -> *mut c_void =
        std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel, idx)
}

unsafe fn class_sel(cls: &str, sel: &str) -> (*mut c_void, *mut c_void) {
    let c = CString::new(cls).unwrap();
    let s = CString::new(sel).unwrap();
    (objc_getClass(c.as_ptr()), sel_registerName(s.as_ptr()))
}

fn shared_app() -> *mut c_void {
    unsafe {
        let (cls, sel) = class_sel("NSApplication", "sharedApplication");
        if cls.is_null() {
            return std::ptr::null_mut();
        }
        msg0_ptr(cls, sel)
    }
}

fn current_presentation_options() -> u64 {
    let app = shared_app();
    if app.is_null() {
        return 0;
    }
    unsafe {
        let s = CString::new("presentationOptions").unwrap();
        msg0_u64(app, sel_registerName(s.as_ptr()))
    }
}

fn set_presentation_options(opts: u64) -> bool {
    let app = shared_app();
    if app.is_null() {
        return false;
    }
    unsafe {
        let s = CString::new("setPresentationOptions:").unwrap();
        msg1_void_u64(app, sel_registerName(s.as_ptr()), opts);
        true
    }
}

fn set_windows_sharing_type(allow_capture: bool) -> usize {
    let app = shared_app();
    if app.is_null() {
        return 0;
    }
    let sharing_type: u64 = if allow_capture { 1 } else { 0 }; // NSWindowSharingReadOnly : None
    unsafe {
        let s_windows = CString::new("windows").unwrap();
        let s_count = CString::new("count").unwrap();
        let s_at = CString::new("objectAtIndex:").unwrap();
        let s_share = CString::new("setSharingType:").unwrap();
        let wins = msg0_ptr(app, sel_registerName(s_windows.as_ptr()));
        if wins.is_null() {
            return 0;
        }
        let count = msg0_u64(wins, sel_registerName(s_count.as_ptr()));
        let sel_at = sel_registerName(s_at.as_ptr());
        let sel_share = sel_registerName(s_share.as_ptr());
        for i in 0..count {
            let w = msg1_ptr_u64(wins, sel_at, i);
            if !w.is_null() {
                msg1_void_u64(w, sel_share, sharing_type);
            }
        }
        count as usize
    }
}

fn count_displays() -> usize {
    unsafe {
        let (cls, sel_screens) = class_sel("NSScreen", "screens");
        if cls.is_null() {
            return 1;
        }
        let arr = msg0_ptr(cls, sel_screens);
        if arr.is_null() {
            return 1;
        }
        let s_count = CString::new("count").unwrap();
        msg0_u64(arr, sel_registerName(s_count.as_ptr())).max(1) as usize
    }
}

fn list_running_processes() -> Vec<String> {
    let Ok(out) = Command::new("ps").args(["-Ao", "comm="]).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect()
}

pub fn apply(cfg: &KioskPolicyConfig) -> Result<KioskPlatformStatus, String> {
    let bp = backup_path();
    let prev_opts = current_presentation_options();
    if !bp.exists() {
        let snap = KioskBackupSnapshot {
            created_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            platform: "macos".into(),
            presentation_options: prev_opts,
            items: Vec::new(),
        };
        let _ = snap.save_atomic(&bp);
    }

    let mut target = PRES_HIDE_DOCK | PRES_HIDE_MENU_BAR | PRES_DISABLE_HIDE_APP | PRES_DISABLE_PROCESS_SWITCHING;
    if cfg.fullscreen_always_on_top {
        target |= PRES_FULL_SCREEN;
    }
    if cfg.is_feature_disabled(bhojantra_core::kiosk_lockdown::KioskFeatureKind::DisableTaskManager) {
        target |= PRES_DISABLE_FORCE_QUIT;
    }
    if cfg.is_feature_disabled(bhojantra_core::kiosk_lockdown::KioskFeatureKind::DisableSignout)
        || cfg.is_feature_disabled(bhojantra_core::kiosk_lockdown::KioskFeatureKind::DisableUserPowerOptions)
    {
        target |= PRES_DISABLE_SESSION_TERM | PRES_DISABLE_APPLE_MENU;
    }

    let mut applied = 0usize;
    let mut failed = 0usize;
    if set_presentation_options(target) {
        applied += 1;
    } else {
        failed += 1;
    }
    let wins = set_windows_sharing_type(!cfg.block_screen_capture);
    if wins > 0 {
        applied += wins;
    }

    let displays = count_displays();
    let running = cfg.detect_forbidden_running(&list_running_processes());
    Ok(KioskPlatformStatus {
        platform: "macos".into(),
        hook_bound: true,
        lockdown_active: true,
        display_count: displays,
        running_forbidden: running,
        applied_items: applied,
        failed_items: failed,
        backup_present: bp.exists(),
        last_message: format!("NSApplication presentationOptions=0x{target:x} active; {wins} window(s) guarded"),
    })
}

pub fn restore(cfg: &KioskPolicyConfig) -> Result<KioskPlatformStatus, String> {
    let bp = backup_path();
    let prev = KioskBackupSnapshot::load(&bp)
        .map(|s| s.presentation_options)
        .unwrap_or(0);
    set_presentation_options(prev);
    let _ = set_windows_sharing_type(true);
    KioskBackupSnapshot::delete(&bp);

    let displays = count_displays();
    let running = cfg.detect_forbidden_running(&list_running_processes());
    Ok(KioskPlatformStatus {
        platform: "macos".into(),
        hook_bound: true,
        lockdown_active: false,
        display_count: displays,
        running_forbidden: running,
        applied_items: 0,
        failed_items: 0,
        backup_present: false,
        last_message: "Restored NSApplication presentationOptions & window sharing".into(),
    })
}

pub fn probe(cfg: &KioskPolicyConfig) -> KioskPlatformStatus {
    let displays = count_displays();
    let running = cfg.detect_forbidden_running(&list_running_processes());
    let bp = backup_path();
    KioskPlatformStatus {
        platform: "macos".into(),
        hook_bound: true,
        lockdown_active: cfg.active,
        display_count: displays,
        running_forbidden: running,
        applied_items: if cfg.active { 1 } else { 0 },
        failed_items: 0,
        backup_present: bp.exists(),
        last_message: format!(
            "AppKit hook ready · presentationOptions=0x{:x}",
            current_presentation_options()
        ),
    }
}

/// Runs SEB-style crash recovery on startup if a leftover backup snapshot exists.
pub fn auto_restore_if_leftover() {
    let bp = backup_path();
    if bp.exists() {
        let _ = restore(&KioskPolicyConfig::default());
    }
}

pub fn hooks() -> KioskPlatformHooks {
    KioskPlatformHooks {
        apply,
        restore,
        probe,
    }
}
