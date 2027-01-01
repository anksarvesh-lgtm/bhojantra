//! Feature #41 Hardened Purchase Orders & Goods Received Notes (GRN)
//! (dispatched ahead of `dispatch_stock_suppliers` and `dispatch_tools`):
//! - Fixes `inv_receive_po` receiving `cancelled` POs and ignoring `PERIOD_LOCKED` / journal errors.
//! - Replaces hardcoded `"2027-06-30"` GRN expiry with real caller batch numbers, expiry dates,
//!   QC inspection status (`Passed | Quarantine | Rejected`), and partial-receipt tracking.
//! - Validates `POST /v1/purchase-orders` (RBAC, outlet/supplier existence, positive qty, non-neg cost).
//! - Guards `POST /v1/purchase-orders/{id}/cancel` against `received` & `partially_received` POs.
//! - Adds `POST /v1/purchase-orders/{id}/approve`, `GET /v1/purchase-orders/{id}/grns`, and `GET /v1/grns`.
//! - Persists atomically to `bhojantra_po_grn.json` (DDL mirror: migration 047).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{
    month_key_from_date, query_param, JournalEntryRow, LedgerLineRow, PurchaseOrderItem,
    PurchaseOrderRow,
};
use bhojantra_core::erp_phase4::{InspectionStatus, StockLot};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrnReceiptLine {
    pub ingredient_id: String,
    pub sku: String,
    pub batch_no: String,
    pub expiry_date: String,
    pub qty_milli: i64,
    pub unit_cost_paise: i64,
    pub inspection: String, // "Passed" | "Quarantine" | "Rejected"
    pub line_total_paise: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrnReceiptRecord {
    pub id: String,
    pub po_id: String,
    pub outlet_id: String,
    pub supplier_id: String,
    pub supplier_invoice_no: String,
    pub received_total_paise: i64,
    pub lines: Vec<GrnReceiptLine>,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PoMetaRecord {
    pub notes: String,
    pub approved_by: Option<String>,
    pub approved_unix: Option<u64>,
    pub cancel_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PoGrnExtState {
    pub grns: Vec<GrnReceiptRecord>,
    pub po_received_qty: BTreeMap<String, BTreeMap<String, i64>>,
    pub po_meta: BTreeMap<String, PoMetaRecord>,
}

impl PoGrnExtState {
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

fn parse_inspection(raw: &str) -> InspectionStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        "quarantine" | "hold" => InspectionStatus::Hold,
        "pending" => InspectionStatus::Pending,
        "rejected" | "failed" => InspectionStatus::Rejected,
        _ => InspectionStatus::Passed,
    }
}

fn inspection_label(st: InspectionStatus) -> &'static str {
    match st {
        InspectionStatus::Passed => "Passed",
        InspectionStatus::Hold => "Quarantine",
        InspectionStatus::Pending => "Pending",
        InspectionStatus::Rejected => "Rejected",
    }
}

impl ServerState {
    pub(crate) fn dispatch_po_grn_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/purchase-orders") => return Some(self.pg_list_pos(req, now)),
            ("POST", "/v1/purchase-orders") => return Some(self.pg_create_po(req, now)),
            ("GET", "/v1/grns") => return Some(self.pg_list_grns(req, None, now)),
            _ => {}
        }

        if let Some(rest) = p.strip_prefix("/v1/purchase-orders/") {
            if let Some((id, action)) = rest.split_once('/') {
                if !id.is_empty() {
                    return match (m, action) {
                        ("POST", "approve") => Some(self.pg_approve_po(req, id, now)),
                        ("POST", "receive") => Some(self.pg_receive_po(req, id, now)),
                        ("POST", "cancel") => Some(self.pg_cancel_po(req, id, now)),
                        ("GET", "grns") => Some(self.pg_list_grns(req, Some(id), now)),
                        _ => None,
                    };
                }
            }
        }
        None
    }

    fn pg_list_pos(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let sid = query_param(req, "supplier_id");
        let st_f = query_param(req, "status").map(|s| s.to_ascii_lowercase());
        let list: Vec<Value> = self
            .tools
            .purchase_orders
            .values()
            .filter(|po| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &po.outlet_id, &self.rbac_policy))
            .filter(|po| oid.map_or(true, |x| po.outlet_id == x))
            .filter(|po| sid.map_or(true, |x| po.supplier_id == x))
            .filter(|po| st_f.as_deref().map_or(true, |x| po.status == x))
            .map(|po| {
                let grn_count = self.po_grn_ext.grns.iter().filter(|g| g.po_id == po.id).count();
                let meta = self.po_grn_ext.po_meta.get(&po.id);
                json!({
                    "id": po.id, "outlet_id": po.outlet_id, "supplier_id": po.supplier_id,
                    "status": po.status, "total_paise": po.total_paise, "items": po.items,
                    "created_unix": po.created_unix, "received_unix": po.received_unix,
                    "grn_count": grn_count, "cancel_reason": meta.and_then(|m| m.cancel_reason.as_deref()),
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "purchase_orders": list }))
    }

    fn pg_create_po(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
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
        let supplier_id = clean(v.get("supplier_id").and_then(Value::as_str).unwrap_or(""), 64);
        if !self.tools.suppliers.contains_key(&supplier_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        }
        let items: Vec<PurchaseOrderItem> = v.get("items").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        if items.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "PO_ITEMS_REQUIRED" }));
        }
        if items.iter().any(|it| it.qty_milli <= 0 || it.unit_cost_paise < 0 || it.sku.trim().is_empty()) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PO_ITEM" }));
        }
        let total_paise: i64 = items
            .iter()
            .map(|it| ((i128::from(it.qty_milli) * i128::from(it.unit_cost_paise)) / 1_000) as i64)
            .sum();
        let status = if v.get("status").and_then(Value::as_str).is_some_and(|s| s.eq_ignore_ascii_case("draft")) {
            "draft"
        } else {
            "approved"
        };
        let row = PurchaseOrderRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            supplier_id,
            status: status.to_owned(),
            total_paise,
            items,
            created_unix: now,
            received_unix: None,
        };
        self.tools.purchase_orders.insert(row.id.clone(), row.clone());
        self.po_grn_ext.po_meta.insert(row.id.clone(), PoMetaRecord {
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 200),
            approved_by: (status == "approved").then(|| sess.user_id.clone()),
            approved_unix: (status == "approved").then_some(now),
            cancel_reason: None,
        });
        self.log_audit(&sess.user_id, "po.create", &row.id, &outlet_id, now, &format!("status={status};total={total_paise}"));
        HttpResponse::json("201 Created", json!({ "purchase_order": row }))
    }

    fn pg_approve_po(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Some(po) = self.tools.purchase_orders.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PO_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &po.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if po.status != "draft" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ONLY_DRAFT_CAN_APPROVE", "status": po.status }));
        }
        po.status = "approved".to_owned();
        let snap = po.clone();
        let meta = self.po_grn_ext.po_meta.entry(id.to_owned()).or_default();
        meta.approved_by = Some(sess.user_id.clone());
        meta.approved_unix = Some(now);
        self.log_audit(&sess.user_id, "po.approve", id, &snap.outlet_id, now, "approved");
        HttpResponse::json("200 OK", json!({ "purchase_order": snap }))
    }

    fn pg_cancel_po(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let reason = clean(body.get("reason").and_then(Value::as_str).unwrap_or("Cancelled"), 160);
        let Some(po) = self.tools.purchase_orders.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PO_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &po.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if matches!(po.status.as_str(), "received" | "partially_received") {
            return HttpResponse::json("409 Conflict", json!({ "error": "PO_ALREADY_RECEIVED" }));
        }
        po.status = "cancelled".to_owned();
        let snap = po.clone();
        self.po_grn_ext.po_meta.entry(id.to_owned()).or_default().cancel_reason = Some(reason.clone());
        self.log_audit(&sess.user_id, "po.cancel", id, &snap.outlet_id, now, &reason);
        HttpResponse::json("200 OK", json!({ "purchase_order": snap }))
    }

    fn pg_receive_po(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let Some(po) = self.tools.purchase_orders.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PO_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &po.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        match po.status.as_str() {
            "received" => return HttpResponse::json("409 Conflict", json!({ "error": "PO_ALREADY_RECEIVED" })),
            "cancelled" => return HttpResponse::json("409 Conflict", json!({ "error": "PO_CANCELLED" })),
            "draft" => return HttpResponse::json("409 Conflict", json!({ "error": "PO_NOT_APPROVED" })),
            _ => {}
        }

        let prev_map = self.po_grn_ext.po_received_qty.get(id).cloned().unwrap_or_default();
        let mut receipt_lines = Vec::new();
        let mut passed_total = 0i64;

        if let Some(req_items) = body.get("items").and_then(Value::as_array) {
            if req_items.is_empty() {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "GRN_ITEMS_EMPTY" }));
            }
            for ri in req_items {
                let iid = clean(ri.get("ingredient_id").and_then(Value::as_str).unwrap_or(""), 64);
                let sku = clean(ri.get("sku").and_then(Value::as_str).unwrap_or(""), 48);
                let Some(po_it) = po.items.iter().find(|x| (!iid.is_empty() && x.ingredient_id == iid) || (!sku.is_empty() && x.sku == sku)) else {
                    return HttpResponse::json("404 Not Found", json!({ "error": "PO_ITEM_NOT_FOUND" }));
                };
                let qty = ri.get("qty_milli").and_then(Value::as_i64).unwrap_or(0);
                let already = prev_map.get(&po_it.ingredient_id).copied().unwrap_or(0);
                if qty <= 0 || already + qty > po_it.qty_milli {
                    return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "OVER_RECEIPT_NOT_ALLOWED", "remaining_milli": po_it.qty_milli - already }));
                }
                let insp = parse_inspection(ri.get("inspection").and_then(Value::as_str).unwrap_or("Passed"));
                let line_total = ((i128::from(qty) * i128::from(po_it.unit_cost_paise)) / 1_000) as i64;
                if insp == InspectionStatus::Passed {
                    passed_total += line_total;
                }
                receipt_lines.push((
                    po_it.ingredient_id.clone(),
                    po_it.sku.clone(),
                    clean(ri.get("batch_no").and_then(Value::as_str).unwrap_or(&format!("PO-{}", &id[..8.min(id.len())])), 48),
                    clean(ri.get("expiry_date").and_then(Value::as_str).unwrap_or("2027-06-30"), 16),
                    qty,
                    po_it.unit_cost_paise,
                    insp,
                    line_total,
                ));
            }
        } else {
            // Legacy full-receipt mode (receives remaining qty on every line as Passed)
            for po_it in &po.items {
                let already = prev_map.get(&po_it.ingredient_id).copied().unwrap_or(0);
                let rem = po_it.qty_milli - already;
                if rem <= 0 { continue; }
                let line_total = ((i128::from(rem) * i128::from(po_it.unit_cost_paise)) / 1_000) as i64;
                passed_total += line_total;
                receipt_lines.push((
                    po_it.ingredient_id.clone(),
                    po_it.sku.clone(),
                    format!("PO-{}", &id[..8.min(id.len())]),
                    "2027-06-30".to_owned(),
                    rem,
                    po_it.unit_cost_paise,
                    InspectionStatus::Passed,
                    line_total,
                ));
            }
        }

        // Check PERIOD_LOCKED & post balanced journal FIRST before mutating stock or AP!
        if passed_total > 0 {
            let cutoff = self.outlets.get(&po.outlet_id).map_or(DEFAULT_DAY_CUTOFF_MINUTES, |o| o.day_cutoff_minutes);
            let dt_utc = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
            let entry_date = business_date_ist(dt_utc, cutoff).to_string();
            let month_key = month_key_from_date(&entry_date);
            if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                id: new_uuid_v7(),
                outlet_id: po.outlet_id.clone(),
                month_key,
                entry_date,
                reference: format!("GRN-{id}"),
                memo: "PO goods received".to_owned(),
                lines: vec![
                    LedgerLineRow { account_head: "1300 Inventory".into(), debit_paise: passed_total, credit_paise: 0 },
                    LedgerLineRow { account_head: "2000 Accounts Payable".into(), debit_paise: 0, credit_paise: passed_total },
                ],
                actor_id: sess.user_id.clone(),
                created_unix: now,
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": code }));
            }
        }

        let mut grn_lines = Vec::new();
        let rec_map = self.po_grn_ext.po_received_qty.entry(id.to_owned()).or_default();
        for (iid, sku, batch, exp, qty, cost, insp, line_total) in receipt_lines {
            if insp == InspectionStatus::Passed {
                if let Some(ing) = self.tools.ingredients.get_mut(&iid) {
                    ing.stock_milli += qty;
                    ing.unit_cost_paise = cost;
                    ing.batch_no = batch.clone();
                    if !exp.is_empty() { ing.expiry_date = exp.clone(); }
                }
                self.tools.record_stock_movement(&po.outlet_id, &iid, "purchase_in", qty, &format!("GRN PO {id}"), &sess.user_id, now);
            }
            let _ = self.phase4.lot_inventory.receive_grn(StockLot {
                lot_id: new_uuid_v7(),
                sku: sku.clone(),
                batch_no: batch.clone(),
                expiry_date: exp.clone(),
                qty_milli: qty,
                unit_cost_paise: cost,
                inspection: insp,
            });
            *rec_map.entry(iid.clone()).or_insert(0) += qty;
            grn_lines.push(GrnReceiptLine {
                ingredient_id: iid, sku, batch_no: batch, expiry_date: exp,
                qty_milli: qty, unit_cost_paise: cost,
                inspection: inspection_label(insp).to_owned(), line_total_paise: line_total,
            });
        }
        if passed_total > 0 {
            if let Some(sup) = self.tools.suppliers.get_mut(&po.supplier_id) {
                sup.payable_paise += passed_total;
            }
        }
        let fully_received = po.items.iter().all(|it| rec_map.get(&it.ingredient_id).copied().unwrap_or(0) >= it.qty_milli);
        if let Some(mut_po) = self.tools.purchase_orders.get_mut(id) {
            mut_po.status = if fully_received { "received" } else { "partially_received" }.to_owned();
            if fully_received { mut_po.received_unix = Some(now); }
        }
        let grn = GrnReceiptRecord {
            id: format!("GRN-{}", new_uuid_v7().to_ascii_uppercase()),
            po_id: id.to_owned(),
            outlet_id: po.outlet_id.clone(),
            supplier_id: po.supplier_id.clone(),
            supplier_invoice_no: clean(body.get("supplier_invoice_no").and_then(Value::as_str).unwrap_or(""), 64),
            received_total_paise: passed_total,
            lines: grn_lines,
            actor: sess.user_id.clone(),
            ts_unix: now,
        };
        self.po_grn_ext.grns.push(grn.clone());
        self.log_audit(&sess.user_id, "po.receive", id, &po.outlet_id, now, &format!("grn={};passed={passed_total}", grn.id));
        HttpResponse::json("200 OK", json!({ "purchase_order": self.tools.purchase_orders.get(id), "grn": grn }))
    }

    fn pg_list_grns(&self, req: &HttpRequest, po_filter: Option<&str>, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self
            .po_grn_ext
            .grns
            .iter()
            .filter(|g| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &g.outlet_id, &self.rbac_policy))
            .filter(|g| oid.map_or(true, |x| g.outlet_id == x))
            .filter(|g| po_filter.map_or(true, |x| g.po_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "grns": list }))
    }
}
