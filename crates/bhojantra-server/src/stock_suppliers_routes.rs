//! Section G — Stock & Suppliers Suite completing Features #38–#46:
//! - #38 `GET/DELETE /v1/inventory/ingredients/{id}` (blocks deleting non-zero stock), filtered `GET /v1/inventory/movements`
//! - #39 Upgraded `GET /v1/inventory/alerts?outlet_id=&warn_days=7` (`low_stock`, `expiring_soon`, `expired`)
//! - #40 `GET/PUT/PATCH/DELETE /v1/suppliers/{id}` & `POST /v1/suppliers/{id}/pay` (balanced AP journal)
//! - #41 `GET /v1/purchase-orders/{id}` & `POST /v1/purchase-orders/{id}/cancel`
//! - #42 `GET /v1/erp/stock/valuation` (FIFO lots + weighted avg cost in pure integer paise)
//! - #43 `GET /v1/erp/stock/reorder-auto` (scans live ingredients for auto-draft PO quantities)
//! - #44 `GET /v1/stock-transfers/{id}` & `POST /v1/stock-transfers/{id}/cancel`
//! - #45 `GET /v1/erp/assets` (all registered assets with book value & accumulated depreciation)
//! - #46 `GET /v1/erp/utilities/readings` (electricity, gas & water readings with breakdown)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param, JournalEntryRow, LedgerLineRow};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

impl ServerState {
    pub(crate) fn dispatch_stock_suppliers(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/inventory/movements") => self.ss_movements(req, now),
            ("GET", "/v1/inventory/alerts") => self.ss_alerts(req, now),
            ("GET", "/v1/erp/stock/valuation") => self.ss_valuation(req, now),
            ("GET", "/v1/erp/stock/reorder-auto") => self.ss_reorder_auto(req, now),
            ("GET", "/v1/erp/assets") => self.ss_list_assets(req, now),
            ("GET", "/v1/erp/utilities/readings") => self.ss_list_utilities(req, now),
            _ => {
                if let Some(id) = p.strip_prefix("/v1/inventory/ingredients/") {
                    if !id.is_empty() && !id.contains('/') {
                        return match m {
                            "GET" => Some(self.ss_get_ing(req, id, now)),
                            "DELETE" => Some(self.ss_delete_ing(req, id, now)),
                            _ => None,
                        };
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/suppliers/") {
                    if let Some(id) = rest.strip_suffix("/pay") {
                        if m == "POST" && !id.is_empty() { return Some(self.ss_pay_supplier(req, id, now)); }
                    } else if !rest.is_empty() && !rest.contains('/') {
                        return match m {
                            "GET" => Some(self.ss_get_supplier(req, rest, now)),
                            "PUT" | "PATCH" => Some(self.ss_update_supplier(req, rest, now)),
                            "DELETE" => Some(self.ss_delete_supplier(req, rest, now)),
                            _ => None,
                        };
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/purchase-orders/") {
                    if let Some(id) = rest.strip_suffix("/cancel") {
                        if m == "POST" && !id.is_empty() { return Some(self.ss_cancel_po(req, id, now)); }
                    } else if m == "GET" && !rest.is_empty() && !rest.contains('/') {
                        return Some(self.ss_get_po(req, rest, now));
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/stock-transfers/") {
                    if let Some(id) = rest.strip_suffix("/cancel") {
                        if m == "POST" && !id.is_empty() { return Some(self.ss_cancel_transfer(req, id, now)); }
                    } else if m == "GET" && !rest.is_empty() && !rest.contains('/') {
                        return Some(self.ss_get_transfer(req, rest, now));
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    // ── #38 Ingredients Detail/Delete & Filtered Movements ───────────────────

    fn ss_get_ing(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(ing) = self.tools.ingredients.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "INGREDIENT_NOT_FOUND" }));
        };
        let moves: Vec<_> = self.tools.stock_movements.iter().filter(|m| m.ingredient_id == id).collect();
        HttpResponse::json("200 OK", json!({ "ingredient": ing, "movements": moves }))
    }

    fn ss_delete_ing(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(ing) = self.tools.ingredients.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "INGREDIENT_NOT_FOUND" }));
        };
        if ing.stock_milli > 0 {
            return HttpResponse::json("409 Conflict", json!({ "error": "INGREDIENT_HAS_STOCK" }));
        }
        let oid = ing.outlet_id.clone();
        self.tools.ingredients.remove(id);
        self.log_audit(&sess.user_id, "inventory.ingredient_delete", id, &oid, now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn ss_movements(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let iid = query_param(req, "ingredient_id");
        let kind = query_param(req, "kind");
        let list: Vec<_> = self.tools.stock_movements.iter()
            .filter(|m| oid.map_or(true, |x| m.outlet_id == x))
            .filter(|m| iid.map_or(true, |x| m.ingredient_id == x))
            .filter(|m| kind.map_or(true, |x| m.kind.eq_ignore_ascii_case(x)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "movements": list }))
    }

    // ── #39 Low Stock & Expiry Alerts ────────────────────────────────────────

    fn ss_alerts(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let warn_days = query_param(req, "warn_days").and_then(|s| s.parse::<i64>().ok()).unwrap_or(7).clamp(1, 90);
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string();
        let warn_cutoff = business_date_ist(dt + Duration::days(warn_days), DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string();

        let scoped: Vec<_> = self.tools.ingredients.values()
            .filter(|i| oid.map_or(true, |x| i.outlet_id == x))
            .collect();
        let low_stock: Vec<_> = scoped.iter().copied().filter(|i| i.stock_milli <= i.alert_milli).collect();
        let expired: Vec<_> = scoped.iter().copied().filter(|i| !i.expiry_date.is_empty() && i.expiry_date < today).collect();
        let expiring_soon: Vec<_> = scoped.iter().copied()
            .filter(|i| !i.expiry_date.is_empty() && i.expiry_date >= today && i.expiry_date <= warn_cutoff)
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "low_stock_count": low_stock.len(),
                "expired_count": expired.len(),
                "expiring_soon_count": expiring_soon.len(),
                "warn_days": warn_days,
                "low_stock": low_stock,
                "expired": expired,
                "expiring_soon": expiring_soon,
            }),
        )
    }

    // ── #40 Suppliers Detail / Update / Delete / Pay Dues ────────────────────

    fn ss_get_supplier(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(s) = self.tools.suppliers.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "supplier": s }))
    }

    fn ss_update_supplier(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(s) = self.tools.suppliers.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        };
        if let Some(n) = v.get("name").and_then(Value::as_str) { s.name = clean(n, 120); }
        if let Some(c) = v.get("contact").and_then(Value::as_str) { s.contact = clean(c, 80); }
        if let Some(p) = v.get("phone").and_then(Value::as_str) { s.phone = clean(p, 24); }
        if let Some(e) = v.get("email").and_then(Value::as_str) { s.email = clean(e, 120); }
        if let Some(g) = v.get("gstin").and_then(Value::as_str) { s.gstin = clean(g, 15).to_ascii_uppercase(); }
        if let Some(t) = v.get("payment_terms").and_then(Value::as_str) { s.payment_terms = clean(t, 48); }
        let snap = s.clone();
        self.log_audit(&sess.user_id, "supplier.update", id, "global", now, &snap.name);
        HttpResponse::json("200 OK", json!({ "supplier": snap }))
    }

    fn ss_delete_supplier(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(s) = self.tools.suppliers.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        };
        if s.payable_paise > 0 {
            return HttpResponse::json("409 Conflict", json!({ "error": "SUPPLIER_HAS_DUES" }));
        }
        self.tools.suppliers.remove(id);
        self.log_audit(&sess.user_id, "supplier.delete", id, "global", now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn ss_pay_supplier(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amt = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let Some(payable) = self.tools.suppliers.get(id).map(|s| s.payable_paise) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        };
        if amt <= 0 || amt > payable {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PAYMENT_AMOUNT", "payable_paise": payable }));
        }
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let entry_date = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).to_string();
        let mk = month_key_from_date(&entry_date);
        if self.tools.is_period_locked(&outlet_id, &mk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        if let Some(s) = self.tools.suppliers.get_mut(id) {
            s.payable_paise -= amt;
        }
        let _ = self.tools.post_journal_entry(JournalEntryRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            month_key: mk,
            entry_date,
            reference: format!("SUP-PAY-{id}"),
            memo: "Supplier payable settlement".to_owned(),
            lines: vec![
                LedgerLineRow { account_head: "2000 Accounts Payable".into(), debit_paise: amt, credit_paise: 0 },
                LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: 0, credit_paise: amt },
            ],
            actor_id: sess.user_id.clone(),
            created_unix: now,
        });
        let remaining = self.tools.suppliers[id].payable_paise;
        self.log_audit(&sess.user_id, "supplier.pay", id, &outlet_id, now, &format!("paid={amt};rem={remaining}"));
        HttpResponse::json("200 OK", json!({ "supplier_id": id, "paid_paise": amt, "remaining_payable_paise": remaining }))
    }

    // ── #41 Purchase Order Detail & Cancel ───────────────────────────────────

    fn ss_get_po(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(po) = self.tools.purchase_orders.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PO_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "purchase_order": po }))
    }

    fn ss_cancel_po(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(po) = self.tools.purchase_orders.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PO_NOT_FOUND" }));
        };
        if po.status == "received" {
            return HttpResponse::json("409 Conflict", json!({ "error": "PO_ALREADY_RECEIVED" }));
        }
        po.status = "cancelled".to_owned();
        let oid = po.outlet_id.clone();
        self.log_audit(&sess.user_id, "po.cancel", id, &oid, now, "cancelled");
        HttpResponse::json("200 OK", json!({ "purchase_order": self.tools.purchase_orders[id] }))
    }

    // ── #42 Stock Valuation (FIFO / Weighted Average) ────────────────────────

    fn ss_valuation(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let sku_filter = query_param(req, "sku");
        let mut skus: Vec<String> = self.phase4.lot_inventory.lots.iter().map(|l| l.sku.clone()).collect();
        skus.sort();
        skus.dedup();
        let rows: Vec<Value> = skus.into_iter()
            .filter(|s| sku_filter.map_or(true, |q| s.eq_ignore_ascii_case(q)))
            .map(|sku| {
                let qty_milli = self.phase4.lot_inventory.active_qty_milli(&sku);
                let wavg = self.phase4.lot_inventory.weighted_avg_cost_paise(&sku);
                let val_paise = ((i128::from(qty_milli) * i128::from(wavg)) / 1_000) as i64;
                let lot_count = self.phase4.lot_inventory.lots.iter().filter(|l| l.sku == sku).count();
                json!({ "sku": sku, "active_qty_milli": qty_milli, "weighted_avg_cost_paise": wavg, "valuation_paise": val_paise, "lot_count": lot_count })
            })
            .collect();
        let total_valuation: i64 = rows.iter().filter_map(|r| r["valuation_paise"].as_i64()).sum();
        HttpResponse::json("200 OK", json!({ "total_valuation_paise": total_valuation, "items": rows }))
    }

    // ── #43 Live Auto-Reorder Scan ───────────────────────────────────────────

    fn ss_reorder_auto(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let drafts: Vec<Value> = self.tools.ingredients.values()
            .filter(|i| oid.map_or(true, |x| i.outlet_id == x))
            .filter(|i| i.stock_milli <= i.alert_milli)
            .map(|i| {
                let target = i.alert_milli.saturating_mul(2).max(1_000);
                let order_milli = (target - i.stock_milli).max(0);
                let est_cost = ((i128::from(order_milli) * i128::from(i.unit_cost_paise)) / 1_000) as i64;
                json!({ "ingredient_id": i.id, "sku": i.sku, "name": i.name, "outlet_id": i.outlet_id, "current_milli": i.stock_milli, "alert_milli": i.alert_milli, "suggested_order_milli": order_milli, "estimated_cost_paise": est_cost })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": drafts.len(), "draft_pos": drafts }))
    }

    // ── #44 Stock Transfer Detail & Cancel ───────────────────────────────────

    fn ss_get_transfer(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(tr) = self.tools.stock_transfers.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TRANSFER_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "transfer": tr }))
    }

    fn ss_cancel_transfer(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(tr) = self.tools.stock_transfers.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TRANSFER_NOT_FOUND" }));
        };
        if tr.status == "received" {
            return HttpResponse::json("409 Conflict", json!({ "error": "TRANSFER_ALREADY_RECEIVED" }));
        }
        tr.status = "cancelled".to_owned();
        let oid = tr.from_outlet_id.clone();
        self.log_audit(&sess.user_id, "transfer.cancel", id, &oid, now, "cancelled");
        HttpResponse::json("200 OK", json!({ "transfer": self.tools.stock_transfers[id] }))
    }

    // ── #45 Fixed Assets Listing & #46 Utilities Listing ─────────────────────

    fn ss_list_assets(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let assets: Vec<Value> = self.phase4.assets.iter().map(|a| {
            json!({
                "asset_id": a.asset_id, "name": a.name,
                "purchase_cost_paise": a.purchase_cost_paise,
                "salvage_value_paise": a.salvage_value_paise,
                "accumulated_dep_paise": a.accumulated_dep_paise,
                "book_value_paise": a.book_value_paise(),
                "monthly_depreciation_paise": a.monthly_depreciation_paise(),
                "next_maintenance_date": a.next_maintenance_date,
            })
        }).collect();
        HttpResponse::json("200 OK", json!({ "count": assets.len(), "assets": assets }))
    }

    fn ss_list_utilities(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let list: Vec<Value> = self.phase4.utilities.iter()
            .filter(|u| oid.map_or(true, |x| u.outlet_id == x))
            .map(|u| json!({
                "outlet_id": u.outlet_id,
                "business_date": u.business_date,
                "total_cost_paise": u.total_cost_paise().unwrap_or(0),
                "breakdown_paise": u.breakdown_paise().ok(),
            }))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "readings": list }))
    }
}
