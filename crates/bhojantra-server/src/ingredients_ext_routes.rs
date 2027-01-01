//! Feature #38 Hardened Ingredient Stock & Movement History
//! (dispatched ahead of `dispatch_stock_alerts_ext`, `dispatch_stock_suppliers`, and `dispatch_inventory`):
//! - `GET  /v1/inventory/ingredients`: outlet RBAC + `outlet_id`, `q`, `low_stock` filters.
//! - `POST /v1/inventory/ingredients`: outlet RBAC + existing-outlet check, non-empty `sku`/`name`/`unit`,
//!   case-insensitive duplicate `(outlet_id, sku)` guard (`409`), non-negative stock/alert/cost (`422`),
//!   ISO `expiry_date` validation (`422`), opening movement & metadata.
//! - `GET  /v1/inventory/ingredients/{id}`: outlet RBAC + movement history + running-balance reconciliation.
//! - `PATCH /v1/inventory/ingredients/{id}`: outlet RBAC, movement `kind` allowlist (`422`), optional
//!   metadata updates (`sku`/`name`/`unit`/`alert_milli`/`unit_cost_paise`/`expiry_date`/`batch_no`) +
//!   optional `qty_delta_milli` (blocks negative stock `409`, skips zero-delta movement spam).
//! - `DELETE /v1/inventory/ingredients/{id}`: management + outlet RBAC, blocks deleting if `stock_milli > 0`,
//!   referenced in any menu item `recipe`, or present in any open (`draft`/`approved`) purchase order.
//! - `GET  /v1/inventory/movements`: outlet RBAC, `outlet_id`, `ingredient_id`, `kind`, IST `from`/`to`
//!   date filters, `limit` pagination (`1..=1000`), and enriched metadata.
//! - `GET  /v1/inventory/movements/summary`: per-kind and per-ingredient inflow/outflow/net totals plus
//!   live-stock vs. full-ledger reconciliation status.
//! Persists movement metadata atomically to `bhojantra_ingredients_ext.json` (DDL mirror: migration 067).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, IngredientRow};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const ALLOWED_KINDS: &[&str] = &[
    "opening",
    "purchase",
    "purchase_in",
    "sale",
    "waste",
    "adjust",
    "transfer_in",
    "transfer_out",
    "return",
    "expired_writeoff",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MovementMeta {
    pub movement_id: u64,
    pub batch_no: String,
    pub reference_doc: String,
    pub unit_cost_paise: i64,
    pub balance_after_milli: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IngredientsExtState {
    pub movement_meta: BTreeMap<u64, MovementMeta>,
}

impl IngredientsExtState {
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

fn is_valid_iso_date(s: &str) -> bool {
    s.len() == 10 && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn movement_date_ist(ts_unix: u64) -> String {
    let dt = DateTime::<Utc>::from_timestamp(ts_unix as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES)
        .format("%Y-%m-%d")
        .to_string()
}

fn enrich_movement(
    m: &crate::tools::StockMovementRow,
    meta: Option<&MovementMeta>,
) -> Value {
    json!({
        "id": m.id,
        "outlet_id": m.outlet_id,
        "ingredient_id": m.ingredient_id,
        "kind": m.kind,
        "qty_delta_milli": m.qty_delta_milli,
        "reason": m.reason,
        "actor_id": m.actor_id,
        "timestamp_unix": m.timestamp_unix,
        "business_date": movement_date_ist(m.timestamp_unix),
        "batch_no": meta.map(|x| x.batch_no.as_str()).unwrap_or(""),
        "reference_doc": meta.map(|x| x.reference_doc.as_str()).unwrap_or(""),
        "unit_cost_paise": meta.map(|x| x.unit_cost_paise),
        "balance_after_milli": meta.map(|x| x.balance_after_milli),
    })
}

impl ServerState {
    pub(crate) fn dispatch_ingredients_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/inventory/ingredients") => return Some(self.ingx_list(req, now)),
            ("POST", "/v1/inventory/ingredients") => return Some(self.ingx_create(req, now)),
            ("GET", "/v1/inventory/movements") => return Some(self.ingx_movements(req, now)),
            ("GET", "/v1/inventory/movements/summary") => {
                return Some(self.ingx_movements_summary(req, now));
            }
            _ => {}
        }

        if let Some(id) = p.strip_prefix("/v1/inventory/ingredients/") {
            if !id.is_empty() && !id.contains('/') {
                return match m {
                    "GET" => Some(self.ingx_get(req, id, now)),
                    "PATCH" => Some(self.ingx_patch(req, id, now)),
                    "DELETE" => Some(self.ingx_delete(req, id, now)),
                    _ => None,
                };
            }
        }
        None
    }

    fn ingx_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let q = query_param(req, "q").map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
        let low_only = query_param(req, "low_stock")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

        let list: Vec<&IngredientRow> = self
            .tools
            .ingredients
            .values()
            .filter(|i| oid.map_or(true, |o| i.outlet_id == o))
            .filter(|i| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &i.outlet_id, &self.rbac_policy))
            .filter(|i| !low_only || i.stock_milli <= i.alert_milli)
            .filter(|i| {
                q.is_empty()
                    || i.sku.to_ascii_lowercase().contains(&q)
                    || i.name.to_ascii_lowercase().contains(&q)
                    || i.batch_no.to_ascii_lowercase().contains(&q)
            })
            .collect();

        HttpResponse::json(
            "200 OK",
            json!({ "count": list.len(), "ingredients": list }),
        )
    }

    fn ingx_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let sku = clean(v.get("sku").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();
        if sku.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SKU_REQUIRED" }));
        }
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 120);
        if name.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NAME_REQUIRED" }));
        }
        let unit = clean(v.get("unit").and_then(Value::as_str).unwrap_or(""), 24);
        if unit.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNIT_REQUIRED" }));
        }
        if self
            .tools
            .ingredients
            .values()
            .any(|i| i.outlet_id == outlet_id && i.sku.eq_ignore_ascii_case(&sku))
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_SKU", "sku": sku }));
        }
        let stock_milli = v.get("stock_milli").and_then(Value::as_i64).unwrap_or(0);
        let alert_milli = v.get("alert_milli").and_then(Value::as_i64).unwrap_or(0);
        let unit_cost_paise = v.get("unit_cost_paise").and_then(Value::as_i64).unwrap_or(0);
        if stock_milli < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_STOCK" }));
        }
        if alert_milli < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_ALERT" }));
        }
        if unit_cost_paise < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_UNIT_COST" }));
        }
        let expiry_date = clean(v.get("expiry_date").and_then(Value::as_str).unwrap_or(""), 16);
        if !expiry_date.is_empty() && !is_valid_iso_date(&expiry_date) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EXPIRY_DATE" }));
        }
        let batch_no = clean(v.get("batch_no").and_then(Value::as_str).unwrap_or(""), 48);
        let reference_doc = clean(v.get("reference_doc").and_then(Value::as_str).unwrap_or(""), 64);

        let row = IngredientRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            sku: sku.clone(),
            name,
            unit,
            stock_milli,
            alert_milli,
            unit_cost_paise,
            expiry_date,
            batch_no: batch_no.clone(),
        };
        self.tools.record_stock_movement(
            &row.outlet_id,
            &row.id,
            "opening",
            row.stock_milli,
            "created",
            &sess.user_id,
            now,
        );
        if let Some(mid) = self.tools.stock_movements.last().map(|m| m.id) {
            self.ingredients_ext.movement_meta.insert(
                mid,
                MovementMeta {
                    movement_id: mid,
                    batch_no,
                    reference_doc,
                    unit_cost_paise,
                    balance_after_milli: row.stock_milli,
                },
            );
        }
        self.tools.ingredients.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "inventory.ingredient_create", &row.id, &outlet_id, now, &sku);
        HttpResponse::json("201 Created", json!({ "ingredient": row }))
    }

    fn ingx_get(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(ing) = self.tools.ingredients.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "INGREDIENT_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &ing.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let mut computed_stock_milli = 0i64;
        let moves: Vec<Value> = self
            .tools
            .stock_movements
            .iter()
            .filter(|m| m.ingredient_id == id)
            .map(|m| {
                computed_stock_milli += m.qty_delta_milli;
                enrich_movement(m, self.ingredients_ext.movement_meta.get(&m.id))
            })
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "ingredient": ing,
                "movement_count": moves.len(),
                "computed_stock_milli": computed_stock_milli,
                "reconciled": computed_stock_milli == ing.stock_milli,
                "movements": moves,
            }),
        )
    }

    fn ingx_patch(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(existing) = self.tools.ingredients.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "INGREDIENT_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &existing.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }

        let delta = v.get("qty_delta_milli").and_then(Value::as_i64).unwrap_or(0);
        let kind = v
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("adjust")
            .trim()
            .to_ascii_lowercase();
        if !ALLOWED_KINDS.contains(&kind.as_str()) {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "INVALID_MOVEMENT_KIND", "allowed": ALLOWED_KINDS }),
            );
        }
        let reason = clean(
            v.get("reason").and_then(Value::as_str).unwrap_or("manual adjustment"),
            160,
        );
        let reference_doc = clean(v.get("reference_doc").and_then(Value::as_str).unwrap_or(""), 64);

        let new_sku = if let Some(s) = v.get("sku").and_then(Value::as_str) {
            let cleaned = clean(s, 48).to_ascii_uppercase();
            if cleaned.is_empty() {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SKU_REQUIRED" }));
            }
            if self.tools.ingredients.values().any(|i| {
                i.id != id && i.outlet_id == existing.outlet_id && i.sku.eq_ignore_ascii_case(&cleaned)
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_SKU", "sku": cleaned }));
            }
            Some(cleaned)
        } else {
            None
        };
        let new_name = if let Some(s) = v.get("name").and_then(Value::as_str) {
            let cleaned = clean(s, 120);
            if cleaned.is_empty() {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NAME_REQUIRED" }));
            }
            Some(cleaned)
        } else {
            None
        };
        let new_unit = if let Some(s) = v.get("unit").and_then(Value::as_str) {
            let cleaned = clean(s, 24);
            if cleaned.is_empty() {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNIT_REQUIRED" }));
            }
            Some(cleaned)
        } else {
            None
        };
        let new_alert = if let Some(a) = v.get("alert_milli").and_then(Value::as_i64) {
            if a < 0 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_ALERT" }));
            }
            Some(a)
        } else {
            None
        };
        let new_cost = if let Some(c) = v.get("unit_cost_paise").and_then(Value::as_i64) {
            if c < 0 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_UNIT_COST" }));
            }
            Some(c)
        } else {
            None
        };
        let new_expiry = if let Some(e) = v.get("expiry_date").and_then(Value::as_str) {
            let cleaned = clean(e, 16);
            if !cleaned.is_empty() && !is_valid_iso_date(&cleaned) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EXPIRY_DATE" }));
            }
            Some(cleaned)
        } else {
            None
        };
        let new_batch = v.get("batch_no").and_then(Value::as_str).map(|b| clean(b, 48));

        if existing.stock_milli + delta < 0 {
            return HttpResponse::json("409 Conflict", json!({ "error": "NEGATIVE_STOCK_BLOCKED" }));
        }

        let snap = {
            let ing = self.tools.ingredients.get_mut(id).unwrap();
            if let Some(x) = new_sku { ing.sku = x; }
            if let Some(x) = new_name { ing.name = x; }
            if let Some(x) = new_unit { ing.unit = x; }
            if let Some(x) = new_alert { ing.alert_milli = x; }
            if let Some(x) = new_cost { ing.unit_cost_paise = x; }
            if let Some(x) = new_expiry { ing.expiry_date = x; }
            if let Some(x) = new_batch { ing.batch_no = x; }
            ing.stock_milli += delta;
            ing.clone()
        };

        let movement_recorded = delta != 0;
        if movement_recorded {
            self.tools.record_stock_movement(
                &snap.outlet_id,
                id,
                &kind,
                delta,
                &reason,
                &sess.user_id,
                now,
            );
            if let Some(mid) = self.tools.stock_movements.last().map(|m| m.id) {
                self.ingredients_ext.movement_meta.insert(
                    mid,
                    MovementMeta {
                        movement_id: mid,
                        batch_no: snap.batch_no.clone(),
                        reference_doc,
                        unit_cost_paise: snap.unit_cost_paise,
                        balance_after_milli: snap.stock_milli,
                    },
                );
            }
        }
        self.log_audit(
            &sess.user_id,
            "inventory.ingredient_update",
            id,
            &snap.outlet_id,
            now,
            &format!("delta={delta} kind={kind}"),
        );
        HttpResponse::json(
            "200 OK",
            json!({ "ingredient": snap, "movement_recorded": movement_recorded }),
        )
    }

    fn ingx_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Some(ing) = self.tools.ingredients.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "INGREDIENT_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &ing.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if ing.stock_milli > 0 {
            return HttpResponse::json("409 Conflict", json!({ "error": "INGREDIENT_HAS_STOCK" }));
        }
        let recipe_refs: Vec<String> = self
            .tools
            .menu_items
            .values()
            .filter(|m| m.recipe.iter().any(|r| r.ingredient_id == id))
            .map(|m| m.id.clone())
            .collect();
        if !recipe_refs.is_empty() {
            return HttpResponse::json(
                "409 Conflict",
                json!({
                    "error": "INGREDIENT_USED_IN_RECIPE",
                    "referenced_by_items": recipe_refs,
                }),
            );
        }
        let open_pos: Vec<String> = self
            .tools
            .purchase_orders
            .values()
            .filter(|po| {
                (po.status == "draft" || po.status == "approved")
                    && po.items.iter().any(|it| it.ingredient_id == id)
            })
            .map(|po| po.id.clone())
            .collect();
        if !open_pos.is_empty() {
            return HttpResponse::json(
                "409 Conflict",
                json!({
                    "error": "INGREDIENT_IN_OPEN_PO",
                    "open_po_ids": open_pos,
                }),
            );
        }
        self.tools.ingredients.remove(id);
        self.log_audit(&sess.user_id, "inventory.ingredient_delete", id, &ing.outlet_id, now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn ingx_movements(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let iid = query_param(req, "ingredient_id");
        let kind = query_param(req, "kind");
        let from = query_param(req, "from").map(str::trim).filter(|s| !s.is_empty());
        let to = query_param(req, "to").map(str::trim).filter(|s| !s.is_empty());
        if from.is_some_and(|d| !is_valid_iso_date(d)) || to.is_some_and(|d| !is_valid_iso_date(d)) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_FILTER" }));
        }
        let limit = query_param(req, "limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(200)
            .clamp(1, 1000);

        let mut matched: Vec<Value> = self
            .tools
            .stock_movements
            .iter()
            .filter(|m| oid.map_or(true, |x| m.outlet_id == x))
            .filter(|m| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &m.outlet_id, &self.rbac_policy))
            .filter(|m| iid.map_or(true, |x| m.ingredient_id == x))
            .filter(|m| kind.map_or(true, |x| m.kind.eq_ignore_ascii_case(x)))
            .filter(|m| {
                let d = movement_date_ist(m.timestamp_unix);
                from.map_or(true, |f| d.as_str() >= f) && to.map_or(true, |t| d.as_str() <= t)
            })
            .map(|m| enrich_movement(m, self.ingredients_ext.movement_meta.get(&m.id)))
            .collect();
        let total_matched = matched.len();
        if matched.len() > limit {
            matched.drain(0..(matched.len() - limit));
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "count": matched.len(),
                "total_matched": total_matched,
                "limit": limit,
                "movements": matched,
            }),
        )
    }

    fn ingx_movements_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let iid = query_param(req, "ingredient_id");
        let from = query_param(req, "from").map(str::trim).filter(|s| !s.is_empty());
        let to = query_param(req, "to").map(str::trim).filter(|s| !s.is_empty());
        if from.is_some_and(|d| !is_valid_iso_date(d)) || to.is_some_and(|d| !is_valid_iso_date(d)) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_FILTER" }));
        }

        let mut total_movements = 0u64;
        let mut total_inflow_milli = 0i64;
        let mut total_outflow_milli = 0i64;
        let mut by_kind: BTreeMap<String, (u64, i64, i64)> = BTreeMap::new();
        let mut by_ing: BTreeMap<String, (u64, i64, i64)> = BTreeMap::new();
        let mut full_ledger: BTreeMap<String, i64> = BTreeMap::new();

        for m in &self.tools.stock_movements {
            if oid.is_some_and(|x| m.outlet_id != x) {
                continue;
            }
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &m.outlet_id, &self.rbac_policy) {
                continue;
            }
            if iid.is_some_and(|x| m.ingredient_id != x) {
                continue;
            }
            *full_ledger.entry(m.ingredient_id.clone()).or_insert(0) += m.qty_delta_milli;

            let d = movement_date_ist(m.timestamp_unix);
            if from.is_some_and(|f| d.as_str() < f) || to.is_some_and(|t| d.as_str() > t) {
                continue;
            }

            total_movements += 1;
            let (inflow, outflow) = if m.qty_delta_milli >= 0 {
                (m.qty_delta_milli, 0)
            } else {
                (0, m.qty_delta_milli.saturating_abs())
            };
            total_inflow_milli += inflow;
            total_outflow_milli += outflow;

            let ke = by_kind.entry(m.kind.to_ascii_lowercase()).or_insert((0, 0, 0));
            ke.0 += 1;
            ke.1 += inflow;
            ke.2 += outflow;

            let ie = by_ing.entry(m.ingredient_id.clone()).or_insert((0, 0, 0));
            ie.0 += 1;
            ie.1 += inflow;
            ie.2 += outflow;
        }

        let by_kind_json: BTreeMap<String, Value> = by_kind
            .into_iter()
            .map(|(k, (count, inflow, outflow))| {
                (
                    k,
                    json!({
                        "count": count,
                        "inflow_milli": inflow,
                        "outflow_milli": outflow,
                        "net_delta_milli": inflow - outflow,
                    }),
                )
            })
            .collect();

        let by_ingredient_json: Vec<Value> = by_ing
            .into_iter()
            .map(|(id, (count, inflow, outflow))| {
                let ing = self.tools.ingredients.get(&id);
                let live = ing.map(|x| x.stock_milli).unwrap_or(0);
                let ledger = full_ledger.get(&id).copied().unwrap_or(0);
                json!({
                    "ingredient_id": id,
                    "sku": ing.map(|x| x.sku.as_str()).unwrap_or(""),
                    "name": ing.map(|x| x.name.as_str()).unwrap_or(""),
                    "current_stock_milli": live,
                    "ledger_stock_milli": ledger,
                    "reconciled": ing.is_some() && live == ledger,
                    "count": count,
                    "inflow_milli": inflow,
                    "outflow_milli": outflow,
                    "net_delta_milli": inflow - outflow,
                })
            })
            .collect();

        HttpResponse::json(
            "200 OK",
            json!({
                "total_movements": total_movements,
                "total_inflow_milli": total_inflow_milli,
                "total_outflow_milli": total_outflow_milli,
                "net_delta_milli": total_inflow_milli - total_outflow_milli,
                "by_kind": by_kind_json,
                "by_ingredient": by_ingredient_json,
            }),
        )
    }
}
