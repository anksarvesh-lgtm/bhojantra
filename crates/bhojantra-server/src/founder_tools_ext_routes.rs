//! Complete Founder / Owner 27-Tool Backend Suite (`/v1/founder/*`).
//! Adds every missing persistent backend matching the exact 5-group Founder navigation:
//! - WORKSPACE: `tools` manifest, `role-views`
//! - OPERATIONS: `daily-sheets`, `daily-ops`, `r2-objects`, `outlet-audits`, `agreements`
//!   (reuses existing `approvals`, `cash`, `catalog`/`inventory`, `ops/tasks`, `attendance`)
//! - FINANCE: reuses `finance/pnl`, `reports/sales`, `franchise/royalties`, `hr/payroll-runs`
//! - ADMINISTRATION: `staff-accounts`, `staff-requests`, `control-center`, `receipt-branding`,
//!   `backups/r2-status`, `backups/r2-stage`, `devices`, `profile`
//!   (reuses `hr/employees`, `outlets`, `audit/logs`)
//! - ONBOARDING: `onboarding-records`
//!
//! Security & rules:
//! - Strict global/management RBAC (`403` for non-privileged roles).
//! - Never exposes password hashes, PIN hashes, TOTP secrets, or full raw ID/bank numbers.
//! - Atomic JSON persistence: `BHOJANTRA_DATA_DIR/bhojantra_founder_tools_ext.json` (DDL mirror 069).

use crate::auth::{AccountRecord, LOCKOUT_SECS};
use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::brand;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::security::{hex_encode, sha256};
use bhojantra_core::Role;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailySheetRow {
    pub id: String,
    pub outlet_id: String,
    pub business_date: String,
    pub opening_cash_paise: i64,
    pub gross_sales_paise: i64,
    pub closing_cash_paise: i64,
    pub variance_paise: i64,
    pub wastage_paise: i64,
    pub staff_present: u32,
    pub notes: String,
    pub status: String, // draft | submitted | locked
    pub updated_by: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyOpsLogRow {
    pub id: String,
    pub outlet_id: String,
    pub business_date: String,
    pub shift: String, // opening | mid | closing
    pub checklist_done: u32,
    pub checklist_total: u32,
    pub temperature_ok: bool,
    pub hygiene_ok: bool,
    pub r2_object_id: Option<String>,
    pub notes: String,
    pub submitted_by: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct R2ObjectRow {
    pub id: String,
    pub bucket: String,
    pub object_key: String,
    pub category: String, // daily_ops | audit | backup | receipt | agreement
    pub content_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub outlet_id: String,
    pub storage_mode: String, // local_staged | r2_synced
    pub created_by: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutletAuditRow {
    pub id: String,
    pub outlet_id: String,
    pub audit_date: String,
    pub auditor_id: String,
    pub hygiene_score: u8,
    pub safety_score: u8,
    pub cash_score: u8,
    pub sop_score: u8,
    pub total_score: u8,
    pub findings: String,
    pub corrective_action: String,
    pub status: String, // open | in_review | closed
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgreementRow {
    pub id: String,
    pub outlet_id: String,
    pub kind: String, // franchise | lease | vendor | nda
    pub party_name: String,
    pub reference_no: String,
    pub start_date: String,
    pub end_date: String,
    pub fee_paise: i64,
    pub status: String, // active | expiring | expired | terminated
    pub r2_object_id: Option<String>,
    pub notes: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffRequestRow {
    pub id: String,
    pub emp_code: String,
    pub outlet_id: String,
    pub kind: String, // profile_change | shift_swap | device | leave | onboarding
    pub summary: String,
    pub status: String, // pending | approved | rejected
    pub decided_by: Option<String>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlCenterConfig {
    pub maintenance_mode: bool,
    pub strict_pay_at_outlet: bool,
    pub emergency_lock_sales: bool,
    pub r2_bucket: String,
    pub auto_nightly_backup: bool,
    pub default_day_cutoff_minutes: u16,
    pub notice_banner: String,
    pub updated_by: String,
    pub updated_unix: u64,
}

impl Default for ControlCenterConfig {
    fn default() -> Self {
        let bucket = std::env::var("BHOJANTRA_R2_BUCKET")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "campus-wali-coffee-ops".to_owned());
        Self {
            maintenance_mode: false,
            strict_pay_at_outlet: true,
            emergency_lock_sales: false,
            r2_bucket: bucket,
            auto_nightly_backup: true,
            default_day_cutoff_minutes: 240,
            notice_banner: String::new(),
            updated_by: "system".to_owned(),
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiptBrandingConfig {
    pub outlet_app_name: String,
    pub brand_subtitle: String,
    pub support_email: String,
    pub header_note: String,
    pub footer_note: String,
    pub show_logo: bool,
    pub show_gstin: bool,
    pub show_fssai: bool,
    pub show_upi_qr: bool,
    pub paper_width_mm: u16, // 58 | 80
    pub updated_unix: u64,
}

impl Default for ReceiptBrandingConfig {
    fn default() -> Self {
        Self {
            outlet_app_name: brand::OUTLET_APP_NAME.to_owned(),
            brand_subtitle: brand::APP_DISPLAY_BRAND.to_owned(),
            support_email: brand::SUPPORT_EMAIL.to_owned(),
            header_note: "TAX INVOICE".to_owned(),
            footer_note: brand::RECEIPT_FOOTER.to_owned(),
            show_logo: true,
            show_gstin: true,
            show_fssai: true,
            show_upi_qr: true,
            paper_width_mm: 80,
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FounderProfileMeta {
    pub user_id: String,
    pub display_name: String,
    pub email: String,
    pub phone: String,
    pub default_outlet_id: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardingRecordRow {
    pub id: String,
    pub emp_code: String,
    pub full_name: String,
    pub outlet_id: String,
    pub role: String,
    pub phone: String,
    pub id_type: String,
    pub id_last4: String,
    pub bank_name: String,
    pub bank_last4: String,
    pub status: String, // pending | approved | rejected
    pub decided_by: Option<String>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FounderToolsExtState {
    pub daily_sheets: BTreeMap<String, DailySheetRow>,
    pub daily_ops_logs: Vec<DailyOpsLogRow>,
    pub r2_objects: BTreeMap<String, R2ObjectRow>,
    pub outlet_audits: BTreeMap<String, OutletAuditRow>,
    pub agreements: BTreeMap<String, AgreementRow>,
    pub staff_requests: BTreeMap<String, StaffRequestRow>,
    pub control_center: ControlCenterConfig,
    pub receipt_branding: ReceiptBrandingConfig,
    pub profiles: BTreeMap<String, FounderProfileMeta>,
    pub onboarding_records: BTreeMap<String, OnboardingRecordRow>,
}

impl Default for FounderToolsExtState {
    fn default() -> Self {
        let mut agreements = BTreeMap::new();
        agreements.insert(
            "agr-flagship-lease".to_owned(),
            AgreementRow {
                id: "agr-flagship-lease".to_owned(),
                outlet_id: "out-main".to_owned(),
                kind: "lease".to_owned(),
                party_name: "Central Plaza Properties".to_owned(),
                reference_no: "LEASE-BJ01-2026".to_owned(),
                start_date: "2026-04-01".to_owned(),
                end_date: "2029-03-31".to_owned(),
                fee_paise: 4_500_000,
                status: "active".to_owned(),
                r2_object_id: None,
                notes: "3-year flagship lease".to_owned(),
                updated_unix: 0,
            },
        );
        let mut onboarding_records = BTreeMap::new();
        onboarding_records.insert(
            "onb-201".to_owned(),
            OnboardingRecordRow {
                id: "onb-201".to_owned(),
                emp_code: "EMP-201".to_owned(),
                full_name: "Kiran Das".to_owned(),
                outlet_id: "out-north".to_owned(),
                role: "Manager".to_owned(),
                phone: "+91 98765 00201".to_owned(),
                id_type: "PAN".to_owned(),
                id_last4: "482F".to_owned(),
                bank_name: "SBI".to_owned(),
                bank_last4: "9012".to_owned(),
                status: "pending".to_owned(),
                decided_by: None,
                created_unix: 0,
            },
        );
        Self {
            daily_sheets: BTreeMap::new(),
            daily_ops_logs: Vec::new(),
            r2_objects: BTreeMap::new(),
            outlet_audits: BTreeMap::new(),
            agreements,
            staff_requests: BTreeMap::new(),
            control_center: ControlCenterConfig::default(),
            receipt_branding: ReceiptBrandingConfig::default(),
            profiles: BTreeMap::new(),
            onboarding_records,
        }
    }
}

impl FounderToolsExtState {
    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_from(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }
}

fn clean(raw: &str, max: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn is_iso_date(s: &str) -> bool {
    s.len() == 10 && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn last4(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if chars.len() <= 4 {
        chars.into_iter().collect()
    } else {
        chars[chars.len() - 4..].iter().collect()
    }
}

fn redact_account(a: &AccountRecord, active_sessions: usize) -> Value {
    json!({
        "user_id": a.user_id,
        "login_id": a.login_id,
        "email": a.email,
        "emp_code": a.emp_code,
        "role": a.role.label(),
        "assigned_outlets": a.assigned_outlets,
        "disabled": a.disabled,
        "must_change_password": a.must_change_password,
        "failed_attempts": a.failed_attempts,
        "locked_until_unix": a.locked_until_unix,
        "active_sessions": active_sessions,
    })
}

fn parse_role(raw: &str) -> Option<Role> {
    Role::ALL
        .into_iter()
        .find(|r| r.label().eq_ignore_ascii_case(raw.trim()) || r.short_badge().eq_ignore_ascii_case(raw.trim()))
}

impl ServerState {
    pub(crate) fn dispatch_founder_tools_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/founder/tools") => self.ft_tools_manifest(req, now),
            ("GET", "/v1/founder/role-views") => self.ft_role_views(req, now),
            ("GET", "/v1/founder/daily-sheets") => self.ft_list_daily_sheets(req, now),
            ("POST", "/v1/founder/daily-sheets") => self.ft_create_daily_sheet(req, now),
            ("GET", "/v1/founder/daily-ops") => self.ft_list_daily_ops(req, now),
            ("POST", "/v1/founder/daily-ops") => self.ft_create_daily_ops(req, now),
            ("GET", "/v1/founder/r2-objects") => self.ft_list_r2(req, now),
            ("POST", "/v1/founder/r2-objects") => self.ft_create_r2(req, now),
            ("GET", "/v1/founder/outlet-audits") => self.ft_list_audits(req, now),
            ("POST", "/v1/founder/outlet-audits") => self.ft_create_audit(req, now),
            ("GET", "/v1/founder/agreements") => self.ft_list_agreements(req, now),
            ("POST", "/v1/founder/agreements") => self.ft_create_agreement(req, now),
            ("GET", "/v1/founder/staff-accounts") => self.ft_list_staff_accounts(req, now),
            ("POST", "/v1/founder/staff-accounts") => self.ft_create_staff_account(req, now),
            ("GET", "/v1/founder/staff-requests") => self.ft_list_staff_requests(req, now),
            ("POST", "/v1/founder/staff-requests") => self.ft_create_staff_request(req, now),
            ("GET", "/v1/founder/control-center") => self.ft_get_control_center(req, now),
            ("PATCH", "/v1/founder/control-center") => self.ft_patch_control_center(req, now),
            ("POST", "/v1/founder/control-center/force-logout-all") => self.ft_force_logout_all(req, now),
            ("GET", "/v1/founder/receipt-branding") => self.ft_get_receipt_branding(req, now),
            ("PATCH", "/v1/founder/receipt-branding") => self.ft_patch_receipt_branding(req, now),
            ("GET", "/v1/founder/backups/r2-status") => self.ft_backups_r2_status(req, now),
            ("POST", "/v1/founder/backups/r2-stage") => self.ft_backups_r2_stage(req, now),
            ("GET", "/v1/founder/devices") => self.ft_list_devices(req, now),
            ("GET", "/v1/founder/profile") => self.ft_get_profile(req, now),
            ("PATCH", "/v1/founder/profile") => self.ft_patch_profile(req, now),
            ("POST", "/v1/founder/profile/change-pin") => self.ft_change_own_pin(req, now),
            ("GET", "/v1/founder/onboarding-records") => self.ft_list_onboarding(req, now),
            ("POST", "/v1/founder/onboarding-records") => self.ft_create_onboarding(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/founder/daily-sheets/") {
                    if let Some(id) = rest.strip_suffix("/submit") {
                        if m == "POST" { return Some(self.ft_transition_daily_sheet(req, id, "submitted", now)); }
                    } else if let Some(id) = rest.strip_suffix("/lock") {
                        if m == "POST" { return Some(self.ft_transition_daily_sheet(req, id, "locked", now)); }
                    } else if m == "PATCH" && !rest.is_empty() && !rest.contains('/') {
                        return Some(self.ft_patch_daily_sheet(req, rest, now));
                    }
                } else if let Some(id) = p.strip_prefix("/v1/founder/r2-objects/") {
                    if m == "DELETE" && !id.is_empty() && !id.contains('/') {
                        return Some(self.ft_delete_r2(req, id, now));
                    }
                } else if let Some(id) = p.strip_prefix("/v1/founder/outlet-audits/") {
                    if m == "PATCH" && !id.is_empty() && !id.contains('/') {
                        return Some(self.ft_patch_audit(req, id, now));
                    }
                } else if let Some(id) = p.strip_prefix("/v1/founder/agreements/") {
                    if !id.is_empty() && !id.contains('/') {
                        return match m {
                            "PATCH" => Some(self.ft_patch_agreement(req, id, now)),
                            "DELETE" => Some(self.ft_delete_agreement(req, id, now)),
                            _ => None,
                        };
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/founder/staff-accounts/") {
                    if let Some(uid) = rest.strip_suffix("/reset-pin") {
                        if m == "POST" { return Some(self.ft_reset_account_pin(req, uid, now)); }
                    } else if let Some(uid) = rest.strip_suffix("/toggle-active") {
                        if m == "POST" { return Some(self.ft_toggle_account_active(req, uid, now)); }
                    } else if let Some(uid) = rest.strip_suffix("/revoke-sessions") {
                        if m == "POST" { return Some(self.ft_revoke_account_sessions(req, uid, now)); }
                    } else if m == "PATCH" && !rest.is_empty() && !rest.contains('/') {
                        return Some(self.ft_patch_staff_account(req, rest, now));
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/founder/staff-requests/") {
                    if let Some(id) = rest.strip_suffix("/decide") {
                        if m == "POST" { return Some(self.ft_decide_staff_request(req, id, now)); }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/founder/devices/") {
                    if let Some(id) = rest.strip_suffix("/revoke") {
                        if m == "POST" { return Some(self.ft_set_device_status(req, id, "revoked", now)); }
                    } else if let Some(id) = rest.strip_suffix("/trust") {
                        if m == "POST" { return Some(self.ft_set_device_status(req, id, "approved", now)); }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/founder/onboarding-records/") {
                    if let Some(id) = rest.strip_suffix("/decide") {
                        if m == "POST" { return Some(self.ft_decide_onboarding(req, id, now)); }
                    } else if m == "PATCH" && !rest.is_empty() && !rest.contains('/') {
                        return Some(self.ft_patch_onboarding(req, rest, now));
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn require_founder_global(&self, req: &HttpRequest, now: u64) -> Result<(String, crate::auth::SessionRecord), HttpResponse> {
        let pair = self.require_auth(req, now)?;
        if !pair.1.role.is_global_access() {
            return Err(HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" })));
        }
        Ok(pair)
    }

    // 1. Canonical 27-tool manifest
    fn ft_tools_manifest(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let tools = json!([
            { "group": "WORKSPACE", "id": "overview", "label": "Overview", "endpoint": "/v1/dashboard/summary" },
            { "group": "WORKSPACE", "id": "role_views", "label": "Role views", "endpoint": "/v1/founder/role-views" },
            { "group": "OPERATIONS", "id": "approvals", "label": "Approvals", "endpoint": "/v1/ops/approvals/inbox" },
            { "group": "OPERATIONS", "id": "cash_counter", "label": "Cash counter", "endpoint": "/v1/cash/entries" },
            { "group": "OPERATIONS", "id": "daily_sheets", "label": "Daily sheets", "endpoint": "/v1/founder/daily-sheets" },
            { "group": "OPERATIONS", "id": "daily_ops_r2", "label": "Daily ops & R2", "endpoint": "/v1/founder/daily-ops" },
            { "group": "OPERATIONS", "id": "menu_stock", "label": "Menu & stock", "endpoint": "/v1/catalog/items" },
            { "group": "OPERATIONS", "id": "sop_tasks", "label": "SOP tasks", "endpoint": "/v1/ops/tasks" },
            { "group": "OPERATIONS", "id": "outlet_audits", "label": "Outlet audits", "endpoint": "/v1/founder/outlet-audits" },
            { "group": "OPERATIONS", "id": "staff_attendance", "label": "Staff attendance", "endpoint": "/v1/hr/attendance-logs" },
            { "group": "OPERATIONS", "id": "agreements", "label": "Agreements", "endpoint": "/v1/founder/agreements" },
            { "group": "FINANCE", "id": "finance_pnl", "label": "Finance & P&L", "endpoint": "/v1/finance/pnl" },
            { "group": "FINANCE", "id": "sales_report", "label": "Sales report", "endpoint": "/v1/reports/sales" },
            { "group": "FINANCE", "id": "royalties", "label": "Royalties", "endpoint": "/v1/franchise/royalties" },
            { "group": "FINANCE", "id": "payroll_summary", "label": "Payroll summary", "endpoint": "/v1/hr/payroll-runs" },
            { "group": "ADMINISTRATION", "id": "staff_roles", "label": "Staff & roles", "endpoint": "/v1/hr/employees" },
            { "group": "ADMINISTRATION", "id": "outlets", "label": "Outlets", "endpoint": "/v1/outlets" },
            { "group": "ADMINISTRATION", "id": "staff_accounts", "label": "Staff Accounts", "endpoint": "/v1/founder/staff-accounts" },
            { "group": "ADMINISTRATION", "id": "staff_requests", "label": "Staff Requests", "endpoint": "/v1/founder/staff-requests" },
            { "group": "ADMINISTRATION", "id": "hr_payroll_runs", "label": "HR & payroll runs", "endpoint": "/v1/hr/payroll-runs" },
            { "group": "ADMINISTRATION", "id": "control_center", "label": "Control center", "endpoint": "/v1/founder/control-center" },
            { "group": "ADMINISTRATION", "id": "receipt_branding", "label": "Receipt branding", "endpoint": "/v1/founder/receipt-branding" },
            { "group": "ADMINISTRATION", "id": "audit_log", "label": "Audit log", "endpoint": "/v1/audit/logs" },
            { "group": "ADMINISTRATION", "id": "backups_r2", "label": "Backups & R2", "endpoint": "/v1/founder/backups/r2-status" },
            { "group": "ADMINISTRATION", "id": "devices", "label": "Devices", "endpoint": "/v1/founder/devices" },
            { "group": "ADMINISTRATION", "id": "my_profile", "label": "My Profile", "endpoint": "/v1/founder/profile" },
            { "group": "ONBOARDING", "id": "onboarding_records", "label": "Onboarding Records", "endpoint": "/v1/founder/onboarding-records" }
        ]);
        HttpResponse::json("200 OK", json!({
            "count": 27,
            "outlet_app_name": brand::OUTLET_APP_NAME,
            "display_brand": brand::APP_DISPLAY_BRAND,
            "support_email": brand::SUPPORT_EMAIL,
            "tools": tools,
            "live_counts": {
                "daily_sheets": self.founder_ext.daily_sheets.len(),
                "daily_ops_logs": self.founder_ext.daily_ops_logs.len(),
                "r2_objects": self.founder_ext.r2_objects.len(),
                "outlet_audits": self.founder_ext.outlet_audits.len(),
                "agreements": self.founder_ext.agreements.len(),
                "staff_accounts": self.auth.accounts.len(),
                "staff_requests": self.founder_ext.staff_requests.len(),
                "devices": self.att_qr.devices.len(),
                "onboarding_records": self.founder_ext.onboarding_records.len(),
            }
        }))
    }

    // 2. Role views matrix
    fn ft_role_views(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let roles: Vec<Value> = Role::ALL.into_iter().map(|r| json!({
            "role": r.label(),
            "badge": r.short_badge(),
            "global_access": r.is_global_access(),
            "requires_2fa": r.requires_2fa(),
            "can_approve_cash": r.can_approve_cash(),
            "dashboard_access": r.can("dashboard_access"),
            "pos_portal": r.can("pos_portal"),
            "kitchen_portal": r.can("kitchen_portal"),
            "finance_access": r.can("manage_finance") || r.is_global_access(),
        })).collect();
        HttpResponse::json("200 OK", json!({ "count": roles.len(), "roles": roles }))
    }

    // 5. Daily sheets
    fn ft_list_daily_sheets(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let rows: Vec<_> = self.founder_ext.daily_sheets.values()
            .filter(|s| oid.map_or(true, |o| s.outlet_id == o))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "daily_sheets": rows }))
    }

    fn ft_create_daily_sheet(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !self.outlets.contains_key(&outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let bdate = clean(v.get("business_date").and_then(Value::as_str).unwrap_or(""), 16);
        if !is_iso_date(&bdate) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_BUSINESS_DATE" }));
        }
        if self.founder_ext.daily_sheets.values().any(|s| s.outlet_id == outlet_id && s.business_date == bdate) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DAILY_SHEET_EXISTS" }));
        }
        let opening = v.get("opening_cash_paise").and_then(Value::as_i64).unwrap_or(0);
        let sales = v.get("gross_sales_paise").and_then(Value::as_i64).unwrap_or(0);
        let closing = v.get("closing_cash_paise").and_then(Value::as_i64).unwrap_or(opening + sales);
        let row = DailySheetRow {
            id: format!("DS-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            business_date: bdate.clone(),
            opening_cash_paise: opening,
            gross_sales_paise: sales,
            closing_cash_paise: closing,
            variance_paise: closing - (opening + sales),
            wastage_paise: v.get("wastage_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            staff_present: v.get("staff_present").and_then(Value::as_u64).unwrap_or(0) as u32,
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 300),
            status: "draft".to_owned(),
            updated_by: sess.user_id.clone(),
            updated_unix: now,
        };
        self.founder_ext.daily_sheets.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "founder.daily_sheet_create", &row.id, &outlet_id, now, &bdate);
        HttpResponse::json("201 Created", json!({ "daily_sheet": row }))
    }

    fn ft_patch_daily_sheet(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(row) = self.founder_ext.daily_sheets.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "DAILY_SHEET_NOT_FOUND" }));
        };
        if row.status == "locked" {
            return HttpResponse::json("409 Conflict", json!({ "error": "DAILY_SHEET_LOCKED" }));
        }
        if let Some(x) = v.get("opening_cash_paise").and_then(Value::as_i64) { row.opening_cash_paise = x; }
        if let Some(x) = v.get("gross_sales_paise").and_then(Value::as_i64) { row.gross_sales_paise = x; }
        if let Some(x) = v.get("closing_cash_paise").and_then(Value::as_i64) { row.closing_cash_paise = x; }
        if let Some(x) = v.get("wastage_paise").and_then(Value::as_i64) { row.wastage_paise = x.max(0); }
        if let Some(x) = v.get("staff_present").and_then(Value::as_u64) { row.staff_present = x as u32; }
        if let Some(n) = v.get("notes").and_then(Value::as_str) { row.notes = clean(n, 300); }
        row.variance_paise = row.closing_cash_paise - (row.opening_cash_paise + row.gross_sales_paise);
        row.updated_by = sess.user_id.clone();
        row.updated_unix = now;
        let snap = row.clone();
        HttpResponse::json("200 OK", json!({ "daily_sheet": snap }))
    }

    fn ft_transition_daily_sheet(&mut self, req: &HttpRequest, id: &str, target: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(row) = self.founder_ext.daily_sheets.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "DAILY_SHEET_NOT_FOUND" }));
        };
        if row.status == "locked" {
            return HttpResponse::json("409 Conflict", json!({ "error": "DAILY_SHEET_LOCKED" }));
        }
        row.status = target.to_owned();
        row.updated_by = sess.user_id.clone();
        row.updated_unix = now;
        let snap = row.clone();
        self.log_audit(&sess.user_id, "founder.daily_sheet_transition", id, &snap.outlet_id, now, target);
        HttpResponse::json("200 OK", json!({ "daily_sheet": snap }))
    }

    // 6. Daily ops & R2 objects
    fn ft_list_daily_ops(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let rows: Vec<_> = self.founder_ext.daily_ops_logs.iter()
            .filter(|x| oid.map_or(true, |o| x.outlet_id == o))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "daily_ops": rows, "r2_bucket": self.founder_ext.control_center.r2_bucket }))
    }

    fn ft_create_daily_ops(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let bdate = clean(v.get("business_date").and_then(Value::as_str).unwrap_or("2026-12-31"), 16);
        if !is_iso_date(&bdate) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_BUSINESS_DATE" }));
        }
        let shift = clean(v.get("shift").and_then(Value::as_str).unwrap_or("opening"), 16).to_ascii_lowercase();
        if !matches!(shift.as_str(), "opening" | "mid" | "closing") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SHIFT" }));
        }
        let row = DailyOpsLogRow {
            id: format!("DOPS-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            business_date: bdate,
            shift,
            checklist_done: v.get("checklist_done").and_then(Value::as_u64).unwrap_or(0) as u32,
            checklist_total: v.get("checklist_total").and_then(Value::as_u64).unwrap_or(10) as u32,
            temperature_ok: v.get("temperature_ok").and_then(Value::as_bool).unwrap_or(true),
            hygiene_ok: v.get("hygiene_ok").and_then(Value::as_bool).unwrap_or(true),
            r2_object_id: v.get("r2_object_id").and_then(Value::as_str).map(|s| clean(s, 80)),
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 300),
            submitted_by: sess.user_id.clone(),
            ts_unix: now,
        };
        self.founder_ext.daily_ops_logs.push(row.clone());
        self.log_audit(&sess.user_id, "founder.daily_ops_submit", &row.id, &outlet_id, now, &row.shift);
        HttpResponse::json("201 Created", json!({ "daily_ops": row }))
    }

    fn ft_list_r2(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let cat = query_param(req, "category");
        let rows: Vec<_> = self.founder_ext.r2_objects.values()
            .filter(|o| cat.map_or(true, |c| o.category.eq_ignore_ascii_case(c)))
            .collect();
        let configured = std::env::var("BHOJANTRA_R2_ENDPOINT").is_ok_and(|s| !s.trim().is_empty());
        HttpResponse::json("200 OK", json!({
            "bucket": self.founder_ext.control_center.r2_bucket,
            "r2_remote_configured": configured,
            "count": rows.len(),
            "objects": rows,
        }))
    }

    fn ft_create_r2(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let key = clean(v.get("object_key").and_then(Value::as_str).unwrap_or(""), 191);
        if key.is_empty() || key.contains("..") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_OBJECT_KEY" }));
        }
        let category = clean(v.get("category").and_then(Value::as_str).unwrap_or("daily_ops"), 24).to_ascii_lowercase();
        if !matches!(category.as_str(), "daily_ops" | "audit" | "backup" | "receipt" | "agreement") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_R2_CATEGORY" }));
        }
        let content_type = clean(v.get("content_type").and_then(Value::as_str).unwrap_or("application/octet-stream"), 64);
        let size_bytes = v.get("size_bytes").and_then(Value::as_u64).unwrap_or(0);
        let digest = v.get("sha256").and_then(Value::as_str).map(|s| clean(s, 64)).filter(|s| s.len() == 64)
            .unwrap_or_else(|| hex_encode(&sha256(key.as_bytes())));
        let row = R2ObjectRow {
            id: format!("R2-{}", new_uuid_v7().to_ascii_uppercase()),
            bucket: self.founder_ext.control_center.r2_bucket.clone(),
            object_key: key,
            category,
            content_type,
            size_bytes,
            sha256: digest,
            outlet_id: clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48),
            storage_mode: "local_staged".to_owned(),
            created_by: sess.user_id.clone(),
            created_unix: now,
        };
        self.founder_ext.r2_objects.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "founder.r2_stage", &row.id, &row.outlet_id, now, &row.object_key);
        HttpResponse::json("201 Created", json!({ "object": row }))
    }

    fn ft_delete_r2(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(removed) = self.founder_ext.r2_objects.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "R2_OBJECT_NOT_FOUND" }));
        };
        self.log_audit(&sess.user_id, "founder.r2_delete", id, &removed.outlet_id, now, &removed.object_key);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    // 9. Outlet audits
    fn ft_list_audits(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let rows: Vec<_> = self.founder_ext.outlet_audits.values().collect();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "outlet_audits": rows }))
    }

    fn ft_create_audit(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let adate = clean(v.get("audit_date").and_then(Value::as_str).unwrap_or("2026-12-31"), 16);
        if !is_iso_date(&adate) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_AUDIT_DATE" }));
        }
        let h = v.get("hygiene_score").and_then(Value::as_u64).unwrap_or(20).min(25) as u8;
        let s = v.get("safety_score").and_then(Value::as_u64).unwrap_or(20).min(25) as u8;
        let c = v.get("cash_score").and_then(Value::as_u64).unwrap_or(20).min(25) as u8;
        let o = v.get("sop_score").and_then(Value::as_u64).unwrap_or(20).min(25) as u8;
        let row = OutletAuditRow {
            id: format!("AUD-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            audit_date: adate,
            auditor_id: sess.user_id.clone(),
            hygiene_score: h,
            safety_score: s,
            cash_score: c,
            sop_score: o,
            total_score: h + s + c + o,
            findings: clean(v.get("findings").and_then(Value::as_str).unwrap_or(""), 400),
            corrective_action: clean(v.get("corrective_action").and_then(Value::as_str).unwrap_or(""), 400),
            status: "open".to_owned(),
            updated_unix: now,
        };
        self.founder_ext.outlet_audits.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "founder.outlet_audit_create", &row.id, &outlet_id, now, &format!("score={}", row.total_score));
        HttpResponse::json("201 Created", json!({ "audit": row }))
    }

    fn ft_patch_audit(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(row) = self.founder_ext.outlet_audits.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "AUDIT_NOT_FOUND" }));
        };
        if let Some(st) = v.get("status").and_then(Value::as_str) {
            let s = st.trim().to_ascii_lowercase();
            if !matches!(s.as_str(), "open" | "in_review" | "closed") {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_AUDIT_STATUS" }));
            }
            row.status = s;
        }
        if let Some(ca) = v.get("corrective_action").and_then(Value::as_str) { row.corrective_action = clean(ca, 400); }
        row.updated_unix = now;
        let snap = row.clone();
        self.log_audit(&sess.user_id, "founder.outlet_audit_update", id, &snap.outlet_id, now, &snap.status);
        HttpResponse::json("200 OK", json!({ "audit": snap }))
    }

    // 11. Agreements
    fn ft_list_agreements(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let rows: Vec<_> = self.founder_ext.agreements.values().collect();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "agreements": rows }))
    }

    fn ft_create_agreement(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let party = clean(v.get("party_name").and_then(Value::as_str).unwrap_or(""), 120);
        let ref_no = clean(v.get("reference_no").and_then(Value::as_str).unwrap_or(""), 64);
        let start = clean(v.get("start_date").and_then(Value::as_str).unwrap_or(""), 16);
        let end = clean(v.get("end_date").and_then(Value::as_str).unwrap_or(""), 16);
        if party.is_empty() || ref_no.is_empty() || !is_iso_date(&start) || !is_iso_date(&end) || end < start {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_AGREEMENT_FIELDS" }));
        }
        let kind = clean(v.get("kind").and_then(Value::as_str).unwrap_or("franchise"), 24).to_ascii_lowercase();
        if !matches!(kind.as_str(), "franchise" | "lease" | "vendor" | "nda") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_AGREEMENT_KIND" }));
        }
        let row = AgreementRow {
            id: format!("AGR-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48),
            kind,
            party_name: party,
            reference_no: ref_no,
            start_date: start,
            end_date: end,
            fee_paise: v.get("fee_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            status: "active".to_owned(),
            r2_object_id: v.get("r2_object_id").and_then(Value::as_str).map(|s| clean(s, 80)),
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 300),
            updated_unix: now,
        };
        self.founder_ext.agreements.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "founder.agreement_create", &row.id, &row.outlet_id, now, &row.reference_no);
        HttpResponse::json("201 Created", json!({ "agreement": row }))
    }

    fn ft_patch_agreement(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(row) = self.founder_ext.agreements.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "AGREEMENT_NOT_FOUND" }));
        };
        if let Some(st) = v.get("status").and_then(Value::as_str) {
            let s = st.trim().to_ascii_lowercase();
            if !matches!(s.as_str(), "active" | "expiring" | "expired" | "terminated") {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_AGREEMENT_STATUS" }));
            }
            row.status = s;
        }
        if let Some(ed) = v.get("end_date").and_then(Value::as_str) {
            if !is_iso_date(ed) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE" })); }
            row.end_date = ed.to_owned();
        }
        if let Some(n) = v.get("notes").and_then(Value::as_str) { row.notes = clean(n, 300); }
        row.updated_unix = now;
        let snap = row.clone();
        self.log_audit(&sess.user_id, "founder.agreement_update", id, &snap.outlet_id, now, &snap.status);
        HttpResponse::json("200 OK", json!({ "agreement": snap }))
    }

    fn ft_delete_agreement(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(removed) = self.founder_ext.agreements.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "AGREEMENT_NOT_FOUND" }));
        };
        self.log_audit(&sess.user_id, "founder.agreement_delete", id, &removed.outlet_id, now, &removed.reference_no);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    // 18. Staff Accounts
    fn ft_list_staff_accounts(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let rows: Vec<Value> = self.auth.accounts.values().map(|a| {
            let active_s = self.auth.sessions.values().filter(|s| s.user_id == a.user_id && !s.revoked && s.expires_unix > now).count();
            redact_account(a, active_s)
        }).collect();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "accounts": rows }))
    }

    fn ft_create_staff_account(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let login_id = clean(v.get("login_id").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_lowercase();
        let email = clean(v.get("email").and_then(Value::as_str).unwrap_or(""), 120);
        let emp_code = clean(v.get("emp_code").and_then(Value::as_str).unwrap_or(""), 32).to_ascii_uppercase();
        let pin = v.get("pin").and_then(Value::as_str).unwrap_or("").trim();
        let Some(role) = v.get("role").and_then(Value::as_str).and_then(parse_role) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ROLE" }));
        };
        if login_id.is_empty() || emp_code.is_empty() || pin.len() != 6 || !pin.bytes().all(|b| b.is_ascii_digit()) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ACCOUNT_OR_PIN" }));
        }
        if self.auth.accounts.values().any(|a| a.login_id.eq_ignore_ascii_case(&login_id) || a.emp_code.eq_ignore_ascii_case(&emp_code)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_LOGIN_OR_EMP_CODE" }));
        }
        let uid = format!("usr-{login_id}");
        let outlets: Vec<String> = v.get("assigned_outlets").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|s| clean(s, 48)).collect())
            .filter(|v: &Vec<String>| !v.is_empty())
            .unwrap_or_else(|| vec!["out-main".to_owned()]);
        let acc = AccountRecord {
            user_id: uid.clone(),
            login_id: login_id.clone(),
            email,
            emp_code,
            role,
            assigned_outlets: outlets,
            password_salt: format!("salt-{login_id}"),
            password_hash_hex: hex_encode(&sha256(pin.as_bytes())),
            pin_hash_hex: hex_encode(&sha256(pin.as_bytes())),
            totp_secret: String::new(),
            disabled: false,
            must_change_password: true,
            failed_attempts: 0,
            locked_until_unix: 0,
            recovery_hashes: Default::default(),
        };
        let snap = redact_account(&acc, 0);
        self.auth.accounts.insert(uid.clone(), acc);
        self.log_audit(&sess.user_id, "founder.staff_account_create", &uid, "*", now, &login_id);
        HttpResponse::json("201 Created", json!({ "account": snap }))
    }

    fn ft_patch_staff_account(&mut self, req: &HttpRequest, uid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(acc) = self.auth.accounts.get_mut(uid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        if let Some(r_str) = v.get("role").and_then(Value::as_str) {
            let Some(r) = parse_role(r_str) else {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ROLE" }));
            };
            acc.role = r;
        }
        if let Some(arr) = v.get("assigned_outlets").and_then(Value::as_array) {
            acc.assigned_outlets = arr.iter().filter_map(Value::as_str).map(|s| clean(s, 48)).collect();
        }
        if let Some(e) = v.get("email").and_then(Value::as_str) { acc.email = clean(e, 120); }
        let snap = redact_account(acc, 0);
        self.log_audit(&sess.user_id, "founder.staff_account_update", uid, "*", now, "updated");
        HttpResponse::json("200 OK", json!({ "account": snap }))
    }

    fn ft_reset_account_pin(&mut self, req: &HttpRequest, uid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let new_pin = v.get("new_pin").and_then(Value::as_str).unwrap_or("").trim();
        if new_pin.len() != 6 || !new_pin.bytes().all(|b| b.is_ascii_digit()) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PIN" }));
        }
        let Some(acc) = self.auth.accounts.get_mut(uid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        acc.pin_hash_hex = hex_encode(&sha256(new_pin.as_bytes()));
        acc.failed_attempts = 0;
        acc.locked_until_unix = 0;
        acc.must_change_password = true;
        self.log_audit(&sess.user_id, "founder.staff_account_reset_pin", uid, "*", now, "pin_reset");
        HttpResponse::json("200 OK", json!({ "user_id": uid, "pin_reset": true, "lockout_cleared": true }))
    }

    fn ft_toggle_account_active(&mut self, req: &HttpRequest, uid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        if uid == sess.user_id {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CANNOT_DISABLE_SELF" }));
        }
        let Some(acc) = self.auth.accounts.get_mut(uid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        acc.disabled = !acc.disabled;
        let disabled = acc.disabled;
        if disabled {
            for s in self.auth.sessions.values_mut() {
                if s.user_id == uid { s.revoked = true; }
            }
        }
        self.log_audit(&sess.user_id, "founder.staff_account_toggle", uid, "*", now, &format!("disabled={disabled}"));
        HttpResponse::json("200 OK", json!({ "user_id": uid, "disabled": disabled }))
    }

    fn ft_revoke_account_sessions(&mut self, req: &HttpRequest, uid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let mut revoked = 0usize;
        for s in self.auth.sessions.values_mut() {
            if s.user_id == uid && !s.revoked {
                s.revoked = true;
                revoked += 1;
            }
        }
        self.log_audit(&sess.user_id, "founder.staff_account_revoke_sessions", uid, "*", now, &format!("revoked={revoked}"));
        HttpResponse::json("200 OK", json!({ "user_id": uid, "revoked_sessions": revoked }))
    }

    // 19. Staff Requests unified inbox
    fn ft_list_staff_requests(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let mut items: Vec<Value> = self.founder_ext.staff_requests.values().map(|r| json!(r)).collect();
        for lv in self.tools.leaves.values().filter(|l| l.status == "pending") {
            items.push(json!({
                "id": lv.id, "emp_code": lv.employee_id, "outlet_id": lv.outlet_id,
                "kind": "leave", "summary": format!("{} {} day(s) ({})", lv.leave_type, lv.days, lv.start_date),
                "status": lv.status, "source": "leaves"
            }));
        }
        for ob in self.founder_ext.onboarding_records.values().filter(|o| o.status == "pending") {
            items.push(json!({
                "id": ob.id, "emp_code": ob.emp_code, "outlet_id": ob.outlet_id,
                "kind": "onboarding", "summary": format!("KYC onboarding: {} ({})", ob.full_name, ob.role),
                "status": ob.status, "source": "onboarding"
            }));
        }
        HttpResponse::json("200 OK", json!({ "count": items.len(), "requests": items }))
    }

    fn ft_create_staff_request(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let summary = clean(v.get("summary").and_then(Value::as_str).unwrap_or(""), 240);
        if summary.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SUMMARY_REQUIRED" }));
        }
        let kind = clean(v.get("kind").and_then(Value::as_str).unwrap_or("profile_change"), 24).to_ascii_lowercase();
        let row = StaffRequestRow {
            id: format!("SRQ-{}", new_uuid_v7().to_ascii_uppercase()),
            emp_code: clean(v.get("emp_code").and_then(Value::as_str).unwrap_or(&sess.user_id), 32),
            outlet_id: clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48),
            kind,
            summary,
            status: "pending".to_owned(),
            decided_by: None,
            created_unix: now,
        };
        self.founder_ext.staff_requests.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "request": row }))
    }

    fn ft_decide_staff_request(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let decision = v.get("decision").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        if decision != "approved" && decision != "rejected" {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DECISION" }));
        }
        let Some(row) = self.founder_ext.staff_requests.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "REQUEST_NOT_FOUND" }));
        };
        if row.status != "pending" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_DECIDED" }));
        }
        row.status = decision.clone();
        row.decided_by = Some(sess.user_id.clone());
        let snap = row.clone();
        self.log_audit(&sess.user_id, "founder.staff_request_decide", id, &snap.outlet_id, now, &decision);
        HttpResponse::json("200 OK", json!({ "request": snap }))
    }

    // 21. Control center
    fn ft_get_control_center(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let active_sessions = self.auth.sessions.values().filter(|s| !s.revoked && s.expires_unix > now).count();
        HttpResponse::json("200 OK", json!({
            "control_center": self.founder_ext.control_center,
            "runtime": {
                "outlets_count": self.outlets.len(),
                "active_sessions": active_sessions,
                "r2_objects_count": self.founder_ext.r2_objects.len(),
                "hrms_enabled": self.integrations_ext.hrms.enabled,
                "erpnext_enabled": self.integrations_ext.erpnext.enabled,
                "lockout_secs": LOCKOUT_SECS,
            }
        }))
    }

    fn ft_patch_control_center(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let cc = &mut self.founder_ext.control_center;
        if let Some(b) = v.get("maintenance_mode").and_then(Value::as_bool) { cc.maintenance_mode = b; }
        if let Some(b) = v.get("strict_pay_at_outlet").and_then(Value::as_bool) { cc.strict_pay_at_outlet = b; }
        if let Some(b) = v.get("emergency_lock_sales").and_then(Value::as_bool) { cc.emergency_lock_sales = b; }
        if let Some(b) = v.get("auto_nightly_backup").and_then(Value::as_bool) { cc.auto_nightly_backup = b; }
        if let Some(bkt) = v.get("r2_bucket").and_then(Value::as_str) {
            let c = clean(bkt, 64);
            if !c.is_empty() { cc.r2_bucket = c; }
        }
        if let Some(n) = v.get("notice_banner").and_then(Value::as_str) { cc.notice_banner = clean(n, 200); }
        cc.updated_by = sess.user_id.clone();
        cc.updated_unix = now;
        let snap = cc.clone();
        self.log_audit(&sess.user_id, "founder.control_center_update", "global", "*", now, &format!("maint={}", snap.maintenance_mode));
        HttpResponse::json("200 OK", json!({ "control_center": snap }))
    }

    fn ft_force_logout_all(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (caller_tok_hash, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let mut revoked = 0usize;
        for (h, s) in self.auth.sessions.iter_mut() {
            if h != &caller_tok_hash && !s.revoked {
                s.revoked = true;
                revoked += 1;
            }
        }
        self.log_audit(&sess.user_id, "founder.force_logout_all", "global", "*", now, &format!("revoked={revoked}"));
        HttpResponse::json("200 OK", json!({ "revoked_sessions": revoked }))
    }

    // 22. Receipt branding
    fn ft_get_receipt_branding(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        HttpResponse::json("200 OK", json!({
            "receipt_branding": self.founder_ext.receipt_branding,
            "gstin": self.tools.settings.gstin,
            "fssai": self.tools.settings.fssai,
            "currency_code": self.tools.settings.currency_code,
        }))
    }

    fn ft_patch_receipt_branding(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let rb = &mut self.founder_ext.receipt_branding;
        if let Some(s) = v.get("outlet_app_name").and_then(Value::as_str) {
            let c = clean(s, 80);
            if !c.is_empty() {
                rb.outlet_app_name = c.clone();
                self.tools.settings.business_name = c;
            }
        }
        if let Some(s) = v.get("brand_subtitle").and_then(Value::as_str) { rb.brand_subtitle = clean(s, 100); }
        if let Some(s) = v.get("support_email").and_then(Value::as_str) { rb.support_email = clean(s, 120); }
        if let Some(s) = v.get("header_note").and_then(Value::as_str) { rb.header_note = clean(s, 80); }
        if let Some(s) = v.get("footer_note").and_then(Value::as_str) { rb.footer_note = clean(s, 160); }
        if let Some(b) = v.get("show_logo").and_then(Value::as_bool) { rb.show_logo = b; }
        if let Some(b) = v.get("show_gstin").and_then(Value::as_bool) { rb.show_gstin = b; }
        if let Some(b) = v.get("show_fssai").and_then(Value::as_bool) { rb.show_fssai = b; }
        if let Some(b) = v.get("show_upi_qr").and_then(Value::as_bool) { rb.show_upi_qr = b; }
        if let Some(w) = v.get("paper_width_mm").and_then(Value::as_u64) {
            rb.paper_width_mm = if w <= 58 { 58 } else { 80 };
        }
        rb.updated_unix = now;
        let snap = rb.clone();
        self.log_audit(&sess.user_id, "founder.receipt_branding_update", "branding", "*", now, &snap.outlet_app_name);
        HttpResponse::json("200 OK", json!({ "receipt_branding": snap }))
    }

    // 24. Backups & R2 status/stage
    fn ft_backups_r2_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let backup_objs: Vec<_> = self.founder_ext.r2_objects.values().filter(|o| o.category == "backup").collect();
        HttpResponse::json("200 OK", json!({
            "bucket": self.founder_ext.control_center.r2_bucket,
            "local_backups_count": self.backups.len(),
            "r2_backup_objects_count": backup_objs.len(),
            "r2_remote_configured": std::env::var("BHOJANTRA_R2_ENDPOINT").is_ok_and(|s| !s.trim().is_empty()),
            "auto_nightly_backup": self.founder_ext.control_center.auto_nightly_backup,
            "r2_backup_objects": backup_objs,
        }))
    }

    fn ft_backups_r2_stage(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let key = format!("backups/bhojantra-{now}.enc.json");
        let row = R2ObjectRow {
            id: format!("R2-BKP-{}", new_uuid_v7().to_ascii_uppercase()),
            bucket: self.founder_ext.control_center.r2_bucket.clone(),
            object_key: key.clone(),
            category: "backup".to_owned(),
            content_type: "application/json".to_owned(),
            size_bytes: 0,
            sha256: hex_encode(&sha256(key.as_bytes())),
            outlet_id: "*".to_owned(),
            storage_mode: "local_staged".to_owned(),
            created_by: sess.user_id.clone(),
            created_unix: now,
        };
        self.founder_ext.r2_objects.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "founder.backup_r2_stage", &row.id, "*", now, &key);
        HttpResponse::json("201 Created", json!({ "staged": row }))
    }

    // 25. Devices
    fn ft_list_devices(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let devices: Vec<_> = self.att_qr.devices.values().collect();
        HttpResponse::json("200 OK", json!({ "count": devices.len(), "devices": devices }))
    }

    fn ft_set_device_status(&mut self, req: &HttpRequest, id: &str, status: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(dev) = self.att_qr.devices.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "DEVICE_NOT_FOUND" }));
        };
        dev.status = status.to_owned();
        let snap = dev.clone();
        self.log_audit(&sess.user_id, "founder.device_status", id, &snap.outlet_id, now, status);
        HttpResponse::json("200 OK", json!({ "device": snap }))
    }

    // 26. My Profile
    fn ft_get_profile(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let acc = self.auth.accounts.get(&sess.user_id);
        let meta = self.founder_ext.profiles.get(&sess.user_id);
        HttpResponse::json("200 OK", json!({
            "profile": {
                "user_id": sess.user_id,
                "role": sess.role.label(),
                "display_name": meta.map(|m| m.display_name.as_str()).unwrap_or(&sess.user_id),
                "email": meta.map(|m| m.email.as_str()).or_else(|| acc.map(|a| a.email.as_str())).unwrap_or(brand::SUPPORT_EMAIL),
                "phone": meta.map(|m| m.phone.as_str()).unwrap_or(""),
                "default_outlet_id": meta.map(|m| m.default_outlet_id.as_str()).unwrap_or("out-main"),
                "assigned_outlets": sess.assigned_outlets,
                "mfa_day_verified": sess.mfa_day_verified,
            }
        }))
    }

    fn ft_patch_profile(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let entry = self.founder_ext.profiles.entry(sess.user_id.clone()).or_insert_with(|| FounderProfileMeta {
            user_id: sess.user_id.clone(),
            display_name: sess.user_id.clone(),
            email: self.auth.accounts.get(&sess.user_id).map(|a| a.email.clone()).unwrap_or_default(),
            phone: String::new(),
            default_outlet_id: "out-main".to_owned(),
            updated_unix: now,
        });
        if let Some(n) = v.get("display_name").and_then(Value::as_str) {
            let c = clean(n, 80);
            if !c.is_empty() { entry.display_name = c; }
        }
        if let Some(e) = v.get("email").and_then(Value::as_str) { entry.email = clean(e, 120); }
        if let Some(ph) = v.get("phone").and_then(Value::as_str) { entry.phone = clean(ph, 24); }
        if let Some(o) = v.get("default_outlet_id").and_then(Value::as_str) {
            if self.outlets.contains_key(o) { entry.default_outlet_id = o.to_owned(); }
        }
        entry.updated_unix = now;
        let snap = entry.clone();
        self.log_audit(&sess.user_id, "founder.profile_update", &sess.user_id, &snap.default_outlet_id, now, "updated");
        HttpResponse::json("200 OK", json!({ "profile": snap }))
    }

    fn ft_change_own_pin(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let new_pin = v.get("new_pin").and_then(Value::as_str).unwrap_or("").trim();
        if new_pin.len() != 6 || !new_pin.bytes().all(|b| b.is_ascii_digit()) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PIN" }));
        }
        let Some(acc) = self.auth.accounts.get_mut(&sess.user_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        acc.pin_hash_hex = hex_encode(&sha256(new_pin.as_bytes()));
        self.log_audit(&sess.user_id, "founder.profile_pin_change", &sess.user_id, "*", now, "pin_updated");
        HttpResponse::json("200 OK", json!({ "pin_updated": true }))
    }

    // 27. Onboarding Records
    fn ft_list_onboarding(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_founder_global(req, now) { return r; }
        let rows: Vec<_> = self.founder_ext.onboarding_records.values().collect();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "records": rows }))
    }

    fn ft_create_onboarding(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_code = clean(v.get("emp_code").and_then(Value::as_str).unwrap_or(""), 32).to_ascii_uppercase();
        let full_name = clean(v.get("full_name").and_then(Value::as_str).unwrap_or(""), 120);
        if emp_code.is_empty() || full_name.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "EMP_CODE_AND_NAME_REQUIRED" }));
        }
        let row = OnboardingRecordRow {
            id: format!("ONB-{}", new_uuid_v7().to_ascii_uppercase()),
            emp_code,
            full_name,
            outlet_id: clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48),
            role: clean(v.get("role").and_then(Value::as_str).unwrap_or("Employee"), 32),
            phone: clean(v.get("phone").and_then(Value::as_str).unwrap_or(""), 24),
            id_type: clean(v.get("id_type").and_then(Value::as_str).unwrap_or("PAN"), 24),
            id_last4: last4(v.get("id_last4").or_else(|| v.get("id_number")).and_then(Value::as_str).unwrap_or("")),
            bank_name: clean(v.get("bank_name").and_then(Value::as_str).unwrap_or(""), 64),
            bank_last4: last4(v.get("bank_last4").or_else(|| v.get("bank_account")).and_then(Value::as_str).unwrap_or("")),
            status: "pending".to_owned(),
            decided_by: None,
            created_unix: now,
        };
        self.founder_ext.onboarding_records.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "founder.onboarding_create", &row.id, &row.outlet_id, now, &row.emp_code);
        HttpResponse::json("201 Created", json!({ "record": row }))
    }

    fn ft_patch_onboarding(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(row) = self.founder_ext.onboarding_records.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ONBOARDING_NOT_FOUND" }));
        };
        if let Some(p) = v.get("phone").and_then(Value::as_str) { row.phone = clean(p, 24); }
        if let Some(b) = v.get("bank_name").and_then(Value::as_str) { row.bank_name = clean(b, 64); }
        if let Some(r) = v.get("role").and_then(Value::as_str) { row.role = clean(r, 32); }
        let snap = row.clone();
        self.log_audit(&sess.user_id, "founder.onboarding_update", id, &snap.outlet_id, now, "updated");
        HttpResponse::json("200 OK", json!({ "record": snap }))
    }

    fn ft_decide_onboarding(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_founder_global(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let decision = v.get("decision").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        if decision != "approved" && decision != "rejected" {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DECISION" }));
        }
        let Some(row) = self.founder_ext.onboarding_records.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ONBOARDING_NOT_FOUND" }));
        };
        if row.status != "pending" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_DECIDED" }));
        }
        row.status = decision.clone();
        row.decided_by = Some(sess.user_id.clone());
        let snap = row.clone();
        self.log_audit(&sess.user_id, "founder.onboarding_decide", id, &snap.outlet_id, now, &decision);
        HttpResponse::json("200 OK", json!({ "record": snap }))
    }
}
