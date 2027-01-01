//! macOS 26/27-style Liquid Glass App Drawer (two-piece floating Search Capsule +
//! 32 px rounded category & icon launcher sheet covering ALL 111 BHOJANTRA tools).
//! Strictly original Bhojanantra icons & branding; desktop-only.

use crate::shell::apps::AppRegistry;
use crate::shell::glass::{paint_liquid_glass, GlassBackdrop};
use crate::shell::icon_catalog::TOOL_ICONS;
use crate::shell::icons::IconCache;
use crate::shell::ShellColors;
use crate::theme::bold_font;
use bhojantra_core::founder::FounderTool;
use bhojantra_core::state::{AuthTab, SettingsTab};
use bhojantra_core::{AppState, KdsQueueFilter, NavSection, Role};
use egui::{
    pos2, vec2, Align, Align2, Area, Color32, Context, CornerRadius, Id, Order, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit,
};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerCategory {
    All,
    Core,
    Founder,
    PosFloor,
    Kitchen,
    Finance,
    Inventory,
    HrStaff,
    Comms,
    Settings,
}

impl DrawerCategory {
    pub const ALL: [DrawerCategory; 10] = [
        Self::All,
        Self::Core,
        Self::Founder,
        Self::PosFloor,
        Self::Kitchen,
        Self::Finance,
        Self::Inventory,
        Self::HrStaff,
        Self::Comms,
        Self::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Core => "Core Apps",
            Self::Founder => "Founder",
            Self::PosFloor => "POS & Floor",
            Self::Kitchen => "Kitchen",
            Self::Finance => "Finance",
            Self::Inventory => "Inventory",
            Self::HrStaff => "HR & Staff",
            Self::Comms => "Comms",
            Self::Settings => "Settings",
        }
    }

    fn matches_group(self, group: &str) -> bool {
        let g = group.to_lowercase();
        match self {
            Self::All => true,
            Self::Core => false,
            Self::Founder => g.starts_with("founder"),
            Self::PosFloor => g.contains("pos") || g.contains("floor") || g.contains("tables") || g.contains("order"),
            Self::Kitchen => g.contains("kitchen") || g.contains("kds"),
            Self::Finance => g.contains("finance") || g.contains("franchise") || g.contains("reports"),
            Self::Inventory => g.contains("inventory"),
            Self::HrStaff => g.contains("hr") || g.contains("staff") || g.contains("attendance") || g.contains("auth"),
            Self::Comms => g.contains("comms") || g.contains("integrations") || g.contains("qr"),
            Self::Settings => g.contains("settings") || g.contains("kiosk") || g.contains("services"),
        }
    }
}

pub enum DrawerSelection {
    OpenShellAppTab(&'static str, usize),
    OpenFounderTool(FounderTool),
    OpenSettingsTab(SettingsTab),
    OpenKdsFilter(KdsQueueFilter),
    OpenCommsTab(u8),
    OpenTablesTab(u8),
    OpenInventoryTab(u8),
    OpenFinanceTab(u8),
    OpenFranchiseTab(u8),
    OpenReportsTab(u8),
    OpenHrTab(u8),
    OpenStaffTab(u8),
    OpenOpsTab(u8),
    OpenAuthTab(AuthTab),
}

pub struct AppDrawerState {
    pub open: bool,
    pub search: String,
    pub category: DrawerCategory,
    pub use_dark_icons: bool,
    opened_at: Option<Instant>,
    closed_at: Option<Instant>,
}

impl Default for AppDrawerState {
    fn default() -> Self {
        Self {
            open: false,
            search: String::new(),
            category: DrawerCategory::All,
            use_dark_icons: true,
            opened_at: None,
            closed_at: None,
        }
    }
}

impl AppDrawerState {
    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open = true;
            self.opened_at = Some(Instant::now());
            self.closed_at = None;
        }
    }

    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.closed_at = Some(Instant::now());
        }
    }

    fn anim_alpha(&self, ctx: &Context) -> f32 {
        let now = Instant::now();
        let dur = 0.20f32;
        if self.open {
            let t = self
                .opened_at
                .map(|o| now.duration_since(o).as_secs_f32() / dur)
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            if t < 1.0 {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            1.0 - (1.0 - t).powi(3)
        } else if let Some(c) = self.closed_at {
            let t = (now.duration_since(c).as_secs_f32() / 0.16).clamp(0.0, 1.0);
            if t < 1.0 {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            1.0 - t
        } else {
            0.0
        }
    }
}

fn map_tool_to_target(id: &str) -> DrawerSelection {
    use DrawerSelection::*;
    match id {
        // Core Desktop Shell Apps
        "pos" | "pos_suite" | "split_bill" | "coupons" | "tips" | "delivery_dispatch" => OpenShellAppTab("pos", 0),
        "kitchen" | "thermal_kot" => OpenShellAppTab("kitchen", 0),
        "kds_bar" => OpenKdsFilter(KdsQueueFilter::Bar),
        "kds_all_queues" => OpenKdsFilter(KdsQueueFilter::All),
        "menu_qr" | "catalog" | "localhost_qr" => OpenShellAppTab("menu_qr", 0),
        "bills" | "orders" => OpenShellAppTab("bills", 0),
        "whatsapp" | "whatsapp_orders" => OpenShellAppTab("whatsapp", 0),
        "attendance" | "face_enroll" => OpenShellAppTab("attendance", 0),
        "kiosk" | "kiosk_lockdown_rules" => OpenShellAppTab("kiosk", 0),
        "services" | "service_hub" => OpenShellAppTab("services", 0),
        "settings" => OpenShellAppTab("settings", 0),
        "accounts" => OpenShellAppTab("accounts", 0),
        "hr" => OpenShellAppTab("hr", 0),

        // All 27 Founder Tools (exact dedicated views!)
        "overview" => OpenFounderTool(FounderTool::Overview),
        "role_views" => OpenFounderTool(FounderTool::RoleViews),
        "approvals" => OpenFounderTool(FounderTool::Approvals),
        "cash_counter" => OpenFounderTool(FounderTool::CashCounter),
        "daily_sheets" => OpenFounderTool(FounderTool::DailySheets),
        "daily_ops_r2" => OpenFounderTool(FounderTool::DailyOpsR2),
        "menu_stock" => OpenFounderTool(FounderTool::MenuStock),
        "sop_tasks" => OpenFounderTool(FounderTool::SopTasks),
        "outlet_audits" => OpenFounderTool(FounderTool::OutletAudits),
        "staff_attendance" => OpenFounderTool(FounderTool::StaffAttendance),
        "agreements" => OpenFounderTool(FounderTool::Agreements),
        "finance_pnl" => OpenFounderTool(FounderTool::FinancePnl),
        "sales_report" => OpenFounderTool(FounderTool::SalesReport),
        "royalties" => OpenFounderTool(FounderTool::Royalties),
        "payroll_summary" => OpenFounderTool(FounderTool::PayrollSummary),
        "staff_roles" => OpenFounderTool(FounderTool::StaffRoles),
        "outlets" => OpenFounderTool(FounderTool::Outlets),
        "staff_accounts" => OpenFounderTool(FounderTool::StaffAccounts),
        "staff_requests" => OpenFounderTool(FounderTool::StaffRequests),
        "hr_payroll_runs" => OpenFounderTool(FounderTool::HrPayrollRuns),
        "control_center" => OpenFounderTool(FounderTool::ControlCenter),
        "receipt_branding" => OpenFounderTool(FounderTool::ReceiptBranding),
        "audit_log" => OpenFounderTool(FounderTool::AuditLog),
        "backups_r2" => OpenFounderTool(FounderTool::BackupsR2),
        "devices" => OpenFounderTool(FounderTool::Devices),
        "my_profile" => OpenFounderTool(FounderTool::MyProfile),
        "onboarding_records" => OpenFounderTool(FounderTool::OnboardingRecords),

        // All 13 Settings Tabs (exact deep links!)
        "modules_optin" => OpenSettingsTab(SettingsTab::Modules),
        "general_settings" => OpenSettingsTab(SettingsTab::General),
        "appearance" => OpenShellAppTab("settings", 0),
        "tax_currency" => OpenSettingsTab(SettingsTab::TaxCurrency),
        "printing" => OpenSettingsTab(SettingsTab::Printing),
        "digital_menu" => OpenSettingsTab(SettingsTab::DigitalMenu),
        "security_roles" => OpenSettingsTab(SettingsTab::Security),
        "languages_rtl" => OpenSettingsTab(SettingsTab::Languages),
        "micro_llm" => OpenSettingsTab(SettingsTab::MicroLlm),
        "backups" => OpenSettingsTab(SettingsTab::Backups),
        "help_support" => OpenSettingsTab(SettingsTab::HelpSupport),

        // Comms & Integrations exact tabs
        "comms" | "email_smtp" | "sms_alerts" | "razorpay_upi" | "sheets_sync" | "firebase_auth" => OpenCommsTab(0),
        "comms_templates" => OpenCommsTab(1),
        "comms_outbox" => OpenCommsTab(2),
        "comms_alerts" => OpenCommsTab(3),

        // Tables & Rooms exact tabs
        "tables_rooms" | "dining_tables" => OpenTablesTab(0),
        "guest_rooms" => OpenTablesTab(1),
        "pickup_points" => OpenTablesTab(2),
        "qr_log" => OpenTablesTab(3),

        // Inventory exact tabs
        "inventory" | "stock_expiry" => OpenInventoryTab(0),
        "stock_transfers" => OpenInventoryTab(1),
        "suppliers" => OpenInventoryTab(2),
        "purchase_orders" => OpenInventoryTab(3),
        "stock_movements" => OpenInventoryTab(4),

        // Finance exact tabs
        "budgets" => OpenFinanceTab(1),
        "payables_ar" => OpenFinanceTab(2),
        "period_locks" => OpenFinanceTab(3),
        "expense_types" => OpenFinanceTab(4),
        "erp_adapter" => OpenFinanceTab(5),

        // Franchise exact tabs
        "franchise" => OpenFranchiseTab(0),
        "franchise_partners" => OpenFranchiseTab(2),
        "franchise_leads" => OpenFranchiseTab(3),

        // Reports exact tabs
        "gst_report" => OpenReportsTab(1),
        "stock_expiry_alerts" => OpenReportsTab(2),

        // HR exact tabs
        "hr_directory" => OpenHrTab(0),
        "hr_shifts_leaves" => OpenHrTab(3),
        "hr_warnings" => OpenHrTab(4),
        "hr_invites_kds" => OpenHrTab(7),
        "hr_reports" => OpenHrTab(8),

        // Staff Portal exact tabs
        "staff_portal" | "shift_qr" => OpenStaffTab(0),
        "blind_cash" => OpenStaffTab(1),
        "leaves_payslips" => OpenStaffTab(3),
        "onboarding_kyc" => OpenStaffTab(4),
        "pin_devices" => OpenStaffTab(5),

        // Ops exact tabs
        "realtime_feed" => OpenOpsTab(4),

        // Auth screens
        "auth_login" => OpenAuthTab(AuthTab::StaffLogin),
        "auth_pin" => OpenAuthTab(AuthTab::EmployeePin),
        "auth_two_factor" => OpenAuthTab(AuthTab::TwoFactor),
        "auth_invite" => OpenAuthTab(AuthTab::InviteSignup),

        _ => OpenFounderTool(FounderTool::Overview),
    }
}

struct GridEntry {
    id: &'static str,
    label: &'static str,
    is_core: bool,
}

/// Strict RBAC gate matching the desktop shell & `NavSection::visible_for` rules.
/// Disallowed tools are excluded from the active list and kept inactive/sleeping.
pub fn is_selection_allowed(sel: &DrawerSelection, state: &AppState, registry: &AppRegistry) -> bool {
    let role = state.active_role;
    if role.is_global_access() {
        return true;
    }
    use DrawerSelection::*;
    match sel {
        OpenShellAppTab(app_id, _) => registry
            .get(app_id)
            .is_some_and(|a| a.allowed_roles().contains(&role)),
        OpenFounderTool(_) => matches!(role, Role::Founder | Role::Owner | Role::Admin),
        OpenSettingsTab(tab) => crate::shell::settings_ui::is_pane_allowed_for_role(
            crate::shell::settings_ui::sidebar_index_for(*tab),
            role,
        ),
        OpenKdsFilter(_) => NavSection::KitchenKds.visible_for(role, &state.settings),
        OpenCommsTab(_) => NavSection::Comms.visible_for(role, &state.settings),
        OpenTablesTab(_) => NavSection::TablesRooms.visible_for(role, &state.settings),
        OpenInventoryTab(_) => NavSection::Inventory.visible_for(role, &state.settings),
        OpenFinanceTab(_) => NavSection::Finance.visible_for(role, &state.settings),
        OpenFranchiseTab(_) => NavSection::Franchise.visible_for(role, &state.settings),
        OpenReportsTab(_) => NavSection::Reports.visible_for(role, &state.settings),
        OpenHrTab(_) => NavSection::HrPayroll.visible_for(role, &state.settings),
        OpenStaffTab(0) => state.can_capture_attendance(),
        OpenStaffTab(_) => true,
        OpenOpsTab(_) => NavSection::OpsTasks.visible_for(role, &state.settings),
        OpenAuthTab(_) => role.is_super() || role == Role::Manager,
    }
}

pub fn is_tool_allowed_for_role(id: &str, state: &AppState, registry: &AppRegistry) -> bool {
    if matches!(id, "attendance" | "face_enroll" | "staff_attendance" | "shift_qr") {
        return state.can_capture_attendance();
    }
    let target = map_tool_to_target(id);
    is_selection_allowed(&target, state, registry)
}

/// Renders the floating macOS 26/27-style Liquid Glass Search Capsule + App Drawer Sheet.
pub fn render_drawer(
    ctx: &Context,
    screen: Rect,
    drawer: &mut AppDrawerState,
    registry: &AppRegistry,
    state: &AppState,
    icons: &mut IconCache,
    colors: &ShellColors,
    solidity: f32,
    backdrop: Option<GlassBackdrop<'_>>,
) -> Option<DrawerSelection> {
    let role = state.active_role;
    let alpha = drawer.anim_alpha(ctx);
    if alpha <= 0.01 {
        return None;
    }

    let is_dark = colors.is_dark;
    let use_dark_icons = if is_dark { drawer.use_dark_icons } else { false };
    let mut selection: Option<DrawerSelection> = None;

    // Whisper-light scrim so the live wallpaper glows clearly through the Liquid Glass sheet (matches reference!).
    let scrim = Color32::from_rgba_unmultiplied(0, 0, 0, ((if is_dark { 24.0 } else { 14.0 }) * alpha) as u8);
    Area::new(Id::unique("shell_drawer_scrim"))
        .fixed_pos(screen.min)
        .order(Order::Foreground)
        .interactable(true)
        .show(ctx, |ui| {
            let resp = ui.allocate_rect(screen, Sense::click());
            ui.painter().rect_filled(screen, 0.0, scrim);
            if resp.clicked() {
                drawer.close();
            }
        });

    let lift = (1.0 - alpha) * 18.0;

    // Layout: Top floating search capsule (560 x 58 px) + Main drawer sheet (max 940 x 520 px)
    let avail_h = screen.height() - 150.0;
    let sheet_w = (screen.width() - 96.0).clamp(640.0, 940.0);
    let sheet_h = (avail_h - 86.0).clamp(360.0, 520.0);
    let search_w = sheet_w.min(560.0);
    let search_h = 58.0;
    let gap = 18.0;
    let total_h = search_h + gap + sheet_h;
    let top_y = (screen.top() + 30.0 + (screen.height() - 126.0 - total_h) * 0.45).max(screen.top() + 44.0) + lift;

    let search_rect = Rect::from_center_size(
        pos2(screen.center().x, top_y + search_h * 0.5),
        vec2(search_w, search_h),
    );
    let sheet_rect = Rect::from_center_size(
        pos2(screen.center().x, search_rect.bottom() + gap + sheet_h * 0.5),
        vec2(sheet_w, sheet_h),
    );

    let fg_ink = if is_dark {
        Color32::from_rgba_unmultiplied(248, 248, 252, (255.0 * alpha) as u8)
    } else {
        Color32::from_rgba_unmultiplied(26, 20, 16, (255.0 * alpha) as u8)
    };
    let muted_ink = if is_dark {
        Color32::from_rgba_unmultiplied(198, 200, 210, (220.0 * alpha) as u8)
    } else {
        Color32::from_rgba_unmultiplied(36, 28, 22, (238.0 * alpha) as u8)
    };

    // ── 1) Floating Liquid Glass Search Capsule ──
    Area::new(Id::unique("shell_drawer_search"))
        .fixed_pos(search_rect.min)
        .order(Order::Tooltip)
        .interactable(true)
        .show(ctx, |ui| {
            paint_liquid_glass(ui.painter(), search_rect, search_h * 0.5, is_dark, solidity, backdrop, alpha);

            let inner = search_rect.shrink2(vec2(22.0, 10.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                ui.horizontal_centered(|ui| {
                    // Clean vector magnifying glass icon
                    let (lr, _) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::hover());
                    let lc = pos2(lr.center().x - 2.0, lr.center().y - 2.0);
                    ui.painter().circle_stroke(lc, 7.5, Stroke::new(2.2, muted_ink));
                    ui.painter().line_segment(
                        [pos2(lc.x + 5.5, lc.y + 5.5), pos2(lc.x + 11.5, lc.y + 11.5)],
                        Stroke::new(2.4, muted_ink),
                    );

                    ui.add_space(6.0);
                    let te_w = (ui.available_width() - 56.0).max(160.0);
                    let te = ui.add_sized(
                        vec2(te_w, 34.0),
                        TextEdit::singleline(&mut drawer.search)
                            .hint_text(RichText::new("Search or Open Tool").size(20.0).color(muted_ink.gamma_multiply(0.75)))
                            .frame(egui::Frame::NONE)
                            .text_color(fg_ink)
                            .font(egui::FontId::proportional(20.0)),
                    );
                    if drawer.open && te.gained_focus() == false && drawer.opened_at.is_some_and(|o| o.elapsed() < Duration::from_millis(80)) {
                        te.request_focus();
                    }

                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let btn_lbl = if !drawer.search.is_empty() {
                            "×"
                        } else if drawer.use_dark_icons {
                            "•••"
                        } else {
                            "◐"
                        };
                        let (br, bresp) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
                        let bresp = bresp.on_hover_text(if !drawer.search.is_empty() { "Clear search" } else { "Toggle Dark Glass / Colour icons" });
                        if bresp.hovered() {
                            ui.painter().circle_filled(br.center(), 15.0, Color32::from_white_alpha(28));
                        }
                        ui.painter().text(br.center(), Align2::CENTER_CENTER, btn_lbl, bold_font(16.0), muted_ink);
                        if bresp.clicked() {
                            if !drawer.search.is_empty() {
                                drawer.search.clear();
                            } else {
                                drawer.use_dark_icons = !drawer.use_dark_icons;
                            }
                        }
                    });
                });
            });
        });

    // ── 2) Main Floating Liquid Glass App Drawer Sheet (32 px radius) ──
    Area::new(Id::unique("shell_drawer_sheet"))
        .fixed_pos(sheet_rect.min)
        .order(Order::Tooltip)
        .interactable(true)
        .show(ctx, |ui| {
            paint_liquid_glass(ui.painter(), sheet_rect, 32.0, is_dark, solidity, backdrop, alpha);

            let pad = sheet_rect.shrink2(vec2(26.0, 20.0));
            ui.scope_builder(egui::UiBuilder::new().max_rect(pad), |ui| {
                // Row 1: Category Filter Pills (matches Image 2 top bar)
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for cat in DrawerCategory::ALL {
                        let cat_has_any = match cat {
                            DrawerCategory::All => true,
                            DrawerCategory::Core => registry.all().iter().any(|a| a.allowed_roles().contains(&role)),
                            other => TOOL_ICONS.iter().any(|t| {
                                t.id != "whatsapp_orders"
                                    && other.matches_group(t.group)
                                    && is_tool_allowed_for_role(t.id, state, registry)
                            }),
                        };
                        if !cat_has_any {
                            if drawer.category == cat {
                                drawer.category = DrawerCategory::All;
                            }
                            continue;
                        }
                        let active = drawer.category == cat;
                        let galley = ui.painter().layout_no_wrap(
                            cat.label().to_owned(),
                            if active { bold_font(13.5) } else { egui::FontId::proportional(13.5) },
                            if active { fg_ink } else { muted_ink },
                        );
                        let pw = galley.size().x + 24.0;
                        let (pr, presp) = ui.allocate_exact_size(vec2(pw, 32.0), Sense::click());
                        if active {
                            let bg = if is_dark {
                                Color32::from_rgba_unmultiplied(255, 255, 255, (44.0 * alpha) as u8)
                            } else {
                                Color32::from_rgba_unmultiplied(0, 0, 0, (24.0 * alpha) as u8)
                            };
                            let rim = if is_dark {
                                Color32::from_rgba_unmultiplied(255, 255, 255, (72.0 * alpha) as u8)
                            } else {
                                Color32::from_rgba_unmultiplied(0, 0, 0, (36.0 * alpha) as u8)
                            };
                            ui.painter().rect(pr, CornerRadius::same(16), bg, Stroke::new(1.0, rim), StrokeKind::Inside);
                        } else if presp.hovered() {
                            ui.painter().rect_filled(pr, CornerRadius::same(16), Color32::from_white_alpha(18));
                        }
                        ui.painter().galley(
                            pos2(pr.center().x - galley.size().x * 0.5, pr.center().y - galley.size().y * 0.5),
                            galley,
                            if active { fg_ink } else { muted_ink },
                        );
                        if presp.clicked() {
                            drawer.category = cat;
                        }
                    }
                });

                ui.add_space(16.0);

                // Build filtered lists: Quick row (core apps on All/Core) + full scrollable grid
                let q = drawer.search.trim().to_lowercase();
                let show_quick_row = q.is_empty() && matches!(drawer.category, DrawerCategory::All);

                let mut core_entries: Vec<GridEntry> = registry
                    .visible_for(role)
                    .into_iter()
                    .map(|a| GridEntry {
                        id: a.icon(),
                        label: a.title(),
                        is_core: true,
                    })
                    .filter(|e| {
                        (matches!(drawer.category, DrawerCategory::All | DrawerCategory::Core))
                            && (q.is_empty() || e.label.to_lowercase().contains(&q) || e.id.to_lowercase().contains(&q))
                    })
                    .collect();
                core_entries.sort_by_key(|e| e.label.to_ascii_lowercase());

                let mut sleeping_count = 0usize;
                let mut tool_entries: Vec<GridEntry> = Vec::new();
                for t in TOOL_ICONS {
                    if t.id == "whatsapp_orders" {
                        continue;
                    }
                    if !is_tool_allowed_for_role(t.id, state, registry) {
                        sleeping_count += 1;
                        continue;
                    }
                    if drawer.category.matches_group(t.group)
                        && (q.is_empty()
                            || t.label.to_lowercase().contains(&q)
                            || t.id.to_lowercase().contains(&q)
                            || t.group.to_lowercase().contains(&q))
                    {
                        tool_entries.push(GridEntry {
                            id: t.id,
                            label: t.label,
                            is_core: false,
                        });
                    }
                }
                tool_entries.sort_by_key(|e| e.label.to_ascii_lowercase());
                let sleeping_core = registry.all().len().saturating_sub(registry.visible_for(role).len());
                let total_sleeping = sleeping_count + sleeping_core;
                if total_sleeping > 0 {
                    ui.label(
                        RichText::new(format!(
                            "Role: {} · Showing allowed tools only · {} other tool(s) inactive/sleeping",
                            role.label(),
                            total_sleeping
                        ))
                        .size(11.4)
                        .color(muted_ink),
                    );
                    ui.add_space(6.0);
                }

                ScrollArea::vertical()
                    .id_salt("liquid_glass_drawer_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let cols = 7usize;
                        let cell_w = ui.available_width() / cols as f32;

                        if show_quick_row {
                            draw_icon_row(ui, &core_entries[..core_entries.len().min(7)], cell_w, icons, use_dark_icons, fg_ink, alpha, &mut selection);
                            ui.add_space(10.0);
                            let div_col = if is_dark {
                                Color32::from_rgba_unmultiplied(255, 255, 255, (38.0 * alpha) as u8)
                            } else {
                                Color32::from_rgba_unmultiplied(0, 0, 0, (28.0 * alpha) as u8)
                            };
                            let (dr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                            ui.painter().line_segment([dr.left_center(), dr.right_center()], Stroke::new(1.0, div_col));
                            ui.add_space(14.0);
                        }

                        // Combined main grid (remaining core + all matching 99 tools, sorted A-Z!)
                        let mut main_list: Vec<GridEntry> = Vec::new();
                        if show_quick_row && core_entries.len() > 7 {
                            main_list.extend(core_entries.into_iter().skip(7));
                        } else if !show_quick_row {
                            main_list.extend(core_entries);
                        }
                        main_list.extend(tool_entries);
                        main_list.sort_by_key(|e| e.label.to_ascii_lowercase());

                        if main_list.is_empty() {
                            ui.add_space(48.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new("No matching tools found.").size(15.0).color(muted_ink));
                            });
                        } else {
                            for chunk in main_list.chunks(cols) {
                                draw_icon_row(ui, chunk, cell_w, icons, use_dark_icons, fg_ink, alpha, &mut selection);
                                ui.add_space(12.0);
                            }
                        }
                    });
            });
        });

    if selection.is_some() {
        drawer.close();
    }
    selection
}

fn draw_icon_row(
    ui: &mut egui::Ui,
    row: &[GridEntry],
    cell_w: f32,
    icons: &mut IconCache,
    use_dark_icons: bool,
    label_color: Color32,
    alpha: f32,
    selection: &mut Option<DrawerSelection>,
) {
    let icon_px = 64.0f32;
    let row_h = 104.0f32;
    let ctx = ui.ctx().clone();

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for entry in row {
            if !entry.is_core {
                icons.ensure_tool_loaded(&ctx, entry.id, use_dark_icons);
            }
            let (rect, resp) = ui.allocate_exact_size(vec2(cell_w, row_h), Sense::click());
            let lift = if resp.hovered() { 4.0 } else { 0.0 };
            let sz = icon_px + if resp.hovered() { 6.0 } else { 0.0 };
            if resp.hovered() {
                ui.painter().rect_filled(
                    rect.shrink2(vec2(8.0, 2.0)),
                    CornerRadius::same(18),
                    Color32::from_white_alpha((22.0 * alpha) as u8),
                );
            }

            let ir = Rect::from_center_size(
                pos2(rect.center().x, rect.top() + icon_px * 0.5 + 8.0 - lift * 0.5),
                vec2(sz, sz),
            );
            if let Some(tex) = icons.get_themed(entry.id, use_dark_icons) {
                ui.painter().image(
                    tex.id(),
                    ir,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE.gamma_multiply(alpha),
                );
            }

            // Crisp centered label directly under icon (2-line safe wrap if long)
            let galley = ui.painter().layout(
                entry.label.to_owned(),
                egui::FontId::proportional(12.2),
                label_color,
                cell_w - 10.0,
            );
            let tx = rect.center().x - galley.size().x * 0.5;
            let ty = rect.top() + icon_px + 18.0;
            ui.painter().galley(pos2(tx, ty), galley, label_color);

            if resp.clicked() {
                *selection = Some(map_tool_to_target(entry.id));
            }
        }
    });
}
