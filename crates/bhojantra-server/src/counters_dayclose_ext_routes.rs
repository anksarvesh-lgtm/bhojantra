//! Feature #26 Hardened Extra Billing Counters (Sub-POS) & Day-Close Preflight/Execute
//! (dispatched ahead of `dispatch_phase3` and `dispatch_billing_orders`):
//! - `GET  /v1/pos/registers`: lists all counters with variance & shift metadata.
//! - `POST /v1/pos/registers`: adds a new extra billing counter (sub-POS).
//! - `POST /v1/pos/registers/open`: opens/reopens a counter shift with `opening_float_paise`.
//! - `POST /v1/pos/registers/close`: blocks closing main while any sub-POS is open (`409`),
//!   records optional `counted_paise` + `note`, computes `variance_paise` (`exact|over|short`).
//! - `GET  /v1/pos/registers/summary`: live expected/counted/variance rollup across counters.
//! - Upgraded `GET/POST /v1/day-close/preflight`: checks open sub-POS, BOTH `Unpaid` &
//!   `BillIssued` orders, pending cash approvals, and optional `PreBillingChecklist`.
//! - `POST /v1/day-close/execute`: enforces zero blockers, closes main counter, writes
//!   immutable day-close Z-record (`GET /v1/day-close/history`).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, BillingState, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::ops_phase3::{can_close_main_register, PreBillingChecklist, RegisterSession};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RegisterShiftMeta {
    pub outlet_id: String,
    pub opening_float_paise: i64,
    pub cashier_id: Option<String>,
    pub opened_unix: Option<u64>,
    pub closed_by: Option<String>,
    pub closed_unix: Option<u64>,
    pub closing_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DayCloseRecord {
    pub id: String,
    pub outlet_id: String,
    pub business_date: String,
    pub counters_closed: usize,
    pub paid_orders_count: usize,
    pub paid_sales_paise: i64,
    pub total_expected_paise: i64,
    pub total_counted_paise: i64,
    pub total_variance_paise: i64,
    pub actor_id: String,
    pub note: String,
    pub closed_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CountersDayCloseExtState {
    pub register_meta: BTreeMap<String, RegisterShiftMeta>,
    pub day_closes: Vec<DayCloseRecord>,
}

impl CountersDayCloseExtState {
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
    raw.chars().filter(|c| !c.is_control() || *c == ' ').take(max_chars).collect::<String>().trim().to_owned()
}

fn variance_kind(variance: i64) -> &'static str {
    if variance == 0 { "exact" } else if variance > 0 { "over" } else { "short" }
}

impl ServerState {
    fn register_view(&self, r: &RegisterSession) -> Value {
        let meta = self.counters_ext.register_meta.get(&r.id).cloned().unwrap_or_default();
        let variance = r.counted_paise.saturating_sub(r.expected_paise);
        json!({
            "id": r.id,
            "label": r.label,
            "is_main": r.is_main,
            "open": r.open,
            "expected_paise": r.expected_paise,
            "counted_paise": r.counted_paise,
            "variance_paise": variance,
            "variance_kind": variance_kind(variance),
            "outlet_id": if meta.outlet_id.is_empty() { "out-main" } else { &meta.outlet_id },
            "opening_float_paise": meta.opening_float_paise,
            "cashier_id": meta.cashier_id,
            "opened_unix": meta.opened_unix,
            "closed_by": meta.closed_by,
            "closed_unix": meta.closed_unix,
            "closing_note": meta.closing_note,
        })
    }

    fn evaluate_day_close_blockers(&self, outlet_id: &str, checklist: Option<&PreBillingChecklist>) -> (Vec<String>, usize, usize, usize, Vec<&'static str>) {
        let open_sub_pos = match can_close_main_register(&self.phase3.registers) {
            Ok(()) => Vec::new(),
            Err(list) => list,
        };
        let unpaid_orders = self.orders.values()
            .filter(|o| o.outlet_id == outlet_id && o.lifecycle.billing == BillingState::Unpaid)
            .count();
        let bill_issued_orders = self.orders.values()
            .filter(|o| o.outlet_id == outlet_id && o.lifecycle.billing == BillingState::BillIssued)
            .count();
        let pending_cash = self.cash_entries.iter()
            .filter(|c| c.outlet_id == outlet_id && c.status == "pending")
            .count();
        let missing_checklist = checklist.map(|c| c.missing()).unwrap_or_default();
        (open_sub_pos, unpaid_orders, bill_issued_orders, pending_cash, missing_checklist)
    }

    pub(crate) fn dispatch_counters_dayclose_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/pos/registers") => self.cdc_list_registers(req, now),
            ("POST", "/v1/pos/registers") => self.cdc_create_register(req, now),
            ("POST", "/v1/pos/registers/open") => self.cdc_open_register(req, now),
            ("POST", "/v1/pos/registers/close") => self.cdc_close_register(req, now),
            ("GET", "/v1/pos/registers/summary") => self.cdc_register_summary(req, now),
            ("GET", "/v1/day-close/preflight") | ("POST", "/v1/day-close/preflight") => self.cdc_preflight(req, now),
            ("POST", "/v1/day-close/execute") => self.cdc_execute_day_close(req, now),
            ("GET", "/v1/day-close/history") => self.cdc_day_close_history(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn cdc_list_registers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let list: Vec<Value> = self.phase3.registers.iter().map(|r| self.register_view(r)).collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "registers": list }))
    }

    fn cdc_create_register(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let label = clean(v.get("label").and_then(Value::as_str).unwrap_or(""), 64);
        if label.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "REGISTER_LABEL_REQUIRED" }));
        }
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !self.outlets.contains_key(&outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let id = v.get("id").and_then(Value::as_str).map(|s| clean(s, 48)).filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("reg-{}", new_uuid_v7()));
        if self.phase3.registers.iter().any(|r| r.id == id || r.label.eq_ignore_ascii_case(&label)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "REGISTER_EXISTS" }));
        }
        let opening_float = v.get("opening_float_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let reg = RegisterSession {
            id: id.clone(),
            label: label.clone(),
            is_main: false, // Extra counters are always sub-POS counters
            open: true,
            expected_paise: opening_float,
            counted_paise: 0,
        };
        self.phase3.registers.push(reg.clone());
        self.counters_ext.register_meta.insert(id.clone(), RegisterShiftMeta {
            outlet_id: outlet_id.clone(),
            opening_float_paise: opening_float,
            cashier_id: Some(sess.user_id.clone()),
            opened_unix: Some(now),
            closed_by: None,
            closed_unix: None,
            closing_note: String::new(),
        });
        self.log_audit(&sess.user_id, "register.create", &id, &outlet_id, now, &label);
        HttpResponse::json("201 Created", json!({ "register": self.register_view(&reg) }))
    }

    fn cdc_open_register(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reg_id = v.get("register_id").and_then(Value::as_str).unwrap_or("");
        let opening_float = v.get("opening_float_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let Some(idx) = self.phase3.registers.iter().position(|r| r.id == reg_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "REGISTER_NOT_FOUND" }));
        };
        self.phase3.registers[idx].open = true;
        self.phase3.registers[idx].expected_paise = opening_float;
        self.phase3.registers[idx].counted_paise = 0;
        let meta = self.counters_ext.register_meta.entry(reg_id.to_owned()).or_default();
        meta.opening_float_paise = opening_float;
        meta.cashier_id = Some(sess.user_id.clone());
        meta.opened_unix = Some(now);
        meta.closed_by = None;
        meta.closed_unix = None;
        meta.closing_note.clear();
        let snap = self.phase3.registers[idx].clone();
        self.log_audit(&sess.user_id, "register.open", reg_id, "*", now, &format!("float={opening_float}"));
        HttpResponse::json("200 OK", json!({ "register": self.register_view(&snap) }))
    }

    fn cdc_close_register(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reg_id = v.get("register_id").and_then(Value::as_str).unwrap_or("");
        let Some(idx) = self.phase3.registers.iter().position(|r| r.id == reg_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "REGISTER_NOT_FOUND" }));
        };
        if self.phase3.registers[idx].is_main {
            if let Err(open_subs) = can_close_main_register(&self.phase3.registers) {
                return HttpResponse::json(
                    "409 Conflict",
                    json!({ "error": "SUB_POS_STILL_OPEN", "open_sub_pos": open_subs }),
                );
            }
        }
        if let Some(counted) = v.get("counted_paise").and_then(Value::as_i64) {
            if counted < 0 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_COUNT_INVALID" }));
            }
            self.phase3.registers[idx].counted_paise = counted;
        }
        let note = clean(v.get("note").and_then(Value::as_str).unwrap_or(""), 160);
        self.phase3.registers[idx].open = false;
        let expected = self.phase3.registers[idx].expected_paise;
        let counted = self.phase3.registers[idx].counted_paise;
        let variance = counted.saturating_sub(expected);
        let meta = self.counters_ext.register_meta.entry(reg_id.to_owned()).or_default();
        meta.closed_by = Some(sess.user_id.clone());
        meta.closed_unix = Some(now);
        meta.closing_note = note;
        let snap = self.phase3.registers[idx].clone();
        self.log_audit(&sess.user_id, "register.close", reg_id, "*", now, &format!("variance={variance}"));
        HttpResponse::json("200 OK", json!({ "register": self.register_view(&snap) }))
    }

    fn cdc_register_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let (mut open_count, mut open_sub_pos, mut exp_sum, mut cnt_sum) = (0usize, 0usize, 0i64, 0i64);
        for r in &self.phase3.registers {
            if r.open {
                open_count += 1;
                if !r.is_main { open_sub_pos += 1; }
            }
            exp_sum = exp_sum.saturating_add(r.expected_paise);
            cnt_sum = cnt_sum.saturating_add(r.counted_paise);
        }
        HttpResponse::json("200 OK", json!({
            "total_counters": self.phase3.registers.len(),
            "open_count": open_count,
            "open_sub_pos_count": open_sub_pos,
            "total_expected_paise": exp_sum,
            "total_counted_paise": cnt_sum,
            "total_variance_paise": cnt_sum.saturating_sub(exp_sum),
        }))
    }

    fn cdc_preflight(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let oid = query_param(req, "outlet_id").or_else(|| body.get("outlet_id").and_then(Value::as_str)).unwrap_or("out-main");
        let checklist: Option<PreBillingChecklist> = body.get("checklist").cloned().and_then(|c| serde_json::from_value(c).ok());
        let (open_sub_pos, unpaid, bill_issued, pending_cash, missing_chk) = self.evaluate_day_close_blockers(oid, checklist.as_ref());
        let ready = open_sub_pos.is_empty() && unpaid == 0 && bill_issued == 0 && pending_cash == 0 && missing_chk.is_empty();
        HttpResponse::json(
            if ready { "200 OK" } else { "409 Conflict" },
            json!({
                "outlet_id": oid,
                "ready_to_close": ready,
                "open_sub_pos": open_sub_pos,
                "unpaid_orders_count": unpaid,
                "bill_issued_orders_count": bill_issued,
                "pending_cash_entries_count": pending_cash,
                "missing_checklist_items": missing_chk,
                "error": if ready { Value::Null } else { json!("DAY_CLOSE_BLOCKED") },
            }),
        )
    }

    fn cdc_execute_day_close(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let oid = body.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        let checklist: Option<PreBillingChecklist> = body.get("checklist").cloned().and_then(|c| serde_json::from_value(c).ok());
        let (open_sub_pos, unpaid, bill_issued, pending_cash, missing_chk) = self.evaluate_day_close_blockers(&oid, checklist.as_ref());
        if !open_sub_pos.is_empty() || unpaid > 0 || bill_issued > 0 || pending_cash > 0 || !missing_chk.is_empty() {
            return HttpResponse::json(
                "409 Conflict",
                json!({
                    "error": "DAY_CLOSE_BLOCKED",
                    "open_sub_pos": open_sub_pos,
                    "unpaid_orders_count": unpaid,
                    "bill_issued_orders_count": bill_issued,
                    "pending_cash_entries_count": pending_cash,
                    "missing_checklist_items": missing_chk,
                }),
            );
        }
        for r in &mut self.phase3.registers {
            if r.is_main && r.open {
                r.open = false;
                let m = self.counters_ext.register_meta.entry(r.id.clone()).or_default();
                m.closed_by = Some(sess.user_id.clone());
                m.closed_unix = Some(now);
            }
        }
        let (mut paid_cnt, mut paid_sales) = (0usize, 0i64);
        for o in self.orders.values() {
            if o.outlet_id == oid && o.lifecycle.billing == BillingState::Paid {
                paid_cnt += 1;
                paid_sales = paid_sales.saturating_add(o.pricing.grand_total_paise);
            }
        }
        let exp_sum: i64 = self.phase3.registers.iter().map(|r| r.expected_paise).sum();
        let cnt_sum: i64 = self.phase3.registers.iter().map(|r| r.counted_paise).sum();
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let bdate = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string();
        let rec = DayCloseRecord {
            id: format!("DC-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: oid.clone(),
            business_date: bdate,
            counters_closed: self.phase3.registers.len(),
            paid_orders_count: paid_cnt,
            paid_sales_paise: paid_sales,
            total_expected_paise: exp_sum,
            total_counted_paise: cnt_sum,
            total_variance_paise: cnt_sum.saturating_sub(exp_sum),
            actor_id: sess.user_id.clone(),
            note: clean(body.get("note").and_then(Value::as_str).unwrap_or(""), 160),
            closed_unix: now,
        };
        self.counters_ext.day_closes.push(rec.clone());
        self.log_audit(&sess.user_id, "day_close.execute", &rec.id, &oid, now, &format!("sales={paid_sales};var={}", rec.total_variance_paise));
        HttpResponse::json("200 OK", json!({ "day_close": rec }))
    }

    fn cdc_day_close_history(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self.counters_ext.day_closes.iter().filter(|d| oid.map_or(true, |x| d.outlet_id == x)).collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "history": list }))
    }
}
