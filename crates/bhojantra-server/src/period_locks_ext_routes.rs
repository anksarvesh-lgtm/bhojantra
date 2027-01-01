//! Feature #48 Hardened Accounting Period Locks (Locking Closed Months)
//! (dispatched ahead of `dispatch_double_entry_ext`, `dispatch_accounts_franchise`, and `dispatch_finance`):
//! - Enforces `YYYY-MM` validation (`01..=12`), outlet RBAC, duplicate-lock guard (`409 ALREADY_LOCKED`),
//!   and future-period guard (`422 CANNOT_LOCK_FUTURE_PERIOD` unless `allow_future: true`).
//! - Global lock support (`outlet_id: "*"`) honored by `ToolsDb::is_period_locked`.
//! - Adds `GET /v1/finance/period-locks/preflight` (pending expenses, pending cash entries,
//!   open registers, imbalanced journals, open orders for the month; optional `enforce_preflight: true`
//!   on `POST /v1/finance/period-locks`).
//! - Adds `GET /v1/finance/period-locks/check?outlet_id=&month_key=` (or `date=YYYY-MM-DD`).
//! - Adds append-only `GET /v1/finance/period-locks/history` capturing lock/unlock actor, reason,
//!   and frozen trial-balance debit/credit snapshot at close time.
//! - Preserves `POST /v1/finance/period-locks/unlock` (`400` on reason < 5 chars, Founder/Owner only, audited).
//! - Persists lock events & notes atomically to `bhojantra_period_locks_ext.json`
//!   (`tools.period_locks` persists atomically to `bhojantra_tools_db.json`; DDL mirror: migration 054).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param, PeriodLockRow};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, BillingState, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeriodLockEvent {
    pub id: String,
    pub outlet_id: String,
    pub month_key: String,
    pub action: String, // "locked" | "unlocked"
    pub actor_id: String,
    pub reason: String,
    pub snapshot_dr_paise: i64,
    pub snapshot_cr_paise: i64,
    pub snapshot_entry_count: usize,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PeriodLocksExtState {
    pub notes: BTreeMap<String, String>, // "{outlet_id}:{month_key}" -> notes
    pub events: Vec<PeriodLockEvent>,
}

impl PeriodLocksExtState {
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

fn is_valid_month_key(mk: &str) -> bool {
    let bytes = mk.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return false;
    }
    let Ok(year) = mk[0..4].parse::<u32>() else { return false; };
    let Ok(month) = mk[5..7].parse::<u32>() else { return false; };
    (2000..=2100).contains(&year) && (1..=12).contains(&month)
}

impl ServerState {
    pub(crate) fn dispatch_period_locks_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/finance/period-locks") => self.pl_list(req, now),
            ("POST", "/v1/finance/period-locks") => self.pl_lock(req, now),
            ("POST", "/v1/finance/period-locks/unlock") => self.pl_unlock(req, now),
            ("GET", "/v1/finance/period-locks/preflight") => self.pl_preflight_route(req, now),
            ("GET", "/v1/finance/period-locks/check") => self.pl_check(req, now),
            ("GET", "/v1/finance/period-locks/history") => self.pl_history(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn compute_lock_preflight(&self, outlet_id: &str, month_key: &str) -> (Value, bool, i64, i64, usize) {
        let match_outlet = |oid: &str| outlet_id == "*" || oid == outlet_id;
        let pending_expenses = self.expenses.expenses.values()
            .filter(|e| match_outlet(&e.outlet_id) && e.expense_date.starts_with(month_key) && e.status == "pending")
            .count();
        let pending_cash = self.cash_entries.iter()
            .filter(|c| match_outlet(&c.outlet_id) && c.status == "pending")
            .count();
        let open_registers = self.phase3.registers.iter()
            .filter(|r| r.open)
            .count();
        let open_orders = self.orders.values()
            .filter(|o| {
                match_outlet(&o.outlet_id)
                    && o.business_date.starts_with(month_key)
                    && matches!(o.lifecycle.billing, BillingState::Unpaid | BillingState::BillIssued)
            })
            .count();
        let mut dr_sum = 0i64;
        let mut cr_sum = 0i64;
        let mut entry_count = 0usize;
        let mut imbalanced_journals = 0usize;
        for j in &self.tools.journal {
            if !match_outlet(&j.outlet_id) || j.month_key != month_key {
                continue;
            }
            entry_count += 1;
            let dr: i64 = j.lines.iter().map(|l| l.debit_paise).sum();
            let cr: i64 = j.lines.iter().map(|l| l.credit_paise).sum();
            dr_sum += dr;
            cr_sum += cr;
            if dr != cr {
                imbalanced_journals += 1;
            }
        }
        let ready = pending_expenses == 0
            && pending_cash == 0
            && open_registers == 0
            && open_orders == 0
            && imbalanced_journals == 0;
        let summary = json!({
            "outlet_id": outlet_id,
            "month_key": month_key,
            "pending_expenses": pending_expenses,
            "pending_cash_entries": pending_cash,
            "open_registers": open_registers,
            "open_orders": open_orders,
            "imbalanced_journals": imbalanced_journals,
            "journal_entry_count": entry_count,
            "snapshot_debit_paise": dr_sum,
            "snapshot_credit_paise": cr_sum,
            "ready_to_lock": ready,
        });
        (summary, ready, dr_sum, cr_sum, entry_count)
    }

    fn pl_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let mk = query_param(req, "month_key");
        if let Some(o) = oid {
            if o != "*" && !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let locks: Vec<Value> = self.tools.period_locks.iter()
            .filter(|(_, r)| r.outlet_id == "*" || rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy))
            .filter(|(_, r)| oid.map_or(true, |x| r.outlet_id == x))
            .filter(|(_, r)| mk.map_or(true, |m| r.month_key == m))
            .map(|(k, r)| {
                let mut v = serde_json::to_value(r).unwrap_or(Value::Null);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("key".into(), json!(k));
                    obj.insert("notes".into(), json!(self.period_locks_ext.notes.get(k).map(String::as_str).unwrap_or("")));
                }
                v
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": locks.len(), "locks": locks }))
    }

    fn pl_lock(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_lock_period() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PERIOD_LOCK_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if outlet_id == "*" {
            if !sess.role.is_global_access() {
                return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
            }
        } else if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let month_key = clean(v.get("month_key").and_then(Value::as_str).unwrap_or(""), 7);
        if !is_valid_month_key(&month_key) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MONTH_KEY" }));
        }
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string();
        let cur_mk = month_key_from_date(&today);
        let allow_future = v.get("allow_future").and_then(Value::as_bool).unwrap_or(false);
        if month_key > cur_mk && !allow_future {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CANNOT_LOCK_FUTURE_PERIOD", "current_month": cur_mk }));
        }
        let key = format!("{outlet_id}:{month_key}");
        if self.tools.period_locks.contains_key(&key) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_LOCKED", "key": key }));
        }
        let (preflight, ready, dr_sum, cr_sum, entry_count) = self.compute_lock_preflight(&outlet_id, &month_key);
        let enforce_preflight = v.get("enforce_preflight").and_then(Value::as_bool).unwrap_or(false);
        if enforce_preflight && !ready {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_PREFLIGHT_BLOCKED", "preflight": preflight }));
        }
        let notes = clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 240);
        let row = PeriodLockRow {
            outlet_id: outlet_id.clone(),
            month_key: month_key.clone(),
            locked_by: sess.user_id.clone(),
            locked_unix: now,
        };
        self.tools.period_locks.insert(key.clone(), row.clone());
        if !notes.is_empty() {
            self.period_locks_ext.notes.insert(key, notes.clone());
        }
        self.period_locks_ext.events.push(PeriodLockEvent {
            id: format!("PLE-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            month_key: month_key.clone(),
            action: "locked".to_owned(),
            actor_id: sess.user_id.clone(),
            reason: if notes.is_empty() { "month closed".to_owned() } else { notes },
            snapshot_dr_paise: dr_sum,
            snapshot_cr_paise: cr_sum,
            snapshot_entry_count: entry_count,
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "finance.period_lock", &month_key, &outlet_id, now, &format!("dr={dr_sum};cr={cr_sum};entries={entry_count}"));
        HttpResponse::json("201 Created", json!({ "lock": row, "preflight": preflight }))
    }

    fn pl_unlock(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let month_key = clean(v.get("month_key").and_then(Value::as_str).unwrap_or(""), 7);
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or(""), 240);
        if reason.len() < 5 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "UNLOCK_REASON_REQUIRED" }));
        }
        if !is_valid_month_key(&month_key) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MONTH_KEY" }));
        }
        let key = format!("{outlet_id}:{month_key}");
        if self.tools.period_locks.remove(&key).is_none() {
            return HttpResponse::json("404 Not Found", json!({ "error": "PERIOD_LOCK_NOT_FOUND" }));
        }
        self.period_locks_ext.notes.remove(&key);
        let (_, _, dr_sum, cr_sum, entry_count) = self.compute_lock_preflight(&outlet_id, &month_key);
        self.period_locks_ext.events.push(PeriodLockEvent {
            id: format!("PLE-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            month_key: month_key.clone(),
            action: "unlocked".to_owned(),
            actor_id: sess.user_id.clone(),
            reason: reason.clone(),
            snapshot_dr_paise: dr_sum,
            snapshot_cr_paise: cr_sum,
            snapshot_entry_count: entry_count,
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "finance.period_unlock", &month_key, &outlet_id, now, &reason);
        HttpResponse::json("200 OK", json!({ "unlocked": key, "reason": reason }))
    }

    fn pl_preflight_route(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let outlet_id = query_param(req, "outlet_id").unwrap_or("out-main");
        if outlet_id == "*" {
            if !sess.role.is_global_access() {
                return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
            }
        } else if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string();
        let mk = query_param(req, "month_key").unwrap_or_else(|| &today[0..7]);
        if !is_valid_month_key(mk) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MONTH_KEY" }));
        }
        let (preflight, _, _, _, _) = self.compute_lock_preflight(outlet_id, mk);
        HttpResponse::json("200 OK", preflight)
    }

    fn pl_check(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let outlet_id = query_param(req, "outlet_id").unwrap_or("out-main");
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let mk = if let Some(d) = query_param(req, "date") {
            month_key_from_date(d)
        } else {
            query_param(req, "month_key").unwrap_or("").to_owned()
        };
        if !is_valid_month_key(&mk) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MONTH_KEY" }));
        }
        let locked = self.tools.is_period_locked(outlet_id, &mk);
        let scope = if self.tools.period_locks.contains_key(&format!("*:{mk}")) {
            "global"
        } else if locked {
            "outlet"
        } else {
            "none"
        };
        HttpResponse::json("200 OK", json!({
            "outlet_id": outlet_id,
            "month_key": mk,
            "locked": locked,
            "scope": scope,
        }))
    }

    fn pl_history(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let mk = query_param(req, "month_key");
        if let Some(o) = oid {
            if o != "*" && !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let events: Vec<&PeriodLockEvent> = self.period_locks_ext.events.iter()
            .filter(|e| e.outlet_id == "*" || rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &e.outlet_id, &self.rbac_policy))
            .filter(|e| oid.map_or(true, |x| e.outlet_id == x))
            .filter(|e| mk.map_or(true, |m| e.month_key == m))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": events.len(), "events": events }))
    }
}
