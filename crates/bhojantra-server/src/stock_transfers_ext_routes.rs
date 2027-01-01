//! Feature #44 Hardened Inter-Outlet Stock Transfers
//! (dispatched ahead of `dispatch_stock_suppliers` and `dispatch_tools`):
//! - Fixes `inv_transition_transfer` allowing `cancelled -> received` and re-opening `received`
//!   transfers (preventing duplicate stock inflation!).
//! - Reserves/deducts source stock immediately upon `dispatched` (in-transit custody) and
//!   automatically restores it to the source outlet if a `dispatched` transfer is cancelled.
//! - Supports optional `received_qty_milli` (tracks transit `shortage_milli`) and
//!   `auto_create_dst` when destination outlet lacks the SKU row.
//! - Adds `GET /v1/stock-transfers/in-transit` and filtered `GET /v1/stock-transfers`.
//! - Persists atomically to `bhojantra_stock_transfers.json` (DDL mirror: migration 050).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, IngredientRow, StockTransferRow};
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::rbac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StockTransferMeta {
    pub dispatched_unix: Option<u64>,
    pub received_unix: Option<u64>,
    pub received_qty_milli: i64,
    pub shortage_milli: i64,
    pub unit_cost_paise: i64,
    pub transfer_value_paise: i64,
    pub source_deducted: bool,
    pub notes: String,
    pub cancel_reason: Option<String>,
    pub updated_by: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StockTransfersExtState {
    pub meta: BTreeMap<String, StockTransferMeta>,
}

impl StockTransfersExtState {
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

fn transfer_json(tr: &StockTransferRow, meta: Option<&StockTransferMeta>) -> Value {
    json!({
        "id": tr.id,
        "from_outlet_id": tr.from_outlet_id,
        "to_outlet_id": tr.to_outlet_id,
        "ingredient_sku": tr.ingredient_sku,
        "qty_milli": tr.qty_milli,
        "status": tr.status,
        "actor_id": tr.actor_id,
        "created_unix": tr.created_unix,
        "meta": meta,
    })
}

impl ServerState {
    pub(crate) fn dispatch_stock_transfers_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/stock-transfers") => return Some(self.st_list(req, now)),
            ("POST", "/v1/stock-transfers") => return Some(self.st_create(req, now)),
            ("GET", "/v1/stock-transfers/in-transit") => return Some(self.st_in_transit(req, now)),
            _ => {}
        }

        if let Some(rest) = p.strip_prefix("/v1/stock-transfers/") {
            if let Some((id, action)) = rest.split_once('/') {
                if m == "POST" && !id.is_empty() {
                    return match action {
                        "transition" => Some(self.st_transition(req, id, now)),
                        "cancel" => Some(self.st_cancel(req, id, now)),
                        _ => None,
                    };
                }
            } else if m == "GET" && !rest.is_empty() && rest != "in-transit" {
                return Some(self.st_get(req, rest, now));
            }
        }
        None
    }

    fn st_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let status_f = query_param(req, "status").map(|s| s.to_ascii_lowercase());
        let sku_f = query_param(req, "sku");
        let list: Vec<Value> = self
            .tools
            .stock_transfers
            .values()
            .filter(|t| {
                rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.from_outlet_id, &self.rbac_policy)
                    || rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.to_outlet_id, &self.rbac_policy)
            })
            .filter(|t| oid.map_or(true, |x| t.from_outlet_id == x || t.to_outlet_id == x))
            .filter(|t| status_f.as_deref().map_or(true, |x| t.status == x))
            .filter(|t| sku_f.map_or(true, |x| t.ingredient_sku.eq_ignore_ascii_case(x)))
            .map(|t| transfer_json(t, self.stock_transfers_ext.meta.get(&t.id)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "transfers": list }))
    }

    fn st_get(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(t) = self.tools.stock_transfers.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TRANSFER_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "transfer": transfer_json(t, self.stock_transfers_ext.meta.get(id)) }))
    }

    fn st_in_transit(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let list: Vec<Value> = self
            .tools
            .stock_transfers
            .values()
            .filter(|t| t.status == "dispatched")
            .filter(|t| {
                rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.from_outlet_id, &self.rbac_policy)
                    || rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.to_outlet_id, &self.rbac_policy)
            })
            .map(|t| transfer_json(t, self.stock_transfers_ext.meta.get(&t.id)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "in_transit": list }))
    }

    fn st_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let from_oid = clean(v.get("from_outlet_id").and_then(Value::as_str).unwrap_or(""), 48);
        let to_oid = clean(v.get("to_outlet_id").and_then(Value::as_str).unwrap_or(""), 48);
        let sku = clean(v.get("ingredient_sku").and_then(Value::as_str).unwrap_or(""), 48);
        let qty = v.get("qty_milli").and_then(Value::as_i64).unwrap_or(0);
        if from_oid.is_empty() || to_oid.is_empty() || from_oid == to_oid || qty <= 0 || sku.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TRANSFER" }));
        }
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &from_oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if !self.outlets.contains_key(&from_oid) || !self.outlets.contains_key(&to_oid) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let unit_cost = self
            .tools
            .ingredients
            .values()
            .find(|i| i.outlet_id == from_oid && i.sku.eq_ignore_ascii_case(&sku))
            .map_or(0, |i| i.unit_cost_paise);
        let val_paise = ((i128::from(qty) * i128::from(unit_cost)) / 1_000) as i64;
        let row = StockTransferRow {
            id: new_uuid_v7(),
            from_outlet_id: from_oid.clone(),
            to_outlet_id: to_oid,
            ingredient_sku: sku,
            qty_milli: qty,
            status: "pending".to_owned(),
            actor_id: sess.user_id.clone(),
            created_unix: now,
        };
        let meta = StockTransferMeta {
            unit_cost_paise: unit_cost,
            transfer_value_paise: val_paise,
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 160),
            updated_by: sess.user_id.clone(),
            ..Default::default()
        };
        self.tools.stock_transfers.insert(row.id.clone(), row.clone());
        self.stock_transfers_ext.meta.insert(row.id.clone(), meta.clone());
        self.log_audit(&sess.user_id, "transfer.create", &row.id, &from_oid, now, &format!("qty={qty}"));
        HttpResponse::json("201 Created", json!({ "transfer": transfer_json(&row, Some(&meta)) }))
    }

    fn apply_cancel_internal(&mut self, id: &str, reason: &str, actor: &str, now: u64) -> HttpResponse {
        let Some(tr) = self.tools.stock_transfers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TRANSFER_NOT_FOUND" }));
        };
        if matches!(tr.status.as_str(), "received" | "cancelled") {
            return HttpResponse::json("409 Conflict", json!({ "error": "TRANSFER_ALREADY_TERMINAL", "status": tr.status }));
        }
        let deducted = self.stock_transfers_ext.meta.get(id).is_some_and(|m| m.source_deducted);
        if deducted {
            if let Some(sk) = self
                .tools
                .ingredients
                .iter()
                .find(|(_, i)| i.outlet_id == tr.from_outlet_id && i.sku.eq_ignore_ascii_case(&tr.ingredient_sku))
                .map(|(k, _)| k.clone())
            {
                self.tools.ingredients.get_mut(&sk).unwrap().stock_milli += tr.qty_milli;
                self.tools.record_stock_movement(&tr.from_outlet_id, &sk, "transfer_in", tr.qty_milli, &format!("cancel_return:{id}"), actor, now);
            }
        }
        if let Some(t) = self.tools.stock_transfers.get_mut(id) {
            t.status = "cancelled".to_owned();
        }
        let meta = self.stock_transfers_ext.meta.entry(id.to_owned()).or_default();
        meta.source_deducted = false;
        meta.cancel_reason = Some(reason.to_owned());
        meta.updated_by = actor.to_owned();
        let msnap = meta.clone();
        self.log_audit(actor, "transfer.cancel", id, &tr.from_outlet_id, now, if deducted { "cancelled_restored" } else { "cancelled" });
        HttpResponse::json("200 OK", json!({ "transfer": transfer_json(&self.tools.stock_transfers[id], Some(&msnap)), "restored_source_stock": deducted }))
    }

    fn st_cancel(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let reason = clean(body.get("reason").and_then(Value::as_str).unwrap_or("Cancelled"), 160);
        if let Some(tr) = self.tools.stock_transfers.get(id) {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &tr.from_outlet_id, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        self.apply_cancel_internal(id, &reason, &sess.user_id, now)
    }

    fn st_transition(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let next = clean(v.get("status").and_then(Value::as_str).unwrap_or(""), 24).to_ascii_lowercase();
        let Some(tr) = self.tools.stock_transfers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TRANSFER_NOT_FOUND" }));
        };
        if matches!(tr.status.as_str(), "received" | "cancelled") {
            return HttpResponse::json("409 Conflict", json!({ "error": "TRANSFER_ALREADY_TERMINAL", "status": tr.status }));
        }
        if !matches!(
            (tr.status.as_str(), next.as_str()),
            ("pending", "dispatched" | "received" | "cancelled")
                | ("dispatched", "received" | "cancelled")
        ) {
            return HttpResponse::json("409 Conflict", json!({ "error": "INVALID_TRANSFER_TRANSITION", "from": tr.status, "to": next }));
        }
        if next == "cancelled" {
            let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or("Cancelled"), 160);
            return self.apply_cancel_internal(id, &reason, &sess.user_id, now);
        }

        let src_key = self
            .tools
            .ingredients
            .iter()
            .find(|(_, i)| i.outlet_id == tr.from_outlet_id && i.sku.eq_ignore_ascii_case(&tr.ingredient_sku))
            .map(|(k, _)| k.clone());

        if next == "dispatched" {
            let Some(sk) = src_key else {
                return HttpResponse::json("404 Not Found", json!({ "error": "SKU_MISSING_IN_SOURCE" }));
            };
            if self.tools.ingredients[&sk].stock_milli < tr.qty_milli {
                return HttpResponse::json("409 Conflict", json!({ "error": "SOURCE_STOCK_INSUFFICIENT" }));
            }
            self.tools.ingredients.get_mut(&sk).unwrap().stock_milli -= tr.qty_milli;
            self.tools.record_stock_movement(&tr.from_outlet_id, &sk, "transfer_out", -tr.qty_milli, id, &sess.user_id, now);
            self.tools.stock_transfers.get_mut(id).unwrap().status = "dispatched".to_owned();
            let meta = self.stock_transfers_ext.meta.entry(id.to_owned()).or_default();
            meta.source_deducted = true;
            meta.dispatched_unix = Some(now);
            meta.updated_by = sess.user_id.clone();
            let msnap = meta.clone();
            self.log_audit(&sess.user_id, "transfer.dispatch", id, &tr.from_outlet_id, now, &format!("qty={}", tr.qty_milli));
            return HttpResponse::json("200 OK", json!({ "transfer": transfer_json(&self.tools.stock_transfers[id], Some(&msnap)) }));
        }

        // next == "received"
        let rec_qty = v.get("received_qty_milli").and_then(Value::as_i64).unwrap_or(tr.qty_milli);
        if rec_qty <= 0 || rec_qty > tr.qty_milli {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_RECEIVED_QTY" }));
        }
        let auto_create = v.get("auto_create_dst").and_then(Value::as_bool).unwrap_or(false);
        let already_deducted = self.stock_transfers_ext.meta.get(id).is_some_and(|m| m.source_deducted);
        let mut dst_key = self
            .tools
            .ingredients
            .iter()
            .find(|(_, i)| i.outlet_id == tr.to_outlet_id && i.sku.eq_ignore_ascii_case(&tr.ingredient_sku))
            .map(|(k, _)| k.clone());

        if dst_key.is_none() && auto_create {
            if let Some(ref sk) = src_key {
                let src_row = self.tools.ingredients[sk].clone();
                let new_id = format!("ing-{}", new_uuid_v7());
                self.tools.ingredients.insert(new_id.clone(), IngredientRow {
                    id: new_id.clone(),
                    outlet_id: tr.to_outlet_id.clone(),
                    sku: src_row.sku,
                    name: src_row.name,
                    unit: src_row.unit,
                    stock_milli: 0,
                    alert_milli: src_row.alert_milli,
                    unit_cost_paise: src_row.unit_cost_paise,
                    expiry_date: src_row.expiry_date,
                    batch_no: src_row.batch_no,
                });
                dst_key = Some(new_id);
            }
        }
        let Some(dk) = dst_key else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SKU_MISSING_IN_OUTLET" }));
        };
        if !already_deducted {
            let Some(sk) = src_key else {
                return HttpResponse::json("404 Not Found", json!({ "error": "SKU_MISSING_IN_OUTLET" }));
            };
            if self.tools.ingredients[&sk].stock_milli < tr.qty_milli {
                return HttpResponse::json("409 Conflict", json!({ "error": "SOURCE_STOCK_INSUFFICIENT" }));
            }
            self.tools.ingredients.get_mut(&sk).unwrap().stock_milli -= tr.qty_milli;
            self.tools.record_stock_movement(&tr.from_outlet_id, &sk, "transfer_out", -tr.qty_milli, id, &sess.user_id, now);
        }
        self.tools.ingredients.get_mut(&dk).unwrap().stock_milli += rec_qty;
        self.tools.record_stock_movement(&tr.to_outlet_id, &dk, "transfer_in", rec_qty, id, &sess.user_id, now);
        self.tools.stock_transfers.get_mut(id).unwrap().status = "received".to_owned();
        let meta = self.stock_transfers_ext.meta.entry(id.to_owned()).or_default();
        meta.source_deducted = true;
        meta.received_unix = Some(now);
        meta.received_qty_milli = rec_qty;
        meta.shortage_milli = tr.qty_milli - rec_qty;
        meta.updated_by = sess.user_id.clone();
        let msnap = meta.clone();
        self.log_audit(&sess.user_id, "transfer.receive", id, &tr.to_outlet_id, now, &format!("rec={rec_qty};short={}", msnap.shortage_milli));
        HttpResponse::json("200 OK", json!({ "transfer": transfer_json(&self.tools.stock_transfers[id], Some(&msnap)) }))
    }
}
