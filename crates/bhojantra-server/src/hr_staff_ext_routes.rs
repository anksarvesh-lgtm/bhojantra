//! Features #56, #57 & #58 Hardened HR Employees, Leaves & Warnings/Grievances Suite
//! (dispatched ahead of `dispatch_hr_ops_ext` and `dispatch_hr_ops`):
//! Rules aligned with standard HRMS workflows:
//! - #56 Employee records: HR/management RBAC, unique `emp_code` (`409`), positive CTC check,
//!   outlet RBAC, rich metadata (`phone`, `email`, `department`, `joining_date`, `bank_last4`),
//!   filtered `GET /v1/hr/employees`, soft-offboard `DELETE /v1/hr/employees/{id}`.
//! - #57 Leave requests & approval: active-employee check, `leave_type` validation,
//!   date-range check, overlapping leave guard (`409 OVERLAPPING_LEAVE`), balance guard
//!   (`422 INSUFFICIENT_LEAVE_BALANCE` for paid types), `NO_SELF_APPROVAL` (`403`),
//!   blocks re-deciding (`409 ALREADY_DECIDED`), and `POST /v1/hr/leaves/{id}/cancel`
//!   (refunds `leaves_used` when cancelling an approved leave).
//! - #58 Warnings & complaints (grievances): HR/management RBAC on warnings,
//!   severity allowlist (`verbal|written|final|suspension`), warning acknowledgment,
//!   grievance self-target guard (`422 CANNOT_FILE_AGAINST_SELF`), HRMS status FSM
//!   (`open|investigated|resolved|invalid|cancelled`), HR-only resolution fields,
//!   and filtered listings.
//! Persists extensions atomically to `bhojantra_hr_staff_ext.json`
//! (DDL mirror: migration 058).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, EmployeeRow, GrievanceRow, LeaveRequestRow, WarningRow};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const VALID_LEAVE_TYPES: [&str; 5] = ["casual", "sick", "earned", "comp_off", "unpaid"];
const VALID_SEVERITIES: [&str; 4] = ["verbal", "written", "final", "suspension"];
const VALID_GRIEVANCE_STATUSES: [&str; 5] = ["open", "investigated", "resolved", "invalid", "cancelled"];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmployeeExtMeta {
    pub employee_id: String,
    pub department: String,
    pub phone: String,
    pub email: String,
    pub joining_date: String,
    pub emergency_contact: String,
    pub bank_last4: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WarningAckMeta {
    pub warning_id: String,
    pub acknowledged: bool,
    pub acknowledged_by: String,
    pub acknowledged_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GrievanceExtMeta {
    pub grievance_id: String,
    pub category: String,
    pub description: String,
    pub against_employee_id: String,
    pub raised_by_user_id: String,
    pub resolved_by: Option<String>,
    pub resolution_date: Option<String>,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HrStaffExtState {
    pub emp_meta: BTreeMap<String, EmployeeExtMeta>,
    pub warning_acks: BTreeMap<String, WarningAckMeta>,
    pub grievance_meta: BTreeMap<String, GrievanceExtMeta>,
}

impl HrStaffExtState {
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

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn is_valid_iso_date(s: &str) -> bool {
    s.len() == 10 && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn date_ist(ts_unix: u64) -> String {
    let dt = DateTime::<Utc>::from_timestamp(ts_unix as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string()
}

fn can_manage_hr(role: bhojantra_core::models::Role) -> bool {
    role.can("manage_hr") || role.is_global_access() || role.can_approve_cash()
}

impl ServerState {
    pub(crate) fn dispatch_hr_staff_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/hr/employees") => return Some(self.hs_list_emp(req, now)),
            ("POST", "/v1/hr/employees") => return Some(self.hs_create_emp(req, now)),
            ("GET", "/v1/hr/leaves") => return Some(self.hs_list_leaves(req, now)),
            ("POST", "/v1/hr/leaves") => return Some(self.hs_create_leave(req, now)),
            ("GET", "/v1/hr/warnings") => return Some(self.hs_list_warnings(req, now)),
            ("POST", "/v1/hr/warnings") => return Some(self.hs_create_warning(req, now)),
            ("GET", "/v1/hr/grievances") => return Some(self.hs_list_grievances(req, now)),
            ("POST", "/v1/hr/grievances") => return Some(self.hs_create_grievance(req, now)),
            _ => {}
        }
        if let Some(id) = p.strip_prefix("/v1/hr/employees/") {
            if !id.is_empty() && !id.contains('/') {
                return match m {
                    "PATCH" | "PUT" => Some(self.hs_patch_emp(req, id, now)),
                    "DELETE" => Some(self.hs_delete_emp(req, id, now)),
                    _ => None,
                };
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/hr/leaves/") {
            if let Some((id, action)) = rest.split_once('/') {
                if m == "POST" && !id.is_empty() {
                    return match action {
                        "decide" => Some(self.hs_decide_leave(req, id, now)),
                        "cancel" => Some(self.hs_cancel_leave(req, id, now)),
                        _ => None,
                    };
                }
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/hr/warnings/") {
            if let Some(id) = rest.strip_suffix("/acknowledge") {
                if m == "POST" && !id.is_empty() && !id.contains('/') {
                    return Some(self.hs_ack_warning(req, id, now));
                }
            }
        }
        if let Some(id) = p.strip_prefix("/v1/hr/grievances/") {
            if matches!(m, "PATCH" | "PUT") && !id.is_empty() && !id.contains('/') {
                return Some(self.hs_patch_grievance(req, id, now));
            }
        }
        None
    }

    // ── #56 Employee Records ─────────────────────────────────────────────────

    fn hs_list_emp(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let active_f = query_param(req, "active");
        let dept_f = query_param(req, "department").map(|s| s.to_ascii_lowercase());
        let q = query_param(req, "q").map(|s| s.to_ascii_lowercase());
        let employees: Vec<Value> = self.tools.employees.values()
            .filter(|e| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &e.outlet_id, &self.rbac_policy))
            .filter(|e| oid.map_or(true, |x| e.outlet_id == x))
            .filter(|e| match active_f {
                Some("true") | Some("1") => e.active,
                Some("false") | Some("0") => !e.active,
                _ => true,
            })
            .filter(|e| dept_f.as_ref().map_or(true, |d| {
                self.hr_staff_ext.emp_meta.get(&e.id).is_some_and(|m| m.department.to_ascii_lowercase() == *d)
            }))
            .filter(|e| q.as_ref().map_or(true, |needle| {
                e.full_name.to_ascii_lowercase().contains(needle) || e.emp_code.to_ascii_lowercase().contains(needle)
            }))
            .map(|e| {
                let mut val = serde_json::to_value(e).unwrap_or(Value::Null);
                if let (Some(obj), Some(m)) = (val.as_object_mut(), self.hr_staff_ext.emp_meta.get(&e.id)) {
                    obj.insert("department".into(), json!(m.department));
                    obj.insert("phone".into(), json!(m.phone));
                    obj.insert("email".into(), json!(m.email));
                    obj.insert("joining_date".into(), json!(m.joining_date));
                }
                val
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": employees.len(), "employees": employees }))
    }

    fn hs_create_emp(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !can_manage_hr(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_code = clean(v.get("emp_code").and_then(Value::as_str).unwrap_or(""), 32).to_ascii_uppercase();
        let full_name = clean(v.get("full_name").and_then(Value::as_str).unwrap_or(""), 120);
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if emp_code.is_empty() || full_name.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "EMP_CODE_AND_NAME_REQUIRED" }));
        }
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if self.tools.employees.values().any(|e| e.emp_code.eq_ignore_ascii_case(&emp_code)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_EMP_CODE" }));
        }
        let monthly_ctc = v.get("monthly_ctc_paise").and_then(Value::as_i64).unwrap_or(2_500_000);
        if monthly_ctc < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MONTHLY_CTC" }));
        }
        let joining_date = clean(v.get("joining_date").and_then(Value::as_str).unwrap_or(""), 16);
        if !joining_date.is_empty() && !is_valid_iso_date(&joining_date) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_JOINING_DATE" }));
        }
        let bank_last4 = clean(v.get("bank_last4").and_then(Value::as_str).unwrap_or(""), 4);
        let row = EmployeeRow {
            id: new_uuid_v7(),
            emp_code,
            outlet_id: outlet_id.clone(),
            full_name,
            designation: clean(v.get("designation").and_then(Value::as_str).unwrap_or("Staff"), 80),
            role: clean(v.get("role").and_then(Value::as_str).unwrap_or("Employee"), 40),
            monthly_ctc_paise: monthly_ctc,
            annual_leave_cap: v.get("annual_leave_cap").and_then(Value::as_u64).unwrap_or(18).min(365) as u32,
            leaves_used: 0,
            face_consent: v.get("face_consent").and_then(Value::as_bool).unwrap_or(false),
            biometric_revoked: false,
            active: true,
        };
        let meta = EmployeeExtMeta {
            employee_id: row.id.clone(),
            department: clean(v.get("department").and_then(Value::as_str).unwrap_or("Operations"), 48),
            phone: clean(v.get("phone").and_then(Value::as_str).unwrap_or(""), 24),
            email: clean(v.get("email").and_then(Value::as_str).unwrap_or(""), 120),
            joining_date,
            emergency_contact: clean(v.get("emergency_contact").and_then(Value::as_str).unwrap_or(""), 80),
            bank_last4,
            updated_unix: now,
        };
        self.tools.employees.insert(row.id.clone(), row.clone());
        self.hr_staff_ext.emp_meta.insert(row.id.clone(), meta.clone());
        self.log_audit(&sess.user_id, "hr.employee_create", &row.id, &outlet_id, now, &row.emp_code);
        HttpResponse::json("201 Created", json!({ "employee": row, "meta": meta }))
    }

    fn hs_patch_emp(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !can_manage_hr(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(emp) = self.tools.employees.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &emp.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if let Some(c) = v.get("monthly_ctc_paise").and_then(Value::as_i64) {
            if c < 0 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MONTHLY_CTC" })); }
            emp.monthly_ctc_paise = c;
        }
        if let Some(b) = v.get("biometric_revoked").and_then(Value::as_bool) { emp.biometric_revoked = b; }
        if let Some(b) = v.get("active").and_then(Value::as_bool) { emp.active = b; }
        if let Some(d) = v.get("designation").and_then(Value::as_str) { emp.designation = clean(d, 80); }
        if let Some(cap) = v.get("annual_leave_cap").and_then(Value::as_u64) { emp.annual_leave_cap = cap.min(365) as u32; }
        if let Some(name) = v.get("full_name").and_then(Value::as_str) {
            let trimmed = clean(name, 120);
            if !trimmed.is_empty() { emp.full_name = trimmed; }
        }
        let snap = emp.clone();
        let meta = self.hr_staff_ext.emp_meta.entry(id.to_owned()).or_insert_with(|| EmployeeExtMeta {
            employee_id: id.to_owned(), ..EmployeeExtMeta::default()
        });
        if let Some(d) = v.get("department").and_then(Value::as_str) { meta.department = clean(d, 48); }
        if let Some(p) = v.get("phone").and_then(Value::as_str) { meta.phone = clean(p, 24); }
        if let Some(e) = v.get("email").and_then(Value::as_str) { meta.email = clean(e, 120); }
        if let Some(j) = v.get("joining_date").and_then(Value::as_str) {
            let clean_j = clean(j, 16);
            if !clean_j.is_empty() && !is_valid_iso_date(&clean_j) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_JOINING_DATE" }));
            }
            meta.joining_date = clean_j;
        }
        meta.updated_unix = now;
        let meta_snap = meta.clone();
        self.log_audit(&sess.user_id, "hr.employee_update", id, &snap.outlet_id, now, &format!("active={}", snap.active));
        HttpResponse::json("200 OK", json!({ "employee": snap, "meta": meta_snap }))
    }

    fn hs_delete_emp(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !can_manage_hr(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_ROLE_REQUIRED" }));
        }
        let Some(emp) = self.tools.employees.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &emp.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        // Soft-deactivate and revoke biometric access (preserves payroll & audit history)
        emp.active = false;
        emp.biometric_revoked = true;
        let oid = emp.outlet_id.clone();
        self.log_audit(&sess.user_id, "hr.employee_offboard", id, &oid, now, "soft_deactivated");
        HttpResponse::json("200 OK", json!({ "offboarded": id, "active": false, "biometric_revoked": true }))
    }

    // ── #57 Leave Requests & Approval ────────────────────────────────────────

    fn hs_list_leaves(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let emp_f = query_param(req, "employee_id");
        let oid = query_param(req, "outlet_id");
        let st_f = query_param(req, "status");
        let leaves: Vec<&LeaveRequestRow> = self.tools.leaves.values()
            .filter(|l| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &l.outlet_id, &self.rbac_policy))
            .filter(|l| emp_f.map_or(true, |e| l.employee_id == e))
            .filter(|l| oid.map_or(true, |x| l.outlet_id == x))
            .filter(|l| st_f.map_or(true, |s| l.status.eq_ignore_ascii_case(s)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": leaves.len(), "leaves": leaves }))
    }

    fn hs_create_leave(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_id = clean(v.get("employee_id").and_then(Value::as_str).unwrap_or(""), 64);
        let Some(emp) = self.tools.employees.get(&emp_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        if !emp.active {
            return HttpResponse::json("409 Conflict", json!({ "error": "EMPLOYEE_INACTIVE" }));
        }
        let leave_type = clean(v.get("leave_type").and_then(Value::as_str).unwrap_or("casual"), 24).to_ascii_lowercase();
        if !VALID_LEAVE_TYPES.contains(&leave_type.as_str()) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_LEAVE_TYPE" }));
        }
        let start_date = clean(v.get("start_date").and_then(Value::as_str).unwrap_or("2027-01-05"), 16);
        let end_date = clean(v.get("end_date").and_then(Value::as_str).unwrap_or(&start_date), 16);
        if !is_valid_iso_date(&start_date) || !is_valid_iso_date(&end_date) || end_date < start_date {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_LEAVE_DATE_RANGE" }));
        }
        let days = v.get("days").and_then(Value::as_u64).unwrap_or(1) as u32;
        if days == 0 || days > 90 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_LEAVE_DAYS" }));
        }
        // Overlap check against pending/approved leaves for the same employee
        let overlaps = self.tools.leaves.values().any(|l| {
            l.employee_id == emp_id
                && matches!(l.status.as_str(), "pending" | "approved")
                && start_date <= l.end_date
                && end_date >= l.start_date
        });
        if overlaps {
            return HttpResponse::json("409 Conflict", json!({ "error": "OVERLAPPING_LEAVE" }));
        }
        // Paid leave balance check (unpaid & comp_off validated separately)
        if matches!(leave_type.as_str(), "casual" | "sick" | "earned") {
            let pending_days: u32 = self.tools.leaves.values()
                .filter(|l| l.employee_id == emp_id && l.status == "pending" && matches!(l.leave_type.as_str(), "casual" | "sick" | "earned"))
                .map(|l| l.days)
                .sum();
            if emp.leaves_used.saturating_add(pending_days).saturating_add(days) > emp.annual_leave_cap {
                return HttpResponse::json("422 Unprocessable Entity", json!({
                    "error": "INSUFFICIENT_LEAVE_BALANCE",
                    "remaining_days": emp.annual_leave_cap.saturating_sub(emp.leaves_used + pending_days),
                }));
            }
        }
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or(&emp.outlet_id), 48);
        let row = LeaveRequestRow {
            id: new_uuid_v7(),
            employee_id: emp_id,
            requester_user_id: sess.user_id.clone(),
            outlet_id: outlet_id.clone(),
            leave_type,
            days,
            start_date,
            end_date,
            reason: clean(v.get("reason").and_then(Value::as_str).unwrap_or(""), 240),
            status: "pending".to_owned(),
            decided_by: None,
        };
        self.tools.leaves.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "hr.leave_create", &row.id, &outlet_id, now, &format!("emp={};days={days}", row.employee_id));
        HttpResponse::json("201 Created", json!({ "leave": row }))
    }

    fn hs_decide_leave(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let approve = v.get("approve").and_then(Value::as_bool).unwrap_or(false);
        let Some(snap) = self.tools.leaves.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "LEAVE_NOT_FOUND" }));
        };
        if !rbac::can_approve_request(sess.role, &sess.user_id, &snap.requester_user_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "NO_SELF_APPROVAL" }));
        }
        if snap.status != "pending" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_DECIDED", "status": snap.status }));
        }
        if let Some(l) = self.tools.leaves.get_mut(id) {
            l.status = if approve { "approved" } else { "rejected" }.to_owned();
            l.decided_by = Some(sess.user_id.clone());
        }
        if approve && snap.leave_type != "unpaid" {
            if let Some(emp) = self.tools.employees.get_mut(&snap.employee_id) {
                emp.leaves_used = emp.leaves_used.saturating_add(snap.days);
            }
        }
        self.log_audit(&sess.user_id, "hr.leave_decide", id, &snap.outlet_id, now, if approve { "approved" } else { "rejected" });
        HttpResponse::json("200 OK", json!({ "leave": self.tools.leaves.get(id) }))
    }

    fn hs_cancel_leave(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(snap) = self.tools.leaves.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "LEAVE_NOT_FOUND" }));
        };
        if sess.user_id != snap.requester_user_id && !can_manage_hr(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "CANCEL_FORBIDDEN" }));
        }
        if !matches!(snap.status.as_str(), "pending" | "approved") {
            return HttpResponse::json("409 Conflict", json!({ "error": "LEAVE_NOT_CANCELLABLE", "status": snap.status }));
        }
        let was_approved = snap.status == "approved";
        if let Some(l) = self.tools.leaves.get_mut(id) {
            l.status = "cancelled".to_owned();
        }
        if was_approved && snap.leave_type != "unpaid" {
            if let Some(emp) = self.tools.employees.get_mut(&snap.employee_id) {
                emp.leaves_used = emp.leaves_used.saturating_sub(snap.days);
            }
        }
        self.log_audit(&sess.user_id, "hr.leave_cancel", id, &snap.outlet_id, now, &format!("refunded={was_approved}"));
        HttpResponse::json("200 OK", json!({ "leave": self.tools.leaves.get(id), "balance_refunded": was_approved }))
    }

    // ── #58 Warnings & Complaints (Grievances) ───────────────────────────────

    fn hs_list_warnings(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let emp_f = query_param(req, "employee_id");
        let sev_f = query_param(req, "severity");
        let warnings: Vec<Value> = self.tools.warnings.iter()
            .filter(|w| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &w.outlet_id, &self.rbac_policy))
            .filter(|w| emp_f.map_or(true, |e| w.employee_id == e))
            .filter(|w| sev_f.map_or(true, |s| w.severity.eq_ignore_ascii_case(s)))
            .map(|w| {
                let mut val = serde_json::to_value(w).unwrap_or(Value::Null);
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("acknowledged".into(), json!(self.hr_staff_ext.warning_acks.get(&w.id).is_some_and(|a| a.acknowledged)));
                }
                val
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": warnings.len(), "warnings": warnings }))
    }

    fn hs_create_warning(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !can_manage_hr(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_id = clean(v.get("employee_id").and_then(Value::as_str).unwrap_or(""), 64);
        let Some(emp) = self.tools.employees.get(&emp_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        let severity = clean(v.get("severity").and_then(Value::as_str).unwrap_or("verbal"), 20).to_ascii_lowercase();
        if !VALID_SEVERITIES.contains(&severity.as_str()) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_WARNING_SEVERITY" }));
        }
        let message = clean(v.get("message").and_then(Value::as_str).unwrap_or(""), 400);
        if message.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "WARNING_MESSAGE_REQUIRED" }));
        }
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or(&emp.outlet_id), 48);
        let row = WarningRow {
            id: new_uuid_v7(),
            employee_id: emp_id,
            outlet_id: outlet_id.clone(),
            severity: severity.clone(),
            message,
            issued_by: sess.user_id.clone(),
            issued_unix: now,
        };
        self.tools.warnings.push(row.clone());
        self.log_audit(&sess.user_id, "hr.warning_issue", &row.id, &outlet_id, now, &severity);
        HttpResponse::json("201 Created", json!({ "warning": row }))
    }

    fn hs_ack_warning(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(w) = self.tools.warnings.iter().find(|x| x.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "WARNING_NOT_FOUND" }));
        };
        let oid = w.outlet_id.clone();
        let meta = WarningAckMeta {
            warning_id: id.to_owned(),
            acknowledged: true,
            acknowledged_by: sess.user_id.clone(),
            acknowledged_unix: now,
        };
        self.hr_staff_ext.warning_acks.insert(id.to_owned(), meta.clone());
        self.log_audit(&sess.user_id, "hr.warning_ack", id, &oid, now, "acknowledged");
        HttpResponse::json("200 OK", json!({ "acknowledgment": meta }))
    }

    fn hs_list_grievances(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let emp_f = query_param(req, "employee_id");
        let st_f = query_param(req, "status");
        let grievances: Vec<Value> = self.tools.grievances.values()
            .filter(|g| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &g.outlet_id, &self.rbac_policy))
            .filter(|g| emp_f.map_or(true, |e| g.employee_id == e))
            .filter(|g| st_f.map_or(true, |s| g.status.eq_ignore_ascii_case(s)))
            .map(|g| {
                let mut val = serde_json::to_value(g).unwrap_or(Value::Null);
                if let (Some(obj), Some(m)) = (val.as_object_mut(), self.hr_staff_ext.grievance_meta.get(&g.id)) {
                    obj.insert("category".into(), json!(m.category));
                    obj.insert("description".into(), json!(m.description));
                    obj.insert("against_employee_id".into(), json!(m.against_employee_id));
                    obj.insert("resolved_by".into(), json!(m.resolved_by));
                    obj.insert("resolution_date".into(), json!(m.resolution_date));
                }
                val
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": grievances.len(), "grievances": grievances }))
    }

    fn hs_create_grievance(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_id = clean(v.get("employee_id").and_then(Value::as_str).unwrap_or(""), 64);
        if !emp_id.is_empty() && !self.tools.employees.contains_key(&emp_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        }
        let against = clean(v.get("against_employee_id").and_then(Value::as_str).unwrap_or(""), 64);
        if !emp_id.is_empty() && against == emp_id {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CANNOT_FILE_AGAINST_SELF" }));
        }
        let subject = clean(v.get("subject").and_then(Value::as_str).unwrap_or(""), 160);
        if subject.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "GRIEVANCE_SUBJECT_REQUIRED" }));
        }
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let row = GrievanceRow {
            id: new_uuid_v7(),
            employee_id: emp_id,
            outlet_id: outlet_id.clone(),
            subject,
            status: "open".to_owned(),
            resolution_note: String::new(),
        };
        let meta = GrievanceExtMeta {
            grievance_id: row.id.clone(),
            category: clean(v.get("category").and_then(Value::as_str).unwrap_or("workplace"), 40),
            description: clean(v.get("description").and_then(Value::as_str).unwrap_or(""), 600),
            against_employee_id: against,
            raised_by_user_id: sess.user_id.clone(),
            resolved_by: None,
            resolution_date: None,
            updated_unix: now,
        };
        self.tools.grievances.insert(row.id.clone(), row.clone());
        self.hr_staff_ext.grievance_meta.insert(row.id.clone(), meta.clone());
        self.log_audit(&sess.user_id, "hr.grievance_create", &row.id, &outlet_id, now, &meta.category);
        HttpResponse::json("201 Created", json!({ "grievance": row, "meta": meta }))
    }

    fn hs_patch_grievance(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !can_manage_hr(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(g) = self.tools.grievances.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "GRIEVANCE_NOT_FOUND" }));
        };
        if let Some(s) = v.get("status").and_then(Value::as_str) {
            let st = clean(s, 20).to_ascii_lowercase();
            if !VALID_GRIEVANCE_STATUSES.contains(&st.as_str()) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GRIEVANCE_STATUS" }));
            }
            g.status = st;
        }
        if let Some(n) = v.get("resolution_note").and_then(Value::as_str) {
            g.resolution_note = clean(n, 400);
        }
        let snap = g.clone();
        let meta = self.hr_staff_ext.grievance_meta.entry(id.to_owned()).or_insert_with(|| GrievanceExtMeta {
            grievance_id: id.to_owned(), ..GrievanceExtMeta::default()
        });
        if matches!(snap.status.as_str(), "resolved" | "invalid") {
            meta.resolved_by = Some(sess.user_id.clone());
            meta.resolution_date = Some(date_ist(now));
        }
        meta.updated_unix = now;
        let meta_snap = meta.clone();
        self.log_audit(&sess.user_id, "hr.grievance_update", id, &snap.outlet_id, now, &snap.status);
        HttpResponse::json("200 OK", json!({ "grievance": snap, "meta": meta_snap }))
    }
}
