//! Feature #28 Hardened External Delivery Platform / Aggregator Operations
//! (dispatched ahead of `dispatch_phase5` and `dispatch_billing_orders`):
//! - Fixes `provider:event_id` lookup bug so `GET /v1/aggregator/orders` returns non-null payloads.
//! - Hardens `POST /v1/webhooks/aggregator` (optional per-provider HMAC secret, optional
//!   5-minute `X-Webhook-Timestamp` replay guard, `ping` & `order.cancelled` handling,
//!   store enabled/paused checks, live catalog & menu-map pricing without trusting client prices).
//! - Upgrades `POST /v1/webhooks/dlq/retry` to materialize repaired envelopes into live orders.
//! - Adds provider config CRUD (masked secrets, commission/GST/TCS bps, auto-accept, tax-exempt,
//!   make-unpaid, invoice series prefix), store pause/resume, external menu-item mapping,
//!   order lifecycle (`ack`, `accept`, `reject`, `status`, `cancel` with needs-attention guard),
//!   rider masking, outbound status callback log, and commission/net-payout reconciliation.
//! - Persists atomically to `bhojantra_aggregator_ext.json` (DDL mirror: migration 035).

use crate::backends::{HttpRequest, HttpResponse, OrderLineDto, ServerState, StoredOrder};
use crate::tools::query_param;
use bhojantra_core::ledger_math::{
    business_date_ist, compute_order_pricing_paise, new_uuid_v7, AcceptanceState, KotState,
    OrderLifecycle, PricingInput, PricingLineInput,
};
use bhojantra_core::rbac;
use bhojantra_core::security::{ct_eq, hex_encode, hmac_sha256};
use bhojantra_core::sync_phase5::WebhookStatus;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_SKEW_SECONDS: u64 = 300;
const MAX_CALLBACKS: usize = 500;
const DEFAULT_COMMISSION_BPS: i64 = 1_800; // 18.00%
const DEFAULT_COMMISSION_GST_BPS: i64 = 1_800; // 18.00% GST on platform commission
const DEFAULT_TCS_BPS: i64 = 100; // 1.00% TCS

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggregatorOrderStatus {
    Pending,
    Accepted,
    Preparing,
    Ready,
    Dispatched,
    Delivered,
    Rejected,
    Cancelled,
}

impl AggregatorOrderStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Preparing => "preparing",
            Self::Ready => "ready",
            Self::Dispatched => "dispatched",
            Self::Delivered => "delivered",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Some(Self::Pending),
            "accepted" => Some(Self::Accepted),
            "preparing" => Some(Self::Preparing),
            "ready" => Some(Self::Ready),
            "dispatched" | "picked_up" => Some(Self::Dispatched),
            "delivered" | "completed" => Some(Self::Delivered),
            "rejected" => Some(Self::Rejected),
            "cancelled" | "canceled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    fn can_transition_to(self, next: Self) -> bool {
        if self == next {
            return true;
        }
        matches!(
            (self, next),
            (Self::Pending, Self::Accepted | Self::Rejected | Self::Cancelled)
                | (Self::Accepted, Self::Preparing | Self::Ready | Self::Cancelled)
                | (Self::Preparing, Self::Ready | Self::Dispatched | Self::Cancelled)
                | (Self::Ready, Self::Dispatched | Self::Delivered)
                | (Self::Dispatched, Self::Delivered)
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub outlet_id: String,
    pub provider: String,
    pub display_label: String,
    pub store_ref: String,
    pub enabled: bool,
    pub paused: bool,
    pub pause_reason: String,
    pub paused_until_unix: Option<u64>,
    pub auto_accept: bool,
    pub default_prep_minutes: u16,
    pub strict_menu_match: bool,
    pub commission_bps: i64,
    pub commission_gst_bps: i64,
    pub tcs_bps: i64,
    pub price_markup_bps: i64,
    pub tax_exempt: bool,
    pub make_unpaid: bool,
    pub series_prefix: String,
    #[serde(default)]
    pub webhook_secret: String,
    pub updated_unix: u64,
}

impl ProviderConfig {
    fn default_for(outlet_id: &str, provider: &str, now: u64) -> Self {
        Self {
            outlet_id: outlet_id.to_owned(),
            provider: provider.to_owned(),
            display_label: title_case_slug(provider),
            store_ref: String::new(),
            enabled: true,
            paused: false,
            pause_reason: String::new(),
            paused_until_unix: None,
            auto_accept: false,
            default_prep_minutes: 20,
            strict_menu_match: false,
            commission_bps: DEFAULT_COMMISSION_BPS,
            commission_gst_bps: DEFAULT_COMMISSION_GST_BPS,
            tcs_bps: DEFAULT_TCS_BPS,
            price_markup_bps: 0,
            tax_exempt: false,
            make_unpaid: false,
            series_prefix: "AGR-".to_owned(),
            webhook_secret: String::new(),
            updated_unix: now,
        }
    }

    fn is_currently_paused(&self, now: u64) -> bool {
        if !self.paused {
            return false;
        }
        match self.paused_until_unix {
            Some(until) => until > now,
            None => true,
        }
    }

    fn masked_json(&self, now: u64) -> Value {
        let hint = if self.webhook_secret.len() >= 4 {
            format!("****{}", &self.webhook_secret[self.webhook_secret.len() - 4..])
        } else {
            String::new()
        };
        json!({
            "outlet_id": self.outlet_id,
            "provider": self.provider,
            "display_label": self.display_label,
            "store_ref": self.store_ref,
            "enabled": self.enabled,
            "paused": self.is_currently_paused(now),
            "pause_reason": self.pause_reason,
            "paused_until_unix": self.paused_until_unix,
            "auto_accept": self.auto_accept,
            "default_prep_minutes": self.default_prep_minutes,
            "strict_menu_match": self.strict_menu_match,
            "commission_bps": self.commission_bps,
            "commission_gst_bps": self.commission_gst_bps,
            "tcs_bps": self.tcs_bps,
            "price_markup_bps": self.price_markup_bps,
            "tax_exempt": self.tax_exempt,
            "make_unpaid": self.make_unpaid,
            "series_prefix": self.series_prefix,
            "webhook_secret_set": !self.webhook_secret.is_empty(),
            "webhook_secret_hint": hint,
            "updated_unix": self.updated_unix,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MenuPlatformMapping {
    pub outlet_id: String,
    pub provider: String,
    pub external_item_id: String,
    pub external_name: String,
    pub menu_item_id: String,
    pub platform_price_paise: Option<i64>,
    pub enabled: bool,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregatorOrderRecord {
    pub dedup_key: String,
    pub envelope_id: u64,
    pub provider: String,
    pub external_event_id: String,
    pub outlet_id: String,
    pub server_order_id: Option<String>,
    pub order_type: String,
    pub payment_mode: String,
    pub customer_name: String,
    pub customer_phone_masked: String,
    pub delivery_address: String,
    pub delivery_pincode: String,
    pub notes: String,
    pub status: AggregatorOrderStatus,
    pub acknowledged: bool,
    pub acknowledged_by: Option<String>,
    pub acknowledged_unix: Option<u64>,
    pub prep_time_minutes: u16,
    pub reject_reason: Option<String>,
    pub cancel_needs_attention: bool,
    pub rider_name: Option<String>,
    pub rider_phone_masked: Option<String>,
    pub rider_vehicle: Option<String>,
    pub eta_minutes: Option<u16>,
    pub gross_paise: i64,
    pub tax_paise: i64,
    pub commission_paise: i64,
    pub commission_gst_paise: i64,
    pub tcs_paise: i64,
    pub net_payout_paise: i64,
    pub unmatched_items: Vec<String>,
    pub business_date: String,
    pub received_unix: u64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboundCallbackEvent {
    pub id: String,
    pub dedup_key: String,
    pub provider: String,
    pub external_event_id: String,
    pub outlet_id: String,
    pub event_type: String,
    pub status: String,
    pub payload: Value,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AggregatorExtState {
    pub providers: BTreeMap<String, ProviderConfig>, // "{outlet_id}:{provider}"
    pub menu_map: BTreeMap<String, MenuPlatformMapping>, // "{outlet_id}:{provider}:{ext_item_id}"
    pub orders: BTreeMap<String, AggregatorOrderRecord>, // "{provider}:{event_id}"
    pub callbacks: Vec<OutboundCallbackEvent>,
}

impl AggregatorExtState {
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

    fn push_callback(
        &mut self,
        rec: &AggregatorOrderRecord,
        event_type: &str,
        payload: Value,
        now: u64,
    ) {
        self.callbacks.push(OutboundCallbackEvent {
            id: format!("ACB-{}", new_uuid_v7().to_ascii_uppercase()),
            dedup_key: rec.dedup_key.clone(),
            provider: rec.provider.clone(),
            external_event_id: rec.external_event_id.clone(),
            outlet_id: rec.outlet_id.clone(),
            event_type: event_type.to_owned(),
            status: rec.status.as_str().to_owned(),
            payload,
            created_unix: now,
        });
        if self.callbacks.len() > MAX_CALLBACKS {
            let drop_n = self.callbacks.len() - MAX_CALLBACKS;
            self.callbacks.drain(0..drop_n);
        }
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

fn slug(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .take(40)
        .collect()
}

fn title_case_slug(s: &str) -> String {
    s.split(|c| c == '_' || c == '-')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut ch = w.chars();
            match ch.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + ch.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn mask_phone(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 4 {
        format!("******{}", &digits[digits.len() - 4..])
    } else if !digits.is_empty() {
        "****".to_owned()
    } else {
        String::new()
    }
}

fn redact_payload_phones(mut val: Value) -> Value {
    if let Some(obj) = val.as_object_mut() {
        for section in ["customer", "delivery", "rider"] {
            if let Some(sub) = obj.get_mut(section).and_then(Value::as_object_mut) {
                if let Some(p) = sub.get("phone").and_then(Value::as_str) {
                    let masked = mask_phone(p);
                    sub.insert("phone".to_owned(), Value::String(masked));
                }
            }
        }
        if let Some(p) = obj.get("customer_phone").and_then(Value::as_str) {
            let masked = mask_phone(p);
            obj.insert("customer_phone".to_owned(), Value::String(masked));
        }
    }
    val
}

fn compute_commission(gross_paise: i64, cfg: &ProviderConfig) -> (i64, i64, i64, i64) {
    let g = gross_paise.max(0) as i128;
    let commission = (g * cfg.commission_bps.max(0) as i128 / 10_000) as i64;
    let commission_gst = (commission as i128 * cfg.commission_gst_bps.max(0) as i128 / 10_000) as i64;
    let tcs = (g * cfg.tcs_bps.max(0) as i128 / 10_000) as i64;
    let net = (gross_paise - commission - commission_gst - tcs).max(0);
    (commission, commission_gst, tcs, net)
}

impl ServerState {
    pub(crate) fn dispatch_aggregator_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("POST", "/v1/webhooks/aggregator") => return Some(self.age_webhook_ingest(req, now)),
            ("POST", "/v1/webhooks/dlq/retry") => return Some(self.age_dlq_retry(req, now)),
            ("GET", "/v1/aggregator/orders") => return Some(self.age_list_orders(req, now)),
            ("GET", "/v1/aggregator/providers") => return Some(self.age_list_providers(req, now)),
            ("GET", "/v1/aggregator/menu-map") => return Some(self.age_list_menu_map(req, now)),
            ("POST", "/v1/aggregator/menu-map") => return Some(self.age_upsert_menu_map(req, now)),
            ("GET", "/v1/aggregator/reconciliation") => {
                return Some(self.age_reconciliation(req, now));
            }
            ("GET", "/v1/aggregator/callbacks") => return Some(self.age_list_callbacks(req, now)),
            _ => {}
        }

        if let Some(rest) = p.strip_prefix("/v1/aggregator/providers/") {
            if let Some(prov) = rest.strip_suffix("/pause") {
                if m == "POST" && !prov.is_empty() {
                    return Some(self.age_pause_provider(req, prov, now));
                }
            } else if matches!(m, "PUT" | "PATCH") && !rest.contains('/') && !rest.is_empty() {
                return Some(self.age_upsert_provider(req, rest, now));
            }
        }

        if let Some(ext_id) = p.strip_prefix("/v1/aggregator/menu-map/") {
            if m == "DELETE" && !ext_id.is_empty() && !ext_id.contains('/') {
                return Some(self.age_delete_menu_map(req, ext_id, now));
            }
        }

        if let Some(rest) = p.strip_prefix("/v1/aggregator/orders/") {
            if let Some((ev_id, action)) = rest.split_once('/') {
                if m == "POST" && !ev_id.is_empty() {
                    return match action {
                        "ack" => Some(self.age_order_ack(req, ev_id, now)),
                        "accept" => Some(self.age_order_accept(req, ev_id, now)),
                        "reject" => Some(self.age_order_reject(req, ev_id, now)),
                        "status" => Some(self.age_order_status(req, ev_id, now)),
                        "cancel" => Some(self.age_order_cancel(req, ev_id, now)),
                        _ => None,
                    };
                }
            } else if m == "GET" && !rest.is_empty() {
                return Some(self.age_get_order(req, rest, now));
            }
        }

        None
    }

    fn resolve_webhook_outlet(&self, provider: &str, val: &Value) -> String {
        if let Some(oid) = val.get("outlet_id").or_else(|| val.get("branch_id")).and_then(Value::as_str) {
            let clean_oid = clean(oid, 48);
            if self.outlets.contains_key(&clean_oid) {
                return clean_oid;
            }
        }
        if let Some(sref) = val.get("store_ref").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            if self.outlets.contains_key(sref) {
                return sref.to_owned();
            }
            if let Some(cfg) = self
                .aggregator_ext
                .providers
                .values()
                .find(|c| c.provider == provider && c.store_ref == sref)
            {
                return cfg.outlet_id.clone();
            }
        }
        "out-main".to_owned()
    }

    fn effective_provider_cfg(&self, outlet_id: &str, provider: &str, now: u64) -> ProviderConfig {
        let key = format!("{outlet_id}:{provider}");
        self.aggregator_ext
            .providers
            .get(&key)
            .cloned()
            .unwrap_or_else(|| ProviderConfig::default_for(outlet_id, provider, now))
    }

    fn verify_webhook_secret(&self, provider: &str, outlet_id: &str, raw: &[u8], sig_hex: &str, ts_hdr: Option<&str>) -> (String, bool) {
        let cfg_secret = self
            .aggregator_ext
            .providers
            .get(&format!("{outlet_id}:{provider}"))
            .map(|c| c.webhook_secret.as_str())
            .filter(|s| s.len() >= 16);
        let secret = cfg_secret.unwrap_or(self.phase5.webhook_secret.as_str()).to_owned();
        if let Some(ts_raw) = ts_hdr.map(str::trim).filter(|s| !s.is_empty()) {
            let Ok(ts_val) = ts_raw.parse::<u64>() else {
                return (secret, false);
            };
            let signed_msg = [ts_raw.as_bytes(), b".", raw].concat();
            let expected_ts = hex_encode(&hmac_sha256(secret.as_bytes(), &signed_msg));
            let expected_raw = hex_encode(&hmac_sha256(secret.as_bytes(), raw));
            let sig_norm = sig_hex.trim().strip_prefix("sha256=").unwrap_or(sig_hex.trim()).to_ascii_lowercase();
            let ok = secret.len() >= 16
                && (ct_eq(expected_ts.as_bytes(), sig_norm.as_bytes())
                    || ct_eq(expected_raw.as_bytes(), sig_norm.as_bytes()));
            let _ = ts_val;
            return (secret, ok);
        }
        let sig_norm = sig_hex.trim().strip_prefix("sha256=").unwrap_or(sig_hex.trim()).to_ascii_lowercase();
        let expected = hex_encode(&hmac_sha256(secret.as_bytes(), raw));
        let ok = secret.len() >= 16 && ct_eq(expected.as_bytes(), sig_norm.as_bytes());
        (secret, ok)
    }

    fn age_webhook_ingest(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let provider = {
            let p = slug(req.header("x-aggregator-provider").unwrap_or("aggregator"));
            if p.is_empty() { "aggregator".to_owned() } else { p }
        };
        let sig = req.header("x-webhook-signature").unwrap_or("");
        let ts_hdr = req.header("x-webhook-timestamp");
        if let Some(ts_raw) = ts_hdr.map(str::trim).filter(|s| !s.is_empty()) {
            let Ok(ts_num) = ts_raw.parse::<u64>() else {
                return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_WEBHOOK_TIMESTAMP" }));
            };
            if ts_num.abs_diff(now) > MAX_SKEW_SECONDS {
                return HttpResponse::json("401 Unauthorized", json!({ "error": "WEBHOOK_TIMESTAMP_EXPIRED" }));
            }
        }
        let parsed_preview: Option<Value> = serde_json::from_slice(&req.body).ok();
        let outlet_id = parsed_preview
            .as_ref()
            .map(|v| self.resolve_webhook_outlet(&provider, v))
            .unwrap_or_else(|| "out-main".to_owned());

        let (secret, sig_ok) = self.verify_webhook_secret(&provider, &outlet_id, &req.body, sig, ts_hdr);

        // Handle signed control events (`ping`, `order.cancelled`) cleanly before `AggregatorInbox`
        // (which requires an `items` array for order payloads).
        if let Some(ref val) = parsed_preview {
            let ev_kind = val.get("event").and_then(Value::as_str).unwrap_or("");
            if ev_kind == "ping" {
                if !sig_ok {
                    return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_WEBHOOK_HMAC" }));
                }
                return HttpResponse::json("200 OK", json!({ "ok": true, "event": "ping", "provider": provider }));
            }
            if ev_kind == "order.cancelled" {
                if !sig_ok {
                    return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_WEBHOOK_HMAC" }));
                }
                let eid = clean(
                    val.get("event_id")
                        .or_else(|| val.get("order_id"))
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    120,
                );
                let reason = clean(val.get("reason").and_then(Value::as_str).unwrap_or("Cancelled by delivery platform"), 200);
                if eid.is_empty() {
                    return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "MISSING_EVENT_ID" }));
                }
                return self.apply_platform_cancel(&provider, &eid, &reason, false, "webhook", now);
            }
        }

        // Pre-check store enabled/paused only when signature is valid and payload looks like an order
        if sig_ok {
            let cfg = self.effective_provider_cfg(&outlet_id, &provider, now);
            if !cfg.enabled {
                return HttpResponse::json("409 Conflict", json!({ "error": "PROVIDER_DISABLED", "provider": provider, "outlet_id": outlet_id }));
            }
            if cfg.is_currently_paused(now) {
                return HttpResponse::json("409 Conflict", json!({ "error": "STORE_PAUSED", "provider": provider, "outlet_id": outlet_id, "reason": cfg.pause_reason }));
            }
        }

        // Delegate raw-persist + HMAC check + dedupe + DLQ to Phase 5 inbox.
        // If signature used timestamped `ts.body`, pass raw `expected` only after our verified check.
        let sig_for_inbox = if sig_ok {
            hex_encode(&hmac_sha256(secret.as_bytes(), &req.body))
        } else {
            sig.to_owned()
        };
        let env = self
            .phase5
            .aggregator
            .ingest_raw(&provider, &secret, &req.body, &sig_for_inbox, now);

        match env.status {
            WebhookStatus::SignatureRejected => {
                HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_WEBHOOK_HMAC", "envelope_id": env.id }))
            }
            WebhookStatus::Deduplicated => {
                let server_order_id = env
                    .external_event_id
                    .as_deref()
                    .and_then(|eid| self.aggregator_ext.orders.get(&format!("{provider}:{eid}")))
                    .and_then(|r| r.server_order_id.clone());
                HttpResponse::json(
                    "200 OK",
                    json!({ "status": "deduplicated", "envelope_id": env.id, "server_order_id": server_order_id }),
                )
            }
            WebhookStatus::DeadLetter => {
                HttpResponse::json("202 Accepted", json!({ "status": "dlq", "envelope_id": env.id, "error": env.last_error }))
            }
            WebhookStatus::Processed => {
                let Some(eid) = env.external_event_id.clone() else {
                    return HttpResponse::json("201 Created", json!({ "status": "processed", "envelope_id": env.id }));
                };
                let dedup_key = format!("{provider}:{eid}");
                let Some(val) = self.phase5.aggregator.parsed_orders.get(&dedup_key).cloned() else {
                    return HttpResponse::json("201 Created", json!({ "status": "processed", "envelope_id": env.id }));
                };
                match self.materialize_aggregator_order(env.id, &provider, &eid, &val, now) {
                    Ok(rec) => HttpResponse::json(
                        "201 Created",
                        json!({
                            "status": "processed",
                            "envelope_id": env.id,
                            "server_order_id": rec.server_order_id,
                            "order_status": rec.status.as_str(),
                            "gross_paise": rec.gross_paise,
                            "net_payout_paise": rec.net_payout_paise,
                            "unmatched_items": rec.unmatched_items,
                        }),
                    ),
                    Err((status, code, detail)) => {
                        self.log_audit("aggregator-webhook", "aggregator.ingest_warn", &dedup_key, &outlet_id, now, &detail);
                        HttpResponse::json(status, json!({ "error": code, "detail": detail, "envelope_id": env.id }))
                    }
                }
            }
        }
    }

    fn age_dlq_retry(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(id) = v.get("envelope_id").and_then(Value::as_u64) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "ENVELOPE_ID_REQUIRED" }));
        };
        let override_body = v.get("override_body").and_then(Value::as_str);
        match self.phase5.aggregator.retry_dlq(id, override_body) {
            Ok(status) => {
                let mut materialized_id = None;
                if status == WebhookStatus::Processed {
                    if let Some(env) = self.phase5.aggregator.envelopes.iter().find(|e| e.id == id).cloned() {
                        if let Some(eid) = env.external_event_id.as_deref() {
                            let dkey = format!("{}:{eid}", env.provider);
                            if let Some(val) = self.phase5.aggregator.parsed_orders.get(&dkey).cloned() {
                                if let Ok(rec) = self.materialize_aggregator_order(id, &env.provider, eid, &val, now) {
                                    materialized_id = rec.server_order_id;
                                }
                            }
                        }
                    }
                }
                self.log_audit(&sess.user_id, "webhook.dlq_retry", &id.to_string(), "*", now, &format!("{status:?}"));
                HttpResponse::json("200 OK", json!({ "envelope_id": id, "status": status, "server_order_id": materialized_id }))
            }
            Err(code) => HttpResponse::json("404 Not Found", json!({ "error": code })),
        }
    }

    fn materialize_aggregator_order(
        &mut self,
        envelope_id: u64,
        provider: &str,
        event_id: &str,
        val: &Value,
        now: u64,
    ) -> Result<AggregatorOrderRecord, (&'static str, &'static str, String)> {
        let dedup_key = format!("{provider}:{event_id}");
        if let Some(existing) = self.aggregator_ext.orders.get(&dedup_key) {
            return Ok(existing.clone());
        }
        let outlet_id = self.resolve_webhook_outlet(provider, val);
        let outlet = self
            .outlets
            .get(&outlet_id)
            .cloned()
            .ok_or(("404 Not Found", "OUTLET_NOT_FOUND", outlet_id.clone()))?;
        let cfg = self.effective_provider_cfg(&outlet_id, provider, now);

        let raw_items = val
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut lines = Vec::new();
        let mut unmatched = Vec::new();
        let mut paused_hits = Vec::new();

        for it in raw_items {
            let qty = it
                .get("qty")
                .or_else(|| it.get("quantity"))
                .and_then(Value::as_i64)
                .unwrap_or(1)
                .clamp(1, 99);
            let ext_item_id = it
                .get("external_item_id")
                .or_else(|| it.get("merchant_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let menu_item_id = it
                .get("menu_item_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let req_name = it
                .get("name")
                .or_else(|| it.get("title"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let notes = clean(
                it.get("notes")
                    .or_else(|| it.get("kitchen_note"))
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                200,
            );

            // Match order: explicit menu_map -> menu_item_id -> sku -> case-insensitive name
            let mapped_id = if !ext_item_id.is_empty() {
                self.aggregator_ext
                    .menu_map
                    .get(&format!("{outlet_id}:{provider}:{ext_item_id}"))
                    .filter(|m| m.enabled)
                    .map(|m| (m.menu_item_id.clone(), m.platform_price_paise))
            } else {
                None
            };
            let matched = if let Some((mid, plat_price)) = mapped_id {
                self.tools.menu_items.get(&mid).cloned().map(|m| (m, plat_price))
            } else if !menu_item_id.is_empty() {
                self.tools.menu_items.get(menu_item_id).cloned().map(|m| (m, None))
            } else if !ext_item_id.is_empty() {
                self.tools
                    .menu_items
                    .values()
                    .find(|m| m.outlet_id == outlet_id && m.sku.eq_ignore_ascii_case(ext_item_id))
                    .cloned()
                    .map(|m| (m, None))
            } else {
                self.tools
                    .menu_items
                    .values()
                    .find(|m| m.outlet_id == outlet_id && m.name.eq_ignore_ascii_case(req_name))
                    .or_else(|| self.tools.menu_items.values().find(|m| m.name.eq_ignore_ascii_case(req_name)))
                    .cloned()
                    .map(|m| (m, None))
            };

            if let Some((item, mapped_price)) = matched {
                let paused = !item.available
                    || item.paused_until_unix.is_some_and(|u| u > now)
                    || !self.phase3.dish_pauses.is_available(&item.id, now);
                if paused {
                    paused_hits.push(item.name.clone());
                }
                let base_price = mapped_price.unwrap_or(item.price_paise);
                let unit_price_paise = if mapped_price.is_some() {
                    base_price.max(0)
                } else {
                    (base_price as i128 * (10_000 + cfg.price_markup_bps) as i128 / 10_000).max(0) as i64
                };
                lines.push(OrderLineDto {
                    item_name: item.name,
                    station: item.station,
                    notes,
                    unit_price_paise,
                    modifiers_paise: vec![],
                    qty,
                    discount_bps: 0,
                    discount_flat_paise: 0,
                    tax_bps: if cfg.tax_exempt { 0 } else { item.tax_bps },
                    tax_inclusive: false,
                });
            } else {
                let label = if !req_name.is_empty() { req_name } else { ext_item_id };
                unmatched.push(label.to_owned());
                if !cfg.strict_menu_match {
                    let fallback_price = it.get("unit_price_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
                    lines.push(OrderLineDto {
                        item_name: clean(if label.is_empty() { "Platform Item" } else { label }, 120),
                        station: "hot".to_owned(),
                        notes,
                        unit_price_paise: fallback_price,
                        modifiers_paise: vec![],
                        qty,
                        discount_bps: 0,
                        discount_flat_paise: 0,
                        tax_bps: if cfg.tax_exempt { 0 } else { 500 },
                        tax_inclusive: false,
                    });
                }
            }
        }

        if cfg.strict_menu_match && !unmatched.is_empty() {
            return Err((
                "422 Unprocessable Entity",
                "UNMATCHED_MENU_ITEMS",
                unmatched.join(", "),
            ));
        }
        if cfg.strict_menu_match && !paused_hits.is_empty() {
            return Err((
                "409 Conflict",
                "ITEM_PAUSED",
                paused_hits.join(", "),
            ));
        }

        let pricing_in = PricingInput {
            lines: lines
                .iter()
                .map(|l| PricingLineInput {
                    unit_price_paise: l.unit_price_paise,
                    modifiers_paise: vec![],
                    qty: l.qty,
                    discount_bps: 0,
                    discount_flat_paise: 0,
                    tax_bps: l.tax_bps,
                    tax_inclusive: false,
                })
                .collect(),
            order_discount_bps: 0,
            order_discount_flat_paise: 0,
            delivery_fee_paise: 0,
            packaging_fee_paise: val.get("packaging_fee_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            voluntary_service_charge_paise: 0,
            inter_state_igst: false,
            round_to_rupee: true,
            payment_legs_paise: vec![],
        };
        let pricing = compute_order_pricing_paise(&pricing_in)
            .map_err(|e| ("422 Unprocessable Entity", "PRICING_ERROR", format!("{e:?}")))?;

        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let biz_date = business_date_ist(dt, outlet.day_cutoff_minutes).to_string();
        let payment_mode = match val
            .get("payment_mode")
            .and_then(Value::as_str)
            .unwrap_or("prepaid")
            .to_ascii_lowercase()
            .as_str()
        {
            "cod" | "cash" => "cod",
            _ => "prepaid",
        };
        let order_type = match val
            .get("order_type")
            .or_else(|| val.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("delivery")
            .to_ascii_lowercase()
            .as_str()
        {
            "takeaway" | "pickup" => "takeaway",
            _ => "delivery",
        };

        let server_order_id = new_uuid_v7();
        let initial_acc = if cfg.auto_accept {
            AcceptanceState::Accepted
        } else {
            AcceptanceState::Pending
        };
        let initial_status = if cfg.auto_accept {
            AggregatorOrderStatus::Accepted
        } else {
            AggregatorOrderStatus::Pending
        };
        let cust = val.get("customer").unwrap_or(&Value::Null);
        let cust_name = clean(
            cust.get("name").and_then(Value::as_str).unwrap_or(&format!("{} guest", cfg.display_label)),
            120,
        );
        let cust_phone = cust.get("phone").and_then(Value::as_str).unwrap_or("");
        let del = val.get("delivery").unwrap_or(&Value::Null);
        let del_addr = clean(del.get("address").and_then(Value::as_str).unwrap_or(""), 240);
        let del_pin = clean(del.get("pincode").and_then(Value::as_str).unwrap_or(""), 12);
        let notes = clean(val.get("notes").and_then(Value::as_str).unwrap_or(""), 240);

        let ord = StoredOrder {
            id: server_order_id.clone(),
            temp_offline_id: Some(format!("AGG-{}-{}", provider.to_ascii_uppercase(), event_id)),
            outlet_id: outlet.id.clone(),
            outlet_code: outlet.code.clone(),
            business_date: biz_date.clone(),
            invoice_no: None,
            lifecycle: OrderLifecycle {
                version: 1,
                acceptance: initial_acc,
                kot: KotState::NotSent,
                billing: bhojantra_core::ledger_math::BillingState::Unpaid,
                confirm_started: false,
            },
            pricing: pricing.clone(),
            items: lines,
            customer_phone: if cust_phone.trim().is_empty() {
                None
            } else {
                Some(clean(cust_phone, 24))
            },
            payment_method: if payment_mode == "cod" {
                "cod".to_owned()
            } else {
                "aggregator_settlement".to_owned()
            },
            void_reason: None,
            created_unix: now,
        };
        self.orders.insert(server_order_id.clone(), ord);

        let (commission_paise, commission_gst_paise, tcs_paise, net_payout_paise) =
            compute_commission(pricing.grand_total_paise, &cfg);

        let rec = AggregatorOrderRecord {
            dedup_key: dedup_key.clone(),
            envelope_id,
            provider: provider.to_owned(),
            external_event_id: event_id.to_owned(),
            outlet_id: outlet.id,
            server_order_id: Some(server_order_id.clone()),
            order_type: order_type.to_owned(),
            payment_mode: payment_mode.to_owned(),
            customer_name: cust_name,
            customer_phone_masked: mask_phone(cust_phone),
            delivery_address: del_addr,
            delivery_pincode: del_pin,
            notes,
            status: initial_status,
            acknowledged: cfg.auto_accept,
            acknowledged_by: cfg.auto_accept.then(|| "auto-accept".to_owned()),
            acknowledged_unix: cfg.auto_accept.then_some(now),
            prep_time_minutes: cfg.default_prep_minutes,
            reject_reason: None,
            cancel_needs_attention: false,
            rider_name: None,
            rider_phone_masked: None,
            rider_vehicle: None,
            eta_minutes: None,
            gross_paise: pricing.grand_total_paise,
            tax_paise: pricing.cgst_paise + pricing.sgst_paise + pricing.igst_paise,
            commission_paise,
            commission_gst_paise,
            tcs_paise,
            net_payout_paise,
            unmatched_items: unmatched,
            business_date: biz_date,
            received_unix: now,
            updated_unix: now,
        };
        self.aggregator_ext.push_callback(
            &rec,
            if cfg.auto_accept { "order.accepted" } else { "order.received" },
            json!({ "server_order_id": server_order_id, "prep_time_minutes": cfg.default_prep_minutes }),
            now,
        );
        self.aggregator_ext.orders.insert(dedup_key, rec.clone());
        Ok(rec)
    }

    fn find_aggregator_key(&self, event_id: &str, provider_hint: Option<&str>) -> Option<String> {
        if let Some(p) = provider_hint.map(slug).filter(|s| !s.is_empty()) {
            let k = format!("{p}:{event_id}");
            if self.aggregator_ext.orders.contains_key(&k) {
                return Some(k);
            }
        }
        self.aggregator_ext
            .orders
            .values()
            .filter(|r| r.external_event_id == event_id)
            .max_by_key(|r| r.received_unix)
            .map(|r| r.dedup_key.clone())
    }

    fn age_list_orders(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid_filter = query_param(req, "outlet_id");
        let prov_filter = query_param(req, "provider").map(slug);
        let status_filter = query_param(req, "status").and_then(AggregatorOrderStatus::parse);
        let needs_attn = query_param(req, "needs_attention")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

        if let Some(oid) = oid_filter {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, oid, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }

        let mut orders: Vec<Value> = Vec::new();
        for rec in self.aggregator_ext.orders.values() {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &rec.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid_filter.is_some_and(|x| rec.outlet_id != x) { continue; }
            if prov_filter.as_deref().is_some_and(|x| !x.is_empty() && rec.provider != x) { continue; }
            if status_filter.is_some_and(|x| rec.status != x) { continue; }
            if needs_attn && !rec.cancel_needs_attention { continue; }

            let payload = self
                .phase5
                .aggregator
                .parsed_orders
                .get(&rec.dedup_key)
                .cloned()
                .map(redact_payload_phones)
                .unwrap_or(Value::Null);
            orders.push(json!({
                "envelope_id": rec.envelope_id,
                "provider": rec.provider,
                "external_event_id": rec.external_event_id,
                "outlet_id": rec.outlet_id,
                "server_order_id": rec.server_order_id,
                "status": rec.status.as_str(),
                "acknowledged": rec.acknowledged,
                "cancel_needs_attention": rec.cancel_needs_attention,
                "order_type": rec.order_type,
                "payment_mode": rec.payment_mode,
                "customer_name": rec.customer_name,
                "customer_phone_masked": rec.customer_phone_masked,
                "prep_time_minutes": rec.prep_time_minutes,
                "rider_name": rec.rider_name,
                "rider_phone_masked": rec.rider_phone_masked,
                "eta_minutes": rec.eta_minutes,
                "gross_paise": rec.gross_paise,
                "tax_paise": rec.tax_paise,
                "commission_paise": rec.commission_paise,
                "commission_gst_paise": rec.commission_gst_paise,
                "tcs_paise": rec.tcs_paise,
                "net_payout_paise": rec.net_payout_paise,
                "unmatched_items": rec.unmatched_items,
                "received_unix": rec.received_unix,
                "updated_unix": rec.updated_unix,
                "payload": payload,
            }));
        }

        // Also include legacy phase5 envelopes that were ingested prior to aggregator_ext
        // using the FIXED `provider:event_id` lookup key!
        for e in self
            .phase5
            .aggregator
            .envelopes
            .iter()
            .filter(|e| matches!(e.status, WebhookStatus::Processed))
        {
            let Some(eid) = e.external_event_id.as_deref() else { continue };
            let dkey = format!("{}:{eid}", e.provider);
            if self.aggregator_ext.orders.contains_key(&dkey) {
                continue;
            }
            if prov_filter.as_deref().is_some_and(|x| !x.is_empty() && e.provider != x) { continue; }
            if status_filter.is_some() || needs_attn { continue; }
            let parsed = self
                .phase5
                .aggregator
                .parsed_orders
                .get(&dkey)
                .cloned()
                .map(redact_payload_phones)
                .unwrap_or(Value::Null);
            orders.push(json!({
                "envelope_id": e.id,
                "provider": e.provider,
                "external_event_id": eid,
                "received_unix": e.received_unix,
                "payload": parsed,
            }));
        }

        let dlq_count = self
            .phase5
            .aggregator
            .envelopes
            .iter()
            .filter(|e| matches!(e.status, WebhookStatus::DeadLetter))
            .count();
        HttpResponse::json("200 OK", json!({ "count": orders.len(), "dlq_count": dlq_count, "orders": orders }))
    }

    fn age_get_order(&self, req: &HttpRequest, event_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(k) = self.find_aggregator_key(event_id, query_param(req, "provider")) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "AGGREGATOR_ORDER_NOT_FOUND" }));
        };
        let rec = &self.aggregator_ext.orders[&k];
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &rec.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let payload = self
            .phase5
            .aggregator
            .parsed_orders
            .get(&k)
            .cloned()
            .map(redact_payload_phones)
            .unwrap_or(Value::Null);
        HttpResponse::json("200 OK", json!({ "order": rec, "payload": payload }))
    }

    fn age_order_ack(&mut self, req: &HttpRequest, event_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let phint = body.get("provider").and_then(Value::as_str).or_else(|| query_param(req, "provider"));
        if let Some(key) = self.find_aggregator_key(event_id, phint) {
            let rec = self.aggregator_ext.orders.get_mut(&key).unwrap();
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &rec.outlet_id, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
            let oid = rec.outlet_id.clone();
            if !rec.acknowledged {
                rec.acknowledged = true;
                rec.acknowledged_by = Some(sess.user_id.clone());
                rec.acknowledged_unix = Some(now);
                rec.updated_unix = now;
                let snap = rec.clone();
                self.aggregator_ext.push_callback(&snap, "order.acknowledged", json!({ "by": sess.user_id }), now);
            }
            self.log_audit(&sess.user_id, "aggregator.ack", event_id, &oid, now, "acknowledged");
            return HttpResponse::json("200 OK", json!({ "external_event_id": event_id, "status": "acknowledged", "acknowledged_by": sess.user_id }));
        }
        // Legacy envelope fallback
        let found = self.phase5.aggregator.envelopes.iter().any(|e| e.external_event_id.as_deref() == Some(event_id));
        if !found {
            return HttpResponse::json("404 Not Found", json!({ "error": "AGGREGATOR_ORDER_NOT_FOUND" }));
        }
        self.log_audit(&sess.user_id, "aggregator.ack", event_id, "*", now, "acknowledged");
        HttpResponse::json("200 OK", json!({ "external_event_id": event_id, "status": "acknowledged", "acknowledged_by": sess.user_id }))
    }

    fn age_order_accept(&mut self, req: &HttpRequest, event_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let phint = body.get("provider").and_then(Value::as_str).or_else(|| query_param(req, "provider"));
        let Some(key) = self.find_aggregator_key(event_id, phint) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "AGGREGATOR_ORDER_NOT_FOUND" }));
        };
        let prep_min = body.get("prep_time_minutes").and_then(Value::as_u64).map(|n| n.clamp(5, 180) as u16);
        let auto_kot = body.get("auto_fire_kot").and_then(Value::as_bool).unwrap_or(false);

        let rec = self.aggregator_ext.orders.get_mut(&key).unwrap();
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &rec.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if !rec.status.can_transition_to(AggregatorOrderStatus::Accepted) {
            return HttpResponse::json("409 Conflict", json!({ "error": "INVALID_TRANSITION", "current": rec.status.as_str() }));
        }
        rec.status = AggregatorOrderStatus::Accepted;
        rec.acknowledged = true;
        rec.acknowledged_by = Some(sess.user_id.clone());
        rec.acknowledged_unix = Some(now);
        if let Some(p) = prep_min { rec.prep_time_minutes = p; }
        rec.updated_unix = now;
        let server_oid = rec.server_order_id.clone();
        let oid = rec.outlet_id.clone();
        let prep = rec.prep_time_minutes;
        let snap = rec.clone();

        if let Some(sid) = server_oid.as_deref() {
            if let Some(ord) = self.orders.get_mut(sid) {
                ord.lifecycle.acceptance = AcceptanceState::Accepted;
                if auto_kot && ord.lifecycle.kot == KotState::NotSent {
                    ord.lifecycle.kot = KotState::Sent;
                    ord.lifecycle.confirm_started = true;
                }
                ord.lifecycle.version += 1;
            }
        }
        self.aggregator_ext.push_callback(&snap, "order.accepted", json!({ "prep_time_minutes": prep, "auto_fire_kot": auto_kot }), now);
        self.log_audit(&sess.user_id, "aggregator.accept", event_id, &oid, now, &format!("prep={prep}"));
        HttpResponse::json("200 OK", json!({ "external_event_id": event_id, "server_order_id": server_oid, "status": "accepted", "prep_time_minutes": prep }))
    }

    fn age_order_reject(&mut self, req: &HttpRequest, event_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(body) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reason = clean(body.get("reason").and_then(Value::as_str).unwrap_or(""), 200);
        if reason.len() < 3 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "REJECT_REASON_REQUIRED" }));
        }
        let phint = body.get("provider").and_then(Value::as_str).or_else(|| query_param(req, "provider"));
        let Some(key) = self.find_aggregator_key(event_id, phint) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "AGGREGATOR_ORDER_NOT_FOUND" }));
        };
        let rec = self.aggregator_ext.orders.get_mut(&key).unwrap();
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &rec.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if matches!(rec.status, AggregatorOrderStatus::Dispatched | AggregatorOrderStatus::Delivered) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_ALREADY_DISPATCHED" }));
        }
        if matches!(rec.status, AggregatorOrderStatus::Preparing | AggregatorOrderStatus::Ready)
            && !sess.role.can_approve_cash()
        {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OVERRIDE_REQUIRED" }));
        }
        rec.status = AggregatorOrderStatus::Rejected;
        rec.reject_reason = Some(reason.clone());
        rec.updated_unix = now;
        let server_oid = rec.server_order_id.clone();
        let oid = rec.outlet_id.clone();
        let snap = rec.clone();
        if let Some(sid) = server_oid.as_deref() {
            if let Some(ord) = self.orders.get_mut(sid) {
                ord.lifecycle.acceptance = AcceptanceState::Rejected;
                ord.void_reason = Some(reason.clone());
                ord.lifecycle.version += 1;
            }
        }
        self.aggregator_ext.push_callback(&snap, "order.rejected", json!({ "reason": reason }), now);
        self.log_audit(&sess.user_id, "aggregator.reject", event_id, &oid, now, &reason);
        HttpResponse::json("200 OK", json!({ "external_event_id": event_id, "status": "rejected", "reason": reason }))
    }

    fn age_order_status(&mut self, req: &HttpRequest, event_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(body) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(next) = body.get("status").and_then(Value::as_str).and_then(AggregatorOrderStatus::parse) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_STATUS" }));
        };
        let phint = body.get("provider").and_then(Value::as_str).or_else(|| query_param(req, "provider"));
        let Some(key) = self.find_aggregator_key(event_id, phint) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "AGGREGATOR_ORDER_NOT_FOUND" }));
        };
        let rec = self.aggregator_ext.orders.get_mut(&key).unwrap();
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &rec.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if !rec.status.can_transition_to(next) {
            return HttpResponse::json("409 Conflict", json!({ "error": "INVALID_STATUS_TRANSITION", "from": rec.status.as_str(), "to": next.as_str() }));
        }
        rec.status = next;
        if let Some(rn) = body.get("rider_name").and_then(Value::as_str) {
            rec.rider_name = Some(clean(rn, 80));
        }
        if let Some(rp) = body.get("rider_phone").and_then(Value::as_str) {
            rec.rider_phone_masked = Some(mask_phone(rp));
        }
        if let Some(rv) = body.get("rider_vehicle").and_then(Value::as_str) {
            rec.rider_vehicle = Some(clean(rv, 40));
        }
        if let Some(eta) = body.get("eta_minutes").and_then(Value::as_u64) {
            rec.eta_minutes = Some(eta.clamp(1, 240) as u16);
        }
        rec.updated_unix = now;
        let server_oid = rec.server_order_id.clone();
        let oid = rec.outlet_id.clone();
        let snap = rec.clone();
        if let Some(sid) = server_oid.as_deref() {
            if let Some(ord) = self.orders.get_mut(sid) {
                match next {
                    AggregatorOrderStatus::Preparing => {
                        ord.lifecycle.kot = KotState::Preparing;
                        ord.lifecycle.confirm_started = true;
                    }
                    AggregatorOrderStatus::Ready => {
                        ord.lifecycle.kot = KotState::Ready;
                        ord.lifecycle.confirm_started = true;
                    }
                    AggregatorOrderStatus::Dispatched | AggregatorOrderStatus::Delivered => {
                        ord.lifecycle.kot = KotState::Served;
                        ord.lifecycle.confirm_started = true;
                    }
                    AggregatorOrderStatus::Cancelled => {
                        ord.lifecycle.acceptance = AcceptanceState::Cancelled;
                    }
                    _ => {}
                }
                ord.lifecycle.version += 1;
            }
        }
        let cb_event = format!("order.{}", next.as_str());
        self.aggregator_ext.push_callback(
            &snap,
            &cb_event,
            json!({ "rider_name": snap.rider_name, "rider_phone_masked": snap.rider_phone_masked, "eta_minutes": snap.eta_minutes }),
            now,
        );
        self.log_audit(&sess.user_id, "aggregator.status", event_id, &oid, now, next.as_str());
        HttpResponse::json("200 OK", json!({
            "external_event_id": event_id,
            "status": next.as_str(),
            "rider_name": snap.rider_name,
            "rider_phone_masked": snap.rider_phone_masked,
            "eta_minutes": snap.eta_minutes,
        }))
    }

    fn apply_platform_cancel(
        &mut self,
        provider: &str,
        event_id: &str,
        reason: &str,
        manager_override: bool,
        actor: &str,
        now: u64,
    ) -> HttpResponse {
        let Some(key) = self.find_aggregator_key(event_id, Some(provider)) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "AGGREGATOR_ORDER_NOT_FOUND" }));
        };
        let rec = self.aggregator_ext.orders.get_mut(&key).unwrap();
        let oid = rec.outlet_id.clone();
        if rec.status == AggregatorOrderStatus::Pending || manager_override {
            rec.status = AggregatorOrderStatus::Cancelled;
            rec.reject_reason = Some(reason.to_owned());
            rec.cancel_needs_attention = false;
            rec.updated_unix = now;
            let server_oid = rec.server_order_id.clone();
            let snap = rec.clone();
            if let Some(sid) = server_oid.as_deref() {
                if let Some(ord) = self.orders.get_mut(sid) {
                    ord.lifecycle.acceptance = AcceptanceState::Cancelled;
                    ord.void_reason = Some(reason.to_owned());
                    ord.lifecycle.version += 1;
                }
            }
            self.aggregator_ext.push_callback(&snap, "order.cancelled", json!({ "reason": reason }), now);
            self.log_audit(actor, "aggregator.cancel", event_id, &oid, now, reason);
            return HttpResponse::json("200 OK", json!({ "ok": true, "cancelled": true, "status": "cancelled" }));
        }
        // Already accepted or cooking: flag for manual staff review instead of silently discarding!
        rec.cancel_needs_attention = true;
        rec.updated_unix = now;
        let cur = rec.status.as_str();
        self.log_audit(actor, "aggregator.cancel_needs_attention", event_id, &oid, now, &format!("status={cur};{reason}"));
        HttpResponse::json("200 OK", json!({ "ok": true, "cancelled": false, "needs_attention": true, "current_status": cur }))
    }

    fn age_order_cancel(&mut self, req: &HttpRequest, event_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let phint = body.get("provider").and_then(Value::as_str).or_else(|| query_param(req, "provider")).unwrap_or("");
        let reason = clean(body.get("reason").and_then(Value::as_str).unwrap_or("Cancelled by platform"), 200);
        let mgr_override = body.get("manager_override").and_then(Value::as_bool).unwrap_or(false) && sess.role.can_approve_cash();
        self.apply_platform_cancel(phint, event_id, &reason, mgr_override, &sess.user_id, now)
    }

    fn age_list_providers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let list: Vec<Value> = self
            .aggregator_ext
            .providers
            .values()
            .filter(|c| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &c.outlet_id, &self.rbac_policy))
            .filter(|c| oid.map_or(true, |x| c.outlet_id == x))
            .map(|c| c.masked_json(now))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "providers": list }))
    }

    fn age_upsert_provider(&mut self, req: &HttpRequest, raw_prov: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let prov = slug(raw_prov);
        if prov.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PROVIDER" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !self.outlets.contains_key(&outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let key = format!("{outlet_id}:{prov}");
        let mut cfg = self
            .aggregator_ext
            .providers
            .get(&key)
            .cloned()
            .unwrap_or_else(|| ProviderConfig::default_for(&outlet_id, &prov, now));

        if let Some(s) = v.get("display_label").and_then(Value::as_str) { cfg.display_label = clean(s, 60); }
        if let Some(s) = v.get("store_ref").and_then(Value::as_str) { cfg.store_ref = clean(s, 64); }
        if let Some(b) = v.get("enabled").and_then(Value::as_bool) { cfg.enabled = b; }
        if let Some(b) = v.get("auto_accept").and_then(Value::as_bool) { cfg.auto_accept = b; }
        if let Some(n) = v.get("default_prep_minutes").and_then(Value::as_u64) { cfg.default_prep_minutes = n.clamp(5, 180) as u16; }
        if let Some(b) = v.get("strict_menu_match").and_then(Value::as_bool) { cfg.strict_menu_match = b; }
        if let Some(n) = v.get("commission_bps").and_then(Value::as_i64) { cfg.commission_bps = n.clamp(0, 5_000); }
        if let Some(n) = v.get("commission_gst_bps").and_then(Value::as_i64) { cfg.commission_gst_bps = n.clamp(0, 2_800); }
        if let Some(n) = v.get("tcs_bps").and_then(Value::as_i64) { cfg.tcs_bps = n.clamp(0, 500); }
        if let Some(n) = v.get("price_markup_bps").and_then(Value::as_i64) { cfg.price_markup_bps = n.clamp(-5_000, 10_000); }
        if let Some(b) = v.get("tax_exempt").and_then(Value::as_bool) { cfg.tax_exempt = b; }
        if let Some(b) = v.get("make_unpaid").and_then(Value::as_bool) { cfg.make_unpaid = b; }
        if let Some(s) = v.get("series_prefix").and_then(Value::as_str) { cfg.series_prefix = clean(s, 16); }
        if let Some(sec) = v.get("webhook_secret").and_then(Value::as_str) {
            let trimmed = sec.trim();
            if !trimmed.is_empty() && trimmed.len() < 16 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "WEBHOOK_SECRET_TOO_SHORT" }));
            }
            cfg.webhook_secret = trimmed.to_owned();
        }
        cfg.updated_unix = now;
        let out = cfg.masked_json(now);
        self.aggregator_ext.providers.insert(key, cfg);
        self.log_audit(&sess.user_id, "aggregator.provider_upsert", &prov, &outlet_id, now, "updated");
        HttpResponse::json("200 OK", out)
    }

    fn age_pause_provider(&mut self, req: &HttpRequest, raw_prov: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let prov = slug(raw_prov);
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let outlet_id = clean(body.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(true);
        let reason = clean(body.get("reason").and_then(Value::as_str).unwrap_or(""), 160);
        let until = body.get("duration_minutes").and_then(Value::as_u64).map(|m| now + m.clamp(1, 10_080) * 60);
        let key = format!("{outlet_id}:{prov}");
        let mut cfg = self
            .aggregator_ext
            .providers
            .get(&key)
            .cloned()
            .unwrap_or_else(|| ProviderConfig::default_for(&outlet_id, &prov, now));
        cfg.paused = paused;
        cfg.pause_reason = if paused { reason } else { String::new() };
        cfg.paused_until_unix = if paused { until } else { None };
        cfg.updated_unix = now;
        let out = cfg.masked_json(now);
        self.aggregator_ext.providers.insert(key, cfg);
        self.log_audit(&sess.user_id, "aggregator.provider_pause", &prov, &outlet_id, now, if paused { "paused" } else { "resumed" });
        HttpResponse::json("200 OK", out)
    }

    fn age_list_menu_map(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let prov = query_param(req, "provider").map(slug);
        let items: Vec<Value> = self
            .aggregator_ext
            .menu_map
            .values()
            .filter(|m| oid.map_or(true, |x| m.outlet_id == x))
            .filter(|m| prov.as_deref().is_some_and(|x| !x.is_empty()).then_some(true).map_or(true, |_| m.provider == prov.as_deref().unwrap_or("")))
            .map(|m| {
                let live = self.tools.menu_items.get(&m.menu_item_id);
                let live_avail = live.is_some_and(|it| {
                    it.available
                        && !it.paused_until_unix.is_some_and(|u| u > now)
                        && self.phase3.dish_pauses.is_available(&it.id, now)
                });
                json!({
                    "outlet_id": m.outlet_id,
                    "provider": m.provider,
                    "external_item_id": m.external_item_id,
                    "external_name": m.external_name,
                    "menu_item_id": m.menu_item_id,
                    "menu_item_name": live.map(|x| x.name.as_str()).unwrap_or(""),
                    "platform_price_paise": m.platform_price_paise,
                    "enabled": m.enabled,
                    "live_available": live_avail,
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": items.len(), "mappings": items }))
    }

    fn age_upsert_menu_map(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let provider = slug(v.get("provider").and_then(Value::as_str).unwrap_or(""));
        let ext_id = clean(v.get("external_item_id").and_then(Value::as_str).unwrap_or(""), 64);
        let menu_item_id = clean(v.get("menu_item_id").and_then(Value::as_str).unwrap_or(""), 64);
        if provider.is_empty() || ext_id.is_empty() || menu_item_id.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PROVIDER_EXT_ID_AND_MENU_ITEM_REQUIRED" }));
        }
        if !self.tools.menu_items.contains_key(&menu_item_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "MENU_ITEM_NOT_FOUND" }));
        }
        let ext_name = clean(v.get("external_name").and_then(Value::as_str).unwrap_or(""), 120);
        let plat_price = v.get("platform_price_paise").and_then(Value::as_i64).filter(|&p| p >= 0);
        let enabled = v.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let key = format!("{outlet_id}:{provider}:{ext_id}");
        let row = MenuPlatformMapping {
            outlet_id: outlet_id.clone(),
            provider: provider.clone(),
            external_item_id: ext_id.clone(),
            external_name: ext_name,
            menu_item_id,
            platform_price_paise: plat_price,
            enabled,
            updated_unix: now,
        };
        self.aggregator_ext.menu_map.insert(key, row.clone());
        self.log_audit(&sess.user_id, "aggregator.menu_map", &ext_id, &outlet_id, now, &provider);
        HttpResponse::json("200 OK", json!({ "mapping": row }))
    }

    fn age_delete_menu_map(&mut self, req: &HttpRequest, ext_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        let prov = query_param(req, "provider").map(slug).unwrap_or_default();
        let target_key = if !prov.is_empty() {
            Some(format!("{oid}:{prov}:{ext_id}"))
        } else {
            self.aggregator_ext
                .menu_map
                .keys()
                .find(|k| k.ends_with(&format!(":{ext_id}")))
                .cloned()
        };
        let Some(k) = target_key.filter(|k| self.aggregator_ext.menu_map.contains_key(k)) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "MENU_MAPPING_NOT_FOUND" }));
        };
        self.aggregator_ext.menu_map.remove(&k);
        self.log_audit(&sess.user_id, "aggregator.menu_map_delete", ext_id, oid, now, &k);
        HttpResponse::json("200 OK", json!({ "deleted": ext_id }))
    }

    fn age_reconciliation(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let prov = query_param(req, "provider").map(slug);
        let bdate = query_param(req, "business_date");

        let mut by_provider: BTreeMap<String, (usize, i64, i64, i64, i64, i64, i64)> = BTreeMap::new();
        for rec in self.aggregator_ext.orders.values() {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &rec.outlet_id, &self.rbac_policy) { continue; }
            if oid.is_some_and(|x| rec.outlet_id != x) { continue; }
            if prov.as_deref().is_some_and(|x| !x.is_empty() && rec.provider != x) { continue; }
            if bdate.is_some_and(|x| rec.business_date != x) { continue; }
            if matches!(rec.status, AggregatorOrderStatus::Rejected | AggregatorOrderStatus::Cancelled) {
                continue;
            }
            let entry = by_provider.entry(rec.provider.clone()).or_insert((0, 0, 0, 0, 0, 0, 0));
            entry.0 += 1;
            entry.1 += rec.gross_paise;
            entry.2 += rec.tax_paise;
            entry.3 += rec.commission_paise;
            entry.4 += rec.commission_gst_paise;
            entry.5 += rec.tcs_paise;
            entry.6 += rec.net_payout_paise;
        }
        let mut total = (0usize, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64);
        let providers: Vec<Value> = by_provider
            .into_iter()
            .map(|(p, t)| {
                total.0 += t.0; total.1 += t.1; total.2 += t.2; total.3 += t.3;
                total.4 += t.4; total.5 += t.5; total.6 += t.6;
                json!({
                    "provider": p,
                    "order_count": t.0,
                    "gross_paise": t.1,
                    "tax_paise": t.2,
                    "commission_paise": t.3,
                    "commission_gst_paise": t.4,
                    "tcs_paise": t.5,
                    "net_payout_paise": t.6,
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({
            "providers": providers,
            "total": {
                "order_count": total.0,
                "gross_paise": total.1,
                "tax_paise": total.2,
                "commission_paise": total.3,
                "commission_gst_paise": total.4,
                "tcs_paise": total.5,
                "net_payout_paise": total.6,
            }
        }))
    }

    fn age_list_callbacks(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let prov = query_param(req, "provider").map(slug);
        let eid = query_param(req, "event_id");
        let list: Vec<_> = self
            .aggregator_ext
            .callbacks
            .iter()
            .filter(|c| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &c.outlet_id, &self.rbac_policy))
            .filter(|c| prov.as_deref().is_some_and(|x| !x.is_empty()).then_some(true).map_or(true, |_| c.provider == prov.as_deref().unwrap_or("")))
            .filter(|c| eid.map_or(true, |x| c.external_event_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "callbacks": list }))
    }
}
