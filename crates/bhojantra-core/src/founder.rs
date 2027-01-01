//! Exact 27-tool Founder / Owner navigation hierarchy and client-side state models
//! (`WORKSPACE`, `OPERATIONS`, `FINANCE`, `ADMINISTRATION`, `ONBOARDING`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FounderGroup {
    Workspace,
    Operations,
    Finance,
    Administration,
    Onboarding,
}

impl FounderGroup {
    pub const ALL: [FounderGroup; 5] = [
        Self::Workspace,
        Self::Operations,
        Self::Finance,
        Self::Administration,
        Self::Onboarding,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Workspace => "WORKSPACE",
            Self::Operations => "OPERATIONS",
            Self::Finance => "FINANCE",
            Self::Administration => "ADMINISTRATION",
            Self::Onboarding => "ONBOARDING",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum FounderTool {
    #[default]
    Overview,
    RoleViews,
    Approvals,
    CashCounter,
    DailySheets,
    DailyOpsR2,
    MenuStock,
    SopTasks,
    OutletAudits,
    StaffAttendance,
    Agreements,
    FinancePnl,
    SalesReport,
    Royalties,
    PayrollSummary,
    StaffRoles,
    Outlets,
    StaffAccounts,
    StaffRequests,
    HrPayrollRuns,
    ControlCenter,
    ReceiptBranding,
    AuditLog,
    BackupsR2,
    Devices,
    MyProfile,
    OnboardingRecords,
}

impl FounderTool {
    pub const ALL: [FounderTool; 27] = [
        Self::Overview,
        Self::RoleViews,
        Self::Approvals,
        Self::CashCounter,
        Self::DailySheets,
        Self::DailyOpsR2,
        Self::MenuStock,
        Self::SopTasks,
        Self::OutletAudits,
        Self::StaffAttendance,
        Self::Agreements,
        Self::FinancePnl,
        Self::SalesReport,
        Self::Royalties,
        Self::PayrollSummary,
        Self::StaffRoles,
        Self::Outlets,
        Self::StaffAccounts,
        Self::StaffRequests,
        Self::HrPayrollRuns,
        Self::ControlCenter,
        Self::ReceiptBranding,
        Self::AuditLog,
        Self::BackupsR2,
        Self::Devices,
        Self::MyProfile,
        Self::OnboardingRecords,
    ];

    pub fn group(self) -> FounderGroup {
        match self {
            Self::Overview | Self::RoleViews => FounderGroup::Workspace,
            Self::Approvals
            | Self::CashCounter
            | Self::DailySheets
            | Self::DailyOpsR2
            | Self::MenuStock
            | Self::SopTasks
            | Self::OutletAudits
            | Self::StaffAttendance
            | Self::Agreements => FounderGroup::Operations,
            Self::FinancePnl | Self::SalesReport | Self::Royalties | Self::PayrollSummary => {
                FounderGroup::Finance
            }
            Self::OnboardingRecords => FounderGroup::Onboarding,
            _ => FounderGroup::Administration,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::RoleViews => "Role views",
            Self::Approvals => "Approvals",
            Self::CashCounter => "Cash counter",
            Self::DailySheets => "Daily sheets",
            Self::DailyOpsR2 => "Daily ops & R2",
            Self::MenuStock => "Menu & stock",
            Self::SopTasks => "SOP tasks",
            Self::OutletAudits => "Outlet audits",
            Self::StaffAttendance => "Staff attendance",
            Self::Agreements => "Agreements",
            Self::FinancePnl => "Finance & P&L",
            Self::SalesReport => "Sales report",
            Self::Royalties => "Royalties",
            Self::PayrollSummary => "Payroll summary",
            Self::StaffRoles => "Staff & roles",
            Self::Outlets => "Outlets",
            Self::StaffAccounts => "Staff Accounts",
            Self::StaffRequests => "Staff Requests",
            Self::HrPayrollRuns => "HR & payroll runs",
            Self::ControlCenter => "Control center",
            Self::ReceiptBranding => "Receipt branding",
            Self::AuditLog => "Audit log",
            Self::BackupsR2 => "Backups & R2",
            Self::Devices => "Devices",
            Self::MyProfile => "My Profile",
            Self::OnboardingRecords => "Onboarding Records",
        }
    }

    pub fn endpoint(self) -> &'static str {
        match self {
            Self::Overview => "/v1/dashboard/summary",
            Self::RoleViews => "/v1/founder/role-views",
            Self::Approvals => "/v1/ops/approvals/inbox",
            Self::CashCounter => "/v1/cash/entries",
            Self::DailySheets => "/v1/founder/daily-sheets",
            Self::DailyOpsR2 => "/v1/founder/daily-ops",
            Self::MenuStock => "/v1/catalog/items",
            Self::SopTasks => "/v1/ops/tasks",
            Self::OutletAudits => "/v1/founder/outlet-audits",
            Self::StaffAttendance => "/v1/hr/attendance-logs",
            Self::Agreements => "/v1/founder/agreements",
            Self::FinancePnl => "/v1/finance/pnl",
            Self::SalesReport => "/v1/reports/sales",
            Self::Royalties => "/v1/franchise/royalties",
            Self::PayrollSummary => "/v1/hr/payroll-runs",
            Self::StaffRoles => "/v1/hr/employees",
            Self::Outlets => "/v1/outlets",
            Self::StaffAccounts => "/v1/founder/staff-accounts",
            Self::StaffRequests => "/v1/founder/staff-requests",
            Self::HrPayrollRuns => "/v1/hr/payroll-runs",
            Self::ControlCenter => "/v1/founder/control-center",
            Self::ReceiptBranding => "/v1/founder/receipt-branding",
            Self::AuditLog => "/v1/audit/logs",
            Self::BackupsR2 => "/v1/founder/backups/r2-status",
            Self::Devices => "/v1/founder/devices",
            Self::MyProfile => "/v1/founder/profile",
            Self::OnboardingRecords => "/v1/founder/onboarding-records",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailySheetDraft {
    pub id: String,
    pub outlet_id: String,
    pub date: String,
    pub opening_cash: f64,
    pub gross_sales: f64,
    pub closing_cash: f64,
    pub wastage: f64,
    pub staff_present: u32,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutletAuditDraft {
    pub id: String,
    pub outlet_id: String,
    pub date: String,
    pub total_score: u8,
    pub findings: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgreementDraft {
    pub id: String,
    pub outlet_id: String,
    pub kind: String,
    pub party_name: String,
    pub end_date: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct R2ObjectDraft {
    pub id: String,
    pub key: String,
    pub category: String,
    pub status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NavHistoryEntry {
    FounderHome,
    FounderTool(FounderTool),
    PosSection(crate::state::NavSection),
    StaffTab(u8),
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FounderHubState {
    pub active_tool: FounderTool,
    pub show_founder_sidebar: bool,
    #[serde(default = "default_true")]
    pub founder_home_open: bool,
    #[serde(default)]
    pub nav_history: Vec<NavHistoryEntry>,
    #[serde(default)]
    pub disabled_tools: Vec<FounderTool>,
    #[serde(default)]
    pub disabled_pos_tools: Vec<String>,
    #[serde(default = "default_true")]
    pub openwa_shortcut_enabled: bool,
    pub r2_bucket: String,
    pub maintenance_mode: bool,
    pub emergency_lock_sales: bool,
    pub auto_nightly_backup: bool,
    pub show_logo_on_receipt: bool,
    pub show_gstin_on_receipt: bool,
    pub show_fssai_on_receipt: bool,
    pub show_upi_qr_on_receipt: bool,
    pub receipt_header: String,
    pub receipt_footer: String,
    pub profile_phone: String,
    pub draft_sheet_sales: String,
    pub draft_audit_findings: String,
    pub draft_agreement_party: String,
    pub daily_sheets: Vec<DailySheetDraft>,
    pub outlet_audits: Vec<OutletAuditDraft>,
    pub agreements: Vec<AgreementDraft>,
    pub r2_objects: Vec<R2ObjectDraft>,
}

impl Default for FounderHubState {
    fn default() -> Self {
        Self {
            active_tool: FounderTool::Overview,
            show_founder_sidebar: true,
            founder_home_open: true,
            nav_history: Vec::new(),
            disabled_tools: Vec::new(),
            disabled_pos_tools: Vec::new(),
            openwa_shortcut_enabled: true,
            r2_bucket: "campus-wali-coffee-ops".to_owned(),
            maintenance_mode: false,
            emergency_lock_sales: false,
            auto_nightly_backup: true,
            show_logo_on_receipt: true,
            show_gstin_on_receipt: true,
            show_fssai_on_receipt: true,
            show_upi_qr_on_receipt: true,
            receipt_header: "TAX INVOICE".to_owned(),
            receipt_footer: crate::brand::RECEIPT_FOOTER.to_owned(),
            profile_phone: "+91 98765 00101".to_owned(),
            draft_sheet_sales: "2418.40".to_owned(),
            draft_audit_findings: String::new(),
            draft_agreement_party: String::new(),
            daily_sheets: vec![DailySheetDraft {
                id: "DS-20261231".to_owned(),
                outlet_id: "out-main".to_owned(),
                date: "2026-12-31".to_owned(),
                opening_cash: 2500.0,
                gross_sales: 2418.40,
                closing_cash: 4918.40,
                wastage: 120.0,
                staff_present: 6,
                status: "draft".to_owned(),
            }],
            outlet_audits: vec![OutletAuditDraft {
                id: "AUD-101".to_owned(),
                outlet_id: "out-main".to_owned(),
                date: "2026-12-30".to_owned(),
                total_score: 92,
                findings: "Espresso bar clean; FIFO milk labels verified.".to_owned(),
                status: "closed".to_owned(),
            }],
            agreements: vec![AgreementDraft {
                id: "AGR-LEASE-01".to_owned(),
                outlet_id: "out-main".to_owned(),
                kind: "lease".to_owned(),
                party_name: "Central Plaza Properties".to_owned(),
                end_date: "2029-03-31".to_owned(),
                status: "active".to_owned(),
            }],
            r2_objects: vec![R2ObjectDraft {
                id: "R2-DOPS-01".to_owned(),
                key: "daily-ops/2026-12-31/opening-checklist.json".to_owned(),
                category: "daily_ops".to_owned(),
                status: "local_staged".to_owned(),
            }],
        }
    }
}

impl FounderHubState {
    pub fn is_founder_tool_locked(tool: FounderTool) -> bool {
        matches!(tool, FounderTool::Overview | FounderTool::ControlCenter)
    }

    pub fn is_founder_tool_enabled(&self, tool: FounderTool) -> bool {
        Self::is_founder_tool_locked(tool) || !self.disabled_tools.contains(&tool)
    }

    pub fn set_founder_tool_enabled(&mut self, tool: FounderTool, enabled: bool) -> bool {
        if !enabled && Self::is_founder_tool_locked(tool) {
            return false;
        }
        if enabled {
            self.disabled_tools.retain(|t| *t != tool);
        } else if !self.disabled_tools.contains(&tool) {
            self.disabled_tools.push(tool);
        }
        if !self.is_founder_tool_enabled(self.active_tool) {
            self.active_tool = FounderTool::Overview;
        }
        true
    }

    pub fn is_pos_tool_locked(label: &str) -> bool {
        matches!(label, "Dashboard" | "Settings")
    }

    pub fn is_pos_tool_enabled(&self, label: &str) -> bool {
        Self::is_pos_tool_locked(label) || !self.disabled_pos_tools.iter().any(|s| s == label)
    }

    pub fn set_pos_tool_enabled(&mut self, label: &str, enabled: bool) -> bool {
        if !enabled && Self::is_pos_tool_locked(label) {
            return false;
        }
        if enabled {
            self.disabled_pos_tools.retain(|s| s != label);
        } else if !self.disabled_pos_tools.iter().any(|s| s == label) {
            self.disabled_pos_tools.push(label.to_owned());
        }
        true
    }

    pub fn enabled_founder_tool_count(&self) -> (usize, usize) {
        let on = FounderTool::ALL
            .into_iter()
            .filter(|t| self.is_founder_tool_enabled(*t))
            .count();
        (on, FounderTool::ALL.len())
    }

    pub fn enabled_pos_tool_count(&self, all_labels: &[&str]) -> (usize, usize) {
        let on = all_labels
            .iter()
            .filter(|lbl| self.is_pos_tool_enabled(lbl))
            .count();
        (on, all_labels.len())
    }

    pub fn select_all_tools(&mut self) {
        self.disabled_tools.clear();
        self.disabled_pos_tools.clear();
        self.openwa_shortcut_enabled = true;
    }

    pub fn select_essential_tools(&mut self) {
        let keep_founder = [
            FounderTool::Overview,
            FounderTool::Approvals,
            FounderTool::CashCounter,
            FounderTool::MenuStock,
            FounderTool::StaffAttendance,
            FounderTool::SalesReport,
            FounderTool::ControlCenter,
            FounderTool::MyProfile,
        ];
        self.disabled_tools = FounderTool::ALL
            .into_iter()
            .filter(|t| !keep_founder.contains(t))
            .collect();
        let keep_pos = [
            "Dashboard",
            "Point of Sale",
            "Kitchen Display",
            "Orders",
            "Menu Catalog",
            "Cash Counter",
            "Reports & Alerts",
            "Settings",
        ];
        self.disabled_pos_tools = [
            "Tables & Rooms",
            "Inventory & Stock",
            "Ops & Approvals",
            "Finance & P&L",
            "Franchise",
            "HR & Payroll",
            "Staff Portal",
            "Comms & Sync",
        ]
        .into_iter()
        .filter(|l| !keep_pos.contains(l))
        .map(str::to_owned)
        .collect();
        self.openwa_shortcut_enabled = true;
        if !self.is_founder_tool_enabled(self.active_tool) {
            self.active_tool = FounderTool::Overview;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_selection_locks_core_and_toggles_cleanly() {
        let mut h = FounderHubState::default();
        assert_eq!(h.enabled_founder_tool_count(), (27, 27));
        assert!(!h.set_founder_tool_enabled(FounderTool::Overview, false));
        assert!(!h.set_founder_tool_enabled(FounderTool::ControlCenter, false));
        assert!(h.set_founder_tool_enabled(FounderTool::Royalties, false));
        assert!(!h.is_founder_tool_enabled(FounderTool::Royalties));
        assert_eq!(h.enabled_founder_tool_count(), (26, 27));

        h.active_tool = FounderTool::Agreements;
        assert!(h.set_founder_tool_enabled(FounderTool::Agreements, false));
        assert_eq!(h.active_tool, FounderTool::Overview);

        h.select_essential_tools();
        assert_eq!(h.enabled_founder_tool_count(), (8, 27));
        assert!(!h.is_pos_tool_enabled("Franchise"));
        assert!(h.is_pos_tool_enabled("Dashboard"));
        assert!(!h.set_pos_tool_enabled("Settings", false));

        h.select_all_tools();
        assert_eq!(h.enabled_founder_tool_count(), (27, 27));
        assert!(h.is_pos_tool_enabled("Franchise"));
    }
}
