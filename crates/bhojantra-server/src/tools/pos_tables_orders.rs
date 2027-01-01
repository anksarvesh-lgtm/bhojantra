//! POS Orders Listing/Detail, Multi-Leg Split Payment (auto FY invoice + double-entry
//! journal posting), Customers CRUD, and Dining Tables + Seating PIN Open/Close.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{
    month_key_from_date, query_param, CustomerRow, JournalEntryRow, LedgerLineRow,
    SplitPaymentLegRow, TableRow,
};
use bhojantra_core::ledger_math::{business_date_ist, format_fy_invoice_no, new_uuid_v7, BillingState};
use bhojantra_core::math::is_weak_pin;
use bhojantra_core::security::{hex_encode, sha256};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

impl ServerState {
    pub(crate) fn dispatch_pos_tables(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/orders") => self.pt_list_orders(req, now),
            ("GET", "/v1/customers") => self.pt_list_customers(req, now),
            ("POST", "/v1/customers") => self.pt_create_customer(req, now),
            ("GET", "/v1/tables") => self.pt_list_tables(req, now),
            ("POST", "/v1/tables") => self.pt_create_table(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/orders/") {
                    if let Some(id) = rest.strip_suffix("/split-pay") {
                        if m == "POST" { return Some(self.pt_split_pay(req, id, now)); }
                    } else if !rest.contains('/') && m == "GET" {
                        return Some(self.pt_get_order(req, rest, now));
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/tables/") {
                    if let Some(id) = rest.strip_suffix("/open") {
                        if m == "POST" { return Some(self.pt_open_table(req, id, now)); }
                    } else if let Some(id) = rest.strip_suffix("/close") {
                        if m == "POST" { return Some(self.pt_close_table(req, id, now)); }
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn pt_list_orders(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self
            .orders
            .values()
            .filter(|o| oid.map_or(true, |x| o.outlet_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "orders": list }))
    }

    fn pt_get_order(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(order) = self.orders.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        let legs = self.tools.order_payments.get(id).cloned().unwrap_or_default();
        HttpResponse::json("200 OK", json!({ "order": order, "payments": legs }))
    }

    fn pt_split_pay(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let legs_in: Vec<Value> = v.get("legs").and_then(Value::as_array).cloned().unwrap_or_default();
        if legs_in.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "PAYMENT_LEGS_REQUIRED" }));
        }
        let mut parsed_legs = Vec::with_capacity(legs_in.len());
        let mut sum_paise = 0i64;
        for lv in legs_in {
            let amt = lv.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
            if amt <= 0 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_LEG_AMOUNT" }));
            }
            sum_paise += amt;
            parsed_legs.push(SplitPaymentLegRow {
                method: lv.get("method").and_then(Value::as_str).unwrap_or("cash").to_ascii_lowercase(),
                amount_paise: amt,
                reference: lv.get("reference").and_then(Value::as_str).unwrap_or("").to_owned(),
                paid_unix: now,
            });
        }

        let Some((grand, taxable, gst, outlet_id, biz_date, cur_ver)) = self.orders.get(order_id).map(|o| {
            (
                o.pricing.grand_total_paise,
                o.pricing.taxable_paise,
                o.pricing.total_tax_paise,
                o.outlet_id.clone(),
                o.business_date.clone(),
                o.lifecycle.version,
            )
        }) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };

        if sum_paise != grand {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "SPLIT_PAYMENT_IMBALANCED", "expected_paise": grand, "got_paise": sum_paise }),
            );
        }
        let mk = month_key_from_date(&biz_date);
        if self.tools.is_period_locked(&outlet_id, &mk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }

        let (code, cutoff, serial) = match self.outlets.get_mut(&outlet_id) {
            Some(out) => {
                out.invoice_serial += 1;
                (out.code.clone(), out.day_cutoff_minutes, out.invoice_serial)
            }
            None => return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" })),
        };
        let dt_utc = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let inv_no = format_fy_invoice_no(&code, business_date_ist(dt_utc, cutoff), serial);

        if let Some(o) = self.orders.get_mut(order_id) {
            let _ = o.lifecycle.transition_billing(cur_ver, BillingState::Paid);
            o.invoice_no = Some(inv_no.clone());
            o.payment_method = "split".to_owned();
        }
        self.tools.order_payments.insert(order_id.to_owned(), parsed_legs.clone());

        // Auto-post balanced double-entry accounting journal row
        let mut lines = vec![
            LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: grand, credit_paise: 0 },
            LedgerLineRow { account_head: "4000 POS Sales".into(), debit_paise: 0, credit_paise: taxable },
        ];
        if gst > 0 {
            lines.push(LedgerLineRow { account_head: "2100 GST Payable".into(), debit_paise: 0, credit_paise: gst });
        }
        let _ = self.tools.post_journal_entry(JournalEntryRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            month_key: mk,
            entry_date: biz_date,
            reference: inv_no.clone(),
            memo: "POS split payment settlement".into(),
            lines,
            actor_id: sess.user_id.clone(),
            created_unix: now,
        });

        self.log_audit(&sess.user_id, "order.split_pay", order_id, &outlet_id, now, &inv_no);
        HttpResponse::json(
            "200 OK",
            json!({ "invoice_no": inv_no, "order_id": order_id, "payments": parsed_legs }),
        )
    }

    fn pt_list_customers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "customers": self.tools.customers.values().collect::<Vec<_>>() }))
    }

    fn pt_create_customer(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = CustomerRow {
            id: new_uuid_v7(),
            name: v.get("name").and_then(Value::as_str).unwrap_or("Guest").to_owned(),
            phone: v.get("phone").and_then(Value::as_str).unwrap_or("").to_owned(),
            email: v.get("email").and_then(Value::as_str).unwrap_or("").to_owned(),
            gstin: v.get("gstin").and_then(Value::as_str).unwrap_or("").to_owned(),
            visits: 0,
            total_spent_paise: 0,
            updated_unix: now,
            ..CustomerRow::default()
        };
        self.tools.customers.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "customer": row }))
    }

    fn pt_list_tables(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "tables": self.tools.tables.values().collect::<Vec<_>>() }))
    }

    fn pt_create_table(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = TableRow {
            id: new_uuid_v7(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            label: v.get("label").and_then(Value::as_str).unwrap_or("T-New").to_owned(),
            zone: v.get("zone").and_then(Value::as_str).unwrap_or("Main").to_owned(),
            capacity: v.get("capacity").and_then(Value::as_u64).unwrap_or(4) as u8,
            occupied: false,
            seating_pin_hash: None,
            pin_expires_unix: None,
            active_order_id: None,
        };
        self.tools.tables.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "table.create", &row.id, &row.outlet_id, now, &row.label);
        HttpResponse::json("201 Created", json!({ "table": row }))
    }

    fn pt_open_table(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let pin = v.get("pin").and_then(Value::as_str).unwrap_or("749281").trim();
        if pin.len() != 6 || !pin.bytes().all(|b| b.is_ascii_digit()) || is_weak_pin(pin) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "WEAK_OR_INVALID_PIN" }));
        }
        let ttl_hours = v.get("ttl_hours").and_then(Value::as_u64).unwrap_or(4);
        let Some(tbl) = self.tools.tables.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_NOT_FOUND" }));
        };
        tbl.occupied = true;
        tbl.seating_pin_hash = Some(hex_encode(&sha256(pin.as_bytes())));
        tbl.pin_expires_unix = Some(now + ttl_hours * 3_600);
        HttpResponse::json("200 OK", json!({ "table": tbl, "expires_unix": tbl.pin_expires_unix }))
    }

    fn pt_close_table(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(tbl) = self.tools.tables.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_NOT_FOUND" }));
        };
        tbl.occupied = false;
        tbl.seating_pin_hash = None;
        tbl.pin_expires_unix = None;
        tbl.active_order_id = None;
        HttpResponse::json("200 OK", json!({ "table": tbl }))
    }
}
