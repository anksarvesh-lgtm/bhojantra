//! Feature #46 Hardened Electricity, Gas & Water Utility Meter Readings
//! (dispatched ahead of `dispatch_phase4` and `dispatch_stock_suppliers`):
//! - Rejects duplicate `(outlet_id, business_date)` readings (`409`), negative opening meters
//!   or negative tariffs (`422`), invalid `YYYY-MM-DD` dates (`422`), and meter rollbacks below
//!   the prior reading (`422 METER_CONTINUITY_BROKEN` unless `allow_meter_reset: true`).
//! - Adds per-outlet default tariff config & spike-threshold settings (`GET/PUT /v1/erp/utilities/tariffs/{outlet_id}`),
//!   full CRUD (`GET/PATCH/DELETE /v1/erp/utilities/readings/{id}`), journal-first idempotent
//!   accrual posting (`Dr 5400 Utilities Expense / Cr 2100 Accrued Utilities Payable`),
//!   and consumption/cost analytics with spike detection (`GET /v1/erp/utilities/summary`).
//! - Persists tariffs and reading metadata atomically to `bhojantra_utilities_ext.json`
//!   (base `phase4.utilities` remains in-memory; DDL mirror: migration 052).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param, JournalEntryRow, LedgerLineRow};
use bhojantra_core::erp_phase4::UtilityReading;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::rbac;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UtilityTariffProfile {
    pub outlet_id: String,
    pub elec_tariff_paise_per_kwh: i64,
    pub gas_tariff_paise_per_kg: i64,
    pub water_tariff_paise_per_kl: i64,
    pub spike_pct_bps: i64, // e.g., 15_000 = 150% of rolling average
    pub updated_by: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UtilityReadingMeta {
    pub id: String,
    pub outlet_id: String,
    pub business_date: String,
    pub notes: String,
    pub meter_reset: bool,
    pub continuity_warnings: Vec<String>,
    pub spike_alert: bool,
    pub journal_posted: bool,
    pub journal_id: Option<String>,
    pub recorded_by: String,
    pub ts_unix: u64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UtilitiesExtState {
    pub tariffs: BTreeMap<String, UtilityTariffProfile>,
    pub meta: BTreeMap<String, UtilityReadingMeta>,
}

impl UtilitiesExtState {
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

fn reading_id(outlet_id: &str, business_date: &str) -> String {
    format!("UTIL-{outlet_id}-{business_date}")
}

fn is_valid_iso_date(s: &str) -> bool {
    s.len() == 10 && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn validate_reading(rd: &UtilityReading) -> Result<(), &'static str> {
    if rd.outlet_id.trim().is_empty() {
        return Err("OUTLET_ID_REQUIRED");
    }
    if !is_valid_iso_date(&rd.business_date) {
        return Err("INVALID_BUSINESS_DATE");
    }
    if rd.elec_open_kwh_x10 < 0
        || rd.elec_close_kwh_x10 < 0
        || rd.gas_open_kg_x10 < 0
        || rd.gas_close_kg_x10 < 0
        || rd.water_open_kl_x10 < 0
        || rd.water_close_kl_x10 < 0
    {
        return Err("NEGATIVE_METER_READING");
    }
    if rd.elec_tariff_paise_per_kwh < 0
        || rd.gas_tariff_paise_per_kg < 0
        || rd.water_tariff_paise_per_kl < 0
    {
        return Err("NEGATIVE_TARIFF");
    }
    if rd.elec_close_kwh_x10 < rd.elec_open_kwh_x10
        || rd.gas_close_kg_x10 < rd.gas_open_kg_x10
        || rd.water_close_kl_x10 < rd.water_open_kl_x10
    {
        return Err("CLOSING_METER_BELOW_OPENING");
    }
    let _ = rd.total_cost_paise()?;
    Ok(())
}

fn reading_json(rd: &UtilityReading, meta: Option<&UtilityReadingMeta>) -> Value {
    let id = reading_id(&rd.outlet_id, &rd.business_date);
    json!({
        "id": id,
        "outlet_id": rd.outlet_id,
        "business_date": rd.business_date,
        "elec_open_kwh_x10": rd.elec_open_kwh_x10,
        "elec_close_kwh_x10": rd.elec_close_kwh_x10,
        "elec_used_kwh_x10": rd.elec_close_kwh_x10 - rd.elec_open_kwh_x10,
        "elec_tariff_paise_per_kwh": rd.elec_tariff_paise_per_kwh,
        "gas_open_kg_x10": rd.gas_open_kg_x10,
        "gas_close_kg_x10": rd.gas_close_kg_x10,
        "gas_used_kg_x10": rd.gas_close_kg_x10 - rd.gas_open_kg_x10,
        "gas_tariff_paise_per_kg": rd.gas_tariff_paise_per_kg,
        "water_open_kl_x10": rd.water_open_kl_x10,
        "water_close_kl_x10": rd.water_close_kl_x10,
        "water_used_kl_x10": rd.water_close_kl_x10 - rd.water_open_kl_x10,
        "water_tariff_paise_per_kl": rd.water_tariff_paise_per_kl,
        "total_cost_paise": rd.total_cost_paise().unwrap_or(0),
        "breakdown_paise": rd.breakdown_paise().ok(),
        "notes": meta.map(|m| m.notes.as_str()).unwrap_or(""),
        "meter_reset": meta.is_some_and(|m| m.meter_reset),
        "continuity_warnings": meta.map(|m| m.continuity_warnings.as_slice()).unwrap_or(&[]),
        "spike_alert": meta.is_some_and(|m| m.spike_alert),
        "journal_posted": meta.is_some_and(|m| m.journal_posted),
        "journal_id": meta.and_then(|m| m.journal_id.as_deref()),
        "recorded_by": meta.map(|m| m.recorded_by.as_str()).unwrap_or(""),
        "ts_unix": meta.map(|m| m.ts_unix).unwrap_or(0),
    })
}

impl ServerState {
    pub(crate) fn dispatch_utilities_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("POST", "/v1/erp/utilities/reading") => return Some(self.ux_record(req, now)),
            ("GET", "/v1/erp/utilities/readings") => return Some(self.ux_list(req, now)),
            ("GET", "/v1/erp/utilities/summary") => return Some(self.ux_summary(req, now)),
            _ => {}
        }
        if let Some(outlet_id) = p.strip_prefix("/v1/erp/utilities/tariffs/") {
            if !outlet_id.is_empty() && !outlet_id.contains('/') {
                return match m {
                    "GET" => Some(self.ux_get_tariff(req, outlet_id, now)),
                    "PUT" | "PATCH" => Some(self.ux_set_tariff(req, outlet_id, now)),
                    _ => None,
                };
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/erp/utilities/readings/") {
            if let Some(id) = rest.strip_suffix("/post-journal") {
                if m == "POST" && !id.is_empty() {
                    return Some(self.ux_post_journal(req, id, now));
                }
            } else if !rest.is_empty() && !rest.contains('/') {
                return match m {
                    "GET" => Some(self.ux_get(req, rest, now)),
                    "PATCH" | "PUT" => Some(self.ux_update(req, rest, now)),
                    "DELETE" => Some(self.ux_delete(req, rest, now)),
                    _ => None,
                };
            }
        }
        None
    }

    fn ux_get_tariff(&self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let profile = self.utilities_ext.tariffs.get(outlet_id).cloned().unwrap_or(UtilityTariffProfile {
            outlet_id: outlet_id.to_owned(),
            elec_tariff_paise_per_kwh: 0,
            gas_tariff_paise_per_kg: 0,
            water_tariff_paise_per_kl: 0,
            spike_pct_bps: 15_000,
            updated_by: String::new(),
            updated_unix: 0,
        });
        HttpResponse::json("200 OK", json!({ "tariff": profile }))
    }

    fn ux_set_tariff(&mut self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let prev = self.utilities_ext.tariffs.get(outlet_id);
        let elec = v.get("elec_tariff_paise_per_kwh").and_then(Value::as_i64)
            .unwrap_or_else(|| prev.map_or(0, |p| p.elec_tariff_paise_per_kwh));
        let gas = v.get("gas_tariff_paise_per_kg").and_then(Value::as_i64)
            .unwrap_or_else(|| prev.map_or(0, |p| p.gas_tariff_paise_per_kg));
        let water = v.get("water_tariff_paise_per_kl").and_then(Value::as_i64)
            .unwrap_or_else(|| prev.map_or(0, |p| p.water_tariff_paise_per_kl));
        if elec < 0 || gas < 0 || water < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_TARIFF" }));
        }
        let spike_pct_bps = v.get("spike_pct_bps").and_then(Value::as_i64)
            .unwrap_or_else(|| prev.map_or(15_000, |p| p.spike_pct_bps))
            .clamp(10_500, 100_000);
        let profile = UtilityTariffProfile {
            outlet_id: outlet_id.to_owned(),
            elec_tariff_paise_per_kwh: elec,
            gas_tariff_paise_per_kg: gas,
            water_tariff_paise_per_kl: water,
            spike_pct_bps,
            updated_by: sess.user_id.clone(),
            updated_unix: now,
        };
        self.utilities_ext.tariffs.insert(outlet_id.to_owned(), profile.clone());
        self.log_audit(
            &sess.user_id, "utility.tariff_set", outlet_id, outlet_id, now,
            &format!("elec={elec};gas={gas};water={water};spike={spike_pct_bps}"),
        );
        HttpResponse::json("200 OK", json!({ "tariff": profile }))
    }

    fn ux_record(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_READING" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or(""), 48);
        if outlet_id.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "OUTLET_ID_REQUIRED" }));
        }
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let tariff = self.utilities_ext.tariffs.get(&outlet_id);
        let rd = UtilityReading {
            outlet_id: outlet_id.clone(),
            business_date: clean(v.get("business_date").and_then(Value::as_str).unwrap_or(""), 16),
            elec_open_kwh_x10: match v.get("elec_open_kwh_x10").and_then(Value::as_i64) {
                Some(n) => n,
                None => return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_READING" })),
            },
            elec_close_kwh_x10: match v.get("elec_close_kwh_x10").and_then(Value::as_i64) {
                Some(n) => n,
                None => return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_READING" })),
            },
            elec_tariff_paise_per_kwh: v.get("elec_tariff_paise_per_kwh").and_then(Value::as_i64)
                .unwrap_or_else(|| tariff.map_or(0, |t| t.elec_tariff_paise_per_kwh)),
            gas_open_kg_x10: v.get("gas_open_kg_x10").and_then(Value::as_i64).unwrap_or(0),
            gas_close_kg_x10: v.get("gas_close_kg_x10").and_then(Value::as_i64).unwrap_or(0),
            gas_tariff_paise_per_kg: v.get("gas_tariff_paise_per_kg").and_then(Value::as_i64)
                .unwrap_or_else(|| tariff.map_or(0, |t| t.gas_tariff_paise_per_kg)),
            water_open_kl_x10: v.get("water_open_kl_x10").and_then(Value::as_i64).unwrap_or(0),
            water_close_kl_x10: v.get("water_close_kl_x10").and_then(Value::as_i64).unwrap_or(0),
            water_tariff_paise_per_kl: v.get("water_tariff_paise_per_kl").and_then(Value::as_i64)
                .unwrap_or_else(|| tariff.map_or(0, |t| t.water_tariff_paise_per_kl)),
        };
        if let Err(code) = validate_reading(&rd) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
        }
        let id = reading_id(&rd.outlet_id, &rd.business_date);
        if self.phase4.utilities.iter().any(|u| u.outlet_id == rd.outlet_id && u.business_date == rd.business_date) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_READING_DATE", "id": id }));
        }

        // Continuity check against most recent earlier reading for the same outlet
        let allow_reset = v.get("allow_meter_reset").and_then(Value::as_bool).unwrap_or(false);
        let mut continuity_warnings = Vec::new();
        let prev = self.phase4.utilities.iter()
            .filter(|u| u.outlet_id == rd.outlet_id && u.business_date < rd.business_date)
            .max_by(|a, b| a.business_date.cmp(&b.business_date));
        if let Some(p) = prev {
            if rd.elec_open_kwh_x10 < p.elec_close_kwh_x10 {
                continuity_warnings.push(format!("electricity opened at {} below prior close {}", rd.elec_open_kwh_x10, p.elec_close_kwh_x10));
            }
            if rd.gas_open_kg_x10 < p.gas_close_kg_x10 {
                continuity_warnings.push(format!("gas opened at {} below prior close {}", rd.gas_open_kg_x10, p.gas_close_kg_x10));
            }
            if rd.water_open_kl_x10 < p.water_close_kl_x10 {
                continuity_warnings.push(format!("water opened at {} below prior close {}", rd.water_open_kl_x10, p.water_close_kl_x10));
            }
        }
        if !continuity_warnings.is_empty() && !allow_reset {
            return HttpResponse::json("422 Unprocessable Entity", json!({
                "error": "METER_CONTINUITY_BROKEN",
                "details": continuity_warnings,
            }));
        }

        let total = rd.total_cost_paise().unwrap_or(0);
        let brk = rd.breakdown_paise().unwrap_or_default();

        // Spike detection against prior readings for this outlet (minimum 2 prior days)
        let spike_bps = tariff.map_or(15_000, |t| t.spike_pct_bps);
        let prior_costs: Vec<i64> = self.phase4.utilities.iter()
            .filter(|u| u.outlet_id == rd.outlet_id)
            .filter_map(|u| u.total_cost_paise().ok())
            .filter(|c| *c > 0)
            .collect();
        let spike_alert = if prior_costs.len() >= 2 && total > 0 {
            let sum: i128 = prior_costs.iter().map(|c| i128::from(*c)).sum();
            let avg = sum / prior_costs.len() as i128;
            i128::from(total) * 10_000 > avg * i128::from(spike_bps)
        } else {
            false
        };

        // Optional journal-first accrual posting
        let want_journal = v.get("post_journal").and_then(Value::as_bool).unwrap_or(false);
        let mut journal_id = None;
        if want_journal {
            if !sess.role.can_approve_cash() {
                return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
            }
            if total > 0 {
                let jid = new_uuid_v7();
                let mk = month_key_from_date(&rd.business_date);
                if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                    id: jid.clone(),
                    outlet_id: rd.outlet_id.clone(),
                    month_key: mk,
                    entry_date: rd.business_date.clone(),
                    reference: id.clone(),
                    memo: format!("Utility reading accrual {}", rd.business_date),
                    lines: vec![
                        LedgerLineRow { account_head: "5400 Utilities Expense".into(), debit_paise: total, credit_paise: 0 },
                        LedgerLineRow { account_head: "2100 Accrued Utilities Payable".into(), debit_paise: 0, credit_paise: total },
                    ],
                    actor_id: sess.user_id.clone(),
                    created_unix: now,
                }) {
                    return HttpResponse::json("409 Conflict", json!({ "error": code }));
                }
                journal_id = Some(jid);
            }
        }

        let meta = UtilityReadingMeta {
            id: id.clone(),
            outlet_id: rd.outlet_id.clone(),
            business_date: rd.business_date.clone(),
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 240),
            meter_reset: allow_reset && !continuity_warnings.is_empty(),
            continuity_warnings: continuity_warnings.clone(),
            spike_alert,
            journal_posted: journal_id.is_some(),
            journal_id: journal_id.clone(),
            recorded_by: sess.user_id.clone(),
            ts_unix: now,
            updated_unix: now,
        };
        let usage = json!({
            "elec_kwh_x10": rd.elec_close_kwh_x10 - rd.elec_open_kwh_x10,
            "gas_kg_x10": rd.gas_close_kg_x10 - rd.gas_open_kg_x10,
            "water_kl_x10": rd.water_close_kl_x10 - rd.water_open_kl_x10,
        });
        self.phase4.utilities.push(rd);
        self.utilities_ext.meta.insert(id.clone(), meta);
        self.log_audit(
            &sess.user_id, "utility.record", &id, &outlet_id, now,
            &format!("total={total};spike={spike_alert};journal={}", journal_id.is_some()),
        );
        HttpResponse::json("201 Created", json!({
            "id": id,
            "total_cost_paise": total,
            "breakdown": brk,
            "usage": usage,
            "continuity_warnings": continuity_warnings,
            "spike_alert": spike_alert,
            "journal_posted": journal_id.is_some(),
            "journal_id": journal_id,
        }))
    }

    fn ux_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let mut rows: Vec<&UtilityReading> = self.phase4.utilities.iter()
            .filter(|u| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &u.outlet_id, &self.rbac_policy))
            .filter(|u| oid.map_or(true, |x| u.outlet_id == x))
            .filter(|u| from.map_or(true, |f| u.business_date.as_str() >= f))
            .filter(|u| to.map_or(true, |t| u.business_date.as_str() <= t))
            .collect();
        rows.sort_by(|a, b| a.business_date.cmp(&b.business_date).then(a.outlet_id.cmp(&b.outlet_id)));
        let list: Vec<Value> = rows.iter().map(|u| {
            let id = reading_id(&u.outlet_id, &u.business_date);
            reading_json(u, self.utilities_ext.meta.get(&id))
        }).collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "readings": list }))
    }

    fn ux_get(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(u) = self.phase4.utilities.iter().find(|r| reading_id(&r.outlet_id, &r.business_date) == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "READING_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &u.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        HttpResponse::json("200 OK", json!({ "reading": reading_json(u, self.utilities_ext.meta.get(id)) }))
    }

    fn ux_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(idx) = self.phase4.utilities.iter().position(|r| reading_id(&r.outlet_id, &r.business_date) == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "READING_NOT_FOUND" }));
        };
        let outlet_id = self.phase4.utilities[idx].outlet_id.clone();
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if self.utilities_ext.meta.get(id).is_some_and(|m| m.journal_posted) {
            return HttpResponse::json("409 Conflict", json!({ "error": "READING_JOURNAL_POSTED" }));
        }
        let mut updated = self.phase4.utilities[idx].clone();
        if let Some(n) = v.get("elec_open_kwh_x10").and_then(Value::as_i64) { updated.elec_open_kwh_x10 = n; }
        if let Some(n) = v.get("elec_close_kwh_x10").and_then(Value::as_i64) { updated.elec_close_kwh_x10 = n; }
        if let Some(n) = v.get("elec_tariff_paise_per_kwh").and_then(Value::as_i64) { updated.elec_tariff_paise_per_kwh = n; }
        if let Some(n) = v.get("gas_open_kg_x10").and_then(Value::as_i64) { updated.gas_open_kg_x10 = n; }
        if let Some(n) = v.get("gas_close_kg_x10").and_then(Value::as_i64) { updated.gas_close_kg_x10 = n; }
        if let Some(n) = v.get("gas_tariff_paise_per_kg").and_then(Value::as_i64) { updated.gas_tariff_paise_per_kg = n; }
        if let Some(n) = v.get("water_open_kl_x10").and_then(Value::as_i64) { updated.water_open_kl_x10 = n; }
        if let Some(n) = v.get("water_close_kl_x10").and_then(Value::as_i64) { updated.water_close_kl_x10 = n; }
        if let Some(n) = v.get("water_tariff_paise_per_kl").and_then(Value::as_i64) { updated.water_tariff_paise_per_kl = n; }
        if let Err(code) = validate_reading(&updated) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
        }
        let bdate = updated.business_date.clone();
        self.phase4.utilities[idx] = updated.clone();
        let meta = self.utilities_ext.meta.entry(id.to_owned()).or_insert_with(|| UtilityReadingMeta {
            id: id.to_owned(), outlet_id: outlet_id.clone(), business_date: bdate,
            notes: String::new(), meter_reset: false, continuity_warnings: Vec::new(),
            spike_alert: false, journal_posted: false, journal_id: None,
            recorded_by: sess.user_id.clone(), ts_unix: now, updated_unix: now,
        });
        if let Some(notes) = v.get("notes").and_then(Value::as_str) {
            meta.notes = clean(notes, 240);
        }
        meta.updated_unix = now;
        let payload = reading_json(&updated, Some(meta));
        self.log_audit(&sess.user_id, "utility.update", id, &outlet_id, now, &format!("total={}", updated.total_cost_paise().unwrap_or(0)));
        HttpResponse::json("200 OK", json!({ "reading": payload }))
    }

    fn ux_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Some(idx) = self.phase4.utilities.iter().position(|r| reading_id(&r.outlet_id, &r.business_date) == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "READING_NOT_FOUND" }));
        };
        let outlet_id = self.phase4.utilities[idx].outlet_id.clone();
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if self.utilities_ext.meta.get(id).is_some_and(|m| m.journal_posted) {
            return HttpResponse::json("409 Conflict", json!({ "error": "READING_JOURNAL_POSTED" }));
        }
        self.phase4.utilities.remove(idx);
        self.utilities_ext.meta.remove(id);
        self.log_audit(&sess.user_id, "utility.delete", id, &outlet_id, now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn ux_post_journal(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Some(u) = self.phase4.utilities.iter().find(|r| reading_id(&r.outlet_id, &r.business_date) == id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "READING_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &u.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if self.utilities_ext.meta.get(id).is_some_and(|m| m.journal_posted) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_POSTED" }));
        }
        let total = u.total_cost_paise().unwrap_or(0);
        if total <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ZERO_COST_READING" }));
        }
        let jid = new_uuid_v7();
        let mk = month_key_from_date(&u.business_date);
        if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
            id: jid.clone(),
            outlet_id: u.outlet_id.clone(),
            month_key: mk,
            entry_date: u.business_date.clone(),
            reference: id.to_owned(),
            memo: format!("Utility reading accrual {}", u.business_date),
            lines: vec![
                LedgerLineRow { account_head: "5400 Utilities Expense".into(), debit_paise: total, credit_paise: 0 },
                LedgerLineRow { account_head: "2100 Accrued Utilities Payable".into(), debit_paise: 0, credit_paise: total },
            ],
            actor_id: sess.user_id.clone(),
            created_unix: now,
        }) {
            return HttpResponse::json("409 Conflict", json!({ "error": code }));
        }
        let meta = self.utilities_ext.meta.entry(id.to_owned()).or_insert_with(|| UtilityReadingMeta {
            id: id.to_owned(), outlet_id: u.outlet_id.clone(), business_date: u.business_date.clone(),
            notes: String::new(), meter_reset: false, continuity_warnings: Vec::new(),
            spike_alert: false, journal_posted: false, journal_id: None,
            recorded_by: sess.user_id.clone(), ts_unix: now, updated_unix: now,
        });
        meta.journal_posted = true;
        meta.journal_id = Some(jid.clone());
        meta.updated_unix = now;
        self.log_audit(&sess.user_id, "utility.post_journal", id, &u.outlet_id, now, &format!("journal={jid};total={total}"));
        HttpResponse::json("200 OK", json!({ "id": id, "journal_id": jid, "amount_paise": total }))
    }

    fn ux_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let mut count = 0usize;
        let mut elec_kwh_x10 = 0i64;
        let mut gas_kg_x10 = 0i64;
        let mut water_kl_x10 = 0i64;
        let mut electricity_paise = 0i64;
        let mut gas_paise = 0i64;
        let mut water_paise = 0i64;
        let mut total_cost_paise = 0i64;
        let mut meter_resets_count = 0usize;
        let mut spike_alerts = Vec::new();
        for u in &self.phase4.utilities {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &u.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid.map_or(false, |x| u.outlet_id != x)
                || from.map_or(false, |f| u.business_date.as_str() < f)
                || to.map_or(false, |t| u.business_date.as_str() > t)
            {
                continue;
            }
            count += 1;
            elec_kwh_x10 += u.elec_close_kwh_x10 - u.elec_open_kwh_x10;
            gas_kg_x10 += u.gas_close_kg_x10 - u.gas_open_kg_x10;
            water_kl_x10 += u.water_close_kl_x10 - u.water_open_kl_x10;
            if let Ok(brk) = u.breakdown_paise() {
                electricity_paise += *brk.get("electricity").unwrap_or(&0);
                gas_paise += *brk.get("gas").unwrap_or(&0);
                water_paise += *brk.get("water").unwrap_or(&0);
            }
            let cost = u.total_cost_paise().unwrap_or(0);
            total_cost_paise += cost;
            let id = reading_id(&u.outlet_id, &u.business_date);
            if let Some(m) = self.utilities_ext.meta.get(&id) {
                if m.meter_reset { meter_resets_count += 1; }
                if m.spike_alert {
                    spike_alerts.push(json!({
                        "id": id,
                        "outlet_id": u.outlet_id,
                        "business_date": u.business_date,
                        "total_cost_paise": cost,
                    }));
                }
            }
        }
        let avg_daily_cost_paise = if count > 0 { total_cost_paise / count as i64 } else { 0 };
        HttpResponse::json("200 OK", json!({
            "readings_count": count,
            "elec_kwh_x10": elec_kwh_x10,
            "gas_kg_x10": gas_kg_x10,
            "water_kl_x10": water_kl_x10,
            "electricity_paise": electricity_paise,
            "gas_paise": gas_paise,
            "water_paise": water_paise,
            "total_cost_paise": total_cost_paise,
            "avg_daily_cost_paise": avg_daily_cost_paise,
            "meter_resets_count": meter_resets_count,
            "spike_alerts": spike_alerts,
        }))
    }
}
