//! Feature #42 Hardened Stock Costing (FIFO, FEFO & Weighted Average)
//! (dispatched ahead of `dispatch_phase4` and `dispatch_stock_suppliers`):
//! - Upgrades `GET /v1/erp/stock/valuation` (exact FIFO/FEFO lot value vs Weighted Average,
//!   quarantined/hold lot value separation, per-lot breakdown & `?method=` override).
//! - Adds `GET/PUT/PATCH /v1/erp/stock/costing-method/{outlet_id}` (`fifo | fefo | weighted_average`),
//!   `POST /v1/erp/stock/consume` (true FIFO arrival order, FEFO earliest-expiry order, or
//!   Weighted Average COGS with optional balanced `Dr 5100 COGS / Cr 1300 Inventory` journal),
//!   `GET /v1/erp/stock/consumptions`, `GET /v1/erp/stock/lots`, and
//!   `POST /v1/erp/stock/lots/{lot_id}/inspect` (promotes `Hold`/`Pending` GRN lots to `Passed`/`Rejected`).
//! - Persists atomically to `bhojantra_stock_costing.json` (DDL mirror: migration 048).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param, JournalEntryRow, LedgerLineRow};
use bhojantra_core::erp_phase4::InspectionStatus;
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_CONSUMPTIONS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockCostConsumptionRecord {
    pub id: String,
    pub outlet_id: String,
    pub sku: String,
    pub method: String,
    pub qty_milli: i64,
    pub cogs_paise: i64,
    pub unit_cost_effective_paise: i64,
    pub reference: String,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StockCostingExtState {
    pub outlet_method: BTreeMap<String, String>,
    pub consumption_log: Vec<StockCostConsumptionRecord>,
}

impl StockCostingExtState {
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

    fn method_for(&self, outlet_id: &str) -> String {
        self.outlet_method
            .get(outlet_id)
            .cloned()
            .unwrap_or_else(|| "fifo".to_owned())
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

fn normalize_method(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fifo" => Some("fifo"),
        "fefo" => Some("fefo"),
        "weighted_average" | "wavg" | "average" => Some("weighted_average"),
        _ => None,
    }
}

fn half_up_div(num: i128, den: i128) -> i128 {
    if den == 0 { return 0; }
    (num + den / 2) / den
}

impl ServerState {
    pub(crate) fn dispatch_stock_costing_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/erp/stock/valuation") => return Some(self.sc_valuation(req, now)),
            ("POST", "/v1/erp/stock/consume") => return Some(self.sc_consume(req, now)),
            ("GET", "/v1/erp/stock/consumptions") => return Some(self.sc_list_consumptions(req, now)),
            ("GET", "/v1/erp/stock/lots") => return Some(self.sc_list_lots(req, now)),
            _ => {}
        }

        if let Some(oid) = p.strip_prefix("/v1/erp/stock/costing-method/") {
            if !oid.is_empty() && !oid.contains('/') {
                return match m {
                    "GET" => Some(self.sc_get_method(req, oid, now)),
                    "PUT" | "PATCH" => Some(self.sc_put_method(req, oid, now)),
                    _ => None,
                };
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/erp/stock/lots/") {
            if let Some(lot_id) = rest.strip_suffix("/inspect") {
                if m == "POST" && !lot_id.is_empty() {
                    return Some(self.sc_inspect_lot(req, lot_id, now));
                }
            }
        }
        None
    }

    fn sc_get_method(&self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        HttpResponse::json("200 OK", json!({ "outlet_id": outlet_id, "method": self.stock_costing_ext.method_for(outlet_id) }))
    }

    fn sc_put_method(&mut self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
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
        let Some(method) = v.get("method").and_then(Value::as_str).and_then(normalize_method) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COSTING_METHOD" }));
        };
        self.stock_costing_ext.outlet_method.insert(outlet_id.to_owned(), method.to_owned());
        self.log_audit(&sess.user_id, "stock.costing_method", outlet_id, outlet_id, now, method);
        HttpResponse::json("200 OK", json!({ "outlet_id": outlet_id, "method": method }))
    }

    fn sc_valuation(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let sku_filter = query_param(req, "sku");
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        let method = query_param(req, "method")
            .and_then(normalize_method)
            .unwrap_or_else(|| {
                if self.stock_costing_ext.method_for(oid) == "weighted_average" { "weighted_average" }
                else if self.stock_costing_ext.method_for(oid) == "fefo" { "fefo" }
                else { "fifo" }
            });
        let mut skus: Vec<String> = self.phase4.lot_inventory.lots.iter().map(|l| l.sku.clone()).collect();
        skus.sort();
        skus.dedup();

        let mut total_val = 0i64;
        let mut total_quarantined = 0i64;
        let rows: Vec<Value> = skus
            .into_iter()
            .filter(|s| sku_filter.map_or(true, |q| s.eq_ignore_ascii_case(q)))
            .map(|sku| {
                let qty_milli = self.phase4.lot_inventory.active_qty_milli(&sku);
                let wavg = self.phase4.lot_inventory.weighted_avg_cost_paise(&sku);
                let wavg_val = ((i128::from(qty_milli) * i128::from(wavg)) / 1_000) as i64;
                let exact_lot_val: i64 = self
                    .phase4
                    .lot_inventory
                    .lots
                    .iter()
                    .filter(|l| l.sku == sku && l.inspection == InspectionStatus::Passed && l.qty_milli > 0)
                    .map(|l| half_up_div(i128::from(l.qty_milli) * i128::from(l.unit_cost_paise), 1_000) as i64)
                    .sum();
                let quarantined_val: i64 = self
                    .phase4
                    .lot_inventory
                    .lots
                    .iter()
                    .filter(|l| l.sku == sku && matches!(l.inspection, InspectionStatus::Hold | InspectionStatus::Pending) && l.qty_milli > 0)
                    .map(|l| half_up_div(i128::from(l.qty_milli) * i128::from(l.unit_cost_paise), 1_000) as i64)
                    .sum();
                let val_paise = if method == "weighted_average" { wavg_val } else { exact_lot_val };
                total_val += val_paise;
                total_quarantined += quarantined_val;
                let lot_count = self.phase4.lot_inventory.lots.iter().filter(|l| l.sku == sku).count();
                json!({
                    "sku": sku,
                    "active_qty_milli": qty_milli,
                    "weighted_avg_cost_paise": wavg,
                    "fifo_valuation_paise": exact_lot_val,
                    "weighted_avg_valuation_paise": wavg_val,
                    "quarantined_value_paise": quarantined_val,
                    "valuation_paise": val_paise,
                    "lot_count": lot_count,
                })
            })
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "method": method,
                "total_valuation_paise": total_val,
                "total_quarantined_value_paise": total_quarantined,
                "items": rows,
            }),
        )
    }

    fn sc_consume(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let sku = clean(v.get("sku").and_then(Value::as_str).unwrap_or(""), 48);
        let qty_milli = v.get("qty_milli").and_then(Value::as_i64).unwrap_or(0);
        if sku.is_empty() || qty_milli <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_CONSUME_INPUT" }));
        }
        let method = v
            .get("method")
            .and_then(Value::as_str)
            .and_then(normalize_method)
            .map(str::to_owned)
            .unwrap_or_else(|| self.stock_costing_ext.method_for(&outlet_id));
        let post_journal = v.get("post_journal").and_then(Value::as_bool).unwrap_or(false);

        let avail = self.phase4.lot_inventory.active_qty_milli(&sku);
        if avail < qty_milli {
            return HttpResponse::json("409 Conflict", json!({ "error": "INSUFFICIENT_PASSED_STOCK", "available_milli": avail }));
        }
        let wavg_before = self.phase4.lot_inventory.weighted_avg_cost_paise(&sku);

        let mut indices: Vec<usize> = self
            .phase4
            .lot_inventory
            .lots
            .iter()
            .enumerate()
            .filter(|(_, l)| l.sku == sku && l.inspection == InspectionStatus::Passed && l.qty_milli > 0)
            .map(|(i, _)| i)
            .collect();
        if method == "fefo" {
            indices.sort_by(|&a, &b| self.phase4.lot_inventory.lots[a].expiry_date.cmp(&self.phase4.lot_inventory.lots[b].expiry_date));
        }
        // `fifo` and `weighted_average` drain in arrival order (existing Vec index order)

        let mut rem = qty_milli;
        let mut fifo_cogs = 0i128;
        for i in indices {
            if rem == 0 { break; }
            let take = rem.min(self.phase4.lot_inventory.lots[i].qty_milli);
            fifo_cogs += half_up_div(i128::from(take) * i128::from(self.phase4.lot_inventory.lots[i].unit_cost_paise), 1_000);
            self.phase4.lot_inventory.lots[i].qty_milli -= take;
            rem -= take;
        }
        let cogs_paise = if method == "weighted_average" {
            half_up_div(i128::from(qty_milli) * i128::from(wavg_before), 1_000) as i64
        } else {
            fifo_cogs as i64
        };
        let eff_unit = if qty_milli > 0 {
            half_up_div(i128::from(cogs_paise) * 1_000, i128::from(qty_milli)) as i64
        } else {
            0
        };
        if post_journal && cogs_paise > 0 {
            let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
            let entry_date = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).to_string();
            let mk = month_key_from_date(&entry_date);
            let _ = self.tools.post_journal_entry(JournalEntryRow {
                id: new_uuid_v7(), outlet_id: outlet_id.clone(), month_key: mk, entry_date,
                reference: format!("COGS-{sku}"), memo: format!("Stock consumption ({method})"),
                lines: vec![
                    LedgerLineRow { account_head: "5100 Cost of Goods Sold".into(), debit_paise: cogs_paise, credit_paise: 0 },
                    LedgerLineRow { account_head: "1300 Inventory".into(), debit_paise: 0, credit_paise: cogs_paise },
                ],
                actor_id: sess.user_id.clone(), created_unix: now,
            });
        }
        let rec = StockCostConsumptionRecord {
            id: format!("SCC-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            sku: sku.clone(),
            method: method.clone(),
            qty_milli,
            cogs_paise,
            unit_cost_effective_paise: eff_unit,
            reference: clean(v.get("reference").and_then(Value::as_str).unwrap_or(""), 80),
            actor: sess.user_id.clone(),
            ts_unix: now,
        };
        self.stock_costing_ext.consumption_log.push(rec.clone());
        if self.stock_costing_ext.consumption_log.len() > MAX_CONSUMPTIONS {
            let drop_n = self.stock_costing_ext.consumption_log.len() - MAX_CONSUMPTIONS;
            self.stock_costing_ext.consumption_log.drain(0..drop_n);
        }
        let rem_after = self.phase4.lot_inventory.active_qty_milli(&sku);
        self.log_audit(&sess.user_id, "stock.consume", &sku, &outlet_id, now, &format!("{method};qty={qty_milli};cogs={cogs_paise}"));
        HttpResponse::json(
            "200 OK",
            json!({ "consumption": rec, "cogs_paise": cogs_paise, "remaining_milli": rem_after }),
        )
    }

    fn sc_list_consumptions(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let sku_f = query_param(req, "sku");
        let list: Vec<_> = self
            .stock_costing_ext
            .consumption_log
            .iter()
            .filter(|c| sku_f.map_or(true, |s| c.sku.eq_ignore_ascii_case(s)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "consumptions": list }))
    }

    fn sc_list_lots(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let sku_f = query_param(req, "sku");
        let list: Vec<_> = self
            .phase4
            .lot_inventory
            .lots
            .iter()
            .filter(|l| sku_f.map_or(true, |s| l.sku.eq_ignore_ascii_case(s)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "lots": list }))
    }

    fn sc_inspect_lot(&mut self, req: &HttpRequest, lot_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let status = match v.get("inspection").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase().as_str() {
            "passed" => InspectionStatus::Passed,
            "hold" | "quarantine" => InspectionStatus::Hold,
            "rejected" | "failed" => InspectionStatus::Rejected,
            _ => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_INSPECTION_STATUS" })),
        };
        let prev = self.phase4.lot_inventory.lots.iter().find(|l| l.lot_id == lot_id).cloned();
        let Some(lot) = prev else {
            return HttpResponse::json("404 Not Found", json!({ "error": "LOT_NOT_FOUND" }));
        };
        self.phase4.lot_inventory.approve_inspection(lot_id, status);
        if lot.inspection != InspectionStatus::Passed && status == InspectionStatus::Passed {
            if let Some(ing) = self.tools.ingredients.values_mut().find(|i| i.sku == lot.sku) {
                ing.stock_milli += lot.qty_milli;
                ing.unit_cost_paise = lot.unit_cost_paise;
            }
        }
        self.log_audit(&sess.user_id, "stock.lot_inspect", lot_id, "*", now, &format!("{status:?}"));
        HttpResponse::json("200 OK", json!({ "lot_id": lot_id, "sku": lot.sku, "inspection": status }))
    }
}
