//! Feature #39 Hardened Low Stock & Expiry Alerts
//! (dispatched ahead of `dispatch_stock_suppliers` and `dispatch_tools`):
//! - Upgrades `GET /v1/inventory/alerts`:
//!   - Enforces outlet RBAC.
//!   - Stops false-positive expiry alerts on depleted (`stock_milli == 0`) items unless
//!     `?include_zero_stock=true`.
//!   - Scans `tools.ingredients`, FIFO GRN lots (`phase4.lot_inventory`), and low-stock bar bottles.
//!   - Adds `severity`, `value_at_risk_paise`, `days_to_expiry`, and active snooze filtering.
//! - Adds `GET /v1/inventory/alerts/summary`, `POST /v1/inventory/alerts/ack`,
//!   `GET/PUT/PATCH /v1/inventory/alerts/config/{outlet_id}`, and management-only
//!   `POST /v1/inventory/alerts/write-off-expired` (zeroes expired stock, records `waste`
//!   movement & posts balanced `Dr 5200 Wastage / Expiry Loss` / `Cr 1300 Inventory` journal).
//! - Persists atomically to `bhojantra_stock_alerts.json` (DDL mirror: migration 045).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param, JournalEntryRow, LedgerLineRow, StockMovementRow};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_WRITEOFFS: usize = 300;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertAckRecord {
    pub alert_key: String,
    pub outlet_id: String,
    pub ack_by: String,
    pub snooze_until_unix: u64,
    pub note: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpiryWriteoffRecord {
    pub id: String,
    pub outlet_id: String,
    pub ingredient_id: String,
    pub sku: String,
    pub qty_milli: i64,
    pub loss_paise: i64,
    pub expiry_date: String,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StockAlertsExtState {
    pub outlet_warn_days: BTreeMap<String, i64>,
    pub snoozed: BTreeMap<String, AlertAckRecord>,
    pub writeoffs: Vec<ExpiryWriteoffRecord>,
}

impl StockAlertsExtState {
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

    fn is_snoozed(&self, key: &str, now: u64) -> bool {
        self.snoozed.get(key).is_some_and(|a| a.snooze_until_unix > now)
    }

    fn warn_days_for(&self, outlet_id: Option<&str>) -> i64 {
        outlet_id
            .and_then(|o| self.outlet_warn_days.get(o).copied())
            .unwrap_or(7)
            .clamp(1, 90)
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

fn value_at_risk_paise(qty_milli: i64, unit_cost_paise: i64) -> i64 {
    if qty_milli <= 0 || unit_cost_paise <= 0 {
        return 0;
    }
    ((qty_milli as i128 * unit_cost_paise as i128) / 1_000) as i64
}

fn days_between(today_iso: &str, target_iso: &str) -> Option<i64> {
    let t = NaiveDate::parse_from_str(today_iso, "%Y-%m-%d").ok()?;
    let d = NaiveDate::parse_from_str(target_iso, "%Y-%m-%d").ok()?;
    Some((d - t).num_days())
}

impl ServerState {
    pub(crate) fn dispatch_stock_alerts_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/inventory/alerts") => return Some(self.sa_alerts(req, now)),
            ("GET", "/v1/inventory/alerts/summary") => return Some(self.sa_summary(req, now)),
            ("POST", "/v1/inventory/alerts/ack") => return Some(self.sa_ack(req, now)),
            ("POST", "/v1/inventory/alerts/write-off-expired") => {
                return Some(self.sa_write_off_expired(req, now));
            }
            _ => {}
        }

        if let Some(oid) = p.strip_prefix("/v1/inventory/alerts/config/") {
            if !oid.is_empty() && !oid.contains('/') {
                return match m {
                    "GET" => Some(self.sa_get_config(req, oid)),
                    "PUT" | "PATCH" => Some(self.sa_put_config(req, oid, now)),
                    _ => None,
                };
            }
        }
        None
    }

    fn compute_alerts_payload(
        &self,
        oid_filter: Option<&str>,
        warn_days: i64,
        include_zero: bool,
        include_snoozed: bool,
        role: bhojantra_core::models::Role,
        assigned_outlets: &[String],
        now: u64,
    ) -> Value {
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES)
            .format("%Y-%m-%d")
            .to_string();
        let warn_cutoff = business_date_ist(dt + Duration::days(warn_days), DEFAULT_DAY_CUTOFF_MINUTES)
            .format("%Y-%m-%d")
            .to_string();

        let mut low_stock = Vec::new();
        let mut expired = Vec::new();
        let mut expiring_soon = Vec::new();
        let mut out_of_stock_count = 0usize;
        let mut total_risk_paise = 0i64;

        for i in self.tools.ingredients.values() {
            if !rbac::can_access_outlet(role, assigned_outlets, &i.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid_filter.is_some_and(|x| i.outlet_id != x) {
                continue;
            }
            let risk = value_at_risk_paise(i.stock_milli, i.unit_cost_paise);
            if i.stock_milli <= i.alert_milli {
                let akey = format!("low:{}", i.id);
                if include_snoozed || !self.stock_alerts_ext.is_snoozed(&akey, now) {
                    if i.stock_milli <= 0 {
                        out_of_stock_count += 1;
                    }
                    let sev = if i.stock_milli <= 0 { "critical" } else { "warning" };
                    low_stock.push(json!({
                        "alert_key": akey, "id": i.id, "outlet_id": i.outlet_id, "sku": i.sku,
                        "name": i.name, "unit": i.unit, "stock_milli": i.stock_milli,
                        "alert_milli": i.alert_milli, "severity": sev,
                        "value_at_risk_paise": risk,
                    }));
                }
            }
            if !i.expiry_date.is_empty() && (include_zero || i.stock_milli > 0) {
                let d_left = days_between(&today, &i.expiry_date);
                if i.expiry_date < today {
                    let akey = format!("exp:{}", i.id);
                    if include_snoozed || !self.stock_alerts_ext.is_snoozed(&akey, now) {
                        total_risk_paise += risk;
                        expired.push(json!({
                            "alert_key": akey, "id": i.id, "outlet_id": i.outlet_id, "sku": i.sku,
                            "name": i.name, "batch_no": i.batch_no, "stock_milli": i.stock_milli,
                            "expiry_date": i.expiry_date, "days_to_expiry": d_left,
                            "severity": "critical", "value_at_risk_paise": risk,
                        }));
                    }
                } else if i.expiry_date <= warn_cutoff {
                    let akey = format!("soon:{}", i.id);
                    if include_snoozed || !self.stock_alerts_ext.is_snoozed(&akey, now) {
                        total_risk_paise += risk;
                        expiring_soon.push(json!({
                            "alert_key": akey, "id": i.id, "outlet_id": i.outlet_id, "sku": i.sku,
                            "name": i.name, "batch_no": i.batch_no, "stock_milli": i.stock_milli,
                            "expiry_date": i.expiry_date, "days_to_expiry": d_left,
                            "severity": "warning", "value_at_risk_paise": risk,
                        }));
                    }
                }
            }
        }

        // Also scan batch-level FIFO GRN lots in phase4.lot_inventory
        let mut expired_lots = Vec::new();
        let mut expiring_soon_lots = Vec::new();
        for lot in &self.phase4.lot_inventory.lots {
            if !include_zero && lot.qty_milli <= 0 {
                continue;
            }
            if lot.expiry_date.is_empty() {
                continue;
            }
            let risk = value_at_risk_paise(lot.qty_milli, lot.unit_cost_paise);
            let d_left = days_between(&today, &lot.expiry_date);
            if lot.expiry_date < today {
                let akey = format!("lot_exp:{}", lot.lot_id);
                if include_snoozed || !self.stock_alerts_ext.is_snoozed(&akey, now) {
                    total_risk_paise += risk;
                    expired_lots.push(json!({
                        "alert_key": akey, "lot_id": lot.lot_id, "sku": lot.sku,
                        "batch_no": lot.batch_no, "qty_milli": lot.qty_milli,
                        "expiry_date": lot.expiry_date, "days_to_expiry": d_left,
                        "severity": "critical", "value_at_risk_paise": risk,
                    }));
                }
            } else if lot.expiry_date <= warn_cutoff {
                let akey = format!("lot_soon:{}", lot.lot_id);
                if include_snoozed || !self.stock_alerts_ext.is_snoozed(&akey, now) {
                    total_risk_paise += risk;
                    expiring_soon_lots.push(json!({
                        "alert_key": akey, "lot_id": lot.lot_id, "sku": lot.sku,
                        "batch_no": lot.batch_no, "qty_milli": lot.qty_milli,
                        "expiry_date": lot.expiry_date, "days_to_expiry": d_left,
                        "severity": "warning", "value_at_risk_paise": risk,
                    }));
                }
            }
        }

        // Include low-stock bar bottles (integer mL)
        let mut bar_low_stock = Vec::new();
        for b in self.phase3.bar_bottles.values() {
            let b_oid = self
                .bar_ml_ext
                .meta
                .get(&b.sku)
                .map(|m| m.outlet_id.as_str())
                .unwrap_or("out-main");
            if !rbac::can_access_outlet(role, assigned_outlets, b_oid, &self.rbac_policy) {
                continue;
            }
            if oid_filter.is_some_and(|x| b_oid != x) || !b.needs_reorder() {
                continue;
            }
            let akey = format!("bar_low:{}", b.sku);
            if include_snoozed || !self.stock_alerts_ext.is_snoozed(&akey, now) {
                bar_low_stock.push(json!({
                    "alert_key": akey, "sku": b.sku, "name": b.name,
                    "outlet_id": b_oid, "stock_ml": b.stock_ml,
                    "reorder_ml": b.reorder_ml,
                    "severity": if b.stock_ml <= 0 { "critical" } else { "warning" },
                }));
            }
        }

        json!({
            "today_ist": today,
            "warn_days": warn_days,
            "out_of_stock_count": out_of_stock_count,
            "low_stock_count": low_stock.len(),
            "expired_count": expired.len(),
            "expiring_soon_count": expiring_soon.len(),
            "expired_lots_count": expired_lots.len(),
            "expiring_soon_lots_count": expiring_soon_lots.len(),
            "bar_low_stock_count": bar_low_stock.len(),
            "total_value_at_risk_paise": total_risk_paise,
            "low_stock": low_stock,
            "expired": expired,
            "expiring_soon": expiring_soon,
            "expired_lots": expired_lots,
            "expiring_soon_lots": expiring_soon_lots,
            "bar_low_stock": bar_low_stock,
        })
    }

    fn sa_alerts(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let warn_days = query_param(req, "warn_days")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or_else(|| self.stock_alerts_ext.warn_days_for(oid))
            .clamp(1, 90);
        let inc_zero = query_param(req, "include_zero_stock").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let inc_snoozed = query_param(req, "include_snoozed").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let payload = self.compute_alerts_payload(oid, warn_days, inc_zero, inc_snoozed, sess.role, &sess.assigned_outlets, now);
        HttpResponse::json("200 OK", payload)
    }

    fn sa_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let warn_days = self.stock_alerts_ext.warn_days_for(oid);
        let p = self.compute_alerts_payload(oid, warn_days, false, false, sess.role, &sess.assigned_outlets, now);
        HttpResponse::json("200 OK", json!({
            "warn_days": warn_days,
            "out_of_stock_count": p["out_of_stock_count"],
            "low_stock_count": p["low_stock_count"],
            "expired_count": p["expired_count"],
            "expiring_soon_count": p["expiring_soon_count"],
            "expired_lots_count": p["expired_lots_count"],
            "expiring_soon_lots_count": p["expiring_soon_lots_count"],
            "bar_low_stock_count": p["bar_low_stock_count"],
            "total_value_at_risk_paise": p["total_value_at_risk_paise"],
        }))
    }

    fn sa_ack(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let key = clean(v.get("alert_key").and_then(Value::as_str).unwrap_or(""), 96);
        if key.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ALERT_KEY_REQUIRED" }));
        }
        let snooze_hours = v.get("snooze_hours").and_then(Value::as_u64).unwrap_or(24).clamp(1, 168);
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let rec = AlertAckRecord {
            alert_key: key.clone(),
            outlet_id: outlet_id.clone(),
            ack_by: sess.user_id.clone(),
            snooze_until_unix: now.saturating_add(snooze_hours * 3_600),
            note: clean(v.get("note").and_then(Value::as_str).unwrap_or(""), 160),
            ts_unix: now,
        };
        self.stock_alerts_ext.snoozed.insert(key.clone(), rec.clone());
        self.log_audit(&sess.user_id, "inventory.alert_ack", &key, &outlet_id, now, &format!("snooze={snooze_hours}h"));
        HttpResponse::json("200 OK", json!({ "ack": rec }))
    }

    fn sa_get_config(&self, req: &HttpRequest, outlet_id: &str) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, Self::unix_now()) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        HttpResponse::json("200 OK", json!({ "outlet_id": outlet_id, "warn_days": self.stock_alerts_ext.warn_days_for(Some(outlet_id)) }))
    }

    fn sa_put_config(&mut self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        if !self.outlets.contains_key(outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let warn_days = v.get("warn_days").and_then(Value::as_i64).unwrap_or(7).clamp(1, 90);
        self.stock_alerts_ext.outlet_warn_days.insert(outlet_id.to_owned(), warn_days);
        self.log_audit(&sess.user_id, "inventory.alert_config", outlet_id, outlet_id, now, &format!("warn_days={warn_days}"));
        HttpResponse::json("200 OK", json!({ "outlet_id": outlet_id, "warn_days": warn_days }))
    }

    fn sa_write_off_expired(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let outlet_id = clean(body.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES)
            .format("%Y-%m-%d")
            .to_string();
        let mk = month_key_from_date(&today);
        if self.tools.is_period_locked(&outlet_id, &mk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }

        let target_ids: Vec<String> = self
            .tools
            .ingredients
            .values()
            .filter(|i| i.outlet_id == outlet_id && i.stock_milli > 0 && !i.expiry_date.is_empty() && i.expiry_date < today)
            .map(|i| i.id.clone())
            .collect();
        let mut total_loss = 0i64;
        let mut written_off = Vec::new();
        for iid in target_ids {
            let (sku, qty, cost, exp) = {
                let ing = self.tools.ingredients.get_mut(&iid).unwrap();
                let q = ing.stock_milli;
                ing.stock_milli = 0;
                (ing.sku.clone(), q, ing.unit_cost_paise, ing.expiry_date.clone())
            };
            let loss = value_at_risk_paise(qty, cost);
            total_loss += loss;
            let mid = self.tools.stock_movements.len() as u64 + 1;
            self.tools.stock_movements.push(StockMovementRow {
                id: mid,
                outlet_id: outlet_id.clone(),
                ingredient_id: iid.clone(),
                kind: "waste".to_owned(),
                qty_delta_milli: -qty,
                reason: format!("expired_writeoff:{exp}"),
                actor_id: sess.user_id.clone(),
                timestamp_unix: now,
            });
            let rec = ExpiryWriteoffRecord {
                id: format!("EWO-{}", new_uuid_v7().to_ascii_uppercase()),
                outlet_id: outlet_id.clone(),
                ingredient_id: iid.clone(),
                sku,
                qty_milli: qty,
                loss_paise: loss,
                expiry_date: exp,
                actor: sess.user_id.clone(),
                ts_unix: now,
            };
            written_off.push(rec.clone());
            self.stock_alerts_ext.writeoffs.push(rec);
        }
        if self.stock_alerts_ext.writeoffs.len() > MAX_WRITEOFFS {
            let drop_n = self.stock_alerts_ext.writeoffs.len() - MAX_WRITEOFFS;
            self.stock_alerts_ext.writeoffs.drain(0..drop_n);
        }
        if total_loss > 0 {
            let _ = self.tools.post_journal_entry(JournalEntryRow {
                id: new_uuid_v7(),
                outlet_id: outlet_id.clone(),
                month_key: mk,
                entry_date: today,
                reference: format!("EXPWO-{now}"),
                memo: "Expired inventory write-off".to_owned(),
                lines: vec![
                    LedgerLineRow { account_head: "5200 Wastage / Expiry Loss".into(), debit_paise: total_loss, credit_paise: 0 },
                    LedgerLineRow { account_head: "1300 Inventory".into(), debit_paise: 0, credit_paise: total_loss },
                ],
                actor_id: sess.user_id.clone(),
                created_unix: now,
            });
        }
        self.log_audit(&sess.user_id, "inventory.write_off_expired", &outlet_id, &outlet_id, now, &format!("items={};loss={total_loss}", written_off.len()));
        HttpResponse::json(
            "200 OK",
            json!({ "count": written_off.len(), "total_loss_paise": total_loss, "writeoffs": written_off }),
        )
    }
}
