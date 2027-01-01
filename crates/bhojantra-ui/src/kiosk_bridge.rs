//! Platform bridge binding `SafeExamBrowser.Lockdown`-equivalent policies
//! to native OS hooks across Windows (Win32 Registry + DisplayAffinity +
//! Toolhelp32), macOS (`NSApplicationPresentationOptions` + `NSScreen` + `ps`),
//! and Android (`startLockTask()` + `FLAG_SECURE` + Back-key lock).

use bhojantra_core::kiosk_lockdown::{KioskPlatformStatus, KioskPolicyConfig};
use std::sync::OnceLock;

pub struct KioskPlatformHooks {
    pub apply: fn(cfg: &KioskPolicyConfig) -> Result<KioskPlatformStatus, String>,
    pub restore: fn(cfg: &KioskPolicyConfig) -> Result<KioskPlatformStatus, String>,
    pub probe: fn(cfg: &KioskPolicyConfig) -> KioskPlatformStatus,
}

static HOOKS: OnceLock<KioskPlatformHooks> = OnceLock::new();

pub fn register_kiosk_hooks(hooks: KioskPlatformHooks) {
    let _ = HOOKS.set(hooks);
}

pub fn apply_kiosk_lockdown(cfg: &KioskPolicyConfig) -> Result<KioskPlatformStatus, String> {
    match HOOKS.get() {
        Some(h) => (h.apply)(cfg),
        None => Ok(KioskPlatformStatus {
            platform: std::env::consts::OS.to_owned(),
            hook_bound: false,
            lockdown_active: true,
            display_count: 1,
            running_forbidden: Vec::new(),
            applied_items: cfg.disabled_features.len(),
            failed_items: 0,
            backup_present: false,
            last_message: "Window-level kiosk active (OS hook not bound)".to_owned(),
        }),
    }
}

pub fn restore_kiosk_lockdown(cfg: &KioskPolicyConfig) -> Result<KioskPlatformStatus, String> {
    match HOOKS.get() {
        Some(h) => (h.restore)(cfg),
        None => Ok(KioskPlatformStatus {
            platform: std::env::consts::OS.to_owned(),
            hook_bound: false,
            lockdown_active: false,
            display_count: 1,
            running_forbidden: Vec::new(),
            applied_items: 0,
            failed_items: 0,
            backup_present: false,
            last_message: "Window-level kiosk released".to_owned(),
        }),
    }
}

pub fn probe_kiosk_status(cfg: &KioskPolicyConfig) -> KioskPlatformStatus {
    match HOOKS.get() {
        Some(h) => (h.probe)(cfg),
        None => KioskPlatformStatus {
            platform: std::env::consts::OS.to_owned(),
            hook_bound: false,
            lockdown_active: cfg.active,
            display_count: 1,
            running_forbidden: Vec::new(),
            applied_items: 0,
            failed_items: 0,
            backup_present: false,
            last_message: "Window-level guard only".to_owned(),
        },
    }
}

/// Applies cross-platform window-level lockdown guards inside `eframe`/`egui`:
/// fullscreen, always-on-top, and close-request interception while locked.
pub fn enforce_viewport_lockdown(ctx: &egui::Context, active: bool, always_on_top: bool) {
    if !active {
        return;
    }
    if always_on_top {
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
    }
    if ctx.input(|i| i.viewport().close_requested()) {
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    }
}

pub fn release_viewport_lockdown(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
}
