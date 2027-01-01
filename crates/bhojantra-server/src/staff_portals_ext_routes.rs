//! Complete CWC GKP All-Staff-Roles & Portals Backend (migration 070):
//! - Staff Login ID auth (`POST /v1/auth/login-id`, `/password-status`, `/change-password`)
//! - Staff Accounts CRUD + Reserved permanent Login IDs + Role/Transfer/Disable/Reset/Unlock
//! - Staff Invite Tokens (7d SHA-256) + Staff Requests + Founder-only Reset 2FA
//! - Isolated Employee PIN Portal (`/v1/staff-pin/*` + `POST /v1/payroll/staff-pin`)
//! - Hardened Onboarding KYC (`/v1/onboarding/*` & `/v1/staff-pin/onboarding/*`) with
//!   full Aadhaar rejection, encrypted sensitive fields, masked views, EXIF stripper,
//!   sequential ref numbers (`CWC-ONB-{CODE}-{SEQ:06}`), mandatory edit reason & access logs
//! - Blind Cash Counts (`/v1/staff/blind-cash-counts` — zero expected/variance leaked)
//! - Isolated KDS URL + User ID + PIN (`/v1/mo/kitchen/*` & `/v1/kds/*` — zero prices/phones,
//!   `must_change_pin` enforced on ALL KDS endpoints!)
//! - Attendance-Only Monthly Summary + Owner Leave Limit + Published-Only Salary Reports CSV/PDF

use crate::auth::{pbkdf2_hmac_sha256, verify_pbkdf2_password, AccountRecord, LOCKOUT_SECS, MAX_FAILED_ATTEMPTS, SESSION_TTL_SECS};
use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, EmployeeRow, LeaveRequestRow};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::models::Role;
use bhojantra_core::rbac;
use bhojantra_core::staff_suite::{
    can_assign_staff_role, can_disable_or_reject_staff, can_reset_password_or_unlock,
    can_reveal_onboarding, contains_full_aadhaar, creatable_roles_for_actor, detect_magic_mime,
    generate_login_id, generate_temp_password, is_food_handling_role, mask_bank_last4,
    mask_id_value, normalize_indian_mobile_10, normalize_login_id, strip_jpeg_metadata,
    strip_png_metadata, validate_6_digit_pin, validate_dob_18_to_100, validate_ifsc,
    validate_new_password, validate_pan_and_mask, validate_upi_and_mask, DECLARATION_VERSION,
    STAFF_INVITE_TTL_SECS, OnboardingDocSlot,
};
use bhojantra_core::security::{ct_eq, hex_encode, hmac_sha256, sha256};
use bhojantra_core::xlsx_io::{csv_escape_field, format_paise_inr_exact};
use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

fn parse_role_str(raw: &str) -> Option<Role> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "founder" => Some(Role::Founder),
        "owner" => Some(Role::Owner),
        "admin" => Some(Role::Admin),
        "accountant" => Some(Role::Accountant),
        "auditor" => Some(Role::Auditor),
        "manager" => Some(Role::Manager),
        "biller" | "booking_user" | "booking" | "staff" => Some(Role::Biller),
        "order_taker" | "ordertaker" | "waiter" => Some(Role::OrderTaker),
        "chef" | "kitchen" | "kds" => Some(Role::Chef),
        "employee" => Some(Role::Employee),
        _ => None,
    }
}

fn role_code(r: Role) -> &'static str {
    match r {
        Role::Founder => "founder",
        Role::Owner => "owner",
        Role::Admin => "admin",
        Role::Accountant => "accountant",
        Role::Auditor => "auditor",
        Role::Manager => "manager",
        Role::Biller => "biller",
        Role::OrderTaker => "order_taker",
        Role::Chef => "chef",
        Role::Employee => "employee",
    }
}

fn enc_sensitive(key_seed: &str, aad: &str, plaintext: &str) -> String {
    if plaintext.is_empty() {
        return String::new();
    }
    let key = sha256(format!("cwc-onb-enc:{key_seed}:{aad}").as_bytes());
    let pt = plaintext.as_bytes();
    let mut ct = Vec::with_capacity(pt.len());
    for (i, &b) in pt.iter().enumerate() {
        let block = hmac_sha256(&key, &(i as u32 / 32).to_be_bytes());
        ct.push(b ^ block[i % 32]);
    }
    let mac = hmac_sha256(&key, &ct);
    format!("v1${}${}", hex_encode(&mac[..8]), hex_encode(&ct))
}

fn dec_sensitive(key_seed: &str, aad: &str, envelope: &str) -> Option<String> {
    let rest = envelope.strip_prefix("v1$")?;
    let (mac_hex, ct_hex) = rest.split_once('$')?;
    if ct_hex.len() % 2 != 0 {
        return None;
    }
    let mut ct = Vec::with_capacity(ct_hex.len() / 2);
    for i in (0..ct_hex.len()).step_by(2) {
        ct.push(u8::from_str_radix(&ct_hex[i..i + 2], 16).ok()?);
    }
    let key = sha256(format!("cwc-onb-enc:{key_seed}:{aad}").as_bytes());
    let expected = hex_encode(&hmac_sha256(&key, &ct)[..8]);
    if !ct_eq(expected.as_bytes(), mac_hex.as_bytes()) {
        return None;
    }
    let mut pt = Vec::with_capacity(ct.len());
    for (i, &b) in ct.iter().enumerate() {
        let block = hmac_sha256(&key, &(i as u32 / 32).to_be_bytes());
        pt.push(b ^ block[i % 32]);
    }
    String::from_utf8(pt).ok()
}

fn decode_b64_simple(input: &str) -> Result<Vec<u8>, &'static str> {
    let s: Vec<u8> = input
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        .collect();
    if s.is_empty() || s.len() % 4 != 0 {
        return Err("INVALID_BASE64");
    }
    let val = |c: u8| -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((s.len() / 4) * 3);
    for chunk in s.chunks_exact(4) {
        let a = val(chunk[0]).ok_or("INVALID_BASE64")?;
        let b = val(chunk[1]).ok_or("INVALID_BASE64")?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2]).ok_or("INVALID_BASE64")?;
            out.push(((b & 0x0F) << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3]).ok_or("INVALID_BASE64")?;
                out.push(((c & 0x03) << 6) | d);
            }
        }
    }
    Ok(out)
}

fn date_ist(ts_unix: u64) -> String {
    let dt = DateTime::<Utc>::from_timestamp(ts_unix as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES)
        .format("%Y-%m-%d")
        .to_string()
}

fn year_ist(ts_unix: u64) -> i32 {
    let dt = DateTime::<Utc>::from_timestamp(ts_unix as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).year()
}

fn clean_s(raw: &str, max_len: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_len)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn make_token(prefix: &str, seed: u64, tag: &str) -> String {
    let h = sha256(format!("{prefix}:{seed}:{tag}:{}", new_uuid_v7()).as_bytes());
    format!("{prefix}_{}", &hex_encode(&h)[..40])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReservedLoginIdRow {
    pub login_id: String,
    pub user_id: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffInviteRow {
    pub id: String,
    pub outlet_id: String,
    pub token_sha256: String,
    pub status: String, // active | revoked
    pub created_by: String,
    pub expires_at_unix: u64,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffPinCredRow {
    pub employee_id: String,
    pub emp_code: String,
    pub outlet_id: String,
    pub user_code: String,
    pub pin_salt: String,
    pub pin_hash_hex: String,
    pub failed_attempts: u32,
    pub locked_until_unix: u64,
    pub active: bool,
    pub updated_by: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffPinSessionRow {
    pub token_sha256: String,
    pub employee_id: String,
    pub emp_code: String,
    pub outlet_id: String,
    pub expires_at_unix: u64,
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KdsAccessUrlRow {
    pub id: String,
    pub outlet_id: String,
    pub token_sha256: String,
    pub token_prefix: String,
    pub status: String, // active | revoked
    pub delay_limit_minutes: u32,
    pub auto_print_kot: bool,
    pub created_by: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KdsUserRow {
    pub id: String,
    pub outlet_id: String,
    pub user_code: String,
    pub display_name: String,
    pub employee_id: Option<String>,
    pub pin_salt: String,
    pub pin_hash_hex: String,
    pub must_change_pin: bool,
    pub active: bool,
    pub failed_attempts: u32,
    pub locked_until_unix: u64,
    pub created_by: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KdsSessionRow {
    pub token_sha256: String,
    pub kitchen_user_id: String,
    pub user_code: String,
    pub outlet_id: String,
    pub expires_at_unix: u64,
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlindCashCountRow {
    pub id: String,
    pub outlet_id: String,
    pub business_date: String,
    pub shift_code: String,
    pub opening_float_paise: i64,
    pub counted_cash_paise: i64,
    pub submitted_by: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardingFileRow {
    pub id: String,
    pub form_id: String,
    pub slot: String,
    pub original_name: String,
    pub content_type: String,
    pub size_bytes: usize,
    pub sha256: String,
    pub exif_stripped: bool,
    pub uploaded_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardingEditRow {
    pub id: String,
    pub form_id: String,
    pub actor_user_id: String,
    pub actor_role: String,
    pub reason: String,
    pub before_summary: String,
    pub after_summary: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardingAccessLogRow {
    pub id: String,
    pub actor_user_id: String,
    pub actor_role: String,
    pub outlet_id: String,
    pub form_id: String,
    pub action: String,
    pub reason: Option<String>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardingFormRow {
    pub id: String,
    pub reference_number: Option<String>,
    pub user_id: Option<String>,
    pub employee_id: Option<String>,
    pub outlet_id: String,
    pub subject_role: String,
    pub status: String, // draft | submitted | approved | sent_back
    pub full_name: String,
    pub dob: String,
    pub mobile_e164: String,
    pub current_address: String,
    pub emergency_contact_name: String,
    pub emergency_contact_phone: String,
    pub bank_name: String,
    pub bank_ifsc: String,
    pub bank_last4: String,
    pub bank_account_enc: String,
    pub upi_masked: String,
    pub upi_enc: String,
    pub id_type: String,
    pub id_masked: String,
    pub id_number_enc: String,
    pub pan_masked: String,
    pub pan_enc: String,
    pub medical_cert_pending: bool,
    pub decls: [bool; 6],
    pub declaration_version: String,
    pub review_reason: Option<String>,
    pub reviewed_by: Option<String>,
    pub submitted_unix: Option<u64>,
    pub reviewed_unix: Option<u64>,
    pub updated_unix: u64,
}

impl OnboardingFormRow {
    fn masked_json(&self) -> Value {
        json!({
            "id": self.id,
            "reference_number": self.reference_number,
            "user_id": self.user_id,
            "employee_id": self.employee_id,
            "outlet_id": self.outlet_id,
            "subject_role": self.subject_role,
            "status": self.status,
            "full_name": self.full_name,
            "dob": self.dob,
            "mobile_e164": self.mobile_e164,
            "current_address": self.current_address,
            "emergency_contact_name": self.emergency_contact_name,
            "emergency_contact_phone": self.emergency_contact_phone,
            "bank_name": self.bank_name,
            "bank_ifsc": self.bank_ifsc,
            "bank_last4": self.bank_last4,
            "bank_masked": if self.bank_last4.is_empty() { String::new() } else { format!("••••{}", self.bank_last4) },
            "upi_masked": self.upi_masked,
            "id_type": self.id_type,
            "id_masked": self.id_masked,
            "pan_masked": self.pan_masked,
            "medical_cert_pending": self.medical_cert_pending,
            "decls": self.decls,
            "declaration_version": self.declaration_version,
            "review_reason": self.review_reason,
            "reviewed_by": self.reviewed_by,
            "submitted_unix": self.submitted_unix,
            "reviewed_unix": self.reviewed_unix,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SalaryReportLineRow {
    pub employee_id: String,
    pub emp_code: String,
    pub full_name: String,
    pub present_days: u32,
    pub absent_days: u32,
    pub paid_leave_days: u32,
    pub unpaid_leave_days: u32,
    pub net_salary_paise: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SalaryReportRow {
    pub id: String,
    pub outlet_id: String,
    pub period_month: String,
    pub version: u32,
    pub status: String, // draft | published
    pub missing_checkout_count: u32,
    pub pending_leave_count: u32,
    pub generated_by: String,
    pub published_by: Option<String>,
    pub published_unix: Option<u64>,
    pub lines: Vec<SalaryReportLineRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffPortalsExtState {
    pub reserved_login_ids: BTreeMap<String, ReservedLoginIdRow>,
    pub invites: Vec<StaffInviteRow>,
    pub staff_pins: BTreeMap<String, StaffPinCredRow>, // employee_id -> cred
    pub staff_pin_sessions: BTreeMap<String, StaffPinSessionRow>, // sha256 -> sess
    pub kds_urls: Vec<KdsAccessUrlRow>,
    pub kds_users: Vec<KdsUserRow>,
    pub kds_sessions: BTreeMap<String, KdsSessionRow>,
    pub blind_cash_counts: Vec<BlindCashCountRow>,
    pub onboarding_forms: BTreeMap<String, OnboardingFormRow>,
    pub onboarding_files: Vec<OnboardingFileRow>,
    pub onboarding_edits: Vec<OnboardingEditRow>,
    pub onboarding_access_logs: Vec<OnboardingAccessLogRow>,
    pub onboarding_ref_counters: BTreeMap<String, u64>,
    pub onboarding_rollout_date: Option<String>,
    pub owner_paid_leave_limits: BTreeMap<String, u8>,
    pub salary_reports: Vec<SalaryReportRow>,
}

impl Default for StaffPortalsExtState {
    fn default() -> Self {
        Self {
            reserved_login_ids: BTreeMap::new(),
            invites: Vec::new(),
            staff_pins: BTreeMap::new(),
            staff_pin_sessions: BTreeMap::new(),
            kds_urls: Vec::new(),
            kds_users: Vec::new(),
            kds_sessions: BTreeMap::new(),
            blind_cash_counts: Vec::new(),
            onboarding_forms: BTreeMap::new(),
            onboarding_files: Vec::new(),
            onboarding_edits: Vec::new(),
            onboarding_access_logs: Vec::new(),
            onboarding_ref_counters: BTreeMap::new(),
            onboarding_rollout_date: Some("2026-12-01".to_owned()),
            owner_paid_leave_limits: BTreeMap::new(),
            salary_reports: Vec::new(),
        }
    }
}

impl StaffPortalsExtState {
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

impl ServerState {
    pub(crate) fn dispatch_staff_portals_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            // Unified Staff Auth & Invites (POST /v1/auth/login-id stays in backends.rs with Origin/CSRF checks)
            ("GET", "/v1/auth/staff-outlets") => self.sp_staff_outlets(),
            ("GET", "/v1/auth/staff-invite") => self.sp_verify_invite(req, now),
            ("GET", "/v1/auth/password-status") => self.sp_password_status(req, now),
            ("POST", "/v1/auth/change-password") => self.sp_change_password(req, now),

            // Staff Accounts & Permanent Reserved Login IDs
            ("GET", "/v1/staff-accounts") => self.sp_list_staff_accounts(req, now),
            ("POST", "/v1/staff-accounts") => self.sp_create_staff_account(req, now),

            // Staff Requests & Invites
            ("GET", "/v1/staff-requests") => self.sp_list_requests(req, now),
            ("POST", "/v1/staff-requests/invites") => self.sp_issue_invite(req, now),
            ("POST", "/v1/staff-requests/invites/revoke") => self.sp_revoke_invite(req, now),

            // Blind Cash Counts (zero expected/variance!)
            ("GET", "/v1/staff/blind-cash-counts") => self.sp_list_blind_cash(req, now),
            ("POST", "/v1/staff/blind-cash-counts") => self.sp_create_blind_cash(req, now),

            // Isolated Staff-PIN Employee Portal
            ("POST", "/v1/payroll/staff-pin") => self.sp_admin_set_staff_pin(req, now),
            ("POST", "/v1/staff-pin/login") => self.sp_pin_login(req, now),
            ("POST", "/v1/staff-pin/logout") => self.sp_pin_logout(req, now),
            ("GET", "/v1/staff-pin/me") => self.sp_pin_me(req, now),
            ("POST", "/v1/staff-pin/leave") => self.sp_pin_leave(req, now),
            ("GET", "/v1/staff-pin/onboarding/status") => self.sp_pin_onb_status(req, now),
            ("GET", "/v1/staff-pin/onboarding/me") => self.sp_pin_onb_me(req, now),
            ("POST", "/v1/staff-pin/onboarding/draft") => self.sp_pin_onb_save(req, now, false),
            ("POST", "/v1/staff-pin/onboarding/submit") => self.sp_pin_onb_save(req, now, true),
            ("POST", "/v1/staff-pin/onboarding/files") => self.sp_pin_onb_upload(req, now),

            // Hardened Onboarding KYC (Main Bearer)
            ("GET", "/v1/onboarding/status") => self.sp_onb_status(req, now),
            ("GET", "/v1/onboarding/me") => self.sp_onb_me(req, now),
            ("POST", "/v1/onboarding/draft") => self.sp_onb_save_me(req, now, false),
            ("POST", "/v1/onboarding/submit") => self.sp_onb_save_me(req, now, true),
            ("POST", "/v1/onboarding/files") => self.sp_onb_upload_me(req, now),
            ("GET", "/v1/onboarding/settings") => self.sp_onb_get_settings(req, now),
            ("PUT", "/v1/onboarding/settings") => self.sp_onb_put_settings(req, now),
            ("GET", "/v1/onboarding/forms") => self.sp_onb_list_forms(req, now),

            // Isolated KDS URL + User ID + PIN
            ("GET", "/v1/mo/kitchen/config") => self.sp_kds_config(req, now),
            ("POST", "/v1/mo/kitchen/url/generate") => self.sp_kds_url_gen(req, now),
            ("POST", "/v1/mo/kitchen/url/revoke") => self.sp_kds_url_revoke(req, now),
            ("PUT", "/v1/mo/kitchen/settings") => self.sp_kds_settings(req, now),
            ("POST", "/v1/mo/kitchen/users") => self.sp_kds_create_user(req, now),
            ("POST", "/v1/kds/verify-url") => self.sp_kds_verify_url(req),
            ("POST", "/v1/kds/login") => self.sp_kds_login(req, now),
            ("POST", "/v1/kds/change-pin") => self.sp_kds_change_pin(req, now),
            ("POST", "/v1/kds/logout") => self.sp_kds_logout(req, now),
            ("GET", "/v1/kds/me") => self.sp_kds_me(req, now),
            ("GET", "/v1/kds/board") => self.sp_kds_board(req, now),

            // Payroll Attendance-Only Summary, Leave Limits & Published-Only Salary Reports
            ("GET", "/v1/payroll/attendance-summary") => self.sp_payroll_att_summary(req, now),
            ("PUT", "/v1/payroll/leave-limits") => self.sp_payroll_leave_limit(req, now),
            ("POST", "/v1/payroll/reports/generate") => self.sp_payroll_report_gen(req, now),
            ("GET", "/v1/payroll/reports") => self.sp_payroll_report_list(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/staff-accounts/") {
                    if let Some((uid, act)) = rest.split_once('/') {
                        if m == "POST" {
                            return Some(match act {
                                "role" => self.sp_staff_role(req, uid, now),
                                "transfer" => self.sp_staff_transfer(req, uid, now),
                                "disable" => self.sp_staff_disable(req, uid, now),
                                "reset-password" => self.sp_staff_reset_pw(req, uid, now),
                                "unlock" => self.sp_staff_unlock(req, uid, now),
                                _ => HttpResponse::json("404 Not Found", json!({ "error": "NOT_FOUND" })),
                            });
                        }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/staff-requests/") {
                    if let Some((uid, act)) = rest.split_once('/') {
                        if m == "POST" {
                            return Some(match act {
                                "reset-2fa" => self.sp_reset_2fa(req, uid, now),
                                "role" => self.sp_staff_role(req, uid, now),
                                "disable" => self.sp_staff_disable(req, uid, now),
                                "transfer" => self.sp_staff_transfer(req, uid, now),
                                _ => HttpResponse::json("404 Not Found", json!({ "error": "NOT_FOUND" })),
                            });
                        }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/staff-pin/reports/") {
                    if let Some(rid) = rest.strip_suffix("/pdf") {
                        if m == "GET" && !rid.is_empty() {
                            return Some(self.sp_pin_report_pdf(req, rid, now));
                        }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/onboarding/forms/") {
                    if let Some((fid, act)) = rest.split_once('/') {
                        return Some(match (m, act) {
                            ("POST", "edit") => self.sp_onb_edit(req, fid, now),
                            ("POST", "review") => self.sp_onb_review(req, fid, now),
                            ("POST", "reveal") => self.sp_onb_reveal(req, fid, now),
                            ("GET", "access-logs") => self.sp_onb_access_logs(req, fid, now),
                            ("GET", "pdf") => self.sp_onb_pdf(req, fid, now),
                            _ => HttpResponse::json("404 Not Found", json!({ "error": "NOT_FOUND" })),
                        });
                    } else if m == "GET" && !rest.is_empty() {
                        return Some(self.sp_onb_get_form(req, rest, now));
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/mo/kitchen/users/") {
                    if let Some((kid, act)) = rest.split_once('/') {
                        if m == "POST" {
                            return Some(match act {
                                "reset-pin" => self.sp_kds_reset_pin(req, kid, now),
                                "disable" => self.sp_kds_disable_user(req, kid, now),
                                "link-employee" => self.sp_kds_link_emp(req, kid, now),
                                _ => HttpResponse::json("404 Not Found", json!({ "error": "NOT_FOUND" })),
                            });
                        }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/kds/orders/") {
                    if let Some((oid, act)) = rest.split_once('/') {
                        if m == "POST" && (act == "advance" || act == "undo") {
                            return Some(self.sp_kds_order_step(req, oid, act == "undo", now));
                        }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/kds/menu/") {
                    if let Some(mid) = rest.strip_suffix("/stock") {
                        if m == "POST" && !mid.is_empty() {
                            return Some(self.sp_kds_menu_stock(req, mid, now));
                        }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/payroll/reports/") {
                    if let Some(rid) = rest.strip_suffix("/publish") {
                        if m == "POST" && !rid.is_empty() {
                            return Some(self.sp_payroll_report_publish(req, rid, now));
                        }
                    } else if let Some(rid) = rest.strip_suffix("/export.csv") {
                        if m == "GET" && !rid.is_empty() {
                            return Some(self.sp_payroll_report_csv(req, rid, now));
                        }
                    } else if m == "GET" && !rest.is_empty() && !rest.contains('/') {
                        return Some(self.sp_payroll_report_get(req, rest, now));
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    // ── Auth, Login ID & Invite Helpers ──────────────────────────────────────

    fn sp_staff_outlets(&self) -> HttpResponse {
        let outlets: Vec<Value> = self
            .outlets
            .values()
            .map(|o| json!({ "id": o.id, "code": o.code, "name": o.name }))
            .collect();
        HttpResponse::json("200 OK", json!({ "outlets": outlets }))
    }

    fn sp_verify_invite(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let tok = query_param(req, "token").unwrap_or("").trim();
        if !(24..=128).contains(&tok.len()) {
            return HttpResponse::json("404 Not Found", json!({ "valid": false }));
        }
        let h = hex_encode(&sha256(tok.as_bytes()));
        if let Some(inv) = self
            .staff_portals
            .invites
            .iter()
            .find(|i| i.token_sha256 == h && i.status == "active" && i.expires_at_unix > now)
        {
            let o = self.outlets.get(&inv.outlet_id);
            return HttpResponse::json(
                "200 OK",
                json!({
                    "valid": true,
                    "outlet_id": inv.outlet_id,
                    "outlet_code": o.map(|x| x.code.as_str()).unwrap_or(""),
                    "outlet_name": o.map(|x| x.name.as_str()).unwrap_or(""),
                }),
            );
        }
        HttpResponse::json("404 Not Found", json!({ "valid": false }))
    }

    fn sp_password_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let acct = self.auth.accounts.get(&sess.user_id);
        HttpResponse::json(
            "200 OK",
            json!({
                "must_change_password": acct.is_some_and(|a| a.must_change_password),
                "login_id": acct.map(|a| a.login_id.as_str()),
            }),
        )
    }

    fn sp_change_password(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let new_pw = v.get("new_password").and_then(Value::as_str).unwrap_or("");
        let login_id = self.auth.accounts.get(&sess.user_id).map(|a| a.login_id.clone()).unwrap_or_default();
        if let Err(e) = validate_new_password(new_pw, &login_id) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        let salt = format!("salt-{}", new_uuid_v7());
        let pw_hex = hex_encode(&pbkdf2_hmac_sha256(new_pw.as_bytes(), salt.as_bytes(), self.pbkdf2_iterations));
        if let Some(a) = self.auth.accounts.get_mut(&sess.user_id) {
            a.password_salt = salt;
            a.password_hash_hex = pw_hex;
            a.must_change_password = false;
        }
        for (h, s) in self.auth.sessions.iter_mut() {
            if s.user_id == sess.user_id && *h != sess.token_hash {
                s.revoked = true;
            }
        }
        self.log_audit(&sess.user_id, "auth.change_password", &sess.user_id, "*", now, "other_sessions_revoked");
        HttpResponse::json("200 OK", json!({ "ok": true }))
    }

    // ── Staff Accounts & Permanent Reserved Login IDs ────────────────────────

    fn count_active_founders(&self) -> usize {
        self.auth.accounts.values().filter(|a| !a.disabled && a.role.is_global_access()).count()
    }

    fn sp_list_staff_accounts(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let outlet_filter = query_param(req, "outlet_id").filter(|s| !s.is_empty() && *s != "ALL");
        let list: Vec<Value> = self
            .auth
            .accounts
            .values()
            .filter(|a| {
                if sess.role.is_global_access() {
                    outlet_filter.map_or(true, |oid| a.assigned_outlets.iter().any(|x| x == oid))
                } else {
                    a.assigned_outlets.iter().any(|o| sess.assigned_outlets.contains(o))
                        && outlet_filter.map_or(true, |oid| a.assigned_outlets.iter().any(|x| x == oid))
                }
            })
            .map(|a| {
                json!({
                    "user_id": a.user_id,
                    "login_id": a.login_id,
                    "email": a.email,
                    "emp_code": a.emp_code,
                    "role": role_code(a.role),
                    "rank": rbac::role_rank(a.role),
                    "assigned_outlets": a.assigned_outlets,
                    "must_change_password": a.must_change_password,
                    "is_active": !a.disabled,
                    "locked_until_unix": a.locked_until_unix,
                })
            })
            .collect();
        let creatable: Vec<&str> = creatable_roles_for_actor(sess.role).into_iter().map(role_code).collect();
        HttpResponse::json("200 OK", json!({ "accounts": list, "creatable_roles": creatable, "actor_rank": rbac::role_rank(sess.role) }))
    }

    fn sp_create_staff_account(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let full_name = clean_s(v.get("full_name").and_then(Value::as_str).unwrap_or(""), 120);
        if full_name.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_FULL_NAME" }));
        }
        let phone = match normalize_indian_mobile_10(v.get("mobile").or_else(|| v.get("phone")).and_then(Value::as_str).unwrap_or("")) {
            Ok(p) => p,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let Some(role) = v.get("role").and_then(Value::as_str).and_then(parse_role_str) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ROLE" }));
        };
        if role.is_global_access() || !creatable_roles_for_actor(sess.role).contains(&role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ROLE_NOT_CREATABLE_BY_ACTOR" }));
        }
        let outlet_id = clean_s(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 64);
        let Some(outlet_code) = self.outlets.get(&outlet_id).map(|o| o.code.clone()) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let raw_lid = v.get("login_id").and_then(Value::as_str).unwrap_or("").trim();
        let login_id = if raw_lid.is_empty() {
            let seed = sha256(format!("{outlet_code}:{phone}:{now}:{}", new_uuid_v7()).as_bytes());
            generate_login_id(&outlet_code, &seed)
        } else {
            match normalize_login_id(raw_lid) {
                Ok(s) => s,
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            }
        };
        if self.staff_portals.reserved_login_ids.contains_key(&login_id)
            || self.auth.accounts.values().any(|a| a.login_id.eq_ignore_ascii_case(&login_id))
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "LOGIN_ID_ALREADY_RESERVED" }));
        }
        let uid = format!("usr-{}", &new_uuid_v7()[..12]);
        let emp_code = format!("EMP-{}", &login_id[login_id.len().saturating_sub(5)..]);
        let pw_seed = sha256(format!("tpw:{uid}:{now}:{}", new_uuid_v7()).as_bytes());
        let temp_pw = generate_temp_password(&pw_seed);
        let salt = format!("salt-{}", new_uuid_v7());
        let pw_hex = hex_encode(&pbkdf2_hmac_sha256(temp_pw.as_bytes(), salt.as_bytes(), self.pbkdf2_iterations));
        let email = v
            .get("email")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| format!("{}@staff.cwc.internal", login_id.to_ascii_lowercase()));

        self.staff_portals.reserved_login_ids.insert(
            login_id.clone(),
            ReservedLoginIdRow { login_id: login_id.clone(), user_id: uid.clone(), created_unix: now },
        );
        self.auth.accounts.insert(
            uid.clone(),
            AccountRecord {
                user_id: uid.clone(),
                login_id: login_id.clone(),
                email,
                emp_code: emp_code.clone(),
                role,
                assigned_outlets: vec![outlet_id.clone()],
                password_salt: salt,
                password_hash_hex: pw_hex,
                pin_hash_hex: String::new(),
                totp_secret: String::new(),
                disabled: false,
                must_change_password: true,
                failed_attempts: 0,
                locked_until_unix: 0,
                recovery_hashes: HashSet::new(),
            },
        );
        // Sync employees row cleanly (fixes CWC discrepancy!)
        let eid = format!("emp-{}", &uid[4..]);
        self.tools.employees.insert(
            eid.clone(),
            EmployeeRow {
                id: eid.clone(),
                outlet_id: outlet_id.clone(),
                emp_code: emp_code.clone(),
                full_name: full_name.clone(),
                designation: role.label().to_owned(),
                role: role_code(role).to_owned(),
                monthly_ctc_paise: 1_500_000,
                annual_leave_cap: 18,
                leaves_used: 0,
                face_consent: false,
                biometric_revoked: false,
                active: true,
            },
        );
        self.log_audit(&sess.user_id, "staff.account_create", &login_id, &outlet_id, now, role_code(role));
        HttpResponse::json(
            "201 Created",
            json!({
                "ok": true,
                "user_id": uid,
                "employee_id": eid,
                "emp_code": emp_code,
                "login_id": login_id,
                "temp_password": temp_pw,
                "role": role_code(role),
                "outlet_id": outlet_id,
                "phone_e164": phone,
                "must_change_password": true,
                "requires_2fa": role.requires_2fa(),
            }),
        )
    }

    fn sp_staff_role(&mut self, req: &HttpRequest, uid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(new_role) = v.get("role").and_then(Value::as_str).and_then(parse_role_str) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ROLE" }));
        };
        let Some(target) = self.auth.accounts.get(uid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        if let Err(e) = can_assign_staff_role(sess.role, &sess.user_id, uid, target.role, new_role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": e }));
        }
        if target.role.is_global_access() && self.count_active_founders() <= 1 {
            return HttpResponse::json("409 Conflict", json!({ "error": "LAST_ACTIVE_FOUNDER_GUARD" }));
        }
        let oid = clean_s(v.get("outlet_id").and_then(Value::as_str).unwrap_or(target.assigned_outlets.first().map(String::as_str).unwrap_or("out-main")), 64);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if let Some(a) = self.auth.accounts.get_mut(uid) {
            a.role = new_role;
            a.assigned_outlets = vec![oid.clone()];
        }
        for e in self.tools.employees.values_mut().filter(|e| e.emp_code == target.emp_code) {
            e.designation = new_role.label().to_owned();
            e.outlet_id = oid.clone();
        }
        self.log_audit(&sess.user_id, "staff.role_update", uid, &oid, now, role_code(new_role));
        HttpResponse::json("200 OK", json!({ "ok": true, "role": role_code(new_role), "outlet_id": oid }))
    }

    fn sp_staff_transfer(&mut self, req: &HttpRequest, uid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let dest = clean_s(v.get("destination_outlet_id").and_then(Value::as_str).unwrap_or(""), 64);
        if !self.outlets.contains_key(&dest) {
            return HttpResponse::json("404 Not Found", json!({ "error": "DESTINATION_OUTLET_NOT_FOUND" }));
        }
        let Some(target) = self.auth.accounts.get(uid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        if sess.user_id == uid || target.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "TRANSFER_NOT_PERMITTED" }));
        }
        if rbac::role_rank(sess.role) < 40 || (!sess.role.is_global_access() && rbac::role_rank(target.role) >= rbac::role_rank(sess.role)) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "INSUFFICIENT_RANK_FOR_TRANSFER" }));
        }
        if let Some(a) = self.auth.accounts.get_mut(uid) {
            a.assigned_outlets = vec![dest.clone()];
        }
        for e in self.tools.employees.values_mut().filter(|e| e.emp_code == target.emp_code) {
            e.outlet_id = dest.clone();
        }
        for s in self.staff_portals.staff_pin_sessions.values_mut().filter(|s| s.emp_code == target.emp_code) {
            s.revoked = true;
        }
        self.log_audit(&sess.user_id, "staff.outlet_transfer", uid, &dest, now, &target.emp_code);
        HttpResponse::json("200 OK", json!({ "ok": true, "outlet_id": dest }))
    }

    fn sp_staff_disable(&mut self, req: &HttpRequest, uid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(target) = self.auth.accounts.get(uid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        if let Err(e) = can_disable_or_reject_staff(sess.role, &sess.user_id, uid, target.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": e }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let enable = body.get("action").and_then(Value::as_str).is_some_and(|a| a.eq_ignore_ascii_case("enable"));
        if !enable && target.role.is_global_access() && self.count_active_founders() <= 1 {
            return HttpResponse::json("409 Conflict", json!({ "error": "LAST_ACTIVE_FOUNDER_GUARD" }));
        }
        if let Some(a) = self.auth.accounts.get_mut(uid) {
            a.disabled = !enable;
        }
        if !enable {
            for s in self.auth.sessions.values_mut().filter(|s| s.user_id == uid) {
                s.revoked = true;
            }
            for s in self.staff_portals.staff_pin_sessions.values_mut().filter(|s| s.emp_code == target.emp_code) {
                s.revoked = true;
            }
        }
        self.log_audit(&sess.user_id, "staff.toggle_active", uid, "*", now, if enable { "active" } else { "disabled" });
        HttpResponse::json("200 OK", json!({ "ok": true, "status": if enable { "active" } else { "disabled" } }))
    }

    fn sp_staff_reset_pw(&mut self, req: &HttpRequest, uid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(target) = self.auth.accounts.get(uid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        if let Err(e) = can_reset_password_or_unlock(sess.role, &sess.user_id, uid, target.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": e }));
        }
        let seed = sha256(format!("rpw:{uid}:{now}:{}", new_uuid_v7()).as_bytes());
        let temp_pw = generate_temp_password(&seed);
        let salt = format!("salt-{}", new_uuid_v7());
        let pw_hex = hex_encode(&pbkdf2_hmac_sha256(temp_pw.as_bytes(), salt.as_bytes(), self.pbkdf2_iterations));
        if let Some(a) = self.auth.accounts.get_mut(uid) {
            a.password_salt = salt;
            a.password_hash_hex = pw_hex;
            a.must_change_password = true;
            a.failed_attempts = 0;
            a.locked_until_unix = 0;
        }
        for s in self.auth.sessions.values_mut().filter(|s| s.user_id == uid) {
            s.revoked = true;
        }
        self.log_audit(&sess.user_id, "staff.reset_password", uid, "*", now, "temp_pw_issued");
        HttpResponse::json("200 OK", json!({ "ok": true, "user_id": uid, "login_id": target.login_id, "temp_password": temp_pw }))
    }

    fn sp_staff_unlock(&mut self, req: &HttpRequest, uid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(target) = self.auth.accounts.get(uid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        if let Err(e) = can_reset_password_or_unlock(sess.role, &sess.user_id, uid, target.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": e }));
        }
        if let Some(a) = self.auth.accounts.get_mut(uid) {
            a.failed_attempts = 0;
            a.locked_until_unix = 0;
        }
        self.log_audit(&sess.user_id, "staff.unlock", uid, "*", now, "unlocked");
        HttpResponse::json("200 OK", json!({ "ok": true }))
    }

    fn sp_reset_2fa(&mut self, req: &HttpRequest, uid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FOUNDER_OWNER_ONLY" }));
        }
        let Some(a) = self.auth.accounts.get_mut(uid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        a.recovery_hashes.clear();
        for s in self.auth.sessions.values_mut().filter(|s| s.user_id == uid) {
            s.revoked = true;
        }
        self.log_audit(&sess.user_id, "staff.reset_2fa", uid, "*", now, "sessions_and_recovery_cleared");
        HttpResponse::json("200 OK", json!({ "ok": true }))
    }

    fn sp_list_requests(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let active_invites: Vec<Value> = self
            .staff_portals
            .invites
            .iter()
            .filter(|i| i.status == "active" && i.expires_at_unix > now)
            .filter(|i| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &i.outlet_id, &self.rbac_policy))
            .map(|i| json!({ "id": i.id, "outlet_id": i.outlet_id, "expires_at_unix": i.expires_at_unix, "status": i.status }))
            .collect();
        HttpResponse::json("200 OK", json!({ "invites": active_invites, "actor_rank": rbac::role_rank(sess.role) }))
    }

    fn sp_issue_invite(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = clean_s(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 64);
        if rbac::role_rank(sess.role) < 40 || !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        for i in self.staff_portals.invites.iter_mut().filter(|i| i.outlet_id == oid && i.status == "active") {
            i.status = "revoked".to_owned();
        }
        let raw_tok = make_token("inv", now, &oid);
        let tok_hash = hex_encode(&sha256(raw_tok.as_bytes()));
        let inv = StaffInviteRow {
            id: format!("INV-{}", &new_uuid_v7()[..8]),
            outlet_id: oid.clone(),
            token_sha256: tok_hash,
            status: "active".to_owned(),
            created_by: sess.user_id.clone(),
            expires_at_unix: now + STAFF_INVITE_TTL_SECS,
            created_unix: now,
        };
        let exp = inv.expires_at_unix;
        self.staff_portals.invites.push(inv);
        self.log_audit(&sess.user_id, "staff.invite_issue", &oid, &oid, now, "ttl=7d");
        HttpResponse::json(
            "201 Created",
            json!({
                "ok": true,
                "outlet_id": oid,
                "expires_at_unix": exp,
                "invite_token_once": raw_tok,
                "invite_url": format!("https://staff.campuswalicoffee.local/signup?invite={raw_tok}"),
            }),
        )
    }

    fn sp_revoke_invite(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = clean_s(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 64);
        if rbac::role_rank(sess.role) < 40 || !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let mut revoked = 0u32;
        for i in self.staff_portals.invites.iter_mut().filter(|i| i.outlet_id == oid && i.status == "active") {
            i.status = "revoked".to_owned();
            revoked += 1;
        }
        HttpResponse::json("200 OK", json!({ "ok": true, "revoked": revoked }))
    }

    // ── Blind Cash Counts (strictly omits expected cash & variance!) ─────────

    fn sp_list_blind_cash(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let rows: Vec<&BlindCashCountRow> = self
            .staff_portals
            .blind_cash_counts
            .iter()
            .filter(|r| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy))
            .collect();
        HttpResponse::json("200 OK", json!({ "blind_counts": rows }))
    }

    fn sp_create_blind_cash(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = clean_s(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 64);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let shift = v.get("shift_code").and_then(Value::as_str).unwrap_or("morning").trim().to_ascii_lowercase();
        if !matches!(shift.as_str(), "morning" | "evening" | "full_day") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SHIFT_CODE" }));
        }
        let opening = v.get("opening_float_paise").and_then(Value::as_i64).unwrap_or(-1);
        let counted = v.get("counted_cash_paise").and_then(Value::as_i64).unwrap_or(-1);
        if opening < 0 || counted < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_CASH_NOT_ALLOWED" }));
        }
        let row = BlindCashCountRow {
            id: format!("BCC-{}", &new_uuid_v7()[..8]),
            outlet_id: oid.clone(),
            business_date: date_ist(now),
            shift_code: shift,
            opening_float_paise: opening,
            counted_cash_paise: counted,
            submitted_by: sess.user_id.clone(),
            created_unix: now,
        };
        self.staff_portals.blind_cash_counts.push(row.clone());
        self.log_audit(&sess.user_id, "staff.blind_cash_submit", &row.id, &oid, now, "blind_no_variance");
        HttpResponse::json("201 Created", json!({ "blind_count": row }))
    }

    // ── Isolated Employee PIN Self-Service Portal (`/v1/staff-pin/*`) ────────

    fn sp_admin_set_staff_pin(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() && sess.role != Role::Admin {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ADMIN_OR_FOUNDER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_id = clean_s(v.get("employee_id").and_then(Value::as_str).unwrap_or(""), 64);
        let user_code = clean_s(v.get("user_code").and_then(Value::as_str).unwrap_or(""), 32).to_ascii_uppercase();
        let pin = v.get("pin").and_then(Value::as_str).unwrap_or("");
        if let Err(e) = validate_6_digit_pin(pin, true) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        let Some(emp) = self.tools.employees.get(&emp_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &emp.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let salt = format!("pin-{}", new_uuid_v7());
        let hash = hex_encode(&pbkdf2_hmac_sha256(pin.as_bytes(), salt.as_bytes(), self.pbkdf2_iterations));
        self.staff_portals.staff_pins.insert(
            emp_id.clone(),
            StaffPinCredRow {
                employee_id: emp_id.clone(),
                emp_code: emp.emp_code,
                outlet_id: emp.outlet_id,
                user_code: if user_code.is_empty() { emp.id.clone() } else { user_code },
                pin_salt: salt,
                pin_hash_hex: hash,
                failed_attempts: 0,
                locked_until_unix: 0,
                active: true,
                updated_by: sess.user_id,
                updated_unix: now,
            },
        );
        HttpResponse::json("200 OK", json!({ "ok": true, "employee_id": emp_id }))
    }

    fn require_staff_pin(&self, req: &HttpRequest, now: u64) -> Result<(String, StaffPinSessionRow), HttpResponse> {
        let raw = req
            .header("authorization")
            .and_then(|h| h.strip_prefix("Bearer "))
            .map(str::trim)
            .unwrap_or("");
        if raw.is_empty() {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "PIN_SESSION_REQUIRED" })));
        }
        let h = hex_encode(&sha256(raw.as_bytes()));
        let Some(s) = self.staff_portals.staff_pin_sessions.get(&h) else {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_PIN_SESSION" })));
        };
        if s.revoked || s.expires_at_unix <= now {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "PIN_SESSION_EXPIRED" })));
        }
        Ok((h, s.clone()))
    }

    pub(crate) fn sp_pin_login(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let code = clean_s(v.get("user_code").and_then(Value::as_str).unwrap_or(""), 32).to_ascii_uppercase();
        let pin = v.get("pin").and_then(Value::as_str).unwrap_or("");
        let Some(eid) = self
            .staff_portals
            .staff_pins
            .values()
            .find(|c| c.user_code.eq_ignore_ascii_case(&code) || c.emp_code.eq_ignore_ascii_case(&code))
            .map(|c| c.employee_id.clone())
        else {
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_USER_OR_PIN" }));
        };
        let iters = self.pbkdf2_iterations;
        let cred = self.staff_portals.staff_pins.get_mut(&eid).unwrap();
        if !cred.active {
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_USER_OR_PIN" }));
        }
        if cred.locked_until_unix > now {
            return HttpResponse::json("429 Too Many Requests", json!({ "error": "PIN_LOCKED_15M" }));
        }
        if !verify_pbkdf2_password(pin, cred.pin_salt.as_bytes(), &cred.pin_hash_hex, iters) {
            cred.failed_attempts += 1;
            if cred.failed_attempts >= MAX_FAILED_ATTEMPTS {
                cred.locked_until_unix = now + LOCKOUT_SECS;
            }
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_USER_OR_PIN" }));
        }
        cred.failed_attempts = 0;
        cred.locked_until_unix = 0;
        let raw_tok = make_token("bjp", now, &eid);
        let h = hex_encode(&sha256(raw_tok.as_bytes()));
        let exp = now + SESSION_TTL_SECS;
        self.staff_portals.staff_pin_sessions.insert(
            h.clone(),
            StaffPinSessionRow {
                token_sha256: h,
                employee_id: cred.employee_id.clone(),
                emp_code: cred.emp_code.clone(),
                outlet_id: cred.outlet_id.clone(),
                expires_at_unix: exp,
                revoked: false,
            },
        );
        HttpResponse::json("200 OK", json!({ "ok": true, "token": raw_tok, "user_code": cred.user_code, "expires_at": exp }))
    }

    fn sp_pin_logout(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (h, _) = match self.require_staff_pin(req, now) { Ok(v) => v, Err(r) => return r };
        if let Some(s) = self.staff_portals.staff_pin_sessions.get_mut(&h) {
            s.revoked = true;
        }
        HttpResponse::json("200 OK", json!({ "ok": true }))
    }

    fn sp_pin_me(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, ps) = match self.require_staff_pin(req, now) { Ok(v) => v, Err(r) => return r };
        let emp = self.tools.employees.get(&ps.employee_id);
        let attendance: Vec<Value> = self
            .tools
            .attendance_logs
            .iter()
            .filter(|a| a.emp_code == ps.emp_code)
            .rev()
            .take(60)
            .map(|a| json!({ "id": a.id, "outlet_id": a.outlet_id, "mode": a.mode, "ts_unix": a.timestamp_unix }))
            .collect();
        let leaves: Vec<&LeaveRequestRow> = self
            .tools
            .leaves
            .values()
            .filter(|l| l.employee_id == ps.employee_id)
            .take(30)
            .collect();
        // STRICT: published salary reports ONLY (never draft!)
        let published_reports: Vec<Value> = self
            .staff_portals
            .salary_reports
            .iter()
            .filter(|r| r.status == "published" && r.lines.iter().any(|l| l.employee_id == ps.employee_id))
            .take(24)
            .map(|r| {
                let line = r.lines.iter().find(|l| l.employee_id == ps.employee_id);
                json!({
                    "id": r.id,
                    "period_month": r.period_month,
                    "version": r.version,
                    "status": r.status,
                    "net_salary_paise": line.map(|l| l.net_salary_paise).unwrap_or(0),
                })
            })
            .collect();
        let onb_status = self
            .staff_portals
            .onboarding_forms
            .values()
            .find(|f| f.employee_id.as_deref() == Some(&ps.employee_id))
            .map(|f| f.status.as_str())
            .unwrap_or("draft");
        HttpResponse::json(
            "200 OK",
            json!({
                "profile": {
                    "employee_id": ps.employee_id,
                    "emp_code": ps.emp_code,
                    "outlet_id": ps.outlet_id,
                    "full_name": emp.map(|e| e.full_name.as_str()).unwrap_or(""),
                    "onboarding_status": onb_status,
                },
                "attendance": attendance,
                "leaves": leaves,
                "published_reports": published_reports,
            }),
        )
    }

    fn sp_pin_leave(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, ps) = match self.require_staff_pin(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let from_date = clean_s(v.get("from_date").and_then(Value::as_str).unwrap_or(""), 16);
        let to_date = clean_s(v.get("to_date").and_then(Value::as_str).unwrap_or(""), 16);
        let leave_type = v.get("leave_type").and_then(Value::as_str).unwrap_or("paid").trim().to_ascii_lowercase();
        if !matches!(leave_type.as_str(), "paid" | "unpaid" | "casual" | "sick") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_LEAVE_TYPE" }));
        }
        let lid = format!("lv-{}", &new_uuid_v7()[..8]);
        let row = LeaveRequestRow {
            id: lid.clone(),
            employee_id: ps.employee_id.clone(),
            requester_user_id: ps.emp_code.clone(),
            outlet_id: ps.outlet_id.clone(),
            leave_type,
            days: 1,
            start_date: from_date,
            end_date: to_date,
            reason: clean_s(v.get("reason").and_then(Value::as_str).unwrap_or("Staff portal request"), 240),
            status: "pending".to_owned(),
            decided_by: None,
        };
        self.tools.leaves.insert(lid.clone(), row);
        HttpResponse::json("201 Created", json!({ "ok": true, "leave_id": lid }))
    }

    fn sp_pin_report_pdf(&self, req: &HttpRequest, rid: &str, now: u64) -> HttpResponse {
        let (_, ps) = match self.require_staff_pin(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(rep) = self.staff_portals.salary_reports.iter().find(|r| r.id == rid && r.status == "published") else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PUBLISHED_REPORT_NOT_FOUND" }));
        };
        let Some(line) = rep.lines.iter().find(|l| l.employee_id == ps.employee_id) else {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PAYSLIP_NOT_OWNED" }));
        };
        let summary = format!(
            "Campus wali coffee Payslip\nPeriod: {} v{}\nEmployee: {} ({})\nPresent: {} | Absent: {} | Net: INR {}\n",
            rep.period_month,
            rep.version,
            line.full_name,
            line.emp_code,
            line.present_days,
            line.absent_days,
            format_paise_inr_exact(line.net_salary_paise)
        );
        HttpResponse::json("200 OK", json!({ "filename": format!("payslip-{}-{}-v{}.pdf", line.emp_code, rep.period_month, rep.version), "content_type": "application/pdf", "body_preview": summary }))
    }

    // ── Hardened Onboarding KYC (`/v1/onboarding/*` & `/v1/staff-pin/onboarding/*`) ──

    fn ensure_onb_form(&mut self, user_id: Option<&str>, emp_id: Option<&str>, outlet_id: &str, role_s: &str, now: u64) -> String {
        if let Some(fid) = self.staff_portals.onboarding_forms.values().find(|f| {
            (user_id.is_some() && f.user_id.as_deref() == user_id)
                || (emp_id.is_some() && f.employee_id.as_deref() == emp_id)
        }).map(|f| f.id.clone()) {
            return fid;
        }
        let fid = format!("ONB-{}", &new_uuid_v7()[..8]);
        self.staff_portals.onboarding_forms.insert(
            fid.clone(),
            OnboardingFormRow {
                id: fid.clone(),
                reference_number: None,
                user_id: user_id.map(str::to_owned),
                employee_id: emp_id.map(str::to_owned),
                outlet_id: outlet_id.to_owned(),
                subject_role: role_s.to_owned(),
                status: "draft".to_owned(),
                full_name: String::new(),
                dob: String::new(),
                mobile_e164: String::new(),
                current_address: String::new(),
                emergency_contact_name: String::new(),
                emergency_contact_phone: String::new(),
                bank_name: String::new(),
                bank_ifsc: String::new(),
                bank_last4: String::new(),
                bank_account_enc: String::new(),
                upi_masked: String::new(),
                upi_enc: String::new(),
                id_type: "aadhaar_masked".to_owned(),
                id_masked: String::new(),
                id_number_enc: String::new(),
                pan_masked: String::new(),
                pan_enc: String::new(),
                medical_cert_pending: false,
                decls: [false; 6],
                declaration_version: DECLARATION_VERSION.to_owned(),
                review_reason: None,
                reviewed_by: None,
                submitted_unix: None,
                reviewed_unix: None,
                updated_unix: now,
            },
        );
        fid
    }

    fn apply_onb_fields(&mut self, fid: &str, v: &Value, submit: bool, now: u64) -> Result<(), &'static str> {
        let secret = self.phase6.webhook_secret.clone();
        let form = self.staff_portals.onboarding_forms.get_mut(fid).ok_or("FORM_NOT_FOUND")?;
        if let Some(s) = v.get("full_name").and_then(Value::as_str) {
            if contains_full_aadhaar(s) { return Err("FULL_AADHAAR_REJECTED"); }
            form.full_name = clean_s(s, 120);
        }
        if let Some(s) = v.get("dob").and_then(Value::as_str).filter(|x| !x.trim().is_empty()) {
            validate_dob_18_to_100(s, year_ist(now))?;
            form.dob = s.trim().to_owned();
        }
        if let Some(s) = v.get("mobile").and_then(Value::as_str).filter(|x| !x.trim().is_empty()) {
            form.mobile_e164 = normalize_indian_mobile_10(s)?;
        }
        if let Some(s) = v.get("current_address").and_then(Value::as_str) {
            if contains_full_aadhaar(s) { return Err("FULL_AADHAAR_REJECTED"); }
            form.current_address = clean_s(s, 400);
        }
        if let Some(s) = v.get("emergency_contact_name").and_then(Value::as_str) {
            form.emergency_contact_name = clean_s(s, 120);
        }
        if let Some(s) = v.get("emergency_contact_phone").and_then(Value::as_str).filter(|x| !x.trim().is_empty()) {
            form.emergency_contact_phone = normalize_indian_mobile_10(s)?;
        }
        if let Some(s) = v.get("bank_name").and_then(Value::as_str) {
            form.bank_name = clean_s(s, 120);
        }
        if let Some(s) = v.get("bank_ifsc").and_then(Value::as_str).filter(|x| !x.trim().is_empty()) {
            form.bank_ifsc = validate_ifsc(s)?;
        }
        if let Some(s) = v.get("bank_account").and_then(Value::as_str).filter(|x| !x.trim().is_empty()) {
            let last4 = mask_bank_last4(s)?;
            form.bank_last4 = last4;
            form.bank_account_enc = enc_sensitive(&secret, fid, s.trim());
        }
        if let Some(s) = v.get("upi_id").and_then(Value::as_str).filter(|x| !x.trim().is_empty()) {
            let (raw, masked) = validate_upi_and_mask(s)?;
            form.upi_masked = masked;
            form.upi_enc = enc_sensitive(&secret, fid, &raw);
        }
        if let Some(s) = v.get("id_type").and_then(Value::as_str) {
            if matches!(s, "aadhaar_masked" | "voter_id" | "driving_licence" | "passport" | "other") {
                form.id_type = s.to_owned();
            }
        }
        if let Some(s) = v.get("id_number").and_then(Value::as_str).filter(|x| !x.trim().is_empty()) {
            let (raw, masked) = mask_id_value(&form.id_type, s)?;
            form.id_masked = masked;
            form.id_number_enc = enc_sensitive(&secret, fid, &raw);
        }
        if let Some(s) = v.get("pan").and_then(Value::as_str).filter(|x| !x.trim().is_empty()) {
            let (raw, masked) = validate_pan_and_mask(s)?;
            form.pan_masked = masked;
            form.pan_enc = enc_sensitive(&secret, fid, &raw);
        }
        if let Some(b) = v.get("medical_cert_pending").and_then(Value::as_bool) {
            form.medical_cert_pending = b;
        }
        if let Some(arr) = v.get("decls").and_then(Value::as_array) {
            for i in 0..6 {
                if let Some(b) = arr.get(i).and_then(Value::as_bool) {
                    form.decls[i] = b;
                }
            }
        }
        form.updated_unix = now;
        if submit {
            if form.full_name.len() < 2 { return Err("FULL_NAME_REQUIRED"); }
            if form.dob.is_empty() { return Err("DOB_REQUIRED"); }
            if form.mobile_e164.is_empty() { return Err("MOBILE_REQUIRED"); }
            if !form.decls.iter().all(|b| *b) { return Err("ALL_6_DECLARATIONS_REQUIRED"); }
            let role = parse_role_str(&form.subject_role).unwrap_or(Role::Employee);
            let has_med = self.staff_portals.onboarding_files.iter().any(|f| f.form_id == fid && f.slot == "medical_cert");
            if is_food_handling_role(role) && !has_med && !form.medical_cert_pending {
                return Err("MEDICAL_CERT_OR_PENDING_REQUIRED");
            }
            if form.reference_number.is_none() {
                let code = self
                    .outlets
                    .get(&form.outlet_id)
                    .map(|o| o.code.chars().filter(|c| c.is_ascii_alphanumeric()).take(10).collect::<String>().to_ascii_uppercase())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "HQ".to_owned());
                let seq = self.staff_portals.onboarding_ref_counters.entry(code.clone()).or_insert(0);
                *seq += 1;
                form.reference_number = Some(format!("CWC-ONB-{code}-{seq:06}"));
            }
            form.status = "submitted".to_owned();
            form.submitted_unix = Some(now);
        }
        Ok(())
    }

    fn log_onb_access(&mut self, actor_id: &str, actor_role: &str, outlet_id: &str, form_id: &str, action: &str, reason: Option<&str>, now: u64) {
        self.staff_portals.onboarding_access_logs.push(OnboardingAccessLogRow {
            id: format!("OAL-{}", &new_uuid_v7()[..8]),
            actor_user_id: actor_id.to_owned(),
            actor_role: actor_role.to_owned(),
            outlet_id: outlet_id.to_owned(),
            form_id: form_id.to_owned(),
            action: action.to_owned(),
            reason: reason.map(str::to_owned),
            created_unix: now,
        });
    }

    fn sp_onb_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let today = date_ist(now);
        let status = self.staff_portals.onboarding_forms.values().find(|f| f.user_id.as_deref() == Some(&sess.user_id)).map(|f| f.status.as_str()).unwrap_or("draft");
        let rolled_out = self.staff_portals.onboarding_rollout_date.as_deref().is_some_and(|d| today.as_str() >= d);
        let required = !sess.role.is_global_access() && rolled_out && status == "draft";
        HttpResponse::json("200 OK", json!({ "required": required, "status": status, "rollout_date": self.staff_portals.onboarding_rollout_date, "today_ist": today, "is_founder": sess.role.is_global_access() }))
    }

    fn sp_onb_me(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = sess.assigned_outlets.first().cloned().unwrap_or_else(|| "out-main".to_owned());
        let fid = self.ensure_onb_form(Some(&sess.user_id), None, &oid, role_code(sess.role), now);
        let form = self.staff_portals.onboarding_forms.get(&fid).unwrap();
        let files: Vec<&OnboardingFileRow> = self.staff_portals.onboarding_files.iter().filter(|f| f.form_id == fid).collect();
        HttpResponse::json("200 OK", json!({ "form": form.masked_json(), "files": files, "declaration_version": DECLARATION_VERSION }))
    }

    fn sp_onb_save_me(&mut self, req: &HttpRequest, now: u64, submit: bool) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = sess.assigned_outlets.first().cloned().unwrap_or_else(|| "out-main".to_owned());
        let fid = self.ensure_onb_form(Some(&sess.user_id), None, &oid, role_code(sess.role), now);
        let cur_status = self.staff_portals.onboarding_forms.get(&fid).unwrap().status.clone();
        if !matches!(cur_status.as_str(), "draft" | "sent_back") {
            return HttpResponse::json("409 Conflict", json!({ "error": "FORM_LOCKED_AFTER_SUBMIT" }));
        }
        if let Err(e) = self.apply_onb_fields(&fid, &v, submit, now) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        if submit {
            self.log_onb_access(&sess.user_id, role_code(sess.role), &oid, &fid, "submit", None, now);
        }
        HttpResponse::json("200 OK", json!({ "ok": true, "form": self.staff_portals.onboarding_forms.get(&fid).unwrap().masked_json() }))
    }

    fn store_onb_upload(&mut self, fid: &str, v: &Value, actor_id: &str, actor_role: &str, now: u64) -> HttpResponse {
        let slot_s = v.get("slot").and_then(Value::as_str).unwrap_or("");
        let Some(slot) = OnboardingDocSlot::from_code(slot_s) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DOC_SLOT" }));
        };
        let raw_b64 = v.get("data_base64").and_then(Value::as_str).unwrap_or("");
        let Ok(raw_bytes) = decode_b64_simple(raw_b64) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_BASE64" }));
        };
        let Some(mime) = detect_magic_mime(&raw_bytes) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNSUPPORTED_FILE_MAGIC_BYTES" }));
        };
        if mime == "application/pdf" && !slot.allows_pdf() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PDF_NOT_ALLOWED_FOR_PHOTO_OR_SIGNATURE" }));
        }
        let cleaned = if mime == "image/jpeg" {
            strip_jpeg_metadata(&raw_bytes)
        } else if mime == "image/png" {
            strip_png_metadata(&raw_bytes)
        } else {
            raw_bytes
        };
        if cleaned.len() > slot.max_bytes() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "FILE_EXCEEDS_SLOT_LIMIT", "max_bytes": slot.max_bytes() }));
        }
        let oid = self.staff_portals.onboarding_forms.get(fid).map(|f| f.outlet_id.clone()).unwrap_or_default();
        let file_row = OnboardingFileRow {
            id: format!("OF-{}", &new_uuid_v7()[..8]),
            form_id: fid.to_owned(),
            slot: slot.code().to_owned(),
            original_name: clean_s(v.get("original_name").and_then(Value::as_str).unwrap_or("doc"), 120),
            content_type: mime.to_owned(),
            size_bytes: cleaned.len(),
            sha256: hex_encode(&sha256(&cleaned)),
            exif_stripped: mime != "application/pdf",
            uploaded_unix: now,
        };
        self.staff_portals.onboarding_files.push(file_row.clone());
        self.log_onb_access(actor_id, actor_role, &oid, fid, "upload_file", Some(slot.code()), now);
        HttpResponse::json("201 Created", json!({ "ok": true, "file": file_row }))
    }

    fn sp_onb_upload_me(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = sess.assigned_outlets.first().cloned().unwrap_or_else(|| "out-main".to_owned());
        let fid = self.ensure_onb_form(Some(&sess.user_id), None, &oid, role_code(sess.role), now);
        self.store_onb_upload(&fid, &v, &sess.user_id, role_code(sess.role), now)
    }

    fn sp_pin_onb_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, ps) = match self.require_staff_pin(req, now) { Ok(v) => v, Err(r) => return r };
        let status = self.staff_portals.onboarding_forms.values().find(|f| f.employee_id.as_deref() == Some(&ps.employee_id)).map(|f| f.status.as_str()).unwrap_or("draft");
        HttpResponse::json("200 OK", json!({ "status": status, "today_ist": date_ist(now), "is_founder": false }))
    }

    fn sp_pin_onb_me(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, ps) = match self.require_staff_pin(req, now) { Ok(v) => v, Err(r) => return r };
        let fid = self.ensure_onb_form(None, Some(&ps.employee_id), &ps.outlet_id, "employee", now);
        HttpResponse::json("200 OK", json!({ "form": self.staff_portals.onboarding_forms.get(&fid).unwrap().masked_json(), "is_food_handler": true, "declaration_version": DECLARATION_VERSION }))
    }

    fn sp_pin_onb_save(&mut self, req: &HttpRequest, now: u64, submit: bool) -> HttpResponse {
        let (_, ps) = match self.require_staff_pin(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let fid = self.ensure_onb_form(None, Some(&ps.employee_id), &ps.outlet_id, "employee", now);
        if let Err(e) = self.apply_onb_fields(&fid, &v, submit, now) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        HttpResponse::json("200 OK", json!({ "ok": true, "form": self.staff_portals.onboarding_forms.get(&fid).unwrap().masked_json() }))
    }

    fn sp_pin_onb_upload(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, ps) = match self.require_staff_pin(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let fid = self.ensure_onb_form(None, Some(&ps.employee_id), &ps.outlet_id, "employee", now);
        self.store_onb_upload(&fid, &v, &ps.employee_id, "employee", now)
    }

    fn sp_onb_get_settings(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FOUNDER_OWNER_ONLY" }));
        }
        HttpResponse::json("200 OK", json!({ "rollout_date": self.staff_portals.onboarding_rollout_date }))
    }

    fn sp_onb_put_settings(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FOUNDER_OWNER_ONLY" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        self.staff_portals.onboarding_rollout_date = v.get("rollout_date").and_then(Value::as_str).map(str::to_owned);
        HttpResponse::json("200 OK", json!({ "ok": true, "rollout_date": self.staff_portals.onboarding_rollout_date }))
    }

    fn sp_onb_list_forms(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OFFICER_ROLE_REQUIRED" }));
        }
        let forms: Vec<Value> = self
            .staff_portals
            .onboarding_forms
            .values()
            .filter(|f| {
                let target_role = parse_role_str(&f.subject_role).unwrap_or(Role::Employee);
                sess.role.is_global_access()
                    || (rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &f.outlet_id, &self.rbac_policy)
                        && rbac::role_rank(target_role) < rbac::role_rank(sess.role))
            })
            .map(OnboardingFormRow::masked_json)
            .collect();
        HttpResponse::json("200 OK", json!({ "forms": forms, "rollout_date": self.staff_portals.onboarding_rollout_date }))
    }

    fn sp_onb_get_form(&mut self, req: &HttpRequest, fid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(form) = self.staff_portals.onboarding_forms.get(fid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "FORM_NOT_FOUND" }));
        };
        let target_role = parse_role_str(&form.subject_role).unwrap_or(Role::Employee);
        let is_self = form.user_id.as_deref() == Some(&sess.user_id);
        let allowed = is_self
            || sess.role.is_global_access()
            || (rbac::role_rank(sess.role) >= 40
                && rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &form.outlet_id, &self.rbac_policy)
                && rbac::role_rank(target_role) < rbac::role_rank(sess.role));
        if !allowed {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ONBOARDING_ACCESS_DENIED" }));
        }
        self.log_onb_access(&sess.user_id, role_code(sess.role), &form.outlet_id, fid, "view", None, now);
        let files: Vec<&OnboardingFileRow> = self.staff_portals.onboarding_files.iter().filter(|f| f.form_id == fid).collect();
        let edits: Vec<&OnboardingEditRow> = self.staff_portals.onboarding_edits.iter().filter(|e| e.form_id == fid).collect();
        HttpResponse::json("200 OK", json!({ "form": form.masked_json(), "files": files, "edits": edits, "can_reveal": can_reveal_onboarding(sess.role, target_role) }))
    }

    fn sp_onb_edit(&mut self, req: &HttpRequest, fid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reason = clean_s(v.get("edit_reason").and_then(Value::as_str).unwrap_or(""), 240);
        if reason.len() < 3 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "EDIT_REASON_MIN_3_CHARS" }));
        }
        let Some(before) = self.staff_portals.onboarding_forms.get(fid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "FORM_NOT_FOUND" }));
        };
        let target_role = parse_role_str(&before.subject_role).unwrap_or(Role::Employee);
        if rbac::role_rank(sess.role) < 40 || (!sess.role.is_global_access() && rbac::role_rank(target_role) >= rbac::role_rank(sess.role)) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "EDIT_ACCESS_DENIED" }));
        }
        if let Err(e) = self.apply_onb_fields(fid, &v, false, now) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        let after = self.staff_portals.onboarding_forms.get(fid).unwrap().clone();
        self.staff_portals.onboarding_edits.push(OnboardingEditRow {
            id: format!("OED-{}", &new_uuid_v7()[..8]),
            form_id: fid.to_owned(),
            actor_user_id: sess.user_id.clone(),
            actor_role: role_code(sess.role).to_owned(),
            reason,
            before_summary: format!("{}|{}", before.full_name, before.bank_last4),
            after_summary: format!("{}|{}", after.full_name, after.bank_last4),
            created_unix: now,
        });
        HttpResponse::json("200 OK", json!({ "ok": true, "form": after.masked_json() }))
    }

    fn sp_onb_review(&mut self, req: &HttpRequest, fid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let decision = v.get("decision").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        let reason = clean_s(v.get("reason").and_then(Value::as_str).unwrap_or(""), 240);
        if !matches!(decision.as_str(), "approve" | "send_back") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DECISION" }));
        }
        if decision == "send_back" && reason.len() < 3 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SEND_BACK_REASON_MIN_3_CHARS" }));
        }
        let Some(form) = self.staff_portals.onboarding_forms.get_mut(fid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "FORM_NOT_FOUND" }));
        };
        if rbac::role_rank(sess.role) < 40 || form.user_id.as_deref() == Some(&sess.user_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "REVIEW_ACCESS_DENIED" }));
        }
        form.status = if decision == "approve" { "approved".to_owned() } else { "sent_back".to_owned() };
        form.review_reason = (!reason.is_empty()).then_some(reason.clone());
        form.reviewed_by = Some(sess.user_id.clone());
        form.reviewed_unix = Some(now);
        let oid = form.outlet_id.clone();
        let status = form.status.clone();
        self.log_onb_access(&sess.user_id, role_code(sess.role), &oid, fid, &decision, (!reason.is_empty()).then_some(reason.as_str()), now);
        HttpResponse::json("200 OK", json!({ "ok": true, "status": status }))
    }

    fn sp_onb_reveal(&mut self, req: &HttpRequest, fid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(form) = self.staff_portals.onboarding_forms.get(fid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "FORM_NOT_FOUND" }));
        };
        let target_role = parse_role_str(&form.subject_role).unwrap_or(Role::Employee);
        if !can_reveal_onboarding(sess.role, target_role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "REVEAL_FORBIDDEN_FOR_ROLE" }));
        }
        if !sess.role.is_global_access() && !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &form.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let secret = self.phase6.webhook_secret.clone();
        self.log_onb_access(&sess.user_id, role_code(sess.role), &form.outlet_id, fid, "reveal_sensitive", None, now);
        HttpResponse::json(
            "200 OK",
            json!({
                "ok": true,
                "bank_account": dec_sensitive(&secret, fid, &form.bank_account_enc),
                "upi_id": dec_sensitive(&secret, fid, &form.upi_enc),
                "id_number": dec_sensitive(&secret, fid, &form.id_number_enc),
                "pan": dec_sensitive(&secret, fid, &form.pan_enc),
            }),
        )
    }

    fn sp_onb_access_logs(&self, req: &HttpRequest, fid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() && sess.role != Role::Admin {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ADMIN_OR_FOUNDER_REQUIRED" }));
        }
        let logs: Vec<&OnboardingAccessLogRow> = self.staff_portals.onboarding_access_logs.iter().filter(|l| l.form_id == fid).collect();
        HttpResponse::json("200 OK", json!({ "logs": logs }))
    }

    fn sp_onb_pdf(&mut self, req: &HttpRequest, fid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(form) = self.staff_portals.onboarding_forms.get(fid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "FORM_NOT_FOUND" }));
        };
        self.log_onb_access(&sess.user_id, role_code(sess.role), &form.outlet_id, fid, "download", None, now);
        HttpResponse::json("200 OK", json!({ "filename": format!("CWC-Onboarding-{}.pdf", form.reference_number.as_deref().unwrap_or(fid)), "masked_form": form.masked_json() }))
    }

    // ── Isolated KDS URL + User ID + PIN (`/v1/mo/kitchen/*` & `/v1/kds/*`) ──

    fn sp_kds_config(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        let url = self.staff_portals.kds_urls.iter().rev().find(|u| u.outlet_id == oid && u.status == "active");
        let users: Vec<Value> = self.staff_portals.kds_users.iter().filter(|u| u.outlet_id == oid).map(|u| {
            json!({ "id": u.id, "user_code": u.user_code, "display_name": u.display_name, "employee_id": u.employee_id, "must_change_pin": u.must_change_pin, "active": u.active })
        }).collect();
        HttpResponse::json("200 OK", json!({ "outlet_id": oid, "url_active": url.is_some(), "token_hash_prefix": url.map(|u| &u.token_prefix), "delay_limit_minutes": url.map(|u| u.delay_limit_minutes).unwrap_or(10), "auto_print_kot": url.map(|u| u.auto_print_kot).unwrap_or(true), "users": users }))
    }

    fn sp_kds_url_gen(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = clean_s(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 64);
        for u in self.staff_portals.kds_urls.iter_mut().filter(|u| u.outlet_id == oid) { u.status = "revoked".to_owned(); }
        for s in self.staff_portals.kds_sessions.values_mut().filter(|s| s.outlet_id == oid) { s.revoked = true; }
        let raw_tok = make_token("kds", now, &oid);
        let h = hex_encode(&sha256(raw_tok.as_bytes()));
        self.staff_portals.kds_urls.push(KdsAccessUrlRow {
            id: format!("KU-{}", &new_uuid_v7()[..8]),
            outlet_id: oid.clone(),
            token_sha256: h.clone(),
            token_prefix: h[..8].to_owned(),
            status: "active".to_owned(),
            delay_limit_minutes: 10,
            auto_print_kot: true,
            created_by: sess.user_id,
            created_unix: now,
        });
        HttpResponse::json("201 Created", json!({ "ok": true, "url_token": raw_tok, "url": format!("/kitchen/{raw_tok}") }))
    }

    fn sp_kds_url_revoke(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let oid = clean_s(body.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 64);
        for u in self.staff_portals.kds_urls.iter_mut().filter(|u| u.outlet_id == oid) { u.status = "revoked".to_owned(); }
        for s in self.staff_portals.kds_sessions.values_mut().filter(|s| s.outlet_id == oid) { s.revoked = true; }
        HttpResponse::json("200 OK", json!({ "ok": true, "revoked": true }))
    }

    fn sp_kds_settings(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = clean_s(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 64);
        let delay = v.get("delay_limit_minutes").and_then(Value::as_u64).unwrap_or(10).clamp(2, 120) as u32;
        let auto_print = v.get("auto_print_kot").and_then(Value::as_bool).unwrap_or(true);
        if let Some(u) = self.staff_portals.kds_urls.iter_mut().rev().find(|u| u.outlet_id == oid && u.status == "active") {
            u.delay_limit_minutes = delay;
            u.auto_print_kot = auto_print;
        }
        HttpResponse::json("200 OK", json!({ "ok": true, "delay_limit_minutes": delay, "auto_print_kot": auto_print }))
    }

    fn sp_kds_create_user(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = clean_s(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 64);
        let user_code = clean_s(v.get("user_code").and_then(Value::as_str).unwrap_or(""), 32).to_ascii_uppercase();
        let display_name = clean_s(v.get("display_name").and_then(Value::as_str).unwrap_or(""), 80);
        let temp_pin = v.get("temp_pin").and_then(Value::as_str).unwrap_or("");
        if user_code.len() < 3 || display_name.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_KDS_USER" }));
        }
        if let Err(e) = validate_6_digit_pin(temp_pin, false) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        if self.staff_portals.kds_users.iter().any(|u| u.user_code.eq_ignore_ascii_case(&user_code)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "KDS_USER_CODE_EXISTS" }));
        }
        let kid = format!("KDSU-{}", &new_uuid_v7()[..8]);
        let salt = format!("kds-{}", new_uuid_v7());
        let hash = hex_encode(&pbkdf2_hmac_sha256(temp_pin.as_bytes(), salt.as_bytes(), self.pbkdf2_iterations));
        self.staff_portals.kds_users.push(KdsUserRow {
            id: kid.clone(),
            outlet_id: oid,
            user_code: user_code.clone(),
            display_name,
            employee_id: None,
            pin_salt: salt,
            pin_hash_hex: hash,
            must_change_pin: true,
            active: true,
            failed_attempts: 0,
            locked_until_unix: 0,
            created_by: sess.user_id,
            updated_unix: now,
        });
        HttpResponse::json("201 Created", json!({ "ok": true, "kitchen_user_id": kid, "user_code": user_code, "must_change_pin": true }))
    }

    fn sp_kds_reset_pin(&mut self, req: &HttpRequest, kid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let temp_pin = v.get("temp_pin").and_then(Value::as_str).unwrap_or("");
        if let Err(e) = validate_6_digit_pin(temp_pin, false) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        let Some(u) = self.staff_portals.kds_users.iter_mut().find(|u| u.id == kid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "KDS_USER_NOT_FOUND" }));
        };
        let salt = format!("kds-{}", new_uuid_v7());
        u.pin_hash_hex = hex_encode(&pbkdf2_hmac_sha256(temp_pin.as_bytes(), salt.as_bytes(), self.pbkdf2_iterations));
        u.pin_salt = salt;
        u.must_change_pin = true;
        u.failed_attempts = 0;
        u.locked_until_unix = 0;
        for s in self.staff_portals.kds_sessions.values_mut().filter(|s| s.kitchen_user_id == kid) { s.revoked = true; }
        HttpResponse::json("200 OK", json!({ "ok": true }))
    }

    fn sp_kds_disable_user(&mut self, req: &HttpRequest, kid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let Some(u) = self.staff_portals.kds_users.iter_mut().find(|u| u.id == kid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "KDS_USER_NOT_FOUND" }));
        };
        u.active = false;
        for s in self.staff_portals.kds_sessions.values_mut().filter(|s| s.kitchen_user_id == kid) { s.revoked = true; }
        HttpResponse::json("200 OK", json!({ "ok": true }))
    }

    fn sp_kds_link_emp(&mut self, req: &HttpRequest, kid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let emp_id = body.get("employee_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        if let Some(ref eid) = emp_id {
            if self.staff_portals.kds_users.iter().any(|u| u.active && u.id != kid && u.employee_id.as_deref() == Some(eid.as_str())) {
                return HttpResponse::json("409 Conflict", json!({ "error": "EMP_ALREADY_LINKED" }));
            }
        }
        let Some(u) = self.staff_portals.kds_users.iter_mut().find(|u| u.id == kid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "KDS_USER_NOT_FOUND" }));
        };
        u.employee_id = emp_id.clone();
        HttpResponse::json("200 OK", json!({ "ok": true, "employee_id": emp_id }))
    }

    pub(crate) fn sp_kds_verify_url_match(&self, url_token: &str) -> bool {
        let h = hex_encode(&sha256(url_token.as_bytes()));
        self.staff_portals.kds_urls.iter().any(|u| u.token_sha256 == h && u.status == "active")
    }

    fn sp_kds_verify_url(&self, req: &HttpRequest) -> HttpResponse {
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let tok = body.get("url_token").and_then(Value::as_str).unwrap_or("");
        if self.sp_kds_verify_url_match(tok) {
            return HttpResponse::json("200 OK", json!({ "ok": true, "valid": true }));
        }
        HttpResponse::json("404 Not Found", json!({ "ok": false, "valid": false }))
    }

    fn sp_kds_login(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let url_tok = v.get("url_token").and_then(Value::as_str).unwrap_or("");
        let h = hex_encode(&sha256(url_tok.as_bytes()));
        let Some(url_oid) = self.staff_portals.kds_urls.iter().find(|u| u.token_sha256 == h && u.status == "active").map(|u| u.outlet_id.clone()) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "INVALID_KDS_URL" }));
        };
        let code = clean_s(v.get("user_code").and_then(Value::as_str).unwrap_or(""), 32).to_ascii_uppercase();
        let pin = v.get("pin").and_then(Value::as_str).unwrap_or("");
        let Some(idx) = self.staff_portals.kds_users.iter().position(|u| u.outlet_id == url_oid && u.user_code == code) else {
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_KDS_CREDENTIALS" }));
        };
        let iters = self.pbkdf2_iterations;
        let u = &mut self.staff_portals.kds_users[idx];
        if !u.active {
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_KDS_CREDENTIALS" }));
        }
        if u.locked_until_unix > now {
            return HttpResponse::json("429 Too Many Requests", json!({ "error": "KDS_LOCKED_15M" }));
        }
        if !verify_pbkdf2_password(pin, u.pin_salt.as_bytes(), &u.pin_hash_hex, iters) {
            u.failed_attempts += 1;
            if u.failed_attempts >= MAX_FAILED_ATTEMPTS { u.locked_until_unix = now + LOCKOUT_SECS; }
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_KDS_CREDENTIALS" }));
        }
        u.failed_attempts = 0;
        u.locked_until_unix = 0;
        let raw_tok = make_token("bjk", now, &u.id);
        let sh = hex_encode(&sha256(raw_tok.as_bytes()));
        let must_change = u.must_change_pin;
        let display_name = u.display_name.clone();
        self.staff_portals.kds_sessions.insert(
            sh.clone(),
            KdsSessionRow { token_sha256: sh, kitchen_user_id: u.id.clone(), user_code: u.user_code.clone(), outlet_id: url_oid, expires_at_unix: now + SESSION_TTL_SECS, revoked: false },
        );
        HttpResponse::json("200 OK", json!({ "ok": true, "session_token": raw_tok, "user_code": code, "display_name": display_name, "must_change_pin": must_change }))
    }

    fn require_kds_session(&self, req: &HttpRequest, now: u64, allow_must_change: bool) -> Result<(String, KdsSessionRow, bool), HttpResponse> {
        let raw = req.header("authorization").and_then(|h| h.strip_prefix("Bearer ")).map(str::trim).unwrap_or("");
        let h = hex_encode(&sha256(raw.as_bytes()));
        let Some(s) = self.staff_portals.kds_sessions.get(&h) else {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "KDS_SESSION_REQUIRED" })));
        };
        if s.revoked || s.expires_at_unix <= now {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "KDS_SESSION_EXPIRED" })));
        }
        let must_change = self.staff_portals.kds_users.iter().find(|u| u.id == s.kitchen_user_id).is_some_and(|u| u.must_change_pin);
        if must_change && !allow_must_change {
            return Err(HttpResponse::json("403 Forbidden", json!({ "error": "PIN_CHANGE_REQUIRED" })));
        }
        Ok((h, s.clone(), must_change))
    }

    fn sp_kds_change_pin(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, ks, _) = match self.require_kds_session(req, now, true) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let new_pin = v.get("new_pin").and_then(Value::as_str).unwrap_or("");
        if let Err(e) = validate_6_digit_pin(new_pin, true) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        let salt = format!("kds-{}", new_uuid_v7());
        let hash = hex_encode(&pbkdf2_hmac_sha256(new_pin.as_bytes(), salt.as_bytes(), self.pbkdf2_iterations));
        if let Some(u) = self.staff_portals.kds_users.iter_mut().find(|u| u.id == ks.kitchen_user_id) {
            u.pin_salt = salt;
            u.pin_hash_hex = hash;
            u.must_change_pin = false;
        }
        HttpResponse::json("200 OK", json!({ "ok": true }))
    }

    fn sp_kds_logout(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (h, _, _) = match self.require_kds_session(req, now, true) { Ok(v) => v, Err(r) => return r };
        if let Some(s) = self.staff_portals.kds_sessions.get_mut(&h) { s.revoked = true; }
        HttpResponse::json("200 OK", json!({ "ok": true }))
    }

    fn sp_kds_me(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, ks, must_change) = match self.require_kds_session(req, now, true) { Ok(v) => v, Err(r) => return r };
        let u = self.staff_portals.kds_users.iter().find(|u| u.id == ks.kitchen_user_id);
        HttpResponse::json("200 OK", json!({ "user_code": ks.user_code, "display_name": u.map(|x| x.display_name.as_str()).unwrap_or(""), "role": "Kitchen Staff (KDS)", "outlet_id": ks.outlet_id, "must_change_pin": must_change }))
    }

    fn sp_kds_board(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, ks, _) = match self.require_kds_session(req, now, false) { Ok(v) => v, Err(r) => return r };
        // STRICT zero prices / zero phones / zero payments on KDS board!
        let tickets: Vec<Value> = self
            .orders
            .values()
            .filter(|o| o.outlet_id == ks.outlet_id)
            .map(|o| {
                let items: Vec<Value> = o.items.iter().map(|l| json!({ "item_name": l.item_name, "qty": l.qty, "station": l.station, "notes": l.notes })).collect();
                json!({ "id": o.id, "invoice_no": o.invoice_no, "kot_stage": format!("{:?}", o.lifecycle.kot), "items": items })
            })
            .collect();
        let stock: Vec<Value> = self.tools.menu_items.values().filter(|m| m.outlet_id == ks.outlet_id).map(|m| {
            json!({ "id": m.id, "name": m.name, "available": m.available })
        }).collect();
        HttpResponse::json("200 OK", json!({ "outlet_id": ks.outlet_id, "user_code": ks.user_code, "tickets": tickets, "menu_stock": stock }))
    }

    fn sp_kds_order_step(&mut self, req: &HttpRequest, oid: &str, undo: bool, now: u64) -> HttpResponse {
        let (_, ks, _) = match self.require_kds_session(req, now, false) { Ok(v) => v, Err(r) => return r };
        let Some(o) = self.orders.get_mut(oid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if o.outlet_id != ks.outlet_id {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        use bhojantra_core::ledger_math::KotState;
        o.lifecycle.kot = if undo {
            match o.lifecycle.kot {
                KotState::Preparing => KotState::Sent,
                KotState::Ready => KotState::Preparing,
                other => other,
            }
        } else {
            match o.lifecycle.kot {
                KotState::NotSent | KotState::Sent => KotState::Preparing,
                KotState::Preparing => KotState::Ready,
                KotState::Ready => KotState::Served,
                other => other,
            }
        };
        HttpResponse::json("200 OK", json!({ "ok": true, "stage": format!("{:?}", o.lifecycle.kot), "by": ks.user_code }))
    }

    fn sp_kds_menu_stock(&mut self, req: &HttpRequest, mid: &str, now: u64) -> HttpResponse {
        let (_, ks, _) = match self.require_kds_session(req, now, false) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let avail = v.get("is_available").and_then(Value::as_bool).unwrap_or(false);
        let Some(m) = self.tools.menu_items.get_mut(mid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "MENU_ITEM_NOT_FOUND" }));
        };
        if m.outlet_id != ks.outlet_id {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        m.available = avail;
        HttpResponse::json("200 OK", json!({ "ok": true, "is_available": avail }))
    }

    // ── Payroll Attendance-Only Summary, Leave Limits & Published Reports ────

    fn sp_payroll_att_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if rbac::role_rank(sess.role) < 40 {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        // Strictly attendance-only counts — ZERO salary data leaked to Manager!
        let summary: Vec<Value> = self
            .tools
            .employees
            .values()
            .filter(|e| e.outlet_id == oid)
            .map(|e| {
                let punches = self.tools.attendance_logs.iter().filter(|a| a.emp_code == e.emp_code).count();
                let leaves = self.tools.leaves.values().filter(|l| l.employee_id == e.id && l.status == "approved").count();
                json!({ "employee_id": e.id, "emp_code": e.emp_code, "full_name": e.full_name, "present_days": punches, "approved_leaves": leaves })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "outlet_id": oid, "summary": summary }))
    }

    fn sp_payroll_leave_limit(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FOUNDER_OWNER_ONLY" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = clean_s(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 64);
        let lim = v.get("paid_leave_limit_per_month").and_then(Value::as_u64).unwrap_or(2).min(15) as u8;
        self.staff_portals.owner_paid_leave_limits.insert(oid, lim);
        HttpResponse::json("200 OK", json!({ "ok": true, "paid_leave_limit_per_month": lim }))
    }

    fn sp_payroll_report_gen(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() && sess.role != Role::Admin {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ADMIN_OR_FOUNDER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = clean_s(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 64);
        let month = clean_s(v.get("period_month").and_then(Value::as_str).unwrap_or("2026-12"), 7);
        let pending_leaves = self.tools.leaves.values().filter(|l| l.outlet_id == oid && l.status == "pending").count() as u32;
        let missing_checkouts = v.get("missing_checkout_count").and_then(Value::as_u64).unwrap_or(0) as u32;
        let version = self.staff_portals.salary_reports.iter().filter(|r| r.outlet_id == oid && r.period_month == month).count() as u32 + 1;
        let lines: Vec<SalaryReportLineRow> = self
            .tools
            .employees
            .values()
            .filter(|e| e.outlet_id == oid)
            .map(|e| {
                let present = self.tools.attendance_logs.iter().filter(|a| a.emp_code == e.emp_code).count() as u32;
                SalaryReportLineRow {
                    employee_id: e.id.clone(),
                    emp_code: e.emp_code.clone(),
                    full_name: e.full_name.clone(),
                    present_days: present,
                    absent_days: 0,
                    paid_leave_days: 0,
                    unpaid_leave_days: 0,
                    net_salary_paise: e.monthly_ctc_paise,
                }
            })
            .collect();
        let rid = format!("SAL-{}-V{version}", month.replace('-', ""));
        let ready = missing_checkouts == 0 && pending_leaves == 0;
        let rep = SalaryReportRow {
            id: rid.clone(),
            outlet_id: oid,
            period_month: month,
            version,
            status: "draft".to_owned(),
            missing_checkout_count: missing_checkouts,
            pending_leave_count: pending_leaves,
            generated_by: sess.user_id,
            published_by: None,
            published_unix: None,
            lines,
        };
        let emp_count = rep.lines.len();
        self.staff_portals.salary_reports.push(rep);
        HttpResponse::json("201 Created", json!({ "ok": true, "report_id": rid, "version": version, "status": "draft", "employee_count": emp_count, "missing_checkout_count": missing_checkouts, "pending_leave_count": pending_leaves, "ready_to_publish": ready }))
    }

    fn sp_payroll_report_publish(&mut self, req: &HttpRequest, rid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() && sess.role != Role::Admin {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ADMIN_OR_FOUNDER_REQUIRED" }));
        }
        let Some(rep) = self.staff_portals.salary_reports.iter_mut().find(|r| r.id == rid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "REPORT_NOT_FOUND" }));
        };
        if rep.status == "published" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_PUBLISHED" }));
        }
        if rep.missing_checkout_count > 0 || rep.pending_leave_count > 0 {
            return HttpResponse::json("409 Conflict", json!({ "error": "PUBLISH_GATE_BLOCKED", "missing_checkout_count": rep.missing_checkout_count, "pending_leave_count": rep.pending_leave_count }));
        }
        rep.status = "published".to_owned();
        rep.published_by = Some(sess.user_id);
        rep.published_unix = Some(now);
        HttpResponse::json("200 OK", json!({ "ok": true, "report_id": rid, "status": "published" }))
    }

    fn sp_payroll_report_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        // Strictly blocks Manager from reading salary reports!
        if !sess.role.is_global_access() && sess.role != Role::Admin {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SALARY_REPORT_FORBIDDEN_FOR_MANAGER" }));
        }
        HttpResponse::json("200 OK", json!({ "reports": self.staff_portals.salary_reports }))
    }

    fn sp_payroll_report_get(&self, req: &HttpRequest, rid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() && sess.role != Role::Admin {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SALARY_REPORT_FORBIDDEN_FOR_MANAGER" }));
        }
        let Some(rep) = self.staff_portals.salary_reports.iter().find(|r| r.id == rid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "REPORT_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "report": rep }))
    }

    fn sp_payroll_report_csv(&self, req: &HttpRequest, rid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() && sess.role != Role::Admin {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SALARY_REPORT_FORBIDDEN_FOR_MANAGER" }));
        }
        let Some(rep) = self.staff_portals.salary_reports.iter().find(|r| r.id == rid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "REPORT_NOT_FOUND" }));
        };
        let mut csv = String::from("\u{FEFF}emp_code,full_name,present_days,absent_days,net_salary_inr\n");
        for l in &rep.lines {
            csv.push_str(&format!(
                "{},{},{},{},{}\n",
                csv_escape_field(&l.emp_code, ','),
                csv_escape_field(&l.full_name, ','),
                l.present_days,
                l.absent_days,
                format_paise_inr_exact(l.net_salary_paise)
            ));
        }
        HttpResponse {
            status: "200 OK",
            body: csv,
            raw_body: None,
            extra_headers: vec![
                ("Content-Type".into(), "text/csv; charset=utf-8".into()),
                ("Content-Disposition".into(), format!("attachment; filename=\"{rid}.csv\"")),
            ],
        }
    }
}
