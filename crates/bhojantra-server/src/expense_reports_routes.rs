//! Expense Types, Expense Claims, Approval Workflow & CA-Ready Expense Reports Backend
//! (pure integer paise, zero floats, immutable decided rows, idempotent client_request_id,
//! NoSelf approval guard, accounting period-lock check, CWE-1236 safe CSV export).
//!
//! Routes:
//! - `GET/POST /v1/expenses/types`, `DELETE /v1/expenses/types/{id}`
//! - `GET/POST /v1/expenses`, `GET /v1/expenses/mine`, `GET /v1/expenses/pending`
//! - `GET/DELETE /v1/expenses/{id}`, `POST /v1/expenses/{id}/decide`
//! - `GET /v1/reports/expenses` (backwards-compatible + direct expenses, cash-out, utilities)
//! - `GET /v1/reports/expenses/monthly?year=YYYY` (12-month array)
//! - `GET /v1/reports/expenses/export.csv` (formula-injection safe CSV)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use bhojantra_core::xlsx_io::sanitize_spreadsheet_cell;
use chrono::{DateTime, Datelike, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_EXPENSE_PAISE: i64 = 100_000_000_00; // INR 10,00,00,000 safety cap
const DEFAULT_EXPENSE_TYPES: [(&str, &str); 10] = [
    ("et-raw-materials", "Raw Materials & Kitchen Supplies"),
    ("et-utilities", "Electricity, Gas & Water"),
    ("et-rent", "Outlet Rent & Lease"),
    ("et-staff-welfare", "Staff Meals & Welfare"),
    ("et-maintenance", "Repairs & Maintenance"),
    ("et-packaging", "Packaging & Disposables"),
    ("et-delivery", "Delivery & Fuel"),
    ("et-marketing", "Local Marketing & Printing"),
    ("et-cleaning", "Hygiene & Cleaning"),
    ("et-misc", "Miscellaneous Operating"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpenseTypeRow {
    pub id: String,
    pub title: String,
    pub active: bool,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpenseClaimRow {
    pub id: String,
    pub outlet_id: String,
    pub expense_type_id: String,
    pub category: String,
    pub title: String,
    pub paid_to: String,
    pub description: String,
    pub receipt_ref: String,
    pub expense_date: String, // YYYY-MM-DD (IST)
    pub amount_paise: i64,
    pub sanctioned_amount_paise: i64,
    pub reimbursed_paise: i64,
    pub paid_from_cash: bool,
    pub mode_of_payment: String, // cash | bank | upi | card | petty_cash
    pub employee_id: Option<String>,
    pub department: String,
    pub cost_center: String,
    pub client_request_id: Option<String>,
    pub status: String,      // pending | approved | rejected
    pub paid_status: String, // pending | unpaid | partial | paid | rejected
    pub created_by: String,
    pub decided_by: Option<String>,
    pub decided_unix: Option<u64>,
    pub decision_note: String,
    pub is_imported: bool,
    pub import_batch_id: Option<String>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpenseState {
    pub types: BTreeMap<String, ExpenseTypeRow>,
    pub expenses: BTreeMap<String, ExpenseClaimRow>,
    #[serde(default)]
    pub client_req_index: BTreeMap<String, String>,
}

impl Default for ExpenseState {
    fn default() -> Self {
        Self::seeded()
    }
}

impl ExpenseState {
    pub fn seeded() -> Self {
        let mut types = BTreeMap::new();
        for (id, title) in DEFAULT_EXPENSE_TYPES {
            types.insert(
                id.to_owned(),
                ExpenseTypeRow {
                    id: id.to_owned(),
                    title: title.to_owned(),
                    active: true,
                    created_unix: 0,
                },
            );
        }
        Self {
            types,
            expenses: BTreeMap::new(),
            client_req_index: BTreeMap::new(),
        }
    }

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
        let mut st: Self = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if st.types.is_empty() {
            st.types = Self::seeded().types;
        }
        Ok(st)
    }
}

fn format_paise_inr(paise: i64) -> String {
    let sign = if paise < 0 { "-" } else { "" };
    let abs = paise.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

fn csv_cell(raw: &str) -> String {
    let safe = sanitize_spreadsheet_cell(raw).replace('"', "\"\"");
    format!("\"{safe}\"")
}

fn is_valid_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    b.iter()
        .enumerate()
        .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
        && (1..=12).contains(&s[5..7].parse::<u32>().unwrap_or(0))
        && (1..=31).contains(&s[8..10].parse::<u32>().unwrap_or(0))
}

fn slug_id(title: &str) -> String {
    let mut out = String::from("et-");
    let mut prev_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && out.len() > 3 {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out == "et-" {
        format!("et-{}", new_uuid_v7())
    } else {
        out
    }
}

fn unix_to_ist_date(ts: u64, cutoff_minutes: u16) -> String {
    let dt = DateTime::<Utc>::from_timestamp(ts as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, cutoff_minutes).format("%Y-%m-%d").to_string()
}

fn sanitize_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn month_index(date_iso: &str, year: i32) -> Option<usize> {
    if date_iso.len() >= 7 && date_iso.starts_with(&format!("{year:04}-")) {
        let m = date_iso[5..7].parse::<usize>().ok()?;
        if (1..=12).contains(&m) {
            return Some(m - 1);
        }
    }
    None
}

impl ServerState {
    pub(crate) fn dispatch_expense_reports(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/expenses/types") => self.exp_list_types(req, now),
            ("POST", "/v1/expenses/types") => self.exp_create_type(req, now),
            ("GET", "/v1/expenses") => self.exp_list(req, now),
            ("POST", "/v1/expenses") => self.exp_create(req, now),
            ("GET", "/v1/expenses/mine") => self.exp_mine(req, now),
            ("GET", "/v1/expenses/pending") => self.exp_pending(req, now),
            ("GET", "/v1/reports/expenses") => self.exp_report(req, now),
            ("GET", "/v1/reports/expenses/monthly") => self.exp_report_monthly(req, now),
            ("GET", "/v1/reports/expenses/export.csv") => self.exp_report_csv(req, now),
            _ => {
                if let Some(id) = p.strip_prefix("/v1/expenses/types/") {
                    if m == "DELETE" {
                        return Some(self.exp_delete_type(req, id, now));
                    }
                    return None;
                }
                if let Some(rest) = p.strip_prefix("/v1/expenses/") {
                    if let Some(id) = rest.strip_suffix("/decide") {
                        if m == "POST" {
                            return Some(self.exp_decide(req, id, now));
                        }
                        return None;
                    }
                    return match m {
                        "GET" => Some(self.exp_get(req, rest, now)),
                        "DELETE" => Some(self.exp_delete(req, rest, now)),
                        _ => None,
                    };
                }
                return None;
            }
        };
        Some(resp)
    }

    fn exp_cutoff(&self, outlet_id: &str) -> u16 {
        self.outlets
            .get(outlet_id)
            .map(|o| o.day_cutoff_minutes)
            .unwrap_or(DEFAULT_DAY_CUTOFF_MINUTES)
    }

    fn exp_outlet_allowed(&self, role_global: bool, assigned: &[String], outlet_id: &str) -> bool {
        role_global || assigned.iter().any(|o| o == outlet_id)
    }

    fn exp_list_types(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let types: Vec<_> = self.expenses.types.values().filter(|t| t.active).collect();
        HttpResponse::json("200 OK", json!({ "count": types.len(), "types": types }))
    }

    fn exp_create_type(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() && !sess.role.can("manage_finance") {
            return HttpResponse::json("403 Forbidden", json!({ "error": "EXPENSE_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let title = sanitize_text(v.get("title").and_then(Value::as_str).unwrap_or(""), 80);
        if title.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TITLE_REQUIRED" }));
        }
        if self
            .expenses
            .types
            .values()
            .any(|t| t.active && t.title.eq_ignore_ascii_case(&title))
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "EXPENSE_TYPE_EXISTS" }));
        }
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .map(|s| sanitize_text(s, 48))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| slug_id(&title));
        if self.expenses.types.contains_key(&id) {
            return HttpResponse::json("409 Conflict", json!({ "error": "EXPENSE_TYPE_ID_EXISTS" }));
        }
        let row = ExpenseTypeRow {
            id: id.clone(),
            title,
            active: true,
            created_unix: now,
        };
        self.expenses.types.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "expense_type.create", &id, "global", now, &row.title);
        HttpResponse::json("201 Created", json!({ "type": row }))
    }

    fn exp_delete_type(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() && !sess.role.can("manage_finance") {
            return HttpResponse::json("403 Forbidden", json!({ "error": "EXPENSE_ROLE_REQUIRED" }));
        }
        if !self.expenses.types.contains_key(id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "EXPENSE_TYPE_NOT_FOUND" }));
        }
        if self.expenses.expenses.values().any(|e| e.expense_type_id == id) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "EXPENSE_TYPE_IN_USE" }));
        }
        let removed = self.expenses.types.remove(id);
        let label = removed.map(|t| t.title).unwrap_or_default();
        self.log_audit(&sess.user_id, "expense_type.delete", id, "global", now, &label);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn exp_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = sanitize_text(
            v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"),
            48,
        );
        if !self.outlets.contains_key(&outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        if !self.exp_outlet_allowed(sess.role.is_global_access(), &sess.assigned_outlets, &outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }

        // Idempotent retry protection (`client_request_id`)
        let client_req_id = v
            .get("client_request_id")
            .and_then(Value::as_str)
            .map(|s| sanitize_text(s, 80))
            .filter(|s| !s.is_empty());
        if let Some(ref crid) = client_req_id {
            if let Some(existing_id) = self.expenses.client_req_index.get(crid) {
                if let Some(prior) = self.expenses.expenses.get(existing_id) {
                    if prior.outlet_id == outlet_id {
                        return HttpResponse::json("200 OK", json!({ "expense": prior, "idempotent_replay": true }));
                    }
                    return HttpResponse::json("409 Conflict", json!({ "error": "CLIENT_REQUEST_ID_CLASH" }));
                }
            }
        }

        let title = sanitize_text(v.get("title").and_then(Value::as_str).unwrap_or(""), 120);
        if title.len() < 3 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TITLE_TOO_SHORT" }));
        }
        let amount_paise = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        if amount_paise <= 0 || amount_paise > MAX_EXPENSE_PAISE {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "AMOUNT_OUT_OF_RANGE", "max_paise": MAX_EXPENSE_PAISE }),
            );
        }

        let et_id = sanitize_text(
            v.get("expense_type_id")
                .and_then(Value::as_str)
                .unwrap_or("et-misc"),
            48,
        );
        let Some(et_row) = self.expenses.types.get(&et_id) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EXPENSE_TYPE" }));
        };
        let category = v
            .get("category")
            .and_then(Value::as_str)
            .map(|s| sanitize_text(s, 64))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| et_row.title.clone());

        let expense_date = v
            .get("expense_date")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| unix_to_ist_date(now, self.exp_cutoff(&outlet_id)));
        if !is_valid_iso_date(&expense_date) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EXPENSE_DATE" }));
        }

        let mk = month_key_from_date(&expense_date);
        if self.tools.is_period_locked(&outlet_id, &mk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }

        let description = sanitize_text(v.get("description").and_then(Value::as_str).unwrap_or(""), 300);
        let paid_to = sanitize_text(v.get("paid_to").and_then(Value::as_str).unwrap_or("Vendor"), 120);
        let receipt_ref = sanitize_text(v.get("receipt_ref").and_then(Value::as_str).unwrap_or(""), 80);
        let paid_from_cash = v.get("paid_from_cash").and_then(Value::as_bool).unwrap_or(false);
        let mode_of_payment = sanitize_text(
            v.get("mode_of_payment")
                .and_then(Value::as_str)
                .unwrap_or(if paid_from_cash { "cash" } else { "bank" }),
            24,
        )
        .to_ascii_lowercase();
        let valid_mode = matches!(mode_of_payment.as_str(), "cash" | "bank" | "upi" | "card" | "petty_cash");
        if !valid_mode {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PAYMENT_MODE" }));
        }
        let employee_id = v
            .get("employee_id")
            .and_then(Value::as_str)
            .map(|s| sanitize_text(s, 48))
            .filter(|s| !s.is_empty());
        let department = sanitize_text(v.get("department").and_then(Value::as_str).unwrap_or("Operations"), 64);
        let cost_center = sanitize_text(v.get("cost_center").and_then(Value::as_str).unwrap_or(&outlet_id), 64);

        // Only global superusers (Founder/Owner/Admin) may opt into immediate auto-approval;
        // Managers and staff always enter `pending` to enforce strict NoSelf approval.
        let want_auto = v.get("auto_approve").and_then(Value::as_bool).unwrap_or(false);
        let auto_approved = want_auto && sess.role.is_super();
        let (status, paid_status, decided_by, decided_unix) = if auto_approved {
            let ps = if paid_from_cash { "paid" } else { "unpaid" };
            ("approved", ps, Some(sess.user_id.clone()), Some(now))
        } else {
            ("pending", "pending", None, None)
        };
        let reimbursed_paise = if paid_status == "paid" { amount_paise } else { 0 };

        let id = format!("EXP-{}", new_uuid_v7().to_ascii_uppercase());
        let row = ExpenseClaimRow {
            id: id.clone(),
            outlet_id: outlet_id.clone(),
            expense_type_id: et_id,
            category,
            title: title.clone(),
            paid_to,
            description,
            receipt_ref,
            expense_date,
            amount_paise,
            sanctioned_amount_paise: amount_paise,
            reimbursed_paise,
            paid_from_cash,
            mode_of_payment,
            employee_id,
            department,
            cost_center,
            client_request_id: client_req_id.clone(),
            status: status.to_owned(),
            paid_status: paid_status.to_owned(),
            created_by: sess.user_id.clone(),
            decided_by,
            decided_unix,
            decision_note: String::new(),
            is_imported: false,
            import_batch_id: None,
            created_unix: now,
        };
        if let Some(crid) = client_req_id {
            self.expenses.client_req_index.insert(crid, id.clone());
        }
        self.expenses.expenses.insert(id.clone(), row.clone());
        self.log_audit(
            &sess.user_id,
            "expense.create",
            &id,
            &outlet_id,
            now,
            &format!("{title}:{amount_paise}:{status}"),
        );
        HttpResponse::json("201 Created", json!({ "expense": row }))
    }

    fn exp_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let status = query_param(req, "status");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let cat = query_param(req, "category");
        let mut rows: Vec<&ExpenseClaimRow> = self
            .expenses
            .expenses
            .values()
            .filter(|e| self.exp_outlet_allowed(sess.role.is_global_access(), &sess.assigned_outlets, &e.outlet_id))
            .filter(|e| oid.map_or(true, |x| e.outlet_id == x))
            .filter(|e| status.map_or(true, |s| e.status.eq_ignore_ascii_case(s)))
            .filter(|e| from.map_or(true, |f| e.expense_date.as_str() >= f))
            .filter(|e| to.map_or(true, |t| e.expense_date.as_str() <= t))
            .filter(|e| cat.map_or(true, |c| e.category.eq_ignore_ascii_case(c) || e.expense_type_id == c))
            .collect();
        rows.sort_by(|a, b| b.expense_date.cmp(&a.expense_date).then_with(|| b.created_unix.cmp(&a.created_unix)));
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "expenses": rows }))
    }

    fn exp_mine(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let mut rows: Vec<&ExpenseClaimRow> = self
            .expenses
            .expenses
            .values()
            .filter(|e| e.created_by == sess.user_id)
            .collect();
        rows.sort_by(|a, b| b.created_unix.cmp(&a.created_unix));
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "expenses": rows }))
    }

    fn exp_pending(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() && !sess.role.can("manage_finance") {
            return HttpResponse::json("403 Forbidden", json!({ "error": "EXPENSE_APPROVER_REQUIRED" }));
        }
        let oid = query_param(req, "outlet_id");
        let mut rows: Vec<&ExpenseClaimRow> = self
            .expenses
            .expenses
            .values()
            .filter(|e| e.status == "pending")
            .filter(|e| self.exp_outlet_allowed(sess.role.is_global_access(), &sess.assigned_outlets, &e.outlet_id))
            .filter(|e| oid.map_or(true, |x| e.outlet_id == x))
            .collect();
        rows.sort_by_key(|e| e.created_unix);
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "expenses": rows }))
    }

    fn exp_get(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(row) = self.expenses.expenses.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EXPENSE_NOT_FOUND" }));
        };
        if !self.exp_outlet_allowed(sess.role.is_global_access(), &sess.assigned_outlets, &row.outlet_id)
            && row.created_by != sess.user_id
        {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }
        HttpResponse::json("200 OK", json!({ "expense": row }))
    }

    fn exp_decide(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() && !sess.role.can("manage_finance") {
            return HttpResponse::json("403 Forbidden", json!({ "error": "EXPENSE_APPROVER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let approve = v.get("approve").and_then(Value::as_bool).unwrap_or(false);
        let note = sanitize_text(
            v.get("note")
                .or_else(|| v.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or(""),
            300,
        );
        if !approve && note.len() < 3 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "REJECTION_REASON_REQUIRED" }));
        }

        let Some(existing) = self.expenses.expenses.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EXPENSE_NOT_FOUND" }));
        };
        if !self.exp_outlet_allowed(sess.role.is_global_access(), &sess.assigned_outlets, &existing.outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }
        if existing.status != "pending" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_DECIDED" }));
        }
        if !rbac::can_approve_request(sess.role, &sess.user_id, &existing.created_by) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "NO_SELF_APPROVAL" }));
        }
        if approve && self.tools.is_period_locked(&existing.outlet_id, &month_key_from_date(&existing.expense_date)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }

        let sanctioned = v
            .get("sanctioned_amount_paise")
            .and_then(Value::as_i64)
            .unwrap_or(existing.amount_paise);
        if approve && (sanctioned <= 0 || sanctioned > existing.amount_paise) {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "INVALID_SANCTIONED_AMOUNT", "max_paise": existing.amount_paise }),
            );
        }

        let entry = self.expenses.expenses.get_mut(id).expect("checked above");
        entry.status = if approve { "approved" } else { "rejected" }.to_owned();
        entry.decided_by = Some(sess.user_id.clone());
        entry.decided_unix = Some(now);
        entry.decision_note = note;
        if approve {
            entry.sanctioned_amount_paise = sanctioned;
            if entry.paid_from_cash {
                entry.reimbursed_paise = sanctioned;
                entry.paid_status = "paid".to_owned();
            } else {
                entry.paid_status = "unpaid".to_owned();
            }
        } else {
            entry.sanctioned_amount_paise = 0;
            entry.reimbursed_paise = 0;
            entry.paid_status = "rejected".to_owned();
        }
        let snap = entry.clone();
        self.log_audit(
            &sess.user_id,
            "expense.decide",
            id,
            &snap.outlet_id,
            now,
            &format!("{}:{}", snap.status, snap.sanctioned_amount_paise),
        );
        HttpResponse::json("200 OK", json!({ "expense": snap }))
    }

    fn exp_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(existing) = self.expenses.expenses.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EXPENSE_NOT_FOUND" }));
        };
        if existing.status != "pending" {
            return HttpResponse::json("409 Conflict", json!({ "error": "EXPENSE_IMMUTABLE" }));
        }
        if existing.created_by != sess.user_id && !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "DELETE_FORBIDDEN" }));
        }
        self.expenses.expenses.remove(id);
        if let Some(ref crid) = existing.client_request_id {
            self.expenses.client_req_index.remove(crid);
        }
        self.log_audit(&sess.user_id, "expense.delete_pending", id, &existing.outlet_id, now, &existing.title);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    /// Collects unified expense report rows (approved direct expenses + non-rejected cash-out + utilities).
    fn exp_collect_lines(
        &self,
        req: &HttpRequest,
        global: bool,
        assigned: &[String],
    ) -> (Vec<Value>, BTreeMap<String, i64>, BTreeMap<String, i64>, i64, i64, i64, usize, i64, usize) {
        let oid = query_param(req, "outlet_id");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let cat = query_param(req, "category");
        let dept = query_param(req, "department");
        let status_filter = query_param(req, "status");

        let mut list = Vec::new();
        let mut by_category: BTreeMap<String, i64> = BTreeMap::new();
        let mut by_business_date: BTreeMap<String, i64> = BTreeMap::new();
        let mut direct_paise = 0i64;
        let mut cash_out_paise = 0i64;
        let mut utilities_paise = 0i64;
        let mut pending_count = 0usize;
        let mut pending_amount_paise = 0i64;
        let mut rejected_count = 0usize;

        for e in self.expenses.expenses.values() {
            if !self.exp_outlet_allowed(global, assigned, &e.outlet_id) {
                continue;
            }
            if oid.map_or(false, |x| e.outlet_id != x)
                || from.map_or(false, |f| e.expense_date.as_str() < f)
                || to.map_or(false, |t| e.expense_date.as_str() > t)
                || cat.map_or(false, |c| !e.category.eq_ignore_ascii_case(c) && e.expense_type_id != c)
                || dept.map_or(false, |d| !e.department.eq_ignore_ascii_case(d))
            {
                continue;
            }
            match e.status.as_str() {
                "pending" => {
                    pending_count += 1;
                    pending_amount_paise += e.amount_paise;
                    if status_filter.map_or(false, |s| s.eq_ignore_ascii_case("pending")) {
                        list.push(json!({
                            "source": "expense",
                            "id": e.id,
                            "outlet_id": e.outlet_id,
                            "title": e.title,
                            "category": e.category,
                            "department": e.department,
                            "paid_to": e.paid_to,
                            "business_date": e.expense_date,
                            "status": e.status,
                            "amount_paise": e.amount_paise,
                        }));
                    }
                    continue;
                }
                "rejected" => {
                    rejected_count += 1;
                    if status_filter.map_or(false, |s| s.eq_ignore_ascii_case("rejected")) {
                        list.push(json!({
                            "source": "expense",
                            "id": e.id,
                            "outlet_id": e.outlet_id,
                            "title": e.title,
                            "category": e.category,
                            "department": e.department,
                            "paid_to": e.paid_to,
                            "business_date": e.expense_date,
                            "status": e.status,
                            "amount_paise": e.amount_paise,
                        }));
                    }
                    continue;
                }
                _ => {}
            }
            if status_filter.map_or(false, |s| !s.eq_ignore_ascii_case("approved")) {
                continue;
            }
            let amt = e.sanctioned_amount_paise;
            direct_paise += amt;
            *by_category.entry(e.category.clone()).or_insert(0) += amt;
            *by_business_date.entry(e.expense_date.clone()).or_insert(0) += amt;
            list.push(json!({
                "source": "expense",
                "id": e.id,
                "outlet_id": e.outlet_id,
                "title": e.title,
                "category": e.category,
                "department": e.department,
                "paid_to": e.paid_to,
                "business_date": e.expense_date,
                "status": e.status,
                "amount_paise": amt,
                "receipt_ref": e.receipt_ref,
            }));
        }

        let include_non_claim = dept.is_none() && status_filter.map_or(true, |s| s.eq_ignore_ascii_case("approved"));
        if include_non_claim {
            for c in &self.cash_entries {
                if c.direction != "out" || c.status == "rejected" {
                    continue;
                }
                if !self.exp_outlet_allowed(global, assigned, &c.outlet_id) {
                    continue;
                }
                let bdate = unix_to_ist_date(c.created_unix, self.exp_cutoff(&c.outlet_id));
                if oid.map_or(false, |x| c.outlet_id != x)
                    || from.map_or(false, |f| bdate.as_str() < f)
                    || to.map_or(false, |t| bdate.as_str() > t)
                    || cat.map_or(false, |k| !c.category.eq_ignore_ascii_case(k))
                {
                    continue;
                }
                cash_out_paise += c.amount_paise;
                *by_category.entry(c.category.clone()).or_insert(0) += c.amount_paise;
                *by_business_date.entry(bdate.clone()).or_insert(0) += c.amount_paise;
                list.push(json!({
                    "source": "cash_counter",
                    "id": format!("CASH-{}", c.id),
                    "outlet_id": c.outlet_id,
                    "title": if c.note.is_empty() { c.category.clone() } else { c.note.clone() },
                    "category": c.category,
                    "department": "Cash Counter",
                    "paid_to": "",
                    "business_date": bdate,
                    "status": c.status,
                    "amount_paise": c.amount_paise,
                }));
            }

            for u in &self.phase4.utilities {
                if !self.exp_outlet_allowed(global, assigned, &u.outlet_id) {
                    continue;
                }
                if oid.map_or(false, |x| u.outlet_id != x)
                    || from.map_or(false, |f| u.business_date.as_str() < f)
                    || to.map_or(false, |t| u.business_date.as_str() > t)
                    || cat.map_or(false, |k| !k.eq_ignore_ascii_case("utilities"))
                {
                    continue;
                }
                if let Ok(cost) = u.total_cost_paise() {
                    if cost > 0 {
                        utilities_paise += cost;
                        *by_category.entry("utilities".to_owned()).or_insert(0) += cost;
                        *by_business_date.entry(u.business_date.clone()).or_insert(0) += cost;
                        list.push(json!({
                            "source": "utility",
                            "id": format!("UTIL-{}-{}", u.outlet_id, u.business_date),
                            "outlet_id": u.outlet_id,
                            "title": "Electricity, Gas & Water Reading",
                            "category": "utilities",
                            "department": "Utilities",
                            "paid_to": "Utility Provider",
                            "business_date": u.business_date,
                            "status": "approved",
                            "amount_paise": cost,
                        }));
                    }
                }
            }
        }

        (
            list,
            by_category,
            by_business_date,
            direct_paise,
            cash_out_paise,
            utilities_paise,
            pending_count,
            pending_amount_paise,
            rejected_count,
        )
    }

    fn exp_report(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let (
            list,
            by_category,
            by_business_date,
            direct_paise,
            cash_out_paise,
            utilities_paise,
            pending_count,
            pending_amount_paise,
            rejected_count,
        ) = self.exp_collect_lines(req, sess.role.is_global_access(), &sess.assigned_outlets);
        let total = direct_paise + cash_out_paise + utilities_paise;
        HttpResponse::json(
            "200 OK",
            json!({
                "total_expenses_paise": total,
                "total_amount_paise": total,
                "direct_expenses_paise": direct_paise,
                "cash_out_paise": cash_out_paise,
                "utilities_paise": utilities_paise,
                "count": list.len(),
                "orders": list.len(),
                "pending_count": pending_count,
                "pending_amount_paise": pending_amount_paise,
                "rejected_count": rejected_count,
                "by_category": by_category,
                "by_business_date": by_business_date,
                "list": list,
            }),
        )
    }

    fn exp_report_monthly(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        let default_year = DateTime::<Utc>::from_timestamp(now as i64, 0)
            .unwrap_or_else(Utc::now)
            .with_timezone(&ist)
            .year();
        let year = query_param(req, "year")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(default_year);
        let oid = query_param(req, "outlet_id");
        let global = sess.role.is_global_access();
        let assigned = &sess.assigned_outlets;

        let mut direct = [0i64; 12];
        let mut cash_out = [0i64; 12];
        let mut utils = [0i64; 12];

        for e in self.expenses.expenses.values() {
            if e.status != "approved"
                || !self.exp_outlet_allowed(global, assigned, &e.outlet_id)
                || oid.map_or(false, |x| e.outlet_id != x)
            {
                continue;
            }
            if let Some(idx) = month_index(&e.expense_date, year) {
                direct[idx] += e.sanctioned_amount_paise;
            }
        }
        for c in &self.cash_entries {
            if c.direction != "out"
                || c.status == "rejected"
                || !self.exp_outlet_allowed(global, assigned, &c.outlet_id)
                || oid.map_or(false, |x| c.outlet_id != x)
            {
                continue;
            }
            let bdate = unix_to_ist_date(c.created_unix, self.exp_cutoff(&c.outlet_id));
            if let Some(idx) = month_index(&bdate, year) {
                cash_out[idx] += c.amount_paise;
            }
        }
        for u in &self.phase4.utilities {
            if !self.exp_outlet_allowed(global, assigned, &u.outlet_id)
                || oid.map_or(false, |x| u.outlet_id != x)
            {
                continue;
            }
            if let (Some(idx), Ok(cost)) = (month_index(&u.business_date, year), u.total_cost_paise()) {
                utils[idx] += cost;
            }
        }

        let months: Vec<Value> = (0..12)
            .map(|i| {
                let total = direct[i] + cash_out[i] + utils[i];
                json!({
                    "month": i + 1,
                    "direct_expenses_paise": direct[i],
                    "cash_out_paise": cash_out[i],
                    "utilities_paise": utils[i],
                    "total_expenses_paise": total,
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "year": year, "months": months }))
    }

    fn exp_report_csv(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let (list, ..) = self.exp_collect_lines(req, sess.role.is_global_access(), &sess.assigned_outlets);
        let mut csv = String::from("source,id,business_date,outlet_id,category,department,paid_to,title,status,amount_inr\n");
        for row in list {
            let amt = row.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
            csv.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{}\n",
                csv_cell(row.get("source").and_then(Value::as_str).unwrap_or("")),
                csv_cell(row.get("id").and_then(Value::as_str).unwrap_or("")),
                csv_cell(row.get("business_date").and_then(Value::as_str).unwrap_or("")),
                csv_cell(row.get("outlet_id").and_then(Value::as_str).unwrap_or("")),
                csv_cell(row.get("category").and_then(Value::as_str).unwrap_or("")),
                csv_cell(row.get("department").and_then(Value::as_str).unwrap_or("")),
                csv_cell(row.get("paid_to").and_then(Value::as_str).unwrap_or("")),
                csv_cell(row.get("title").and_then(Value::as_str).unwrap_or("")),
                csv_cell(row.get("status").and_then(Value::as_str).unwrap_or("")),
                format_paise_inr(amt),
            ));
        }
        HttpResponse::json("200 OK", json!({ "filename": "bhojantra-expenses.csv", "csv": csv }))
    }
}
