//! Feature #33 Hardened Table Move, Merge, Unmerge, Order Combine & Bill Split
//! (dispatched ahead of `dispatch_tables_pin_ext` and `dispatch_kitchen_floor_bar_rooms`):
//! - Upgrades `POST /v1/tables/{from_id}/transfer-order`:
//!   - Enforces outlet RBAC and rejects cross-outlet transfers (`409 CROSS_OUTLET_TRANSFER`).
//!   - Migrates `tables_pin_ext.sessions` & `phase3.seating_pins` to the destination table so
//!     old seating PINs are never stranded on emptied tables.
//!   - Records transfer history.
//! - Adds `POST /v1/tables/{anchor_id}/merge`, `POST /v1/tables/{anchor_id}/unmerge`,
//!   `GET /v1/tables/merges`, `POST /v1/tables/{target_id}/combine-orders`,
//!   `GET /v1/tables/moves`, and `POST /v1/orders/{id}/split-items`.
//! - Upgrades `POST /v1/tables/split-bill` with equal (`ways`), custom (`amounts_paise`),
//!   and ratio (`weights_bps`) splits preserving exact paise conservation.
//! - Persists atomically to `bhojantra_table_ops.json` (DDL mirror: migration 040).

use crate::backends::{HttpRequest, HttpResponse, OrderLineDto, ServerState, StoredOrder};
use crate::tools::query_param;
use bhojantra_core::ledger_math::{
    compute_order_pricing_paise, new_uuid_v7, AcceptanceState, BillingState, OrderLifecycle,
    PricingInput, PricingLineInput,
};
use bhojantra_core::rbac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_MOVES: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableMergeCluster {
    pub anchor_table_id: String,
    pub outlet_id: String,
    pub zone: String,
    pub member_table_ids: Vec<String>,
    pub combined_capacity: u16,
    pub active_order_id: Option<String>,
    pub merged_by: String,
    pub merged_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableMoveEvent {
    pub kind: String,
    pub outlet_id: String,
    pub from_table_id: String,
    pub to_table_id: String,
    pub order_id: Option<String>,
    pub detail: String,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TableOpsExtState {
    pub merge_clusters: BTreeMap<String, TableMergeCluster>,
    pub moves: Vec<TableMoveEvent>,
}

impl TableOpsExtState {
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

    fn record_move(&mut self, ev: TableMoveEvent) {
        self.moves.push(ev);
        if self.moves.len() > MAX_MOVES {
            let drop_n = self.moves.len() - MAX_MOVES;
            self.moves.drain(0..drop_n);
        }
    }

    fn cluster_containing(&self, table_id: &str) -> Option<String> {
        self.merge_clusters
            .iter()
            .find(|(anchor, c)| {
                anchor.as_str() == table_id || c.member_table_ids.iter().any(|m| m == table_id)
            })
            .map(|(anchor, _)| anchor.clone())
    }
}

fn recompute_lines_pricing(lines: &[OrderLineDto]) -> Result<bhojantra_core::ledger_math::PricingBreakdownPaise, &'static str> {
    let pin = PricingInput {
        lines: lines
            .iter()
            .map(|l| PricingLineInput {
                unit_price_paise: l.unit_price_paise,
                modifiers_paise: l.modifiers_paise.clone(),
                qty: l.qty,
                discount_bps: l.discount_bps,
                discount_flat_paise: l.discount_flat_paise,
                tax_bps: l.tax_bps,
                tax_inclusive: l.tax_inclusive,
            })
            .collect(),
        order_discount_bps: 0,
        order_discount_flat_paise: 0,
        delivery_fee_paise: 0,
        packaging_fee_paise: 0,
        voluntary_service_charge_paise: 0,
        inter_state_igst: false,
        round_to_rupee: false,
        payment_legs_paise: vec![],
    };
    compute_order_pricing_paise(&pin).map_err(|_| "PRICING_ERROR")
}

impl ServerState {
    pub(crate) fn dispatch_table_ops_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("POST", "/v1/tables/split-bill") => return Some(self.to_split_bill(req, now)),
            ("GET", "/v1/tables/merges") => return Some(self.to_list_merges(req, now)),
            ("GET", "/v1/tables/moves") => return Some(self.to_list_moves(req, now)),
            _ => {}
        }

        if let Some(rest) = p.strip_prefix("/v1/tables/") {
            if let Some((id, action)) = rest.split_once('/') {
                if m == "POST" && !id.is_empty() {
                    return match action {
                        "transfer-order" => Some(self.to_transfer_order(req, id, now)),
                        "merge" => Some(self.to_merge_tables(req, id, now)),
                        "unmerge" => Some(self.to_unmerge_tables(req, id, now)),
                        "combine-orders" => Some(self.to_combine_orders(req, id, now)),
                        _ => None,
                    };
                }
            }
        }

        if let Some(rest) = p.strip_prefix("/v1/orders/") {
            if let Some(oid) = rest.strip_suffix("/split-items") {
                if m == "POST" && !oid.is_empty() {
                    return Some(self.to_split_order_items(req, oid, now));
                }
            }
        }

        None
    }

    fn to_transfer_order(&mut self, req: &HttpRequest, from_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let to_id = v.get("to_table_id").and_then(Value::as_str).unwrap_or("").trim();
        if to_id.is_empty() || to_id == from_id {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TARGET_TABLE" }));
        }
        let Some((src_outlet, from_ord)) = self
            .tools
            .tables
            .get(from_id)
            .map(|t| (t.outlet_id.clone(), t.active_order_id.clone()))
        else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SOURCE_TABLE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &src_outlet, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let Some(order_id) = from_ord else {
            return HttpResponse::json("409 Conflict", json!({ "error": "SOURCE_TABLE_HAS_NO_ACTIVE_ORDER" }));
        };
        let Some((dst_outlet, dst_occ, dst_ord)) = self
            .tools
            .tables
            .get(to_id)
            .map(|t| (t.outlet_id.clone(), t.occupied, t.active_order_id.clone()))
        else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TARGET_TABLE_NOT_FOUND" }));
        };
        if dst_outlet != src_outlet {
            return HttpResponse::json("409 Conflict", json!({ "error": "CROSS_OUTLET_TRANSFER" }));
        }
        if dst_occ || dst_ord.is_some() {
            return HttpResponse::json("409 Conflict", json!({ "error": "TARGET_TABLE_OCCUPIED" }));
        }
        if self.table_ops_ext.cluster_containing(to_id).is_some() {
            return HttpResponse::json("409 Conflict", json!({ "error": "TARGET_TABLE_MERGED" }));
        }
        if let Some(src) = self.tools.tables.get_mut(from_id) {
            src.active_order_id = None;
            src.occupied = false;
            src.pin_expires_unix = None;
            src.seating_pin_hash = None;
        }
        if let Some(dst) = self.tools.tables.get_mut(to_id) {
            dst.active_order_id = Some(order_id.clone());
            dst.occupied = true;
        }
        // Migrate active seating session & PIN guard so old table PIN is never left valid
        if let Some(mut pin_sess) = self.tables_pin_ext.sessions.remove(from_id) {
            let exp = pin_sess.pin_expires_unix;
            pin_sess.table_id = to_id.to_owned();
            self.tables_pin_ext.sessions.insert(to_id.to_owned(), pin_sess);
            if let Some(dst) = self.tools.tables.get_mut(to_id) {
                dst.pin_expires_unix = Some(exp);
            }
        }
        if let Some(guard) = self.phase3.seating_pins.remove(from_id) {
            self.phase3.seating_pins.insert(to_id.to_owned(), guard);
        }
        self.table_ops_ext.record_move(TableMoveEvent {
            kind: "transfer".to_owned(),
            outlet_id: src_outlet.clone(),
            from_table_id: from_id.to_owned(),
            to_table_id: to_id.to_owned(),
            order_id: Some(order_id.clone()),
            detail: "order_and_session_moved".to_owned(),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "table.transfer_order", from_id, &src_outlet, now, &format!("to={to_id};order={order_id}"));
        HttpResponse::json("200 OK", json!({ "from_table_id": from_id, "to_table_id": to_id, "order_id": order_id }))
    }

    fn to_merge_tables(&mut self, req: &HttpRequest, anchor_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let allow_cross_zone = v.get("allow_cross_zone").and_then(Value::as_bool).unwrap_or(false);
        let raw_ids: Vec<String> = v
            .get("table_ids")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != anchor_id)
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect()
            })
            .unwrap_or_default();
        if raw_ids.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "MERGE_PARTNERS_REQUIRED" }));
        }
        let Some(anchor) = self.tools.tables.get(anchor_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ANCHOR_TABLE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &anchor.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if self.table_ops_ext.cluster_containing(anchor_id).is_some() {
            return HttpResponse::json("409 Conflict", json!({ "error": "ANCHOR_ALREADY_MERGED" }));
        }
        let mut combined_cap = u16::from(anchor.capacity);
        let mut active_orders = Vec::new();
        if let Some(o) = anchor.active_order_id.clone() {
            active_orders.push(o);
        }
        for pid in &raw_ids {
            let Some(p) = self.tools.tables.get(pid) else {
                return HttpResponse::json("404 Not Found", json!({ "error": "PARTNER_TABLE_NOT_FOUND", "table_id": pid }));
            };
            if p.outlet_id != anchor.outlet_id {
                return HttpResponse::json("409 Conflict", json!({ "error": "CROSS_OUTLET_MERGE", "table_id": pid }));
            }
            if !allow_cross_zone && !p.zone.eq_ignore_ascii_case(&anchor.zone) {
                return HttpResponse::json("409 Conflict", json!({ "error": "CROSS_ZONE_MERGE", "table_id": pid }));
            }
            if self.table_ops_ext.cluster_containing(pid).is_some() {
                return HttpResponse::json("409 Conflict", json!({ "error": "TABLE_ALREADY_MERGED", "table_id": pid }));
            }
            if let Some(o) = p.active_order_id.clone() {
                active_orders.push(o);
            }
            combined_cap = combined_cap.saturating_add(u16::from(p.capacity));
        }
        if active_orders.len() > 1 {
            return HttpResponse::json(
                "409 Conflict",
                json!({ "error": "MULTIPLE_ACTIVE_ORDERS", "hint": "Use /combine-orders first" }),
            );
        }
        let shared_ord = active_orders.into_iter().next();
        if let Some(ord) = shared_ord.clone() {
            if let Some(a) = self.tools.tables.get_mut(anchor_id) {
                a.active_order_id = Some(ord.clone());
                a.occupied = true;
            }
            for pid in &raw_ids {
                if let Some(p) = self.tools.tables.get_mut(pid) {
                    p.active_order_id = Some(ord.clone());
                    p.occupied = true;
                }
            }
        }
        let cluster = TableMergeCluster {
            anchor_table_id: anchor_id.to_owned(),
            outlet_id: anchor.outlet_id.clone(),
            zone: anchor.zone.clone(),
            member_table_ids: raw_ids.clone(),
            combined_capacity: combined_cap,
            active_order_id: shared_ord.clone(),
            merged_by: sess.user_id.clone(),
            merged_unix: now,
        };
        self.table_ops_ext.merge_clusters.insert(anchor_id.to_owned(), cluster.clone());
        self.table_ops_ext.record_move(TableMoveEvent {
            kind: "merge".to_owned(),
            outlet_id: anchor.outlet_id.clone(),
            from_table_id: anchor_id.to_owned(),
            to_table_id: raw_ids.join(","),
            order_id: shared_ord,
            detail: format!("combined_cap={combined_cap}"),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "table.merge", anchor_id, &anchor.outlet_id, now, &raw_ids.join(","));
        HttpResponse::json("200 OK", json!({ "cluster": cluster }))
    }

    fn to_unmerge_tables(&mut self, req: &HttpRequest, table_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(anchor_id) = self.table_ops_ext.cluster_containing(table_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "MERGE_CLUSTER_NOT_FOUND" }));
        };
        let cluster = self.table_ops_ext.merge_clusters[&anchor_id].clone();
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &cluster.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        self.table_ops_ext.merge_clusters.remove(&anchor_id);
        for pid in &cluster.member_table_ids {
            if let Some(p) = self.tools.tables.get_mut(pid) {
                if p.active_order_id == cluster.active_order_id {
                    p.active_order_id = None;
                    p.occupied = false;
                }
            }
        }
        self.table_ops_ext.record_move(TableMoveEvent {
            kind: "unmerge".to_owned(),
            outlet_id: cluster.outlet_id.clone(),
            from_table_id: anchor_id.clone(),
            to_table_id: cluster.member_table_ids.join(","),
            order_id: cluster.active_order_id,
            detail: "released_partners".to_owned(),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "table.unmerge", &anchor_id, &cluster.outlet_id, now, "unmerged");
        HttpResponse::json("200 OK", json!({ "unmerged_anchor": anchor_id, "released": cluster.member_table_ids }))
    }

    fn to_list_merges(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self
            .table_ops_ext
            .merge_clusters
            .values()
            .filter(|c| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &c.outlet_id, &self.rbac_policy))
            .filter(|c| oid.map_or(true, |x| c.outlet_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "merges": list }))
    }

    fn to_combine_orders(&mut self, req: &HttpRequest, target_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let from_id = v.get("from_table_id").and_then(Value::as_str).unwrap_or("").trim();
        if from_id.is_empty() || from_id == target_id {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SOURCE_TABLE" }));
        }
        let Some((dst_outlet, dst_oid_opt)) = self.tools.tables.get(target_id).map(|t| (t.outlet_id.clone(), t.active_order_id.clone())) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TARGET_TABLE_NOT_FOUND" }));
        };
        let Some((src_outlet, src_oid_opt)) = self.tools.tables.get(from_id).map(|t| (t.outlet_id.clone(), t.active_order_id.clone())) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SOURCE_TABLE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &dst_outlet, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if src_outlet != dst_outlet {
            return HttpResponse::json("409 Conflict", json!({ "error": "CROSS_OUTLET_COMBINE" }));
        }
        let (Some(src_oid), Some(dst_oid)) = (src_oid_opt, dst_oid_opt) else {
            return HttpResponse::json("409 Conflict", json!({ "error": "BOTH_TABLES_NEED_ACTIVE_ORDERS" }));
        };
        let (Some(src_ord), Some(dst_ord)) = (self.orders.get(&src_oid).cloned(), self.orders.get(&dst_oid).cloned()) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if src_ord.lifecycle.billing != BillingState::Unpaid || dst_ord.lifecycle.billing != BillingState::Unpaid {
            return HttpResponse::json("409 Conflict", json!({ "error": "ONLY_UNPAID_ORDERS_CAN_COMBINE" }));
        }
        let mut combined_lines = dst_ord.items.clone();
        combined_lines.extend(src_ord.items.clone());
        let Ok(new_pricing) = recompute_lines_pricing(&combined_lines) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "COMBINE_PRICING_FAILED" }));
        };
        if let Some(d) = self.orders.get_mut(&dst_oid) {
            d.items = combined_lines;
            d.pricing = new_pricing.clone();
            d.lifecycle.version += 1;
        }
        if let Some(s) = self.orders.get_mut(&src_oid) {
            s.lifecycle.acceptance = AcceptanceState::Cancelled;
            s.lifecycle.billing = BillingState::Voided;
            s.void_reason = Some(format!("Combined into {dst_oid}"));
            s.lifecycle.version += 1;
        }
        if let Some(stbl) = self.tools.tables.get_mut(from_id) {
            stbl.active_order_id = None;
            stbl.occupied = false;
            stbl.pin_expires_unix = None;
            stbl.seating_pin_hash = None;
        }
        self.tables_pin_ext.sessions.remove(from_id);
        self.phase3.seating_pins.remove(from_id);
        self.table_ops_ext.record_move(TableMoveEvent {
            kind: "combine_orders".to_owned(),
            outlet_id: dst_outlet.clone(),
            from_table_id: from_id.to_owned(),
            to_table_id: target_id.to_owned(),
            order_id: Some(dst_oid.clone()),
            detail: format!("merged={src_oid}"),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "table.combine_orders", target_id, &dst_outlet, now, &format!("{src_oid}->{dst_oid}"));
        HttpResponse::json(
            "200 OK",
            json!({ "target_order_id": dst_oid, "merged_source_order_id": src_oid, "new_total_paise": new_pricing.grand_total_paise }),
        )
    }

    fn to_split_bill(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let total = if let Some(oid) = v.get("order_id").and_then(Value::as_str) {
            let Some(o) = self.orders.get(oid) else {
                return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
            };
            o.pricing.grand_total_paise
        } else {
            v.get("total_paise").and_then(Value::as_i64).unwrap_or(0)
        };
        if total <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TOTAL_PAISE" }));
        }
        // Mode 1: Custom exact amounts
        if let Some(arr) = v.get("amounts_paise").and_then(Value::as_array) {
            let amounts: Vec<i64> = arr.iter().filter_map(Value::as_i64).collect();
            if amounts.len() < 2 || amounts.len() != arr.len() || amounts.iter().any(|&a| a <= 0) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SPLIT_AMOUNTS" }));
            }
            if amounts.iter().sum::<i64>() != total {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SPLIT_SUM_MISMATCH" }));
            }
            return HttpResponse::json("200 OK", json!({ "mode": "custom", "total_paise": total, "ways": amounts.len(), "shares_paise": amounts }));
        }
        // Mode 2: Basis-points ratio split (must sum to 10000)
        if let Some(arr) = v.get("weights_bps").and_then(Value::as_array) {
            let weights: Vec<i64> = arr.iter().filter_map(Value::as_i64).collect();
            if weights.len() < 2 || weights.len() != arr.len() || weights.iter().any(|&w| w <= 0) || weights.iter().sum::<i64>() != 10_000 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_WEIGHTS_BPS" }));
            }
            let mut shares: Vec<i64> = weights.iter().map(|w| (total as i128 * *w as i128 / 10_000) as i64).collect();
            let rem = total - shares.iter().sum::<i64>();
            shares[0] += rem;
            return HttpResponse::json("200 OK", json!({ "mode": "ratio", "total_paise": total, "ways": shares.len(), "shares_paise": shares }));
        }
        // Mode 3: Equal split (remainder on share #1)
        let ways = v.get("ways").and_then(Value::as_u64).unwrap_or(0) as i64;
        if !(2..=20).contains(&ways) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SPLIT_WAYS_OUT_OF_RANGE" }));
        }
        let base = total / ways;
        let rem = total % ways;
        let shares: Vec<i64> = (0..ways).map(|i| if i == 0 { base + rem } else { base }).collect();
        HttpResponse::json("200 OK", json!({ "mode": "equal", "total_paise": total, "ways": ways, "shares_paise": shares }))
    }

    fn to_split_order_items(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(parent) = self.orders.get(order_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &parent.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if parent.lifecycle.billing != BillingState::Unpaid {
            return HttpResponse::json("409 Conflict", json!({ "error": "ONLY_UNPAID_ORDERS_CAN_SPLIT" }));
        }
        let Some(reqs) = v.get("lines").and_then(Value::as_array) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "LINES_REQUIRED" }));
        };
        let mut keep = parent.items.clone();
        let mut move_qty: BTreeMap<usize, i64> = BTreeMap::new();
        for entry in reqs {
            let Some(idx) = entry.get("index").and_then(Value::as_u64).map(|u| u as usize) else {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_LINE_INDEX" }));
            };
            let q = entry.get("qty").and_then(Value::as_i64).unwrap_or(0);
            if idx >= keep.len() || q <= 0 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SPLIT_QTY" }));
            }
            let sum_q = move_qty.entry(idx).or_insert(0);
            *sum_q += q;
            if *sum_q > keep[idx].qty {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SPLIT_QTY_EXCEEDS_LINE" }));
            }
        }
        if move_qty.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NO_ITEMS_SELECTED" }));
        }
        let mut child_lines = Vec::new();
        let mut remaining_lines = Vec::new();
        for (idx, line) in keep.drain(..).enumerate() {
            let moved = move_qty.get(&idx).copied().unwrap_or(0);
            if moved > 0 {
                let mut c = line.clone();
                c.qty = moved;
                child_lines.push(c);
            }
            if line.qty - moved > 0 {
                let mut k = line;
                k.qty -= moved;
                remaining_lines.push(k);
            }
        }
        if remaining_lines.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CANNOT_SPLIT_ALL_ITEMS" }));
        }
        let (Ok(parent_pricing), Ok(child_pricing)) = (recompute_lines_pricing(&remaining_lines), recompute_lines_pricing(&child_lines)) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SPLIT_PRICING_FAILED" }));
        };
        let child_id = new_uuid_v7();
        let child = StoredOrder {
            id: child_id.clone(),
            temp_offline_id: None,
            outlet_id: parent.outlet_id.clone(),
            outlet_code: parent.outlet_code.clone(),
            business_date: parent.business_date.clone(),
            invoice_no: None,
            lifecycle: OrderLifecycle::default(),
            pricing: child_pricing.clone(),
            items: child_lines,
            customer_phone: parent.customer_phone.clone(),
            payment_method: parent.payment_method.clone(),
            void_reason: None,
            created_unix: now,
        };
        self.orders.insert(child_id.clone(), child);
        if let Some(p) = self.orders.get_mut(order_id) {
            p.items = remaining_lines;
            p.pricing = parent_pricing.clone();
            p.lifecycle.version += 1;
        }
        self.table_ops_ext.record_move(TableMoveEvent {
            kind: "split_items".to_owned(),
            outlet_id: parent.outlet_id.clone(),
            from_table_id: order_id.to_owned(),
            to_table_id: child_id.clone(),
            order_id: Some(child_id.clone()),
            detail: format!("parent={};child={}", parent_pricing.grand_total_paise, child_pricing.grand_total_paise),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "order.split_items", order_id, &parent.outlet_id, now, &child_id);
        HttpResponse::json(
            "201 Created",
            json!({
                "parent_order_id": order_id,
                "parent_total_paise": parent_pricing.grand_total_paise,
                "child_order_id": child_id,
                "child_total_paise": child_pricing.grand_total_paise,
            }),
        )
    }

    fn to_list_moves(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self
            .table_ops_ext
            .moves
            .iter()
            .filter(|m| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &m.outlet_id, &self.rbac_policy))
            .filter(|m| oid.map_or(true, |x| m.outlet_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "moves": list }))
    }
}
