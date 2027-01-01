//! Pure-Rust loopback client and webhook parser matching the OpenWA REST v1 contract
//! (`POST /api/sessions/:sessionId/messages/*`, `X-API-Key`, `Idempotency-Key`, and
//! `X-OpenWA-Signature: sha256=<hex>` raw-body HMAC). Desktop-only (`Windows` / `macOS`).

#![cfg(not(target_os = "android"))]

use crate::{validate_sidecar_url, MessagingProvider};
use bhojantra_core::security::{ct_eq, hex_encode, hmac_sha256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(test)]
use std::time::{SystemTime, UNIX_EPOCH};

pub const OPENWA_SIGNATURE_HEADER: &str = "x-openwa-signature";
pub const OPENWA_EVENT_HEADER: &str = "x-openwa-event";
pub const OPENWA_IDEMPOTENCY_HEADER: &str = "x-openwa-idempotency-key";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenWaConfig {
    pub base_url: String,
    pub session_id: String,
    pub api_key: String,
    pub timeout_ms: u64,
}

/// Runtime config loaded strictly from the app data folder (`secrets.env` + optional `runtime.json`).
/// Never hardcodes ports or API keys.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenWaRuntimeConfig {
    pub data_dir: PathBuf,
    pub port: u16,
    pub base_url: String,
    pub session_id: String,
    pub api_key: String,
    pub api_key_pepper: Option<String>,
    pub webhook_secret: String,
}

impl OpenWaRuntimeConfig {
    pub fn load_from_data_dir(data_dir: &Path) -> Result<Self, String> {
        let secrets_path = data_dir.join("secrets.env");
        let text = std::fs::read_to_string(&secrets_path)
            .map_err(|e| format!("OPENWA_CONFIG_MISSING ({}): {e}", secrets_path.display()))?;
        let mut api_key = String::new();
        let mut api_key_pepper = None;
        let mut webhook_secret = String::new();
        let mut port: u16 = 0;
        let mut session_id = "cwc-main".to_owned();

        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let Some((k, v)) = trimmed.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim_matches('\'');
            match key {
                "API_MASTER_KEY" => api_key = val.to_owned(),
                "API_KEY_PEPPER" if !val.is_empty() => api_key_pepper = Some(val.to_owned()),
                "OPENWA_WEBHOOK_SECRET" => webhook_secret = val.to_owned(),
                "OPENWA_PORT" => {
                    if let Ok(p) = val.parse::<u16>() {
                        port = p;
                    }
                }
                "OPENWA_SESSION_ID" if !val.is_empty() => session_id = val.to_owned(),
                _ => {}
            }
        }

        // runtime.json overrides OPENWA_PORT when supervisor selected a fallback free port.
        let runtime_path = data_dir.join("runtime.json");
        if let Ok(rt_raw) = std::fs::read_to_string(&runtime_path) {
            if let Ok(rt_val) = serde_json::from_str::<Value>(&rt_raw) {
                if let Some(active_port) = rt_val.get("active_port").and_then(Value::as_u64) {
                    if (1..=65_535).contains(&active_port) {
                        port = active_port as u16;
                    }
                }
            }
        }

        if api_key.trim().len() < 16 {
            return Err("OPENWA_API_KEY_MISSING_OR_TOO_SHORT".to_owned());
        }
        if port == 0 {
            return Err("OPENWA_PORT_MISSING_IN_CONFIG".to_owned());
        }
        let base_url = format!("http://127.0.0.1:{port}");
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            port,
            base_url,
            session_id,
            api_key,
            api_key_pepper,
            webhook_secret,
        })
    }
}

/// Bounded retry settings. Mutating calls are retried ONLY when an `Idempotency-Key`
/// is supplied so transient network failures can never send duplicate messages.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_backoff_ms: 250,
            max_backoff_ms: 2_000,
        }
    }
}

/// Client-side outbound sending rate limiter (minimum gap + hourly cap).
#[derive(Debug, Clone)]
pub struct ClientRateLimiter {
    pub min_gap_ms: u64,
    pub max_per_hour: usize,
    inner: Arc<Mutex<RateLimiterState>>,
}

#[derive(Debug, Default)]
struct RateLimiterState {
    last_send: Option<Instant>,
    recent_hour: VecDeque<Instant>,
}

impl ClientRateLimiter {
    pub fn disabled() -> Self {
        Self::new(0, 0)
    }

    pub fn new(min_gap_ms: u64, max_per_hour: usize) -> Self {
        Self {
            min_gap_ms,
            max_per_hour,
            inner: Arc::new(Mutex::new(RateLimiterState::default())),
        }
    }

    pub fn check_and_record(&self) -> Result<(), String> {
        if self.min_gap_ms == 0 && self.max_per_hour == 0 {
            return Ok(());
        }
        let now = Instant::now();
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let one_hour = Duration::from_secs(3_600);
        while let Some(&front) = st.recent_hour.front() {
            if now.saturating_duration_since(front) >= one_hour {
                st.recent_hour.pop_front();
            } else {
                break;
            }
        }
        if self.min_gap_ms > 0 {
            if let Some(last) = st.last_send {
                let elapsed_ms = now.saturating_duration_since(last).as_millis() as u64;
                if elapsed_ms < self.min_gap_ms {
                    let wait_ms = self.min_gap_ms - elapsed_ms;
                    return Err(format!("OPENWA_LOCAL_RATE_LIMIT:wait_ms={wait_ms}"));
                }
            }
        }
        if self.max_per_hour > 0 && st.recent_hour.len() >= self.max_per_hour {
            return Err(format!(
                "OPENWA_LOCAL_RATE_LIMIT:hourly_cap={}",
                self.max_per_hour
            ));
        }
        st.last_send = Some(now);
        st.recent_hour.push_back(now);
        Ok(())
    }
}

/// Media payload matching OpenWA `SendMediaMessageDto` / `SendAudioMessageDto`.
#[derive(Debug, Clone)]
pub enum MediaSource<'a> {
    Url(&'a str),
    Base64 {
        data: &'a str,
        mimetype: &'a str,
        filename: Option<&'a str>,
    },
}

/// Normalizes a phone number or JID into an OpenWA-compatible `chatId` (`@c.us`, `@g.us`, `@lid`).
pub fn format_whatsapp_chat_id(raw: &str) -> Result<String, &'static str> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 80 || t.chars().any(char::is_control) {
        return Err("INVALID_CHAT_ID");
    }
    if t.ends_with("@c.us") || t.ends_with("@g.us") || t.ends_with("@lid") {
        let local = t.split('@').next().unwrap_or("");
        if local.is_empty() {
            return Err("INVALID_CHAT_ID");
        }
        return Ok(t.to_owned());
    }
    let digits: String = t.chars().filter(|c| c.is_ascii_digit()).collect();
    if !(8..=15).contains(&digits.len()) {
        return Err("INVALID_PHONE_NUMBER");
    }
    Ok(format!("{digits}@c.us"))
}

pub fn validate_openwa_session_name(raw: &str) -> Result<String, &'static str> {
    let s = raw.trim();
    if !(3..=50).contains(&s.len())
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("INVALID_OPENWA_SESSION_NAME");
    }
    Ok(s.to_owned())
}

pub fn normalize_pairing_phone(raw: &str) -> Result<String, &'static str> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if !(6..=15).contains(&digits.len()) {
        return Err("INVALID_PHONE_NUMBER");
    }
    Ok(digits)
}

/// Verifies `X-OpenWA-Signature: sha256=<hex>` in constant time over raw request body bytes.
pub fn verify_openwa_signature(secret: &str, raw_body: &[u8], sig_header: &str) -> bool {
    if secret.len() < 16 {
        return false;
    }
    let trimmed = sig_header.trim();
    let Some(hex_part) = trimmed
        .strip_prefix("sha256=")
        .or_else(|| trimmed.strip_prefix("SHA256="))
    else {
        return false;
    };
    let expected = hex_encode(&hmac_sha256(secret.as_bytes(), raw_body));
    ct_eq(
        expected.as_bytes(),
        hex_part.trim().to_ascii_lowercase().as_bytes(),
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenWaWebhookEvent {
    pub event: String,
    pub session_id: String,
    pub idempotency_key: Option<String>,
    pub delivery_id: Option<String>,
    pub timestamp: Option<String>,
    pub sender: Option<String>,
    pub text: Option<String>,
    pub location: Option<(f64, f64)>,
    pub poll_selected_options: Vec<String>,
    pub from_me: bool,
    pub is_group: bool,
    pub raw_data: Value,
}

/// Parses OpenWA's canonical `WebhookPayload` envelope:
/// `{ event, timestamp, sessionId, idempotencyKey, deliveryId, data }`.
pub fn parse_openwa_webhook(raw_body: &[u8]) -> Result<OpenWaWebhookEvent, &'static str> {
    let v: Value = serde_json::from_slice(raw_body).map_err(|_| "INVALID_JSON")?;
    let event = v
        .get("event")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("MISSING_OPENWA_EVENT")?
        .to_owned();
    let session_id = v
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let idempotency_key = v
        .get("idempotencyKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let delivery_id = v
        .get("deliveryId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let timestamp = v
        .get("timestamp")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let data = v.get("data").cloned().unwrap_or(Value::Null);
    let from_me = data.get("fromMe").and_then(Value::as_bool).unwrap_or(false);
    let sender = data
        .get("from")
        .or_else(|| data.get("voterId"))
        .or_else(|| data.get("chatId"))
        .or_else(|| data.get("author"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let is_group = sender.as_deref().is_some_and(|s| s.ends_with("@g.us"));
    let text = data
        .get("body")
        .or_else(|| data.get("text"))
        .or_else(|| data.get("caption"))
        .and_then(Value::as_str)
        .map(str::trim)
        .map(str::to_owned);
    // Extract static/live WhatsApp location pin (`data.location.{latitude,longitude}` per OpenWA mapper).
    let location = data
        .get("location")
        .or_else(|| data.get("locationMessage"))
        .or_else(|| data.get("liveLocationMessage"))
        .and_then(|loc| {
            let lat = loc
                .get("latitude")
                .or_else(|| loc.get("degreesLatitude"))
                .and_then(Value::as_f64)?;
            let lng = loc
                .get("longitude")
                .or_else(|| loc.get("degreesLongitude"))
                .and_then(Value::as_f64)?;
            ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lng)).then_some((lat, lng))
        });
    // Extract tapped options from `poll.vote` webhook events.
    let poll_selected_options: Vec<String> = data
        .get("selectedOptions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(OpenWaWebhookEvent {
        event,
        session_id,
        idempotency_key,
        delivery_id,
        timestamp,
        sender,
        text,
        location,
        poll_selected_options,
        from_me,
        is_group,
        raw_data: data,
    })
}

fn decode_chunked(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some((len_line, after)) = rest.split_once("\r\n") {
        let hex_len = len_line.split(';').next().unwrap_or("").trim();
        let Ok(n) = usize::from_str_radix(hex_len, 16) else {
            break;
        };
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].strip_prefix("\r\n").unwrap_or(&after[n..]);
    }
    out
}

fn pct_encode_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn parse_http_response(raw: &str) -> (u16, String, Vec<(String, String)>, String) {
    let (head, body_raw) = raw.split_once("\r\n\r\n").unwrap_or((raw, ""));
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or("").to_owned();
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let mut headers = Vec::new();
    let mut is_chunked = false;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim().to_owned();
            if kl == "transfer-encoding" && vt.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            }
            headers.push((kl, vt));
        }
    }
    let body = if is_chunked {
        decode_chunked(body_raw)
    } else {
        body_raw.to_owned()
    };
    (status_code, status_line, headers, body)
}

fn find_header<'a>(headers: &'a [(String, String)], name_lower: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name_lower)
        .map(|(_, v)| v.as_str())
}

fn extract_openwa_session_cookie(headers: &[(String, String)]) -> Option<String> {
    for (k, v) in headers {
        if k != "set-cookie" {
            continue;
        }
        for part in v.split(';') {
            let t = part.trim();
            if let Some(val) = t.strip_prefix("openwa_session=") {
                let cleaned = val.trim().trim_matches('"');
                if !cleaned.is_empty() {
                    return Some(cleaned.to_owned());
                }
            }
        }
    }
    None
}

fn is_transient_http_status(code: u16) -> bool {
    matches!(code, 502 | 503 | 504)
}

#[cfg(test)]
fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Bounded in-memory deduplicator for OpenWA webhook `idempotencyKey` values.
#[derive(Debug, Default)]
pub struct WebhookDeduplicator {
    seen: HashSet<String>,
    order: VecDeque<String>,
    max_keys: usize,
}

impl WebhookDeduplicator {
    pub fn new(max_keys: usize) -> Self {
        Self {
            seen: HashSet::new(),
            order: VecDeque::new(),
            max_keys: max_keys.max(16),
        }
    }

    /// Returns `true` if `key` is new (accepted), `false` if duplicate.
    pub fn check_and_insert(&mut self, key: &str) -> bool {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return true;
        }
        if self.seen.contains(trimmed) {
            return false;
        }
        if self.order.len() >= self.max_keys {
            if let Some(old) = self.order.pop_front() {
                self.seen.remove(&old);
            }
        }
        self.seen.insert(trimmed.to_owned());
        self.order.push_back(trimmed.to_owned());
        true
    }
}

#[derive(Debug, Clone)]
pub struct OpenWaClient {
    pub cfg: OpenWaConfig,
    last_idempotency_key: Option<String>,
    retry: RetryPolicy,
    limiter: ClientRateLimiter,
}

impl OpenWaClient {
    pub fn new(base_url: &str, session_id: &str, api_key: &str) -> Result<Self, &'static str> {
        let valid_url = validate_sidecar_url(base_url)?;
        let sid = session_id.trim();
        if sid.is_empty() || sid.len() > 64 || sid.chars().any(|c| c.is_control() || c == '/') {
            return Err("INVALID_OPENWA_SESSION_ID");
        }
        if api_key.trim().is_empty() {
            return Err("OPENWA_API_KEY_REQUIRED");
        }
        Ok(Self {
            cfg: OpenWaConfig {
                base_url: valid_url,
                session_id: sid.to_owned(),
                api_key: api_key.trim().to_owned(),
                timeout_ms: 4_000,
            },
            last_idempotency_key: None,
            retry: RetryPolicy {
                max_attempts: 1,
                base_backoff_ms: 200,
                max_backoff_ms: 1_500,
            },
            limiter: ClientRateLimiter::disabled(),
        })
    }

    /// Builds a production-configured client from `<data_dir>/secrets.env` (+ `runtime.json`)
    /// with safe timeouts, bounded idempotent retries, and outbound sending rate limits.
    pub fn from_data_dir(data_dir: &Path) -> Result<Self, String> {
        let rt = OpenWaRuntimeConfig::load_from_data_dir(data_dir)?;
        Self::from_runtime_config(&rt)
    }

    pub fn from_runtime_config(rt: &OpenWaRuntimeConfig) -> Result<Self, String> {
        let client = Self::new(&rt.base_url, &rt.session_id, &rt.api_key)
            .map_err(str::to_owned)?
            .with_timeout_ms(10_000)
            .with_retry_policy(RetryPolicy::default())
            .with_rate_limit(1_200, 120);
        Ok(client)
    }

    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.cfg.timeout_ms = timeout_ms.clamp(200, 60_000);
        self
    }

    pub fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = RetryPolicy {
            max_attempts: retry.max_attempts.clamp(1, 5),
            base_backoff_ms: retry.base_backoff_ms.max(10),
            max_backoff_ms: retry.max_backoff_ms.max(retry.base_backoff_ms.max(10)),
        };
        self
    }

    pub fn with_rate_limit(mut self, min_gap_ms: u64, max_per_hour: usize) -> Self {
        self.limiter = ClientRateLimiter::new(min_gap_ms, max_per_hour);
        self
    }

    pub fn with_idempotency_key(mut self, key: impl Into<String>) -> Self {
        let k = key.into();
        let trimmed = k.trim();
        if !trimmed.is_empty() {
            self.last_idempotency_key = Some(trimmed.chars().take(128).collect());
        }
        self
    }

    fn request_once(
        &self,
        method: &str,
        path: &str,
        body_val: Option<&Value>,
        idem_key: Option<&str>,
        include_api_key: bool,
    ) -> Result<(u16, String, Vec<(String, String)>, Value, String), (bool, String)> {
        let stripped = self
            .cfg
            .base_url
            .strip_prefix("http://")
            .ok_or_else(|| {
                (
                    false,
                    "Plain loopback HTTP required for local OpenWA sidecar".to_owned(),
                )
            })?;
        let host_port = if let Some(rest) = stripped.strip_prefix("localhost:") {
            format!("127.0.0.1:{rest}")
        } else {
            stripped.to_owned()
        };
        let addr: SocketAddr = host_port
            .parse()
            .map_err(|_| (false, format!("Invalid loopback address: {host_port}")))?;
        let payload = body_val.map(Value::to_string).unwrap_or_default();
        let timeout = Duration::from_millis(self.cfg.timeout_ms.max(200));

        let mut stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| (true, format!("OPENWA_CONNECT_FAILED ({addr}): {e}")))?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host_port}\r\nAccept: application/json\r\nConnection: close\r\n"
        );
        if include_api_key {
            req.push_str(&format!("X-API-Key: {}\r\n", self.cfg.api_key));
        }
        if let Some(k) = idem_key.filter(|s| !s.trim().is_empty()) {
            let safe_k: String = k.chars().filter(|c| !c.is_control()).take(128).collect();
            req.push_str(&format!("Idempotency-Key: {safe_k}\r\n"));
        }
        if !payload.is_empty() {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            ));
        } else {
            req.push_str("\r\n");
        }
        stream
            .write_all(req.as_bytes())
            .map_err(|e| (true, format!("OPENWA_WRITE_FAILED: {e}")))?;
        stream
            .flush()
            .map_err(|e| (true, format!("OPENWA_FLUSH_FAILED: {e}")))?;

        let mut buf = Vec::with_capacity(4096);
        match stream.read_to_end(&mut buf) {
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                return Err((true, format!("OPENWA_TIMEOUT ({}ms): {e}", self.cfg.timeout_ms)));
            }
            Err(e) if buf.is_empty() => {
                return Err((true, format!("OPENWA_READ_FAILED: {e}")));
            }
            Err(_) => {}
        }
        let raw = String::from_utf8_lossy(&buf);
        let (code, status_line, headers, body) = parse_http_response(&raw);
        let parsed: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({ "raw": body }));
        if code == 0 {
            return Err((true, "OPENWA_EMPTY_RESPONSE".to_owned()));
        }
        Ok((code, status_line, headers, parsed, body))
    }

    fn request_with_options(
        &self,
        method: &str,
        path: &str,
        body_val: Option<Value>,
        idem_key: Option<&str>,
        include_api_key: bool,
        is_send: bool,
    ) -> Result<(u16, Vec<(String, String)>, Value), String> {
        if is_send {
            self.limiter.check_and_record()?;
        }
        let clean_idem = idem_key
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let is_safe_method = matches!(method, "GET" | "HEAD" | "DELETE");
        let retry_allowed = is_safe_method || clean_idem.is_some();
        let max_attempts = if retry_allowed {
            self.retry.max_attempts.max(1)
        } else {
            1
        };

        let mut attempt = 0u32;
        loop {
            attempt += 1;
            match self.request_once(method, path, body_val.as_ref(), clean_idem, include_api_key) {
                Ok((code, status_line, headers, parsed, body)) => {
                    if (200..300).contains(&code) {
                        return Ok((code, headers, parsed));
                    }
                    if code == 429 {
                        let retry_after = parsed
                            .get("retryAfterSeconds")
                            .or_else(|| parsed.get("retry_after_seconds"))
                            .and_then(Value::as_u64)
                            .or_else(|| {
                                find_header(&headers, "retry-after")
                                    .and_then(|v| v.parse::<u64>().ok())
                            })
                            .unwrap_or(10);
                        return Err(format!("OPENWA_RATE_LIMITED:retry_after={retry_after}s"));
                    }
                    if code == 401 || code == 403 {
                        return Err(format!("OPENWA_AUTH_ERROR ({code}): {body}"));
                    }
                    let msg = format!("OpenWA HTTP {code} ({status_line}): {body}");
                    if is_transient_http_status(code) && attempt < max_attempts {
                        let delay = (self.retry.base_backoff_ms * (1u64 << (attempt - 1)))
                            .min(self.retry.max_backoff_ms);
                        thread::sleep(Duration::from_millis(delay));
                        continue;
                    }
                    return Err(msg);
                }
                Err((transient, err_msg)) => {
                    if transient && attempt < max_attempts {
                        let delay = (self.retry.base_backoff_ms * (1u64 << (attempt - 1)))
                            .min(self.retry.max_backoff_ms);
                        thread::sleep(Duration::from_millis(delay));
                        continue;
                    }
                    if transient && !retry_allowed && self.retry.max_attempts > 1 {
                        return Err(format!("{err_msg} (OPENWA_DUPLICATE_RETRY_BLOCKED: pass Idempotency-Key to allow safe retry)"));
                    }
                    return Err(err_msg);
                }
            }
        }
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body_val: Option<Value>,
        idem_key: Option<&str>,
    ) -> Result<(u16, Value), String> {
        self.request_with_options(method, path, body_val, idem_key, true, false)
            .map(|(code, _, v)| (code, v))
    }

    fn request_send(
        &self,
        path: &str,
        body_val: Value,
        idem_key: Option<&str>,
    ) -> Result<(u16, Value), String> {
        self.request_with_options(
            "POST",
            path,
            Some(body_val),
            idem_key.or(self.last_idempotency_key.as_deref()),
            true,
            true,
        )
        .map(|(code, _, v)| (code, v))
    }

    fn session_seg(&self) -> String {
        pct_encode_segment(&self.cfg.session_id)
    }

    fn extract_message_id(v: &Value) -> String {
        v.get("id")
            .or_else(|| v.get("messageId"))
            .or_else(|| v.get("message_id"))
            .or_else(|| v.get("data").and_then(|d| d.get("id")))
            .and_then(Value::as_str)
            .unwrap_or("openwa-ok")
            .to_owned()
    }

    pub fn health_ready(&self) -> Result<Value, String> {
        self.request_with_options("GET", "/api/health/ready", None, None, false, false)
            .map(|(_, _, v)| v)
    }

    /// Exchanges `X-API-Key` for OpenWA's `HttpOnly; SameSite=Strict` `openwa_session` cookie
    /// (`POST /api/auth/session`). Enables zero-edit automatic dashboard sign-in.
    pub fn exchange_browser_session(&self) -> Result<String, String> {
        let (_, headers, _) =
            self.request_with_options("POST", "/api/auth/session", Some(json!({})), None, true, false)?;
        extract_openwa_session_cookie(&headers)
            .ok_or_else(|| "OPENWA_SESSION_COOKIE_MISSING".to_owned())
    }

    pub fn list_sessions(&self) -> Result<Value, String> {
        self.request("GET", "/api/sessions", None, None)
            .map(|(_, v)| v)
    }

    pub fn create_session(&self, name: &str) -> Result<Value, String> {
        let valid_name = validate_openwa_session_name(name).map_err(str::to_owned)?;
        self.request(
            "POST",
            "/api/sessions",
            Some(json!({ "name": valid_name })),
            None,
        )
        .map(|(_, v)| v)
    }

    /// Resolves a session UUID by its human name (OpenWA session routes require `id`, not `name`).
    pub fn resolve_session_id_by_name(&self, name: &str) -> Result<Option<String>, String> {
        let target = name.trim();
        let list = self.list_sessions()?;
        let arr = list
            .as_array()
            .or_else(|| list.get("data").and_then(Value::as_array));
        if let Some(items) = arr {
            for it in items {
                if it.get("name").and_then(Value::as_str) == Some(target)
                    || it.get("id").and_then(Value::as_str) == Some(target)
                {
                    if let Some(id) = it.get("id").and_then(Value::as_str) {
                        return Ok(Some(id.to_owned()));
                    }
                }
            }
        }
        Ok(None)
    }

    pub fn get_session_status(&self) -> Result<Value, String> {
        let path = format!("/api/sessions/{}", self.session_seg());
        self.request("GET", &path, None, None).map(|(_, v)| v)
    }

    pub fn start_session(&self) -> Result<Value, String> {
        let path = format!("/api/sessions/{}/start", self.session_seg());
        self.request("POST", &path, Some(json!({})), None)
            .map(|(_, v)| v)
    }

    pub fn stop_session(&self) -> Result<Value, String> {
        let path = format!("/api/sessions/{}/stop", self.session_seg());
        self.request("POST", &path, Some(json!({})), None)
            .map(|(_, v)| v)
    }

    pub fn logout_session(&self) -> Result<Value, String> {
        let path = format!("/api/sessions/{}/logout", self.session_seg());
        self.request("POST", &path, Some(json!({})), None)
            .map(|(_, v)| v)
    }

    pub fn delete_session(&self) -> Result<(), String> {
        let path = format!("/api/sessions/{}", self.session_seg());
        self.request("DELETE", &path, None, None).map(|_| ())
    }

    pub fn get_session_qr(&self) -> Result<Value, String> {
        let path = format!("/api/sessions/{}/qr", self.session_seg());
        self.request("GET", &path, None, None).map(|(_, v)| v)
    }

    pub fn request_pairing_code(&self, phone_or_digits: &str) -> Result<Value, String> {
        let digits = normalize_pairing_phone(phone_or_digits).map_err(str::to_owned)?;
        let path = format!("/api/sessions/{}/pairing-code", self.session_seg());
        self.request(
            "POST",
            &path,
            Some(json!({ "phoneNumber": digits })),
            None,
        )
        .map(|(_, v)| v)
    }

    pub fn check_contact(&self, phone_or_digits: &str) -> Result<Value, String> {
        let digits: String = phone_or_digits
            .chars()
            .filter(|c| c.is_ascii_digit())
            .collect();
        if !(8..=15).contains(&digits.len()) {
            return Err("INVALID_PHONE_NUMBER".to_owned());
        }
        let path = format!("/api/sessions/{}/contacts/check/{digits}", self.session_seg());
        self.request("GET", &path, None, None).map(|(_, v)| v)
    }

    pub fn send_text_idempotent(
        &self,
        recipient: &str,
        text: &str,
        idem_key: Option<&str>,
    ) -> Result<String, String> {
        let chat_id = format_whatsapp_chat_id(recipient).map_err(str::to_owned)?;
        let path = format!("/api/sessions/{}/messages/send-text", self.session_seg());
        let (_, v) = self.request_send(&path, json!({ "chatId": chat_id, "text": text }), idem_key)?;
        Ok(Self::extract_message_id(&v))
    }

    fn build_media_payload(
        chat_id: &str,
        source: MediaSource<'_>,
        caption: Option<&str>,
    ) -> Result<Value, String> {
        let mut body = json!({ "chatId": chat_id });
        match source {
            MediaSource::Url(u) => {
                let trimmed = u.trim();
                if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
                    return Err("INVALID_MEDIA_URL".to_owned());
                }
                body["url"] = Value::String(trimmed.to_owned());
            }
            MediaSource::Base64 {
                data,
                mimetype,
                filename,
            } => {
                if data.trim().is_empty() || mimetype.trim().is_empty() {
                    return Err("INVALID_MEDIA_BASE64".to_owned());
                }
                body["base64"] = Value::String(data.to_owned());
                body["mimetype"] = Value::String(mimetype.trim().to_owned());
                if let Some(fname) = filename.filter(|s| !s.trim().is_empty()) {
                    body["filename"] = Value::String(fname.chars().take(255).collect());
                }
            }
        }
        if let Some(cap) = caption.filter(|s| !s.trim().is_empty()) {
            body["caption"] = Value::String(cap.chars().take(1_024).collect());
        }
        Ok(body)
    }

    pub fn send_image_idempotent(
        &self,
        recipient: &str,
        source: MediaSource<'_>,
        caption: Option<&str>,
        idem_key: Option<&str>,
    ) -> Result<String, String> {
        let chat_id = format_whatsapp_chat_id(recipient).map_err(str::to_owned)?;
        let body = Self::build_media_payload(&chat_id, source, caption)?;
        let path = format!("/api/sessions/{}/messages/send-image", self.session_seg());
        let (_, v) = self.request_send(&path, body, idem_key)?;
        Ok(Self::extract_message_id(&v))
    }

    pub fn send_video_idempotent(
        &self,
        recipient: &str,
        source: MediaSource<'_>,
        caption: Option<&str>,
        idem_key: Option<&str>,
    ) -> Result<String, String> {
        let chat_id = format_whatsapp_chat_id(recipient).map_err(str::to_owned)?;
        let body = Self::build_media_payload(&chat_id, source, caption)?;
        let path = format!("/api/sessions/{}/messages/send-video", self.session_seg());
        let (_, v) = self.request_send(&path, body, idem_key)?;
        Ok(Self::extract_message_id(&v))
    }

    pub fn send_audio_idempotent(
        &self,
        recipient: &str,
        source: MediaSource<'_>,
        ptt: bool,
        idem_key: Option<&str>,
    ) -> Result<String, String> {
        let chat_id = format_whatsapp_chat_id(recipient).map_err(str::to_owned)?;
        let mut body = Self::build_media_payload(&chat_id, source, None)?;
        body["ptt"] = Value::Bool(ptt);
        let path = format!("/api/sessions/{}/messages/send-audio", self.session_seg());
        let (_, v) = self.request_send(&path, body, idem_key)?;
        Ok(Self::extract_message_id(&v))
    }

    pub fn send_document_idempotent(
        &self,
        recipient: &str,
        filename: &str,
        mimetype: &str,
        base64_data: &str,
        caption: &str,
        idem_key: Option<&str>,
    ) -> Result<String, String> {
        let chat_id = format_whatsapp_chat_id(recipient).map_err(str::to_owned)?;
        let safe_filename: String = filename.chars().take(255).collect();
        let safe_caption: String = caption.chars().take(1_024).collect();
        let path = format!("/api/sessions/{}/messages/send-document", self.session_seg());
        let (_, v) = self.request_send(
            &path,
            json!({
                "chatId": chat_id,
                "base64": base64_data,
                "mimetype": mimetype,
                "filename": safe_filename,
                "caption": safe_caption,
            }),
            idem_key,
        )?;
        Ok(Self::extract_message_id(&v))
    }

    /// Registers a webhook on OpenWA (`CreateWebhookDto`: required `url`; optional `events`,
    /// `secret`, `retryCount`).
    pub fn register_webhook(
        &self,
        webhook_url: &str,
        events: &[&str],
        secret: &str,
        retry_count: Option<u32>,
    ) -> Result<Value, String> {
        let u = webhook_url.trim();
        if !(u.starts_with("http://127.0.0.1:") || u.starts_with("http://localhost:")) {
            return Err("WEBHOOK_URL_MUST_BE_LOOPBACK".to_owned());
        }
        if secret.trim().len() < 16 {
            return Err("OPENWA_WEBHOOK_SECRET_TOO_SHORT".to_owned());
        }
        let mut body = json!({
            "url": u,
            "secret": secret.trim(),
        });
        if !events.is_empty() {
            body["events"] = json!(events);
        }
        if let Some(rc) = retry_count {
            body["retryCount"] = Value::from(rc.min(10));
        }
        let path = format!("/api/sessions/{}/webhooks", self.session_seg());
        self.request("POST", &path, Some(body), None).map(|(_, v)| v)
    }

    pub fn list_webhooks(&self) -> Result<Value, String> {
        let path = format!("/api/sessions/{}/webhooks", self.session_seg());
        self.request("GET", &path, None, None).map(|(_, v)| v)
    }

    pub fn delete_webhook(&self, webhook_id: &str) -> Result<(), String> {
        let wid = pct_encode_segment(webhook_id.trim());
        if wid.is_empty() {
            return Err("INVALID_WEBHOOK_ID".to_owned());
        }
        let path = format!("/api/sessions/{}/webhooks/{wid}", self.session_seg());
        self.request("DELETE", &path, None, None).map(|_| ())
    }

    pub fn send_location(
        &self,
        recipient: &str,
        latitude: f64,
        longitude: f64,
        description: Option<&str>,
        address: Option<&str>,
        idem_key: Option<&str>,
    ) -> Result<String, String> {
        if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
            return Err("INVALID_COORDINATES".to_owned());
        }
        let chat_id = format_whatsapp_chat_id(recipient).map_err(str::to_owned)?;
        let mut body = json!({
            "chatId": chat_id,
            "latitude": latitude,
            "longitude": longitude,
        });
        if let Some(d) = description.map(str::trim).filter(|s| !s.is_empty()) {
            body["description"] = Value::String(d.chars().take(255).collect());
        }
        if let Some(a) = address.map(str::trim).filter(|s| !s.is_empty()) {
            body["address"] = Value::String(a.chars().take(255).collect());
        }
        let path = format!("/api/sessions/{}/messages/send-location", self.session_seg());
        let (_, v) = self.request_send(&path, body, idem_key)?;
        Ok(Self::extract_message_id(&v))
    }

    pub fn send_poll(
        &self,
        recipient: &str,
        name: &str,
        options: &[String],
        allow_multiple: bool,
        idem_key: Option<&str>,
    ) -> Result<String, String> {
        let q = name.trim();
        if q.is_empty() || q.chars().count() > 255 {
            return Err("INVALID_POLL_TITLE".to_owned());
        }
        if !(2..=12).contains(&options.len())
            || options.iter().any(|o| o.trim().is_empty() || o.chars().count() > 100)
        {
            return Err("INVALID_POLL_OPTIONS".to_owned());
        }
        let chat_id = format_whatsapp_chat_id(recipient).map_err(str::to_owned)?;
        let opts: Vec<String> = options.iter().map(|s| s.trim().to_owned()).collect();
        let path = format!("/api/sessions/{}/messages/send-poll", self.session_seg());
        let (_, v) = self.request_send(
            &path,
            json!({
                "chatId": chat_id,
                "name": q,
                "options": opts,
                "allowMultipleAnswers": allow_multiple,
            }),
            idem_key,
        )?;
        Ok(Self::extract_message_id(&v))
    }
}

impl MessagingProvider for OpenWaClient {
    fn send_text(&mut self, recipient: &str, text: &str) -> Result<String, String> {
        self.send_text_idempotent(recipient, text, None)
    }

    fn send_document_base64(
        &mut self,
        recipient: &str,
        filename: &str,
        mime: &str,
        base64_data: &str,
        caption: &str,
    ) -> Result<String, String> {
        self.send_document_idempotent(recipient, filename, mime, base64_data, caption, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn openwa_chat_id_signature_and_webhook_envelope() {
        assert_eq!(format_whatsapp_chat_id("+91 98765-43210").unwrap(), "919876543210@c.us");
        assert_eq!(format_whatsapp_chat_id("120363000000@g.us").unwrap(), "120363000000@g.us");
        assert!(format_whatsapp_chat_id("123").is_err());

        let secret = "openwa-hmac-secret-0123456789abcdef";
        let raw = br#"{"event":"message.received","timestamp":"2026-12-31T06:00:00Z","sessionId":"pos-whatsapp","idempotencyKey":"evt-42","deliveryId":"del-1","data":{"from":"919876543210@c.us","body":"MENU","fromMe":false}}"#;
        let sig = format!("sha256={}", hex_encode(&hmac_sha256(secret.as_bytes(), raw)));
        assert!(verify_openwa_signature(secret, raw, &sig));
        assert!(!verify_openwa_signature(secret, raw, &sig[7..])); // missing sha256= prefix rejected
        assert!(!verify_openwa_signature(secret, br#"{}"#, &sig));

        let ev = parse_openwa_webhook(raw).unwrap();
        assert_eq!(ev.event, "message.received");
        assert_eq!(ev.session_id, "pos-whatsapp");
        assert_eq!(ev.idempotency_key.as_deref(), Some("evt-42"));
        assert_eq!(ev.sender.as_deref(), Some("919876543210@c.us"));
        assert_eq!(ev.text.as_deref(), Some("MENU"));
        assert!(!ev.from_me);
    }

    #[test]
    fn openwa_client_matches_rest_paths_headers_and_429() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = thread::spawn(move || {
            for i in 0..4 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let lower = req.to_ascii_lowercase();
                assert!(lower.contains("x-api-key: op-secret-key"));
                let resp = match i {
                    0 => {
                        assert!(req.starts_with("POST /api/sessions/pos-whatsapp/messages/send-text HTTP/1.1"));
                        assert!(lower.contains("idempotency-key: txt-1"));
                        assert!(req.contains("\"chatId\":\"919876543210@c.us\""));
                        "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: 18\r\nConnection: close\r\n\r\n{\"id\":\"owa-msg-1\"}"
                    }
                    1 => {
                        assert!(req.starts_with("POST /api/sessions/pos-whatsapp/messages/send-document HTTP/1.1"));
                        assert!(req.contains("\"base64\":\"JVBERi0xLjQ=\"") && req.contains("\"mimetype\":\"application/pdf\""));
                        "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: 18\r\nConnection: close\r\n\r\n{\"id\":\"owa-doc-1\"}"
                    }
                    2 => {
                        assert!(req.starts_with("POST /api/sessions/pos-whatsapp/messages/send-poll HTTP/1.1"));
                        assert!(req.contains("\"name\":\"Rate us?\"") && req.contains("\"options\":[\"5*\",\"4*\"]"));
                        "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{\"id\":\"owa-poll-1\"}"
                    }
                    _ => {
                        "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: 24\r\nConnection: close\r\n\r\n{\"retryAfterSeconds\":17}"
                    }
                };
                let _ = sock.write_all(resp.as_bytes());
            }
        });

        let client = OpenWaClient::new(&format!("http://{addr}"), "pos-whatsapp", "op-secret-key").unwrap();
        assert_eq!(client.send_text_idempotent("+919876543210", "Hi", Some("txt-1")).unwrap(), "owa-msg-1");
        assert_eq!(
            client
                .send_document_idempotent("+919876543210", "INV.pdf", "application/pdf", "JVBERi0xLjQ=", "Bill", Some("doc-1"))
                .unwrap(),
            "owa-doc-1"
        );
        assert_eq!(
            client
                .send_poll("+919876543210", "Rate us?", &["5*".into(), "4*".into()], false, Some("poll-1"))
                .unwrap(),
            "owa-poll-1"
        );
        let err = client.send_text_idempotent("+919876543210", "Too fast", None).unwrap_err();
        assert!(err.contains("OPENWA_RATE_LIMITED") && err.contains("17s"));
        srv.join().unwrap();
    }

    #[test]
    fn openwa_client_session_lifecycle_matches_contract() {
        assert_eq!(validate_openwa_session_name("cwc-main-1").unwrap(), "cwc-main-1");
        assert!(validate_openwa_session_name("ab").is_err());
        assert!(validate_openwa_session_name("bad name!").is_err());
        assert_eq!(normalize_pairing_phone("+91 98765-43210").unwrap(), "919876543210");
        assert!(normalize_pairing_phone("123").is_err());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = thread::spawn(move || {
            for i in 0..6 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let (status, body) = match i {
                    0 => {
                        assert!(req.starts_with("POST /api/sessions HTTP/1.1"));
                        assert!(req.contains("\"name\":\"cwc-main\""));
                        ("201 Created", r#"{"id":"cwc-main","name":"cwc-main","status":"new"}"#)
                    }
                    1 => {
                        assert!(req.starts_with("GET /api/sessions HTTP/1.1"));
                        ("200 OK", r#"[{"id":"cwc-main","name":"cwc-main"}]"#)
                    }
                    2 => {
                        assert!(req.starts_with("POST /api/sessions/cwc-main/pairing-code HTTP/1.1"));
                        assert!(req.contains("\"phoneNumber\":\"919876543210\""));
                        ("201 Created", r#"{"pairingCode":"ABCD1234","status":"qr_ready"}"#)
                    }
                    3 => {
                        assert!(req.starts_with("POST /api/sessions/cwc-main/stop HTTP/1.1"));
                        ("200 OK", r#"{"status":"disconnected"}"#)
                    }
                    4 => {
                        assert!(req.starts_with("POST /api/sessions/cwc-main/logout HTTP/1.1"));
                        ("200 OK", r#"{"status":"disconnected"}"#)
                    }
                    _ => {
                        assert!(req.starts_with("DELETE /api/sessions/cwc-main HTTP/1.1"));
                        ("204 No Content", "")
                    }
                };
                let resp = if body.is_empty() {
                    format!("HTTP/1.1 {status}\r\nConnection: close\r\n\r\n")
                } else {
                    format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                };
                let _ = sock.write_all(resp.as_bytes());
            }
        });

        let client = OpenWaClient::new(&format!("http://{addr}"), "cwc-main", "op-secret-key").unwrap();
        assert_eq!(client.create_session("cwc-main").unwrap()["id"], "cwc-main");
        assert!(client.list_sessions().unwrap().is_array());
        assert_eq!(client.request_pairing_code("+91 98765 43210").unwrap()["pairingCode"], "ABCD1234");
        assert_eq!(client.stop_session().unwrap()["status"], "disconnected");
        assert_eq!(client.logout_session().unwrap()["status"], "disconnected");
        client.delete_session().unwrap();
        srv.join().unwrap();
    }

    #[test]
    fn openwa_media_webhooks_cookie_retry_rate_limit_and_config_loader() {
        let _ = unix_now_secs();
        let tmp = std::env::temp_dir().join(format!("bhojantra-owa-cfg-{}", unix_now_secs()));
        let _ = std::fs::create_dir_all(&tmp);
        std::fs::write(
            tmp.join("secrets.env"),
            "API_MASTER_KEY=secret-master-key-0123456789abcdef\nOPENWA_WEBHOOK_SECRET=wh-secret-0123456789abcdef\nOPENWA_PORT=2785\nOPENWA_SESSION_ID=cwc-test\n",
        )
        .unwrap();
        std::fs::write(tmp.join("runtime.json"), r#"{"active_port":2799}"#).unwrap();
        let rt = OpenWaRuntimeConfig::load_from_data_dir(&tmp).unwrap();
        assert_eq!(rt.port, 2799);
        assert_eq!(rt.session_id, "cwc-test");
        let _ = std::fs::remove_dir_all(&tmp);

        let mut dedup = WebhookDeduplicator::new(16);
        assert!(dedup.check_and_insert("k1"));
        assert!(!dedup.check_and_insert("k1"));
        assert!(dedup.check_and_insert("k2"));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = thread::spawn(move || {
            for i in 0..8 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let resp = match i {
                    0 => {
                        assert!(req.starts_with("GET /api/health/ready HTTP/1.1"));
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"status\":\"ok\"}"
                    }
                    1 => {
                        assert!(req.starts_with("POST /api/auth/session HTTP/1.1"));
                        "HTTP/1.1 200 OK\r\nSet-Cookie: openwa_session=tok-abc-123; HttpOnly; SameSite=Strict; Path=/\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                    }
                    2 => {
                        assert!(req.starts_with("POST /api/sessions/cwc-test/messages/send-image HTTP/1.1"));
                        assert!(req.contains("\"url\":\"https://example.com/a.png\""));
                        "HTTP/1.1 201 Created\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{\"id\":\"img-1\"}"
                    }
                    3 => {
                        assert!(req.starts_with("POST /api/sessions/cwc-test/messages/send-video HTTP/1.1"));
                        "HTTP/1.1 201 Created\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{\"id\":\"vid-1\"}"
                    }
                    4 => {
                        assert!(req.starts_with("POST /api/sessions/cwc-test/messages/send-audio HTTP/1.1"));
                        assert!(req.contains("\"ptt\":true"));
                        "HTTP/1.1 201 Created\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{\"id\":\"aud-1\"}"
                    }
                    5 => {
                        assert!(req.starts_with("POST /api/sessions/cwc-test/webhooks HTTP/1.1"));
                        assert!(req.contains("\"events\":[\"message.received\"]"));
                        "HTTP/1.1 201 Created\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{\"id\":\"wh-99\"}"
                    }
                    6 => {
                        // First attempt fails 503 -> retried because Idempotency-Key is set!
                        assert!(req.to_ascii_lowercase().contains("idempotency-key: safe-retry-1"));
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{\"error\":\"warming\"}"
                    }
                    _ => {
                        assert!(req.to_ascii_lowercase().contains("idempotency-key: safe-retry-1"));
                        "HTTP/1.1 201 Created\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"id\":\"retry-ok\"}"
                    }
                };
                let _ = sock.write_all(resp.as_bytes());
            }
        });

        let client = OpenWaClient::new(&format!("http://{addr}"), "cwc-test", "secret-master-key-0123456789abcdef")
            .unwrap()
            .with_retry_policy(RetryPolicy {
                max_attempts: 2,
                base_backoff_ms: 10,
                max_backoff_ms: 20,
            });
        assert_eq!(client.health_ready().unwrap()["status"], "ok");
        assert_eq!(client.exchange_browser_session().unwrap(), "tok-abc-123");
        assert_eq!(
            client
                .send_image_idempotent("+919876543210", MediaSource::Url("https://example.com/a.png"), Some("Menu"), Some("img-k"))
                .unwrap(),
            "img-1"
        );
        assert_eq!(
            client
                .send_video_idempotent("+919876543210", MediaSource::Base64 { data: "AAAA", mimetype: "video/mp4", filename: Some("clip.mp4") }, None, Some("vid-k"))
                .unwrap(),
            "vid-1"
        );
        assert_eq!(
            client
                .send_audio_idempotent("+919876543210", MediaSource::Base64 { data: "BBBB", mimetype: "audio/ogg", filename: None }, true, Some("aud-k"))
                .unwrap(),
            "aud-1"
        );
        assert_eq!(
            client
                .register_webhook("http://127.0.0.1:49999/webhook", &["message.received"], "wh-secret-0123456789abcdef", Some(3))
                .unwrap()["id"],
            "wh-99"
        );
        assert_eq!(
            client.send_text_idempotent("+919876543210", "Retry test", Some("safe-retry-1")).unwrap(),
            "retry-ok"
        );
        srv.join().unwrap();

        // Client-side rate limiter enforces min gap
        let limited = OpenWaClient::new(&format!("http://{addr}"), "cwc-test", "k").unwrap().with_rate_limit(5_000, 10);
        assert!(limited.limiter.check_and_record().is_ok());
        assert!(limited.limiter.check_and_record().unwrap_err().contains("OPENWA_LOCAL_RATE_LIMIT"));

        // Non-idempotent POST refuses blind retry on connect failure
        let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed_listener.local_addr().unwrap();
        drop(closed_listener);
        let no_idem = OpenWaClient::new(&format!("http://{closed_addr}"), "cwc-test", "k")
            .unwrap()
            .with_timeout_ms(250)
            .with_retry_policy(RetryPolicy {
                max_attempts: 3,
                base_backoff_ms: 10,
                max_backoff_ms: 20,
            });
        let err = no_idem.send_text_idempotent("+919876543210", "No key", None).unwrap_err();
        assert!(err.contains("OPENWA_DUPLICATE_RETRY_BLOCKED"));
    }
}
