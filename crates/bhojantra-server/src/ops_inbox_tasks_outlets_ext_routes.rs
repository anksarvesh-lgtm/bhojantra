//! Features #62, #63 & #64 Hardened Unified Approvals Inbox, Daily Tasks & Outlet Setup
//! (dispatched ahead of `dispatch_hr_lifecycle_ext`, `dispatch_hr_ops_ext`, and `dispatch_hr_ops`):
//! - #62 One inbox for all approvals:
//!   - Hardened `GET/POST /v1/ops/approvals` (RBAC + filters + non-empty summary),
//!     `POST /v1/ops/approvals/{id}/decide` (`403 NO_SELF_APPROVAL`, `409 ALREADY_DECIDED`, RBAC).
//!   - Upgraded `GET /v1/ops/approvals/inbox` (filters by `outlet_id` & `kind`, adds `total_by_kind`
//!     across ops_approval, leave, expense, cash_entry, attendance_device).
//!   - `POST /v1/ops/approvals/decide` unified router delegating to the exact queue handler
//!     so `NoSelf`, `PERIOD_LOCKED`, `ALREADY_DECIDED` & journal posting always run identically.
//! - #63 Daily tasks:
//!   - Hardened `POST /v1/ops/tasks` (`title` required, `due_hhmm` `HH:MM` check, priority/notes),
//!     filtered `GET /v1/ops/tasks`, `PATCH /v1/ops/tasks/{id}`, `PATCH /v1/ops/tasks/{id}/toggle`
//!     (records `completed_by` & `completed_unix`), `DELETE /v1/ops/tasks/{id}` (outlet RBAC),
//!     and `GET /v1/ops/tasks/summary`.
//! - #64 Outlet setup & service types:
//!   - **Security fix:** redacts `qr_secret` from `GET /v1/outlets`, `GET /v1/outlets/{id}`,
//!     `POST /v1/outlets`, and `PATCH /v1/outlets/{id}` (returns `qr_secret_configured: true`).
//!   - Hardened `POST /v1/outlets` (unique `code` `409`, bounds validation, optional `preset`),
//!     `PATCH /v1/outlets/{id}`, `PUT /v1/outlets/{id}/capabilities` (requires existing outlet `404`,
//!     enforces Pay-at-Outlet lock `online_payments_enabled == false` unless policy allows),
//!     and `POST /v1/outlets/{id}/preset` (applies any of the 6 `ServiceModePreset` modes).
//! Persists task metadata & outlet capabilities atomically to `bhojantra_ops_outlets_ext.json`
//! (DDL mirror: migration 060).

use crate::backends::{HttpRequest, HttpResponse, OutletRecord, ServerState};
use crate::tools::{query_param, ApprovalRow, OpsTaskRow};
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::ledger_math::{new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::models::{OutletCapabilities, ServiceModePreset};
use bhojantra_core::rbac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskExtMeta {
    pub task_id: String,
    pub priority: String, // low | normal | high
    pub notes: String,
    pub completed_by: Option<String>,
    pub completed_unix: Option<u64>,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OpsOutletsExtState {
    pub task_meta: BTreeMap<String, TaskExtMeta>,
    pub outlet_presets: BTreeMap<String, String>,
    pub saved_capabilities: BTreeMap<String, OutletCapabilities>,
}

impl OpsOutletsExtState {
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

fn is_valid_hhmm(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && s[0..2].parse::<u32>().is_ok_and(|h| h <= 23)
        && s[3..5].parse::<u32>().is_ok_and(|m| m <= 59)
}

fn parse_preset(raw: &str) -> Option<ServiceModePreset> {
    match raw.trim().to_ascii_lowercase().replace(['-', ' '], "_").as_str() {
        "dine_in_only" | "dine_in" => Some(ServiceModePreset::DineInOnly),
        "takeaway_only" | "takeaway" | "qsr" => Some(ServiceModePreset::TakeawayOnly),
        "dine_in_and_takeaway" | "both" => Some(ServiceModePreset::DineInAndTakeaway),
        "cloud_kitchen" => Some(ServiceModePreset::CloudKitchen),
        "cafe_and_bar" | "bar" => Some(ServiceModePreset::CafeAndBar),
        "hotel_full_suite" | "hotel" => Some(ServiceModePreset::HotelFullSuite),
        _ => None,
    }
}

fn redact_outlet(o: &OutletRecord, caps: Option<&OutletCapabilities>, preset: Option<&str>) -> Value {
    json!({
        "id": o.id,
        "code": o.code,
        "name": o.name,
        "day_cutoff_minutes": o.day_cutoff_minutes,
        "lat": o.lat,
        "lng": o.lng,
        "geofence_radius_m": o.geofence_radius_m,
        "invoice_serial": o.invoice_serial,
        "qr_secret_configured": !o.qr_secret.is_empty(),
        "preset": preset,
        "capabilities": caps,
    })
}

impl ServerState {
    pub(crate) fn dispatch_ops_outlets_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            // #62 Approvals & Unified Inbox
            ("GET", "/v1/ops/approvals") => return Some(self.oo_list_approvals(req, now)),
            ("POST", "/v1/ops/approvals") => return Some(self.oo_create_approval(req, now)),
            ("GET", "/v1/ops/approvals/inbox") => return Some(self.oo_inbox(req, now)),
            ("POST", "/v1/ops/approvals/decide") => return Some(self.oo_unified_decide(req, now)),
            // #63 Daily Tasks
            ("GET", "/v1/ops/tasks") => return Some(self.oo_list_tasks(req, now)),
            ("POST", "/v1/ops/tasks") => return Some(self.oo_create_task(req, now)),
            ("GET", "/v1/ops/tasks/summary") => return Some(self.oo_tasks_summary(req, now)),
            // #64 Outlets & Service Types (redacts qr_secret!)
            ("GET", "/v1/outlets") => return Some(self.oo_list_outlets(req, now)),
            ("POST", "/v1/outlets") => return Some(self.oo_create_outlet(req, now)),
            _ => {}
        }
        if let Some(rest) = p.strip_prefix("/v1/ops/approvals/") {
            if let Some(id) = rest.strip_suffix("/decide") {
                if m == "POST" && !id.is_empty() && id != "inbox" {
                    return Some(self.oo_decide_approval(req, id, now));
                }
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/ops/tasks/") {
            if rest == "summary" {
                return None;
            }
            if let Some(id) = rest.strip_suffix("/toggle") {
                if m == "PATCH" && !id.is_empty() {
                    return Some(self.oo_toggle_task(req, id, now));
                }
            } else if !rest.is_empty() && !rest.contains('/') {
                return match m {
                    "PATCH" | "PUT" => Some(self.oo_update_task(req, rest, now)),
                    "DELETE" => Some(self.oo_delete_task(req, rest, now)),
                    _ => None,
                };
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/outlets/") {
            if let Some(id) = rest.strip_suffix("/capabilities") {
                if !id.is_empty() {
                    return match m {
                        "PUT" | "PATCH" => Some(self.oo_put_caps(req, id, now)),
                        _ => None,
                    };
                }
            } else if let Some(id) = rest.strip_suffix("/preset") {
                if m == "POST" && !id.is_empty() {
                    return Some(self.oo_apply_preset(req, id, now));
                }
            } else if !rest.is_empty() && !rest.contains('/') {
                return match m {
                    "GET" => Some(self.oo_get_outlet(req, rest, now)),
                    "PATCH" | "PUT" => Some(self.oo_update_outlet(req, rest, now)),
                    _ => None,
                };
            }
        }
        None
    }

    // ── #62 Approvals & Unified Inbox ────────────────────────────────────────

    fn oo_list_approvals(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let st_f = query_param(req, "status");
        let kind_f = query_param(req, "kind");
        let list: Vec<&ApprovalRow> = self.tools.approvals.values()
            .filter(|a| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &a.outlet_id, &self.rbac_policy))
            .filter(|a| oid.map_or(true, |x| a.outlet_id == x))
            .filter(|a| st_f.map_or(true, |s| a.status.eq_ignore_ascii_case(s)))
            .filter(|a| kind_f.map_or(true, |k| a.kind.eq_ignore_ascii_case(k)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "approvals": list }))
    }

    fn oo_create_approval(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let summary = clean(v.get("summary").and_then(Value::as_str).unwrap_or(""), 240);
        if summary.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "APPROVAL_SUMMARY_REQUIRED" }));
        }
        let row = ApprovalRow {
            id: new_uuid_v7(),
            kind: clean(v.get("kind").and_then(Value::as_str).unwrap_or("override"), 40),
            reference: clean(v.get("reference").and_then(Value::as_str).unwrap_or(""), 64),
            outlet_id: outlet_id.clone(),
            requester_user_id: sess.user_id.clone(),
            summary,
            status: "pending".to_owned(),
            decided_by: None,
            created_unix: now,
        };
        self.tools.approvals.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "ops.approval_create", &row.id, &outlet_id, now, &row.kind);
        HttpResponse::json("201 Created", json!({ "approval": row }))
    }

    fn oo_decide_approval(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let approve = v.get("approve").and_then(Value::as_bool).unwrap_or(false);
        let Some(snap) = self.tools.approvals.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "APPROVAL_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &snap.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if !rbac::can_approve_request(sess.role, &sess.user_id, &snap.requester_user_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "NO_SELF_APPROVAL" }));
        }
        if snap.status != "pending" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_DECIDED", "status": snap.status }));
        }
        if let Some(a) = self.tools.approvals.get_mut(id) {
            a.status = if approve { "approved" } else { "rejected" }.to_owned();
            a.decided_by = Some(sess.user_id.clone());
        }
        let status = if approve { "approved" } else { "rejected" };
        self.log_audit(&sess.user_id, "ops.approval_decide", id, &snap.outlet_id, now, status);
        HttpResponse::json("200 OK", json!({ "approval": self.tools.approvals.get(id) }))
    }

    fn oo_inbox(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let kind_f = query_param(req, "kind");
        let global = sess.role.is_global_access();
        let ok_oid = |x: &str| (global || sess.assigned_outlets.iter().any(|o| o == x)) && oid.map_or(true, |q| q == x);
        let want = |k: &str| kind_f.map_or(true, |f| f.eq_ignore_ascii_case(k));

        let mut items = Vec::new();
        let mut by_kind: BTreeMap<&str, usize> = BTreeMap::new();

        if want("ops_approval") {
            for a in self.tools.approvals.values().filter(|x| x.status == "pending" && ok_oid(&x.outlet_id)) {
                *by_kind.entry("ops_approval").or_insert(0) += 1;
                items.push(json!({ "kind": "ops_approval", "id": a.id, "outlet_id": a.outlet_id, "requester": a.requester_user_id, "summary": a.summary }));
            }
        }
        if want("leave") {
            for l in self.tools.leaves.values().filter(|x| x.status == "pending" && ok_oid(&x.outlet_id)) {
                *by_kind.entry("leave").or_insert(0) += 1;
                items.push(json!({ "kind": "leave", "id": l.id, "outlet_id": l.outlet_id, "requester": l.requester_user_id, "summary": format!("{} ({}d)", l.leave_type, l.days) }));
            }
        }
        if want("expense") {
            for e in self.expenses.expenses.values().filter(|x| x.status == "pending" && ok_oid(&x.outlet_id)) {
                *by_kind.entry("expense").or_insert(0) += 1;
                items.push(json!({ "kind": "expense", "id": e.id, "outlet_id": e.outlet_id, "requester": e.created_by, "summary": e.title, "amount_paise": e.amount_paise }));
            }
        }
        if want("cash_entry") {
            for c in self.cash_entries.iter().filter(|x| x.status == "pending" && ok_oid(&x.outlet_id)) {
                *by_kind.entry("cash_entry").or_insert(0) += 1;
                items.push(json!({ "kind": "cash_entry", "id": c.id, "outlet_id": c.outlet_id, "requester": c.requester_id, "summary": c.category, "amount_paise": c.amount_paise }));
            }
        }
        if want("attendance_device") {
            for d in self.att_qr.devices.values().filter(|x| x.status == "pending_approval" && ok_oid(&x.outlet_id)) {
                *by_kind.entry("attendance_device").or_insert(0) += 1;
                items.push(json!({ "kind": "attendance_device", "id": d.id, "outlet_id": d.outlet_id, "requester": d.emp_code, "summary": d.device_label }));
            }
        }
        HttpResponse::json("200 OK", json!({ "count": items.len(), "by_kind": by_kind, "items": items }))
    }

    fn oo_unified_decide(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let kind = clean(v.get("kind").and_then(Value::as_str).unwrap_or(""), 32);
        let id = match v.get("id") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        if id.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ID_REQUIRED" }));
        }
        let target_path = match kind.as_str() {
            "ops_approval" => format!("/v1/ops/approvals/{id}/decide"),
            "leave" => format!("/v1/hr/leaves/{id}/decide"),
            "expense" => format!("/v1/expenses/{id}/decide"),
            "cash_entry" => format!("/v1/cash/entries/{id}/decide"),
            _ => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNSUPPORTED_APPROVAL_KIND" })),
        };
        let sub_req = HttpRequest {
            method: "POST".to_owned(),
            path: target_path,
            query: String::new(),
            headers: req.headers.clone(),
            body: serde_json::to_vec(&json!({
                "approve": v.get("approve").and_then(Value::as_bool).unwrap_or(false),
                "note": v.get("note").and_then(Value::as_str).unwrap_or(""),
            })).unwrap_or_default(),
        };
        self.dispatch_at(&sub_req, now)
    }

    // ── #63 Daily Tasks ──────────────────────────────────────────────────────

    fn oo_list_tasks(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let role_f = query_param(req, "assigned_role").map(|s| s.to_ascii_lowercase());
        let done_f = query_param(req, "completed");
        let tasks: Vec<Value> = self.tools.ops_tasks.values()
            .filter(|t| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.outlet_id, &self.rbac_policy))
            .filter(|t| oid.map_or(true, |x| t.outlet_id == x))
            .filter(|t| role_f.as_ref().map_or(true, |r| t.assigned_role.to_ascii_lowercase() == *r))
            .filter(|t| match done_f {
                Some("true") | Some("1") => t.completed,
                Some("false") | Some("0") => !t.completed,
                _ => true,
            })
            .map(|t| {
                let mut val = serde_json::to_value(t).unwrap_or(Value::Null);
                if let (Some(obj), Some(m)) = (val.as_object_mut(), self.ops_outlets_ext.task_meta.get(&t.id)) {
                    obj.insert("priority".into(), json!(m.priority));
                    obj.insert("notes".into(), json!(m.notes));
                    obj.insert("completed_by".into(), json!(m.completed_by));
                    obj.insert("completed_unix".into(), json!(m.completed_unix));
                }
                val
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": tasks.len(), "tasks": tasks }))
    }

    fn oo_create_task(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let title = clean(v.get("title").and_then(Value::as_str).unwrap_or(""), 160);
        if title.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TASK_TITLE_REQUIRED" }));
        }
        let due_hhmm = clean(v.get("due_hhmm").and_then(Value::as_str).unwrap_or("18:00"), 8);
        if !is_valid_hhmm(&due_hhmm) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DUE_TIME" }));
        }
        let priority = match v.get("priority").and_then(Value::as_str).map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("low") => "low",
            Some("high") => "high",
            _ => "normal",
        };
        let row = OpsTaskRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            title,
            due_hhmm,
            assigned_role: clean(v.get("assigned_role").and_then(Value::as_str).unwrap_or("Manager"), 40),
            completed: false,
        };
        let meta = TaskExtMeta {
            task_id: row.id.clone(),
            priority: priority.to_owned(),
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 240),
            completed_by: None,
            completed_unix: None,
            updated_unix: now,
        };
        self.tools.ops_tasks.insert(row.id.clone(), row.clone());
        self.ops_outlets_ext.task_meta.insert(row.id.clone(), meta.clone());
        self.log_audit(&sess.user_id, "ops.task_create", &row.id, &outlet_id, now, &row.title);
        HttpResponse::json("201 Created", json!({ "task": row, "meta": meta }))
    }

    fn oo_update_task(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(t) = self.tools.ops_tasks.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TASK_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if let Some(title) = v.get("title").and_then(Value::as_str) {
            let trimmed = clean(title, 160);
            if !trimmed.is_empty() { t.title = trimmed; }
        }
        if let Some(due) = v.get("due_hhmm").and_then(Value::as_str) {
            let d = clean(due, 8);
            if !is_valid_hhmm(&d) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DUE_TIME" }));
            }
            t.due_hhmm = d;
        }
        if let Some(ar) = v.get("assigned_role").and_then(Value::as_str) {
            t.assigned_role = clean(ar, 40);
        }
        let snap = t.clone();
        let meta = self.ops_outlets_ext.task_meta.entry(id.to_owned()).or_insert_with(|| TaskExtMeta {
            task_id: id.to_owned(), priority: "normal".to_owned(), ..TaskExtMeta::default()
        });
        if let Some(p) = v.get("priority").and_then(Value::as_str) {
            meta.priority = match p.to_ascii_lowercase().as_str() { "low" => "low", "high" => "high", _ => "normal" }.to_owned();
        }
        if let Some(n) = v.get("notes").and_then(Value::as_str) { meta.notes = clean(n, 240); }
        meta.updated_unix = now;
        HttpResponse::json("200 OK", json!({ "task": snap, "meta": meta }))
    }

    fn oo_toggle_task(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(t) = self.tools.ops_tasks.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TASK_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        t.completed = !t.completed;
        let snap = t.clone();
        let meta = self.ops_outlets_ext.task_meta.entry(id.to_owned()).or_insert_with(|| TaskExtMeta {
            task_id: id.to_owned(), priority: "normal".to_owned(), ..TaskExtMeta::default()
        });
        meta.completed_by = if snap.completed { Some(sess.user_id.clone()) } else { None };
        meta.completed_unix = if snap.completed { Some(now) } else { None };
        meta.updated_unix = now;
        self.log_audit(&sess.user_id, "ops.task_toggle", id, &snap.outlet_id, now, &format!("done={}", snap.completed));
        HttpResponse::json("200 OK", json!({ "task": snap }))
    }

    fn oo_delete_task(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(t) = self.tools.ops_tasks.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TASK_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        self.tools.ops_tasks.remove(id);
        self.ops_outlets_ext.task_meta.remove(id);
        self.log_audit(&sess.user_id, "ops.task_delete", id, &t.outlet_id, now, &t.title);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn oo_tasks_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let (mut total, mut completed, mut pending, mut high_open) = (0usize, 0usize, 0usize, 0usize);
        for t in self.tools.ops_tasks.values() {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.outlet_id, &self.rbac_policy) { continue; }
            if oid.is_some_and(|x| t.outlet_id != x) { continue; }
            total += 1;
            if t.completed { completed += 1; }
            else {
                pending += 1;
                if self.ops_outlets_ext.task_meta.get(&t.id).is_some_and(|m| m.priority == "high") {
                    high_open += 1;
                }
            }
        }
        HttpResponse::json("200 OK", json!({
            "total": total, "completed": completed, "pending": pending, "high_priority_open": high_open
        }))
    }

    // ── #64 Outlets & Service Types (qr_secret redacted!) ────────────────────

    fn oo_list_outlets(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let outlets: Vec<Value> = self.outlets.values()
            .filter(|o| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.id, &self.rbac_policy))
            .map(|o| redact_outlet(o, self.outlet_capabilities.get(&o.id), self.ops_outlets_ext.outlet_presets.get(&o.id).map(String::as_str)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": outlets.len(), "outlets": outlets }))
    }

    fn oo_get_outlet(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let Some(o) = self.outlets.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({
            "outlet": redact_outlet(o, self.outlet_capabilities.get(id), self.ops_outlets_ext.outlet_presets.get(id).map(String::as_str))
        }))
    }

    fn oo_create_outlet(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        if self.outlets.contains_key(&id) || self.outlets.values().any(|o| o.code.eq_ignore_ascii_case(&code)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "OUTLET_EXISTS" }));
        }
        let mut caps = OutletCapabilities::default();
        let mut preset_name = None;
        if let Some(p_raw) = v.get("preset").and_then(Value::as_str) {
            let Some(preset) = parse_preset(p_raw) else {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SERVICE_PRESET" }));
            };
            caps.apply_preset(preset);
            preset_name = Some(preset.label().to_owned());
        }
        caps.online_payments_enabled = false; // Strict Pay-at-Outlet default
        let rec = OutletRecord {
            id: id.clone(), code, name,
            day_cutoff_minutes: v.get("day_cutoff_minutes").and_then(Value::as_u64).unwrap_or(u64::from(DEFAULT_DAY_CUTOFF_MINUTES)).min(360) as u16,
            lat: v.get("lat").and_then(Value::as_f64).unwrap_or(26.7606),
            lng: v.get("lng").and_then(Value::as_f64).unwrap_or(83.3732),
            geofence_radius_m: v.get("geofence_radius_m").and_then(Value::as_f64).unwrap_or(150.0).clamp(25.0, 500.0),
            polygon_vertices: vec![],
            qr_secret: format!("qr-{}", new_uuid_v7()),
            invoice_serial: 0,
        };
        if let Some(ref pn) = preset_name {
            self.ops_outlets_ext.outlet_presets.insert(id.clone(), pn.clone());
        }
        self.ops_outlets_ext.saved_capabilities.insert(id.clone(), caps.clone());
        self.outlet_capabilities.insert(id.clone(), caps.clone());
        self.menu_cache.insert(menu_cache_key(&id), 1);
        self.outlets.insert(id.clone(), rec.clone());
        self.log_audit(&sess.user_id, "outlet.create", &id, &id, now, &rec.name);
        HttpResponse::json("201 Created", json!({ "outlet": redact_outlet(&rec, Some(&caps), preset_name.as_deref()) }))
    }

    fn oo_update_outlet(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(o) = self.outlets.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        if let Some(name) = v.get("name").and_then(Value::as_str) {
            let trimmed = clean(name, 80);
            if !trimmed.is_empty() { o.name = trimmed; }
        }
        if let Some(dc) = v.get("day_cutoff_minutes").and_then(Value::as_u64) { o.day_cutoff_minutes = dc.min(360) as u16; }
        if let Some(lat) = v.get("lat").and_then(Value::as_f64) { o.lat = lat; }
        if let Some(lng) = v.get("lng").and_then(Value::as_f64) { o.lng = lng; }
        if let Some(r) = v.get("geofence_radius_m").and_then(Value::as_f64) { o.geofence_radius_m = r.clamp(25.0, 500.0); }
        let snap = o.clone();
        self.log_audit(&sess.user_id, "outlet.update", id, id, now, &snap.name);
        HttpResponse::json("200 OK", json!({
            "outlet": redact_outlet(&snap, self.outlet_capabilities.get(id), self.ops_outlets_ext.outlet_presets.get(id).map(String::as_str))
        }))
    }

    fn oo_put_caps(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        if !self.outlets.contains_key(id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let Ok(caps) = serde_json::from_slice::<OutletCapabilities>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_CAPABILITIES" }));
        };
        if caps.online_payments_enabled {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ONLINE_PAYMENTS_DISABLED_PAY_AT_OUTLET_ONLY" }));
        }
        self.outlet_capabilities.insert(id.to_owned(), caps.clone());
        self.ops_outlets_ext.saved_capabilities.insert(id.to_owned(), caps.clone());
        self.log_audit(&sess.user_id, "outlet.capabilities_update", id, id, now, "updated");
        HttpResponse::json("200 OK", json!({ "outlet_id": id, "capabilities": caps }))
    }

    fn oo_apply_preset(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        if !self.outlets.contains_key(id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(preset) = v.get("preset").and_then(Value::as_str).and_then(parse_preset) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SERVICE_PRESET" }));
        };
        let mut caps = OutletCapabilities::default();
        caps.apply_preset(preset);
        caps.online_payments_enabled = false;
        self.outlet_capabilities.insert(id.to_owned(), caps.clone());
        self.ops_outlets_ext.saved_capabilities.insert(id.to_owned(), caps.clone());
        self.ops_outlets_ext.outlet_presets.insert(id.to_owned(), preset.label().to_owned());
        self.log_audit(&sess.user_id, "outlet.preset_apply", id, id, now, preset.label());
        HttpResponse::json("200 OK", json!({ "outlet_id": id, "preset": preset.label(), "capabilities": caps }))
    }
}
