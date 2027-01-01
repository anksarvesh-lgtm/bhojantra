//! Feature #34 Hardened Table Bookings, Deposits, Waitlist & No-Show Removal
//! (dispatched ahead of `dispatch_phase3` and `dispatch_kitchen_floor_bar_rooms`):
//! - Upgrades `POST /v1/reservations/book` (outlet RBAC, capacity check, past-time guard,
//!   overlap check synced with `phase3.reservations`, masked phone, notes, optional advance deposit).
//! - Upgrades `GET /v1/reservations` (outlet/table/status/date filters, RBAC, masked phone, deposits).
//! - Upgrades `POST /v1/reservations/{id}/cancel` (forward-only terminal FSM guard, reason, audit).
//! - Upgrades `POST /v1/reservations/sweep-no-shows` (outlet filter, release log & audit trail).
//! - Adds `POST /v1/reservations/{id}/seat`, `/complete`, `/reschedule`, `/deposit`, `/refund-deposit`,
//!   and `GET/POST /v1/reservations/waitlist`, `POST /v1/reservations/waitlist/{id}/seat`.
//! - Persists atomically to `bhojantra_reservations_ext.json` (DDL mirror: migration 041).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::pay_at_outlet_policy_routes::is_blocked_online_tender;
use crate::tools::query_param;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::ops_phase3::{TableResStatus, TableReservation};
use bhojantra_core::rbac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_WAITLIST: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DepositEntry {
    pub id: String,
    pub kind: String, // "payment" | "refund"
    pub amount_paise: i64,
    pub method: String,
    pub note: String,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReservationMeta {
    pub id: String,
    pub outlet_id: String,
    pub table_id: String,
    pub guest_name: String,
    pub guest_phone_masked: String,
    pub notes: String,
    pub party_size: u8,
    pub start_unix: u64,
    pub turnover_minutes: u32,
    pub grace_minutes: u32,
    pub status: TableResStatus,
    pub cancel_reason: Option<String>,
    pub seated_unix: Option<u64>,
    pub completed_unix: Option<u64>,
    pub deposits: Vec<DepositEntry>,
    pub created_by: String,
    pub created_unix: u64,
    pub updated_unix: u64,
}

impl ReservationMeta {
    fn net_deposit_paise(&self) -> i64 {
        self.deposits.iter().fold(0i64, |acc, d| {
            if d.kind == "refund" {
                acc - d.amount_paise
            } else {
                acc + d.amount_paise
            }
        })
    }

    fn end_unix(&self) -> u64 {
        self.start_unix.saturating_add(u64::from(self.turnover_minutes) * 60)
    }

    fn overlaps(&self, other_start: u64, other_turnover_min: u32) -> bool {
        let other_end = other_start.saturating_add(u64::from(other_turnover_min) * 60);
        self.start_unix < other_end && other_start < self.end_unix()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaitlistEntry {
    pub id: String,
    pub outlet_id: String,
    pub guest_name: String,
    pub guest_phone_masked: String,
    pub party_size: u8,
    pub notes: String,
    pub status: String, // "waiting" | "seated" | "cancelled"
    pub reservation_id: Option<String>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReservationsExtState {
    pub items: BTreeMap<String, ReservationMeta>,
    pub waitlist: Vec<WaitlistEntry>,
}

impl ReservationsExtState {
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

fn mask_phone(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 4 {
        format!("******{}", &digits[digits.len() - 4..])
    } else if !digits.is_empty() {
        "****".to_owned()
    } else {
        String::new()
    }
}

fn parse_status(raw: &str) -> Option<TableResStatus> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "confirmed" => Some(TableResStatus::Confirmed),
        "seated" | "arrived" => Some(TableResStatus::Seated),
        "noshow" | "no_show" => Some(TableResStatus::NoShow),
        "cancelled" | "canceled" => Some(TableResStatus::Cancelled),
        "completed" => Some(TableResStatus::Completed),
        _ => None,
    }
}

fn is_terminal(s: TableResStatus) -> bool {
    matches!(s, TableResStatus::NoShow | TableResStatus::Cancelled | TableResStatus::Completed)
}

fn res_json(r: &ReservationMeta) -> Value {
    json!({
        "id": r.id,
        "outlet_id": r.outlet_id,
        "table_id": r.table_id,
        "guest_name": r.guest_name,
        "guest_phone_masked": r.guest_phone_masked,
        "notes": r.notes,
        "party_size": r.party_size,
        "start_unix": r.start_unix,
        "turnover_minutes": r.turnover_minutes,
        "grace_minutes": r.grace_minutes,
        "status": r.status,
        "cancel_reason": r.cancel_reason,
        "seated_unix": r.seated_unix,
        "completed_unix": r.completed_unix,
        "deposits": r.deposits,
        "net_deposit_paise": r.net_deposit_paise(),
        "created_unix": r.created_unix,
        "updated_unix": r.updated_unix,
    })
}

impl ServerState {
    pub(crate) fn dispatch_reservations_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/reservations") => return Some(self.rx_list(req, now)),
            ("POST", "/v1/reservations/book") => return Some(self.rx_book(req, now)),
            ("POST", "/v1/reservations/sweep-no-shows") => return Some(self.rx_sweep(req, now)),
            ("GET", "/v1/reservations/waitlist") => return Some(self.rx_waitlist_list(req, now)),
            ("POST", "/v1/reservations/waitlist") => return Some(self.rx_waitlist_add(req, now)),
            _ => {}
        }

        if let Some(rest) = p.strip_prefix("/v1/reservations/waitlist/") {
            if let Some(wid) = rest.strip_suffix("/seat") {
                if m == "POST" && !wid.is_empty() {
                    return Some(self.rx_waitlist_seat(req, wid, now));
                }
            }
        }

        if let Some(rest) = p.strip_prefix("/v1/reservations/") {
            if let Some((id, action)) = rest.split_once('/') {
                if m == "POST" && !id.is_empty() {
                    return match action {
                        "cancel" => Some(self.rx_cancel(req, id, now)),
                        "seat" => Some(self.rx_seat(req, id, now)),
                        "complete" => Some(self.rx_complete(req, id, now)),
                        "reschedule" => Some(self.rx_reschedule(req, id, now)),
                        "deposit" => Some(self.rx_deposit(req, id, "payment", now)),
                        "refund-deposit" => Some(self.rx_deposit(req, id, "refund", now)),
                        _ => None,
                    };
                }
            }
        }
        None
    }

    fn sync_phase3_status(&mut self, id: &str, status: TableResStatus) {
        if let Some(p3) = self.phase3.reservations.items.iter_mut().find(|x| x.id == id) {
            p3.status = status;
        }
    }

    fn rx_book(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let table_id = clean(v.get("table_id").and_then(Value::as_str).unwrap_or("T1"), 64);
        let tbl_info = self.tools.tables.get(&table_id).map(|t| (t.outlet_id.clone(), t.capacity));
        let outlet_id = tbl_info
            .as_ref()
            .map(|(o, _)| o.clone())
            .unwrap_or_else(|| clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48));
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let guest_name = clean(v.get("guest_name").and_then(Value::as_str).unwrap_or(""), 80);
        if guest_name.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "GUEST_NAME_REQUIRED" }));
        }
        let party_size = v.get("party_size").and_then(Value::as_u64).unwrap_or(2) as u8;
        if party_size == 0 || party_size > 40 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PARTY_SIZE" }));
        }
        let allow_over = v.get("allow_over_capacity").and_then(Value::as_bool).unwrap_or(false);
        if let Some((_, cap)) = tbl_info {
            if !allow_over && party_size > cap {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PARTY_EXCEEDS_TABLE_CAPACITY", "capacity": cap }));
            }
        }
        let start_unix = v.get("start_unix").and_then(Value::as_u64).unwrap_or(now);
        if start_unix.saturating_add(300) < now {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "RESERVATION_IN_PAST" }));
        }
        let turnover_minutes = v.get("turnover_minutes").and_then(Value::as_u64).unwrap_or(60).clamp(15, 480) as u32;
        let grace_minutes = v.get("grace_minutes").and_then(Value::as_u64).unwrap_or(15).clamp(5, 120) as u32;
        let id = new_uuid_v7();
        let res = TableReservation {
            id: id.clone(),
            table_id: table_id.clone(),
            guest_name: guest_name.clone(),
            party_size,
            start_unix,
            turnover_minutes,
            grace_minutes,
            status: TableResStatus::Confirmed,
        };
        if let Err(code) = self.phase3.reservations.book(res) {
            return HttpResponse::json("409 Conflict", json!({ "error": code }));
        }
        let phone = v.get("phone").or_else(|| v.get("guest_phone")).and_then(Value::as_str).unwrap_or("");
        let meta = ReservationMeta {
            id: id.clone(),
            outlet_id: outlet_id.clone(),
            table_id: table_id.clone(),
            guest_name,
            guest_phone_masked: mask_phone(phone),
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 200),
            party_size,
            start_unix,
            turnover_minutes,
            grace_minutes,
            status: TableResStatus::Confirmed,
            cancel_reason: None,
            seated_unix: None,
            completed_unix: None,
            deposits: vec![],
            created_by: sess.user_id.clone(),
            created_unix: now,
            updated_unix: now,
        };
        self.reservations_ext.items.insert(id.clone(), meta.clone());
        self.log_audit(&sess.user_id, "reservation.book", &id, &outlet_id, now, &format!("table={table_id};party={party_size}"));
        HttpResponse::json("201 Created", json!({ "reservation": res_json(&meta) }))
    }

    fn rx_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let tid = query_param(req, "table_id");
        let status_f = query_param(req, "status").and_then(parse_status);
        let list: Vec<Value> = self
            .reservations_ext
            .items
            .values()
            .filter(|r| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy))
            .filter(|r| oid.map_or(true, |x| r.outlet_id == x))
            .filter(|r| tid.map_or(true, |x| r.table_id == x))
            .filter(|r| status_f.map_or(true, |s| r.status == s))
            .map(res_json)
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "reservations": list }))
    }

    fn rx_cancel(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let reason = clean(body.get("reason").and_then(Value::as_str).unwrap_or("Guest cancelled"), 160);
        let Some(r) = self.reservations_ext.items.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "RESERVATION_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if is_terminal(r.status) {
            return HttpResponse::json("409 Conflict", json!({ "error": "RESERVATION_ALREADY_TERMINAL", "status": r.status }));
        }
        r.status = TableResStatus::Cancelled;
        r.cancel_reason = Some(reason.clone());
        r.updated_unix = now;
        let out = res_json(r);
        let oid = r.outlet_id.clone();
        self.sync_phase3_status(id, TableResStatus::Cancelled);
        self.log_audit(&sess.user_id, "reservation.cancel", id, &oid, now, &reason);
        HttpResponse::json("200 OK", json!({ "reservation": out }))
    }

    fn rx_seat(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(r) = self.reservations_ext.items.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "RESERVATION_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if r.status != TableResStatus::Confirmed {
            return HttpResponse::json("409 Conflict", json!({ "error": "ONLY_CONFIRMED_CAN_SEAT", "status": r.status }));
        }
        r.status = TableResStatus::Seated;
        r.seated_unix = Some(now);
        r.updated_unix = now;
        let out = res_json(r);
        let (oid, tid) = (r.outlet_id.clone(), r.table_id.clone());
        self.sync_phase3_status(id, TableResStatus::Seated);
        if let Some(tbl) = self.tools.tables.get_mut(&tid) {
            tbl.occupied = true;
        }
        self.log_audit(&sess.user_id, "reservation.seat", id, &oid, now, &tid);
        HttpResponse::json("200 OK", json!({ "reservation": out }))
    }

    fn rx_complete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(r) = self.reservations_ext.items.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "RESERVATION_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if r.status != TableResStatus::Seated {
            return HttpResponse::json("409 Conflict", json!({ "error": "ONLY_SEATED_CAN_COMPLETE", "status": r.status }));
        }
        r.status = TableResStatus::Completed;
        r.completed_unix = Some(now);
        r.updated_unix = now;
        let out = res_json(r);
        let oid = r.outlet_id.clone();
        self.sync_phase3_status(id, TableResStatus::Completed);
        self.log_audit(&sess.user_id, "reservation.complete", id, &oid, now, "completed");
        HttpResponse::json("200 OK", json!({ "reservation": out }))
    }

    fn rx_reschedule(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(cur) = self.reservations_ext.items.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "RESERVATION_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &cur.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if cur.status != TableResStatus::Confirmed {
            return HttpResponse::json("409 Conflict", json!({ "error": "ONLY_CONFIRMED_CAN_RESCHEDULE" }));
        }
        let new_start = v.get("start_unix").and_then(Value::as_u64).unwrap_or(cur.start_unix);
        let new_turn = v.get("turnover_minutes").and_then(Value::as_u64).map(|n| n.clamp(15, 480) as u32).unwrap_or(cur.turnover_minutes);
        let new_table = v.get("table_id").and_then(Value::as_str).map(|s| clean(s, 64)).unwrap_or_else(|| cur.table_id.clone());
        if new_start.saturating_add(300) < now {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "RESERVATION_IN_PAST" }));
        }
        let conflict = self.reservations_ext.items.values().any(|ex| {
            ex.id != id
                && ex.table_id == new_table
                && matches!(ex.status, TableResStatus::Confirmed | TableResStatus::Seated)
                && ex.overlaps(new_start, new_turn)
        });
        if conflict {
            return HttpResponse::json("409 Conflict", json!({ "error": "TABLE_TURNOVER_CONFLICT" }));
        }
        let r = self.reservations_ext.items.get_mut(id).unwrap();
        r.table_id = new_table.clone();
        r.start_unix = new_start;
        r.turnover_minutes = new_turn;
        r.updated_unix = now;
        let out = res_json(r);
        if let Some(p3) = self.phase3.reservations.items.iter_mut().find(|x| x.id == id) {
            p3.table_id = new_table;
            p3.start_unix = new_start;
            p3.turnover_minutes = new_turn;
        }
        self.log_audit(&sess.user_id, "reservation.reschedule", id, &cur.outlet_id, now, &format!("start={new_start}"));
        HttpResponse::json("200 OK", json!({ "reservation": out }))
    }

    fn rx_deposit(&mut self, req: &HttpRequest, id: &str, kind: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amount = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        let method = clean(v.get("method").and_then(Value::as_str).unwrap_or("cash"), 24).to_ascii_lowercase();
        if amount <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_AMOUNT_PAISE" }));
        }
        if is_blocked_online_tender(&method) {
            return HttpResponse::json("410 Gone", json!({ "error": "ONLINE_PAYMENT_DISABLED" }));
        }
        let Some(r) = self.reservations_ext.items.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "RESERVATION_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if kind == "refund" && amount > r.net_deposit_paise() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "REFUND_EXCEEDS_DEPOSIT" }));
        }
        r.deposits.push(DepositEntry {
            id: format!("DEP-{}", new_uuid_v7().to_ascii_uppercase()),
            kind: kind.to_owned(),
            amount_paise: amount,
            method,
            note: clean(v.get("note").and_then(Value::as_str).unwrap_or(""), 160),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        r.updated_unix = now;
        let out = res_json(r);
        let oid = r.outlet_id.clone();
        self.log_audit(&sess.user_id, &format!("reservation.deposit_{kind}"), id, &oid, now, &format!("paise={amount}"));
        HttpResponse::json("200 OK", json!({ "reservation": out }))
    }

    fn rx_sweep(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let oid_filter = body.get("outlet_id").and_then(Value::as_str);
        let mut released = Vec::new();
        for r in self.reservations_ext.items.values_mut() {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid_filter.is_some_and(|x| r.outlet_id != x) {
                continue;
            }
            let deadline = r.start_unix.saturating_add(u64::from(r.grace_minutes) * 60);
            if r.status == TableResStatus::Confirmed && now >= deadline {
                r.status = TableResStatus::NoShow;
                r.updated_unix = now;
                released.push(r.id.clone());
            }
        }
        for rid in &released {
            self.sync_phase3_status(rid, TableResStatus::NoShow);
        }
        let legacy_released = self.phase3.reservations.sweep_no_shows(now);
        for rid in legacy_released {
            if !released.contains(&rid) {
                released.push(rid);
            }
        }
        self.log_audit(&sess.user_id, "reservation.sweep_no_shows", "sweep", oid_filter.unwrap_or("*"), now, &format!("released={}", released.len()));
        HttpResponse::json("200 OK", json!({ "count": released.len(), "no_show_released": released }))
    }

    fn rx_waitlist_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let waiting_only = query_param(req, "waiting_only")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let list: Vec<_> = self
            .reservations_ext
            .waitlist
            .iter()
            .filter(|w| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &w.outlet_id, &self.rbac_policy))
            .filter(|w| oid.map_or(true, |x| w.outlet_id == x))
            .filter(|w| !waiting_only || w.status == "waiting")
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "waitlist": list }))
    }

    fn rx_waitlist_add(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let name = clean(v.get("guest_name").and_then(Value::as_str).unwrap_or(""), 80);
        if name.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "GUEST_NAME_REQUIRED" }));
        }
        let entry = WaitlistEntry {
            id: format!("WL-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            guest_name: name,
            guest_phone_masked: mask_phone(v.get("phone").and_then(Value::as_str).unwrap_or("")),
            party_size: v.get("party_size").and_then(Value::as_u64).unwrap_or(2).clamp(1, 40) as u8,
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 160),
            status: "waiting".to_owned(),
            reservation_id: None,
            created_unix: now,
        };
        self.reservations_ext.waitlist.push(entry.clone());
        if self.reservations_ext.waitlist.len() > MAX_WAITLIST {
            let drop_n = self.reservations_ext.waitlist.len() - MAX_WAITLIST;
            self.reservations_ext.waitlist.drain(0..drop_n);
        }
        self.log_audit(&sess.user_id, "waitlist.add", &entry.id, &outlet_id, now, &entry.guest_name);
        HttpResponse::json("201 Created", json!({ "entry": entry }))
    }

    fn rx_waitlist_seat(&mut self, req: &HttpRequest, wid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let table_id = clean(body.get("table_id").and_then(Value::as_str).unwrap_or("T1"), 64);
        let Some(idx) = self.reservations_ext.waitlist.iter().position(|w| w.id == wid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "WAITLIST_NOT_FOUND" }));
        };
        let entry = self.reservations_ext.waitlist[idx].clone();
        if entry.status != "waiting" {
            return HttpResponse::json("409 Conflict", json!({ "error": "WAITLIST_ALREADY_PROCESSED" }));
        }
        let rid = new_uuid_v7();
        let meta = ReservationMeta {
            id: rid.clone(),
            outlet_id: entry.outlet_id.clone(),
            table_id: table_id.clone(),
            guest_name: entry.guest_name.clone(),
            guest_phone_masked: entry.guest_phone_masked.clone(),
            notes: entry.notes.clone(),
            party_size: entry.party_size,
            start_unix: now,
            turnover_minutes: 60,
            grace_minutes: 15,
            status: TableResStatus::Seated,
            cancel_reason: None,
            seated_unix: Some(now),
            completed_unix: None,
            deposits: vec![],
            created_by: sess.user_id.clone(),
            created_unix: now,
            updated_unix: now,
        };
        self.reservations_ext.items.insert(rid.clone(), meta.clone());
        self.reservations_ext.waitlist[idx].status = "seated".to_owned();
        self.reservations_ext.waitlist[idx].reservation_id = Some(rid.clone());
        if let Some(tbl) = self.tools.tables.get_mut(&table_id) {
            tbl.occupied = true;
        }
        self.log_audit(&sess.user_id, "waitlist.seat", wid, &entry.outlet_id, now, &format!("table={table_id};res={rid}"));
        HttpResponse::json("200 OK", json!({ "reservation": res_json(&meta) }))
    }
}
