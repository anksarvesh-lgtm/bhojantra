//! Phase 5 REST endpoints:
//! - POST /v1/sync/push            (idempotency + correlation + station trace + TMP-* reconciliation)
//! - GET  /v1/sync/probe           (LAN/WAN reachability check + trace echo)
//! - POST /v1/webhooks/aggregator  (raw-body HMAC-SHA256 -> raw persist -> dedupe -> DLQ)
//! - GET  /v1/webhooks/dlq         (dead-letter inspection)
//! - POST /v1/webhooks/dlq/retry   (manual retry with optional repaired JSON)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use bhojantra_core::ledger_math::{new_uuid_v7, TEMP_OFFLINE_PREFIX};
use bhojantra_core::sync_phase5::{
    AggregatorInbox, TraceHeaders, WebhookStatus, HEADER_CORRELATION_ID, HEADER_IDEMPOTENCY_KEY,
    HEADER_STATION_ID,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Phase5State {
    pub webhook_secret: String,
    pub idempotency_cache: BTreeMap<String, String>, // idem_key -> cached response JSON
    pub temp_to_server: BTreeMap<String, String>,    // TMP-* -> server UUIDv7
    pub aggregator: AggregatorInbox,
}

impl Phase5State {
    pub fn seeded(production_mode: bool) -> Self {
        let webhook_secret = std::env::var("BHOJANTRA_AGGREGATOR_SECRET")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| {
                if production_mode {
                    String::new()
                } else {
                    "dev-aggregator-hmac-secret-0123456789abcdef".to_owned()
                }
            });
        Self {
            webhook_secret,
            idempotency_cache: BTreeMap::new(),
            temp_to_server: BTreeMap::new(),
            aggregator: AggregatorInbox::default(),
        }
    }
}

impl ServerState {
    pub(crate) fn dispatch_phase5(&mut self, req: &HttpRequest, now: u64) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/v1/sync/push") => self.p5_sync_push(req, now),
            ("GET", "/v1/sync/probe") => self.p5_sync_probe(req),
            ("POST", "/v1/webhooks/aggregator") => self.p5_webhook_ingest(req, now),
            ("GET", "/v1/webhooks/dlq") => self.p5_dlq_list(req, now),
            ("POST", "/v1/webhooks/dlq/retry") => self.p5_dlq_retry(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn p5_sync_probe(&self, req: &HttpRequest) -> HttpResponse {
        let corr = req.header("x-correlation-id").unwrap_or("probe").to_owned();
        HttpResponse::json(
            "200 OK",
            json!({ "reachable": true, "tier": "online", "correlation_id": corr }),
        )
        .with_header(HEADER_CORRELATION_ID, corr)
    }

    fn p5_sync_push(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let trace = TraceHeaders {
            idempotency_key: req.header("x-idempotency-key").unwrap_or("").to_owned(),
            correlation_id: req.header("x-correlation-id").unwrap_or("").to_owned(),
            station_id: req.header("x-station-id").unwrap_or("").to_owned(),
        };
        if let Err(code) = trace.validate() {
            return HttpResponse::json("400 Bad Request", json!({ "error": code }));
        }

        // Idempotent replay returns original response without duplicate writes
        if let Some(cached) = self.phase5.idempotency_cache.get(&trace.idempotency_key) {
            return HttpResponse {
                status: "200 OK",
                body: cached.clone(),
                raw_body: None,
                extra_headers: vec![
                    (HEADER_IDEMPOTENCY_KEY.to_owned(), trace.idempotency_key),
                    (HEADER_CORRELATION_ID.to_owned(), trace.correlation_id),
                    (HEADER_STATION_ID.to_owned(), trace.station_id),
                    ("X-Idempotent-Replay".to_owned(), "true".to_owned()),
                ],
            };
        }

        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let temp_id = v.get("temp_offline_id").and_then(Value::as_str).unwrap_or("").trim();
        if !temp_id.starts_with(TEMP_OFFLINE_PREFIX) {
            return HttpResponse::json(
                "400 Bad Request",
                json!({ "error": "TEMP_OFFLINE_ID_MUST_START_WITH_TMP" }),
            );
        }
        let server_id = self
            .phase5
            .temp_to_server
            .entry(temp_id.to_owned())
            .or_insert_with(new_uuid_v7)
            .clone();
        let body = json!({
            "reconciled": true,
            "temp_offline_id": temp_id,
            "server_order_id": server_id,
            "station_id": trace.station_id,
        })
        .to_string();
        self.phase5
            .idempotency_cache
            .insert(trace.idempotency_key.clone(), body.clone());
        self.log_audit(&sess.user_id, "sync.push", temp_id, "*", now, &server_id);
        HttpResponse {
            status: "201 Created",
            body,
            raw_body: None,
            extra_headers: vec![
                (HEADER_IDEMPOTENCY_KEY.to_owned(), trace.idempotency_key),
                (HEADER_CORRELATION_ID.to_owned(), trace.correlation_id),
                (HEADER_STATION_ID.to_owned(), trace.station_id),
            ],
        }
    }

    fn p5_webhook_ingest(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let provider = req.header("x-aggregator-provider").unwrap_or("aggregator");
        let sig = req.header("x-webhook-signature").unwrap_or("");
        let secret = self.phase5.webhook_secret.clone();
        let env = self
            .phase5
            .aggregator
            .ingest_raw(provider, &secret, &req.body, sig, now);
        match env.status {
            WebhookStatus::SignatureRejected => {
                HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_WEBHOOK_HMAC", "envelope_id": env.id }))
            }
            WebhookStatus::Processed => {
                HttpResponse::json("201 Created", json!({ "status": "processed", "envelope_id": env.id }))
            }
            WebhookStatus::Deduplicated => {
                HttpResponse::json("200 OK", json!({ "status": "deduplicated", "envelope_id": env.id }))
            }
            WebhookStatus::DeadLetter => {
                HttpResponse::json("202 Accepted", json!({ "status": "dlq", "envelope_id": env.id, "error": env.last_error }))
            }
        }
    }

    fn p5_dlq_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let items = self.phase5.aggregator.dlq_items();
        HttpResponse::json("200 OK", json!({ "count": items.len(), "dlq": items }))
    }

    fn p5_dlq_retry(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(id) = v.get("envelope_id").and_then(Value::as_u64) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "ENVELOPE_ID_REQUIRED" }));
        };
        let override_body = v.get("override_body").and_then(Value::as_str);
        match self.phase5.aggregator.retry_dlq(id, override_body) {
            Ok(status) => {
                self.log_audit(&sess.user_id, "webhook.dlq_retry", &id.to_string(), "*", now, &format!("{status:?}"));
                HttpResponse::json("200 OK", json!({ "envelope_id": id, "status": status }))
            }
            Err(code) => HttpResponse::json("404 Not Found", json!({ "error": code })),
        }
    }
}
