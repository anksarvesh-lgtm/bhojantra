//! Feature #43 Hardened Reorder Checks & Stock Mismatch Reconciliation
//! (dispatched ahead of `dispatch_phase4` and `dispatch_stock_suppliers`):
//! - Upgrades `GET /v1/erp/stock/reorder-auto` (outlet RBAC, subtracts open PO quantities
//!   to avoid duplicate ordering, honors custom target & preferred supplier rules).
//! - Adds `GET/PUT/PATCH /v1/erp/stock/reorder-rules` & `POST /v1/erp/stock/reorder-auto/create-pos`
//!   (generates real `draft` POs grouped by supplier).
//! - Adds `POST /v1/erp/stock/reconcile/apply` (management-only: compares physical count vs
//!   live `IngredientRow.stock_milli`, checks `PERIOD_LOCKED`, appends `adjust` movement,
//!   posts balanced shrinkage/surplus journal `5210 Stock Shrinkage <-> 1300 Inventory`),
//!   and `GET /v1/erp/stock/reconciliations`.
//! - Persists atomically to `bhojantra_reorder_reconcile.json` (DDL mirror: migration 049).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{
    month_key_from_date, query_param, JournalEntryRow, LedgerLineRow, PurchaseOrderItem,
    PurchaseOrderRow,
};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_RECONCILIATIONS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReorderRuleOverride {
    pub ingredient_id: String,
    pub outlet_id: String,
    pub target_milli: i64,
    pub preferred_supplier_id: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StocktakeRecord {
    pub id: String,
    pub outlet_id: String,
    pub ingredient_id: String,
    pub sku: String,
    pub book_milli: i64,
    pub physical_milli: i64,
    pub variance_milli: i64,
    pub variance_bps: i64,
    pub variance_value_paise: i64,
    pub reason: String,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReorderReconcileExtState {
    pub rules: BTreeMap<String, ReorderRuleOverride>,
    pub reconciliations: Vec<StocktakeRecord>,
}

impl ReorderReconcileExtState {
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

impl ServerState {
    pub(crate) fn dispatch_reorder_reconcile_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/erp/stock/reorder-auto") => Some(self.rr_reorder_auto(req, now)),
            ("POST", "/v1/erp/stock/reorder-auto/create-pos") => Some(self.rr_create_draft_pos(req, now)),
            ("GET", "/v1/erp/stock/reorder-rules") => Some(self.rr_list_rules(req, now)),
            ("PUT" | "PATCH", "/v1/erp/stock/reorder-rules") => Some(self.rr_upsert_rule(req, now)),
            ("POST", "/v1/erp/stock/reconcile/apply") => Some(self.rr_apply_reconcile(req, now)),
            ("GET", "/v1/erp/stock/reconciliations") => Some(self.rr_list_reconciliations(req, now)),
            _ => None,
        }
    }

    fn open_po_qty_for(&self, outlet_id: &str, ingredient_id: &str) -> i64 {
        let mut qty = 0i64;
        for po in self.tools.purchase_orders.values() {
            if po.outlet_id != outlet_id || !matches!(po.status.as_str(), "draft" | "approved" | "partially_received") {
                continue;
            }
            let already_rec = self
                .po_grn_ext
                .po_received_qty
                .get(&po.id)
                .and_then(|m| m.get(ingredient_id))
                .copied()
                .unwrap_or(0);
            for it in &po.items {
                if it.ingredient_id == ingredient_id {
                    qty += (it.qty_milli - already_rec).max(0);
                }
            }
        }
        qty
    }

    fn compute_reorder_suggestions(
        &self,
        oid: Option<&str>,
        role: bhojantra_core::models::Role,
        assigned_outlets: &[String],
    ) -> Vec<Value> {
        self.tools
            .ingredients
            .values()
            .filter(|i| rbac::can_access_outlet(role, assigned_outlets, &i.outlet_id, &self.rbac_policy))
            .filter(|i| oid.map_or(true, |x| i.outlet_id == x))
            .filter_map(|i| {
                if i.stock_milli > i.alert_milli {
                    return None;
                }
                let rule = self.reorder_reconcile_ext.rules.get(&i.id);
                let target = rule.map(|r| r.target_milli).unwrap_or_else(|| i.alert_milli.saturating_mul(2).max(1_000));
                let on_order = self.open_po_qty_for(&i.outlet_id, &i.id);
                let order_milli = (target - i.stock_milli - on_order).max(0);
                if order_milli == 0 && on_order > 0 {
                    return None;
                }
                let est_cost = ((i128::from(order_milli) * i128::from(i.unit_cost_paise)) / 1_000) as i64;
                let pref_sup = rule.map(|r| r.preferred_supplier_id.as_str()).unwrap_or("");
                Some(json!({
                    "ingredient_id": i.id,
                    "sku": i.sku,
                    "name": i.name,
                    "outlet_id": i.outlet_id,
                    "current_milli": i.stock_milli,
                    "on_order_milli": on_order,
                    "alert_milli": i.alert_milli,
                    "target_milli": target,
                    "suggested_order_milli": order_milli,
                    "unit_cost_paise": i.unit_cost_paise,
                    "estimated_cost_paise": est_cost,
                    "preferred_supplier_id": pref_sup,
                }))
            })
            .collect()
    }

    fn rr_reorder_auto(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let drafts = self.compute_reorder_suggestions(oid, sess.role, &sess.assigned_outlets);
        HttpResponse::json("200 OK", json!({ "count": drafts.len(), "draft_pos": drafts }))
    }

    fn rr_list_rules(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self
            .reorder_reconcile_ext
            .rules
            .values()
            .filter(|r| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy))
            .filter(|r| oid.map_or(true, |x| r.outlet_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "rules": list }))
    }

    fn rr_upsert_rule(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let iid = clean(v.get("ingredient_id").and_then(Value::as_str).unwrap_or(""), 64);
        let Some(ing) = self.tools.ingredients.get(&iid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "INGREDIENT_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &ing.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let target_milli = v.get("target_milli").and_then(Value::as_i64).unwrap_or(0);
        if target_milli <= ing.alert_milli {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TARGET_MUST_EXCEED_ALERT" }));
        }
        let pref_sup = clean(v.get("preferred_supplier_id").and_then(Value::as_str).unwrap_or(""), 64);
        if !pref_sup.is_empty() && !self.tools.suppliers.contains_key(&pref_sup) {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        }
        let rule = ReorderRuleOverride {
            ingredient_id: iid.clone(),
            outlet_id: ing.outlet_id.clone(),
            target_milli,
            preferred_supplier_id: pref_sup,
            updated_unix: now,
        };
        self.reorder_reconcile_ext.rules.insert(iid.clone(), rule.clone());
        self.log_audit(&sess.user_id, "stock.reorder_rule", &iid, &ing.outlet_id, now, &format!("target={target_milli}"));
        HttpResponse::json("200 OK", json!({ "rule": rule }))
    }

    fn rr_create_draft_pos(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let oid = clean(body.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let fallback_sup = clean(body.get("default_supplier_id").and_then(Value::as_str).unwrap_or(""), 64);
        let suggestions = self.compute_reorder_suggestions(Some(&oid), sess.role, &sess.assigned_outlets);

        let mut grouped: BTreeMap<String, Vec<PurchaseOrderItem>> = BTreeMap::new();
        for s in suggestions {
            let order_milli = s["suggested_order_milli"].as_i64().unwrap_or(0);
            if order_milli <= 0 { continue; }
            let pref = s["preferred_supplier_id"].as_str().unwrap_or("");
            let sup_id = if !pref.is_empty() { pref } else { fallback_sup.as_str() };
            if sup_id.is_empty() || !self.tools.suppliers.contains_key(sup_id) {
                continue;
            }
            grouped.entry(sup_id.to_owned()).or_default().push(PurchaseOrderItem {
                ingredient_id: s["ingredient_id"].as_str().unwrap_or("").to_owned(),
                sku: s["sku"].as_str().unwrap_or("").to_owned(),
                qty_milli: order_milli,
                unit_cost_paise: s["unit_cost_paise"].as_i64().unwrap_or(0),
            });
        }
        let mut created = Vec::new();
        for (sup_id, items) in grouped {
            let total_paise: i64 = items
                .iter()
                .map(|it| ((i128::from(it.qty_milli) * i128::from(it.unit_cost_paise)) / 1_000) as i64)
                .sum();
            let po = PurchaseOrderRow {
                id: new_uuid_v7(),
                outlet_id: oid.clone(),
                supplier_id: sup_id,
                status: "draft".to_owned(),
                total_paise,
                items,
                created_unix: now,
                received_unix: None,
            };
            self.tools.purchase_orders.insert(po.id.clone(), po.clone());
            created.push(po);
        }
        self.log_audit(&sess.user_id, "stock.reorder_create_pos", &oid, &oid, now, &format!("count={}", created.len()));
        HttpResponse::json("201 Created", json!({ "count": created.len(), "created_pos": created }))
    }

    fn rr_apply_reconcile(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let iid = clean(v.get("ingredient_id").and_then(Value::as_str).unwrap_or(""), 64);
        let Some(physical_milli) = v.get("physical_milli").and_then(Value::as_i64).filter(|&x| x >= 0) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PHYSICAL_MILLI" }));
        };
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or("physical_stocktake"), 160);
        let Some((outlet_id, sku, book_milli, unit_cost)) = self
            .tools
            .ingredients
            .get(&iid)
            .map(|i| (i.outlet_id.clone(), i.sku.clone(), i.stock_milli, i.unit_cost_paise))
        else {
            return HttpResponse::json("404 Not Found", json!({ "error": "INGREDIENT_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let variance_milli = physical_milli - book_milli;
        let variance_bps = if book_milli > 0 {
            (variance_milli as i128 * 10_000 / book_milli as i128) as i64
        } else {
            0
        };
        let variance_value = ((i128::from(variance_milli) * i128::from(unit_cost)) / 1_000) as i64;
        if variance_value != 0 {
            let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
            let entry_date = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).to_string();
            let mk = month_key_from_date(&entry_date);
            let abs_v = variance_value.abs();
            let lines = if variance_value < 0 {
                vec![
                    LedgerLineRow { account_head: "5210 Stock Shrinkage".into(), debit_paise: abs_v, credit_paise: 0 },
                    LedgerLineRow { account_head: "1300 Inventory".into(), debit_paise: 0, credit_paise: abs_v },
                ]
            } else {
                vec![
                    LedgerLineRow { account_head: "1300 Inventory".into(), debit_paise: abs_v, credit_paise: 0 },
                    LedgerLineRow { account_head: "5210 Stock Shrinkage".into(), debit_paise: 0, credit_paise: abs_v },
                ]
            };
            if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                id: new_uuid_v7(), outlet_id: outlet_id.clone(), month_key: mk, entry_date,
                reference: format!("STK-{sku}"), memo: reason.clone(), lines,
                actor_id: sess.user_id.clone(), created_unix: now,
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": code }));
            }
        }
        self.tools.ingredients.get_mut(&iid).unwrap().stock_milli = physical_milli;
        if variance_milli != 0 {
            self.tools.record_stock_movement(&outlet_id, &iid, "adjust", variance_milli, &reason, &sess.user_id, now);
        }
        let rec = StocktakeRecord {
            id: format!("STV-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            ingredient_id: iid.clone(),
            sku,
            book_milli,
            physical_milli,
            variance_milli,
            variance_bps,
            variance_value_paise: variance_value,
            reason: reason.clone(),
            actor: sess.user_id.clone(),
            ts_unix: now,
        };
        self.reorder_reconcile_ext.reconciliations.push(rec.clone());
        if self.reorder_reconcile_ext.reconciliations.len() > MAX_RECONCILIATIONS {
            let drop_n = self.reorder_reconcile_ext.reconciliations.len() - MAX_RECONCILIATIONS;
            self.reorder_reconcile_ext.reconciliations.drain(0..drop_n);
        }
        self.log_audit(&sess.user_id, "stock.reconcile_apply", &iid, &outlet_id, now, &format!("var={variance_milli}"));
        HttpResponse::json("200 OK", json!({ "stocktake": rec }))
    }

    fn rr_list_reconciliations(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self
            .reorder_reconcile_ext
            .reconciliations
            .iter()
            .filter(|r| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy))
            .filter(|r| oid.map_or(true, |x| r.outlet_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "reconciliations": list }))
    }
}
