//! Single `DesktopApp` trait and central registry of all BHOJANTRA desktop apps.
//! Every app renders its real live Rust view right inside its floating shell window —
//! zero routes ever fall back to the old Classic UI.

use crate::shell::dock::ShellDockInfo;
use crate::shell::{ShellActions, ShellColors, ShellWallpaperInfo};
use crate::theme::{bold_font, Palette};
use crate::views;
use bhojantra_core::founder::FounderTool;
use bhojantra_core::{AppState, NavSection, Role};
use egui::{vec2, Button, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Ui};

/// Sidebar entry rendered inside an app window's edge-to-edge 216 px sidebar.
pub struct SidebarItem {
    pub label: &'static str,
    pub badge_color: Color32,
}

/// Shared context passed into every desktop app's `ui()` call.
pub struct ShellAppCtx<'a> {
    pub state: &'a mut AppState,
    pub active_sidebar: usize,
    pub search_query: &'a str,
    pub colors: &'a ShellColors,
    pub wallpaper: &'a ShellWallpaperInfo,
    pub dock: &'a ShellDockInfo,
    pub actions: &'a mut ShellActions,
}

/// Uniform contract implemented by every app in the desktop shell.
pub trait DesktopApp: Send + Sync {
    fn id(&self) -> &'static str;
    fn title(&self) -> &'static str;
    fn dock_label(&self) -> &'static str {
        self.title()
    }
    fn icon(&self) -> &'static str;
    fn allowed_roles(&self) -> &'static [Role];
    fn sidebar_items(&self) -> &'static [SidebarItem];
    fn show_in_dock(&self) -> bool {
        true
    }
    fn default_size(&self) -> [f32; 2] {
        [980.0, 640.0]
    }
    fn is_planned(&self) -> bool {
        false
    }
    /// Returns `true` when the app manages its own independent internal scroll panes
    /// (so the shell skips wrapping it inside a shared outer vertical `ScrollArea`).
    fn handles_own_scroll(&self, _active_sidebar: usize) -> bool {
        false
    }
    /// Role & capability gate for individual sidebar entries inside this window.
    fn is_sidebar_allowed(&self, _idx: usize, _state: &AppState) -> bool {
        true
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>);
}

const ROLES_ALL: &[Role] = &[
    Role::Founder,
    Role::Owner,
    Role::Admin,
    Role::Manager,
    Role::Accountant,
    Role::Auditor,
    Role::Biller,
    Role::OrderTaker,
    Role::Chef,
    Role::Employee,
];
const ROLES_POS: &[Role] = &[
    Role::Founder,
    Role::Owner,
    Role::Admin,
    Role::Manager,
    Role::Biller,
    Role::OrderTaker,
];
const ROLES_KITCHEN: &[Role] = &[
    Role::Founder,
    Role::Owner,
    Role::Admin,
    Role::Manager,
    Role::Chef,
];
const ROLES_MENU: &[Role] = &[
    Role::Founder,
    Role::Owner,
    Role::Admin,
    Role::Manager,
    Role::Biller,
    Role::OrderTaker,
];
const ROLES_BILLS: &[Role] = &[
    Role::Founder,
    Role::Owner,
    Role::Admin,
    Role::Accountant,
    Role::Auditor,
    Role::Manager,
    Role::Biller,
];
const ROLES_WHATSAPP: &[Role] = &[Role::Founder, Role::Owner, Role::Admin, Role::Manager];
const ROLES_ATTENDANCE: &[Role] = &[
    Role::Founder,
    Role::Owner,
    Role::Admin,
    Role::Manager,
];
const ROLES_ADMIN_OPS: &[Role] = &[Role::Founder, Role::Owner, Role::Admin, Role::Manager];
const ROLES_FINANCE: &[Role] = &[
    Role::Founder,
    Role::Owner,
    Role::Admin,
    Role::Accountant,
    Role::Auditor,
    Role::Manager,
];
const ROLES_HR: &[Role] = &[Role::Founder, Role::Owner, Role::Admin, Role::Manager];

pub(crate) fn view_palette(state: &AppState) -> Palette {
    Palette::for_mode(state.theme, state.settings.glass_intensity)
}

struct PosApp;
impl DesktopApp for PosApp {
    fn id(&self) -> &'static str { "pos" }
    fn title(&self) -> &'static str { "POS" }
    fn icon(&self) -> &'static str { "pos" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_POS }
    fn default_size(&self) -> [f32; 2] { [1080.0, 680.0] }
    fn handles_own_scroll(&self, active_sidebar: usize) -> bool {
        active_sidebar == 0
    }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "Register", badge_color: Color32::from_rgb(0xC2, 0x57, 0x1A) },
            SidebarItem { label: "Orders & Bills", badge_color: Color32::from_rgb(0xD9, 0x77, 0x24) },
            SidebarItem { label: "Cash Counter", badge_color: Color32::from_rgb(0x8A, 0x5A, 0x00) },
            SidebarItem { label: "Draft Bills", badge_color: Color32::from_rgb(0xB8, 0x6B, 0x00) },
            SidebarItem { label: "Online Orders", badge_color: Color32::from_rgb(0x1D, 0x7E, 0x4A) },
        ];
        ITEMS
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        match ctx.active_sidebar {
            1 => views::orders::render(ui, ctx.state, &p),
            2 => views::cashbook::render(ui, ctx.state, &p),
            3 => {
                crate::widgets::section_header(
                    ui,
                    "Draft & Unpaid Bills",
                    "Hold unpaid bills and settle them later by Cash or UPI.",
                    &p,
                );
                ui.add_space(10.0);
                views::pos::render_drafts_list(ui, ctx.state, &p);
            }
            4 => {
                crate::widgets::section_header(
                    ui,
                    "Online Orders",
                    "Incoming QR Menu and WhatsApp orders — accept, collect payment, and mark delivered.",
                    &p,
                );
                ui.add_space(10.0);
                views::pos::render_online_orders_list(ui, ctx.state, &p);
            }
            _ => {
                if !ctx.search_query.trim().is_empty() && ctx.state.pos_search.is_empty() {
                    ctx.state.pos_search = ctx.search_query.trim().to_owned();
                }
                views::pos::render(ui, ctx.state, &p);
            }
        }
    }
}

struct KitchenApp;
impl DesktopApp for KitchenApp {
    fn id(&self) -> &'static str { "kitchen" }
    fn title(&self) -> &'static str { "Kitchen" }
    fn icon(&self) -> &'static str { "kitchen" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_KITCHEN }
    fn default_size(&self) -> [f32; 2] { [1020.0, 640.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "Live KDS", badge_color: Color32::from_rgb(0xB3, 0x26, 0x1E) },
            SidebarItem { label: "Orders Queue", badge_color: Color32::from_rgb(0xD9, 0x77, 0x24) },
        ];
        ITEMS
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        match ctx.active_sidebar {
            1 => views::orders::render(ui, ctx.state, &p),
            _ => views::kds::render(ui, ctx.state, &p),
        }
    }
}

struct MenuQrApp;
impl DesktopApp for MenuQrApp {
    fn id(&self) -> &'static str { "menu_qr" }
    fn title(&self) -> &'static str { "Menu & QR" }
    fn icon(&self) -> &'static str { "menu_qr" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_MENU }
    fn default_size(&self) -> [f32; 2] { [1020.0, 660.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "Menu Catalog", badge_color: Color32::from_rgb(0x8A, 0x5A, 0x00) },
            SidebarItem { label: "Branch QR Menu", badge_color: Color32::from_rgb(0x1D, 0x7E, 0x4A) },
            SidebarItem { label: "Tables & Rooms", badge_color: Color32::from_rgb(0x0B, 0x6E, 0x75) },
            SidebarItem { label: "Inventory", badge_color: Color32::from_rgb(0x35, 0x60, 0x8F) },
        ];
        ITEMS
    }
    fn is_sidebar_allowed(&self, idx: usize, state: &AppState) -> bool {
        match idx {
            2 => {
                let c = &state.settings.capabilities;
                c.tables_floor_plan_enabled || c.guest_rooms_enabled || c.pickup_points_enabled
            }
            3 => NavSection::Inventory.visible_for(state.active_role, &state.settings),
            _ => true,
        }
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        match ctx.active_sidebar {
            1 => views::catalog::render_qr_only(ui, ctx.state, &p),
            2 => {
                let c = &ctx.state.settings.capabilities;
                if !c.tables_floor_plan_enabled && !c.guest_rooms_enabled && !c.pickup_points_enabled {
                    crate::widgets::glass_card(ui, &p, |ui| {
                        ui.label(RichText::new("Tables, Rooms & Pickup Disabled").size(16.0).strong().color(p.ink));
                        ui.label(
                            RichText::new("Go to Settings > Modules & Opt-In to enable Dining Tables, Guest Rooms, or Pickup Points.")
                                .size(12.5)
                                .color(p.muted),
                        );
                    });
                } else {
                    views::tables::render(ui, ctx.state, &p);
                }
            }
            3 => views::inventory::render(ui, ctx.state, &p),
            _ => views::catalog::render_menu_only(ui, ctx.state, &p),
        }
    }
}

struct BillsApp;
impl DesktopApp for BillsApp {
    fn id(&self) -> &'static str { "bills" }
    fn title(&self) -> &'static str { "Bills" }
    fn icon(&self) -> &'static str { "bills" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_BILLS }
    fn default_size(&self) -> [f32; 2] { [1000.0, 640.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "All Bills", badge_color: Color32::from_rgb(0x35, 0x60, 0x8F) },
            SidebarItem { label: "Reports", badge_color: Color32::from_rgb(0x5B, 0x45, 0xA8) },
            SidebarItem { label: "Cash Counter", badge_color: Color32::from_rgb(0x14, 0x72, 0x3A) },
        ];
        ITEMS
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        match ctx.active_sidebar {
            1 => views::reports::render(ui, ctx.state, &p),
            2 => views::cashbook::render(ui, ctx.state, &p),
            _ => views::orders::render(ui, ctx.state, &p),
        }
    }
}

struct WhatsAppApp;
impl DesktopApp for WhatsAppApp {
    fn id(&self) -> &'static str { "whatsapp" }
    fn title(&self) -> &'static str { "WhatsApp" }
    fn icon(&self) -> &'static str { "whatsapp" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_WHATSAPP }
    fn default_size(&self) -> [f32; 2] { [1000.0, 660.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "WhatsApp", badge_color: Color32::from_rgb(0x14, 0x72, 0x3A) },
            SidebarItem { label: "Email & SMS", badge_color: Color32::from_rgb(0x35, 0x60, 0x8F) },
            SidebarItem { label: "External Setup", badge_color: Color32::from_rgb(0x63, 0x63, 0x69) },
            SidebarItem { label: "AI Chatbot", badge_color: Color32::from_rgb(0x8B, 0x5C, 0xF6) },
        ];
        ITEMS
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        match ctx.active_sidebar {
            1 => views::comms::render(ui, ctx.state, &p),
            2 => views::comms::render_openwa_setup_panel(ui, ctx.state, &p),
            3 => views::micro_llm_ui::render_tab(ui, ctx.state, &p),
            _ => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Unified WhatsApp · Powered by OpenWA (updates disabled)")
                            .size(12.2)
                            .color(ctx.colors.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let gbtn = Button::new(RichText::new("First-Time Guide").font(bold_font(12.0)).color(ctx.colors.ink))
                            .fill(ctx.colors.content_elev)
                            .stroke(Stroke::new(1.0, ctx.colors.border))
                            .corner_radius(CornerRadius::same(10))
                            .min_size(vec2(126.0, 28.0));
                        if ui.add(gbtn).clicked() {
                            ctx.actions.reopen_wa_tutorial = true;
                        }
                    });
                });
                ui.add_space(6.0);
                views::openwa_panel::render(ui, ctx.state, &p);
            }
        }
    }
}

struct AttendanceApp;
impl DesktopApp for AttendanceApp {
    fn id(&self) -> &'static str { "attendance" }
    fn title(&self) -> &'static str { "Attendance" }
    fn icon(&self) -> &'static str { "attendance" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_ATTENDANCE }
    fn default_size(&self) -> [f32; 2] { [980.0, 640.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "Staff & Shifts", badge_color: Color32::from_rgb(0x5B, 0x45, 0xA8) },
            SidebarItem { label: "HR & Payroll", badge_color: Color32::from_rgb(0x0B, 0x6E, 0x75) },
        ];
        ITEMS
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        match ctx.active_sidebar {
            1 => views::hr::render(ui, ctx.state, &p),
            _ => views::staff::render(ui, ctx.state, &p),
        }
    }
}

struct KioskApp;
impl DesktopApp for KioskApp {
    fn id(&self) -> &'static str { "kiosk" }
    fn title(&self) -> &'static str { "Kiosk" }
    fn icon(&self) -> &'static str { "kiosk" }
    fn allowed_roles(&self) -> &'static [Role] { &[Role::Founder, Role::Owner, Role::Admin] }
    fn default_size(&self) -> [f32; 2] { [960.0, 640.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "Lockdown Rules", badge_color: Color32::from_rgb(0x4A, 0x4A, 0x52) },
        ];
        ITEMS
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        views::kiosk_ui::render(ui, ctx.state, &p);
    }
}

struct ServicesApp;
impl DesktopApp for ServicesApp {
    fn id(&self) -> &'static str { "services" }
    fn title(&self) -> &'static str { "Services" }
    fn icon(&self) -> &'static str { "services" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_ADMIN_OPS }
    fn default_size(&self) -> [f32; 2] { [980.0, 640.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "Local Stack", badge_color: Color32::from_rgb(0x0B, 0x6E, 0x75) },
            SidebarItem { label: "Micro-LLM", badge_color: Color32::from_rgb(0x35, 0x60, 0x8F) },
        ];
        ITEMS
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        match ctx.active_sidebar {
            1 => views::micro_llm_ui::render_tab(ui, ctx.state, &p),
            _ => views::service_hub_ui::render(ui, ctx.state, &p),
        }
    }
}

struct SettingsApp;
impl DesktopApp for SettingsApp {
    fn id(&self) -> &'static str { "settings" }
    fn title(&self) -> &'static str { "Settings" }
    fn icon(&self) -> &'static str { "settings" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_ALL }
    fn default_size(&self) -> [f32; 2] { [1020.0, 680.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        crate::shell::settings_ui::SETTINGS_SIDEBAR
    }
    fn is_sidebar_allowed(&self, idx: usize, state: &AppState) -> bool {
        crate::shell::settings_ui::is_pane_allowed_for_role(idx, state.active_role)
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        crate::shell::settings_ui::render(ui, ctx);
    }
}

struct AccountsApp;
impl DesktopApp for AccountsApp {
    fn id(&self) -> &'static str { "accounts" }
    fn title(&self) -> &'static str { "Accounts" }
    fn icon(&self) -> &'static str { "accounts" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_FINANCE }
    fn default_size(&self) -> [f32; 2] { [1020.0, 660.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "Finance & P&L", badge_color: Color32::from_rgb(0x14, 0x72, 0x3A) },
            SidebarItem { label: "Reports", badge_color: Color32::from_rgb(0x35, 0x60, 0x8F) },
            SidebarItem { label: "Franchise", badge_color: Color32::from_rgb(0x8A, 0x5A, 0x00) },
        ];
        ITEMS
    }
    fn is_sidebar_allowed(&self, idx: usize, state: &AppState) -> bool {
        match idx {
            2 => NavSection::Franchise.visible_for(state.active_role, &state.settings),
            _ => true,
        }
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        match ctx.active_sidebar {
            1 => views::reports::render(ui, ctx.state, &p),
            2 => views::franchise::render(ui, ctx.state, &p),
            _ => views::finance::render(ui, ctx.state, &p),
        }
    }
}

struct HrApp;
impl DesktopApp for HrApp {
    fn id(&self) -> &'static str { "hr" }
    fn title(&self) -> &'static str { "HR" }
    fn icon(&self) -> &'static str { "hr" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_HR }
    fn default_size(&self) -> [f32; 2] { [1020.0, 660.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "HR & Payroll", badge_color: Color32::from_rgb(0x5B, 0x45, 0xA8) },
            SidebarItem { label: "Staff Portal", badge_color: Color32::from_rgb(0x0B, 0x6E, 0x75) },
        ];
        ITEMS
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        match ctx.active_sidebar {
            1 => views::staff::render(ui, ctx.state, &p),
            _ => views::hr::render(ui, ctx.state, &p),
        }
    }
}

/// Hosts every remaining App Drawer tool (`Overview`, `Founder Hub`, `Inventory`,
/// `Tables & Rooms`, `Cash Counter`, `Ops & Approvals`, `Reports`, `Franchise`,
/// `Staff Portal`) inside the floating Liquid Glass Desktop Shell — hidden from the
/// pinned Dock so the tray stays compact while zero routes leave the shell.
struct WorkspaceApp;
impl DesktopApp for WorkspaceApp {
    fn id(&self) -> &'static str { "workspace" }
    fn title(&self) -> &'static str { "Workspace" }
    fn icon(&self) -> &'static str { "app" }
    fn allowed_roles(&self) -> &'static [Role] { ROLES_ALL }
    fn show_in_dock(&self) -> bool { false }
    fn default_size(&self) -> [f32; 2] { [1040.0, 660.0] }
    fn sidebar_items(&self) -> &'static [SidebarItem] {
        const ITEMS: &[SidebarItem] = &[
            SidebarItem { label: "Overview", badge_color: Color32::from_rgb(0x35, 0x60, 0x8F) },
            SidebarItem { label: "Founder Hub", badge_color: Color32::from_rgb(0xC2, 0x57, 0x1A) },
            SidebarItem { label: "Inventory", badge_color: Color32::from_rgb(0x0B, 0x6E, 0x75) },
            SidebarItem { label: "Tables & Rooms", badge_color: Color32::from_rgb(0x8A, 0x5A, 0x00) },
            SidebarItem { label: "Cash Counter", badge_color: Color32::from_rgb(0x14, 0x72, 0x3A) },
            SidebarItem { label: "Ops & Approvals", badge_color: Color32::from_rgb(0xB3, 0x26, 0x1E) },
            SidebarItem { label: "Reports", badge_color: Color32::from_rgb(0x5B, 0x45, 0xA8) },
            SidebarItem { label: "Franchise", badge_color: Color32::from_rgb(0xD9, 0x77, 0x24) },
            SidebarItem { label: "Staff Portal", badge_color: Color32::from_rgb(0x63, 0x63, 0x69) },
        ];
        ITEMS
    }
    fn is_sidebar_allowed(&self, idx: usize, state: &AppState) -> bool {
        let role = state.active_role;
        match idx {
            0 => NavSection::Dashboard.visible_for(role, &state.settings),
            1 => matches!(role, Role::Founder | Role::Owner | Role::Admin),
            2 => NavSection::Inventory.visible_for(role, &state.settings),
            3 => NavSection::TablesRooms.visible_for(role, &state.settings),
            4 => NavSection::Cashbook.visible_for(role, &state.settings),
            5 => NavSection::OpsTasks.visible_for(role, &state.settings),
            6 => NavSection::Reports.visible_for(role, &state.settings),
            7 => NavSection::Franchise.visible_for(role, &state.settings),
            _ => true,
        }
    }
    fn ui(&self, ui: &mut Ui, ctx: &mut ShellAppCtx<'_>) {
        let p = view_palette(ctx.state);
        let role = ctx.state.active_role;
        let allowed = match ctx.active_sidebar {
            0 => NavSection::Dashboard.visible_for(role, &ctx.state.settings),
            1 => matches!(role, Role::Founder | Role::Owner | Role::Admin),
            2 => NavSection::Inventory.visible_for(role, &ctx.state.settings),
            3 => NavSection::TablesRooms.visible_for(role, &ctx.state.settings),
            4 => NavSection::Cashbook.visible_for(role, &ctx.state.settings),
            5 => NavSection::OpsTasks.visible_for(role, &ctx.state.settings),
            6 => NavSection::Reports.visible_for(role, &ctx.state.settings),
            7 => NavSection::Franchise.visible_for(role, &ctx.state.settings),
            _ => true,
        };
        if !allowed {
            crate::widgets::glass_card(ui, &p, |ui| {
                ui.label(RichText::new("Tool Inactive for Current Role").size(16.0).strong().color(p.ink));
                ui.label(
                    RichText::new(format!(
                        "Role '{}' does not have access to this workspace tool. It is kept sleeping/inactive.",
                        role.label()
                    ))
                    .size(12.5)
                    .color(p.muted),
                );
            });
            return;
        }
        ctx.state.founder_hub.show_founder_sidebar = ctx.active_sidebar == 1;
        match ctx.active_sidebar {
            0 => {
                ctx.state.active_section = NavSection::Dashboard;
                views::dashboard::render(ui, ctx.state, &p);
            }
            1 => {
                // Full 27-tool Founder switcher (exact parity with past Founder rail)
                Frame::new()
                    .fill(p.surface_elev)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            let mut sorted_tools: Vec<FounderTool> = FounderTool::ALL
                                .into_iter()
                                .filter(|t| ctx.state.founder_hub.is_founder_tool_enabled(*t))
                                .collect();
                            sorted_tools.sort_by_key(|t| t.label().to_ascii_lowercase());
                            for tool in sorted_tools {
                                let active = ctx.state.founder_hub.active_tool == tool;
                                if crate::widgets::chip_tab(ui, tool.label(), active, &p).clicked() {
                                    ctx.state.open_founder_tool(tool);
                                }
                            }
                        });
                    });
                ui.add_space(10.0);
                views::founder_tools::render(ui, ctx.state, &p);
            }
            2 => {
                ctx.state.active_section = NavSection::Inventory;
                views::inventory::render(ui, ctx.state, &p);
            }
            3 => {
                ctx.state.active_section = NavSection::TablesRooms;
                views::tables::render(ui, ctx.state, &p);
            }
            4 => {
                ctx.state.active_section = NavSection::Cashbook;
                views::cashbook::render(ui, ctx.state, &p);
            }
            5 => {
                ctx.state.active_section = NavSection::OpsTasks;
                views::ops::render(ui, ctx.state, &p);
            }
            6 => {
                ctx.state.active_section = NavSection::Reports;
                views::reports::render(ui, ctx.state, &p);
            }
            7 => {
                ctx.state.active_section = NavSection::Franchise;
                views::franchise::render(ui, ctx.state, &p);
            }
            _ => {
                ctx.state.active_section = NavSection::StaffPortal;
                views::staff::render(ui, ctx.state, &p);
            }
        }
    }
}

/// Central registry of every desktop shell app in dock order.
pub struct AppRegistry {
    apps: Vec<Box<dyn DesktopApp>>,
}

impl AppRegistry {
    pub fn default_registry() -> Self {
        Self {
            apps: vec![
                Box::new(PosApp),
                Box::new(KitchenApp),
                Box::new(MenuQrApp),
                Box::new(BillsApp),
                Box::new(WhatsAppApp),
                Box::new(AttendanceApp),
                Box::new(KioskApp),
                Box::new(ServicesApp),
                Box::new(SettingsApp),
                Box::new(AccountsApp),
                Box::new(HrApp),
                Box::new(WorkspaceApp),
            ],
        }
    }

    pub fn all(&self) -> &[Box<dyn DesktopApp>] {
        &self.apps
    }

    pub fn get(&self, id: &str) -> Option<&dyn DesktopApp> {
        self.apps.iter().find(|a| a.id() == id).map(|b| b.as_ref())
    }

    pub fn visible_for(&self, role: Role) -> Vec<&dyn DesktopApp> {
        self.apps
            .iter()
            .filter(|a| a.allowed_roles().contains(&role))
            .map(|b| b.as_ref())
            .collect()
    }

    pub fn dock_visible_for(&self, role: Role) -> Vec<&dyn DesktopApp> {
        self.apps
            .iter()
            .filter(|a| a.show_in_dock() && a.allowed_roles().contains(&role))
            .map(|b| b.as_ref())
            .collect()
    }
}
