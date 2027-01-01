//! Feature #35 Hardened Bar Bottle Stock in Exact Integer mL
//! (dispatched ahead of `dispatch_phase3` and `dispatch_kitchen_floor_bar_rooms`):
//! - Upgrades `GET/POST /v1/bar/bottles` (outlet RBAC, duplicate SKU guard `409`, bounds
//!   validation `50..=5000 mL`, optional `cost_per_bottle_paise` & peg cost calculation,
//!   synced with `phase3.bar_bottles`).
//! - Upgrades `POST /v1/bar/receive-cases` and `POST /v1/bar/pour` (outlet RBAC, mL movement
//!   ledger entries, audit log, exact integer math).
//! - Adds `GET/PUT/PATCH /v1/bar/bottles/{sku}`, `POST /v1/bar/wastage` (spillage/breakage/comp),
//!   `POST /v1/bar/reconcile` (physical mL stocktake variance & adjustment, management role),
//!   `GET /v1/bar/movements` (full mL audit ledger), and `GET /v1/bar/alerts` (low stock).
//! - Persists atomically to `bhojantra_bar_ml.json` (DDL mirror: migration 042).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::ops_phase3::BarBottle;
use bhojantra_core::rbac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_BAR_MOVEMENTS: usize = 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarBottleMeta {
    pub sku: String,
    pub outlet_id: String,
    pub category: String,
    pub cost_per_bottle_paise: i64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BarMovementRecord {
    pub id: String,
    pub sku: String,
    pub outlet_id: String,
    pub kind: String, // "opening" | "case_receipt" | "pour" | "wastage" | "reconcile"
    pub delta_ml: i64,
    pub balance_ml: i64,
    pub cost_impact_paise: i64,
    pub reason: String,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BarMlExtState {
    pub meta: BTreeMap<String, BarBottleMeta>,
    pub movements: Vec<BarMovementRecord>,
}

impl BarMlExtState {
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

    fn record_movement(&mut self, rec: BarMovementRecord) {
        self.movements.push(rec);
        if self.movements.len() > MAX_BAR_MOVEMENTS {
            let drop_n = self.movements.len() - MAX_BAR_MOVEMENTS;
            self.movements.drain(0..drop_n);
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

fn ml_cost_paise(cost_per_bottle: i64, bottle_ml: i64, ml: i64) -> i64 {
    if cost_per_bottle <= 0 || bottle_ml <= 0 {
        return 0;
    }
    ((cost_per_bottle as i128 * ml as i128) / bottle_ml as i128) as i64
}

fn bottle_json(b: &BarBottle, meta: Option<&BarBottleMeta>) -> Value {
    let (full, partial) = b.full_and_partial_bottles();
    let cost = meta.map_or(0, |m| m.cost_per_bottle_paise);
    json!({
        "sku": b.sku,
        "outlet_id": meta.map(|m| m.outlet_id.as_str()).unwrap_or("out-main"),
        "category": meta.map(|m| m.category.as_str()).unwrap_or("spirits"),
        "name": b.name,
        "bottle_ml": b.bottle_ml,
        "stock_ml": b.stock_ml,
        "full_bottles": full,
        "partial_ml": partial,
        "default_pour_ml": b.default_pour_ml,
        "reorder_ml": b.reorder_ml,
        "needs_reorder": b.needs_reorder(),
        "cost_per_bottle_paise": cost,
        "cost_per_default_pour_paise": ml_cost_paise(cost, b.bottle_ml, b.default_pour_ml),
    })
}

impl ServerState {
    pub(crate) fn dispatch_bar_ml_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/bar/bottles") => return Some(self.bm_list_bottles(req, now)),
            ("POST", "/v1/bar/bottles") => return Some(self.bm_create_bottle(req, now)),
            ("POST", "/v1/bar/receive-cases") => return Some(self.bm_receive_cases(req, now)),
            ("POST", "/v1/bar/pour") => return Some(self.bm_pour(req, now)),
            ("POST", "/v1/bar/wastage") => return Some(self.bm_wastage(req, now)),
            ("POST", "/v1/bar/reconcile") => return Some(self.bm_reconcile(req, now)),
            ("GET", "/v1/bar/movements") => return Some(self.bm_movements(req, now)),
            ("GET", "/v1/bar/alerts") => return Some(self.bm_alerts(req, now)),
            _ => {}
        }

        if let Some(sku) = p.strip_prefix("/v1/bar/bottles/") {
            if !sku.is_empty() && !sku.contains('/') {
                return match m {
                    "GET" => Some(self.bm_get_bottle(req, sku, now)),
                    "PUT" | "PATCH" => Some(self.bm_update_bottle(req, sku, now)),
                    _ => None,
                };
            }
        }
        None
    }

    fn bm_list_bottles(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let list: Vec<Value> = self
            .phase3
            .bar_bottles
            .values()
            .filter_map(|b| {
                let meta = self.bar_ml_ext.meta.get(&b.sku);
                let b_oid = meta.map(|m| m.outlet_id.as_str()).unwrap_or("out-main");
                if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, b_oid, &self.rbac_policy) {
                    return None;
                }
                if oid.is_some_and(|x| b_oid != x) {
                    return None;
                }
                Some(bottle_json(b, meta))
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "bottles": list }))
    }

    fn bm_get_bottle(&self, req: &HttpRequest, raw_sku: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let sku = raw_sku.trim().to_ascii_uppercase();
        let Some(b) = self.phase3.bar_bottles.get(&sku) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SKU_NOT_FOUND" }));
        };
        let meta = self.bar_ml_ext.meta.get(&sku);
        let b_oid = meta.map(|m| m.outlet_id.as_str()).unwrap_or("out-main");
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, b_oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        HttpResponse::json("200 OK", json!({ "bottle": bottle_json(b, meta) }))
    }

    fn bm_create_bottle(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let sku = clean(v.get("sku").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 80);
        let bottle_ml = v.get("bottle_ml").and_then(Value::as_i64).unwrap_or(750);
        let default_pour_ml = v.get("default_pour_ml").and_then(Value::as_i64).unwrap_or(30);
        if sku.is_empty() || name.is_empty() || !(50..=5_000).contains(&bottle_ml) || !(5..=500).contains(&default_pour_ml) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_BOTTLE_SPEC" }));
        }
        if self.phase3.bar_bottles.contains_key(&sku) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_BAR_SKU" }));
        }
        let stock_ml = v.get("stock_ml").and_then(Value::as_i64).unwrap_or(0).max(0);
        let reorder_ml = v.get("reorder_ml").and_then(Value::as_i64).unwrap_or(bottle_ml).max(0);
        let cost = v.get("cost_per_bottle_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let category = clean(v.get("category").and_then(Value::as_str).unwrap_or("spirits"), 40);
        let btl = BarBottle {
            sku: sku.clone(),
            name: name.clone(),
            bottle_ml,
            stock_ml,
            default_pour_ml,
            reorder_ml,
        };
        let meta = BarBottleMeta {
            sku: sku.clone(),
            outlet_id: outlet_id.clone(),
            category,
            cost_per_bottle_paise: cost,
            updated_unix: now,
        };
        self.phase3.bar_bottles.insert(sku.clone(), btl.clone());
        self.bar_ml_ext.meta.insert(sku.clone(), meta.clone());
        if stock_ml > 0 {
            self.bar_ml_ext.record_movement(BarMovementRecord {
                id: format!("BRM-{}", new_uuid_v7().to_ascii_uppercase()),
                sku: sku.clone(),
                outlet_id: outlet_id.clone(),
                kind: "opening".to_owned(),
                delta_ml: stock_ml,
                balance_ml: stock_ml,
                cost_impact_paise: ml_cost_paise(cost, bottle_ml, stock_ml),
                reason: "opening_stock".to_owned(),
                actor: sess.user_id.clone(),
                ts_unix: now,
            });
        }
        self.log_audit(&sess.user_id, "bar.bottle_create", &sku, &outlet_id, now, &name);
        HttpResponse::json("201 Created", json!({ "bottle": bottle_json(&btl, Some(&meta)) }))
    }

    fn bm_update_bottle(&mut self, req: &HttpRequest, raw_sku: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let sku = raw_sku.trim().to_ascii_uppercase();
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(btl) = self.phase3.bar_bottles.get_mut(&sku) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SKU_NOT_FOUND" }));
        };
        let b_oid = self.bar_ml_ext.meta.get(&sku).map(|m| m.outlet_id.clone()).unwrap_or_else(|| "out-main".to_owned());
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b_oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if let Some(n) = v.get("name").and_then(Value::as_str) { btl.name = clean(n, 80); }
        if let Some(p) = v.get("default_pour_ml").and_then(Value::as_i64) {
            if (5..=500).contains(&p) { btl.default_pour_ml = p; }
        }
        if let Some(r) = v.get("reorder_ml").and_then(Value::as_i64) { btl.reorder_ml = r.max(0); }
        let btl_snap = btl.clone();
        let meta = self.bar_ml_ext.meta.entry(sku.clone()).or_insert_with(|| BarBottleMeta {
            sku: sku.clone(),
            outlet_id: b_oid.clone(),
            category: "spirits".to_owned(),
            cost_per_bottle_paise: 0,
            updated_unix: now,
        });
        if let Some(c) = v.get("cost_per_bottle_paise").and_then(Value::as_i64) { meta.cost_per_bottle_paise = c.max(0); }
        if let Some(cat) = v.get("category").and_then(Value::as_str) { meta.category = clean(cat, 40); }
        meta.updated_unix = now;
        let meta_snap = meta.clone();
        self.log_audit(&sess.user_id, "bar.bottle_update", &sku, &b_oid, now, "updated");
        HttpResponse::json("200 OK", json!({ "bottle": bottle_json(&btl_snap, Some(&meta_snap)) }))
    }

    fn bm_receive_cases(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let sku = v.get("sku").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let cases = v.get("cases").and_then(Value::as_i64).unwrap_or(0);
        let bpc = v.get("bottles_per_case").and_then(Value::as_i64).unwrap_or(6);
        let meta = self.bar_ml_ext.meta.get(&sku).cloned();
        let b_oid = meta.as_ref().map(|m| m.outlet_id.clone()).unwrap_or_else(|| "out-main".to_owned());
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b_oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let Some(btl) = self.phase3.bar_bottles.get_mut(&sku) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SKU_NOT_FOUND" }));
        };
        let prev = btl.stock_ml;
        let bml = btl.bottle_ml;
        match btl.receive_cases(cases, bpc) {
            Ok(stock_ml) => {
                let (full, rem) = btl.full_and_partial_bottles();
                let add_ml = stock_ml - prev;
                let cost = meta.as_ref().map_or(0, |m| m.cost_per_bottle_paise);
                self.bar_ml_ext.record_movement(BarMovementRecord {
                    id: format!("BRM-{}", new_uuid_v7().to_ascii_uppercase()),
                    sku: sku.clone(),
                    outlet_id: b_oid.clone(),
                    kind: "case_receipt".to_owned(),
                    delta_ml: add_ml,
                    balance_ml: stock_ml,
                    cost_impact_paise: ml_cost_paise(cost, bml, add_ml),
                    reason: format!("{cases}x{bpc} cases"),
                    actor: sess.user_id.clone(),
                    ts_unix: now,
                });
                self.log_audit(&sess.user_id, "bar.receive_cases", &sku, &b_oid, now, &format!("+{add_ml}mL"));
                HttpResponse::json(
                    "200 OK",
                    json!({ "sku": sku, "stock_ml": stock_ml, "full_bottles": full, "partial_ml": rem }),
                )
            }
            Err(code) => HttpResponse::json("400 Bad Request", json!({ "error": code })),
        }
    }

    fn bm_pour(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let sku = v.get("sku").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let pour_ml = v.get("pour_ml").and_then(Value::as_i64).unwrap_or(0);
        let meta = self.bar_ml_ext.meta.get(&sku).cloned();
        let b_oid = meta.as_ref().map(|m| m.outlet_id.clone()).unwrap_or_else(|| "out-main".to_owned());
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b_oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let Some(btl) = self.phase3.bar_bottles.get_mut(&sku) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SKU_NOT_FOUND" }));
        };
        let prev = btl.stock_ml;
        let bml = btl.bottle_ml;
        let reorder = btl.needs_reorder();
        let _ = reorder;
        match btl.pour(pour_ml) {
            Ok(stock_ml) => {
                let delta = stock_ml - prev;
                let needs_reorder = btl.needs_reorder();
                let cost = meta.as_ref().map_or(0, |m| m.cost_per_bottle_paise);
                self.bar_ml_ext.record_movement(BarMovementRecord {
                    id: format!("BRM-{}", new_uuid_v7().to_ascii_uppercase()),
                    sku: sku.clone(),
                    outlet_id: b_oid.clone(),
                    kind: "pour".to_owned(),
                    delta_ml: delta,
                    balance_ml: stock_ml,
                    cost_impact_paise: ml_cost_paise(cost, bml, delta),
                    reason: clean(v.get("order_id").and_then(Value::as_str).unwrap_or("bar_pour"), 64),
                    actor: sess.user_id.clone(),
                    ts_unix: now,
                });
                self.log_audit(&sess.user_id, "bar.pour", &sku, &b_oid, now, &format!("{delta}mL"));
                HttpResponse::json(
                    "200 OK",
                    json!({ "sku": sku, "stock_ml": stock_ml, "needs_reorder": needs_reorder }),
                )
            }
            Err(code) => HttpResponse::json("409 Conflict", json!({ "error": code })),
        }
    }

    fn bm_wastage(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let sku = v.get("sku").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let ml = v.get("ml").and_then(Value::as_i64).unwrap_or(0);
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or(""), 160);
        if ml <= 0 || reason.len() < 3 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ML_AND_REASON_REQUIRED" }));
        }
        let meta = self.bar_ml_ext.meta.get(&sku).cloned();
        let b_oid = meta.as_ref().map(|m| m.outlet_id.clone()).unwrap_or_else(|| "out-main".to_owned());
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b_oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let Some(btl) = self.phase3.bar_bottles.get_mut(&sku) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SKU_NOT_FOUND" }));
        };
        if btl.stock_ml < ml {
            return HttpResponse::json("409 Conflict", json!({ "error": "INSUFFICIENT_BAR_STOCK_ML" }));
        }
        btl.stock_ml -= ml;
        let bal = btl.stock_ml;
        let bml = btl.bottle_ml;
        let cost = meta.as_ref().map_or(0, |m| m.cost_per_bottle_paise);
        let impact = ml_cost_paise(cost, bml, -ml);
        self.bar_ml_ext.record_movement(BarMovementRecord {
            id: format!("BRM-{}", new_uuid_v7().to_ascii_uppercase()),
            sku: sku.clone(),
            outlet_id: b_oid.clone(),
            kind: "wastage".to_owned(),
            delta_ml: -ml,
            balance_ml: bal,
            cost_impact_paise: impact,
            reason: reason.clone(),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "bar.wastage", &sku, &b_oid, now, &format!("-{ml}mL;{reason}"));
        HttpResponse::json("200 OK", json!({ "sku": sku, "wastage_ml": ml, "stock_ml": bal, "cost_impact_paise": impact }))
    }

    fn bm_reconcile(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let sku = v.get("sku").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let Some(actual_ml) = v.get("physical_ml").and_then(Value::as_i64).filter(|&x| x >= 0) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PHYSICAL_ML" }));
        };
        let meta = self.bar_ml_ext.meta.get(&sku).cloned();
        let b_oid = meta.as_ref().map(|m| m.outlet_id.clone()).unwrap_or_else(|| "out-main".to_owned());
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b_oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let Some(btl) = self.phase3.bar_bottles.get_mut(&sku) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SKU_NOT_FOUND" }));
        };
        let book_ml = btl.stock_ml;
        let variance_ml = actual_ml - book_ml;
        let variance_bps = if book_ml > 0 {
            (variance_ml as i128 * 10_000 / book_ml as i128) as i64
        } else {
            0
        };
        let bml = btl.bottle_ml;
        let cost = meta.as_ref().map_or(0, |m| m.cost_per_bottle_paise);
        let impact = ml_cost_paise(cost, bml, variance_ml);
        btl.stock_ml = actual_ml;
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or("physical_stocktake"), 160);
        self.bar_ml_ext.record_movement(BarMovementRecord {
            id: format!("BRM-{}", new_uuid_v7().to_ascii_uppercase()),
            sku: sku.clone(),
            outlet_id: b_oid.clone(),
            kind: "reconcile".to_owned(),
            delta_ml: variance_ml,
            balance_ml: actual_ml,
            cost_impact_paise: impact,
            reason: reason.clone(),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "bar.reconcile", &sku, &b_oid, now, &format!("book={book_ml};actual={actual_ml};var={variance_ml}"));
        HttpResponse::json(
            "200 OK",
            json!({
                "sku": sku, "book_ml": book_ml, "physical_ml": actual_ml,
                "variance_ml": variance_ml, "variance_bps": variance_bps, "cost_impact_paise": impact,
            }),
        )
    }

    fn bm_movements(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let sku_f = query_param(req, "sku").map(|s| s.to_ascii_uppercase());
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self
            .bar_ml_ext
            .movements
            .iter()
            .filter(|m| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &m.outlet_id, &self.rbac_policy))
            .filter(|m| oid.map_or(true, |x| m.outlet_id == x))
            .filter(|m| sku_f.as_deref().map_or(true, |x| m.sku == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "movements": list }))
    }

    fn bm_alerts(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let low: Vec<Value> = self
            .phase3
            .bar_bottles
            .values()
            .filter(|b| b.needs_reorder())
            .filter_map(|b| {
                let meta = self.bar_ml_ext.meta.get(&b.sku);
                let b_oid = meta.map(|m| m.outlet_id.as_str()).unwrap_or("out-main");
                if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, b_oid, &self.rbac_policy) {
                    return None;
                }
                if oid.is_some_and(|x| b_oid != x) {
                    return None;
                }
                Some(bottle_json(b, meta))
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": low.len(), "low_stock": low }))
    }
}
