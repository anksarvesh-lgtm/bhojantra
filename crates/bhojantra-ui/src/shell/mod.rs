//! BHOJANTRA Desktop Shell — Phase 1 (macOS 27-inspired solid shell, NO glass yet).
//! Strictly excluded on Android via `#[cfg(not(target_os = "android"))]`.
//! Zero domain model changes; prefs & window geometry persist in `desktop_shell.json`.

#![cfg(not(target_os = "android"))]

pub mod apps;
pub mod boot_login;
pub mod dock;
pub mod drawer;
pub mod glass;
pub mod icon_catalog;
pub mod icons;
pub mod notifications;
pub mod settings_ui;
pub mod wa_tutorial;
pub mod wallpaper;
pub mod window_mgr;

use self::apps::AppRegistry;
use self::dock::{DockPosition, DockRuntime, ShellDockInfo};
use self::drawer::{AppDrawerState, DrawerSelection};
use self::glass::{paint_liquid_glass, GlassBackdrop};
use self::icons::IconCache;
use self::wallpaper::{WallpaperEngine, WallpaperMode};
use crate::theme::bold_font;
use bhojantra_core::{brand, AppState, Role, ThemeMode, ToastKind};
use bhojantra_messaging::supervisor::SupervisorPhase;
use egui::{
    pos2, vec2, Align, Area, Button, Color32, Context, CornerRadius, Frame, Id, Margin,
    Order, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const MENU_BAR_H: f32 = 30.0;
const DEFAULT_GLASS_SOLIDITY: f32 = 0.70;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowState {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub open: bool,
    pub minimized: bool,
    pub zoomed: bool,
    pub active_sidebar: usize,
    #[serde(default = "default_true")]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub search: String,
}

impl WindowState {
    pub fn default_for(size: [f32; 2], idx: usize, screen: Rect) -> Self {
        let step = 34.0 * (idx % 6) as f32;
        let x = (screen.left() + 64.0 + step).min((screen.right() - size[0] - 24.0).max(16.0));
        let y = (screen.top() + MENU_BAR_H + 30.0 + step * 0.75)
            .min((screen.bottom() - size[1] - 110.0).max(MENU_BAR_H + 12.0));
        Self {
            pos: [x, y],
            size,
            open: true,
            minimized: false,
            zoomed: true,
            active_sidebar: 0,
            sidebar_collapsed: true,
            search: String::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_dock_icon_size() -> f32 {
    dock::DEFAULT_ICON_SIZE
}

fn default_dock_mag_scale() -> f32 {
    dock::DEFAULT_MAG_SCALE
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopShellPrefs {
    pub enabled: bool,
    pub glass_solidity: f32,
    #[serde(default)]
    pub wallpaper_mode: WallpaperMode,
    #[serde(default)]
    pub custom_wallpaper_path: String,
    #[serde(default = "default_true")]
    pub system_notifications: bool,
    #[serde(default)]
    pub whatsapp_tutorial_seen: bool,
    #[serde(default = "default_dock_icon_size")]
    pub dock_icon_size: f32,
    #[serde(default = "default_true")]
    pub dock_magnification: bool,
    #[serde(default = "default_dock_mag_scale")]
    pub dock_mag_scale: f32,
    #[serde(default)]
    pub dock_auto_hide: bool,
    #[serde(default)]
    pub dock_position: DockPosition,
    #[serde(default = "default_true")]
    pub dock_show_recents: bool,
    #[serde(default = "default_true")]
    pub dock_animate_opening: bool,
    #[serde(default)]
    pub dock_pinned: Vec<String>,
    #[serde(default)]
    pub dock_recent_unpinned: Vec<String>,
    pub windows: BTreeMap<String, WindowState>,
    pub z_order: Vec<String>,
    pub active_app: Option<String>,
    #[serde(skip)]
    pub dirty: bool,
    #[serde(skip)]
    last_save: Option<Instant>,
}

impl Default for DesktopShellPrefs {
    fn default() -> Self {
        let prefs = Self {
            enabled: true,
            glass_solidity: DEFAULT_GLASS_SOLIDITY,
            wallpaper_mode: WallpaperMode::AnimatedDefault,
            custom_wallpaper_path: String::new(),
            system_notifications: true,
            whatsapp_tutorial_seen: false,
            dock_icon_size: dock::DEFAULT_ICON_SIZE,
            dock_magnification: true,
            dock_mag_scale: dock::DEFAULT_MAG_SCALE,
            dock_auto_hide: false,
            dock_position: DockPosition::Bottom,
            dock_show_recents: true,
            dock_animate_opening: true,
            dock_pinned: Vec::new(),
            dock_recent_unpinned: Vec::new(),
            windows: BTreeMap::new(),
            z_order: Vec::new(),
            active_app: None,
            dirty: false,
            last_save: None,
        };
        // Start cleanly on the Desktop (never force POS open for every user by default).
        prefs
    }
}

impl DesktopShellPrefs {
    fn prefs_path() -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            std::env::var_os("HOME").map(|h| {
                PathBuf::from(h)
                    .join("Library")
                    .join("Application Support")
                    .join("CampusWaliCoffee")
                    .join("desktop_shell.json")
            })
        }
        #[cfg(target_os = "windows")]
        {
            std::env::var_os("APPDATA").map(|d| {
                PathBuf::from(d)
                    .join("CampusWaliCoffee")
                    .join("desktop_shell.json")
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            std::env::var_os("XDG_CONFIG_HOME")
                .or_else(|| std::env::var_os("HOME").map(|h| format!("{}/{}", h, ".config").into()))
                .map(|d| PathBuf::from(d).join("CampusWaliCoffee").join("desktop_shell.json"))
        }
    }

    pub fn load() -> Self {
        let mut p = Self::prefs_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_default();

        // Desktop shell is permanently enforced — auto-heal any stale `"enabled": false` on disk.
        if !p.enabled {
            p.enabled = true;
            p.dirty = true;
        }
        if std::env::var("BHOJANTRA_WALLPAPER").as_deref() == Ok("static") {
            p.wallpaper_mode = WallpaperMode::StaticGradient;
        }
        notifications::set_system_notify_enabled(p.system_notifications);
        if let Ok(open_list) = std::env::var("BHOJANTRA_SHELL_OPEN") {
            let ids: Vec<&str> = open_list
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !ids.is_empty() {
                p.enabled = true;
                p.windows.clear();
                p.z_order.clear();
                let preset_offsets: &[([f32; 2], [f32; 2])] = if ids.len() == 1 {
                    &[([90.0, 54.0], [1080.0, 650.0])]
                } else {
                    &[
                        ([46.0, 52.0], [660.0, 420.0]),
                        ([650.0, 52.0], [660.0, 390.0]),
                        ([100.0, 290.0], [680.0, 395.0]),
                        ([540.0, 260.0], [740.0, 420.0]),
                    ]
                };
                let qa_expanded = std::env::var("BHOJANTRA_SIDEBAR_EXPANDED").as_deref() == Ok("1");
                let single_open = ids.len() == 1;
                for (i, id) in ids.iter().enumerate() {
                    let (pos, sz) = preset_offsets[i % preset_offsets.len()];
                    p.windows.insert(
                        (*id).to_owned(),
                        WindowState {
                            pos: [pos[0] + (i / 4) as f32 * 28.0, pos[1] + (i / 4) as f32 * 22.0],
                            size: sz,
                            open: true,
                            minimized: false,
                            zoomed: single_open,
                            active_sidebar: 0,
                            sidebar_collapsed: !qa_expanded,
                            search: String::new(),
                        },
                    );
                    p.z_order.push((*id).to_owned());
                }
                p.active_app = ids.last().map(|s| (*s).to_owned());
            }
        }
        p
    }

    pub fn save_if_dirty(&mut self, force: bool) {
        if !self.dirty {
            return;
        }
        let now = Instant::now();
        if !force {
            if let Some(prev) = self.last_save {
                if now.duration_since(prev) < Duration::from_millis(400) {
                    return;
                }
            }
        }
        if let Some(path) = Self::prefs_path() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string_pretty(self) {
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(tmp, path);
                }
            }
        }
        self.dirty = false;
        self.last_save = Some(now);
    }

    pub fn bring_to_front(&mut self, id: &str) {
        self.z_order.retain(|x| x != id);
        self.z_order.push(id.to_owned());
        self.active_app = Some(id.to_owned());
        self.dirty = true;
    }

    pub fn open_or_focus(&mut self, id: &str, default_size: [f32; 2], screen: Rect) {
        let idx = self.windows.len();
        let entry = self
            .windows
            .entry(id.to_owned())
            .or_insert_with(|| WindowState::default_for(default_size, idx, screen));
        // Always open tools in full screen (workspace-maximized) when launching a closed window.
        if !entry.open {
            entry.zoomed = true;
        }
        entry.open = true;
        entry.minimized = false;
        self.bring_to_front(id);
    }

    pub fn toggle_from_dock(&mut self, id: &str, default_size: [f32; 2], screen: Rect) {
        let is_top = self.active_app.as_deref() == Some(id);
        let state = self.windows.get(id).map(|w| (w.open, w.minimized));
        match state {
            Some((true, false)) if is_top => {
                if let Some(w) = self.windows.get_mut(id) {
                    w.minimized = true;
                    self.dirty = true;
                }
            }
            _ => self.open_or_focus(id, default_size, screen),
        }
    }

    pub fn reset_layout(&mut self) {
        self.windows.clear();
        self.z_order.clear();
        self.active_app = None;
        self.dirty = true;
    }
}

pub struct ShellColors {
    pub is_dark: bool,
    pub menu_bg: Color32,
    pub dock_bg: Color32,
    pub sidebar_bg: Color32,
    pub sidebar_bg_inactive: Color32,
    pub sidebar_selected: Color32,
    pub sidebar_hover: Color32,
    pub toolbar_bg: Color32,
    pub toolbar_bg_inactive: Color32,
    pub content_bg: Color32,
    pub content_card: Color32,
    pub content_elev: Color32,
    pub border: Color32,
    pub border_subtle: Color32,
    pub win_active_border: Color32,
    pub win_inactive_border: Color32,
    pub win_inactive_dot: Color32,
    pub ink: Color32,
    pub muted: Color32,
    pub muted_pill_bg: Color32,
    pub accent: Color32,
    pub ok_dot: Color32,
    pub warn_dot: Color32,
    pub off_dot: Color32,
}

impl ShellColors {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self {
                is_dark: false,
                menu_bg: Color32::from_rgb(0xF6, 0xF1, 0xEA),
                dock_bg: Color32::from_rgb(0xF4, 0xEE, 0xE6),
                sidebar_bg: Color32::from_rgb(0xEC, 0xE5, 0xDC),
                sidebar_bg_inactive: Color32::from_rgb(0xE2, 0xDC, 0xD5),
                sidebar_selected: Color32::from_rgb(0xDC, 0xD1, 0xC4),
                sidebar_hover: Color32::from_rgb(0xE4, 0xDB, 0xD0),
                toolbar_bg: Color32::from_rgb(0xF9, 0xF5, 0xEF),
                toolbar_bg_inactive: Color32::from_rgb(0xED, 0xE8, 0xE2),
                content_bg: Color32::from_rgb(0xFB, 0xF8, 0xF4),
                content_card: Color32::from_rgb(0xFF, 0xFF, 0xFF),
                content_elev: Color32::from_rgb(0xF3, 0xEE, 0xE7),
                border: Color32::from_rgb(0xD4, 0xC9, 0xBC),
                border_subtle: Color32::from_rgb(0xE3, 0xDA, 0xCE),
                win_active_border: Color32::from_rgb(0xA4, 0x92, 0x7E),
                win_inactive_border: Color32::from_rgb(0xCE, 0xC3, 0xB6),
                win_inactive_dot: Color32::from_rgb(0xC2, 0xBC, 0xB5),
                ink: Color32::from_rgb(0x1E, 0x16, 0x11),
                muted: Color32::from_rgb(0x5E, 0x51, 0x46),
                muted_pill_bg: Color32::from_rgb(0xE5, 0xDC, 0xD1),
                accent: Color32::from_rgb(0x6B, 0x4A, 0x3A),
                ok_dot: Color32::from_rgb(0x14, 0x72, 0x3A),
                warn_dot: Color32::from_rgb(0xB8, 0x6B, 0x00),
                off_dot: Color32::from_rgb(0x8C, 0x86, 0x80),
            },
            ThemeMode::Dark => Self {
                is_dark: true,
                menu_bg: Color32::from_rgb(0x1E, 0x1C, 0x1B),
                dock_bg: Color32::from_rgb(0x24, 0x21, 0x20),
                sidebar_bg: Color32::from_rgb(0x26, 0x22, 0x20),
                sidebar_bg_inactive: Color32::from_rgb(0x21, 0x1E, 0x1D),
                sidebar_selected: Color32::from_rgb(0x3B, 0x31, 0x2C),
                sidebar_hover: Color32::from_rgb(0x30, 0x2A, 0x26),
                toolbar_bg: Color32::from_rgb(0x2B, 0x26, 0x23),
                toolbar_bg_inactive: Color32::from_rgb(0x24, 0x21, 0x1F),
                content_bg: Color32::from_rgb(0x1D, 0x1A, 0x19),
                content_card: Color32::from_rgb(0x26, 0x22, 0x20),
                content_elev: Color32::from_rgb(0x30, 0x2B, 0x28),
                border: Color32::from_rgb(0x43, 0x3B, 0x35),
                border_subtle: Color32::from_rgb(0x34, 0x2E, 0x2A),
                win_active_border: Color32::from_rgb(0x7C, 0x68, 0x58),
                win_inactive_border: Color32::from_rgb(0x3D, 0x35, 0x30),
                win_inactive_dot: Color32::from_rgb(0x54, 0x4E, 0x4A),
                ink: Color32::from_rgb(0xF6, 0xF1, 0xEC),
                muted: Color32::from_rgb(0xB9, 0xAC, 0xA1),
                muted_pill_bg: Color32::from_rgb(0x3B, 0x34, 0x2F),
                accent: Color32::from_rgb(0xC2, 0x57, 0x1A),
                ok_dot: Color32::from_rgb(0x4F, 0xD1, 0x82),
                warn_dot: Color32::from_rgb(0xF0, 0xB9, 0x54),
                off_dot: Color32::from_rgb(0x88, 0x81, 0x7B),
            },
        }
    }
}

#[derive(Default)]
pub struct ShellActions {
    pub reset_layout: bool,
    pub auto_arrange: bool,
    pub quit_requested: bool,
    pub toggle_drawer: bool,
    pub wallpaper_mode_change: Option<WallpaperMode>,
    pub pick_custom_wallpaper: bool,
    pub toggle_wallpaper_pause: bool,
    pub custom_wallpaper_apply: Option<String>,
    pub toggle_system_notifications: Option<bool>,
    pub send_test_notification: bool,
    pub glass_solidity_change: Option<f32>,
    pub reopen_wa_tutorial: bool,
    pub jump_settings_sidebar: Option<usize>,
    pub dock_icon_size_change: Option<f32>,
    pub dock_magnification_change: Option<bool>,
    pub dock_mag_scale_change: Option<f32>,
    pub dock_auto_hide_change: Option<bool>,
    pub dock_position_change: Option<DockPosition>,
    pub dock_show_recents_change: Option<bool>,
    pub dock_animate_opening_change: Option<bool>,
    pub dock_reset_order: bool,
    pub toggle_fullscreen: bool,
}

pub struct ShellWallpaperInfo {
    pub mode: WallpaperMode,
    pub custom_path: String,
    pub paused: bool,
    pub finished_once: bool,
    pub last_error: Option<String>,
    pub system_notifications: bool,
    pub glass_solidity: f32,
}

pub struct DesktopShell {
    registry: AppRegistry,
    prefs: DesktopShellPrefs,
    icons: IconCache,
    wallpaper: WallpaperEngine,
    drawer: AppDrawerState,
    notif_center_open: bool,
    control_center_open: bool,
    wa_tutorial_open: bool,
    wa_tutorial_step: usize,
    dock_runtime: DockRuntime,
    last_role: Option<Role>,
    qa_role_applied: bool,
}

static SHELL_STORE: OnceLock<Mutex<DesktopShell>> = OnceLock::new();

fn shell_store() -> &'static Mutex<DesktopShell> {
    SHELL_STORE.get_or_init(|| {
        let mut drawer = AppDrawerState::default();
        if std::env::var("BHOJANTRA_OPEN_DRAWER").as_deref() == Ok("1") {
            drawer.open = true;
        }
        if let Ok(q) = std::env::var("BHOJANTRA_DRAWER_SEARCH") {
            drawer.search = q;
        }
        let notif_center_open = std::env::var("BHOJANTRA_OPEN_NOTIF_CENTER").as_deref() == Ok("1");
        let control_center_open = std::env::var("BHOJANTRA_OPEN_CONTROL_CENTER").as_deref() == Ok("1");
        let wa_tutorial_open = std::env::var("BHOJANTRA_SHOW_WA_TUTORIAL").as_deref() == Ok("1");
        Mutex::new(DesktopShell {
            registry: AppRegistry::default_registry(),
            prefs: DesktopShellPrefs::load(),
            icons: IconCache::default(),
            wallpaper: WallpaperEngine::default(),
            drawer,
            notif_center_open,
            control_center_open,
            wa_tutorial_open,
            wa_tutorial_step: 0,
            dock_runtime: DockRuntime::default(),
            last_role: None,
            qa_role_applied: false,
        })
    })
}

pub fn is_shell_enabled() -> bool {
    shell_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .prefs
        .enabled
}

pub fn set_shell_enabled(_enabled: bool) {
    let mut s = shell_store().lock().unwrap_or_else(|e| e.into_inner());
    s.prefs.enabled = true;
    s.prefs.dirty = true;
    s.prefs.save_if_dirty(true);
}

pub fn format_whatsapp_phase(phase: &SupervisorPhase) -> String {
    match phase {
        SupervisorPhase::Ready { port, .. } => format!("Ready (:{port})"),
        SupervisorPhase::Starting { port, .. } => format!("Starting (:{port})"),
        SupervisorPhase::PortInUse { requested_port, .. } => format!("Port {requested_port} in use"),
        SupervisorPhase::Crashed { .. } => "Crashed".to_owned(),
        SupervisorPhase::MissingBundle { .. } => "Bundle missing".to_owned(),
        SupervisorPhase::Error { .. } => "Error".to_owned(),
        SupervisorPhase::Stopped => "Stopped".to_owned(),
    }
}

fn whatsapp_menu_badge(phase: &SupervisorPhase, colors: &ShellColors) -> (&'static str, Color32) {
    match phase {
        SupervisorPhase::Ready { .. } => ("WhatsApp: Ready", colors.ok_dot),
        SupervisorPhase::Starting { .. } => ("WhatsApp: Starting", colors.warn_dot),
        SupervisorPhase::PortInUse { .. } => ("WhatsApp: Port Busy", colors.warn_dot),
        SupervisorPhase::Crashed { .. } | SupervisorPhase::Error { .. } => ("WhatsApp: Error", Color32::from_rgb(0xE0, 0x52, 0x4A)),
        SupervisorPhase::MissingBundle { .. } => ("WhatsApp: No Bundle", colors.off_dot),
        SupervisorPhase::Stopped => ("WhatsApp: Stopped", colors.off_dot),
    }
}

/// Top-level render entrypoint called by `BhojantraApp::draw_frame` on macOS/Windows.
/// Returns `true` when the shell handled the frame (skipping Classic UI & animated backdrop).
pub fn render(ui: &mut Ui, state: &mut AppState) -> bool {
    let ctx = ui.ctx().clone();
    let mut shell = shell_store().lock().unwrap_or_else(|e| e.into_inner());
    shell.prefs.enabled = true;

    let screen = ctx.content_rect();
    // Draw minimal macOS-style startup boot splash once on launch (before revealing desktop).
    if boot_login::render_boot_splash(&ctx, screen, &mut shell.icons, state.settings.reduced_motion) {
        return true;
    }
    let colors = ShellColors::for_mode(state.theme);

    // Schedule exactly one repaint at the start of the next clock minute so idle CPU stays ~0.
    shell.icons.ensure_loaded(&ctx);
    let now = chrono::Local::now();
    let sec_past = chrono::Timelike::second(&now) as u64;
    let wait_secs = (60u64.saturating_sub(sec_past)).max(1);
    ctx.request_repaint_after(Duration::from_secs(wait_secs));

    // Global desktop shell shortcuts: Cmd+K App Drawer; Cmd+Shift+A Auto-Arrange; Ctrl/Cmd+F Fullscreen; Esc closes overlays.
    let toggle_drawer_key = ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::K));
    let arrange_key = ctx.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::A));
    let fullscreen_key = ctx.input(|i| {
        (i.modifiers.command || i.modifiers.ctrl)
            && !i.modifiers.shift
            && !i.modifiers.alt
            && i.key_pressed(egui::Key::F)
    });
    if toggle_drawer_key {
        shell.drawer.toggle();
        shell.notif_center_open = false;
        shell.control_center_open = false;
    } else if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        if shell.dock_runtime.has_context_menu() {
            shell.dock_runtime.close_context_menu();
        } else if shell.drawer.open {
            shell.drawer.close();
        }
        shell.notif_center_open = false;
        shell.control_center_open = false;
    }

    // Draw active wallpaper (animated default GIF, static gradient, or custom GIF/PNG/JPEG).
    let DesktopShell {
        registry,
        prefs,
        icons,
        wallpaper,
        drawer,
        notif_center_open,
        control_center_open,
        wa_tutorial_open,
        wa_tutorial_step,
        dock_runtime,
        last_role,
        qa_role_applied,
    } = &mut *shell;

    // Optional one-time QA role hook (never affects normal launches).
    if !*qa_role_applied {
        *qa_role_applied = true;
        if let Ok(rs) = std::env::var("BHOJANTRA_QA_ROLE") {
            let target = match rs.to_ascii_lowercase().as_str() {
                "chef" | "kds" => Some(Role::Chef),
                "biller" | "cashier" => Some(Role::Biller),
                "ordertaker" | "waiter" => Some(Role::OrderTaker),
                "employee" | "staff" => Some(Role::Employee),
                "accountant" => Some(Role::Accountant),
                "auditor" => Some(Role::Auditor),
                "manager" => Some(Role::Manager),
                "admin" => Some(Role::Admin),
                "owner" => Some(Role::Owner),
                "founder" => Some(Role::Founder),
                _ => None,
            };
            if let Some(r) = target {
                state.switch_role(r);
            }
        }
    }

    // Strict role enforcement: whenever role changes (or on startup), put every
    // disallowed window to sleep/inactive and keep only allowed tools active.
    if *last_role != Some(state.active_role) {
        let was_runtime_switch = last_role.is_some();
        let role = state.active_role;
        *last_role = Some(role);
        if was_runtime_switch {
            drawer.close();
        }
        dock_runtime.close_context_menu();
        let mut any_open_allowed = false;
        for (id, ws) in prefs.windows.iter_mut() {
            let allowed = registry
                .get(id)
                .is_some_and(|a| a.allowed_roles().contains(&role));
            if !allowed {
                ws.open = false;
                ws.minimized = false;
            } else if ws.open && !ws.minimized {
                any_open_allowed = true;
            }
        }
        prefs.z_order.retain(|id| {
            registry
                .get(id)
                .is_some_and(|a| a.allowed_roles().contains(&role))
        });
        prefs.active_app = if any_open_allowed {
            prefs
                .z_order
                .iter()
                .rev()
                .find(|id| {
                    prefs
                        .windows
                        .get(id.as_str())
                        .is_some_and(|w| w.open && !w.minimized)
                })
                .cloned()
        } else {
            None
        };
        prefs.dirty = true;
    }
    wallpaper.paint(
        &ctx,
        &ctx.layer_painter(egui::LayerId::background()),
        screen,
        prefs.wallpaper_mode,
        &prefs.custom_wallpaper_path,
        state.settings.reduced_motion,
    );
    let backdrop = wallpaper.backdrop(screen);

    let mut actions = ShellActions::default();
    let wp_info = ShellWallpaperInfo {
        mode: prefs.wallpaper_mode,
        custom_path: prefs.custom_wallpaper_path.clone(),
        paused: wallpaper.paused,
        finished_once: wallpaper.finished_once,
        last_error: wallpaper.last_error.clone(),
        system_notifications: prefs.system_notifications,
        glass_solidity: prefs.glass_solidity,
    };
    let dock_info = ShellDockInfo {
        icon_size: prefs.dock_icon_size,
        magnification: prefs.dock_magnification,
        mag_scale: prefs.dock_mag_scale,
        auto_hide: prefs.dock_auto_hide,
        position: prefs.dock_position,
        show_recents: prefs.dock_show_recents,
        animate_opening: prefs.dock_animate_opening,
    };
    let dock_insets = dock::insets(prefs);

    let overlay_blocking = state.show_onboarding_wizard || state.screen_locked;
    if overlay_blocking {
        drawer.close();
        dock_runtime.close_context_menu();
        *notif_center_open = false;
        *control_center_open = false;
    }

    // Draw open windows in stacking order (skipped when full-screen Lock Screen covers desktop).
    if !state.screen_locked {
        window_mgr::render_windows(
            &ctx,
            screen,
            registry,
            prefs,
            icons,
            state,
            &colors,
            &wp_info,
            &dock_info,
            dock_insets,
            backdrop,
            &mut actions,
        );
    }

    // Draw transparent macOS 26/27 Liquid Glass topmost menu bar (30 px).
    if !overlay_blocking {
        render_menu_bar(
            &ctx,
            screen,
            registry,
            prefs,
            drawer,
            icons,
            notif_center_open,
            control_center_open,
            state,
            &colors,
            &now,
            backdrop,
            &mut actions,
        );

        // Draw full-featured Liquid Glass Dock (Bottom / Left / Right, badges, bounce, drag-reorder, menus).
        dock::render_dock(
            &ctx,
            screen,
            registry,
            prefs,
            drawer,
            dock_runtime,
            icons,
            state,
            &colors,
            backdrop,
            &mut actions,
        );
    }

    // Draw floating two-piece Liquid Glass App Drawer (strictly filtered to allowed tools for active role!).
    if let Some(sel) = drawer::render_drawer(&ctx, screen, drawer, registry, state, icons, &colors, prefs.glass_solidity, backdrop) {
        if !drawer::is_selection_allowed(&sel, state, registry) {
            state.push_toast(
                ToastKind::Warning,
                format!("Tool inactive for role {}", state.active_role.label()),
            );
        } else {
        let cur_role = state.active_role;
        let open_tab = |prefs: &mut DesktopShellPrefs, id: &str, tab: usize| {
            if let Some(a) = registry.get(id) {
                if !a.allowed_roles().contains(&cur_role) {
                    return;
                }
                prefs.open_or_focus(id, a.default_size(), screen);
                if let Some(ws) = prefs.windows.get_mut(id) {
                    ws.active_sidebar = tab;
                }
                prefs.dirty = true;
            }
        };
        match sel {
            DrawerSelection::OpenShellAppTab(id, tab) => open_tab(prefs, id, tab),
            DrawerSelection::OpenFounderTool(tool) => {
                state.open_founder_tool(tool);
                open_tab(prefs, "workspace", 1);
            }
            DrawerSelection::OpenSettingsTab(tab) => {
                state.settings_tab = tab;
                open_tab(prefs, "settings", settings_ui::sidebar_index_for(tab));
            }
            DrawerSelection::OpenKdsFilter(f) => {
                state.kds_filter = f;
                open_tab(prefs, "kitchen", 0);
            }
            DrawerSelection::OpenCommsTab(t) => {
                state.comms_tab = t;
                open_tab(prefs, "whatsapp", 1);
            }
            DrawerSelection::OpenTablesTab(t) => {
                state.tables_tab = t;
                open_tab(prefs, "menu_qr", 2);
            }
            DrawerSelection::OpenInventoryTab(t) => {
                state.inventory_tab = t;
                open_tab(prefs, "workspace", 2);
            }
            DrawerSelection::OpenFinanceTab(t) => {
                state.finance_tab = t;
                open_tab(prefs, "accounts", 0);
            }
            DrawerSelection::OpenFranchiseTab(t) => {
                state.franchise_tab = t;
                open_tab(prefs, "workspace", 7);
            }
            DrawerSelection::OpenReportsTab(t) => {
                state.report_tab = t;
                open_tab(prefs, "workspace", 6);
            }
            DrawerSelection::OpenHrTab(t) => {
                state.hr_tab = t;
                open_tab(prefs, "hr", 0);
            }
            DrawerSelection::OpenStaffTab(t) => {
                state.open_staff_tab(t);
                open_tab(prefs, "workspace", 8);
            }
            DrawerSelection::OpenOpsTab(t) => {
                state.ops_tab = t;
                open_tab(prefs, "workspace", 5);
            }
            DrawerSelection::OpenAuthTab(tab) => {
                state.auth_tab = tab;
                state.authenticated = false;
            }
        }
        }
    }

    // Draw floating Liquid Glass Notification Center when toggled (matches uploaded Image 1!).
    if *notif_center_open {
        let (close, open_app, send_test) = notifications::render_notification_center(
            &ctx,
            screen,
            icons,
            &colors,
            backdrop,
            prefs.glass_solidity,
            dock_insets.right,
        );
        if close {
            *notif_center_open = false;
        }
        if let Some(app_id) = open_app {
            if let Some(a) = registry.get(app_id) {
                if a.allowed_roles().contains(&state.active_role) {
                    prefs.open_or_focus(app_id, a.default_size(), screen);
                }
            }
        }
        if send_test {
            actions.send_test_notification = true;
        }
    } else if *control_center_open {
        let close = render_control_center(
            &ctx,
            screen,
            prefs,
            wallpaper.paused,
            wallpaper.finished_once,
            state,
            &colors,
            backdrop,
            dock_insets.right,
            &mut actions,
        );
        if close {
            *control_center_open = false;
        }
    }

    // Draw macOS-style Liquid Glass sliding Order Notifications (suppressed when Notification Center is open).
    if let Some(target_app) = notifications::render_banners(
        &ctx,
        screen,
        Some(icons),
        &colors,
        backdrop,
        prefs.glass_solidity,
        dock_insets.right,
        *notif_center_open || *control_center_open,
    ) {
        if let Some(a) = registry.get(target_app) {
            prefs.open_or_focus(target_app, a.default_size(), screen);
        }
    }

    // Auto-show the WhatsApp / OpenWA guided tutorial strictly ONCE on first visit.
    let wa_open_active = !overlay_blocking
        && prefs.windows.get("whatsapp").is_some_and(|w| w.open && !w.minimized)
        && prefs.active_app.as_deref() == Some("whatsapp");
    if wa_open_active && !prefs.whatsapp_tutorial_seen && !*wa_tutorial_open {
        *wa_tutorial_open = true;
        *wa_tutorial_step = 0;
    }

    // Draw first-time-only WhatsApp / OpenWA Liquid Glass Guided Tutorial when open.
    let mut tutorial_force_save = false;
    if !overlay_blocking && *wa_tutorial_open {
        match wa_tutorial::render(
            &ctx,
            screen,
            wa_tutorial_step,
            icons,
            &colors,
            backdrop,
            prefs.glass_solidity,
        ) {
            wa_tutorial::TutorialAction::None => {}
            wa_tutorial::TutorialAction::Dismissed => {
                *wa_tutorial_open = false;
                prefs.whatsapp_tutorial_seen = true;
                prefs.dirty = true;
                tutorial_force_save = true;
            }
            wa_tutorial::TutorialAction::FinishedStartOpenWa => {
                *wa_tutorial_open = false;
                prefs.whatsapp_tutorial_seen = true;
                prefs.dirty = true;
                tutorial_force_save = true;
                if matches!(
                    crate::openwa_bridge::snapshot().phase,
                    SupervisorPhase::Stopped
                ) {
                    crate::openwa_bridge::start_openwa(false);
                }
            }
        }
    }

    // Handle deferred shell actions.
    if actions.reopen_wa_tutorial {
        *wa_tutorial_open = true;
        *wa_tutorial_step = 0;
    }
    if let Some(sb) = actions.jump_settings_sidebar {
        if let Some(ws) = prefs.windows.get_mut("settings") {
            ws.active_sidebar = sb;
            ws.search.clear();
            prefs.dirty = true;
        }
    }
    if let Ok(pane_s) = std::env::var("BHOJANTRA_SETTINGS_PANE") {
        std::env::remove_var("BHOJANTRA_SETTINGS_PANE");
        if let Ok(pane) = pane_s.parse::<usize>() {
            if let Some(ws) = prefs.windows.get_mut("settings") {
                ws.active_sidebar = pane;
            }
        }
    }
    if let Some(gs) = actions.glass_solidity_change {
        prefs.glass_solidity = gs.clamp(0.25, 0.95);
        prefs.dirty = true;
    }
    if let Some(sz) = actions.dock_icon_size_change {
        prefs.dock_icon_size = sz.clamp(dock::MIN_ICON_SIZE, dock::MAX_ICON_SIZE);
        prefs.dirty = true;
    }
    if let Some(mag) = actions.dock_magnification_change {
        prefs.dock_magnification = mag;
        prefs.dirty = true;
    }
    if let Some(ms) = actions.dock_mag_scale_change {
        prefs.dock_mag_scale = ms.clamp(dock::MIN_MAG_SCALE, dock::MAX_MAG_SCALE);
        prefs.dirty = true;
    }
    if let Some(ah) = actions.dock_auto_hide_change {
        prefs.dock_auto_hide = ah;
        prefs.dirty = true;
    }
    if let Some(dp) = actions.dock_position_change {
        prefs.dock_position = dp;
        prefs.dirty = true;
    }
    if let Some(sr) = actions.dock_show_recents_change {
        prefs.dock_show_recents = sr;
        prefs.dirty = true;
    }
    if let Some(ao) = actions.dock_animate_opening_change {
        prefs.dock_animate_opening = ao;
        prefs.dirty = true;
    }
    if actions.dock_reset_order {
        prefs.dock_pinned.clear();
        prefs.dock_recent_unpinned.clear();
        prefs.dirty = true;
        state.push_toast(ToastKind::Info, "Dock order & pins reset");
    }
    if let Some(mode) = actions.wallpaper_mode_change {
        prefs.wallpaper_mode = mode;
        prefs.dirty = true;
    }
    if actions.toggle_wallpaper_pause {
        if wallpaper.finished_once {
            wallpaper.replay(&ctx);
        } else {
            wallpaper.paused = !wallpaper.paused;
        }
    }
    if let Some(path) = actions.custom_wallpaper_apply {
        prefs.custom_wallpaper_path = path;
        prefs.wallpaper_mode = WallpaperMode::CustomFile;
        prefs.dirty = true;
    }
    if actions.pick_custom_wallpaper {
        if let Some(path) = wallpaper::pick_wallpaper_file_native() {
            prefs.custom_wallpaper_path = path;
            prefs.wallpaper_mode = WallpaperMode::CustomFile;
            prefs.dirty = true;
            state.push_toast(ToastKind::Success, "Wallpaper updated");
        }
    }
    if let Some(on) = actions.toggle_system_notifications {
        prefs.system_notifications = on;
        notifications::set_system_notify_enabled(on);
        prefs.dirty = true;
    }
    if actions.send_test_notification {
        notifications::push_order_notification(
            "POS",
            "pos",
            "New Order · #BJ-DEMO",
            "Rahul (+91 98765 43210) · 3 items · ₹420.00",
            "bills",
        );
    }
    if actions.toggle_drawer {
        drawer.toggle();
    }
    if actions.auto_arrange || arrange_key || std::env::var("BHOJANTRA_AUTO_ARRANGE").as_deref() == Ok("1") {
        if std::env::var("BHOJANTRA_AUTO_ARRANGE").as_deref() == Ok("1") {
            std::env::remove_var("BHOJANTRA_AUTO_ARRANGE");
        }
        window_mgr::auto_arrange_windows(prefs, screen, dock::insets(prefs));
        if actions.auto_arrange || arrange_key {
            state.push_toast(ToastKind::Info, "Windows auto-arranged");
        }
    }
    if actions.reset_layout {
        prefs.reset_layout();
        state.push_toast(ToastKind::Info, "Window layout reset");
    }
    if actions.toggle_fullscreen || fullscreen_key {
        let is_fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        if is_fs && state.kiosk_cfg.active {
            state.push_toast(ToastKind::Warning, "Cannot exit fullscreen while Kiosk Lockdown is active");
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!is_fs));
        }
    }
    if actions.quit_requested {
        crate::openwa_bridge::request_quit_with_openwa_stop();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    // Flush dirty window geometry / prefs with debounce.
    let force_save = actions.reset_layout
        || actions.auto_arrange
        || arrange_key
        || actions.wallpaper_mode_change.is_some()
        || actions.pick_custom_wallpaper
        || actions.toggle_system_notifications.is_some()
        || actions.dock_position_change.is_some()
        || actions.dock_auto_hide_change.is_some()
        || actions.dock_magnification_change.is_some()
        || actions.dock_reset_order
        || tutorial_force_save;
    prefs.save_if_dirty(force_save);

    // Parity with past shell: render Onboarding Wizard & macOS Lock Screen overlays inside Desktop Shell!
    let overlay_pal = crate::theme::Palette::for_mode(state.theme, state.settings.glass_intensity);
    if state.show_onboarding_wizard {
        crate::views::onboarding::render_onboarding_wizard(&ctx, state, &overlay_pal);
    }
    if state.screen_locked {
        boot_login::render_lock_overlay(
            &ctx,
            screen,
            icons,
            wallpaper,
            state,
            prefs.wallpaper_mode,
            &prefs.custom_wallpaper_path,
            prefs.glass_solidity,
        );
    }

    // Draw subtle floating toast banners if any (reuse existing renderer).
    if !state.toasts.is_empty() {
        crate::widgets::draw_toasts(&ctx, &state.toasts, &overlay_pal);
    }

    true
}

fn render_menu_bar(
    ctx: &Context,
    screen: Rect,
    registry: &AppRegistry,
    prefs: &mut DesktopShellPrefs,
    drawer: &mut AppDrawerState,
    icons: &IconCache,
    notif_center_open: &mut bool,
    control_center_open: &mut bool,
    state: &mut AppState,
    colors: &ShellColors,
    now: &chrono::DateTime<chrono::Local>,
    backdrop: Option<GlassBackdrop<'_>>,
    actions: &mut ShellActions,
) {
    let is_dark = colors.is_dark;
    let active_title = prefs
        .active_app
        .as_deref()
        .and_then(|id| registry.get(id))
        .map(|a| a.title())
        .unwrap_or("Desktop");

    let wa_phase = crate::openwa_bridge::snapshot().phase;
    let (wa_text, wa_dot) = whatsapp_menu_badge(&wa_phase, colors);
    let date_text = now.format("%a %d %b  %H:%M").to_string();
    let role_badge = state.active_role.label();

    let bar_rect = Rect::from_min_size(screen.min, vec2(screen.width(), MENU_BAR_H));
    let bar_fg = if is_dark { Color32::from_rgb(248, 248, 252) } else { colors.ink };
    let bar_muted = if is_dark {
        Color32::from_rgba_unmultiplied(232, 232, 240, 215)
    } else {
        Color32::from_rgb(56, 46, 38)
    };

    Area::new(Id::unique("desktop_shell_menubar"))
        .fixed_pos(bar_rect.min)
        .order(Order::Foreground)
        .interactable(true)
        .show(ctx, |ui| {
            // Transparent floating Liquid Glass top strip (exact macOS 26/27 reference look):
            // wallpaper shows cleanly edge-to-edge under subtle frosted tint + soft top legibility gradient.
            if let Some(bd) = backdrop {
                let uv = bd.uv_for(bar_rect);
                ui.painter().image(
                    bd.blurred_tex.id(),
                    bar_rect,
                    uv,
                    Color32::from_white_alpha(if is_dark { 68 } else { 110 }),
                );
            }
            let top_scrim = if is_dark {
                Color32::from_rgba_unmultiplied(6, 8, 12, 74)
            } else {
                Color32::from_rgba_unmultiplied(248, 246, 242, 182)
            };
            ui.painter().rect_filled(bar_rect, CornerRadius::ZERO, top_scrim);

            // Borderless native window drag handle on empty centre menu bar stretch (never intercepts menus or right cluster).
            let drag_l = bar_rect.left() + 340.0;
            let drag_r = bar_rect.right() - 400.0;
            if drag_r > drag_l + 40.0 {
                let drag_rect = Rect::from_min_max(pos2(drag_l, bar_rect.top()), pos2(drag_r, bar_rect.bottom()));
                let bar_drag = ui.interact(drag_rect, Id::unique("menubar_win_drag"), Sense::click_and_drag());
                if bar_drag.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                } else if bar_drag.double_clicked() {
                    let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                }
            }

            let inner = Rect::from_min_max(
                pos2(bar_rect.left() + 14.0, bar_rect.top()),
                pos2(bar_rect.right() - 14.0, bar_rect.bottom()),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                ui.spacing_mut().button_padding = vec2(9.0, 3.0);
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                ui.visuals_mut().widgets.inactive.bg_fill = Color32::TRANSPARENT;
                ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::NONE;
                ui.visuals_mut().widgets.hovered.weak_bg_fill = Color32::from_white_alpha(if is_dark { 36 } else { 64 });
                ui.visuals_mut().widgets.hovered.corner_radius = CornerRadius::same(10);
                ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::NONE;
                ui.visuals_mut().widgets.open.weak_bg_fill = Color32::from_white_alpha(if is_dark { 52 } else { 88 });
                ui.visuals_mut().widgets.open.corner_radius = CornerRadius::same(10);
                ui.visuals_mut().widgets.open.bg_stroke = Stroke::NONE;
                ui.visuals_mut().widgets.active.weak_bg_fill = Color32::from_white_alpha(if is_dark { 52 } else { 88 });
                ui.visuals_mut().widgets.active.bg_stroke = Stroke::NONE;

                ui.horizontal_centered(|ui| {
                    // Original Bhojanantra coffee emblem (zero Apple logo!)
                    if let Some(tex) = icons.get_themed("app", is_dark) {
                        let (ir, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                        ui.painter().image(
                            tex.id(),
                            ir,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new(active_title).font(bold_font(13.5)).color(bar_fg));
                    ui.add_space(4.0);

                    ui.menu_button(RichText::new("File").size(13.0).color(bar_fg), |ui| {
                        ui.set_min_width(210.0);
                        if registry
                            .get("pos")
                            .is_some_and(|a| a.allowed_roles().contains(&state.active_role))
                            && ui.add_sized([ui.available_width(), 32.0], Button::new("Open POS")).clicked()
                        {
                            if let Some(a) = registry.get("pos") {
                                prefs.open_or_focus("pos", a.default_size(), screen);
                            }
                            ui.close();
                        }
                        if ui.add_sized([ui.available_width(), 32.0], Button::new("Onboarding Wizard")).clicked() {
                            state.open_onboarding_wizard();
                            ui.close();
                        }
                        if ui.add_sized([ui.available_width(), 32.0], Button::new("Lock Screen")).clicked() {
                            state.screen_locked = true;
                            ui.close();
                        }
                        if ui.add_sized([ui.available_width(), 32.0], Button::new("Sign Out")).clicked() {
                            state.authenticated = false;
                            ui.close();
                        }
                        ui.separator();
                        if ui.add_sized([ui.available_width(), 32.0], Button::new("Quit")).clicked() {
                            actions.quit_requested = true;
                            ui.close();
                        }
                    });

                    ui.menu_button(RichText::new("View").size(13.0).color(bar_fg), |ui| {
                        ui.set_min_width(220.0);
                        let toggle_lbl = if drawer.open { "Hide App Drawer" } else { "Open App Drawer (Cmd+K)" };
                        if ui.add_sized([ui.available_width(), 32.0], Button::new(toggle_lbl)).clicked() {
                            drawer.toggle();
                            ui.close();
                        }
                        let mode_lbl = if state.theme == ThemeMode::Dark { "Light Mode" } else { "Dark Mode" };
                        if ui.add_sized([ui.available_width(), 32.0], Button::new(mode_lbl)).clicked() {
                            state.theme = if state.theme == ThemeMode::Dark { ThemeMode::Light } else { ThemeMode::Dark };
                            ui.close();
                        }
                        let is_fs = ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false));
                        let fs_lbl = if is_fs {
                            "Exit Fullscreen (Ctrl/Cmd+F)"
                        } else {
                            "Enter Fullscreen (Ctrl/Cmd+F)"
                        };
                        if ui.add_sized([ui.available_width(), 32.0], Button::new(fs_lbl)).clicked() {
                            actions.toggle_fullscreen = true;
                            ui.close();
                        }
                        ui.separator();
                        if ui.add_sized([ui.available_width(), 32.0], Button::new("Reset Window Layout")).clicked() {
                            actions.reset_layout = true;
                            ui.close();
                        }
                    });

                    ui.menu_button(RichText::new("Window").size(13.0).color(bar_fg), |ui| {
                        ui.set_min_width(230.0);
                        if ui.add_sized([ui.available_width(), 32.0], Button::new("Auto-Arrange Windows (Cmd+Shift+A)")).clicked() {
                            actions.auto_arrange = true;
                            ui.close();
                        }
                        if ui.add_sized([ui.available_width(), 32.0], Button::new("Reset Window Layout")).clicked() {
                            actions.reset_layout = true;
                            ui.close();
                        }
                        ui.separator();
                        let mut win_apps = registry.visible_for(state.active_role);
                        win_apps.sort_by_key(|a| a.title().to_ascii_lowercase());
                        for app in win_apps {
                            let open = prefs.windows.get(app.id()).is_some_and(|w| w.open);
                            let label = if open { format!("{} (Open)", app.title()) } else { app.title().to_owned() };
                            if ui.add_sized([ui.available_width(), 30.0], Button::new(label)).clicked() {
                                prefs.open_or_focus(app.id(), app.default_size(), screen);
                                ui.close();
                            }
                        }
                    });

                    ui.menu_button(RichText::new("Help").size(13.0).color(bar_fg), |ui| {
                        ui.set_min_width(240.0);
                        ui.label(RichText::new(brand::APP_DISPLAY_BRAND).size(12.5).color(colors.ink));
                        ui.separator();
                        if ui.add_sized([ui.available_width(), 30.0], Button::new("Copy info@agrigence.in")).clicked() {
                            ctx.copy_text(brand::SUPPORT_EMAIL.to_owned());
                            state.push_toast(ToastKind::Success, "Copied info@agrigence.in");
                            ui.close();
                        }
                    });

                    // Right-aligned live status cluster (exact Image 2 spacing & sleek translucent glass icons)
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;

                        // Date & Time button opens Liquid Glass Notification Center!
                        let unread = notifications::unread_count();
                        let dt_g = ui.painter().layout_no_wrap(date_text.clone(), bold_font(12.8), bar_fg);
                        let dt_w = dt_g.size().x + if unread > 0 { 22.0 } else { 14.0 };
                        let (dt_r, dt_resp) = ui.allocate_exact_size(vec2(dt_w, 24.0), Sense::click());
                        let dt_resp = dt_resp.on_hover_text("Toggle Notification Center");
                        if *notif_center_open || dt_resp.hovered() {
                            ui.painter().rect_filled(dt_r, CornerRadius::same(10), Color32::from_white_alpha(if *notif_center_open { 52 } else { 32 }));
                        }
                        ui.painter().galley(pos2(dt_r.left() + 7.0, dt_r.center().y - dt_g.size().y * 0.5), dt_g, bar_fg);
                        if unread > 0 {
                            ui.painter().circle_filled(pos2(dt_r.right() - 7.0, dt_r.center().y), 3.6, Color32::from_rgb(0xFF, 0x9A, 0x5C));
                        }
                        if dt_resp.clicked() {
                            *notif_center_open = !*notif_center_open;
                            *control_center_open = false;
                            if *notif_center_open {
                                notifications::mark_all_read();
                            }
                        }

                        // Vector Control Center sliders icon (exact sleek dual-pill toggle icon from Image 2!)
                        let (cc_r, cc_resp) = ui.allocate_exact_size(vec2(26.0, 24.0), Sense::click());
                        let cc_resp = cc_resp.on_hover_text("Quick Control Center");
                        if *control_center_open || cc_resp.hovered() {
                            ui.painter().rect_filled(cc_r, CornerRadius::same(8), Color32::from_white_alpha(if *control_center_open { 52 } else { 32 }));
                        }
                        let top_pill = Rect::from_center_size(pos2(cc_r.center().x, cc_r.center().y - 3.8), vec2(14.0, 6.2));
                        let bot_pill = Rect::from_center_size(pos2(cc_r.center().x, cc_r.center().y + 3.8), vec2(14.0, 6.2));
                        ui.painter().rect_stroke(top_pill, CornerRadius::same(3), Stroke::new(1.2, bar_fg), StrokeKind::Inside);
                        ui.painter().circle_filled(pos2(top_pill.left() + 3.2, top_pill.center().y), 2.1, bar_fg);
                        ui.painter().rect_stroke(bot_pill, CornerRadius::same(3), Stroke::new(1.2, bar_fg), StrokeKind::Inside);
                        ui.painter().circle_filled(pos2(bot_pill.right() - 3.2, bot_pill.center().y), 2.1, bar_fg);
                        if cc_resp.clicked() {
                            *control_center_open = !*control_center_open;
                            *notif_center_open = false;
                        }

                        // Interactive Outlet & Workspace Role Switcher pill (full parity with past left rail!)
                        let outlet_short = if state.selected_outlet_id == "all" {
                            "All".to_owned()
                        } else {
                            state
                                .active_outlet()
                                .map(|o| o.code.clone())
                                .unwrap_or_else(|| "Outlet".to_owned())
                        };
                        let pill_text = format!("{role_badge} · {outlet_short}");
                        Frame::new()
                            .fill(Color32::from_white_alpha(if is_dark { 34 } else { 70 }))
                            .stroke(Stroke::new(0.8, Color32::from_white_alpha(if is_dark { 58 } else { 95 })))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Margin::symmetric(6, 0))
                            .show(ui, |ui| {
                                ui.menu_button(RichText::new(pill_text).font(bold_font(11.5)).color(bar_fg), |ui| {
                                    ui.set_min_width(220.0);
                                    let multi_branch = state.can_manage_multiple_outlets();
                                    ui.label(
                                        RichText::new(if multi_branch {
                                            "OUTLET (MULTI-BRANCH)"
                                        } else {
                                            "OUTLET (1-BRANCH LIMIT)"
                                        })
                                        .font(bold_font(11.0))
                                        .color(colors.muted),
                                    );
                                    if multi_branch {
                                        if ui.selectable_label(state.selected_outlet_id == "all", "All Outlets (Multi-Branch)").clicked() {
                                            state.select_outlet("all".into());
                                            ui.close();
                                        }
                                        let outlets_list: Vec<(String, String)> = state
                                            .outlets
                                            .iter()
                                            .map(|o| (o.id.clone(), format!("{} · {}", o.code, o.name)))
                                            .collect();
                                        for (oid, lbl) in outlets_list {
                                            if ui.selectable_label(state.selected_outlet_id == oid, lbl).clicked() {
                                                state.select_outlet(oid);
                                                ui.close();
                                            }
                                        }
                                    } else {
                                        let assigned = state
                                            .outlets
                                            .iter()
                                            .find(|o| o.id == state.assigned_outlet_id)
                                            .map(|o| format!("{} · {}", o.code, o.name))
                                            .unwrap_or_else(|| "Assigned Branch".to_owned());
                                        ui.label(RichText::new(format!("{assigned} (Locked)")).size(12.2).color(colors.ink));
                                    }
                                    ui.separator();
                                    ui.label(RichText::new("WORKSPACE ROLE").font(bold_font(11.0)).color(colors.muted));
                                    for role in Role::ALL {
                                        if ui.selectable_label(state.active_role == role, role.label()).clicked() {
                                            state.switch_role(role);
                                            ui.close();
                                        }
                                    }
                                });
                            });

                        // Real live WhatsApp status indicator (click opens WhatsApp app)
                        let short_wa = if wa_text.contains("Ready") { "WA Ready" } else if wa_text.contains("Starting") { "WA Starting" } else if wa_text.contains("Busy") { "WA Busy" } else { "CWC WA" };
                        let wg = ui.painter().layout_no_wrap(short_wa.to_owned(), egui::FontId::proportional(12.2), bar_muted);
                        let (wr, wresp) = ui.allocate_exact_size(vec2(wg.size().x + 20.0, 22.0), Sense::click());
                        let wresp = wresp.on_hover_text(wa_text);
                        if wresp.hovered() {
                            ui.painter().rect_filled(wr, CornerRadius::same(8), Color32::from_white_alpha(28));
                        }
                        ui.painter().circle_filled(pos2(wr.left() + 6.0, wr.center().y), 3.6, wa_dot);
                        ui.painter().galley(pos2(wr.left() + 14.0, wr.center().y - wg.size().y * 0.5), wg, bar_fg);
                        if wresp.clicked() {
                            if let Some(a) = registry.get("whatsapp") {
                                prefs.open_or_focus("whatsapp", a.default_size(), screen);
                            }
                        }

                        // Compact Fullscreen toggle icon button (shortcut: Ctrl/Cmd+F)
                        let is_fs = ui.ctx().input(|i| i.viewport().fullscreen.unwrap_or(false));
                        let (fr, fresp) = ui.allocate_exact_size(vec2(26.0, 22.0), Sense::click());
                        let fresp = fresp.on_hover_text(if is_fs {
                            "Exit Fullscreen (Ctrl/Cmd+F)"
                        } else {
                            "Enter Fullscreen (Ctrl/Cmd+F)"
                        });
                        if fresp.hovered() {
                            ui.painter().rect_filled(fr, CornerRadius::same(7), Color32::from_white_alpha(28));
                        }
                        let fc = fr.center();
                        let s = 5.5f32;
                        let st = Stroke::new(1.3, bar_fg);
                        if is_fs {
                            // Inward corner brackets (exit fullscreen)
                            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                                let p0 = pos2(fc.x + dx * 2.0, fc.y + dy * 2.0);
                                ui.painter().line_segment([p0, pos2(p0.x + dx * 3.2, p0.y)], st);
                                ui.painter().line_segment([p0, pos2(p0.x, p0.y + dy * 3.2)], st);
                            }
                        } else {
                            // Outward corner brackets (enter fullscreen)
                            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                                let p0 = pos2(fc.x + dx * s, fc.y + dy * s);
                                ui.painter().line_segment([p0, pos2(p0.x - dx * 3.2, p0.y)], st);
                                ui.painter().line_segment([p0, pos2(p0.x, p0.y - dy * 3.2)], st);
                            }
                        }
                        if fresp.clicked() {
                            actions.toggle_fullscreen = true;
                        }
                    });
                });
            });
        });
}

/// Floating Liquid Glass Quick Control Center popover (toggled from top-right sliders icon).
#[allow(clippy::too_many_arguments)]
fn render_control_center(
    ctx: &Context,
    screen: Rect,
    prefs: &mut DesktopShellPrefs,
    wallpaper_paused: bool,
    wallpaper_finished: bool,
    state: &mut AppState,
    colors: &ShellColors,
    backdrop: Option<GlassBackdrop<'_>>,
    right_inset: f32,
    actions: &mut ShellActions,
) -> bool {
    let is_dark = colors.is_dark;
    let panel_w = 296.0f32;
    let panel_h = 278.0f32;
    let rect = Rect::from_min_size(
        pos2(screen.right() - right_inset - panel_w - 14.0, screen.top() + MENU_BAR_H + 10.0),
        vec2(panel_w, panel_h),
    );
    let mut close = false;

    Area::new(Id::unique("control_center_scrim"))
        .fixed_pos(screen.min)
        .order(Order::Foreground)
        .interactable(true)
        .show(ctx, |ui| {
            let r = ui.allocate_rect(Rect::from_min_max(pos2(screen.left(), screen.top() + MENU_BAR_H), screen.max), Sense::click());
            if r.clicked() {
                close = true;
            }
        });

    let ink = if is_dark { Color32::from_rgb(248, 248, 252) } else { colors.ink };
    let muted = if is_dark { Color32::from_rgba_unmultiplied(206, 208, 218, 215) } else { colors.muted };
    let glass_btn_bg = if is_dark { Color32::from_rgba_unmultiplied(255, 255, 255, 26) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 16) };
    let glass_btn_stroke = Stroke::new(1.0, if is_dark { Color32::from_rgba_unmultiplied(255, 255, 255, 58) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 28) });

    Area::new(Id::unique("control_center_panel"))
        .fixed_pos(rect.min)
        .order(Order::Tooltip)
        .interactable(true)
        .show(ctx, |ui| {
            paint_liquid_glass(ui.painter(), rect, 26.0, is_dark, prefs.glass_solidity, backdrop, 1.0);
            let inner = rect.shrink2(vec2(18.0, 18.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.spacing_mut().interact_size.y = 22.0;
                ui.label(RichText::new("Control Center").font(bold_font(14.5)).color(ink));
                ui.add_space(12.0);

                ui.horizontal(|ui| {
                    let theme_lbl = if is_dark { "Dark Mode" } else { "Light Mode" };
                    if ui.add_sized([124.0, 40.0], Button::new(RichText::new(theme_lbl).font(bold_font(12.5)).color(ink)).fill(glass_btn_bg).stroke(glass_btn_stroke).corner_radius(CornerRadius::same(14))).clicked() {
                        state.theme = if is_dark { ThemeMode::Light } else { ThemeMode::Dark };
                    }
                    let wp_lbl = if wallpaper_finished {
                        "Replay Wall"
                    } else if wallpaper_paused {
                        "Play Wall"
                    } else {
                        "Pause Wall"
                    };
                    if ui.add_sized([124.0, 40.0], Button::new(RichText::new(wp_lbl).font(bold_font(12.5)).color(ink)).fill(glass_btn_bg).stroke(glass_btn_stroke).corner_radius(CornerRadius::same(14))).clicked() {
                        actions.toggle_wallpaper_pause = true;
                    }
                });
                ui.add_space(14.0);
                ui.label(RichText::new(format!("Liquid Glass ({:.0}%)", prefs.glass_solidity * 100.0)).size(12.5).color(muted));
                ui.add_space(4.0);
                let mut gs = prefs.glass_solidity;
                if ui.add(egui::Slider::new(&mut gs, 0.25..=0.95).show_value(false)).changed() {
                    prefs.glass_solidity = gs;
                    prefs.dirty = true;
                }
                ui.add_space(10.0);
                let mut sys_n = prefs.system_notifications;
                if ui.checkbox(&mut sys_n, RichText::new("System order alert & sound").size(12.5).color(ink)).changed() {
                    actions.toggle_system_notifications = Some(sys_n);
                }
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.add_sized([124.0, 38.0], Button::new(RichText::new("All Tools").font(bold_font(12.5)).color(ink)).fill(glass_btn_bg).stroke(glass_btn_stroke).corner_radius(CornerRadius::same(14))).clicked() {
                        actions.toggle_drawer = true;
                        close = true;
                    }
                    if ui.add_sized([124.0, 38.0], Button::new(RichText::new("Test Alert").font(bold_font(12.5)).color(ink)).fill(glass_btn_bg).stroke(glass_btn_stroke).corner_radius(CornerRadius::same(14))).clicked() {
                        actions.send_test_notification = true;
                        close = true;
                    }
                });
            });
        });
    close
}
