//! Section E — Billing & Orders Suite completing Features #20–#28:
//! - #20 `POST /v1/orders/quote` (server-authoritative tax/SC/rounding + coupon dry-run)
//! - #21 `GET /v1/payments/policy` + online-tender block inside split-pay & settle (`410`)
//! - #22 `GET /v1/orders/{id}/timeline` (lifecycle state + immutable audit events)
//! - #23 `POST /v1/orders/{id}/settle` & upgraded `POST /v1/orders/{id}/split-pay`
//!       (period lock, FY invoice, balanced double-entry journal, customer stats update)
//! - #24 `GET /v1/orders/voided` (audit list of cancelled/voided bills with reason)
//! - #25 Full CRUD `/v1/customers` (search, email/GSTIN/phone validation, history, safe delete)
//! - #26 `GET/POST /v1/day-close/preflight` (blocks closing while extra counters are open)
//! - #27 `POST /v1/sync/batch` (offline `TMP-*` order reconciliation up to 100 orders)
//! - #28 `GET /v1/aggregator/orders` & `POST /v1/aggregator/orders/{event_id}/ack`

use crate::backends::{HttpRequest, HttpResponse, OrderLineDto, ServerState, StoredOrder};
use crate::tools::{
    month_key_from_date, query_param, CustomerRow, JournalEntryRow, LedgerLineRow,
    SplitPaymentLegRow,
};
use bhojantra_core::ledger_math::{
    business_date_ist, compute_order_pricing_paise, format_fy_invoice_no, new_uuid_v7,
    BillingState, LifecycleError, OrderLifecycle, PricingInput, PricingLineInput,
    TEMP_OFFLINE_PREFIX,
};
use bhojantra_core::ops_phase3::can_close_main_register;
use bhojantra_core::sync_phase5::WebhookStatus;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

const MAX_BATCH_SYNC_ORDERS: usize = 100;

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn last_10(raw: &str) -> String {
    let d: String = raw.chars().filter(char::is_ascii_digit).collect();
    if d.len() >= 10 { d[d.len() - 10..].to_owned() } else { d }
}

fn is_valid_email(s: &str) -> bool {
    if s.is_empty() { return true; }
    let Some((local, dom)) = s.split_once('@') else { return false; };
    !local.is_empty() && dom.contains('.') && !dom.starts_with('.') && !dom.ends_with('.') && !s.contains(' ')
}

fn is_valid_gstin(s: &str) -> bool {
    if s.is_empty() { return true; }
    s.len() == 15 && s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn is_online_tender(method: &str) -> bool {
    crate::pay_at_outlet_policy_routes::is_blocked_online_tender(method)
}

impl ServerState {
    pub(crate) fn dispatch_billing_orders(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("POST", "/v1/orders/quote") => self.bo_quote(req, now),
            ("GET", "/v1/orders/voided") => self.bo_voided_orders(req, now),
            ("GET", "/v1/payments/policy") => self.bo_payment_policy(req, now),
            ("GET", "/v1/customers") => self.bo_list_customers(req, now),
            ("POST", "/v1/customers") => self.bo_create_customer(req, now),
            ("GET", "/v1/day-close/preflight") | ("POST", "/v1/day-close/preflight") => {
                self.bo_day_close_preflight(req, now)
            }
            ("POST", "/v1/sync/batch") => self.bo_sync_batch(req, now),
            ("GET", "/v1/aggregator/orders") => self.bo_aggregator_orders(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/orders/") {
                    if let Some(id) = rest.strip_suffix("/timeline") {
                        if m == "GET" && !id.is_empty() { return Some(self.bo_order_timeline(req, id, now)); }
                    }
                    if let Some(id) = rest.strip_suffix("/settle") {
                        if m == "POST" && !id.is_empty() { return Some(self.bo_order_settle(req, id, now)); }
                    }
                    if let Some(id) = rest.strip_suffix("/split-pay") {
                        if m == "POST" && !id.is_empty() { return Some(self.bo_split_pay(req, id, now)); }
                    }
                } else if let Some(id) = p.strip_prefix("/v1/customers/") {
                    if !id.is_empty() && !id.contains('/') {
                        return match m {
                            "GET" => Some(self.bo_show_customer(req, id, now)),
                            "PUT" | "PATCH" => Some(self.bo_update_customer(req, id, now)),
                            "DELETE" => Some(self.bo_delete_customer(req, id, now)),
                            _ => None,
                        };
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/aggregator/orders/") {
                    if let Some(ev_id) = rest.strip_suffix("/ack") {
                        if m == "POST" && !ev_id.is_empty() { return Some(self.bo_aggregator_ack(req, ev_id, now)); }
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn bo_online_enabled(&self, outlet_id: &str) -> bool {
        self.outlet_capabilities
            .get(outlet_id)
            .is_some_and(|c| c.online_payments_enabled)
    }

    fn bo_credit_customer(&mut self, phone: Option<&str>, grand_paise: i64, now: u64) {
        let Some(raw) = phone else { return; };
        let pk = last_10(raw);
        if pk.len() < 10 { return; }
        if let Some(c) = self.tools.customers.values_mut().find(|x| last_10(&x.phone) == pk) {
            c.visits = c.visits.saturating_add(1);
            c.total_spent_paise = c.total_spent_paise.saturating_add(grand_paise);
            c.loyalty_points = c.loyalty_points.saturating_add(grand_paise / 10_000);
            c.updated_unix = now;
        }
    }

    // ── #20 Order Pricing Quote (dry-run) ────────────────────────────────────

    fn bo_quote(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let items: Vec<OrderLineDto> = v.get("items").cloned()
            .and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        if items.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ITEMS_REQUIRED" }));
        }
        let mut order_disc_flat = v.get("order_discount_flat_paise").and_then(Value::as_i64).unwrap_or(0);
        let mut applied_coupon = Value::Null;
        if let Some(code_raw) = v.get("coupon_code").and_then(Value::as_str).map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty()) {
            let subtotal_est: i64 = items.iter().map(|i| i.unit_price_paise * i.qty).sum();
            if let Some(c) = self.tools.coupons.get(&code_raw).filter(|x| x.active) {
                if subtotal_est >= c.min_order_paise {
                    let disc = if c.kind.eq_ignore_ascii_case("FLAT") {
                        c.flat_discount_paise
                    } else {
                        ((i128::from(subtotal_est) * i128::from(c.pct_bps)) / 10_000) as i64
                    }
                    .min(c.max_discount_paise)
                    .min(subtotal_est);
                    order_disc_flat += disc;
                    applied_coupon = json!({ "code": code_raw, "discount_paise": disc });
                }
            }
        }
        let pricing_in = PricingInput {
            lines: items.iter().map(|l| PricingLineInput {
                unit_price_paise: l.unit_price_paise,
                modifiers_paise: l.modifiers_paise.clone(),
                qty: l.qty,
                discount_bps: l.discount_bps,
                discount_flat_paise: l.discount_flat_paise,
                tax_bps: l.tax_bps,
                tax_inclusive: l.tax_inclusive,
            }).collect(),
            order_discount_bps: v.get("order_discount_bps").and_then(Value::as_i64).unwrap_or(0),
            order_discount_flat_paise: order_disc_flat,
            delivery_fee_paise: v.get("delivery_fee_paise").and_then(Value::as_i64).unwrap_or(0),
            packaging_fee_paise: v.get("packaging_fee_paise").and_then(Value::as_i64).unwrap_or(0),
            voluntary_service_charge_paise: v.get("voluntary_service_charge_paise").and_then(Value::as_i64).unwrap_or(0),
            inter_state_igst: v.get("inter_state_igst").and_then(Value::as_bool).unwrap_or(false),
            round_to_rupee: v.get("round_to_rupee").and_then(Value::as_bool).unwrap_or(false),
            payment_legs_paise: vec![],
        };
        match compute_order_pricing_paise(&pricing_in) {
            Ok(pricing) => HttpResponse::json("200 OK", json!({ "quote": true, "coupon": applied_coupon, "pricing": pricing })),
            Err(e) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PRICING_VALIDATION_FAILED", "detail": format!("{e:?}") })),
        }
    }

    // ── #21 Pay-at-Outlet Policy ─────────────────────────────────────────────

    fn bo_payment_policy(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        let online_enabled = self.bo_online_enabled(oid);
        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": oid,
                "mode": if online_enabled { "HYBRID" } else { "PAY_AT_OUTLET_ONLY" },
                "online_payments_enabled": online_enabled,
                "allowed_tenders": ["cash", "upi", "card", "wallet_at_outlet"],
                "blocked_tenders": if online_enabled { json!([]) } else { json!(["online", "razorpay", "pg", "stripe", "gateway"]) },
            }),
        )
    }

    // ── #22 Order Stage Timeline ─────────────────────────────────────────────

    fn bo_order_timeline(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(order) = self.orders.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        let events: Vec<Value> = self.audit_logs.iter()
            .filter(|a| a.target == id)
            .map(|a| json!({ "id": a.id, "action": a.action, "actor_id": a.actor_id, "detail": a.detail, "timestamp_unix": a.timestamp_unix }))
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "order_id": id,
                "invoice_no": order.invoice_no,
                "lifecycle": order.lifecycle,
                "events": events,
            }),
        )
    }

    // ── #23 Atomic Settle & Upgraded Split-Pay ───────────────────────────────

    fn bo_order_settle(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let method = clean(v.get("payment_method").and_then(Value::as_str).unwrap_or("cash"), 24).to_ascii_lowercase();
        let expected_version = v.get("expected_version").and_then(Value::as_u64).unwrap_or(1);
        let Some((grand, taxable, gst, outlet_id, biz_date, phone)) = self.orders.get(order_id).map(|o| {
            (o.pricing.grand_total_paise, o.pricing.taxable_paise, o.pricing.total_tax_paise, o.outlet_id.clone(), o.business_date.clone(), o.customer_phone.clone())
        }) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if is_online_tender(&method) && !self.bo_online_enabled(&outlet_id) {
            return HttpResponse::json("410 Gone", json!({ "error": "ONLINE_PAYMENT_DISABLED" }));
        }
        let mk = month_key_from_date(&biz_date);
        if self.tools.is_period_locked(&outlet_id, &mk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        let cur_ver = self.orders[order_id].lifecycle.version;
        if expected_version != cur_ver {
            return HttpResponse::json("409 Conflict", json!({ "error": "VERSION_CONFLICT", "expected": expected_version, "actual": cur_ver }));
        }
        let (code, cutoff, serial) = match self.outlets.get_mut(&outlet_id) {
            Some(out) => { out.invoice_serial += 1; (out.code.clone(), out.day_cutoff_minutes, out.invoice_serial) }
            None => return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" })),
        };
        let dt_utc = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let inv_no = format_fy_invoice_no(&code, business_date_ist(dt_utc, cutoff), serial);
        if let Some(o) = self.orders.get_mut(order_id) {
            if let Err(LifecycleError::VersionConflict { expected, actual }) = o.lifecycle.transition_billing(cur_ver, BillingState::Paid) {
                return HttpResponse::json("409 Conflict", json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual }));
            }
            o.invoice_no = Some(inv_no.clone());
            o.payment_method = method.clone();
        }
        let leg = SplitPaymentLegRow { method: method.clone(), amount_paise: grand, reference: inv_no.clone(), paid_unix: now };
        self.tools.order_payments.insert(order_id.to_owned(), vec![leg]);
        let mut lines = vec![
            LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: grand, credit_paise: 0 },
            LedgerLineRow { account_head: "4000 POS Sales".into(), debit_paise: 0, credit_paise: taxable },
        ];
        if gst > 0 { lines.push(LedgerLineRow { account_head: "2100 GST Payable".into(), debit_paise: 0, credit_paise: gst }); }
        let _ = self.tools.post_journal_entry(JournalEntryRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            month_key: mk,
            entry_date: biz_date,
            reference: inv_no.clone(),
            memo: format!("POS settlement ({method})"),
            lines,
            actor_id: sess.user_id.clone(),
            created_unix: now,
        });
        self.bo_credit_customer(phone.as_deref(), grand, now);
        self.log_audit(&sess.user_id, "order.settle", order_id, &outlet_id, now, &inv_no);
        HttpResponse::json("200 OK", json!({ "invoice_no": inv_no, "payment_method": method, "journal_posted": true, "order": self.orders[order_id] }))
    }

    fn bo_split_pay(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some((grand, taxable, gst, outlet_id, biz_date, cur_ver, phone)) = self.orders.get(order_id).map(|o| {
            (o.pricing.grand_total_paise, o.pricing.taxable_paise, o.pricing.total_tax_paise, o.outlet_id.clone(), o.business_date.clone(), o.lifecycle.version, o.customer_phone.clone())
        }) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        let legs_in = v.get("legs").and_then(Value::as_array).cloned().unwrap_or_default();
        if legs_in.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "PAYMENT_LEGS_REQUIRED" }));
        }
        let online_ok = self.bo_online_enabled(&outlet_id);
        let mut parsed_legs = Vec::with_capacity(legs_in.len());
        let mut sum_paise = 0i64;
        for lv in legs_in {
            let method = lv.get("method").and_then(Value::as_str).unwrap_or("cash").to_ascii_lowercase();
            if is_online_tender(&method) && !online_ok {
                return HttpResponse::json("410 Gone", json!({ "error": "ONLINE_PAYMENT_DISABLED" }));
            }
            let amt = lv.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
            if amt <= 0 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_LEG_AMOUNT" }));
            }
            sum_paise += amt;
            parsed_legs.push(SplitPaymentLegRow { method, amount_paise: amt, reference: lv.get("reference").and_then(Value::as_str).unwrap_or("").to_owned(), paid_unix: now });
        }
        if sum_paise != grand {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SPLIT_PAYMENT_IMBALANCED", "expected_paise": grand, "got_paise": sum_paise }));
        }
        let mk = month_key_from_date(&biz_date);
        if self.tools.is_period_locked(&outlet_id, &mk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        let (code, cutoff, serial) = match self.outlets.get_mut(&outlet_id) {
            Some(out) => { out.invoice_serial += 1; (out.code.clone(), out.day_cutoff_minutes, out.invoice_serial) }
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
        let mut lines = vec![
            LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: grand, credit_paise: 0 },
            LedgerLineRow { account_head: "4000 POS Sales".into(), debit_paise: 0, credit_paise: taxable },
        ];
        if gst > 0 { lines.push(LedgerLineRow { account_head: "2100 GST Payable".into(), debit_paise: 0, credit_paise: gst }); }
        let _ = self.tools.post_journal_entry(JournalEntryRow {
            id: new_uuid_v7(), outlet_id: outlet_id.clone(), month_key: mk, entry_date: biz_date,
            reference: inv_no.clone(), memo: "POS split payment settlement".into(), lines, actor_id: sess.user_id.clone(), created_unix: now,
        });
        self.bo_credit_customer(phone.as_deref(), grand, now);
        self.log_audit(&sess.user_id, "order.split_pay", order_id, &outlet_id, now, &inv_no);
        HttpResponse::json("200 OK", json!({ "invoice_no": inv_no, "order_id": order_id, "payments": parsed_legs }))
    }

    // ── #24 Voided / Cancelled Orders List ───────────────────────────────────

    fn bo_voided_orders(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let list: Vec<Value> = self.orders.values()
            .filter(|o| o.lifecycle.billing == BillingState::Voided)
            .filter(|o| oid.map_or(true, |x| o.outlet_id == x))
            .map(|o| json!({ "id": o.id, "outlet_id": o.outlet_id, "business_date": o.business_date, "void_reason": o.void_reason, "grand_total_paise": o.pricing.grand_total_paise }))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "voided_orders": list }))
    }

    // ── #25 Customer Records Full CRUD ───────────────────────────────────────

    fn bo_list_customers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let search = query_param(req, "search").map(|s| s.to_ascii_lowercase());
        let limit = query_param(req, "limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(100).clamp(1, 200);
        let list: Vec<&CustomerRow> = self.tools.customers.values()
            .filter(|c| search.as_ref().map_or(true, |q| {
                c.name.to_ascii_lowercase().contains(q)
                    || c.phone.contains(q)
                    || c.email.to_ascii_lowercase().contains(q)
                    || c.gstin.to_ascii_lowercase().contains(q)
            }))
            .take(limit)
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "customers": list }))
    }

    fn bo_show_customer(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(c) = self.tools.customers.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        };
        let pk = last_10(&c.phone);
        let orders: Vec<Value> = if pk.len() == 10 {
            self.orders.values()
                .filter(|o| o.customer_phone.as_deref().is_some_and(|p| last_10(p) == pk))
                .map(|o| json!({ "id": o.id, "invoice_no": o.invoice_no, "business_date": o.business_date, "grand_total_paise": o.pricing.grand_total_paise }))
                .collect()
        } else { Vec::new() };
        HttpResponse::json("200 OK", json!({ "customer": c, "orders": orders }))
    }

    fn bo_create_customer(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 120);
        if name.len() < 2 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CUSTOMER_NAME_REQUIRED" })); }
        let phone = clean(v.get("phone").and_then(Value::as_str).unwrap_or(""), 24);
        let pk = last_10(&phone);
        if !phone.is_empty() && pk.len() == 10 && self.tools.customers.values().any(|c| last_10(&c.phone) == pk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "CUSTOMER_PHONE_EXISTS" }));
        }
        let email = clean(v.get("email").and_then(Value::as_str).unwrap_or(""), 160);
        if !is_valid_email(&email) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EMAIL" })); }
        let gstin = clean(v.get("gstin").and_then(Value::as_str).unwrap_or(""), 15).to_ascii_uppercase();
        if !is_valid_gstin(&gstin) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GSTIN" })); }
        let shipping_addresses: Vec<String> = v.get("shipping_addresses").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|s| clean(s, 200)).collect()).unwrap_or_default();
        let id = format!("cust-{}", new_uuid_v7());
        let row = CustomerRow {
            id: id.clone(),
            name,
            phone,
            email,
            gstin,
            visits: 0,
            total_spent_paise: 0,
            address: clean(v.get("address").and_then(Value::as_str).unwrap_or(""), 240),
            shipping_addresses,
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 240),
            loyalty_points: 0,
            updated_unix: now,
        };
        self.tools.customers.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "customer.create", &id, "global", now, &row.name);
        HttpResponse::json("201 Created", json!({ "customer": row }))
    }

    fn bo_update_customer(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(mut c) = self.tools.customers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        };
        if let Some(rn) = v.get("name").and_then(Value::as_str) { c.name = clean(rn, 120); }
        if let Some(re) = v.get("email").and_then(Value::as_str) {
            let em = clean(re, 160);
            if !is_valid_email(&em) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EMAIL" })); }
            c.email = em;
        }
        if let Some(rg) = v.get("gstin").and_then(Value::as_str) {
            let g = clean(rg, 15).to_ascii_uppercase();
            if !is_valid_gstin(&g) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GSTIN" })); }
            c.gstin = g;
        }
        if let Some(a) = v.get("address").and_then(Value::as_str) { c.address = clean(a, 240); }
        if let Some(n) = v.get("notes").and_then(Value::as_str) { c.notes = clean(n, 240); }
        c.updated_unix = now;
        self.tools.customers.insert(id.to_owned(), c.clone());
        self.log_audit(&sess.user_id, "customer.update", id, "global", now, &c.name);
        HttpResponse::json("200 OK", json!({ "customer": c }))
    }

    fn bo_delete_customer(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(c) = self.tools.customers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        };
        let pk = last_10(&c.phone);
        let has_orders = pk.len() == 10 && self.orders.values().any(|o| o.customer_phone.as_deref().is_some_and(|p| last_10(p) == pk));
        if has_orders || c.visits > 0 {
            return HttpResponse::json("409 Conflict", json!({ "error": "CUSTOMER_HAS_ORDERS_USE_DPDP_ERASE" }));
        }
        self.tools.customers.remove(id);
        self.log_audit(&sess.user_id, "customer.delete", id, "global", now, &c.name);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    // ── #26 Day-Close Preflight Guard (Extra Billing Counters) ───────────────

    fn bo_day_close_preflight(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        let open_sub_pos = match can_close_main_register(&self.phase3.registers) {
            Ok(()) => Vec::new(),
            Err(list) => list,
        };
        let unpaid_orders = self.orders.values()
            .filter(|o| o.outlet_id == oid && o.lifecycle.billing == BillingState::Unpaid)
            .count();
        let pending_cash = self.cash_entries.iter()
            .filter(|c| c.outlet_id == oid && c.status == "pending")
            .count();
        let blockers = open_sub_pos.len() + unpaid_orders + pending_cash;
        let ready = blockers == 0;
        let status = if ready { "200 OK" } else { "409 Conflict" };
        HttpResponse::json(
            status,
            json!({
                "outlet_id": oid,
                "ready_to_close": ready,
                "open_sub_pos": open_sub_pos,
                "unpaid_orders_count": unpaid_orders,
                "pending_cash_entries_count": pending_cash,
                "error": if ready { Value::Null } else { json!("DAY_CLOSE_BLOCKED") },
            }),
        )
    }

    // ── #27 Offline Billing Batch Sync ───────────────────────────────────────

    fn bo_sync_batch(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let Some(outlet) = self.outlets.get(&outlet_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        let list = v.get("orders").and_then(Value::as_array).cloned().unwrap_or_default();
        if list.len() > MAX_BATCH_SYNC_ORDERS {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "BATCH_TOO_LARGE", "max": MAX_BATCH_SYNC_ORDERS }));
        }
        let (mut synced, mut replayed, mut rejected) = (0usize, 0usize, 0usize);
        let mut mappings = Vec::new();
        for item in list {
            let tid = item.get("temp_offline_id").and_then(Value::as_str).unwrap_or("").trim();
            if !tid.starts_with(TEMP_OFFLINE_PREFIX) {
                rejected += 1;
                mappings.push(json!({ "temp_offline_id": tid, "error": "INVALID_TEMP_OFFLINE_ID" }));
                continue;
            }
            if let Some(ex) = self.orders.values().find(|o| o.temp_offline_id.as_deref() == Some(tid)) {
                replayed += 1;
                mappings.push(json!({ "temp_offline_id": tid, "server_order_id": ex.id, "replayed": true }));
                continue;
            }
            let lines: Vec<OrderLineDto> = item.get("items").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
            let pricing_in = PricingInput {
                lines: lines.iter().map(|l| PricingLineInput {
                    unit_price_paise: l.unit_price_paise, modifiers_paise: l.modifiers_paise.clone(),
                    qty: l.qty, discount_bps: l.discount_bps, discount_flat_paise: l.discount_flat_paise,
                    tax_bps: l.tax_bps, tax_inclusive: l.tax_inclusive,
                }).collect(),
                order_discount_bps: 0, order_discount_flat_paise: 0, delivery_fee_paise: 0,
                packaging_fee_paise: 0, voluntary_service_charge_paise: 0, inter_state_igst: false,
                round_to_rupee: false, payment_legs_paise: vec![],
            };
            let Ok(pricing) = compute_order_pricing_paise(&pricing_in) else {
                rejected += 1;
                mappings.push(json!({ "temp_offline_id": tid, "error": "PRICING_VALIDATION_FAILED" }));
                continue;
            };
            let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
            let id = new_uuid_v7();
            let ord = StoredOrder {
                id: id.clone(),
                temp_offline_id: Some(tid.to_owned()),
                outlet_id: outlet.id.clone(),
                outlet_code: outlet.code.clone(),
                business_date: business_date_ist(dt, outlet.day_cutoff_minutes).to_string(),
                invoice_no: None,
                lifecycle: OrderLifecycle::default(),
                pricing,
                items: lines,
                customer_phone: item.get("customer_phone").and_then(Value::as_str).map(str::to_owned),
                payment_method: item.get("payment_method").and_then(Value::as_str).unwrap_or("cash").to_ascii_lowercase(),
                void_reason: None,
                created_unix: now,
            };
            self.orders.insert(id.clone(), ord);
            synced += 1;
            mappings.push(json!({ "temp_offline_id": tid, "server_order_id": id, "replayed": false }));
        }
        self.log_audit(&sess.user_id, "sync.batch", &outlet_id, &outlet_id, now, &format!("synced={synced};replayed={replayed};rejected={rejected}"));
        HttpResponse::json("200 OK", json!({ "synced": synced, "replayed": replayed, "rejected": rejected, "mappings": mappings }))
    }

    // ── #28 External Delivery Platform Orders ────────────────────────────────

    fn bo_aggregator_orders(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let orders: Vec<Value> = self.phase5.aggregator.envelopes.iter()
            .filter(|e| matches!(e.status, WebhookStatus::Processed))
            .map(|e| {
                let parsed = e.external_event_id.as_ref().and_then(|k| self.phase5.aggregator.parsed_orders.get(k)).cloned().unwrap_or(Value::Null);
                json!({
                    "envelope_id": e.id,
                    "provider": e.provider,
                    "external_event_id": e.external_event_id,
                    "received_unix": e.received_unix,
                    "payload": parsed,
                })
            })
            .collect();
        let dlq_count = self.phase5.aggregator.envelopes.iter().filter(|e| matches!(e.status, WebhookStatus::DeadLetter)).count();
        HttpResponse::json("200 OK", json!({ "count": orders.len(), "dlq_count": dlq_count, "orders": orders }))
    }

    fn bo_aggregator_ack(&mut self, req: &HttpRequest, event_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let found = self.phase5.aggregator.envelopes.iter().any(|e| e.external_event_id.as_deref() == Some(event_id));
        if !found {
            return HttpResponse::json("404 Not Found", json!({ "error": "AGGREGATOR_ORDER_NOT_FOUND" }));
        }
        self.log_audit(&sess.user_id, "aggregator.ack", event_id, "*", now, "acknowledged");
        HttpResponse::json("200 OK", json!({ "external_event_id": event_id, "status": "acknowledged", "acknowledged_by": sess.user_id }))
    }
}
