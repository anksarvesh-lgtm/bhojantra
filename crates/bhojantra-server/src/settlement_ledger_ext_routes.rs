//! Feature #23 Hardened Settlement, Split Payments, Gap-Free FY Invoices & Balanced Journals
//! (dispatched ahead of `dispatch_billing_orders`, `dispatch_tools` & `handle_order_mark_paid`):
//! - Fixes silent dropped journal entries when `charges_paise > 0` or `rounding_paise != 0`:
//!   posts exact balanced debits per tender (`1001 Cash`, `1002 UPI`, `1003 Card`, `1004 Wallet`)
//!   and exact credits (`4000 POS Sales`, `2101 CGST`, `2102 SGST`, `2103 IGST`,
//!   `4100 Charges`, `4900 Rounding Adjustment` Dr/Cr).
//! - Fixes FY invoice serial gaps: validates state, online-tender block, allowed outlet tender,
//!   period lock, CAS `expected_version`, and exact split-leg sum BEFORE incrementing `invoice_serial`.
//! - Blocks double-settlement (`409 ORDER_ALREADY_PAID`) and settling voided orders (`409`).
//! - Adds `POST /v1/orders/{id}/refund` (balanced reversing journal, partial/full, RBAC `can_reverse_payment`).
//! - Adds `GET /v1/orders/{id}/payments`, `GET /v1/orders/{id}/journal`, and `GET /v1/invoices`.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::pay_at_outlet_policy_routes::is_blocked_online_tender;
use crate::tools::{
    month_key_from_date, query_param, JournalEntryRow, LedgerLineRow, SplitPaymentLegRow,
};
use bhojantra_core::ledger_math::{
    business_date_ist, format_fy_invoice_no, new_uuid_v7, BillingState, LifecycleError,
    PricingBreakdownPaise,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefundRecord {
    pub id: String,
    pub order_id: String,
    pub invoice_no: String,
    pub outlet_id: String,
    pub method: String,
    pub amount_paise: i64,
    pub reason: String,
    pub actor_id: String,
    pub journal_id: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SettlementExtState {
    pub refunds: Vec<RefundRecord>,
    pub order_journals: BTreeMap<String, Vec<String>>, // order_id -> journal_ids
}

impl SettlementExtState {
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

fn tender_account_head(method: &str) -> &'static str {
    match method.trim().to_ascii_lowercase().as_str() {
        "cash" => "1001 Cash in Drawer",
        "upi" => "1002 UPI / Bank Clearing",
        "card" => "1003 Card EDC Clearing",
        "wallet_at_outlet" => "1004 Outlet Wallet Clearing",
        "complimentary" => "5090 Complimentary Expense",
        "credit_account" => "1100 Accounts Receivable",
        _ => "1000 Cash & Bank Clearing",
    }
}

fn build_balanced_sale_lines(legs: &[SplitPaymentLegRow], p: &PricingBreakdownPaise) -> Vec<LedgerLineRow> {
    let mut lines = Vec::new();
    let mut by_head: BTreeMap<&'static str, i64> = BTreeMap::new();
    for l in legs {
        *by_head.entry(tender_account_head(&l.method)).or_insert(0) += l.amount_paise;
    }
    for (head, amt) in by_head {
        if amt > 0 {
            lines.push(LedgerLineRow {
                account_head: head.to_owned(),
                debit_paise: amt,
                credit_paise: 0,
            });
        }
    }
    if p.taxable_paise > 0 {
        lines.push(LedgerLineRow {
            account_head: "4000 POS Sales".to_owned(),
            debit_paise: 0,
            credit_paise: p.taxable_paise,
        });
    }
    if p.cgst_paise > 0 {
        lines.push(LedgerLineRow {
            account_head: "2101 CGST Output Payable".to_owned(),
            debit_paise: 0,
            credit_paise: p.cgst_paise,
        });
    }
    if p.sgst_paise > 0 {
        lines.push(LedgerLineRow {
            account_head: "2102 SGST Output Payable".to_owned(),
            debit_paise: 0,
            credit_paise: p.sgst_paise,
        });
    }
    if p.igst_paise > 0 {
        lines.push(LedgerLineRow {
            account_head: "2103 IGST Output Payable".to_owned(),
            debit_paise: 0,
            credit_paise: p.igst_paise,
        });
    }
    if p.charges_paise > 0 {
        lines.push(LedgerLineRow {
            account_head: "4100 Service, Packaging & Delivery Charges".to_owned(),
            debit_paise: 0,
            credit_paise: p.charges_paise,
        });
    }
    if p.rounding_paise > 0 {
        lines.push(LedgerLineRow {
            account_head: "4900 Rounding Adjustment".to_owned(),
            debit_paise: 0,
            credit_paise: p.rounding_paise,
        });
    } else if p.rounding_paise < 0 {
        lines.push(LedgerLineRow {
            account_head: "4900 Rounding Adjustment".to_owned(),
            debit_paise: -p.rounding_paise,
            credit_paise: 0,
        });
    }
    lines
}

fn last_10(raw: &str) -> String {
    let d: String = raw.chars().filter(char::is_ascii_digit).collect();
    if d.len() >= 10 { d[d.len() - 10..].to_owned() } else { d }
}

impl ServerState {
    pub(crate) fn dispatch_settlement_ledger_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        if m == "GET" && p == "/v1/invoices" {
            return Some(self.sle_list_invoices(req, now));
        }
        let rest = p.strip_prefix("/v1/orders/")?;
        if let Some(id) = rest.strip_suffix("/settle") {
            if m == "POST" && !id.is_empty() { return Some(self.sle_settle_single(req, id, now)); }
        } else if let Some(id) = rest.strip_suffix("/mark-paid") {
            if m == "POST" && !id.is_empty() { return Some(self.sle_settle_single(req, id, now)); }
        } else if let Some(id) = rest.strip_suffix("/split-pay") {
            if m == "POST" && !id.is_empty() { return Some(self.sle_split_pay(req, id, now)); }
        } else if let Some(id) = rest.strip_suffix("/refund") {
            if m == "POST" && !id.is_empty() { return Some(self.sle_refund(req, id, now)); }
        } else if let Some(id) = rest.strip_suffix("/payments") {
            if m == "GET" && !id.is_empty() { return Some(self.sle_get_payments(req, id, now)); }
        } else if let Some(id) = rest.strip_suffix("/journal") {
            if m == "GET" && !id.is_empty() { return Some(self.sle_get_journal(req, id, now)); }
        }
        None
    }

    fn sle_finalize_settlement(
        &mut self,
        order_id: &str,
        expected_version: Option<u64>,
        legs: Vec<SplitPaymentLegRow>,
        payment_method_label: &str,
        actor_id: &str,
        now: u64,
    ) -> Result<(String, JournalEntryRow), HttpResponse> {
        let Some(order_snap) = self.orders.get(order_id).cloned() else {
            return Err(HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" })));
        };
        if order_snap.lifecycle.billing == BillingState::Paid {
            return Err(HttpResponse::json("409 Conflict", json!({ "error": "ORDER_ALREADY_PAID", "invoice_no": order_snap.invoice_no })));
        }
        if order_snap.lifecycle.billing == BillingState::Voided {
            return Err(HttpResponse::json("409 Conflict", json!({ "error": "ORDER_VOIDED" })));
        }
        if matches!(order_snap.lifecycle.acceptance, bhojantra_core::ledger_math::AcceptanceState::Cancelled | bhojantra_core::ledger_math::AcceptanceState::Rejected) {
            return Err(HttpResponse::json("409 Conflict", json!({ "error": "ORDER_CLOSED_TERMINAL" })));
        }
        let online_ok = self.outlet_capabilities.get(&order_snap.outlet_id).is_some_and(|c| c.online_payments_enabled);
        let mut sum = 0i64;
        for leg in &legs {
            if is_blocked_online_tender(&leg.method) && !online_ok {
                return Err(HttpResponse::json("410 Gone", json!({ "error": "ONLINE_PAYMENT_DISABLED", "blocked_tender": leg.method })));
            }
            if leg.amount_paise <= 0 {
                return Err(HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_LEG_AMOUNT" })));
            }
            sum = sum.saturating_add(leg.amount_paise);
        }
        if sum != order_snap.pricing.grand_total_paise {
            return Err(HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "SPLIT_PAYMENT_IMBALANCED", "expected_paise": order_snap.pricing.grand_total_paise, "got_paise": sum }),
            ));
        }
        let mk = month_key_from_date(&order_snap.business_date);
        if self.tools.is_period_locked(&order_snap.outlet_id, &mk) {
            return Err(HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" })));
        }
        let exp = expected_version.unwrap_or(order_snap.lifecycle.version);
        if exp != order_snap.lifecycle.version {
            return Err(HttpResponse::json(
                "409 Conflict",
                json!({ "error": "VERSION_CONFLICT", "expected": exp, "actual": order_snap.lifecycle.version }),
            ));
        }

        // Verify double-entry journal balances BEFORE allocating the sequential FY invoice serial.
        let lines = build_balanced_sale_lines(&legs, &order_snap.pricing);
        let dr: i64 = lines.iter().map(|l| l.debit_paise).sum();
        let cr: i64 = lines.iter().map(|l| l.credit_paise).sum();
        if dr != cr {
            return Err(HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "JOURNAL_UNBALANCED", "debit_paise": dr, "credit_paise": cr }),
            ));
        }

        // All guards passed — now atomically allocate gap-free FY invoice serial & transition!
        let (code, cutoff, serial) = match self.outlets.get_mut(&order_snap.outlet_id) {
            Some(out) => { out.invoice_serial += 1; (out.code.clone(), out.day_cutoff_minutes, out.invoice_serial) }
            None => return Err(HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }))),
        };
        let dt_utc = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let inv_no = format_fy_invoice_no(&code, business_date_ist(dt_utc, cutoff), serial);

        let j_id = new_uuid_v7();
        let journal = JournalEntryRow {
            id: j_id.clone(),
            outlet_id: order_snap.outlet_id.clone(),
            month_key: mk,
            entry_date: order_snap.business_date.clone(),
            reference: inv_no.clone(),
            memo: format!("POS settlement ({payment_method_label})"),
            lines,
            actor_id: actor_id.to_owned(),
            created_unix: now,
        };
        if let Err(err) = self.tools.post_journal_entry(journal.clone()) {
            // Roll back serial if journal fails unexpectedly
            if let Some(out) = self.outlets.get_mut(&order_snap.outlet_id) {
                out.invoice_serial = out.invoice_serial.saturating_sub(1);
            }
            return Err(HttpResponse::json("409 Conflict", json!({ "error": err })));
        }

        let o = self.orders.get_mut(order_id).expect("checked");
        if let Err(LifecycleError::VersionConflict { expected, actual }) =
            o.lifecycle.transition_billing(exp, BillingState::Paid)
        {
            return Err(HttpResponse::json("409 Conflict", json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual })));
        }
        o.invoice_no = Some(inv_no.clone());
        o.payment_method = payment_method_label.to_owned();

        let stored_legs: Vec<SplitPaymentLegRow> = legs
            .into_iter()
            .map(|mut l| {
                if l.reference.is_empty() { l.reference = inv_no.clone(); }
                l
            })
            .collect();
        self.tools.order_payments.insert(order_id.to_owned(), stored_legs);
        self.settlement_ext.order_journals.entry(order_id.to_owned()).or_default().push(j_id);
        self.order_stages_ext.meta.entry(order_id.to_owned()).or_default().paid_unix = Some(now);

        if let Some(ref raw_phone) = order_snap.customer_phone {
            let pk = last_10(raw_phone);
            if pk.len() == 10 {
                if let Some(c) = self.tools.customers.values_mut().find(|x| last_10(&x.phone) == pk) {
                    c.visits = c.visits.saturating_add(1);
                    c.total_spent_paise = c.total_spent_paise.saturating_add(order_snap.pricing.grand_total_paise);
                    c.loyalty_points = c.loyalty_points.saturating_add(order_snap.pricing.grand_total_paise / 10_000);
                    c.updated_unix = now;
                }
            }
        }
        Ok((inv_no, journal))
    }

    fn sle_settle_single(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some((grand, default_pm, oid)) = self.orders.get(order_id).map(|o| (o.pricing.grand_total_paise, o.payment_method.clone(), o.outlet_id.clone())) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        let method = clean(v.get("payment_method").and_then(Value::as_str).unwrap_or(&default_pm), 32).to_ascii_lowercase();
        let reference = clean(v.get("reference").and_then(Value::as_str).unwrap_or(""), 64);
        let expected_version = v.get("expected_version").and_then(Value::as_u64);
        let legs = vec![SplitPaymentLegRow { method: method.clone(), amount_paise: grand, reference, paid_unix: now }];
        match self.sle_finalize_settlement(order_id, expected_version, legs, &method, &sess.user_id, now) {
            Ok((inv_no, journal)) => {
                self.log_audit(&sess.user_id, "order.settle", order_id, &oid, now, &inv_no);
                HttpResponse::json("200 OK", json!({
                    "invoice_no": inv_no,
                    "payment_method": method,
                    "journal_posted": true,
                    "journal": journal,
                    "order": self.orders[order_id],
                }))
            }
            Err(r) => r,
        }
    }

    fn sle_split_pay(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(oid) = self.orders.get(order_id).map(|o| o.outlet_id.clone()) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        let legs_in = v.get("legs").and_then(Value::as_array).cloned().unwrap_or_default();
        if legs_in.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "PAYMENT_LEGS_REQUIRED" }));
        }
        let legs: Vec<SplitPaymentLegRow> = legs_in
            .into_iter()
            .map(|lv| SplitPaymentLegRow {
                method: clean(lv.get("method").and_then(Value::as_str).unwrap_or("cash"), 32).to_ascii_lowercase(),
                amount_paise: lv.get("amount_paise").and_then(Value::as_i64).unwrap_or(0),
                reference: clean(lv.get("reference").and_then(Value::as_str).unwrap_or(""), 64),
                paid_unix: now,
            })
            .collect();
        let expected_version = v.get("expected_version").and_then(Value::as_u64);
        match self.sle_finalize_settlement(order_id, expected_version, legs.clone(), "split", &sess.user_id, now) {
            Ok((inv_no, journal)) => {
                self.log_audit(&sess.user_id, "order.split_pay", order_id, &oid, now, &inv_no);
                HttpResponse::json("200 OK", json!({
                    "invoice_no": inv_no,
                    "order_id": order_id,
                    "payments": self.tools.order_payments.get(order_id),
                    "journal_posted": true,
                    "journal": journal,
                    "order": self.orders[order_id],
                }))
            }
            Err(r) => r,
        }
    }

    fn sle_refund(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_reverse_payment() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "REFUND_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or(""), 200);
        if reason.len() < 3 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "REFUND_REASON_REQUIRED" }));
        }
        let Some(o_snap) = self.orders.get(order_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !matches!(o_snap.lifecycle.billing, BillingState::Paid | BillingState::PartiallyRefunded) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_NOT_REFUNDABLE" }));
        }
        let already: i64 = self.settlement_ext.refunds.iter().filter(|r| r.order_id == order_id).map(|r| r.amount_paise).sum();
        let remaining = o_snap.pricing.grand_total_paise.saturating_sub(already);
        let amount = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(remaining);
        if amount <= 0 || amount > remaining {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_REFUND_AMOUNT", "remaining_paise": remaining }));
        }
        let method = clean(v.get("method").and_then(Value::as_str).unwrap_or("cash"), 32).to_ascii_lowercase();
        let online_ok = self.outlet_capabilities.get(&o_snap.outlet_id).is_some_and(|c| c.online_payments_enabled);
        if is_blocked_online_tender(&method) && !online_ok {
            return HttpResponse::json("410 Gone", json!({ "error": "ONLINE_PAYMENT_DISABLED" }));
        }
        let mk = month_key_from_date(&o_snap.business_date);
        if self.tools.is_period_locked(&o_snap.outlet_id, &mk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        let inv_no = o_snap.invoice_no.clone().unwrap_or_else(|| order_id.to_owned());
        let j_id = new_uuid_v7();
        let journal = JournalEntryRow {
            id: j_id.clone(),
            outlet_id: o_snap.outlet_id.clone(),
            month_key: mk,
            entry_date: o_snap.business_date.clone(),
            reference: format!("RF-{inv_no}"),
            memo: format!("Refund: {reason}"),
            lines: vec![
                LedgerLineRow { account_head: "4010 Sales Returns & Refunds".to_owned(), debit_paise: amount, credit_paise: 0 },
                LedgerLineRow { account_head: tender_account_head(&method).to_owned(), debit_paise: 0, credit_paise: amount },
            ],
            actor_id: sess.user_id.clone(),
            created_unix: now,
        };
        if let Err(e) = self.tools.post_journal_entry(journal.clone()) {
            return HttpResponse::json("409 Conflict", json!({ "error": e }));
        }
        let new_state = if already + amount >= o_snap.pricing.grand_total_paise {
            BillingState::Refunded
        } else {
            BillingState::PartiallyRefunded
        };
        let o = self.orders.get_mut(order_id).expect("checked");
        o.lifecycle.billing = new_state;
        o.lifecycle.version += 1;

        let rec = RefundRecord {
            id: format!("REF-{}", new_uuid_v7().to_ascii_uppercase()),
            order_id: order_id.to_owned(),
            invoice_no: inv_no.clone(),
            outlet_id: o_snap.outlet_id.clone(),
            method,
            amount_paise: amount,
            reason: reason.clone(),
            actor_id: sess.user_id.clone(),
            journal_id: j_id.clone(),
            created_unix: now,
        };
        self.settlement_ext.refunds.push(rec.clone());
        self.settlement_ext.order_journals.entry(order_id.to_owned()).or_default().push(j_id);
        self.log_audit(&sess.user_id, "order.refund", order_id, &o_snap.outlet_id, now, &format!("{amount}:{reason}"));
        HttpResponse::json("200 OK", json!({ "refund": rec, "journal": journal, "billing": new_state }))
    }

    fn sle_get_payments(&self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(o) = self.orders.get(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        let legs = self.tools.order_payments.get(order_id).cloned().unwrap_or_default();
        let refunds: Vec<&RefundRecord> = self.settlement_ext.refunds.iter().filter(|r| r.order_id == order_id).collect();
        let refunded_paise: i64 = refunds.iter().map(|r| r.amount_paise).sum();
        HttpResponse::json("200 OK", json!({
            "order_id": order_id,
            "invoice_no": o.invoice_no,
            "billing": o.lifecycle.billing,
            "grand_total_paise": o.pricing.grand_total_paise,
            "payments": legs,
            "refunds": refunds,
            "refunded_paise": refunded_paise,
            "net_collected_paise": legs.iter().map(|l| l.amount_paise).sum::<i64>().saturating_sub(refunded_paise),
        }))
    }

    fn sle_get_journal(&self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        if !self.orders.contains_key(order_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        }
        let ids = self.settlement_ext.order_journals.get(order_id).cloned().unwrap_or_default();
        let entries: Vec<&JournalEntryRow> = self.tools.journal.iter().filter(|j| ids.contains(&j.id)).collect();
        HttpResponse::json("200 OK", json!({ "order_id": order_id, "count": entries.len(), "entries": entries }))
    }

    fn sle_list_invoices(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let mut invoices: Vec<Value> = self.orders.values()
            .filter(|o| o.invoice_no.is_some())
            .filter(|o| oid.map_or(true, |x| o.outlet_id == x))
            .filter(|o| from.map_or(true, |f| o.business_date.as_str() >= f))
            .filter(|o| to.map_or(true, |t| o.business_date.as_str() <= t))
            .map(|o| json!({
                "invoice_no": o.invoice_no,
                "order_id": o.id,
                "outlet_id": o.outlet_id,
                "business_date": o.business_date,
                "payment_method": o.payment_method,
                "billing": o.lifecycle.billing,
                "taxable_paise": o.pricing.taxable_paise,
                "total_tax_paise": o.pricing.total_tax_paise,
                "charges_paise": o.pricing.charges_paise,
                "rounding_paise": o.pricing.rounding_paise,
                "grand_total_paise": o.pricing.grand_total_paise,
            }))
            .collect();
        invoices.sort_by(|a, b| a.get("invoice_no").and_then(Value::as_str).cmp(&b.get("invoice_no").and_then(Value::as_str)));
        HttpResponse::json("200 OK", json!({ "count": invoices.len(), "invoices": invoices }))
    }
}
