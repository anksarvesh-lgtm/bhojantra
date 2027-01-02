//! Pure-Rust client contract & batch engine for the reusable Cloudflare Sync Worker
//! (`GET /v1/sync?cursor=`, `POST /v1/sync`, `POST /v1/ws-ticket`).
//!
//! Uses a transport-agnostic `SyncTransport` trait so macOS, Windows, and Android
//! hosts can attach their native HTTPS/TLS stack with zero extra dependencies in
//! `bhojantra-core`. Reconciles device-scoped offline references
//! (`TMP-{OUTLET}-{DEVICE_ID}-{SEQ:06}`) atomically against server UUIDv7 IDs,
//! separate `order_no` (assigned at order) and GST `invoice_no` (assigned once paid),
//! and surfaces `409 Conflict` server records directly into `OfflineSyncQueue`.

use crate::ledger_math::format_temp_offline_id_with_device;
use crate::sync_phase5::{OfflineQueueItem, OfflineSyncQueue, SyncStatus, TraceHeaders};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_SYNC_BATCH_ITEMS: usize = 50;

pub const SYNC_COLLECTIONS: &[&str] = &[
    "outlets",
    "menu",
    "tables",
    "orders",
    "payments",
    "inventory",
    "cash_entries",
    "staff",
    "attendance",
    "settings",
    "audit_log",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncOp {
    Create,
    Update,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncChangeRecord {
    pub seq: i64,
    pub collection: String,
    pub id: String,
    pub outlet_id: String,
    pub version: u64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
    pub data: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncPullResponse {
    pub items: Vec<SyncChangeRecord>,
    pub next_cursor: i64,
    pub has_more: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncMutation {
    pub idempotency_key: String,
    pub collection: String,
    pub op: SyncOp,
    pub record_id: Option<String>,
    pub outlet_id: String,
    pub expected_version: Option<u64>,
    pub temp_offline_id: Option<String>,
    pub data: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncPushRequest {
    pub device_id: String,
    pub mutations: Vec<SyncMutation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncItemOutcome {
    Applied,
    Deduplicated,
    Conflict,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncPushResultItem {
    pub idempotency_key: String,
    pub outcome: SyncItemOutcome,
    pub record_id: Option<String>,
    pub order_no: Option<String>,
    pub invoice_no: Option<String>,
    pub version: Option<u64>,
    /// Populated on `409` / `Conflict` so the device can inspect/merge latest server state.
    pub current: Option<Value>,
    pub error_code: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncPushResponse {
    pub results: Vec<SyncPushResultItem>,
    pub next_cursor: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WsTicketResponse {
    pub ticket: String,
    pub expires_in_secs: u64,
    pub ws_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncClientError {
    /// Server returned `401` (`TOKEN_STALE_CLAIMS_REFRESH_REQUIRED`, revoked, or expired).
    /// Caller should refresh Firebase ID token (`getIdToken(true)`) or force sign-out.
    AuthRefreshRequired(String),
    Forbidden(String),
    RateLimited { retry_after_secs: Option<u64> },
    InvalidConfig(&'static str),
    Transport(String),
    Protocol(String),
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

/// Host-supplied HTTPS transport (implemented natively in macOS, Windows, and Android hosts).
pub trait SyncTransport {
    fn request(
        &mut self,
        method: &str,
        url: &str,
        bearer_token: &str,
        extra_headers: &[(&str, &str)],
        json_body: Option<&str>,
    ) -> Result<HttpResponse, String>;
}

#[derive(Debug, Clone, Default)]
pub struct SyncBatchSummary {
    pub applied: usize,
    pub deduplicated: usize,
    pub conflicts: usize,
    pub rejected: usize,
    pub next_cursor: i64,
}

pub struct CloudSyncClient<T: SyncTransport> {
    base_url: String,
    device_id: String,
    cursor: i64,
    transport: T,
}

impl<T: SyncTransport> CloudSyncClient<T> {
    pub fn new(base_url: &str, device_id: &str, initial_cursor: i64, transport: T) -> Result<Self, SyncClientError> {
        let trimmed = base_url.trim().trim_end_matches('/');
        if !trimmed.starts_with("https://")
            && !trimmed.starts_with("http://127.0.0.1:")
            && !trimmed.starts_with("http://localhost:")
        {
            return Err(SyncClientError::InvalidConfig("HTTPS_REQUIRED_FOR_CLOUD_SYNC"));
        }
        let dev = crate::ledger_math::normalize_device_id(device_id)
            .map_err(SyncClientError::InvalidConfig)?;
        Ok(Self {
            base_url: trimmed.to_owned(),
            device_id: dev,
            cursor: initial_cursor.max(0),
            transport,
        })
    }

    pub fn cursor(&self) -> i64 {
        self.cursor
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn next_temp_offline_id(&self, outlet_code: &str, device_seq: u64) -> Result<String, SyncClientError> {
        format_temp_offline_id_with_device(outlet_code, &self.device_id, device_seq)
            .map_err(SyncClientError::InvalidConfig)
    }

    pub fn pull_changes(
        &mut self,
        firebase_id_token: &str,
        outlet_id: Option<&str>,
        limit: u16,
    ) -> Result<SyncPullResponse, SyncClientError> {
        let clamped_limit = limit.clamp(1, 500);
        let url = match outlet_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(oid) => format!(
                "{}/v1/sync?cursor={}&outlet_id={}&limit={clamped_limit}",
                self.base_url,
                self.cursor,
                url_encode_component(oid)
            ),
            None => format!(
                "{}/v1/sync?cursor={}&limit={clamped_limit}",
                self.base_url, self.cursor
            ),
        };
        let resp = self
            .transport
            .request("GET", &url, firebase_id_token, &[("X-Device-Id", &self.device_id)], None)
            .map_err(SyncClientError::Transport)?;
        check_status(&resp)?;
        let parsed: SyncPullResponse = serde_json::from_str(&resp.body)
            .map_err(|e| SyncClientError::Protocol(format!("Invalid pull response: {e}")))?;
        if parsed.next_cursor > self.cursor {
            self.cursor = parsed.next_cursor;
        }
        Ok(parsed)
    }

    /// Pushes up to `MAX_SYNC_BATCH_ITEMS` pending items from `OfflineSyncQueue`,
    /// reconciling successes, duplicates, and `409 Conflict` server records atomically.
    pub fn push_offline_queue(
        &mut self,
        firebase_id_token: &str,
        collection: &str,
        queue: &mut OfflineSyncQueue,
    ) -> Result<SyncBatchSummary, SyncClientError> {
        if !SYNC_COLLECTIONS.contains(&collection) {
            return Err(SyncClientError::InvalidConfig("UNKNOWN_SYNC_COLLECTION"));
        }
        let pending: Vec<OfflineQueueItem> = queue
            .pending_items()
            .into_iter()
            .take(MAX_SYNC_BATCH_ITEMS)
            .cloned()
            .collect();
        if pending.is_empty() {
            return Ok(SyncBatchSummary {
                next_cursor: self.cursor,
                ..Default::default()
            });
        }

        let mutations: Vec<SyncMutation> = pending
            .iter()
            .map(|item| {
                let data: Value = serde_json::from_str(&item.payload_json).unwrap_or(Value::Null);
                let op = if item.local_version <= 1 {
                    SyncOp::Create
                } else {
                    SyncOp::Update
                };
                SyncMutation {
                    idempotency_key: item.trace.idempotency_key.clone(),
                    collection: collection.to_owned(),
                    op,
                    record_id: item.server_order_id.clone(),
                    outlet_id: item.outlet_id.clone(),
                    expected_version: (item.local_version > 1).then_some(item.local_version),
                    temp_offline_id: Some(item.temp_offline_id.clone()),
                    data,
                }
            })
            .collect();

        let body = serde_json::to_string(&SyncPushRequest {
            device_id: self.device_id.clone(),
            mutations,
        })
        .map_err(|e| SyncClientError::Protocol(e.to_string()))?;

        let url = format!("{}/v1/sync", self.base_url);
        let resp = self
            .transport
            .request("POST", &url, firebase_id_token, &[("X-Device-Id", &self.device_id)], Some(&body))
            .map_err(SyncClientError::Transport)?;
        check_status(&resp)?;

        let parsed: SyncPushResponse = serde_json::from_str(&resp.body)
            .map_err(|e| SyncClientError::Protocol(format!("Invalid push response: {e}")))?;

        let mut summary = SyncBatchSummary {
            next_cursor: parsed.next_cursor.max(self.cursor),
            ..Default::default()
        };
        if parsed.next_cursor > self.cursor {
            self.cursor = parsed.next_cursor;
        }

        for res in &parsed.results {
            let Some(temp_id) = pending
                .iter()
                .find(|p| p.trace.idempotency_key == res.idempotency_key)
                .map(|p| p.temp_offline_id.as_str())
            else {
                continue;
            };
            match res.outcome {
                SyncItemOutcome::Applied | SyncItemOutcome::Deduplicated => {
                    if res.outcome == SyncItemOutcome::Applied {
                        summary.applied += 1;
                    } else {
                        summary.deduplicated += 1;
                    }
                    let srv_id = res.record_id.as_deref().unwrap_or("");
                    let _ = queue.reconcile_ack(temp_id, srv_id, res.invoice_no.as_deref());
                }
                SyncItemOutcome::Conflict => {
                    summary.conflicts += 1;
                    let reason = match (&res.error_code, &res.current) {
                        (Some(code), Some(cur)) => format!("{code}: {cur}"),
                        (Some(code), None) => code.clone(),
                        _ => "VERSION_CONFLICT".to_owned(),
                    };
                    let _ = queue.mark_conflict(temp_id, &reason);
                }
                SyncItemOutcome::Rejected => {
                    summary.rejected += 1;
                    if let Some(entry) = queue.items.iter_mut().find(|i| i.temp_offline_id == temp_id) {
                        entry.status = SyncStatus::Failed;
                        entry.attempts += 1;
                        entry.conflict_reason = res.error_code.clone().or_else(|| res.message.clone());
                    }
                }
            }
        }
        Ok(summary)
    }

    pub fn request_ws_ticket(
        &mut self,
        firebase_id_token: &str,
        outlet_id: &str,
    ) -> Result<WsTicketResponse, SyncClientError> {
        let url = format!("{}/v1/ws-ticket", self.base_url);
        let body = serde_json::json!({ "outlet_id": outlet_id }).to_string();
        let resp = self
            .transport
            .request("POST", &url, firebase_id_token, &[("X-Device-Id", &self.device_id)], Some(&body))
            .map_err(SyncClientError::Transport)?;
        check_status(&resp)?;
        serde_json::from_str(&resp.body)
            .map_err(|e| SyncClientError::Protocol(format!("Invalid ws-ticket response: {e}")))
    }

    /// Helper to build a validated offline order queue item scoped by this device ID.
    pub fn build_offline_order_item(
        &self,
        outlet_code: &str,
        outlet_id: &str,
        device_seq: u64,
        idempotency_key: &str,
        correlation_id: &str,
        payload_json: String,
        created_unix: u64,
    ) -> Result<OfflineQueueItem, SyncClientError> {
        let temp_id = self.next_temp_offline_id(outlet_code, device_seq)?;
        let trace = TraceHeaders {
            idempotency_key: idempotency_key.to_owned(),
            correlation_id: correlation_id.to_owned(),
            station_id: self.device_id.clone(),
        };
        trace.validate().map_err(SyncClientError::InvalidConfig)?;
        Ok(OfflineQueueItem {
            temp_offline_id: temp_id,
            trace,
            outlet_id: outlet_id.to_owned(),
            payload_json,
            local_version: 1,
            status: SyncStatus::Pending,
            server_order_id: None,
            server_invoice_no: None,
            conflict_reason: None,
            attempts: 0,
            created_unix,
        })
    }
}

fn check_status(resp: &HttpResponse) -> Result<(), SyncClientError> {
    match resp.status {
        200..=299 => Ok(()),
        401 => Err(SyncClientError::AuthRefreshRequired(resp.body.clone())),
        403 => Err(SyncClientError::Forbidden(resp.body.clone())),
        429 => Err(SyncClientError::RateLimited { retry_after_secs: None }),
        code => Err(SyncClientError::Protocol(format!("HTTP {code}: {}", resp.body))),
    }
}

fn url_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct MockTransport {
        replies: VecDeque<HttpResponse>,
        seen_urls: Vec<String>,
        seen_bodies: Vec<Option<String>>,
    }

    impl MockTransport {
        fn with_replies(replies: Vec<HttpResponse>) -> Self {
            Self {
                replies: replies.into(),
                seen_urls: Vec::new(),
                seen_bodies: Vec::new(),
            }
        }
    }

    impl SyncTransport for MockTransport {
        fn request(
            &mut self,
            _method: &str,
            url: &str,
            _bearer_token: &str,
            _extra_headers: &[(&str, &str)],
            json_body: Option<&str>,
        ) -> Result<HttpResponse, String> {
            self.seen_urls.push(url.to_owned());
            self.seen_bodies.push(json_body.map(str::to_owned));
            self.replies
                .pop_front()
                .ok_or_else(|| "no mock reply".to_owned())
        }
    }

    #[test]
    fn enforces_https_except_loopback_and_validates_device_id() {
        let mk = || MockTransport::with_replies(vec![]);
        assert!(CloudSyncClient::new("http://api.example.com", "POS01", 0, mk()).is_err());
        assert!(CloudSyncClient::new("https://api.example.com", "x", 0, mk()).is_err());
        assert!(CloudSyncClient::new("https://api.example.com", "pos-01", 0, mk()).is_ok());
        assert!(CloudSyncClient::new("http://127.0.0.1:8787", "POS01", 0, mk()).is_ok());
    }

    #[test]
    fn pull_advances_cursor_and_push_reconciles_applied_and_conflict() {
        let pull_json = serde_json::json!({
            "items": [{
                "seq": 12,
                "collection": "menu",
                "id": "01950000-0000-7000-8000-000000000010",
                "outlet_id": "out-1",
                "version": 2,
                "updated_at": 1767330000000i64,
                "deleted_at": null,
                "data": { "name": "Cold Coffee", "price_paise": 8000 }
            }],
            "next_cursor": 12,
            "has_more": false
        })
        .to_string();
        let push_json = serde_json::json!({
            "results": [
                {
                    "idempotency_key": "idem-a",
                    "outcome": "applied",
                    "record_id": "01950000-0000-7000-8000-0000000000a1",
                    "order_no": "BJ01-2627-ORD-000001",
                    "invoice_no": null,
                    "version": 1,
                    "current": null,
                    "error_code": null,
                    "message": null
                },
                {
                    "idempotency_key": "idem-b",
                    "outcome": "conflict",
                    "record_id": "01950000-0000-7000-8000-0000000000b2",
                    "order_no": null,
                    "invoice_no": null,
                    "version": null,
                    "current": { "version": 4, "total_paise": 12000 },
                    "error_code": "VERSION_CONFLICT",
                    "message": "stale version"
                }
            ],
            "next_cursor": 15
        })
        .to_string();

        let mock = MockTransport::with_replies(vec![
            HttpResponse { status: 200, body: pull_json },
            HttpResponse { status: 200, body: push_json },
        ]);
        let mut client = CloudSyncClient::new("https://sync.example.com", "pos02", 0, mock).unwrap();
        let pulled = client.pull_changes("fb-jwt", Some("out-1"), 100).unwrap();
        assert_eq!(pulled.items.len(), 1);
        assert_eq!(client.cursor(), 12);

        let mut q = OfflineSyncQueue::default();
        let a = client
            .build_offline_order_item("BJ-01", "out-1", 1, "idem-a", "corr-1", "{}".into(), 100)
            .unwrap();
        assert_eq!(a.temp_offline_id, "TMP-BJ01-POS02-000001");
        let mut b = client
            .build_offline_order_item("BJ-01", "out-1", 2, "idem-b", "corr-2", "{}".into(), 101)
            .unwrap();
        b.local_version = 2;
        q.enqueue(a).unwrap();
        q.enqueue(b).unwrap();

        let summary = client.push_offline_queue("fb-jwt", "orders", &mut q).unwrap();
        assert_eq!(summary.applied, 1);
        assert_eq!(summary.conflicts, 1);
        assert_eq!(client.cursor(), 15);
        assert_eq!(q.items[0].status, SyncStatus::Synced);
        assert_eq!(q.items[0].server_invoice_no, None); // invoice_no stays NULL until paid
        assert_eq!(q.items[1].status, SyncStatus::Conflict);
        assert!(q.items[1].conflict_reason.as_deref().unwrap().contains("VERSION_CONFLICT"));
    }

    #[test]
    fn maps_401_to_token_refresh_required() {
        let mock = MockTransport::with_replies(vec![HttpResponse {
            status: 401,
            body: r#"{"code":"TOKEN_STALE_CLAIMS_REFRESH_REQUIRED"}"#.into(),
        }]);
        let mut client = CloudSyncClient::new("https://sync.example.com", "POS01", 5, mock).unwrap();
        assert!(matches!(
            client.pull_changes("old-jwt", None, 50),
            Err(SyncClientError::AuthRefreshRequired(_))
        ));
    }
}
