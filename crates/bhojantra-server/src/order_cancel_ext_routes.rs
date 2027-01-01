//! Feature #24 Hardened Order Cancel & Void with Reason
//! (dispatched ahead of `dispatch_billing_orders` and `handle_order_void`):
//! - Structured reason codes (`GET /v1/orders/cancel-reasons`) + mandatory reason >= 3 chars.
//! - `POST /v1/orders/{id}/cancel`: pre-payment cancellation enforcing `CancelBlockedAfterStart`
//!   unless manager override (`can_reverse_payment()`), cleaning up table/pickup/coupon links.
//! - Hardened `POST /v1/orders/{id}/void`: period-lock check (`409`), double-void block (`409`),
//!   CAS `expected_version`, automatic balanced reversal journal for Paid bills, table/pickup
//!   release, coupon redemption revert, outbox owner alert, and immutable audit entry.
//! - Upgraded `GET /v1/orders/voided` (`?outlet_id=`, `?reason_code=`, `?actor_id=`, `?from=`, `?to=`)
//!   and `GET /v1/orders/voided/summary` (leakage analytics by reason code & staff actor).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param, JournalEntryRow, LedgerLineRow};
use bhojantra_core::ledger_math::{new_uuid_v7, AcceptanceState, BillingState, LifecycleError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

pub const CANCEL_REASON_CODES: [(&str, &str); 7] = [
    ("customer_request", "Customer Requested Cancellation"),
    ("duplicate_entry", "Duplicate Order Punched"),
    ("out_of_stock", "Item Out of Stock"),
    ("wrong_item", "Wrong Item / Quantity"),
    ("kitchen_delay", "Excessive Kitchen Delay"),
    ("payment_issue", "Payment Issue at Counter"),
    ("other", "Other Approved Reason"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderCancelRecord {
    pub order_id: String,
    pub outlet_id: String,
    pub business_date: String,
    pub kind: String, // cancel | void
    pub reason_code: String,
    pub reason: String,
    pub actor_id: String,
    pub amount_paise: i64,
    pub reversal_journal_id: Option<String>,
    pub coupon_reverted: bool,
    pub table_released: bool,
    pub pickup_released: bool,
    pub timestamp_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OrderCancelExtState {
    pub records: BTreeMap<String, OrderCancelRecord>, // order_id -> latest record
}

impl OrderCancelExtState {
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

fn normalize_reason_code(raw: &str) -> Result<String, &'static str> {
    let c = raw.trim().to_ascii_lowercase();
    if c.is_empty() {
        return Ok("other".to_owned());
    }
    if CANCEL_REASON_CODES.iter().any(|(k, _)| *k == c) {
        Ok(c)
    } else {
        Err("INVALID_REASON_CODE")
    }
}

impl ServerState {
    pub(crate) fn dispatch_order_cancel_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/orders/cancel-reasons") => return Some(self.oce_reason_catalog(req, now)),
            ("GET", "/v1/orders/voided") => return Some(self.oce_list_voided(req, now)),
            ("GET", "/v1/orders/voided/summary") => return Some(self.oce_void_summary(req, now)),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/orders/") {
                    if let Some(id) = rest.strip_suffix("/cancel") {
                        if m == "POST" && !id.is_empty() { return Some(self.oce_cancel_order(req, id, now)); }
                    } else if let Some(id) = rest.strip_suffix("/void") {
                        if m == "POST" && !id.is_empty() { return Some(self.oce_void_order(req, id, now)); }
                    }
                }
            }
        }
        None
    }

    fn oce_reason_catalog(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let items: Vec<Value> = CANCEL_REASON_CODES.iter()
            .map(|(code, label)| json!({ "code": code, "label": label }))
            .collect();
        HttpResponse::json("200 OK", json!({ "reasons": items }))
    }

    fn oce_cleanup_links(&mut self, order_id: &str, now: u64) -> (bool, bool, bool) {
        let mut coupon_reverted = false;
        let mut reverted_code = None;
        if let Some(rec) = self.coupons_ext.redemptions.iter_mut().find(|r| !r.reverted && r.order_id.as_deref() == Some(order_id)) {
            rec.reverted = true;
            reverted_code = Some(rec.code.clone());
            coupon_reverted = true;
        }
        if let Some(code) = reverted_code {
            if let Some(c) = self.tools.coupons.get_mut(&code) {
                c.used_count = c.used_count.saturating_sub(1);
                c.updated_unix = now;
            }
        }
        let pickup_released = self.pickup_ext.order_assignments.remove(order_id).is_some();
        let mut table_released = false;
        for t in self.tools.tables.values_mut() {
            if t.active_order_id.as_deref() == Some(order_id) {
                t.active_order_id = None;
                t.occupied = false;
                table_released = true;
            }
        }
        (coupon_reverted, table_released, pickup_released)
    }

    fn oce_cancel_order(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or(""), 200);
        if reason.len() < 3 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CANCEL_REASON_MIN_3_CHARS" }));
        }
        let reason_code = match normalize_reason_code(v.get("reason_code").and_then(Value::as_str).unwrap_or("")) {
            Ok(rc) => rc,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let Some(o_snap) = self.orders.get(order_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if o_snap.lifecycle.billing == BillingState::Paid {
            return HttpResponse::json("409 Conflict", json!({ "error": "USE_VOID_OR_REFUND_FOR_PAID_ORDER" }));
        }
        if o_snap.lifecycle.billing == BillingState::Voided || o_snap.lifecycle.acceptance == AcceptanceState::Cancelled {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_ALREADY_CANCELLED" }));
        }
        let exp = v.get("expected_version").and_then(Value::as_u64).unwrap_or(o_snap.lifecycle.version);
        let mgr_override = sess.role.can_reverse_payment();
        let o = self.orders.get_mut(order_id).expect("checked");
        match o.lifecycle.transition_acceptance(exp, AcceptanceState::Cancelled, mgr_override) {
            Ok(()) => {
                o.void_reason = Some(reason.clone());
            }
            Err(LifecycleError::VersionConflict { expected, actual }) => {
                return HttpResponse::json("409 Conflict", json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual }));
            }
            Err(LifecycleError::CancelBlockedAfterStart) => {
                return HttpResponse::json("409 Conflict", json!({ "error": "CANCEL_BLOCKED_AFTER_START" }));
            }
            Err(_) => return HttpResponse::json("409 Conflict", json!({ "error": "CANCEL_BLOCKED" })),
        }
        let (coupon_reverted, table_released, pickup_released) = self.oce_cleanup_links(order_id, now);
        let rec = OrderCancelRecord {
            order_id: order_id.to_owned(),
            outlet_id: o_snap.outlet_id.clone(),
            business_date: o_snap.business_date.clone(),
            kind: "cancel".to_owned(),
            reason_code: reason_code.clone(),
            reason: reason.clone(),
            actor_id: sess.user_id.clone(),
            amount_paise: o_snap.pricing.grand_total_paise,
            reversal_journal_id: None,
            coupon_reverted,
            table_released,
            pickup_released,
            timestamp_unix: now,
        };
        self.order_cancel_ext.records.insert(order_id.to_owned(), rec.clone());
        self.log_audit(&sess.user_id, "order.cancel", order_id, &o_snap.outlet_id, now, &format!("{reason_code}:{reason}"));
        HttpResponse::json("200 OK", json!({ "order": self.orders[order_id], "cancellation": rec }))
    }

    fn oce_void_order(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_reverse_payment() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "VOID_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or(""), 200);
        if reason.len() < 3 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "VOID_REASON_REQUIRED" }));
        }
        let reason_code = match normalize_reason_code(v.get("reason_code").and_then(Value::as_str).unwrap_or("")) {
            Ok(rc) => rc,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let Some(o_snap) = self.orders.get(order_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if o_snap.lifecycle.billing == BillingState::Voided {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_ALREADY_VOIDED" }));
        }
        let mk = month_key_from_date(&o_snap.business_date);
        if self.tools.is_period_locked(&o_snap.outlet_id, &mk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        let expected_version = v.get("expected_version").and_then(Value::as_u64).unwrap_or(0);
        let o = self.orders.get_mut(order_id).expect("checked");
        if let Err(LifecycleError::VersionConflict { expected, actual }) =
            o.lifecycle.transition_billing(expected_version, BillingState::Voided)
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual }));
        }
        o.void_reason = Some(reason.clone());

        // Post balanced reversal journal if the voided order had already been settled.
        let mut reversal_journal_id = None;
        if o_snap.lifecycle.billing == BillingState::Paid && o_snap.pricing.grand_total_paise > 0 {
            let j_id = new_uuid_v7();
            let inv = o_snap.invoice_no.clone().unwrap_or_else(|| order_id.to_owned());
            let j = JournalEntryRow {
                id: j_id.clone(),
                outlet_id: o_snap.outlet_id.clone(),
                month_key: mk,
                entry_date: o_snap.business_date.clone(),
                reference: format!("VOID-{inv}"),
                memo: format!("Void reversal ({reason_code}): {reason}"),
                lines: vec![
                    LedgerLineRow { account_head: "4010 Sales Returns & Refunds".to_owned(), debit_paise: o_snap.pricing.grand_total_paise, credit_paise: 0 },
                    LedgerLineRow { account_head: "1000 Cash & Bank Clearing".to_owned(), debit_paise: 0, credit_paise: o_snap.pricing.grand_total_paise },
                ],
                actor_id: sess.user_id.clone(),
                created_unix: now,
            };
            if self.tools.post_journal_entry(j).is_ok() {
                self.settlement_ext.order_journals.entry(order_id.to_owned()).or_default().push(j_id.clone());
                reversal_journal_id = Some(j_id);
            }
        }

        let (coupon_reverted, table_released, pickup_released) = self.oce_cleanup_links(order_id, now);
        let rec = OrderCancelRecord {
            order_id: order_id.to_owned(),
            outlet_id: o_snap.outlet_id.clone(),
            business_date: o_snap.business_date.clone(),
            kind: "void".to_owned(),
            reason_code: reason_code.clone(),
            reason: reason.clone(),
            actor_id: sess.user_id.clone(),
            amount_paise: o_snap.pricing.grand_total_paise,
            reversal_journal_id,
            coupon_reverted,
            table_released,
            pickup_released,
            timestamp_unix: now,
        };
        self.order_cancel_ext.records.insert(order_id.to_owned(), rec.clone());
        self.log_audit(&sess.user_id, "order.void", order_id, &o_snap.outlet_id, now, &format!("{reason_code}:{reason}"));
        let job_id = self.outbox.enqueue("email", "order_void_alert", "owner@bhojantra.local", order_id, now);
        HttpResponse::json(
            "200 OK",
            json!({
                "order": self.orders[order_id],
                "outbox_job_id": job_id,
                "cancellation": rec,
            }),
        )
    }

    fn oce_list_voided(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let rc_f = query_param(req, "reason_code");
        let actor_f = query_param(req, "actor_id");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let list: Vec<Value> = self.orders.values()
            .filter(|o| o.lifecycle.billing == BillingState::Voided || o.lifecycle.acceptance == AcceptanceState::Cancelled)
            .filter(|o| oid.map_or(true, |x| o.outlet_id == x))
            .filter(|o| from.map_or(true, |f| o.business_date.as_str() >= f))
            .filter(|o| to.map_or(true, |t| o.business_date.as_str() <= t))
            .filter_map(|o| {
                let meta = self.order_cancel_ext.records.get(&o.id);
                if let Some(rc) = rc_f {
                    if meta.map_or("other", |m| m.reason_code.as_str()) != rc { return None; }
                }
                if let Some(ac) = actor_f {
                    if meta.map_or("", |m| m.actor_id.as_str()) != ac { return None; }
                }
                Some(json!({
                    "id": o.id,
                    "invoice_no": o.invoice_no,
                    "outlet_id": o.outlet_id,
                    "business_date": o.business_date,
                    "kind": meta.map_or("void", |m| m.kind.as_str()),
                    "reason_code": meta.map_or("other", |m| m.reason_code.as_str()),
                    "void_reason": o.void_reason,
                    "actor_id": meta.map(|m| m.actor_id.clone()),
                    "coupon_reverted": meta.is_some_and(|m| m.coupon_reverted),
                    "pickup_released": meta.is_some_and(|m| m.pickup_released),
                    "table_released": meta.is_some_and(|m| m.table_released),
                    "reversal_journal_id": meta.and_then(|m| m.reversal_journal_id.clone()),
                    "grand_total_paise": o.pricing.grand_total_paise,
                    "timestamp_unix": meta.map(|m| m.timestamp_unix),
                }))
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "voided_orders": list }))
    }

    fn oce_void_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let mut by_reason: BTreeMap<String, (usize, i64)> = BTreeMap::new();
        let mut by_actor: BTreeMap<String, (usize, i64)> = BTreeMap::new();
        let (mut total_count, mut total_paise) = (0usize, 0i64);
        for rec in self.order_cancel_ext.records.values() {
            if oid.is_some_and(|x| rec.outlet_id != x) { continue; }
            total_count += 1;
            total_paise += rec.amount_paise;
            let r_slot = by_reason.entry(rec.reason_code.clone()).or_insert((0, 0));
            r_slot.0 += 1;
            r_slot.1 += rec.amount_paise;
            let a_slot = by_actor.entry(rec.actor_id.clone()).or_insert((0, 0));
            a_slot.0 += 1;
            a_slot.1 += rec.amount_paise;
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "total_count": total_count,
                "total_amount_paise": total_paise,
                "by_reason_code": by_reason.into_iter().map(|(k, (c, p))| json!({ "reason_code": k, "count": c, "amount_paise": p })).collect::<Vec<_>>(),
                "by_actor": by_actor.into_iter().map(|(k, (c, p))| json!({ "actor_id": k, "count": c, "amount_paise": p })).collect::<Vec<_>>(),
            }),
        )
    }
}
