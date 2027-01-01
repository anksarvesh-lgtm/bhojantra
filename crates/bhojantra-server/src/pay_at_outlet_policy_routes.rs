//! Feature #21 Hardened Pay-at-Outlet Policy Enforcement
//! (dispatched ahead of `dispatch_billing_orders`):
//! - Canonical `is_blocked_online_tender()` matching all hosted/gateway/online-link tenders.
//! - `GET /v1/payments/policy` (`?outlet_id=`) & `PUT/PATCH /v1/payments/policy/{outlet_id}`:
//!   strict Pay-at-Outlet default (`online_payments_enabled = false`), irreversible or
//!   global-role-controlled `pay_at_outlet_locked` toggle, and customizable at-outlet tenders.
//! - `GET /v1/payments/methods` (`?outlet_id=`): POS-safe list of enabled at-outlet tenders.
//! - Explicit `410 Gone` tombstones on online payment creation & gateway webhook paths
//!   (`/v1/payments/online`, `/v1/payments/checkout`, `/v1/payments/create-link`,
//!   `/v1/payments/webhook/{provider}`) with immutable audit logging of blocked attempts.
//! - Pre-intercepts `POST /v1/orders` and `POST /v1/orders/{id}/mark-paid` to reject any
//!   blocked online tender (`410`) or disabled at-outlet tender (`422`) uniformly.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

pub const DEFAULT_OUTLET_TENDERS: [&str; 4] = ["cash", "upi", "card", "wallet_at_outlet"];
pub const KNOWN_OUTLET_TENDERS: [&str; 6] = [
    "cash",
    "upi",
    "card",
    "wallet_at_outlet",
    "complimentary",
    "credit_account",
];
pub const BLOCKED_ONLINE_TENDERS: [&str; 13] = [
    "online",
    "pg",
    "gateway",
    "razorpay",
    "stripe",
    "cashfree",
    "paypal",
    "netbanking",
    "payment_link",
    "checkout_link",
    "hosted_checkout",
    "card_online",
    "online_upi",
];

pub fn is_blocked_online_tender(method: &str) -> bool {
    let m = method.trim().to_ascii_lowercase();
    BLOCKED_ONLINE_TENDERS.contains(&m.as_str())
        || m.contains("online")
        || m.contains("checkout")
        || m.ends_with("_pg")
        || m.ends_with("_gateway")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutletPaymentPolicy {
    pub outlet_id: String,
    pub pay_at_outlet_only: bool,
    pub pay_at_outlet_locked: bool,
    pub allowed_tenders: Vec<String>,
    pub blocked_attempts: u64,
    pub updated_unix: u64,
}

impl OutletPaymentPolicy {
    pub fn default_for(outlet_id: &str) -> Self {
        Self {
            outlet_id: outlet_id.to_owned(),
            pay_at_outlet_only: true,
            pay_at_outlet_locked: true,
            allowed_tenders: DEFAULT_OUTLET_TENDERS.iter().map(|s| (*s).to_owned()).collect(),
            blocked_attempts: 0,
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PaymentPolicyExtState {
    pub policies: BTreeMap<String, OutletPaymentPolicy>,
}

impl PaymentPolicyExtState {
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

impl ServerState {
    fn effective_payment_policy(&self, outlet_id: &str) -> OutletPaymentPolicy {
        let mut p = self
            .payment_policy_ext
            .policies
            .get(outlet_id)
            .cloned()
            .unwrap_or_else(|| OutletPaymentPolicy::default_for(outlet_id));
        if !self.outlet_capabilities.get(outlet_id).is_some_and(|c| c.online_payments_enabled) {
            p.pay_at_outlet_only = true;
        }
        p
    }

    fn record_blocked_online(&mut self, actor: &str, outlet_id: &str, tender: &str, path: &str, now: u64) -> HttpResponse {
        let entry = self
            .payment_policy_ext
            .policies
            .entry(outlet_id.to_owned())
            .or_insert_with(|| OutletPaymentPolicy::default_for(outlet_id));
        entry.blocked_attempts = entry.blocked_attempts.saturating_add(1);
        self.log_audit(actor, "payment.online_blocked", path, outlet_id, now, tender);
        HttpResponse::json(
            "410 Gone",
            json!({
                "error": "ONLINE_PAYMENT_DISABLED",
                "pay_at_outlet_only": true,
                "blocked_tender": tender,
                "message": "Online payments are disabled. Collect payment at the outlet counter only.",
            }),
        )
    }

    pub(crate) fn dispatch_pay_at_outlet_policy(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/payments/policy") => return Some(self.pao_get_policy(req, now)),
            ("GET", "/v1/payments/methods") => return Some(self.pao_list_methods(req, now)),
            ("POST", "/v1/payments/online")
            | ("POST", "/v1/payments/checkout")
            | ("POST", "/v1/payments/create-link")
            | ("POST", "/v1/payments/intent") => {
                return Some(self.pao_online_tombstone(req, p, now));
            }
            ("POST", "/v1/orders") => {
                if let Ok(v) = serde_json::from_slice::<Value>(&req.body) {
                    if let Some(pm) = v.get("payment_method").and_then(Value::as_str) {
                        let oid = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
                        if is_blocked_online_tender(pm) && self.effective_payment_policy(oid).pay_at_outlet_only {
                            let actor = req.bearer_or_cookie_token()
                                .and_then(|t| self.auth.lookup_active_session(&t, now).map(|s| s.user_id.clone()))
                                .unwrap_or_else(|| "unauthenticated".to_owned());
                            if actor != "unauthenticated" {
                                return Some(self.record_blocked_online(&actor, oid, pm, p, now));
                            }
                        }
                    }
                }
                return None;
            }
            _ => {
                if let Some(oid) = p.strip_prefix("/v1/payments/policy/") {
                    if !oid.is_empty() && !oid.contains('/') && matches!(m, "PUT" | "PATCH") {
                        return Some(self.pao_update_policy(req, oid, now));
                    }
                }
                if p.starts_with("/v1/payments/webhook/") {
                    return Some(self.pao_online_tombstone(req, p, now));
                }
                if let Some(rest) = p.strip_prefix("/v1/orders/") {
                    if let Some(order_id) = rest.strip_suffix("/mark-paid") {
                        if m == "POST" && !order_id.is_empty() {
                            if let Ok(v) = serde_json::from_slice::<Value>(&req.body) {
                                if let Some(pm) = v.get("payment_method").and_then(Value::as_str) {
                                    if let Some(oid) = self.orders.get(order_id).map(|o| o.outlet_id.clone()) {
                                        if is_blocked_online_tender(pm) && self.effective_payment_policy(&oid).pay_at_outlet_only {
                                            if let Ok((_, sess)) = self.require_auth(req, now) {
                                                return Some(self.record_blocked_online(&sess.user_id, &oid, pm, p, now));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn pao_get_policy(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        if !self.outlets.contains_key(oid) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let pol = self.effective_payment_policy(oid);
        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": oid,
                "mode": if pol.pay_at_outlet_only { "PAY_AT_OUTLET_ONLY" } else { "HYBRID" },
                "online_payments_enabled": !pol.pay_at_outlet_only,
                "pay_at_outlet_only": pol.pay_at_outlet_only,
                "pay_at_outlet_locked": pol.pay_at_outlet_locked,
                "allowed_tenders": pol.allowed_tenders,
                "blocked_tenders": if pol.pay_at_outlet_only { json!(BLOCKED_ONLINE_TENDERS) } else { json!([]) },
                "blocked_attempts": pol.blocked_attempts,
            }),
        )
    }

    fn pao_list_methods(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        if !self.outlets.contains_key(oid) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let pol = self.effective_payment_policy(oid);
        let methods: Vec<Value> = pol.allowed_tenders.iter().map(|t| {
            let label = match t.as_str() {
                "cash" => "Cash (Counter)",
                "upi" => "UPI QR (At Outlet)",
                "card" => "Card EDC (In-Store)",
                "wallet_at_outlet" => "Wallet (At Outlet)",
                "complimentary" => "Complimentary",
                "credit_account" => "Approved Credit Account",
                other => other,
            };
            json!({ "id": t, "title": label, "at_outlet": true, "online_gateway": false })
        }).collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": oid,
                "pay_at_outlet_only": pol.pay_at_outlet_only,
                "count": methods.len(),
                "methods": methods,
            }),
        )
    }

    fn pao_update_policy(&mut self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FOUNDER_OR_OWNER_REQUIRED" }));
        }
        if !self.outlets.contains_key(outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let mut pol = self.effective_payment_policy(outlet_id);
        if let Some(lock) = v.get("pay_at_outlet_locked").and_then(Value::as_bool) {
            pol.pay_at_outlet_locked = lock;
        }
        if let Some(en) = v.get("online_payments_enabled").and_then(Value::as_bool) {
            if en && pol.pay_at_outlet_locked {
                return HttpResponse::json(
                    "409 Conflict",
                    json!({ "error": "PAY_AT_OUTLET_POLICY_LOCKED" }),
                );
            }
            pol.pay_at_outlet_only = !en;
            if let Some(cap) = self.outlet_capabilities.get_mut(outlet_id) {
                cap.online_payments_enabled = en;
            }
        }
        if let Some(arr) = v.get("allowed_tenders").and_then(Value::as_array) {
            let mut next = Vec::new();
            for item in arr.iter().filter_map(Value::as_str) {
                let t = item.trim().to_ascii_lowercase();
                if is_blocked_online_tender(&t) && pol.pay_at_outlet_only {
                    return HttpResponse::json("410 Gone", json!({ "error": "ONLINE_PAYMENT_DISABLED" }));
                }
                if !KNOWN_OUTLET_TENDERS.contains(&t.as_str()) {
                    return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNKNOWN_OUTLET_TENDER", "tender": t }));
                }
                if !next.contains(&t) {
                    next.push(t);
                }
            }
            if next.is_empty() {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "AT_LEAST_ONE_TENDER_REQUIRED" }));
            }
            pol.allowed_tenders = next;
        }
        pol.updated_unix = now;
        self.payment_policy_ext.policies.insert(outlet_id.to_owned(), pol.clone());
        self.log_audit(&sess.user_id, "payment.policy_update", outlet_id, outlet_id, now, if pol.pay_at_outlet_only { "pay_at_outlet_only" } else { "hybrid" });
        HttpResponse::json("200 OK", json!({ "policy": pol }))
    }

    fn pao_online_tombstone(&mut self, req: &HttpRequest, path: &str, now: u64) -> HttpResponse {
        let oid = serde_json::from_slice::<Value>(&req.body)
            .ok()
            .and_then(|v| v.get("outlet_id").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| "out-main".to_owned());
        let actor = req
            .bearer_or_cookie_token()
            .and_then(|t| self.auth.lookup_active_session(&t, now).map(|s| s.user_id.clone()))
            .unwrap_or_else(|| "external".to_owned());
        self.record_blocked_online(&actor, &oid, "online_endpoint", path, now)
    }
}
