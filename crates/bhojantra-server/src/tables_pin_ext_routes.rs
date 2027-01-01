//! Feature #32 Hardened Table Setup, Open/Close with Salted PIN & Turnovers
//! (dispatched ahead of `dispatch_phase3`, `dispatch_kitchen_floor_bar_rooms` and `dispatch_tools`):
//! - Fixes `seating_pin_hash` leak on `GET /v1/tables` and `GET /v1/tables/{id}` (redacted to `pin_set`).
//! - Removes hardcoded default PIN `"749281"` from `POST /v1/tables/{id}/open` (generates a fresh
//!   non-weak 6-digit PIN from UUIDv7 entropy when omitted, stores salted SHA-256 hash, syncs
//!   `phase3.seating_pins`, blocks already-occupied tables `409 TABLE_ALREADY_OCCUPIED`).
//! - Guards `POST /v1/tables/{id}/close` against closing tables with unpaid/open orders
//!   (`409 TABLE_HAS_UNPAID_ORDER` unless `force_override` + management role) and records turnover time.
//! - Enforces outlet RBAC, duplicate `(outlet_id, label)` check (`409`), and capacity bounds (1..=40).
//! - Adds `GET /v1/tables/overview` (derived live floor board), `GET /v1/tables/turnovers`,
//!   `POST /v1/tables/{id}/verify-pin` (5-attempt 15m lockout), and `POST /v1/tables/{id}/rotate-pin`.
//! - Persists atomically to `bhojantra_tables_pin.json` (DDL mirror: migration 039).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, TableRow};
use bhojantra_core::ledger_math::{new_uuid_v7, AcceptanceState, BillingState, KotState};
use bhojantra_core::math::is_weak_pin;
use bhojantra_core::ops_phase3::SeatingPinGuard;
use bhojantra_core::rbac;
use bhojantra_core::security::{ct_eq, hex_encode, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_TURNOVERS: usize = 500;
const PIN_MAX_ATTEMPTS: u32 = 5;
const PIN_LOCK_SECS: u64 = 15 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableSessionRecord {
    pub table_id: String,
    pub outlet_id: String,
    pub guest_count: u8,
    pub guest_name: String,
    pub opened_by: String,
    pub opened_unix: u64,
    pub ttl_hours: u64,
    pub pin_expires_unix: u64,
    pub failed_attempts: u32,
    pub locked_until_unix: u64,
    pub pin_salt: String,
    pub pin_hash_salted: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableTurnoverRecord {
    pub table_id: String,
    pub outlet_id: String,
    pub label: String,
    pub guest_count: u8,
    pub opened_unix: u64,
    pub closed_unix: u64,
    pub duration_minutes: u64,
    pub order_id: Option<String>,
    pub forced_close: bool,
    pub closed_by: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TablesPinExtState {
    pub sessions: BTreeMap<String, TableSessionRecord>,
    pub turnovers: Vec<TableTurnoverRecord>,
}

impl TablesPinExtState {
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

    fn record_turnover(&mut self, rec: TableTurnoverRecord) {
        self.turnovers.push(rec);
        if self.turnovers.len() > MAX_TURNOVERS {
            let drop_n = self.turnovers.len() - MAX_TURNOVERS;
            self.turnovers.drain(0..drop_n);
        }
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

fn salted_pin_hash(salt: &str, pin: &str) -> String {
    hex_encode(&sha256(format!("{salt}:{pin}").as_bytes()))
}

fn generate_non_weak_pin(table_id: &str, now: u64) -> String {
    for attempt in 0u64..16 {
        let seed = format!("{}:{table_id}:{now}:{attempt}", new_uuid_v7());
        let h = sha256(seed.as_bytes());
        let raw_num = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) % 900_000 + 100_000;
        let cand = format!("{raw_num:06}");
        if !is_weak_pin(&cand) {
            return cand;
        }
    }
    "482917".to_owned()
}

fn redact_table(t: &TableRow, sess: Option<&TableSessionRecord>, now: u64) -> Value {
    let pin_set = sess.is_some() || t.seating_pin_hash.is_some();
    let pin_expires = sess.map(|s| s.pin_expires_unix).or(t.pin_expires_unix);
    let pin_locked = sess.is_some_and(|s| s.locked_until_unix > now);
    let opened_unix = sess.map(|s| s.opened_unix);
    let elapsed_minutes = opened_unix.map(|o| now.saturating_sub(o) / 60).unwrap_or(0);
    json!({
        "id": t.id,
        "outlet_id": t.outlet_id,
        "label": t.label,
        "zone": t.zone,
        "capacity": t.capacity,
        "occupied": t.occupied,
        "active_order_id": t.active_order_id,
        "pin_set": pin_set,
        "pin_expires_unix": pin_expires,
        "pin_locked": pin_locked,
        "guest_count": sess.map_or(0, |s| s.guest_count),
        "guest_name": sess.map(|s| s.guest_name.as_str()).unwrap_or(""),
        "opened_unix": opened_unix,
        "elapsed_minutes": elapsed_minutes,
    })
}

impl ServerState {
    pub(crate) fn dispatch_tables_pin_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/tables") => return Some(self.tp_list_tables(req, now)),
            ("POST", "/v1/tables") => return Some(self.tp_create_table(req, now)),
            ("GET", "/v1/tables/overview") => return Some(self.tp_overview(req, now)),
            ("GET", "/v1/tables/turnovers") => return Some(self.tp_turnovers(req, now)),
            _ => {}
        }

        if let Some(rest) = p.strip_prefix("/v1/tables/") {
            if matches!(rest, "seating-pin" | "split-bill" | "overview" | "turnovers") {
                return None;
            }
            if let Some((id, action)) = rest.split_once('/') {
                if m == "POST" && !id.is_empty() {
                    return match action {
                        "open" => Some(self.tp_open_table(req, id, now)),
                        "close" => Some(self.tp_close_table(req, id, now)),
                        "verify-pin" => Some(self.tp_verify_pin(req, id, now)),
                        "rotate-pin" => Some(self.tp_rotate_pin(req, id, now)),
                        _ => None,
                    };
                }
            } else if !rest.is_empty() {
                return match m {
                    "GET" => Some(self.tp_get_table(req, rest, now)),
                    "DELETE" => Some(self.tp_delete_table(req, rest, now)),
                    _ => None,
                };
            }
        }
        None
    }

    fn tp_list_tables(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let zone = query_param(req, "zone").map(|z| z.to_ascii_lowercase());
        let occ = query_param(req, "occupied").and_then(|v| match v.to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        });
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let tables: Vec<Value> = self
            .tools
            .tables
            .values()
            .filter(|t| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.outlet_id, &self.rbac_policy))
            .filter(|t| oid.map_or(true, |x| t.outlet_id == x))
            .filter(|t| zone.as_deref().map_or(true, |z| t.zone.to_ascii_lowercase() == z))
            .filter(|t| occ.map_or(true, |b| t.occupied == b))
            .map(|t| redact_table(t, self.tables_pin_ext.sessions.get(&t.id), now))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": tables.len(), "tables": tables }))
    }

    fn tp_create_table(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if !self.outlets.contains_key(&outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let label = clean(v.get("label").and_then(Value::as_str).unwrap_or(""), 48);
        if label.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TABLE_LABEL_REQUIRED" }));
        }
        if self
            .tools
            .tables
            .values()
            .any(|t| t.outlet_id == outlet_id && t.label.eq_ignore_ascii_case(&label))
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_TABLE_LABEL" }));
        }
        let zone = clean(v.get("zone").and_then(Value::as_str).unwrap_or("Main"), 48);
        let capacity = v.get("capacity").and_then(Value::as_u64).unwrap_or(4).clamp(1, 40) as u8;
        let row = TableRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            label: label.clone(),
            zone,
            capacity,
            occupied: false,
            seating_pin_hash: None,
            pin_expires_unix: None,
            active_order_id: None,
        };
        self.tools.tables.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "table.create", &row.id, &outlet_id, now, &label);
        HttpResponse::json("201 Created", json!({ "table": redact_table(&row, None, now) }))
    }

    fn tp_get_table(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(t) = self.tools.tables.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let ord_state = t
            .active_order_id
            .as_deref()
            .and_then(|oid| self.orders.get(oid))
            .map(|o| json!({ "id": o.id, "billing": o.lifecycle.billing, "kot": o.lifecycle.kot, "grand_total_paise": o.pricing.grand_total_paise }));
        HttpResponse::json(
            "200 OK",
            json!({
                "table": redact_table(t, self.tables_pin_ext.sessions.get(id), now),
                "active_order": ord_state,
            }),
        )
    }

    fn tp_open_table(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some((outlet_id, occupied, capacity, label)) = self
            .tools
            .tables
            .get(id)
            .map(|t| (t.outlet_id.clone(), t.occupied, t.capacity, t.label.clone()))
        else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if occupied {
            return HttpResponse::json("409 Conflict", json!({ "error": "TABLE_ALREADY_OCCUPIED" }));
        }
        let requested_pin = v.get("pin").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let pin = match requested_pin {
            Some(p) => {
                if p.len() != 6 || !p.bytes().all(|b| b.is_ascii_digit()) || is_weak_pin(p) {
                    return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "WEAK_OR_INVALID_PIN" }));
                }
                p.to_owned()
            }
            None => generate_non_weak_pin(id, now),
        };
        let ttl_hours = v.get("ttl_hours").and_then(Value::as_u64).unwrap_or(4).clamp(1, 24);
        let guest_count = v
            .get("guest_count")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .clamp(1, u64::from(capacity.max(1))) as u8;
        let guest_name = clean(v.get("guest_name").and_then(Value::as_str).unwrap_or(""), 80);
        let expires = now.saturating_add(ttl_hours * 3_600);
        let salt = new_uuid_v7();
        let pin_hash_salted = salted_pin_hash(&salt, &pin);

        if let Ok(guard) = SeatingPinGuard::issue(&pin, now, ttl_hours) {
            self.phase3.seating_pins.insert(id.to_owned(), guard);
        }
        let session = TableSessionRecord {
            table_id: id.to_owned(),
            outlet_id: outlet_id.clone(),
            guest_count,
            guest_name,
            opened_by: sess.user_id.clone(),
            opened_unix: now,
            ttl_hours,
            pin_expires_unix: expires,
            failed_attempts: 0,
            locked_until_unix: 0,
            pin_salt: salt,
            pin_hash_salted,
        };
        self.tables_pin_ext.sessions.insert(id.to_owned(), session.clone());
        let tbl = self.tools.tables.get_mut(id).unwrap();
        tbl.occupied = true;
        // Keep unsalted hash cleared in tools DB; salted hash lives in tables_pin_ext.sessions
        tbl.seating_pin_hash = None;
        tbl.pin_expires_unix = Some(expires);
        let view = redact_table(tbl, Some(&session), now);
        self.log_audit(&sess.user_id, "table.open", id, &outlet_id, now, &format!("label={label};guests={guest_count}"));
        HttpResponse::json(
            "200 OK",
            json!({ "table": view, "issued_pin": pin, "expires_unix": expires }),
        )
    }

    fn tp_verify_pin(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let pin = v.get("pin").and_then(Value::as_str).unwrap_or("").trim();
        let Some(sess) = self.tables_pin_ext.sessions.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_SESSION_NOT_OPEN" }));
        };
        if sess.locked_until_unix > now {
            return HttpResponse::json("423 Locked", json!({ "error": "SEATING_PIN_LOCKED_15M", "locked_until_unix": sess.locked_until_unix }));
        }
        if now >= sess.pin_expires_unix {
            return HttpResponse::json("401 Unauthorized", json!({ "error": "SEATING_PIN_EXPIRED" }));
        }
        let cand_hash = salted_pin_hash(&sess.pin_salt, pin);
        if !ct_eq(cand_hash.as_bytes(), sess.pin_hash_salted.as_bytes()) {
            sess.failed_attempts = sess.failed_attempts.saturating_add(1);
            if sess.failed_attempts >= PIN_MAX_ATTEMPTS {
                sess.locked_until_unix = now.saturating_add(PIN_LOCK_SECS);
                sess.failed_attempts = 0;
                return HttpResponse::json("423 Locked", json!({ "error": "SEATING_PIN_LOCKED_15M" }));
            }
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_SEATING_PIN", "remaining_attempts": PIN_MAX_ATTEMPTS - sess.failed_attempts }));
        }
        sess.failed_attempts = 0;
        HttpResponse::json("200 OK", json!({ "verified": true, "table_id": id }))
    }

    fn tp_rotate_pin(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, user) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let Some((outlet_id, occupied)) = self.tools.tables.get(id).map(|t| (t.outlet_id.clone(), t.occupied)) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(user.role, &user.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if !occupied {
            return HttpResponse::json("409 Conflict", json!({ "error": "TABLE_NOT_OPEN" }));
        }
        let pin = match body.get("pin").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => {
                if p.len() != 6 || !p.bytes().all(|b| b.is_ascii_digit()) || is_weak_pin(p) {
                    return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "WEAK_OR_INVALID_PIN" }));
                }
                p.to_owned()
            }
            None => generate_non_weak_pin(id, now),
        };
        let ttl_hours = body.get("ttl_hours").and_then(Value::as_u64).unwrap_or(4).clamp(1, 24);
        let expires = now.saturating_add(ttl_hours * 3_600);
        let salt = new_uuid_v7();
        let hash = salted_pin_hash(&salt, &pin);
        if let Ok(g) = SeatingPinGuard::issue(&pin, now, ttl_hours) {
            self.phase3.seating_pins.insert(id.to_owned(), g);
        }
        let rec = self.tables_pin_ext.sessions.entry(id.to_owned()).or_insert_with(|| TableSessionRecord {
            table_id: id.to_owned(),
            outlet_id: outlet_id.clone(),
            guest_count: 1,
            guest_name: String::new(),
            opened_by: user.user_id.clone(),
            opened_unix: now,
            ttl_hours,
            pin_expires_unix: expires,
            failed_attempts: 0,
            locked_until_unix: 0,
            pin_salt: salt.clone(),
            pin_hash_salted: hash.clone(),
        });
        rec.pin_salt = salt;
        rec.pin_hash_salted = hash;
        rec.pin_expires_unix = expires;
        rec.failed_attempts = 0;
        rec.locked_until_unix = 0;
        if let Some(t) = self.tools.tables.get_mut(id) {
            t.pin_expires_unix = Some(expires);
            t.seating_pin_hash = None;
        }
        self.log_audit(&user.user_id, "table.rotate_pin", id, &outlet_id, now, "rotated");
        HttpResponse::json("200 OK", json!({ "table_id": id, "issued_pin": pin, "expires_unix": expires }))
    }

    fn tp_close_table(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, user) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let force = body.get("force_override").and_then(Value::as_bool).unwrap_or(false);
        let Some((outlet_id, label, active_ord)) = self
            .tools
            .tables
            .get(id)
            .map(|t| (t.outlet_id.clone(), t.label.clone(), t.active_order_id.clone()))
        else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(user.role, &user.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if let Some(oid) = active_ord.as_deref() {
            if let Some(o) = self.orders.get(oid) {
                let open_unpaid = matches!(o.lifecycle.billing, BillingState::Unpaid | BillingState::BillIssued)
                    && !matches!(o.lifecycle.acceptance, AcceptanceState::Rejected | AcceptanceState::Cancelled);
                if open_unpaid && !(force && user.role.can_approve_cash()) {
                    return HttpResponse::json(
                        "409 Conflict",
                        json!({ "error": "TABLE_HAS_UNPAID_ORDER", "order_id": oid, "billing": o.lifecycle.billing }),
                    );
                }
            }
        }
        let session = self.tables_pin_ext.sessions.remove(id);
        self.phase3.seating_pins.remove(id);
        if let Some(s) = session {
            let dur = now.saturating_sub(s.opened_unix) / 60;
            self.tables_pin_ext.record_turnover(TableTurnoverRecord {
                table_id: id.to_owned(),
                outlet_id: outlet_id.clone(),
                label: label.clone(),
                guest_count: s.guest_count,
                opened_unix: s.opened_unix,
                closed_unix: now,
                duration_minutes: dur,
                order_id: active_ord.clone(),
                forced_close: force,
                closed_by: user.user_id.clone(),
            });
        }
        let tbl = self.tools.tables.get_mut(id).unwrap();
        tbl.occupied = false;
        tbl.seating_pin_hash = None;
        tbl.pin_expires_unix = None;
        tbl.active_order_id = None;
        let view = redact_table(tbl, None, now);
        self.log_audit(&user.user_id, "table.close", id, &outlet_id, now, if force { "forced" } else { "closed" });
        HttpResponse::json("200 OK", json!({ "table": view }))
    }

    fn tp_delete_table(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, user) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(t) = self.tools.tables.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(user.role, &user.assigned_outlets, &t.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if t.occupied || t.active_order_id.is_some() {
            return HttpResponse::json("409 Conflict", json!({ "error": "TABLE_OCCUPIED" }));
        }
        let oid = t.outlet_id.clone();
        self.tools.tables.remove(id);
        self.tables_pin_ext.sessions.remove(id);
        self.phase3.seating_pins.remove(id);
        self.log_audit(&user.user_id, "table.delete", id, &oid, now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn tp_overview(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, user) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let mut by_state: BTreeMap<&'static str, usize> = BTreeMap::new();
        let mut total_cap = 0usize;
        let mut rows = Vec::new();
        for t in self.tools.tables.values() {
            if !rbac::can_access_outlet(user.role, &user.assigned_outlets, &t.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid.is_some_and(|x| t.outlet_id != x) {
                continue;
            }
            total_cap += usize::from(t.capacity);
            let sess = self.tables_pin_ext.sessions.get(&t.id);
            let ord = t.active_order_id.as_deref().and_then(|x| self.orders.get(x));
            let state = match ord {
                Some(o) if o.lifecycle.billing == BillingState::BillIssued => "bill_issued",
                Some(o) if o.lifecycle.billing == BillingState::Paid => "settled_recently",
                Some(o) if matches!(o.lifecycle.kot, KotState::Sent | KotState::Preparing | KotState::Ready) => "cooking",
                Some(_) => "ordering",
                None if t.occupied => "seated",
                None => "free",
            };
            *by_state.entry(state).or_insert(0) += 1;
            let mut v = redact_table(t, sess, now);
            v["state"] = Value::String(state.to_owned());
            v["bill_total_paise"] = json!(ord.map_or(0, |o| o.pricing.grand_total_paise));
            rows.push(v);
        }
        let turn_list: Vec<_> = self
            .tables_pin_ext
            .turnovers
            .iter()
            .filter(|r| oid.map_or(true, |x| r.outlet_id == x))
            .collect();
        let avg_turn_min = if turn_list.is_empty() {
            0
        } else {
            turn_list.iter().map(|r| r.duration_minutes).sum::<u64>() / turn_list.len() as u64
        };
        HttpResponse::json(
            "200 OK",
            json!({
                "table_count": rows.len(),
                "total_capacity": total_cap,
                "avg_turnover_minutes": avg_turn_min,
                "state_counts": by_state,
                "tables": rows,
            }),
        )
    }

    fn tp_turnovers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, user) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self
            .tables_pin_ext
            .turnovers
            .iter()
            .filter(|r| rbac::can_access_outlet(user.role, &user.assigned_outlets, &r.outlet_id, &self.rbac_policy))
            .filter(|r| oid.map_or(true, |x| r.outlet_id == x))
            .collect();
        let avg = if list.is_empty() {
            0
        } else {
            list.iter().map(|r| r.duration_minutes).sum::<u64>() / list.len() as u64
        };
        HttpResponse::json("200 OK", json!({ "count": list.len(), "avg_turnover_minutes": avg, "turnovers": list }))
    }
}
