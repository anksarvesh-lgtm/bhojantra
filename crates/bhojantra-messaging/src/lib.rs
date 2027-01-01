//! Desktop-only BHOJANTRA Messaging Gateway adapter (Windows & macOS ONLY).
//! Connects to an untouched external loopback messaging sidecar (`127.0.0.1:2785`)
//! or any future official Cloud API implementing `MessagingProvider`.
//! Completely excluded from the Android build by design.

#![cfg(not(target_os = "android"))]

pub mod openwa;
pub mod setup;
pub mod supervisor;

use bhojantra_core::security::{compute_gst_paise, ct_eq, hex_encode, hmac_sha256};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub const DEFAULT_SIDECAR_URL: &str = "http://127.0.0.1:2785";
pub const WEBHOOK_SIGNATURE_HEADER: &str = "x-gateway-signature";

/// Validates that the configured sidecar URL points strictly to loopback (SSRF defense).
pub fn validate_sidecar_url(raw: &str) -> Result<String, &'static str> {
    let t = raw.trim().trim_end_matches('/');
    if t.starts_with("http://127.0.0.1:")
        || t.starts_with("http://localhost:")
        || t.starts_with("https://127.0.0.1:")
        || t.starts_with("https://localhost:")
    {
        Ok(t.to_owned())
    } else {
        Err("SIDECAR_MUST_BE_LOOPBACK_ONLY")
    }
}

/// Constant-time raw-body HMAC-SHA256 webhook verification (ignores unsigned headers).
pub fn verify_gateway_webhook(secret: &str, raw_body: &[u8], signature_hex: &str) -> bool {
    if secret.len() < 16 {
        return false;
    }
    let expected = hex_encode(&hmac_sha256(secret.as_bytes(), raw_body));
    ct_eq(
        expected.as_bytes(),
        signature_hex.trim().to_ascii_lowercase().as_bytes(),
    )
}

// ── Pure-Rust RFC 4648 Base64 Encoder (for PDF GST Bill Attachments) ─────────

const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode_base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = u32::from(input[i]);
        let b1 = if i + 1 < input.len() { u32::from(input[i + 1]) } else { 0 };
        let b2 = if i + 2 < input.len() { u32::from(input[i + 2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_STD[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_STD[((n >> 12) & 0x3F) as usize] as char);
        out.push(if i + 1 < input.len() { B64_STD[((n >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if i + 2 < input.len() { B64_STD[(n & 0x3F) as usize] as char } else { '=' });
        i += 3;
    }
    out
}

fn fmt_inr_paise(p: i64) -> String {
    let sign = if p < 0 { "-" } else { "" };
    let abs = p.abs();
    format!("{sign}₹{}.{:02}", abs / 100, abs % 100)
}

// ── Pluggable `MessagingProvider` Trait ──────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboundMessage {
    pub recipient: String,
    pub text: String,
    pub document_name: Option<String>,
    pub document_mime: Option<String>,
    pub document_base64: Option<String>,
}

pub trait MessagingProvider {
    fn send_text(&mut self, recipient: &str, text: &str) -> Result<String, String>;
    fn send_document_base64(
        &mut self,
        recipient: &str,
        filename: &str,
        mime: &str,
        base64_data: &str,
        caption: &str,
    ) -> Result<String, String>;
}

/// Safe offline / test provider capturing outbound payloads without network calls.
#[derive(Debug, Clone, Default)]
pub struct DryRunProvider {
    pub sent: Vec<OutboundMessage>,
}

impl MessagingProvider for DryRunProvider {
    fn send_text(&mut self, recipient: &str, text: &str) -> Result<String, String> {
        let id = format!("msg-{}", self.sent.len() + 1);
        self.sent.push(OutboundMessage {
            recipient: recipient.to_owned(),
            text: text.to_owned(),
            document_name: None,
            document_mime: None,
            document_base64: None,
        });
        Ok(id)
    }

    fn send_document_base64(
        &mut self,
        recipient: &str,
        filename: &str,
        mime: &str,
        base64_data: &str,
        caption: &str,
    ) -> Result<String, String> {
        let id = format!("doc-{}", self.sent.len() + 1);
        self.sent.push(OutboundMessage {
            recipient: recipient.to_owned(),
            text: caption.to_owned(),
            document_name: Some(filename.to_owned()),
            document_mime: Some(mime.to_owned()),
            document_base64: Some(base64_data.to_owned()),
        });
        Ok(id)
    }
}

/// Sends a rendered GST PDF bill as a base64 attachment through any `MessagingProvider`.
pub fn send_pdf_bill<P: MessagingProvider>(
    provider: &mut P,
    recipient: &str,
    invoice_no: &str,
    pdf_bytes: &[u8],
) -> Result<String, String> {
    let b64 = encode_base64(pdf_bytes);
    let fname = format!("{invoice_no}.pdf");
    let caption = format!("Tax Invoice {invoice_no} from BHOJANTRA. Thank you!");
    provider.send_document_base64(recipient, &fname, "application/pdf", &b64, &caption)
}

/// Real loopback-only HTTP/1.1 sidecar client speaking to an external messaging daemon
/// (default `http://127.0.0.1:2785`). Zero extra crate dependencies; signs outbound bodies
/// with `X-Gateway-Signature` HMAC-SHA256.
#[derive(Debug, Clone)]
pub struct HttpLoopbackProvider {
    pub base_url: String,
    pub hmac_secret: String,
    pub timeout_ms: u64,
}

impl HttpLoopbackProvider {
    pub fn new(base_url: &str, hmac_secret: &str) -> Result<Self, &'static str> {
        let valid = validate_sidecar_url(base_url)?;
        if hmac_secret.len() < 16 {
            return Err("GATEWAY_HMAC_SECRET_TOO_SHORT");
        }
        Ok(Self {
            base_url: valid,
            hmac_secret: hmac_secret.to_owned(),
            timeout_ms: 3_000,
        })
    }

    fn post_json(&self, path: &str, body_val: serde_json::Value) -> Result<String, String> {
        use std::io::{Read, Write};
        use std::net::{SocketAddr, TcpStream};
        use std::time::Duration;

        let stripped = self
            .base_url
            .strip_prefix("http://")
            .ok_or_else(|| "Plain loopback HTTP required for local TCP sidecar".to_owned())?;
        let host_port = if let Some(rest) = stripped.strip_prefix("localhost:") {
            format!("127.0.0.1:{rest}")
        } else {
            stripped.to_owned()
        };
        let addr: SocketAddr = host_port
            .parse()
            .map_err(|_| format!("Invalid loopback address: {host_port}"))?;
        let payload = body_val.to_string();
        let sig = hex_encode(&hmac_sha256(self.hmac_secret.as_bytes(), payload.as_bytes()));
        let timeout = Duration::from_millis(self.timeout_ms.max(200));

        let mut stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| format!("Sidecar connect failed ({addr}): {e}"))?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Gateway-Signature: {sig}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("Sidecar write failed: {e}"))?;
        stream.flush().map_err(|e| format!("Sidecar flush failed: {e}"))?;

        let mut buf = Vec::with_capacity(2048);
        let _ = stream.read_to_end(&mut buf);
        let text = String::from_utf8_lossy(&buf);
        let status_line = text.lines().next().unwrap_or("");
        if !status_line.contains(" 200 ") && !status_line.contains(" 201 ") && !status_line.contains(" 202 ") {
            return Err(format!("Sidecar returned non-2xx: {status_line}"));
        }
        let body = text.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("{}");
        let id = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v.get("message_id").and_then(|x| x.as_str()).map(str::to_owned))
            .unwrap_or_else(|| "sidecar-ok".to_owned());
        Ok(id)
    }
}

impl MessagingProvider for HttpLoopbackProvider {
    fn send_text(&mut self, recipient: &str, text: &str) -> Result<String, String> {
        self.post_json(
            "/api/send-text",
            serde_json::json!({ "to": recipient, "text": text }),
        )
    }

    fn send_document_base64(
        &mut self,
        recipient: &str,
        filename: &str,
        mime: &str,
        base64_data: &str,
        caption: &str,
    ) -> Result<String, String> {
        self.post_json(
            "/api/send-media",
            serde_json::json!({
                "to": recipient,
                "filename": filename,
                "mime": mime,
                "data_base64": base64_data,
                "caption": caption,
            }),
        )
    }
}

// ── Send-Pacing, Warmup Ramp & Opt-Out Guardrails ────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendPacer {
    pub min_gap_secs: u64,
    pub warmup_day: u32, // 1..=14 ramps daily quota cleanly
    pub sent_today: u32,
    pub current_day_bucket: u64,
    pub last_sent_unix: u64,
    pub opted_out: HashSet<String>,
}

impl SendPacer {
    pub fn new(min_gap_secs: u64, warmup_day: u32) -> Self {
        Self {
            min_gap_secs: min_gap_secs.max(1),
            warmup_day: warmup_day.clamp(1, 30),
            sent_today: 0,
            current_day_bucket: 0,
            last_sent_unix: 0,
            opted_out: HashSet::new(),
        }
    }

    pub fn daily_cap(&self) -> u32 {
        match self.warmup_day {
            1 => 50,
            2 => 100,
            3..=5 => 250,
            6..=10 => 500,
            _ => 1_000,
        }
    }

    pub fn check_and_record(&mut self, recipient: &str, now_unix: u64) -> Result<(), &'static str> {
        let key = recipient.trim().to_owned();
        if self.opted_out.contains(&key) {
            return Err("RECIPIENT_OPTED_OUT");
        }
        let day = now_unix / 86_400;
        if day != self.current_day_bucket {
            self.current_day_bucket = day;
            self.sent_today = 0;
        }
        if self.last_sent_unix > 0 && now_unix.saturating_sub(self.last_sent_unix) < self.min_gap_secs {
            return Err("SEND_PACING_GAP_ACTIVE");
        }
        if self.sent_today >= self.daily_cap() {
            return Err("WARMUP_DAILY_CAP_REACHED");
        }
        self.last_sent_unix = now_unix;
        self.sent_today += 1;
        Ok(())
    }
}

// ── Alerts & Nightly Founder P&L Summary ─────────────────────────────────────

pub fn format_kds_ready_alert(order_ref: &str, counter_label: &str) -> String {
    format!("BHOJANTRA: Order {order_ref} is READY for pickup at {counter_label}.")
}

pub fn format_manager_alert(outlet_name: &str, event: &str, detail: &str) -> String {
    format!("[ALERT] {outlet_name} | {event}: {detail}")
}

pub fn format_nightly_pnl_summary(
    business_date: &str,
    outlet_name: &str,
    gross_sales_paise: i64,
    expenses_paise: i64,
    voids_count: u32,
) -> String {
    let net = gross_sales_paise - expenses_paise;
    format!(
        "BHOJANTRA Nightly P&L ({business_date})\nOutlet: {outlet_name}\nSales: {}\nExpenses: {}\nNet: {}\nVoids: {voids_count}",
        fmt_inr_paise(gross_sales_paise),
        fmt_inr_paise(expenses_paise),
        fmt_inr_paise(net),
    )
}

// ── Human Handoff Inbox ──────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffTicket {
    pub id: u64,
    pub sender: String,
    pub last_message: String,
    pub assigned_to: Option<String>,
    pub resolved: bool,
    pub opened_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HandoffInbox {
    pub tickets: Vec<HandoffTicket>,
    next_id: u64,
}

impl HandoffInbox {
    pub fn open_ticket(&mut self, sender: &str, message: &str, now_unix: u64) -> u64 {
        if let Some(existing) = self.tickets.iter_mut().find(|t| t.sender == sender && !t.resolved) {
            existing.last_message = message.to_owned();
            return existing.id;
        }
        self.next_id += 1;
        let id = self.next_id;
        self.tickets.push(HandoffTicket {
            id,
            sender: sender.to_owned(),
            last_message: message.to_owned(),
            assigned_to: None,
            resolved: false,
            opened_unix: now_unix,
        });
        id
    }

    pub fn resolve_ticket(&mut self, id: u64) -> bool {
        if let Some(t) = self.tickets.iter_mut().find(|x| x.id == id) {
            t.resolved = true;
            return true;
        }
        false
    }

    pub fn open_count(&self) -> usize {
        self.tickets.iter().filter(|t| !t.resolved).count()
    }
}

// ── Conversational Booking FSM (`MENU -> qty -> order type -> GST -> CONFIRM`)

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMenuItem {
    pub index: usize,
    pub name: String,
    pub price_paise: i64,
    pub gst_bps: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BookingStep {
    #[default]
    Idle,
    MenuShown,
    SelectingQty,
    SelectingOrderType,
    AwaitingLocation,
    AwaitingConfirm,
    Confirmed,
    HumanHandoff,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BookingSession {
    pub step: BookingStep,
    pub item_idx: Option<usize>,
    pub qty: i64,
    pub order_type: Option<String>,
    pub total_paise: i64,
    pub verified_distance_m: Option<f64>,
}

/// Active branch/outlet GPS geofence synced from `AppState`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchGeofence {
    pub outlet_code: String,
    pub outlet_name: String,
    pub lat: f64,
    pub lng: f64,
    pub radius_m: f64,
}

impl Default for BranchGeofence {
    fn default() -> Self {
        Self {
            outlet_code: "BJ-01".into(),
            outlet_name: "Campus Wali Coffee · DDU University".into(),
            lat: 26.7485718,
            lng: 83.3806005,
            radius_m: 150.0,
        }
    }
}

/// Snapshot of a real order synced from `AppState` for WhatsApp `HISTORY` / `TRACK`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotOrderSummary {
    pub tracking: String,
    pub phone_digits: String,
    pub items_text: String,
    pub total_paise: i64,
    pub paid: bool,
    pub status_label: String,
}

/// Structured reply carrying optional clickable native WhatsApp Poll options.
#[derive(Debug, Clone, Default)]
pub struct BotReply {
    pub text: String,
    pub poll_title: Option<String>,
    pub poll_options: Vec<String>,
    pub handoff: bool,
}

/// Pure-Rust Haversine surface distance in meters.
pub fn haversine_distance_m(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    let r = 6_371_000.0f64;
    let dlat = (lat2 - lat1).to_radians();
    let dlng = (lng2 - lng1).to_radians();
    let a = (dlat * 0.5).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlng * 0.5).sin().powi(2);
    2.0 * r * a.sqrt().min(1.0).asin()
}

fn digits_tail10(s: &str) -> String {
    let d: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    if d.len() > 10 {
        d[d.len() - 10..].to_owned()
    } else {
        d
    }
}

fn parse_lat_lng_text(s: &str) -> Option<(f64, f64)> {
    let mut parts = s.split(',').map(str::trim);
    let lat = parts.next()?.parse::<f64>().ok()?;
    let lng = parts.next()?.parse::<f64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lng)).then_some((lat, lng))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConfirmedBotOrder {
    pub sender: String,
    pub item_name: String,
    pub qty: i64,
    pub order_type: String,
    pub total_paise: i64,
    pub gst_bps: i64,
}

#[derive(Debug, Clone, Default)]
pub struct BookingFsm {
    pub menu: Vec<ChatMenuItem>,
    pub sessions: BTreeMap<String, BookingSession>,
    pub last_confirmed: Option<ConfirmedBotOrder>,
    pub branch: BranchGeofence,
    pub enabled_order_types: Vec<String>,
    pub order_history: Vec<BotOrderSummary>,
}

impl BookingFsm {
    pub fn seeded() -> Self {
        Self {
            menu: vec![
                ChatMenuItem { index: 1, name: "Hot Beaten Coffee".into(), price_paise: 4_000, gst_bps: 500 },
                ChatMenuItem { index: 2, name: "Campus Wali Special Coffee".into(), price_paise: 6_000, gst_bps: 500 },
                ChatMenuItem { index: 3, name: "Cold Coffee".into(), price_paise: 8_000, gst_bps: 500 },
                ChatMenuItem { index: 4, name: "French Fries".into(), price_paise: 7_000, gst_bps: 500 },
                ChatMenuItem { index: 5, name: "Sandwich".into(), price_paise: 6_000, gst_bps: 500 },
                ChatMenuItem { index: 6, name: "Cookies & Biscuits".into(), price_paise: 3_000, gst_bps: 500 },
            ],
            sessions: BTreeMap::new(),
            last_confirmed: None,
            branch: BranchGeofence::default(),
            enabled_order_types: vec!["DINEIN".into(), "TAKEAWAY".into(), "DELIVERY".into()],
            order_history: Vec::new(),
        }
    }

    pub fn take_last_confirmed(&mut self) -> Option<ConfirmedBotOrder> {
        self.last_confirmed.take()
    }

    fn effective_order_types(&self) -> Vec<String> {
        if self.enabled_order_types.is_empty() {
            vec!["TAKEAWAY".into()]
        } else {
            self.enabled_order_types.clone()
        }
    }

    fn format_history_reply(&self, sender: &str) -> String {
        let key = digits_tail10(sender);
        let matches: Vec<&BotOrderSummary> = self
            .order_history
            .iter()
            .filter(|o| !key.is_empty() && digits_tail10(&o.phone_digits) == key)
            .take(8)
            .collect();
        if matches.is_empty() {
            return format!(
                "No past orders found for your number at *{}*.\nSend *MENU* to place an order right here!",
                self.branch.outlet_name
            );
        }
        let mut out = format!("*Your Order History — {}*\n\n", self.branch.outlet_name);
        for o in matches {
            let pay = if o.paid { "PAID" } else { "UNPAID" };
            out.push_str(&format!(
                "#{trk} · {st} ({pay})\n  {items} · {tot}\n",
                trk = o.tracking,
                st = o.status_label,
                items = o.items_text,
                tot = fmt_inr_paise(o.total_paise),
            ));
        }
        out.push_str("\nReply *MENU* to order again.");
        out
    }

    fn menu_poll_reply(&self) -> BotReply {
        if self.menu.is_empty() {
            return BotReply {
                text: format!(
                    "Sorry, all items at *{}* are currently sold out. Please check back shortly!",
                    self.branch.outlet_name
                ),
                poll_title: None,
                poll_options: Vec::new(),
                handoff: false,
            };
        }
        let opts: Vec<String> = self
            .menu
            .iter()
            .take(11)
            .map(|it| {
                let raw = format!("{}. {} · {}", it.index, it.name, fmt_inr_paise(it.price_paise));
                raw.chars().take(95).collect()
            })
            .collect();
        let mut text = format!(
            "*{}* ({})\nTap an item below to order directly in chat (no links needed):\n",
            self.branch.outlet_name, self.branch.outlet_code
        );
        for it in self.menu.iter().take(11) {
            text.push_str(&format!("{}. {} — {}\n", it.index, it.name, fmt_inr_paise(it.price_paise)));
        }
        text.push_str("\nSend *HISTORY* to track past orders or *AGENT* for help.");
        BotReply {
            text,
            poll_title: Some(format!("{} — Tap Item to Order", self.branch.outlet_code)),
            poll_options: if opts.len() >= 2 { opts } else { Vec::new() },
            handoff: false,
        }
    }

    fn ask_location_reply(&self, qty: i64, item_name: &str, order_type: &str, total_paise: i64) -> BotReply {
        BotReply {
            text: format!(
                "*Selected:* {}x {} ({})\n*Est. Total:* {}\n\nBefore confirming, please share your *WhatsApp Location* pin to verify you are within *{:.0} m* of *{}* ({}).\n\nTap Attachment > Location > Send your current location.",
                qty,
                item_name,
                order_type,
                fmt_inr_paise(total_paise),
                self.branch.radius_m,
                self.branch.outlet_name,
                self.branch.outlet_code,
            ),
            poll_title: None,
            poll_options: Vec::new(),
            handoff: false,
        }
    }

    /// Unified handler for plain text, native WhatsApp Location pins, and clickable `poll.vote` taps.
    pub fn handle_event(
        &mut self,
        sender: &str,
        text: Option<&str>,
        location: Option<(f64, f64)>,
        poll_options: &[String],
    ) -> BotReply {
        let chosen_poll = poll_options.last().map(|s| s.trim()).filter(|s| !s.is_empty());
        let raw_msg = chosen_poll.or(text).unwrap_or("").trim();
        let upper = raw_msg.to_ascii_uppercase();

        if upper == "HANDOFF" || upper == "AGENT" || upper == "HELP" {
            let s = self.sessions.entry(sender.to_owned()).or_default();
            s.step = BookingStep::HumanHandoff;
            return BotReply {
                text: "Connecting you to the Campus Wali Coffee team now (Support: info@agrigence.in).".to_owned(),
                handoff: true,
                ..Default::default()
            };
        }
        if upper == "HISTORY" || upper == "ORDERS" || upper == "MY ORDERS" || upper == "TRACK" {
            return BotReply {
                text: self.format_history_reply(sender),
                ..Default::default()
            };
        }
        if upper == "CANCEL" || upper == "CANCEL ORDER" {
            let s = self.sessions.entry(sender.to_owned()).or_default();
            s.step = BookingStep::Idle;
            s.verified_distance_m = None;
            return BotReply {
                text: "Order cancelled. Send *MENU* anytime to start again.".to_owned(),
                ..Default::default()
            };
        }
        if upper == "HI" || upper == "HELLO" || upper == "MENU" || upper == "START" || upper.starts_with("MENU ") {
            let reply = self.menu_poll_reply();
            let s = self.sessions.entry(sender.to_owned()).or_default();
            s.step = BookingStep::MenuShown;
            s.verified_distance_m = None;
            return reply;
        }

        let enabled_ots = self.effective_order_types();
        let step = self.sessions.get(sender).map(|s| s.step).unwrap_or(BookingStep::Idle);
        match step {
            BookingStep::MenuShown => {
                // Match either tapped poll label ("1. Hot Beaten Coffee · ₹40"), item number ("1"), or item name.
                let matched_idx = raw_msg
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| self.menu.iter().find(|m| m.index == n).map(|m| m.index))
                    .or_else(|| {
                        raw_msg
                            .split('.')
                            .next()
                            .and_then(|p| p.trim().parse::<usize>().ok())
                            .and_then(|n| self.menu.iter().find(|m| m.index == n).map(|m| m.index))
                    })
                    .or_else(|| {
                        let low = raw_msg.to_lowercase();
                        self.menu.iter().find(|m| low.contains(&m.name.to_lowercase())).map(|m| m.index)
                    });
                if let Some(idx) = matched_idx {
                    if let Some(item) = self.menu.iter().find(|m| m.index == idx).cloned() {
                        let s = self.sessions.entry(sender.to_owned()).or_default();
                        s.item_idx = Some(idx);
                        s.step = BookingStep::SelectingQty;
                        return BotReply {
                            text: format!("Selected *{}* ({}). Tap quantity below (or send 1-50):", item.name, fmt_inr_paise(item.price_paise)),
                            poll_title: Some(format!("Qty for {}", item.name.chars().take(48).collect::<String>())),
                            poll_options: vec!["1".into(), "2".into(), "3".into(), "4".into(), "5".into()],
                            handoff: false,
                        };
                    }
                }
                BotReply {
                    text: "Tap an item from the menu poll, or reply *MENU* to refresh available items.".to_owned(),
                    ..Default::default()
                }
            }
            BookingStep::SelectingQty => {
                if let Ok(q) = raw_msg.parse::<i64>() {
                    if (1..=50).contains(&q) {
                        let Some(item) = self.sessions.get(sender).and_then(|s| s.item_idx).and_then(|idx| self.menu.iter().find(|m| m.index == idx)).cloned() else {
                            self.sessions.entry(sender.to_owned()).or_default().step = BookingStep::Idle;
                            return BotReply { text: "Item unavailable. Send *MENU* to refresh.".into(), ..Default::default() };
                        };
                        let base = item.price_paise * q;
                        let gst = compute_gst_paise(base, item.gst_bps, false);
                        if enabled_ots.len() == 1 {
                            let ot = enabled_ots[0].clone();
                            let s = self.sessions.entry(sender.to_owned()).or_default();
                            s.qty = q;
                            s.order_type = Some(ot.clone());
                            s.total_paise = gst.grand_total_paise;
                            s.step = BookingStep::AwaitingLocation;
                            return self.ask_location_reply(q, &item.name, &ot, gst.grand_total_paise);
                        }
                        let s = self.sessions.entry(sender.to_owned()).or_default();
                        s.qty = q;
                        s.step = BookingStep::SelectingOrderType;
                        return BotReply {
                            text: format!("Qty *{q}*. Tap order type below:"),
                            poll_title: Some("Choose Order Type".into()),
                            poll_options: enabled_ots,
                            handoff: false,
                        };
                    }
                }
                BotReply { text: "Please tap a quantity or enter a number from 1 to 50.".into(), ..Default::default() }
            }
            BookingStep::SelectingOrderType => {
                let picked = enabled_ots
                    .iter()
                    .find(|ot| ot.eq_ignore_ascii_case(raw_msg))
                    .cloned();
                if let Some(ot) = picked {
                    let qty = self.sessions.get(sender).map(|s| s.qty.max(1)).unwrap_or(1);
                    let Some(item) = self.sessions.get(sender).and_then(|s| s.item_idx).and_then(|idx| self.menu.iter().find(|m| m.index == idx)).cloned() else {
                        self.sessions.entry(sender.to_owned()).or_default().step = BookingStep::Idle;
                        return BotReply { text: "Session reset. Send *MENU* to start.".into(), ..Default::default() };
                    };
                    let base = item.price_paise * qty;
                    let gst = compute_gst_paise(base, item.gst_bps, false);
                    let s = self.sessions.entry(sender.to_owned()).or_default();
                    s.order_type = Some(ot.clone());
                    s.total_paise = gst.grand_total_paise;
                    s.step = BookingStep::AwaitingLocation;
                    return self.ask_location_reply(qty, &item.name, &ot, gst.grand_total_paise);
                }
                BotReply {
                    text: format!("Choose one of: {}.", enabled_ots.join(", ")),
                    poll_title: if enabled_ots.len() >= 2 { Some("Choose Order Type".into()) } else { None },
                    poll_options: if enabled_ots.len() >= 2 { enabled_ots } else { Vec::new() },
                    handoff: false,
                }
            }
            BookingStep::AwaitingLocation => {
                let coords = location.or_else(|| parse_lat_lng_text(raw_msg));
                let Some((lat, lng)) = coords else {
                    return BotReply {
                        text: format!(
                            "Please share your *WhatsApp Location* pin to verify you are within *{:.0} m* of *{}* ({}).\n(Or send *CANCEL* to stop.)",
                            self.branch.radius_m, self.branch.outlet_name, self.branch.outlet_code
                        ),
                        ..Default::default()
                    };
                };
                let dist_m = haversine_distance_m(self.branch.lat, self.branch.lng, lat, lng);
                if dist_m > self.branch.radius_m {
                    let dist_txt = if dist_m >= 1000.0 {
                        format!("{:.2} km", dist_m / 1000.0)
                    } else {
                        format!("{:.0} m", dist_m)
                    };
                    return BotReply {
                        text: format!(
                            "Out of range: You are *{dist_txt}* from *{}* ({}). Ordering is allowed within *{:.0} m* of this branch.\n\nShare location again when closer, or reply *CANCEL*.",
                            self.branch.outlet_name, self.branch.outlet_code, self.branch.radius_m
                        ),
                        poll_title: Some("Out of Range".into()),
                        poll_options: vec!["CANCEL ORDER".into(), "MENU".into()],
                        handoff: false,
                    };
                }
                let s = self.sessions.entry(sender.to_owned()).or_default();
                s.verified_distance_m = Some(dist_m);
                s.step = BookingStep::AwaitingConfirm;
                let qty = s.qty.max(1);
                let ot = s.order_type.clone().unwrap_or_else(|| "TAKEAWAY".into());
                let (item_name, gst_bps) = s
                    .item_idx
                    .and_then(|idx| self.menu.iter().find(|m| m.index == idx))
                    .map(|m| (m.name.clone(), m.gst_bps))
                    .unwrap_or_else(|| ("Item".into(), 500));
                let item_price = s
                    .item_idx
                    .and_then(|idx| self.menu.iter().find(|m| m.index == idx))
                    .map(|m| m.price_paise)
                    .unwrap_or(s.total_paise);
                let gst = compute_gst_paise(item_price * qty, gst_bps, false);
                let tax_lines = if gst.total_tax_paise > 0 {
                    format!(
                        "Subtotal: {}\nCGST: {}\nSGST: {}\n",
                        fmt_inr_paise(gst.taxable_paise),
                        fmt_inr_paise(gst.cgst_paise),
                        fmt_inr_paise(gst.sgst_paise),
                    )
                } else {
                    format!("Subtotal: {}\n", fmt_inr_paise(gst.taxable_paise))
                };
                BotReply {
                    text: format!(
                        "*Location Verified ({:.0} m from {})*\n\n*Order Summary*\n{}x {} ({})\n{tax_lines}*Total: {}*\n\nTap *CONFIRM ORDER* below to place order.",
                        dist_m,
                        self.branch.outlet_code,
                        qty,
                        item_name,
                        ot,
                        fmt_inr_paise(gst.grand_total_paise),
                    ),
                    poll_title: Some("Confirm Order?".into()),
                    poll_options: vec!["CONFIRM ORDER".into(), "CANCEL ORDER".into()],
                    handoff: false,
                }
            }
            BookingStep::AwaitingConfirm => {
                if upper == "CONFIRM" || upper == "CONFIRM ORDER" {
                    let s = self.sessions.entry(sender.to_owned()).or_default();
                    if s.verified_distance_m.is_none() {
                        s.step = BookingStep::AwaitingLocation;
                        return BotReply {
                            text: "Location verification required before confirming. Please share your WhatsApp Location pin.".into(),
                            ..Default::default()
                        };
                    }
                    s.step = BookingStep::Confirmed;
                    let (item_name, gst_bps) = s
                        .item_idx
                        .and_then(|idx| self.menu.iter().find(|m| m.index == idx))
                        .map(|m| (m.name.clone(), m.gst_bps))
                        .unwrap_or_else(|| ("WhatsApp Order".to_owned(), 500));
                    let total_paise = s.total_paise;
                    let qty = s.qty.max(1);
                    let order_type = s.order_type.clone().unwrap_or_else(|| "TAKEAWAY".to_owned());
                    self.last_confirmed = Some(ConfirmedBotOrder {
                        sender: sender.to_owned(),
                        item_name,
                        qty,
                        order_type,
                        total_paise,
                        gst_bps,
                    });
                    return BotReply {
                        text: format!(
                            "Order confirmed at *{}*!\nPayable before delivery/pickup: *{}*.\nSend *HISTORY* anytime to track status.\n_Bhojanantra app by Agrigence_",
                            self.branch.outlet_name,
                            fmt_inr_paise(total_paise)
                        ),
                        ..Default::default()
                    };
                }
                BotReply {
                    text: "Tap *CONFIRM ORDER* to finalize or *CANCEL ORDER* to abort.".into(),
                    poll_title: Some("Confirm Order?".into()),
                    poll_options: vec!["CONFIRM ORDER".into(), "CANCEL ORDER".into()],
                    handoff: false,
                }
            }
            _ => BotReply {
                text: format!(
                    "Welcome to *{}*!\nReply *MENU* to order in chat (no link needed), *HISTORY* to track orders, or *AGENT* for help.",
                    self.branch.outlet_name
                ),
                poll_title: Some(format!("Welcome to {}", self.branch.outlet_code)),
                poll_options: vec!["MENU".into(), "HISTORY".into(), "AGENT".into()],
                handoff: false,
            },
        }
    }

    /// Backwards-compatible text-only wrapper.
    pub fn handle_message(&mut self, sender: &str, text: &str) -> (String, bool) {
        let r = self.handle_event(sender, Some(text), None, &[]);
        (r.text, r.handoff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_loopback_hmac_and_base64_pdf_bill() {
        assert!(validate_sidecar_url(DEFAULT_SIDECAR_URL).is_ok());
        assert!(validate_sidecar_url("https://evil.example:2785").is_err());

        let secret = "gw-secret-0123456789abcdef";
        let body = br#"{"from":"+919876543210","text":"MENU"}"#;
        let sig = hex_encode(&hmac_sha256(secret.as_bytes(), body));
        assert!(verify_gateway_webhook(secret, body, &sig));
        assert!(!verify_gateway_webhook(secret, body, "bad"));

        let mut prov = DryRunProvider::default();
        let id = send_pdf_bill(&mut prov, "+919876543210", "BJ01-2627-000001", b"%PDF-1.4").unwrap();
        assert_eq!(id, "doc-1");
        assert_eq!(prov.sent[0].document_mime.as_deref(), Some("application/pdf"));
        assert_eq!(prov.sent[0].document_base64.as_deref(), Some("JVBERi0xLjQ="));
    }

    #[test]
    fn booking_fsm_pacer_alerts_and_handoff_inbox() {
        let mut fsm = BookingFsm::seeded();
        let r1 = fsm.handle_event("u1", Some("MENU"), None, &[]);
        assert!(r1.text.contains("Hot Beaten Coffee") && r1.poll_options.len() >= 2);
        // Simulate clicking an item from the WhatsApp poll!
        let picked = r1.poll_options[0].clone();
        let r2 = fsm.handle_event("u1", None, None, &[picked]);
        assert!(r2.text.contains("quantity") && r2.poll_options.contains(&"2".to_owned()));
        let r3 = fsm.handle_event("u1", None, None, &["2".to_owned()]);
        assert!(r3.poll_options.contains(&"TAKEAWAY".to_owned()));
        let r4 = fsm.handle_event("u1", None, None, &["TAKEAWAY".to_owned()]);
        assert!(r4.text.contains("WhatsApp Location") && r4.text.contains("150 m"));
        // Out of range location pin MUST be blocked!
        let far = fsm.handle_event("u1", None, Some((26.8000, 83.4500)), &[]);
        assert!(far.text.contains("Out of range"));
        // In-range location pin unlocks clickable CONFIRM ORDER poll!
        let near = fsm.handle_event("u1", None, Some((26.7486, 83.3806)), &[]);
        assert!(near.text.contains("CGST") && near.text.contains("SGST") && near.text.contains("₹84.00"));
        assert!(near.poll_options.contains(&"CONFIRM ORDER".to_owned()));
        let conf = fsm.handle_event("u1", None, None, &["CONFIRM ORDER".to_owned()]);
        assert!(conf.text.contains("Order confirmed"));
        assert!(fsm.take_last_confirmed().is_some());

        // HISTORY returns real orders synced from AppState
        fsm.order_history.push(BotOrderSummary {
            tracking: "WA-9001".into(),
            phone_digits: "919876543210".into(),
            items_text: "2x Hot Beaten Coffee".into(),
            total_paise: 8400,
            paid: true,
            status_label: "Delivered".into(),
        });
        let hist = fsm.handle_event("919876543210@c.us", Some("HISTORY"), None, &[]);
        assert!(hist.text.contains("WA-9001") && hist.text.contains("Delivered"));

        let (_, ho) = fsm.handle_message("u2", "AGENT");
        assert!(ho);
        let mut inbox = HandoffInbox::default();
        let tid = inbox.open_ticket("u2", "Need catering", 1_000);
        assert_eq!(inbox.open_count(), 1);
        assert!(inbox.resolve_ticket(tid));
        assert_eq!(inbox.open_count(), 0);

        let mut pacer = SendPacer::new(3, 1);
        assert!(pacer.check_and_record("u1", 10_000).is_ok());
        assert_eq!(pacer.check_and_record("u1", 10_001), Err("SEND_PACING_GAP_ACTIVE"));
        assert!(pacer.check_and_record("u1", 10_004).is_ok());

        pacer.opted_out.insert("u9".into());
        assert_eq!(pacer.check_and_record("u9", 10_020), Err("RECIPIENT_OPTED_OUT"));

        assert!(format_kds_ready_alert("ORD-5", "Counter A").contains("READY"));
        assert!(format_manager_alert("Flagship", "VOID", "dup").contains("[ALERT]"));
        assert!(format_nightly_pnl_summary("2026-12-30", "Flagship", 100_000, 40_000, 1).contains("₹600.00"));
    }

    #[test]
    fn http_loopback_provider_posts_signed_json() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let secret = "loopback-hmac-secret-0123456789";

        let srv = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            assert!(req.starts_with("POST /api/send-text HTTP/1.1"));
            assert!(req.contains("X-Gateway-Signature: "));
            assert!(req.contains("Order Ready"));
            let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 23\r\nConnection: close\r\n\r\n{\"message_id\":\"gw-123\"}";
            let _ = sock.write_all(resp.as_bytes());
        });

        let mut prov = HttpLoopbackProvider::new(&format!("http://{addr}"), secret).unwrap();
        assert_eq!(prov.send_text("+919876543210", "Order Ready").unwrap(), "gw-123");
        srv.join().unwrap();
    }
}
