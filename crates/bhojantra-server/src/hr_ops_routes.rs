//! Section I — Staff & Operations Suite completing Features #56–#65:
//! - #56 `GET /v1/hr/employees/{id}` (rich profile: leaves, warnings, grievances, comp-off)
//! - #57 `GET /v1/hr/leaves/balance/{employee_id}` (`annual_cap`, `used`, `pending`, `remaining`)
//! - #58 `GET /v1/hr/warnings/employee/{employee_id}`
//! - #59 `POST /v1/hr/payroll/preview` (with advances & TDS exemptions)
//! - #60 `GET /v1/hrms/boarding` & `POST /v1/hrms/boarding/{emp_id}/toggle`
//! - #61 `GET/POST /v1/hr/comp-off` (issue/redeem extra days off) & `POST /v1/hr/tenure`
//! - #62 `GET /v1/ops/approvals/inbox` (ONE unified inbox across 5 approval queues!)
//! - #63 `DELETE /v1/ops/tasks/{id}`
//! - #64 `POST /v1/outlets` (create outlet with Pay-at-Outlet defaults & geofence)
//! - #65 `PATCH /v1/settings` (partial business settings update)

use crate::backends::{HttpRequest, HttpResponse, OutletRecord, ServerState};
use crate::tools::query_param;
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::hrms_phase4::{compute_gratuity_paise, compute_payroll_slip, PayrollSlipInput, DEFAULT_GRATUITY_CAP_PAISE};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::models::OutletCapabilities;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompOffRow {
    pub id: String,
    pub employee_id: String,
    pub outlet_id: String,
    pub days_delta: i32, // positive = earned, negative = redeemed
    pub reason: String,
    pub expiry_date: String,
    pub actor_id: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HrOpsExtState {
    pub comp_offs: Vec<CompOffRow>,
}

impl HrOpsExtState {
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

impl ServerState {
    pub(crate) fn dispatch_hr_ops_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("POST", "/v1/hr/payroll/preview") => self.hx_payroll_preview(req, now),
            ("GET", "/v1/hrms/boarding") => self.hx_list_boarding(req, now),
            ("GET", "/v1/hr/comp-off") => self.hx_list_comp_off(req, now),
            ("POST", "/v1/hr/comp-off") => self.hx_post_comp_off(req, now),
            ("POST", "/v1/hr/tenure") => self.hx_tenure(req, now),
            ("GET", "/v1/ops/approvals/inbox") => self.hx_approvals_inbox(req, now),
            ("POST", "/v1/outlets") => self.hx_create_outlet(req, now),
            ("PATCH", "/v1/settings") => self.hx_patch_settings(req, now),
            _ => {
                if let Some(id) = p.strip_prefix("/v1/hr/employees/") {
                    if m == "GET" && !id.is_empty() && !id.contains('/') {
                        return Some(self.hx_get_emp(req, id, now));
                    }
                } else if let Some(eid) = p.strip_prefix("/v1/hr/leaves/balance/") {
                    if m == "GET" && !eid.is_empty() {
                        return Some(self.hx_leave_balance(req, eid, now));
                    }
                } else if let Some(eid) = p.strip_prefix("/v1/hr/warnings/employee/") {
                    if m == "GET" && !eid.is_empty() {
                        return Some(self.hx_emp_warnings(req, eid, now));
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/hrms/boarding/") {
                    if let Some(emp_id) = rest.strip_suffix("/toggle") {
                        if m == "POST" && !emp_id.is_empty() {
                            return Some(self.hx_toggle_boarding(req, emp_id, now));
                        }
                    }
                } else if let Some(id) = p.strip_prefix("/v1/ops/tasks/") {
                    if m == "DELETE" && !id.is_empty() && !id.contains('/') {
                        return Some(self.hx_delete_task(req, id, now));
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn hx_comp_off_balance(&self, employee_id: &str) -> i32 {
        self.hr_ops.comp_offs.iter()
            .filter(|c| c.employee_id == employee_id)
            .map(|c| c.days_delta)
            .sum()
    }

    // ── #56 Employee Rich Profile ────────────────────────────────────────────

    fn hx_get_emp(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(emp) = self.tools.employees.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        let warnings = self.tools.warnings.iter().filter(|w| w.employee_id == id).count();
        let grievances = self.tools.grievances.values().filter(|g| g.employee_id == id).count();
        let comp_off_balance = self.hx_comp_off_balance(id);
        let leave_remaining = emp.annual_leave_cap.saturating_sub(emp.leaves_used);
        HttpResponse::json(
            "200 OK",
            json!({
                "employee": emp,
                "leave_remaining": leave_remaining,
                "comp_off_balance_days": comp_off_balance,
                "warnings_count": warnings,
                "grievances_count": grievances,
            }),
        )
    }

    // ── #57 Leave Balance ────────────────────────────────────────────────────

    fn hx_leave_balance(&self, req: &HttpRequest, emp_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(emp) = self.tools.employees.get(emp_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        let pending_days: u32 = self.tools.leaves.values()
            .filter(|l| l.employee_id == emp_id && l.status == "pending")
            .map(|l| l.days)
            .sum();
        HttpResponse::json(
            "200 OK",
            json!({
                "employee_id": emp_id,
                "annual_leave_cap": emp.annual_leave_cap,
                "leaves_used": emp.leaves_used,
                "pending_days": pending_days,
                "remaining_days": emp.annual_leave_cap.saturating_sub(emp.leaves_used),
                "comp_off_balance_days": self.hx_comp_off_balance(emp_id),
            }),
        )
    }

    // ── #58 Warnings by Employee ─────────────────────────────────────────────

    fn hx_emp_warnings(&self, req: &HttpRequest, emp_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let list: Vec<_> = self.tools.warnings.iter().filter(|w| w.employee_id == emp_id).collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "warnings": list }))
    }

    // ── #59 Payroll Slip Preview (Advances + TDS) ────────────────────────────

    fn hx_payroll_preview(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(inp) = serde_json::from_slice::<PayrollSlipInput>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_PAYROLL_INPUT" }));
        };
        HttpResponse::json("200 OK", json!({ "preview": true, "slip": compute_payroll_slip(&inp) }))
    }

    // ── #60 Onboarding / Separation Checklists ───────────────────────────────

    fn hx_list_boarding(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let list: Vec<Value> = self.phase4.boarding.iter().map(|b| {
            json!({
                "kind": b.kind,
                "emp_id": b.emp_id,
                "progress_pct": b.progress_pct(),
                "mandatory_complete": b.mandatory_complete(),
                "activities": b.activities,
            })
        }).collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "checklists": list }))
    }

    fn hx_toggle_boarding(&mut self, req: &HttpRequest, emp_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let title = v.get("title").and_then(Value::as_str).unwrap_or("");
        let Some(tmpl) = self.phase4.boarding.iter_mut().find(|b| b.emp_id == emp_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "BOARDING_NOT_FOUND" }));
        };
        let Some(act) = tmpl.activities.iter_mut().find(|a| a.title.eq_ignore_ascii_case(title)) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACTIVITY_NOT_FOUND" }));
        };
        act.completed = !act.completed;
        let done = act.completed;
        let pct = tmpl.progress_pct();
        let mand = tmpl.mandatory_complete();
        self.log_audit(&sess.user_id, "hr.boarding_toggle", emp_id, "*", now, &format!("{title}={done}"));
        HttpResponse::json("200 OK", json!({ "emp_id": emp_id, "title": title, "completed": done, "progress_pct": pct, "mandatory_complete": mand }))
    }

    // ── #61 Comp-Off & Service Period / Tenure ───────────────────────────────

    fn hx_list_comp_off(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let eid = query_param(req, "employee_id");
        let list: Vec<_> = self.hr_ops.comp_offs.iter()
            .filter(|c| eid.map_or(true, |x| c.employee_id == x))
            .collect();
        let balance = eid.map(|id| self.hx_comp_off_balance(id));
        HttpResponse::json("200 OK", json!({ "count": list.len(), "balance_days": balance, "entries": list }))
    }

    fn hx_post_comp_off(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_hr") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "HR_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let eid = clean(v.get("employee_id").and_then(Value::as_str).unwrap_or(""), 64);
        let Some(oid) = self.tools.employees.get(&eid).map(|e| e.outlet_id.clone()) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EMPLOYEE_NOT_FOUND" }));
        };
        let delta = v.get("days_delta").and_then(Value::as_i64).unwrap_or(0) as i32;
        if delta == 0 || delta.abs() > 30 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COMP_OFF_DAYS" }));
        }
        let cur_bal = self.hx_comp_off_balance(&eid);
        if cur_bal + delta < 0 {
            return HttpResponse::json("409 Conflict", json!({ "error": "INSUFFICIENT_COMP_OFF_BALANCE", "balance_days": cur_bal }));
        }
        let row = CompOffRow {
            id: format!("CO-{}", new_uuid_v7().to_ascii_uppercase()),
            employee_id: eid.clone(),
            outlet_id: oid.clone(),
            days_delta: delta,
            reason: clean(v.get("reason").and_then(Value::as_str).unwrap_or("Extra shift"), 160),
            expiry_date: clean(v.get("expiry_date").and_then(Value::as_str).unwrap_or("2027-03-31"), 10),
            actor_id: sess.user_id.clone(),
            created_unix: now,
        };
        self.hr_ops.comp_offs.push(row.clone());
        self.log_audit(&sess.user_id, "hr.comp_off", &eid, &oid, now, &format!("delta={delta}"));
        HttpResponse::json("201 Created", json!({ "entry": row, "balance_days": cur_bal + delta }))
    }

    fn hx_tenure(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let join_s = v.get("joining_date").and_then(Value::as_str).unwrap_or("");
        let Ok(join_d) = NaiveDate::parse_from_str(join_s, "%Y-%m-%d") else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_JOINING_DATE" }));
        };
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let as_of = v.get("as_of_date").and_then(Value::as_str)
            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .unwrap_or_else(|| business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES));
        if as_of < join_d {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "JOINING_DATE_IN_FUTURE" }));
        }
        let total_days = (as_of - join_d).num_days();
        let years = (as_of.year() - join_d.year() - i32::from((as_of.month(), as_of.day()) < (join_d.month(), join_d.day()))).max(0) as u32;
        let monthly_wage = v.get("last_monthly_basic_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let gratuity_eligible = years >= 5;
        let est_gratuity_paise = if gratuity_eligible && monthly_wage > 0 {
            compute_gratuity_paise(monthly_wage, years, DEFAULT_GRATUITY_CAP_PAISE)
        } else {
            0
        };
        HttpResponse::json(
            "200 OK",
            json!({
                "joining_date": join_s,
                "as_of_date": as_of.to_string(),
                "total_days": total_days,
                "completed_years": years,
                "gratuity_eligible": gratuity_eligible,
                "estimated_gratuity_paise": est_gratuity_paise,
            }),
        )
    }

    // ── #62 Unified Approvals Inbox (5 Sources) ──────────────────────────────

    fn hx_approvals_inbox(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let global = sess.role.is_global_access();
        let ok_oid = |x: &str| (global || sess.assigned_outlets.iter().any(|o| o == x)) && oid.map_or(true, |q| q == x);

        let mut items = Vec::new();
        let mut by_kind: BTreeMap<&str, usize> = BTreeMap::new();

        for a in self.tools.approvals.values().filter(|x| x.status == "pending" && ok_oid(&x.outlet_id)) {
            *by_kind.entry("ops_approval").or_insert(0) += 1;
            items.push(json!({ "kind": "ops_approval", "id": a.id, "outlet_id": a.outlet_id, "requester": a.requester_user_id, "summary": a.summary }));
        }
        for l in self.tools.leaves.values().filter(|x| x.status == "pending" && ok_oid(&x.outlet_id)) {
            *by_kind.entry("leave").or_insert(0) += 1;
            items.push(json!({ "kind": "leave", "id": l.id, "outlet_id": l.outlet_id, "requester": l.requester_user_id, "summary": format!("{} ({}d)", l.leave_type, l.days) }));
        }
        for e in self.expenses.expenses.values().filter(|x| x.status == "pending" && ok_oid(&x.outlet_id)) {
            *by_kind.entry("expense").or_insert(0) += 1;
            items.push(json!({ "kind": "expense", "id": e.id, "outlet_id": e.outlet_id, "requester": e.created_by, "summary": e.title, "amount_paise": e.amount_paise }));
        }
        for c in self.cash_entries.iter().filter(|x| x.status == "pending" && ok_oid(&x.outlet_id)) {
            *by_kind.entry("cash_entry").or_insert(0) += 1;
            items.push(json!({ "kind": "cash_entry", "id": c.id, "outlet_id": c.outlet_id, "requester": c.requester_id, "summary": c.category, "amount_paise": c.amount_paise }));
        }
        for d in self.att_qr.devices.values().filter(|x| x.status == "pending_approval" && ok_oid(&x.outlet_id)) {
            *by_kind.entry("attendance_device").or_insert(0) += 1;
            items.push(json!({ "kind": "attendance_device", "id": d.id, "outlet_id": d.outlet_id, "requester": d.emp_code, "summary": d.device_label }));
        }
        HttpResponse::json("200 OK", json!({ "count": items.len(), "by_kind": by_kind, "items": items }))
    }

    // ── #63 Delete Task ──────────────────────────────────────────────────────

    fn hx_delete_task(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(t) = self.tools.ops_tasks.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TASK_NOT_FOUND" }));
        };
        self.log_audit(&sess.user_id, "ops.task_delete", id, &t.outlet_id, now, &t.title);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    // ── #64 Create Outlet ────────────────────────────────────────────────────

    fn hx_create_outlet(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let id = clean(v.get("id").and_then(Value::as_str).unwrap_or(""), 48);
        let code = clean(v.get("code").and_then(Value::as_str).unwrap_or(""), 16).to_ascii_uppercase();
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 80);
        if id.is_empty() || code.is_empty() || name.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "OUTLET_ID_CODE_NAME_REQUIRED" }));
        }
        if self.outlets.contains_key(&id) {
            return HttpResponse::json("409 Conflict", json!({ "error": "OUTLET_EXISTS" }));
        }
        let rec = OutletRecord {
            id: id.clone(),
            code,
            name,
            day_cutoff_minutes: v.get("day_cutoff_minutes").and_then(Value::as_u64).unwrap_or(u64::from(DEFAULT_DAY_CUTOFF_MINUTES)) as u16,
            lat: v.get("lat").and_then(Value::as_f64).unwrap_or(26.7606),
            lng: v.get("lng").and_then(Value::as_f64).unwrap_or(83.3732),
            geofence_radius_m: v.get("geofence_radius_m").and_then(Value::as_f64).unwrap_or(150.0).clamp(25.0, 500.0),
            polygon_vertices: vec![],
            qr_secret: format!("qr-{}", new_uuid_v7()),
            invoice_serial: 0,
        };
        let mut caps = OutletCapabilities::default();
        caps.online_payments_enabled = false;
        self.outlet_capabilities.insert(id.clone(), caps);
        self.menu_cache.insert(menu_cache_key(&id), 1);
        self.outlets.insert(id.clone(), rec.clone());
        self.log_audit(&sess.user_id, "outlet.create", &id, &id, now, &rec.name);
        HttpResponse::json("201 Created", json!({ "outlet": rec }))
    }

    // ── #65 Partial Business Settings PATCH ──────────────────────────────────

    fn hx_patch_settings(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        if let Some(n) = v.get("business_name").and_then(Value::as_str) { self.tools.settings.business_name = clean(n, 120); }
        if let Some(g) = v.get("gstin").and_then(Value::as_str) { self.tools.settings.gstin = clean(g, 15).to_ascii_uppercase(); }
        if let Some(f) = v.get("fssai").and_then(Value::as_str) { self.tools.settings.fssai = clean(f, 20); }
        if let Some(c) = v.get("currency_code").and_then(Value::as_str) { self.tools.settings.currency_code = clean(c, 8).to_ascii_uppercase(); }
        if let Some(t) = v.get("default_tax_bps").and_then(Value::as_i64) { self.tools.settings.default_tax_bps = t.clamp(0, 2_800); }
        if let Some(ig) = v.get("inter_state_igst").and_then(Value::as_bool) { self.tools.settings.inter_state_igst = ig; }
        if let Some(dc) = v.get("default_day_cutoff_minutes").and_then(Value::as_u64) { self.tools.settings.default_day_cutoff_minutes = dc.min(360) as u16; }
        let bname = self.tools.settings.business_name.clone();
        self.log_audit(&sess.user_id, "settings.patch", "workspace", "*", now, &bname);
        HttpResponse::json("200 OK", json!({ "settings": self.tools.settings }))
    }
}
