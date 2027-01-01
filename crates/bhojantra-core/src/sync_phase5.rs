//! Phase 5 Offline Sync Queue, `TMP-{CODE}-*` Reconciliation, Trace Headers,
//! LAN/WAN Connectivity Probe & Aggregator HMAC -> Raw-Persist -> Dedupe -> DLQ -> Retry.
//!
//! Uses an atomic JSON-journal persistence layer (write `.tmp` + rename) that compiles
//! identically on Android, Windows, and macOS with zero C/SQLite build dependencies.
//! Swap in a `rusqlite` adapter behind the same queue methods when native SQLite caching
//! is attached in packaged production builds.

use crate::ledger_math::TEMP_OFFLINE_PREFIX;
use crate::security::{ct_eq, hex_encode, hmac_sha256};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

pub const HEADER_IDEMPOTENCY_KEY: &str = "X-Idempotency-Key";
pub const HEADER_CORRELATION_ID: &str = "X-Correlation-Id";
pub const HEADER_STATION_ID: &str = "X-Station-Id";

// ── 1. Standard Trace & Idempotency Headers ──────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceHeaders {
    pub idempotency_key: String,
    pub correlation_id: String,
    pub station_id: String,
}

fn is_safe_header_token(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 64
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

impl TraceHeaders {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !is_safe_header_token(&self.idempotency_key) {
            return Err("INVALID_IDEMPOTENCY_KEY");
        }
        if !is_safe_header_token(&self.correlation_id) {
            return Err("INVALID_CORRELATION_ID");
        }
        if !is_safe_header_token(&self.station_id) {
            return Err("INVALID_STATION_ID");
        }
        Ok(())
    }
}

// ── 2. Persistent Offline Order Queue & `TMP-{CODE}-*` Reconciliation ────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncStatus {
    Pending,
    Synced,
    Conflict,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictResolution {
    UseServer,
    RetryLocal,
    VoidLocal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineQueueItem {
    pub temp_offline_id: String,
    pub trace: TraceHeaders,
    pub outlet_id: String,
    pub payload_json: String,
    pub local_version: u64,
    pub status: SyncStatus,
    pub server_order_id: Option<String>,
    pub server_invoice_no: Option<String>,
    pub conflict_reason: Option<String>,
    pub attempts: u32,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OfflineSyncQueue {
    pub items: Vec<OfflineQueueItem>,
    seen_idem_keys: HashSet<String>,
}

impl OfflineSyncQueue {
    pub fn enqueue(&mut self, item: OfflineQueueItem) -> Result<(), &'static str> {
        if !item.temp_offline_id.starts_with(TEMP_OFFLINE_PREFIX) {
            return Err("TEMP_OFFLINE_ID_MUST_START_WITH_TMP");
        }
        item.trace.validate()?;
        if self.seen_idem_keys.contains(&item.trace.idempotency_key) {
            return Err("DUPLICATE_IDEMPOTENCY_KEY");
        }
        self.seen_idem_keys.insert(item.trace.idempotency_key.clone());
        self.items.push(item);
        Ok(())
    }

    pub fn pending_items(&self) -> Vec<&OfflineQueueItem> {
        self.items
            .iter()
            .filter(|i| matches!(i.status, SyncStatus::Pending | SyncStatus::Failed))
            .collect()
    }

    pub fn conflict_items(&self) -> Vec<&OfflineQueueItem> {
        self.items
            .iter()
            .filter(|i| i.status == SyncStatus::Conflict)
            .collect()
    }

    /// Reconciles `TMP-{CODE}-*` atomically to server UUIDv7 & sequential FY invoice.
    pub fn reconcile_ack(
        &mut self,
        temp_offline_id: &str,
        server_order_id: &str,
        server_invoice_no: Option<&str>,
    ) -> Result<(), &'static str> {
        let entry = self
            .items
            .iter_mut()
            .find(|i| i.temp_offline_id == temp_offline_id)
            .ok_or("OFFLINE_ITEM_NOT_FOUND")?;
        entry.status = SyncStatus::Synced;
        entry.attempts += 1;
        entry.server_order_id = Some(server_order_id.to_owned());
        entry.server_invoice_no = server_invoice_no.map(str::to_owned);
        entry.conflict_reason = None;
        Ok(())
    }

    pub fn mark_conflict(&mut self, temp_offline_id: &str, reason: &str) -> Result<(), &'static str> {
        let entry = self
            .items
            .iter_mut()
            .find(|i| i.temp_offline_id == temp_offline_id)
            .ok_or("OFFLINE_ITEM_NOT_FOUND")?;
        entry.status = SyncStatus::Conflict;
        entry.attempts += 1;
        entry.conflict_reason = Some(reason.to_owned());
        Ok(())
    }

    pub fn resolve_conflict(
        &mut self,
        temp_offline_id: &str,
        resolution: ConflictResolution,
    ) -> Result<SyncStatus, &'static str> {
        let entry = self
            .items
            .iter_mut()
            .find(|i| i.temp_offline_id == temp_offline_id)
            .ok_or("OFFLINE_ITEM_NOT_FOUND")?;
        if entry.status != SyncStatus::Conflict {
            return Err("ITEM_NOT_IN_CONFLICT");
        }
        entry.status = match resolution {
            ConflictResolution::UseServer => SyncStatus::Synced,
            ConflictResolution::RetryLocal => SyncStatus::Pending,
            ConflictResolution::VoidLocal => SyncStatus::Failed,
        };
        entry.conflict_reason = None;
        Ok(entry.status)
    }

    /// Atomic write (`.tmp` + rename) for crash-safe persistence on all 3 OSes.
    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_from_path(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read(path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&raw).map_err(|e| e.to_string())
    }
}

// ── 3. LAN / WAN Connectivity Probe ──────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetworkTier {
    Offline,
    LanOnly,
    WanOnline,
}

pub fn probe_tcp_endpoint(addr: SocketAddr, timeout: Duration) -> bool {
    TcpStream::connect_timeout(&addr, timeout).is_ok()
}

/// Evaluates whether the terminal has WAN, LAN-only, or Offline connectivity.
pub fn classify_network_tier(lan_ok: bool, wan_ok: bool) -> NetworkTier {
    if wan_ok {
        NetworkTier::WanOnline
    } else if lan_ok {
        NetworkTier::LanOnly
    } else {
        NetworkTier::Offline
    }
}

// ── 4. Aggregator HMAC -> Raw-Persist -> Dedupe -> DLQ -> Manual Retry ───────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WebhookStatus {
    Processed,
    Deduplicated,
    DeadLetter,
    SignatureRejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawWebhookEnvelope {
    pub id: u64,
    pub provider: String,
    pub external_event_id: Option<String>,
    pub raw_body: String,
    pub signature_valid: bool,
    pub status: WebhookStatus,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub received_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AggregatorInbox {
    pub envelopes: Vec<RawWebhookEnvelope>,
    pub parsed_orders: BTreeMap<String, Value>, // external_event_id -> parsed order payload
    seen_event_keys: HashSet<String>,
    next_id: u64,
}

impl AggregatorInbox {
    /// Step 1: Verify raw-body HMAC-SHA256 (`ct_eq`)
    /// Step 2: Persist raw envelope FIRST (even on bad sig / malformed JSON!)
    /// Step 3: Dedupe by `provider:event_id`
    /// Step 4: Parse order payload or route to DLQ for manual retry
    pub fn ingest_raw(
        &mut self,
        provider: &str,
        secret: &str,
        raw_body: &[u8],
        signature_hex: &str,
        now_unix: u64,
    ) -> RawWebhookEnvelope {
        self.next_id += 1;
        let id = self.next_id;
        let body_str = String::from_utf8_lossy(raw_body).into_owned();
        let expected = hex_encode(&hmac_sha256(secret.as_bytes(), raw_body));
        let sig_ok = secret.len() >= 16
            && ct_eq(expected.as_bytes(), signature_hex.trim().to_ascii_lowercase().as_bytes());

        let mut env = RawWebhookEnvelope {
            id,
            provider: provider.trim().to_ascii_lowercase(),
            external_event_id: None,
            raw_body: body_str,
            signature_valid: sig_ok,
            status: WebhookStatus::DeadLetter,
            attempts: 1,
            last_error: None,
            received_unix: now_unix,
        };

        if !sig_ok {
            env.status = WebhookStatus::SignatureRejected;
            env.last_error = Some("INVALID_WEBHOOK_HMAC".to_owned());
            self.envelopes.push(env.clone());
            return env;
        }

        // Parse & extract event ID + validate order shape
        let parsed: Result<Value, _> = serde_json::from_slice(raw_body);
        let Ok(val) = parsed else {
            env.status = WebhookStatus::DeadLetter;
            env.last_error = Some("MALFORMED_JSON".to_owned());
            self.envelopes.push(env.clone());
            return env;
        };

        let event_id = val
            .get("event_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        env.external_event_id = event_id.clone();

        let Some(eid) = event_id else {
            env.status = WebhookStatus::DeadLetter;
            env.last_error = Some("MISSING_EVENT_ID".to_owned());
            self.envelopes.push(env.clone());
            return env;
        };

        let dedup_key = format!("{}:{eid}", env.provider);
        if self.seen_event_keys.contains(&dedup_key) {
            env.status = WebhookStatus::Deduplicated;
            self.envelopes.push(env.clone());
            return env;
        }

        let has_items = val
            .get("items")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        if !has_items {
            env.status = WebhookStatus::DeadLetter;
            env.last_error = Some("MISSING_OR_EMPTY_ITEMS".to_owned());
            self.envelopes.push(env.clone());
            return env;
        }

        self.seen_event_keys.insert(dedup_key.clone());
        self.parsed_orders.insert(dedup_key, val);
        env.status = WebhookStatus::Processed;
        self.envelopes.push(env.clone());
        env
    }

    pub fn dlq_items(&self) -> Vec<&RawWebhookEnvelope> {
        self.envelopes
            .iter()
            .filter(|e| e.status == WebhookStatus::DeadLetter)
            .collect()
    }

    /// Manually retries a Dead-Letter envelope with optional payload repair.
    pub fn retry_dlq(
        &mut self,
        envelope_id: u64,
        override_body: Option<&str>,
    ) -> Result<WebhookStatus, &'static str> {
        let idx = self
            .envelopes
            .iter()
            .position(|e| e.id == envelope_id)
            .ok_or("DLQ_ENVELOPE_NOT_FOUND")?;
        if self.envelopes[idx].status != WebhookStatus::DeadLetter {
            return Err("ENVELOPE_NOT_IN_DLQ");
        }
        if let Some(body) = override_body {
            self.envelopes[idx].raw_body = body.to_owned();
        }
        self.envelopes[idx].attempts += 1;

        let raw = self.envelopes[idx].raw_body.clone();
        let val: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(_) => {
                self.envelopes[idx].last_error = Some("MALFORMED_JSON".to_owned());
                return Ok(WebhookStatus::DeadLetter);
            }
        };
        let Some(eid) = val.get("event_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            self.envelopes[idx].last_error = Some("MISSING_EVENT_ID".to_owned());
            return Ok(WebhookStatus::DeadLetter);
        };
        let has_items = val.get("items").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
        if !has_items {
            self.envelopes[idx].last_error = Some("MISSING_OR_EMPTY_ITEMS".to_owned());
            return Ok(WebhookStatus::DeadLetter);
        }
        let dedup_key = format!("{}:{eid}", self.envelopes[idx].provider);
        self.envelopes[idx].external_event_id = Some(eid.to_owned());
        if !self.seen_event_keys.insert(dedup_key.clone()) {
            self.envelopes[idx].status = WebhookStatus::Deduplicated;
            self.envelopes[idx].last_error = None;
            return Ok(WebhookStatus::Deduplicated);
        }
        self.parsed_orders.insert(dedup_key, val);
        self.envelopes[idx].status = WebhookStatus::Processed;
        self.envelopes[idx].last_error = None;
        Ok(WebhookStatus::Processed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_queue_reconcile_conflict_and_atomic_persist() {
        let mut q = OfflineSyncQueue::default();
        let item = OfflineQueueItem {
            temp_offline_id: "TMP-BJ01-000001".into(),
            trace: TraceHeaders {
                idempotency_key: "idem-001".into(),
                correlation_id: "corr-001".into(),
                station_id: "pos-1".into(),
            },
            outlet_id: "out-main".into(),
            payload_json: "{\"total\":100}".into(),
            local_version: 1,
            status: SyncStatus::Pending,
            server_order_id: None,
            server_invoice_no: None,
            conflict_reason: None,
            attempts: 0,
            created_unix: 1_000,
        };
        q.enqueue(item.clone()).unwrap();
        assert_eq!(q.enqueue(item), Err("DUPLICATE_IDEMPOTENCY_KEY"));

        q.mark_conflict("TMP-BJ01-000001", "VERSION_CONFLICT").unwrap();
        assert_eq!(q.conflict_items().len(), 1);
        assert_eq!(q.resolve_conflict("TMP-BJ01-000001", ConflictResolution::RetryLocal).unwrap(), SyncStatus::Pending);

        q.reconcile_ack("TMP-BJ01-000001", "01950000-0000-7000-8000-000000000001", Some("BJ01-2627-000001")).unwrap();
        assert!(q.pending_items().is_empty());

        let path = std::env::temp_dir().join("bhojantra_test_sync_queue.json");
        q.save_to_path(&path).unwrap();
        let loaded = OfflineSyncQueue::load_from_path(&path).unwrap();
        assert_eq!(loaded.items[0].server_invoice_no.as_deref(), Some("BJ01-2627-000001"));
        let _ = std::fs::remove_file(&path);

        assert_eq!(classify_network_tier(false, false), NetworkTier::Offline);
        assert_eq!(classify_network_tier(true, false), NetworkTier::LanOnly);
        assert_eq!(classify_network_tier(false, true), NetworkTier::WanOnline);
    }

    #[test]
    fn aggregator_hmac_raw_persist_dedupe_dlq_and_manual_retry() {
        let secret = "agg-webhook-secret-0123456789";
        let mut inbox = AggregatorInbox::default();

        // Bad signature still raw-persisted and rejected
        let bad = inbox.ingest_raw("swiggy", secret, br#"{"event_id":"E1","items":[1]}"#, "deadbeef", 1_000);
        assert_eq!(bad.status, WebhookStatus::SignatureRejected);
        assert_eq!(inbox.envelopes.len(), 1);

        // Valid signature + valid payload -> Processed, repeat -> Deduplicated
        let body = br#"{"event_id":"E1","items":[{"name":"Chai","qty":1}]}"#;
        let sig = hex_encode(&hmac_sha256(secret.as_bytes(), body));
        assert_eq!(inbox.ingest_raw("swiggy", secret, body, &sig, 1_001).status, WebhookStatus::Processed);
        assert_eq!(inbox.ingest_raw("swiggy", secret, body, &sig, 1_002).status, WebhookStatus::Deduplicated);

        // Valid signature + missing items -> DLQ -> manual retry repairs and processes
        let broken = br#"{"event_id":"E2","items":[]}"#;
        let bsig = hex_encode(&hmac_sha256(secret.as_bytes(), broken));
        let d = inbox.ingest_raw("zomato", secret, broken, &bsig, 1_003);
        assert_eq!(d.status, WebhookStatus::DeadLetter);
        assert_eq!(inbox.dlq_items().len(), 1);

        let fixed = r#"{"event_id":"E2","items":[{"name":"Lassi","qty":2}]}"#;
        assert_eq!(inbox.retry_dlq(d.id, Some(fixed)).unwrap(), WebhookStatus::Processed);
        assert!(inbox.dlq_items().is_empty());
    }
}
