//! Inventory Ingredients, Append-Only Stock Movements, Low/Expiry Alerts,
//! Suppliers, Purchase Orders (`receive` -> GRN Lot + Supplier Payable + Journal),
//! and Atomic Inter-Outlet Stock Transfers.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{
    month_key_from_date, IngredientRow, JournalEntryRow, LedgerLineRow, PurchaseOrderItem,
    PurchaseOrderRow, StockTransferRow, SupplierRow,
};
use bhojantra_core::erp_phase4::{InspectionStatus, StockLot};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

impl ServerState {
    pub(crate) fn dispatch_inventory(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/inventory/ingredients") => self.inv_list_ing(req, now),
            ("POST", "/v1/inventory/ingredients") => self.inv_create_ing(req, now),
            ("GET", "/v1/inventory/movements") => self.inv_list_moves(req, now),
            ("GET", "/v1/inventory/alerts") => self.inv_alerts(req, now),
            ("GET", "/v1/suppliers") => self.inv_list_suppliers(req, now),
            ("POST", "/v1/suppliers") => self.inv_create_supplier(req, now),
            ("GET", "/v1/purchase-orders") => self.inv_list_pos(req, now),
            ("POST", "/v1/purchase-orders") => self.inv_create_po(req, now),
            ("GET", "/v1/stock-transfers") => self.inv_list_transfers(req, now),
            ("POST", "/v1/stock-transfers") => self.inv_create_transfer(req, now),
            _ => {
                if let Some(id) = p.strip_prefix("/v1/inventory/ingredients/") {
                    if m == "PATCH" { return Some(self.inv_patch_ing(req, id, now)); }
                } else if let Some(rest) = p.strip_prefix("/v1/purchase-orders/") {
                    if let Some(id) = rest.strip_suffix("/receive") {
                        if m == "POST" { return Some(self.inv_receive_po(req, id, now)); }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/stock-transfers/") {
                    if let Some(id) = rest.strip_suffix("/transition") {
                        if m == "POST" { return Some(self.inv_transition_transfer(req, id, now)); }
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn inv_list_ing(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "ingredients": self.tools.ingredients.values().collect::<Vec<_>>() }))
    }

    fn inv_create_ing(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = IngredientRow {
            id: new_uuid_v7(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            sku: v.get("sku").and_then(Value::as_str).unwrap_or("SKU").to_owned(),
            name: v.get("name").and_then(Value::as_str).unwrap_or("Ingredient").to_owned(),
            unit: v.get("unit").and_then(Value::as_str).unwrap_or("kg").to_owned(),
            stock_milli: v.get("stock_milli").and_then(Value::as_i64).unwrap_or(0),
            alert_milli: v.get("alert_milli").and_then(Value::as_i64).unwrap_or(0),
            unit_cost_paise: v.get("unit_cost_paise").and_then(Value::as_i64).unwrap_or(0),
            expiry_date: v.get("expiry_date").and_then(Value::as_str).unwrap_or("").to_owned(),
            batch_no: v.get("batch_no").and_then(Value::as_str).unwrap_or("").to_owned(),
        };
        self.tools.record_stock_movement(&row.outlet_id, &row.id, "opening", row.stock_milli, "created", &sess.user_id, now);
        self.tools.ingredients.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "ingredient": row }))
    }

    fn inv_patch_ing(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let delta = v.get("qty_delta_milli").and_then(Value::as_i64).unwrap_or(0);
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("manual adjustment");
        let kind = v.get("kind").and_then(Value::as_str).unwrap_or("adjust");
        let Some(ing) = self.tools.ingredients.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "INGREDIENT_NOT_FOUND" }));
        };
        if ing.stock_milli + delta < 0 {
            return HttpResponse::json("409 Conflict", json!({ "error": "NEGATIVE_STOCK_BLOCKED" }));
        }
        ing.stock_milli += delta;
        let snap = ing.clone();
        self.tools.record_stock_movement(&snap.outlet_id, id, kind, delta, reason, &sess.user_id, now);
        HttpResponse::json("200 OK", json!({ "ingredient": snap }))
    }

    fn inv_list_moves(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "movements": self.tools.stock_movements }))
    }

    fn inv_alerts(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let low: Vec<_> = self.tools.ingredients.values().filter(|i| i.stock_milli <= i.alert_milli).collect();
        HttpResponse::json("200 OK", json!({ "low_stock_count": low.len(), "low_stock": low }))
    }

    fn inv_list_suppliers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "suppliers": self.tools.suppliers.values().collect::<Vec<_>>() }))
    }

    fn inv_create_supplier(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = SupplierRow {
            id: new_uuid_v7(),
            name: v.get("name").and_then(Value::as_str).unwrap_or("Supplier").to_owned(),
            contact: v.get("contact").and_then(Value::as_str).unwrap_or("").to_owned(),
            phone: v.get("phone").and_then(Value::as_str).unwrap_or("").to_owned(),
            email: v.get("email").and_then(Value::as_str).unwrap_or("").to_owned(),
            gstin: v.get("gstin").and_then(Value::as_str).unwrap_or("").to_owned(),
            payment_terms: v.get("payment_terms").and_then(Value::as_str).unwrap_or("Net 15").to_owned(),
            payable_paise: 0,
        };
        self.tools.suppliers.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "supplier": row }))
    }

    fn inv_list_pos(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "purchase_orders": self.tools.purchase_orders.values().collect::<Vec<_>>() }))
    }

    fn inv_create_po(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let supplier_id = v.get("supplier_id").and_then(Value::as_str).unwrap_or("").to_owned();
        if !self.tools.suppliers.contains_key(&supplier_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        }
        let items: Vec<PurchaseOrderItem> = v.get("items").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        if items.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "PO_ITEMS_REQUIRED" }));
        }
        let total_paise: i64 = items
            .iter()
            .map(|it| ((i128::from(it.qty_milli) * i128::from(it.unit_cost_paise)) / 1_000) as i64)
            .sum();
        let row = PurchaseOrderRow {
            id: new_uuid_v7(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            supplier_id,
            status: "approved".to_owned(),
            total_paise,
            items,
            created_unix: now,
            received_unix: None,
        };
        self.tools.purchase_orders.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "purchase_order": row }))
    }

    fn inv_receive_po(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(po) = self.tools.purchase_orders.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PO_NOT_FOUND" }));
        };
        if po.status == "received" {
            return HttpResponse::json("409 Conflict", json!({ "error": "PO_ALREADY_RECEIVED" }));
        }
        for it in &po.items {
            if let Some(ing) = self.tools.ingredients.get_mut(&it.ingredient_id) {
                ing.stock_milli += it.qty_milli;
                ing.unit_cost_paise = it.unit_cost_paise;
            }
            self.tools.record_stock_movement(&po.outlet_id, &it.ingredient_id, "purchase_in", it.qty_milli, &format!("PO {id}"), &sess.user_id, now);
            let _ = self.phase4.lot_inventory.receive_grn(StockLot {
                lot_id: new_uuid_v7(),
                sku: it.sku.clone(),
                batch_no: format!("PO-{}", &id[..8.min(id.len())]),
                expiry_date: "2027-06-30".to_owned(),
                qty_milli: it.qty_milli,
                unit_cost_paise: it.unit_cost_paise,
                inspection: InspectionStatus::Passed,
            });
        }
        if let Some(sup) = self.tools.suppliers.get_mut(&po.supplier_id) {
            sup.payable_paise += po.total_paise;
        }
        if let Some(mut_po) = self.tools.purchase_orders.get_mut(id) {
            mut_po.status = "received".to_owned();
            mut_po.received_unix = Some(now);
        }
        if po.total_paise > 0 {
            let cutoff = self
                .outlets
                .get(&po.outlet_id)
                .map_or(DEFAULT_DAY_CUTOFF_MINUTES, |o| o.day_cutoff_minutes);
            let dt_utc = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
            let entry_date = business_date_ist(dt_utc, cutoff).to_string();
            let month_key = month_key_from_date(&entry_date);
            let _ = self.tools.post_journal_entry(JournalEntryRow {
                id: new_uuid_v7(),
                outlet_id: po.outlet_id.clone(),
                month_key,
                entry_date,
                reference: format!("GRN-{id}"),
                memo: "PO goods received".to_owned(),
                lines: vec![
                    LedgerLineRow { account_head: "1300 Inventory".into(), debit_paise: po.total_paise, credit_paise: 0 },
                    LedgerLineRow { account_head: "2000 Accounts Payable".into(), debit_paise: 0, credit_paise: po.total_paise },
                ],
                actor_id: sess.user_id.clone(),
                created_unix: now,
            });
        }
        self.log_audit(&sess.user_id, "po.receive", id, &po.outlet_id, now, "received");
        HttpResponse::json("200 OK", json!({ "purchase_order": self.tools.purchase_orders.get(id) }))
    }

    fn inv_list_transfers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "transfers": self.tools.stock_transfers.values().collect::<Vec<_>>() }))
    }

    fn inv_create_transfer(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let from_oid = v.get("from_outlet_id").and_then(Value::as_str).unwrap_or("").to_owned();
        let to_oid = v.get("to_outlet_id").and_then(Value::as_str).unwrap_or("").to_owned();
        let qty = v.get("qty_milli").and_then(Value::as_i64).unwrap_or(0);
        if from_oid == to_oid || qty <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TRANSFER" }));
        }
        let row = StockTransferRow {
            id: new_uuid_v7(),
            from_outlet_id: from_oid,
            to_outlet_id: to_oid,
            ingredient_sku: v.get("ingredient_sku").and_then(Value::as_str).unwrap_or("").to_owned(),
            qty_milli: qty,
            status: "pending".to_owned(),
            actor_id: sess.user_id,
            created_unix: now,
        };
        self.tools.stock_transfers.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "transfer": row }))
    }

    fn inv_transition_transfer(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let next = v.get("status").and_then(Value::as_str).unwrap_or("");
        let Some(tr) = self.tools.stock_transfers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TRANSFER_NOT_FOUND" }));
        };
        if next == "received" && tr.status != "received" {
            let src_key = self
                .tools
                .ingredients
                .iter()
                .find(|(_, i)| i.outlet_id == tr.from_outlet_id && i.sku == tr.ingredient_sku)
                .map(|(k, _)| k.clone());
            let dst_key = self
                .tools
                .ingredients
                .iter()
                .find(|(_, i)| i.outlet_id == tr.to_outlet_id && i.sku == tr.ingredient_sku)
                .map(|(k, _)| k.clone());
            if let (Some(sk), Some(dk)) = (src_key, dst_key) {
                if self.tools.ingredients[&sk].stock_milli < tr.qty_milli {
                    return HttpResponse::json("409 Conflict", json!({ "error": "SOURCE_STOCK_INSUFFICIENT" }));
                }
                self.tools.ingredients.get_mut(&sk).unwrap().stock_milli -= tr.qty_milli;
                self.tools.ingredients.get_mut(&dk).unwrap().stock_milli += tr.qty_milli;
                self.tools.record_stock_movement(&tr.from_outlet_id, &sk, "transfer_out", -tr.qty_milli, id, &sess.user_id, now);
                self.tools.record_stock_movement(&tr.to_outlet_id, &dk, "transfer_in", tr.qty_milli, id, &sess.user_id, now);
            } else {
                return HttpResponse::json("404 Not Found", json!({ "error": "SKU_MISSING_IN_OUTLET" }));
            }
        }
        if let Some(m) = self.tools.stock_transfers.get_mut(id) {
            m.status = next.to_owned();
        }
        HttpResponse::json("200 OK", json!({ "transfer": self.tools.stock_transfers.get(id) }))
    }
}
