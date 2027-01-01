//! Section K — Desktop-Only Messaging Gateway Operations (#71–#75, excluded on Android):
//! - #71 Secure message gateway (`GET/PATCH /v1/messaging/config`, hardened `POST /v1/messaging/webhook`
//!       with raw-body HMAC verification, idempotency deduplication, sender allowlist, STOP/START opt-out)
//! - #72 Chat booking with human handover (`GET /v1/messaging/conversations`,
//!       `POST /v1/messaging/conversations/{sender}/{handover|resume-bot|reply}`,
//!       `POST /v1/messaging/handoff/{id}/resolve`)
//! - #73 Sending real order PDF bills (`POST /v1/messaging/send-order-pdf` rendering from `StoredOrder`
//!       via `bhojantra-print` with Unicode Hindi/`₹` font when available, SHA-256 & idempotency key)
//! - #74 Live nightly P&L message (`POST /v1/messaging/send-nightly-pnl` aggregating live sales, GST,
//!       approved expenses, cash-out, utilities, payroll & voids from `ServerState`)
//! - #75 Retry queue / DLQ for failed messages (`GET /v1/messaging/outbox`,
//!       `POST /v1/messaging/outbox/{id}/retry`, `POST /v1/messaging/outbox/retry-all-failed`)

#![cfg(not(target_os = "android"))]

use crate::backends::{HttpRequest, HttpResponse, OrderLineDto, ServerState, StoredOrder};
use crate::outbox::{ALERT_AFTER_FAILS, MAX_RESENDS_PER_HOUR, RESEND_COOLDOWN_SECS, RETRY_BACKOFF_SECS};
use crate::tools::query_param;
use bhojantra_core::brand;
use bhojantra_core::ledger_math::{
    business_date_ist, compute_order_pricing_paise, new_uuid_v7, BillingState, OrderLifecycle,
    PricingInput, PricingLineInput, DEFAULT_DAY_CUTOFF_MINUTES,
};
use bhojantra_core::security::{hex_encode, sha256};
use bhojantra_core::xlsx_io::format_paise_inr_exact;
use bhojantra_messaging::{
    format_nightly_pnl_summary,
    openwa::{
        format_whatsapp_chat_id, normalize_pairing_phone, parse_openwa_webhook,
        validate_openwa_session_name, verify_openwa_signature, OpenWaClient,
        OPENWA_SIGNATURE_HEADER,
    },
    send_pdf_bill, validate_sidecar_url, verify_gateway_webhook, BookingStep, ChatMenuItem,
    MessagingProvider, WEBHOOK_SIGNATURE_HEADER,
};
use bhojantra_print::pdf::{
    load_runtime_unicode_ttf, render_invoice_pdf, render_invoice_pdf_unicode, InvoiceStamp,
    PdfInvoice,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_PROCESSED_EVENTS: usize = 2_000;
const MAX_CHAT_HISTORY: usize = 30;
const MAX_OUTBOX_ITEMS: usize = 1_000;
const DEFAULT_MAX_ATTEMPTS: u32 = 5;

fn default_provider_mode() -> String { "dry_run".to_owned() }
fn default_openwa_session_id() -> String { "pos-whatsapp".to_owned() }
fn default_openwa_api_key_env() -> String { "BHOJANTRA_OPENWA_API_KEY".to_owned() }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessagingGatewayConfig {
    pub sidecar_url: Option<String>,
    #[serde(default = "default_provider_mode")]
    pub provider_mode: String, // dry_run | openwa
    #[serde(default = "default_openwa_session_id")]
    pub openwa_session_id: String,
    #[serde(default = "default_openwa_api_key_env")]
    pub openwa_api_key_env: String,
    #[serde(default)]
    pub manager_alert_chat_id: Option<String>,
    #[serde(default)]
    pub live_menu_sync: bool,
    #[serde(default)]
    pub auto_create_order: bool,
    pub enforce_allowlist: bool,
    pub allowlist_senders: Vec<String>,
    pub quiet_hours_enabled: bool,
    pub quiet_hours_start_ist: u8,
    pub quiet_hours_end_ist: u8,
    pub nightly_pnl_recipient: Option<String>,
    pub last_nightly_pnl_date: Option<String>,
    pub last_nightly_pnl_unix: Option<u64>,
}

impl Default for MessagingGatewayConfig {
    fn default() -> Self {
        Self {
            sidecar_url: None,
            provider_mode: default_provider_mode(),
            openwa_session_id: default_openwa_session_id(),
            openwa_api_key_env: default_openwa_api_key_env(),
            manager_alert_chat_id: None,
            live_menu_sync: false,
            auto_create_order: false,
            enforce_allowlist: false,
            allowlist_senders: Vec::new(),
            quiet_hours_enabled: true,
            quiet_hours_start_ist: 23,
            quiet_hours_end_ist: 7,
            nightly_pnl_recipient: None,
            last_nightly_pnl_date: None,
            last_nightly_pnl_unix: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationMessage {
    pub direction: String, // inbound | bot | human
    pub text: String,
    pub actor: String,
    pub timestamp_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationRecord {
    pub sender: String,
    pub mode: String, // bot | human
    pub assigned_to: Option<String>,
    pub handoff_ticket_id: Option<u64>,
    pub last_message: String,
    pub updated_unix: u64,
    pub messages: Vec<ConversationMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessagingOutboxItem {
    pub id: String,
    pub idempotency_key: String,
    pub kind: String, // text | reply | pdf_bill | nightly_pnl
    pub outlet_id: String,
    pub recipient: String,
    pub reference: String,
    pub payload_text: String,
    pub order_id: Option<String>,
    pub duplicate_stamp: bool,
    pub status: String, // queued | sent | failed | dead_letter
    pub attempts: u32,
    pub max_attempts: u32,
    pub next_retry_unix: u64,
    pub last_attempt_unix: Option<u64>,
    pub alert_triggered: bool,
    pub last_error: Option<String>,
    pub provider_message_id: Option<String>,
    pub payload_sha256: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhatsAppAccountRecord {
    pub id: String,
    pub session_name: String,
    pub display_label: String,
    pub phone_digits: String,
    pub outlet_id: String,
    pub status: String, // pending_pair | qr_ready | pairing_code | connected | stopped | disconnected | logged_out
    pub pairing_code: Option<String>,
    pub is_default: bool,
    pub mode: String, // dry_run | openwa
    pub created_unix: u64,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MessagingOpsState {
    pub config: MessagingGatewayConfig,
    #[serde(default)]
    pub whatsapp_accounts: Vec<WhatsAppAccountRecord>,
    pub processed_event_ids: HashSet<String>,
    #[serde(default)]
    pub processed_event_order: Vec<String>,
    pub conversations: BTreeMap<String, ConversationRecord>,
    pub outbox: Vec<MessagingOutboxItem>,
    pub manual_retry_timestamps: Vec<(String, u64)>, // (item_id, unix)
    #[serde(skip)]
    pub setup_runner: bhojantra_messaging::setup::OpenWaSetupRunner,
}

impl MessagingOpsState {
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

    fn record_message(&mut self, sender: &str, direction: &str, actor: &str, text: &str, now: u64) {
        let conv = self.conversations.entry(sender.to_owned()).or_insert_with(|| ConversationRecord {
            sender: sender.to_owned(),
            mode: "bot".to_owned(),
            assigned_to: None,
            handoff_ticket_id: None,
            last_message: String::new(),
            updated_unix: now,
            messages: Vec::new(),
        });
        conv.last_message = text.chars().take(280).collect();
        conv.updated_unix = now;
        conv.messages.push(ConversationMessage {
            direction: direction.to_owned(),
            text: text.chars().take(1_024).collect(),
            actor: actor.to_owned(),
            timestamp_unix: now,
        });
        if conv.messages.len() > MAX_CHAT_HISTORY {
            let drop_n = conv.messages.len() - MAX_CHAT_HISTORY;
            conv.messages.drain(0..drop_n);
        }
    }

    fn check_manual_retry_limit(&mut self, key: &str, now: u64) -> Result<(), &'static str> {
        let cutoff = now.saturating_sub(3_600);
        self.manual_retry_timestamps.retain(|(_, ts)| *ts >= cutoff);
        let hits: Vec<u64> = self
            .manual_retry_timestamps
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, ts)| *ts)
            .collect();
        if let Some(&last) = hits.last() {
            if now.saturating_sub(last) < RESEND_COOLDOWN_SECS {
                return Err("RETRY_COOLDOWN_120S");
            }
        }
        if hits.len() >= MAX_RESENDS_PER_HOUR {
            return Err("RETRY_HOURLY_LIMIT_5");
        }
        self.manual_retry_timestamps.push((key.to_owned(), now));
        Ok(())
    }

    fn push_outbox(&mut self, item: MessagingOutboxItem) {
        self.outbox.push(item);
        if self.outbox.len() > MAX_OUTBOX_ITEMS {
            // Retain failed/dead_letter/queued over oldest sent rows.
            if let Some(pos) = self.outbox.iter().position(|x| x.status == "sent") {
                self.outbox.remove(pos);
            } else {
                self.outbox.remove(0);
            }
        }
    }
}

fn is_ist_quiet_hour(now_unix: u64, start: u8, end: u8) -> bool {
    let ist_hour = (((now_unix.saturating_add(19_800)) / 3_600) % 24) as u8;
    if start == end {
        false
    } else if start < end {
        ist_hour >= start && ist_hour < end
    } else {
        ist_hour >= start || ist_hour < end
    }
}

fn decode_sender_segment(raw: &str) -> String {
    raw.replace("%2B", "+").replace("%2b", "+").replace("%40", "@")
}

fn sanitize_phone_or_id(raw: &str) -> Result<String, &'static str> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 64 {
        return Err("INVALID_RECIPIENT");
    }
    if t.chars().any(|c| c.is_control()) {
        return Err("INVALID_RECIPIENT");
    }
    Ok(t.to_owned())
}

impl ServerState {
    pub(crate) fn dispatch_messaging_ops(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/messaging/config") => self.msg_get_config(req, now),
            ("PATCH", "/v1/messaging/config") => self.msg_patch_config(req, now),
            ("POST", "/v1/messaging/webhook") => self.msg_webhook_secure(req, now),
            ("GET", "/v1/messaging/openwa/status") => self.msg_openwa_status(req, now),
            ("GET", "/v1/messaging/openwa/setup/probe") => self.msg_openwa_setup_probe(req, now),
            ("POST", "/v1/messaging/openwa/setup/plan") => self.msg_openwa_setup_plan(req, now),
            ("POST", "/v1/messaging/openwa/setup/run") => self.msg_openwa_setup_run(req, now),
            ("GET", "/v1/messaging/openwa/setup/status") => self.msg_openwa_setup_status(req, now),
            ("POST", "/v1/messaging/openwa/setup/cancel") => self.msg_openwa_setup_cancel(req, now),
            ("GET", "/v1/messaging/openwa/sessions") => self.msg_openwa_list_sessions(req, now),
            ("POST", "/v1/messaging/openwa/sessions") => self.msg_openwa_add_session(req, now),
            ("POST", "/v1/messaging/openwa/session/start") => self.msg_openwa_start(req, now),
            ("GET", "/v1/messaging/openwa/qr") => self.msg_openwa_qr(req, now),
            ("GET", "/v1/messaging/openwa/contacts/check") => self.msg_openwa_check_contact(req, now),
            ("POST", "/v1/messaging/openwa/send-location") => self.msg_openwa_send_location(req, now),
            ("POST", "/v1/messaging/openwa/send-poll") => self.msg_openwa_send_poll(req, now),
            ("POST", "/v1/messaging/bot/sync-menu") => self.msg_bot_sync_menu(req, now),
            ("POST", "/v1/messaging/notify-order") => self.msg_notify_order(req, now),
            ("GET", "/v1/messaging/conversations") => self.msg_list_conversations(req, now),
            ("GET", "/v1/messaging/handoff") => self.msg_list_handoff_tickets(req, now),
            ("GET", "/v1/messaging/bills/history") => self.msg_bills_history(req, now),
            ("POST", "/v1/messaging/send-order-pdf") => self.msg_send_order_pdf(req, now),
            ("POST", "/v1/messaging/send-nightly-pnl") => self.msg_send_nightly_pnl(req, now),
            ("GET", "/v1/messaging/outbox") => self.msg_list_outbox(req, now),
            ("POST", "/v1/messaging/outbox/retry-all-failed") => self.msg_retry_all_failed(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/messaging/openwa/sessions/") {
                    if let Some(id) = rest.strip_suffix("/start") {
                        if m == "POST" && !id.is_empty() && !id.contains('/') {
                            return Some(self.msg_openwa_session_start(req, id, now));
                        }
                    } else if let Some(id) = rest.strip_suffix("/stop") {
                        if m == "POST" && !id.is_empty() && !id.contains('/') {
                            return Some(self.msg_openwa_session_stop(req, id, now));
                        }
                    } else if let Some(id) = rest.strip_suffix("/logout") {
                        if m == "POST" && !id.is_empty() && !id.contains('/') {
                            return Some(self.msg_openwa_session_logout(req, id, now));
                        }
                    } else if let Some(id) = rest.strip_suffix("/qr") {
                        if m == "GET" && !id.is_empty() && !id.contains('/') {
                            return Some(self.msg_openwa_session_qr(req, id, now));
                        }
                    } else if let Some(id) = rest.strip_suffix("/pairing-code") {
                        if m == "POST" && !id.is_empty() && !id.contains('/') {
                            return Some(self.msg_openwa_session_pairing_code(req, id, now));
                        }
                    } else if let Some(id) = rest.strip_suffix("/default") {
                        if m == "POST" && !id.is_empty() && !id.contains('/') {
                            return Some(self.msg_openwa_session_set_default(req, id, now));
                        }
                    } else if m == "DELETE" && !rest.is_empty() && !rest.contains('/') {
                        return Some(self.msg_openwa_delete_session(req, rest, now));
                    }
                }
                if let Some(rest) = p.strip_prefix("/v1/messaging/conversations/") {
                    if let Some(sender) = rest.strip_suffix("/handover") {
                        if m == "POST" && !sender.is_empty() {
                            return Some(self.msg_handover(req, &decode_sender_segment(sender), now));
                        }
                    } else if let Some(sender) = rest.strip_suffix("/resume-bot") {
                        if m == "POST" && !sender.is_empty() {
                            return Some(self.msg_resume_bot(req, &decode_sender_segment(sender), now));
                        }
                    } else if let Some(sender) = rest.strip_suffix("/reply") {
                        if m == "POST" && !sender.is_empty() {
                            return Some(self.msg_agent_reply(req, &decode_sender_segment(sender), now));
                        }
                    } else if m == "GET" && !rest.is_empty() && !rest.contains('/') {
                        return Some(self.msg_get_conversation(req, &decode_sender_segment(rest), now));
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/messaging/handoff/") {
                    if let Some(id_s) = rest.strip_suffix("/resolve") {
                        if m == "POST" {
                            if let Ok(tid) = id_s.parse::<u64>() {
                                return Some(self.msg_resolve_handoff(req, tid, now));
                            }
                        }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/messaging/outbox/") {
                    if let Some(id) = rest.strip_suffix("/retry") {
                        if m == "POST" && !id.is_empty() {
                            return Some(self.msg_retry_item(req, id, now));
                        }
                    } else if let Some(id) = rest.strip_suffix("/discard") {
                        if m == "POST" && !id.is_empty() {
                            return Some(self.msg_discard_outbox(req, id, now));
                        }
                    } else if m == "GET" && !rest.is_empty() && rest != "retry-all-failed" && !rest.contains('/') {
                        return Some(self.msg_get_outbox_item(req, rest, now));
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    // ── #71 Secure Message Gateway Config & Hardened Webhook ─────────────────

    fn msg_get_config(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let sec = &self.phase6.webhook_secret;
        let fp = if sec.is_empty() {
            String::new()
        } else {
            hex_encode(&sha256(sec.as_bytes()))[..12].to_owned()
        };
        let cfg = &self.messaging_ops.config;
        HttpResponse::json(
            "200 OK",
            json!({
                "desktop_only": true,
                "android_enabled": false,
                "gateway_label": brand::MESSAGING_GATEWAY_LABEL,
                "webhook_signature_header": WEBHOOK_SIGNATURE_HEADER,
                "openwa_signature_header": OPENWA_SIGNATURE_HEADER,
                "provider_mode": cfg.provider_mode,
                "openwa_session_id": cfg.openwa_session_id,
                "openwa_api_key_env": cfg.openwa_api_key_env,
                "openwa_api_key_present": std::env::var(&cfg.openwa_api_key_env).is_ok_and(|k| !k.trim().is_empty()),
                "manager_alert_chat_id": cfg.manager_alert_chat_id,
                "live_menu_sync": cfg.live_menu_sync,
                "auto_create_order": cfg.auto_create_order,
                "secret_configured": sec.len() >= 16,
                "secret_len": sec.len(),
                "secret_sha256_prefix": fp,
                "sidecar_url": cfg.sidecar_url.clone().or_else(|| self.cfg.messaging_gateway_url.clone()),
                "enforce_allowlist": cfg.enforce_allowlist,
                "allowlist_senders": cfg.allowlist_senders,
                "opted_out_count": self.phase6.pacer.opted_out.len(),
                "quiet_hours_enabled": cfg.quiet_hours_enabled,
                "quiet_hours_start_ist": cfg.quiet_hours_start_ist,
                "quiet_hours_end_ist": cfg.quiet_hours_end_ist,
                "in_quiet_hours_now": cfg.quiet_hours_enabled && is_ist_quiet_hour(now, cfg.quiet_hours_start_ist, cfg.quiet_hours_end_ist),
                "nightly_pnl_recipient": cfg.nightly_pnl_recipient,
                "last_nightly_pnl_date": cfg.last_nightly_pnl_date,
                "last_nightly_pnl_unix": cfg.last_nightly_pnl_unix,
                "pacing": {
                    "min_gap_secs": self.phase6.pacer.min_gap_secs,
                    "warmup_day": self.phase6.pacer.warmup_day,
                    "daily_cap": self.phase6.pacer.daily_cap(),
                    "sent_today": self.phase6.pacer.sent_today,
                },
                "processed_events_count": self.messaging_ops.processed_event_ids.len(),
                "outbox_count": self.messaging_ops.outbox.len(),
            }),
        )
    }

    fn msg_patch_config(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        if let Some(raw_url) = v.get("sidecar_url") {
            if raw_url.is_null() {
                self.messaging_ops.config.sidecar_url = None;
            } else if let Some(s) = raw_url.as_str() {
                match validate_sidecar_url(s) {
                    Ok(ok_url) => self.messaging_ops.config.sidecar_url = Some(ok_url),
                    Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
                }
            }
        }
        if let Some(mode) = v.get("provider_mode").and_then(Value::as_str) {
            let m = mode.trim().to_ascii_lowercase();
            if m != "dry_run" && m != "openwa" {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PROVIDER_MODE" }));
            }
            self.messaging_ops.config.provider_mode = m;
        }
        if let Some(sid) = v.get("openwa_session_id").and_then(Value::as_str) {
            let s = sid.trim();
            if s.is_empty() || s.len() > 64 || s.chars().any(|c| c.is_control() || c == '/') {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_OPENWA_SESSION_ID" }));
            }
            self.messaging_ops.config.openwa_session_id = s.to_owned();
        }
        if let Some(env_name) = v.get("openwa_api_key_env").and_then(Value::as_str) {
            let e = env_name.trim();
            if e.is_empty() || !e.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ENV_VAR_NAME" }));
            }
            self.messaging_ops.config.openwa_api_key_env = e.to_owned();
        }
        if let Some(mc) = v.get("manager_alert_chat_id") {
            if mc.is_null() {
                self.messaging_ops.config.manager_alert_chat_id = None;
            } else if let Some(s) = mc.as_str() {
                match format_whatsapp_chat_id(s) {
                    Ok(jid) => self.messaging_ops.config.manager_alert_chat_id = Some(jid),
                    Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
                }
            }
        }
        if let Some(b) = v.get("live_menu_sync").and_then(Value::as_bool) {
            self.messaging_ops.config.live_menu_sync = b;
        }
        if let Some(b) = v.get("auto_create_order").and_then(Value::as_bool) {
            self.messaging_ops.config.auto_create_order = b;
        }
        if let Some(b) = v.get("enforce_allowlist").and_then(Value::as_bool) {
            self.messaging_ops.config.enforce_allowlist = b;
        }
        if let Some(arr) = v.get("allowlist_senders").and_then(Value::as_array) {
            let mut clean = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str() {
                    if let Ok(ok) = sanitize_phone_or_id(s) {
                        if !clean.contains(&ok) {
                            clean.push(ok);
                        }
                    }
                }
            }
            self.messaging_ops.config.allowlist_senders = clean;
        }
        if let Some(b) = v.get("quiet_hours_enabled").and_then(Value::as_bool) {
            self.messaging_ops.config.quiet_hours_enabled = b;
        }
        if let Some(h) = v.get("quiet_hours_start_ist").and_then(Value::as_u64) {
            self.messaging_ops.config.quiet_hours_start_ist = (h % 24) as u8;
        }
        if let Some(h) = v.get("quiet_hours_end_ist").and_then(Value::as_u64) {
            self.messaging_ops.config.quiet_hours_end_ist = (h % 24) as u8;
        }
        if let Some(g) = v.get("min_gap_secs").and_then(Value::as_u64) {
            self.phase6.pacer.min_gap_secs = g.clamp(1, 300);
        }
        if let Some(w) = v.get("warmup_day").and_then(Value::as_u64) {
            self.phase6.pacer.warmup_day = (w as u32).clamp(1, 30);
        }
        if let Some(r) = v.get("nightly_pnl_recipient") {
            if r.is_null() {
                self.messaging_ops.config.nightly_pnl_recipient = None;
            } else if let Some(s) = r.as_str() {
                match sanitize_phone_or_id(s) {
                    Ok(ok) => self.messaging_ops.config.nightly_pnl_recipient = Some(ok),
                    Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
                }
            }
        }
        if let Some(add) = v.get("opt_out_add").and_then(Value::as_str) {
            if let Ok(ok) = sanitize_phone_or_id(add) {
                self.phase6.pacer.opted_out.insert(ok);
            }
        }
        if let Some(rem) = v.get("opt_out_remove").and_then(Value::as_str) {
            self.phase6.pacer.opted_out.remove(rem.trim());
        }
        self.log_audit(&sess.user_id, "messaging.config_update", "gateway", "*", now, "updated");
        self.msg_get_config(req, now)
    }

    pub(crate) fn build_openwa_client_for(&self, session_id: &str) -> Result<OpenWaClient, &'static str> {
        let cfg = &self.messaging_ops.config;
        let url = cfg
            .sidecar_url
            .clone()
            .or_else(|| self.cfg.messaging_gateway_url.clone())
            .ok_or("OPENWA_URL_NOT_CONFIGURED")?;
        let key = std::env::var(&cfg.openwa_api_key_env)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .ok_or("OPENWA_API_KEY_NOT_SET")?;
        OpenWaClient::new(&url, session_id, &key)
    }

    pub(crate) fn build_openwa_client(&self) -> Result<OpenWaClient, &'static str> {
        self.build_openwa_client_for(&self.messaging_ops.config.openwa_session_id)
    }

    pub(crate) fn send_text_via_gateway(
        &mut self,
        recipient: &str,
        text: &str,
        idem_key: &str,
    ) -> Result<String, String> {
        if self.messaging_ops.config.provider_mode == "openwa" {
            let client = self.build_openwa_client().map_err(str::to_owned)?;
            return client.send_text_idempotent(recipient, text, Some(idem_key));
        }
        self.phase6.provider.send_text(recipient, text)
    }

    pub(crate) fn send_pdf_via_gateway(
        &mut self,
        recipient: &str,
        tracking: &str,
        pdf_bytes: &[u8],
        idem_key: &str,
    ) -> Result<String, String> {
        if self.messaging_ops.config.provider_mode == "openwa" {
            let client = self.build_openwa_client().map_err(str::to_owned)?;
            let b64 = bhojantra_messaging::encode_base64(pdf_bytes);
            let fname = format!("{tracking}.pdf");
            let caption = format!("Tax Invoice {tracking} from {}. Thank you!", self.tools.settings.business_name);
            return client.send_document_idempotent(recipient, &fname, "application/pdf", &b64, &caption, Some(idem_key));
        }
        send_pdf_bill(&mut self.phase6.provider, recipient, tracking, pdf_bytes)
    }

    fn sync_fsm_menu_from_tools(&mut self, outlet_filter: Option<&str>) -> usize {
        let mut items: Vec<_> = self
            .tools
            .menu_items
            .values()
            .filter(|m| m.available)
            .filter(|m| outlet_filter.map_or(true, |o| m.outlet_id == o))
            .collect();
        items.sort_by(|a, b| a.name.cmp(&b.name));
        let mapped: Vec<ChatMenuItem> = items
            .into_iter()
            .take(12)
            .enumerate()
            .map(|(i, m)| ChatMenuItem {
                index: i + 1,
                name: m.name.clone(),
                price_paise: m.price_paise,
                gst_bps: m.tax_bps,
            })
            .collect();
        let n = mapped.len();
        if n > 0 {
            self.phase6.fsm.menu = mapped;
        }
        n
    }

    fn msg_bot_sync_menu(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let oid = body.get("outlet_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let count = self.sync_fsm_menu_from_tools(oid);
        self.log_audit(&sess.user_id, "messaging.bot_sync_menu", oid.unwrap_or("*"), oid.unwrap_or("*"), now, &format!("items={count}"));
        HttpResponse::json("200 OK", json!({ "synced_items": count, "menu": self.phase6.fsm.menu }))
    }

    fn msg_notify_order(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let order_id = v.get("order_id").and_then(Value::as_str).unwrap_or("").trim();
        let event = v.get("event").and_then(Value::as_str).unwrap_or("ready").trim().to_ascii_lowercase();
        let Some(ord) = self.orders.get(order_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &ord.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let default_phone = ord.customer_phone.clone().unwrap_or_default();
        let recipient = v.get("recipient").and_then(Value::as_str).unwrap_or(&default_phone).trim().to_owned();
        if recipient.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "RECIPIENT_REQUIRED" }));
        }
        if let Err(code) = self.phase6.pacer.check_and_record(&recipient, now) {
            let st = if code == "RECIPIENT_OPTED_OUT" { "403 Forbidden" } else { "429 Too Many Requests" };
            return HttpResponse::json(st, json!({ "error": code }));
        }
        let ref_no = ord.invoice_no.clone().unwrap_or_else(|| ord.id.clone());
        let outlet_name = self.outlets.get(&ord.outlet_id).map(|o| o.name.as_str()).unwrap_or(&ord.outlet_id);
        let msg = match event.as_str() {
            "accepted" => format!("BHOJANTRA: Order {ref_no} accepted at {outlet_name}. Preparing now!"),
            "dispatched" => format!("BHOJANTRA: Order {ref_no} from {outlet_name} is out for delivery."),
            "paid" => format!("BHOJANTRA: Payment received for Order {ref_no}. Total: INR {}. Thank you!", format_paise_inr_exact(ord.pricing.grand_total_paise)),
            _ => bhojantra_messaging::format_kds_ready_alert(&ref_no, outlet_name),
        };
        let idem = format!("ord-notify:{order_id}:{event}:{recipient}");
        match self.send_text_via_gateway(&recipient, &msg, &idem) {
            Ok(mid) => {
                self.log_audit(&sess.user_id, "messaging.notify_order", &ref_no, &ord.outlet_id, now, &event);
                HttpResponse::json("200 OK", json!({ "message_id": mid, "event": event, "order_id": order_id, "text": msg }))
            }
            Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
        }
    }

    fn msg_openwa_list_sessions(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let live_sessions = if self.messaging_ops.config.provider_mode == "openwa" {
            self.build_openwa_client()
                .ok()
                .and_then(|c| c.list_sessions().ok())
        } else {
            None
        };
        HttpResponse::json(
            "200 OK",
            json!({
                "provider_mode": self.messaging_ops.config.provider_mode,
                "active_session_id": self.messaging_ops.config.openwa_session_id,
                "accounts": self.messaging_ops.whatsapp_accounts,
                "live_openwa_sessions": live_sessions,
            }),
        )
    }

    fn msg_openwa_add_session(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let raw_name = v.get("session_name").or_else(|| v.get("name")).and_then(Value::as_str).unwrap_or("");
        let session_name = match validate_openwa_session_name(raw_name) {
            Ok(s) => s,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        if self.messaging_ops.whatsapp_accounts.iter().any(|a| a.session_name.eq_ignore_ascii_case(&session_name)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "SESSION_NAME_EXISTS" }));
        }
        let display_label = v
            .get("display_label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&session_name)
            .chars()
            .take(80)
            .collect::<String>();
        let phone_digits = match v.get("phone_number").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => match normalize_pairing_phone(p) {
                Ok(d) => d,
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            },
            None => String::new(),
        };
        let outlet_id = v
            .get("outlet_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("out-main")
            .to_owned();
        if !self.outlets.contains_key(&outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let set_default = v.get("set_default").and_then(Value::as_bool).unwrap_or(false)
            || self.messaging_ops.whatsapp_accounts.is_empty();
        let mode = self.messaging_ops.config.provider_mode.clone();

        let (remote_id, remote_status) = if mode == "openwa" {
            let client = match self.build_openwa_client_for(&session_name) {
                Ok(c) => c,
                Err(e) => return HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
            };
            match client.create_session(&session_name) {
                Ok(resp) => {
                    let rid = resp.get("id").and_then(Value::as_str).unwrap_or(&session_name).to_owned();
                    let rst = resp.get("status").and_then(Value::as_str).unwrap_or("pending_pair").to_owned();
                    (rid, rst)
                }
                Err(e) => return HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
            }
        } else {
            (session_name.clone(), "pending_pair".to_owned())
        };

        if set_default {
            for a in &mut self.messaging_ops.whatsapp_accounts {
                a.is_default = false;
            }
            self.messaging_ops.config.openwa_session_id = remote_id.clone();
        }
        let rec = WhatsAppAccountRecord {
            id: remote_id.clone(),
            session_name: session_name.clone(),
            display_label,
            phone_digits,
            outlet_id: outlet_id.clone(),
            status: remote_status,
            pairing_code: None,
            is_default: set_default,
            mode,
            created_unix: now,
            updated_unix: now,
        };
        self.messaging_ops.whatsapp_accounts.push(rec.clone());
        self.log_audit(&sess.user_id, "messaging.openwa_add_account", &session_name, &outlet_id, now, &remote_id);
        HttpResponse::json("201 Created", json!({ "account": rec, "active_session_id": self.messaging_ops.config.openwa_session_id }))
    }

    fn find_wa_account_idx(&self, id_or_name: &str) -> Option<usize> {
        self.messaging_ops
            .whatsapp_accounts
            .iter()
            .position(|a| a.id == id_or_name || a.session_name == id_or_name)
    }

    fn msg_openwa_session_start(&mut self, req: &HttpRequest, id_or_name: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Some(idx) = self.find_wa_account_idx(id_or_name) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "WHATSAPP_ACCOUNT_NOT_FOUND" }));
        };
        let target_id = self.messaging_ops.whatsapp_accounts[idx].id.clone();
        let mode = self.messaging_ops.config.provider_mode.clone();
        let status_out = if mode == "openwa" {
            match self.build_openwa_client_for(&target_id).map_err(str::to_owned).and_then(|c| c.start_session()) {
                Ok(v) => v.get("status").and_then(Value::as_str).unwrap_or("qr_ready").to_owned(),
                Err(e) => return HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
            }
        } else {
            "qr_ready".to_owned()
        };
        let rec = &mut self.messaging_ops.whatsapp_accounts[idx];
        rec.status = status_out;
        rec.updated_unix = now;
        let snapshot = rec.clone();
        self.log_audit(&sess.user_id, "messaging.openwa_start", &snapshot.session_name, &snapshot.outlet_id, now, &snapshot.status);
        HttpResponse::json("200 OK", json!({ "account": snapshot }))
    }

    fn msg_openwa_session_stop(&mut self, req: &HttpRequest, id_or_name: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Some(idx) = self.find_wa_account_idx(id_or_name) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "WHATSAPP_ACCOUNT_NOT_FOUND" }));
        };
        let target_id = self.messaging_ops.whatsapp_accounts[idx].id.clone();
        if self.messaging_ops.config.provider_mode == "openwa" {
            if let Err(e) = self.build_openwa_client_for(&target_id).map_err(str::to_owned).and_then(|c| c.stop_session()) {
                return HttpResponse::json("502 Bad Gateway", json!({ "error": e }));
            }
        }
        let rec = &mut self.messaging_ops.whatsapp_accounts[idx];
        rec.status = "stopped".to_owned();
        rec.updated_unix = now;
        let snapshot = rec.clone();
        self.log_audit(&sess.user_id, "messaging.openwa_stop", &snapshot.session_name, &snapshot.outlet_id, now, "stopped");
        HttpResponse::json("200 OK", json!({ "account": snapshot }))
    }

    fn msg_openwa_session_logout(&mut self, req: &HttpRequest, id_or_name: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Some(idx) = self.find_wa_account_idx(id_or_name) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "WHATSAPP_ACCOUNT_NOT_FOUND" }));
        };
        let target_id = self.messaging_ops.whatsapp_accounts[idx].id.clone();
        if self.messaging_ops.config.provider_mode == "openwa" {
            if let Err(e) = self.build_openwa_client_for(&target_id).map_err(str::to_owned).and_then(|c| c.logout_session()) {
                return HttpResponse::json("502 Bad Gateway", json!({ "error": e }));
            }
        }
        let rec = &mut self.messaging_ops.whatsapp_accounts[idx];
        rec.status = "logged_out".to_owned();
        rec.pairing_code = None;
        rec.updated_unix = now;
        let snapshot = rec.clone();
        self.log_audit(&sess.user_id, "messaging.openwa_logout", &snapshot.session_name, &snapshot.outlet_id, now, "logged_out");
        HttpResponse::json("200 OK", json!({ "account": snapshot }))
    }

    fn msg_openwa_session_qr(&self, req: &HttpRequest, id_or_name: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Some(idx) = self.find_wa_account_idx(id_or_name) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "WHATSAPP_ACCOUNT_NOT_FOUND" }));
        };
        let rec = &self.messaging_ops.whatsapp_accounts[idx];
        if self.messaging_ops.config.provider_mode != "openwa" {
            return HttpResponse::json(
                "200 OK",
                json!({
                    "provider_mode": "dry_run",
                    "session_id": rec.id,
                    "qr_available": false,
                    "message": "Switch provider_mode to openwa with a running OpenWA container on 127.0.0.1:2785 to fetch a live QR code."
                }),
            );
        }
        match self.build_openwa_client_for(&rec.id).map_err(str::to_owned).and_then(|c| c.get_session_qr()) {
            Ok(data) => HttpResponse::json("200 OK", json!({ "provider_mode": "openwa", "session_id": rec.id, "qr": data })),
            Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
        }
    }

    fn msg_openwa_session_pairing_code(&mut self, req: &HttpRequest, id_or_name: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Some(idx) = self.find_wa_account_idx(id_or_name) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "WHATSAPP_ACCOUNT_NOT_FOUND" }));
        };
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let fallback_phone = self.messaging_ops.whatsapp_accounts[idx].phone_digits.clone();
        let raw_phone = body.get("phone_number").and_then(Value::as_str).unwrap_or(&fallback_phone);
        let phone = match normalize_pairing_phone(raw_phone) {
            Ok(d) => d,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let target_id = self.messaging_ops.whatsapp_accounts[idx].id.clone();
        if self.messaging_ops.config.provider_mode != "openwa" {
            return HttpResponse::json(
                "409 Conflict",
                json!({
                    "error": "OPENWA_NOT_LIVE",
                    "message": "Enable provider_mode=openwa and start the OpenWA sidecar to request a real 8-character WhatsApp pairing code."
                }),
            );
        }
        match self.build_openwa_client_for(&target_id).map_err(str::to_owned).and_then(|c| c.request_pairing_code(&phone)) {
            Ok(data) => {
                let code = data.get("pairingCode").and_then(Value::as_str).map(str::to_owned);
                let rec = &mut self.messaging_ops.whatsapp_accounts[idx];
                rec.phone_digits = phone;
                rec.pairing_code = code.clone();
                rec.status = "pairing_code".to_owned();
                rec.updated_unix = now;
                let snapshot = rec.clone();
                self.log_audit(&sess.user_id, "messaging.openwa_pairing_code", &snapshot.session_name, &snapshot.outlet_id, now, "requested");
                HttpResponse::json("200 OK", json!({ "account": snapshot, "pairing_code": code }))
            }
            Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
        }
    }

    fn msg_openwa_session_set_default(&mut self, req: &HttpRequest, id_or_name: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Some(idx) = self.find_wa_account_idx(id_or_name) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "WHATSAPP_ACCOUNT_NOT_FOUND" }));
        };
        let target_id = self.messaging_ops.whatsapp_accounts[idx].id.clone();
        for (i, a) in self.messaging_ops.whatsapp_accounts.iter_mut().enumerate() {
            a.is_default = i == idx;
            if i == idx { a.updated_unix = now; }
        }
        self.messaging_ops.config.openwa_session_id = target_id.clone();
        let snapshot = self.messaging_ops.whatsapp_accounts[idx].clone();
        self.log_audit(&sess.user_id, "messaging.openwa_set_default", &snapshot.session_name, &snapshot.outlet_id, now, &target_id);
        HttpResponse::json("200 OK", json!({ "account": snapshot, "active_session_id": target_id }))
    }

    fn msg_openwa_delete_session(&mut self, req: &HttpRequest, id_or_name: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Some(idx) = self.find_wa_account_idx(id_or_name) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "WHATSAPP_ACCOUNT_NOT_FOUND" }));
        };
        let removed = self.messaging_ops.whatsapp_accounts[idx].clone();
        if self.messaging_ops.config.provider_mode == "openwa" {
            if let Err(e) = self.build_openwa_client_for(&removed.id).map_err(str::to_owned).and_then(|c| c.delete_session()) {
                return HttpResponse::json("502 Bad Gateway", json!({ "error": e }));
            }
        }
        self.messaging_ops.whatsapp_accounts.remove(idx);
        if removed.is_default {
            if let Some(first) = self.messaging_ops.whatsapp_accounts.first_mut() {
                first.is_default = true;
                self.messaging_ops.config.openwa_session_id = first.id.clone();
            }
        }
        self.log_audit(&sess.user_id, "messaging.openwa_delete_account", &removed.session_name, &removed.outlet_id, now, &removed.id);
        HttpResponse::json("200 OK", json!({ "deleted": removed.id, "remaining": self.messaging_ops.whatsapp_accounts.len() }))
    }

    fn msg_openwa_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        if self.messaging_ops.config.provider_mode != "openwa" {
            return HttpResponse::json("200 OK", json!({ "provider_mode": "dry_run", "status": "DRY_RUN_ACTIVE" }));
        }
        match self.build_openwa_client().map_err(str::to_owned).and_then(|c| c.get_session_status()) {
            Ok(data) => HttpResponse::json("200 OK", json!({ "provider_mode": "openwa", "session": data })),
            Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
        }
    }

    fn msg_openwa_start(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        match self.build_openwa_client().map_err(str::to_owned).and_then(|c| c.start_session()) {
            Ok(data) => {
                self.log_audit(&sess.user_id, "messaging.openwa_start", &self.messaging_ops.config.openwa_session_id.clone(), "*", now, "started");
                HttpResponse::json("200 OK", json!({ "session": data }))
            }
            Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
        }
    }

    fn msg_openwa_qr(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        match self.build_openwa_client().map_err(str::to_owned).and_then(|c| c.get_session_qr()) {
            Ok(data) => HttpResponse::json("200 OK", json!({ "qr": data })),
            Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
        }
    }

    fn msg_openwa_check_contact(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let number = query_param(req, "number").unwrap_or("");
        match self.build_openwa_client().map_err(str::to_owned).and_then(|c| c.check_contact(number)) {
            Ok(data) => HttpResponse::json("200 OK", json!({ "contact": data })),
            Err(e) => {
                let st = if e == "INVALID_PHONE_NUMBER" { "422 Unprocessable Entity" } else { "502 Bad Gateway" };
                HttpResponse::json(st, json!({ "error": e }))
            }
        }
    }

    fn msg_openwa_send_location(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let recipient = v.get("recipient").and_then(Value::as_str).unwrap_or("");
        let lat = v.get("latitude").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let lng = v.get("longitude").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let desc = v.get("description").and_then(Value::as_str);
        let addr = v.get("address").and_then(Value::as_str);
        if let Err(code) = self.phase6.pacer.check_and_record(recipient, now) {
            let st = if code == "RECIPIENT_OPTED_OUT" { "403 Forbidden" } else { "429 Too Many Requests" };
            return HttpResponse::json(st, json!({ "error": code }));
        }
        let idem = format!("loc:{recipient}:{now}");
        let res = if self.messaging_ops.config.provider_mode == "openwa" {
            self.build_openwa_client().map_err(str::to_owned).and_then(|c| c.send_location(recipient, lat, lng, desc, addr, Some(&idem)))
        } else {
            self.phase6.provider.send_text(recipient, &format!("Location: {lat},{lng} {}", desc.unwrap_or("")))
        };
        match res {
            Ok(mid) => {
                self.log_audit(&sess.user_id, "messaging.send_location", recipient, "*", now, &mid);
                HttpResponse::json("200 OK", json!({ "message_id": mid }))
            }
            Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
        }
    }

    fn msg_openwa_send_poll(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let recipient = v.get("recipient").and_then(Value::as_str).unwrap_or("");
        let name = v.get("name").and_then(Value::as_str).unwrap_or("");
        let opts: Vec<String> = v.get("options").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let multi = v.get("allow_multiple").and_then(Value::as_bool).unwrap_or(false);
        if let Err(code) = self.phase6.pacer.check_and_record(recipient, now) {
            let st = if code == "RECIPIENT_OPTED_OUT" { "403 Forbidden" } else { "429 Too Many Requests" };
            return HttpResponse::json(st, json!({ "error": code }));
        }
        let idem = format!("poll:{recipient}:{now}");
        let res = if self.messaging_ops.config.provider_mode == "openwa" {
            self.build_openwa_client().map_err(str::to_owned).and_then(|c| c.send_poll(recipient, name, &opts, multi, Some(&idem)))
        } else {
            self.phase6.provider.send_text(recipient, &format!("Poll: {name} [{}]", opts.join(" | ")))
        };
        match res {
            Ok(mid) => {
                self.log_audit(&sess.user_id, "messaging.send_poll", recipient, "*", now, &mid);
                HttpResponse::json("200 OK", json!({ "message_id": mid }))
            }
            Err(e) => {
                let st = if e.starts_with("INVALID_POLL") { "422 Unprocessable Entity" } else { "502 Bad Gateway" };
                HttpResponse::json(st, json!({ "error": e }))
            }
        }
    }

    fn msg_webhook_secure(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let openwa_sig = req.header(OPENWA_SIGNATURE_HEADER);
        let is_openwa_signed = openwa_sig.is_some();
        if is_openwa_signed {
            if !verify_openwa_signature(&self.phase6.webhook_secret, &req.body, openwa_sig.unwrap_or("")) {
                return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_OPENWA_HMAC" }));
            }
        } else {
            let sig = req.header(WEBHOOK_SIGNATURE_HEADER).unwrap_or("");
            if !verify_gateway_webhook(&self.phase6.webhook_secret, &req.body, sig) {
                return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_GATEWAY_HMAC" }));
            }
        }
        // Optional replay-window timestamp enforcement (±300s when provided)
        if let Some(ts_s) = req.header("x-gateway-timestamp") {
            let Ok(ts) = ts_s.trim().parse::<u64>() else {
                return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_WEBHOOK_TIMESTAMP" }));
            };
            if now.abs_diff(ts) > 300 {
                return HttpResponse::json("401 Unauthorized", json!({ "error": "STALE_WEBHOOK_TIMESTAMP" }));
            }
        }

        let (sender, text, idem_opt, event_name) = if is_openwa_signed {
            let ev = match parse_openwa_webhook(&req.body) {
                Ok(e) => e,
                Err(e) => return HttpResponse::json("400 Bad Request", json!({ "error": e })),
            };
            if ev.event != "message.received" {
                return HttpResponse::json("200 OK", json!({ "ignored_event": ev.event, "session_id": ev.session_id }));
            }
            if ev.from_me {
                return HttpResponse::json("200 OK", json!({ "ignored_from_me": true }));
            }
            let s = ev.sender.unwrap_or_default();
            if s.is_empty() || s.len() > 80 || s.chars().any(char::is_control) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SENDER" }));
            }
            (s, ev.text.unwrap_or_default(), ev.idempotency_key, ev.event)
        } else {
            let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
                return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
            };
            let s = v.get("from").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            if s.is_empty() || s.len() > 64 || s.chars().any(char::is_control) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SENDER" }));
            }
            let t = v.get("text").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            let idem = v.get("idempotency_key").and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(str::to_owned);
            (s, t, idem, "message.received".to_owned())
        };

        // Idempotency deduplication with FIFO eviction (never clears the full replay window!)
        if let Some(ref idem) = idem_opt {
            if self.messaging_ops.processed_event_ids.contains(idem) {
                return HttpResponse::json("200 OK", json!({ "duplicate": true, "idempotency_key": idem }));
            }
            if self.messaging_ops.processed_event_order.len() >= MAX_PROCESSED_EVENTS {
                let oldest = self.messaging_ops.processed_event_order.remove(0);
                self.messaging_ops.processed_event_ids.remove(&oldest);
            }
            self.messaging_ops.processed_event_order.push(idem.to_owned());
            self.messaging_ops.processed_event_ids.insert(idem.to_owned());
        }

        if self.messaging_ops.config.enforce_allowlist
            && !self.messaging_ops.config.allowlist_senders.iter().any(|s| s == &sender)
        {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SENDER_NOT_ALLOWLISTED" }));
        }

        self.messaging_ops.record_message(&sender, "inbound", &sender, &text, now);

        let upper = text.to_ascii_uppercase();
        if upper == "STOP" || upper == "UNSUBSCRIBE" {
            self.phase6.pacer.opted_out.insert(sender.clone());
            let reply = "You have been opted out of BHOJANTRA messages. Reply START to resume.";
            self.messaging_ops.record_message(&sender, "bot", "bot", reply, now);
            return HttpResponse::json("200 OK", json!({ "event": event_name, "reply": reply, "opted_out": true, "handoff_opened": false }));
        }
        if upper == "START" && self.phase6.pacer.opted_out.remove(&sender) {
            let reply = "Welcome back to BHOJANTRA alerts. Reply MENU to order.";
            self.messaging_ops.record_message(&sender, "bot", "bot", reply, now);
            return HttpResponse::json("200 OK", json!({ "event": event_name, "reply": reply, "opted_out": false, "handoff_opened": false }));
        }
        if let Some(ref_q) = upper.strip_prefix("STATUS ").map(str::trim).filter(|s| !s.is_empty()) {
            let found = self.orders.values().find(|o| {
                o.id.eq_ignore_ascii_case(ref_q)
                    || o.invoice_no.as_deref().is_some_and(|inv| inv.eq_ignore_ascii_case(ref_q))
            });
            let reply = if let Some(o) = found {
                format!(
                    "Order {} | Status: {:?} | Bill: {:?} | Total: INR {}",
                    o.invoice_no.as_deref().unwrap_or(&o.id),
                    o.lifecycle.kot,
                    o.lifecycle.billing,
                    format_paise_inr_exact(o.pricing.grand_total_paise)
                )
            } else {
                format!("Order '{ref_q}' was not found. Reply MENU to order or AGENT for help.")
            };
            self.messaging_ops.record_message(&sender, "bot", "bot", &reply, now);
            return HttpResponse::json("200 OK", json!({ "event": event_name, "reply": reply, "handoff_opened": false }));
        }
        if let Some(ref_q) = upper.strip_prefix("BILL ").map(str::trim).filter(|s| !s.is_empty()) {
            let found_id = self.orders.values().find(|o| {
                o.id.eq_ignore_ascii_case(ref_q)
                    || o.invoice_no.as_deref().is_some_and(|inv| inv.eq_ignore_ascii_case(ref_q))
            }).map(|o| o.id.clone());
            if let Some(oid) = found_id {
                if let Ok((_, tracking, pdf_bytes, _)) = self.render_order_invoice_pdf(&oid, false) {
                    let idem = format!("wa-bill:{oid}:{sender}");
                    match self.send_pdf_via_gateway(&sender, &tracking, &pdf_bytes, &idem) {
                        Ok(mid) => {
                            let reply = format!("Sent Tax Invoice {tracking} PDF (ref {mid}).");
                            self.messaging_ops.record_message(&sender, "bot", "bot", &reply, now);
                            return HttpResponse::json("200 OK", json!({ "event": event_name, "reply": reply, "pdf_message_id": mid, "invoice_no": tracking, "handoff_opened": false }));
                        }
                        Err(e) => {
                            let reply = format!("Could not deliver PDF bill right now ({e}). Staff notified.");
                            self.messaging_ops.record_message(&sender, "bot", "bot", &reply, now);
                            return HttpResponse::json("200 OK", json!({ "event": event_name, "reply": reply, "handoff_opened": false }));
                        }
                    }
                }
            }
            let reply = format!("Bill '{ref_q}' was not found. Reply MENU to order or AGENT for help.");
            self.messaging_ops.record_message(&sender, "bot", "bot", &reply, now);
            return HttpResponse::json("200 OK", json!({ "event": event_name, "reply": reply, "handoff_opened": false }));
        }
        if upper == "REORDER" {
            let sender_digits: String = sender.chars().filter(|c| c.is_ascii_digit()).collect();
            let last_ord = self.orders.values().rev().find(|o| {
                matches!(o.lifecycle.billing, BillingState::Paid)
                    && o.customer_phone.as_deref().is_some_and(|p| {
                        let pd: String = p.chars().filter(|c| c.is_ascii_digit()).collect();
                        !sender_digits.is_empty() && pd.ends_with(&sender_digits[sender_digits.len().saturating_sub(10)..])
                    })
            });
            let reply = if let Some(o) = last_ord {
                let summary: Vec<String> = o.items.iter().map(|it| format!("{}x {}", it.qty, it.item_name)).collect();
                format!(
                    "Last order ({}): {} — INR {}. Reply MENU to place a fresh order or AGENT to confirm repeat.",
                    o.invoice_no.as_deref().unwrap_or(&o.id),
                    summary.join(", "),
                    format_paise_inr_exact(o.pricing.grand_total_paise)
                )
            } else {
                "No previous paid order found for this number. Reply MENU to browse!".to_owned()
            };
            self.messaging_ops.record_message(&sender, "bot", "bot", &reply, now);
            return HttpResponse::json("200 OK", json!({ "event": event_name, "reply": reply, "handoff_opened": false }));
        }

        // If already in human takeover mode, pause automated FSM replies and update ticket.
        if self.messaging_ops.conversations.get(&sender).is_some_and(|c| c.mode == "human") {
            let tid = self.phase6.handoff.open_ticket(&sender, &text, now);
            if let Some(conv) = self.messaging_ops.conversations.get_mut(&sender) {
                conv.handoff_ticket_id = Some(tid);
            }
            return HttpResponse::json(
                "200 OK",
                json!({ "reply": Value::Null, "bot_paused": true, "handoff_opened": false, "handoff_ticket_id": tid }),
            );
        }

        if self.messaging_ops.config.live_menu_sync && (upper == "HI" || upper == "HELLO" || upper == "MENU") {
            self.sync_fsm_menu_from_tools(None);
        }

        let prev_session = self.phase6.fsm.sessions.get(&sender).cloned();
        let (mut reply, open_handoff) = self.phase6.fsm.handle_message(&sender, &text);
        let mut created_order_id = None;
        if self.messaging_ops.config.auto_create_order
            && upper == "CONFIRM"
            && prev_session.as_ref().is_some_and(|s| s.step == BookingStep::AwaitingConfirm)
        {
            if let Some(sess_snap) = prev_session {
                if let Some(menu_item) = sess_snap.item_idx.and_then(|idx| self.phase6.fsm.menu.iter().find(|m| m.index == idx).cloned()) {
                    let line_qty = sess_snap.qty.max(1);
                    if let Ok(pricing) = compute_order_pricing_paise(&PricingInput {
                        lines: vec![PricingLineInput {
                            unit_price_paise: menu_item.price_paise,
                            modifiers_paise: vec![],
                            qty: line_qty,
                            discount_bps: 0,
                            discount_flat_paise: 0,
                            tax_bps: menu_item.gst_bps,
                            tax_inclusive: false,
                        }],
                        order_discount_bps: 0,
                        order_discount_flat_paise: 0,
                        delivery_fee_paise: 0,
                        packaging_fee_paise: 0,
                        voluntary_service_charge_paise: 0,
                        inter_state_igst: false,
                        round_to_rupee: false,
                        payment_legs_paise: vec![],
                    }) {
                        let outlet_id = self.outlets.keys().next().cloned().unwrap_or_else(|| "out-main".to_owned());
                        let outlet_code = self.outlets.get(&outlet_id).map(|o| o.code.clone()).unwrap_or_else(|| "MAIN".to_owned());
                        let cutoff = self.outlets.get(&outlet_id).map(|o| o.day_cutoff_minutes).unwrap_or(DEFAULT_DAY_CUTOFF_MINUTES);
                        let dt_utc = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
                        let biz_date = business_date_ist(dt_utc, cutoff).format("%Y-%m-%d").to_string();
                        let oid = new_uuid_v7();
                        let ord = StoredOrder {
                            id: oid.clone(),
                            temp_offline_id: None,
                            outlet_id: outlet_id.clone(),
                            outlet_code,
                            business_date: biz_date,
                            invoice_no: None,
                            lifecycle: OrderLifecycle::default(),
                            pricing: pricing.clone(),
                            items: vec![OrderLineDto {
                                item_name: menu_item.name.clone(),
                                station: "main".to_owned(),
                                notes: format!("chat:{}", sess_snap.order_type.clone().unwrap_or_else(|| "TAKEAWAY".to_owned())),
                                unit_price_paise: menu_item.price_paise,
                                modifiers_paise: vec![],
                                qty: line_qty,
                                discount_bps: 0,
                                discount_flat_paise: 0,
                                tax_bps: menu_item.gst_bps,
                                tax_inclusive: false,
                            }],
                            customer_phone: Some(sender.clone()),
                            payment_method: "pay_at_outlet".to_owned(),
                            void_reason: None,
                            created_unix: now,
                        };
                        self.orders.insert(oid.clone(), ord);
                        self.log_audit("messaging-bot", "messaging.wa_order_create", &oid, &outlet_id, now, &sender);
                        created_order_id = Some(oid.clone());
                        reply = format!(
                            "Order {oid} created ({}x {}). Pay at outlet: INR {}. Reply STATUS {oid} anytime.",
                            line_qty,
                            menu_item.name,
                            format_paise_inr_exact(pricing.grand_total_paise)
                        );
                    }
                }
            }
        }
        let mut ticket_id = None;
        if open_handoff {
            let tid = self.phase6.handoff.open_ticket(&sender, &text, now);
            ticket_id = Some(tid);
            if let Some(conv) = self.messaging_ops.conversations.get_mut(&sender) {
                conv.mode = "human".to_owned();
                conv.handoff_ticket_id = Some(tid);
            }
        }
        self.messaging_ops.record_message(&sender, "bot", "bot", &reply, now);
        HttpResponse::json(
            "200 OK",
            json!({
                "event": event_name,
                "reply": reply,
                "created_order_id": created_order_id,
                "handoff_opened": open_handoff,
                "handoff_ticket_id": ticket_id,
            }),
        )
    }

    // ── #72 Chat Booking Conversations & Human Handover ──────────────────────

    fn msg_list_conversations(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let mode_f = query_param(req, "mode");
        let list: Vec<Value> = self.messaging_ops.conversations.values()
            .filter(|c| mode_f.map_or(true, |m| c.mode.eq_ignore_ascii_case(m)))
            .map(|c| {
                let step = self.phase6.fsm.sessions.get(&c.sender).map(|s| s.step).unwrap_or(BookingStep::Idle);
                json!({
                    "sender": c.sender,
                    "mode": c.mode,
                    "booking_step": step,
                    "assigned_to": c.assigned_to,
                    "handoff_ticket_id": c.handoff_ticket_id,
                    "last_message": c.last_message,
                    "updated_unix": c.updated_unix,
                    "messages_count": c.messages.len(),
                    "messages": c.messages,
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "conversations": list }))
    }

    fn msg_get_conversation(&self, req: &HttpRequest, sender: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(c) = self.messaging_ops.conversations.get(sender) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CONVERSATION_NOT_FOUND" }));
        };
        let step = self.phase6.fsm.sessions.get(&c.sender).map(|s| s.step).unwrap_or(BookingStep::Idle);
        HttpResponse::json("200 OK", json!({
            "conversation": c,
            "booking_step": step,
        }))
    }

    fn msg_list_handoff_tickets(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let res_f = query_param(req, "resolved");
        let tickets: Vec<_> = self.phase6.handoff.tickets.iter()
            .filter(|t| match res_f {
                Some("true") | Some("1") => t.resolved,
                Some("false") | Some("0") => !t.resolved,
                _ => true,
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": tickets.len(), "tickets": tickets }))
    }

    fn msg_bills_history(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "order_id");
        let items: Vec<_> = self.messaging_ops.outbox.iter()
            .filter(|x| x.kind == "pdf_bill")
            .filter(|x| x.outlet_id == "*" || bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &x.outlet_id, &self.rbac_policy))
            .filter(|x| oid.map_or(true, |id| x.order_id.as_deref() == Some(id)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": items.len(), "bills": items }))
    }

    fn msg_handover(&mut self, req: &HttpRequest, sender: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let note = v.get("note").and_then(Value::as_str).unwrap_or("Manual handover to team").trim();
        let assign_to = v.get("assigned_to").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| sess.user_id.clone());
        let tid = self.phase6.handoff.open_ticket(sender, note, now);
        if let Some(t) = self.phase6.handoff.tickets.iter_mut().find(|x| x.id == tid) {
            t.assigned_to = Some(assign_to.clone());
        }
        let s = self.phase6.fsm.sessions.entry(sender.to_owned()).or_default();
        s.step = BookingStep::HumanHandoff;
        let conv = self.messaging_ops.conversations.entry(sender.to_owned()).or_insert_with(|| ConversationRecord {
            sender: sender.to_owned(),
            mode: "human".to_owned(),
            assigned_to: Some(assign_to.clone()),
            handoff_ticket_id: Some(tid),
            last_message: note.to_owned(),
            updated_unix: now,
            messages: Vec::new(),
        });
        conv.mode = "human".to_owned();
        conv.assigned_to = Some(assign_to.clone());
        conv.handoff_ticket_id = Some(tid);
        conv.updated_unix = now;
        self.log_audit(&sess.user_id, "messaging.handover", sender, "*", now, &assign_to);
        HttpResponse::json("200 OK", json!({ "sender": sender, "mode": "human", "assigned_to": assign_to, "handoff_ticket_id": tid }))
    }

    fn msg_resume_bot(&mut self, req: &HttpRequest, sender: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let mut resolved = false;
        if let Some(conv) = self.messaging_ops.conversations.get_mut(sender) {
            if let Some(tid) = conv.handoff_ticket_id.take() {
                resolved = self.phase6.handoff.resolve_ticket(tid);
            }
            conv.mode = "bot".to_owned();
            conv.assigned_to = None;
            conv.updated_unix = now;
        }
        if let Some(s) = self.phase6.fsm.sessions.get_mut(sender) {
            s.step = BookingStep::Idle;
        }
        self.log_audit(&sess.user_id, "messaging.resume_bot", sender, "*", now, "bot_resumed");
        HttpResponse::json("200 OK", json!({ "sender": sender, "mode": "bot", "ticket_resolved": resolved }))
    }

    fn msg_resolve_handoff(&mut self, req: &HttpRequest, ticket_id: u64, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(sender) = self.phase6.handoff.tickets.iter().find(|t| t.id == ticket_id).map(|t| t.sender.clone()) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "HANDOFF_TICKET_NOT_FOUND" }));
        };
        self.phase6.handoff.resolve_ticket(ticket_id);
        let resume = serde_json::from_slice::<Value>(&req.body)
            .ok()
            .and_then(|v| v.get("resume_bot").and_then(Value::as_bool))
            .unwrap_or(true);
        if resume {
            if let Some(conv) = self.messaging_ops.conversations.get_mut(&sender) {
                conv.mode = "bot".to_owned();
                conv.assigned_to = None;
                conv.handoff_ticket_id = None;
                conv.updated_unix = now;
            }
            if let Some(s) = self.phase6.fsm.sessions.get_mut(&sender) {
                s.step = BookingStep::Idle;
            }
        }
        self.log_audit(&sess.user_id, "messaging.handoff_resolve", &ticket_id.to_string(), "*", now, &sender);
        HttpResponse::json("200 OK", json!({ "ticket_id": ticket_id, "sender": sender, "resolved": true, "bot_resumed": resume }))
    }

    fn msg_agent_reply(&mut self, req: &HttpRequest, sender: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let recipient = match sanitize_phone_or_id(sender) {
            Ok(r) => r,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let text = v.get("text").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        if text.is_empty() || text.len() > 1_024 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_REPLY_TEXT" }));
        }
        if let Err(code) = self.phase6.pacer.check_and_record(&recipient, now) {
            let st = if code == "RECIPIENT_OPTED_OUT" { "403 Forbidden" } else { "429 Too Many Requests" };
            return HttpResponse::json(st, json!({ "error": code }));
        }
        let sim_fail = !self.cfg.production_mode && v.get("simulate_failure").and_then(Value::as_bool).unwrap_or(false);
        let idem = format!("reply:{recipient}:{now}:{}", hex_encode(&sha256(text.as_bytes()))[..8].to_owned());
        let sha = hex_encode(&sha256(text.as_bytes()));
        let mut item = MessagingOutboxItem {
            id: format!("MSG-{}", new_uuid_v7().to_ascii_uppercase()),
            idempotency_key: idem,
            kind: "reply".to_owned(),
            outlet_id: "*".to_owned(),
            recipient: recipient.clone(),
            reference: recipient.clone(),
            payload_text: text.clone(),
            order_id: None,
            duplicate_stamp: false,
            status: "queued".to_owned(),
            attempts: 1,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            next_retry_unix: now,
            last_attempt_unix: Some(now),
            alert_triggered: false,
            last_error: None,
            provider_message_id: None,
            payload_sha256: sha,
            created_unix: now,
        };
        let res = if sim_fail {
            Err("simulated_gateway_timeout".to_owned())
        } else {
            self.send_text_via_gateway(&recipient, &text, &item.idempotency_key)
        };
        match res {
            Ok(mid) => {
                item.status = "sent".to_owned();
                item.provider_message_id = Some(mid.clone());
                self.messaging_ops.record_message(&recipient, "human", &sess.user_id, &text, now);
                self.messaging_ops.push_outbox(item.clone());
                self.log_audit(&sess.user_id, "messaging.agent_reply", &recipient, "*", now, &mid);
                HttpResponse::json("200 OK", json!({ "message_id": mid, "outbox_item": item }))
            }
            Err(e) => {
                item.status = "failed".to_owned();
                item.last_error = Some(e.clone());
                item.next_retry_unix = now + RETRY_BACKOFF_SECS[0];
                self.messaging_ops.push_outbox(item.clone());
                HttpResponse::json("502 Bad Gateway", json!({ "error": e, "outbox_item": item }))
            }
        }
    }

    // ── #73 Send Real Order PDF Bill via Messaging Gateway ───────────────────

    fn render_order_invoice_pdf(&self, order_id: &str, duplicate: bool) -> Result<(String, String, Vec<u8>, bool), &'static str> {
        let o = self.orders.get(order_id).ok_or("ORDER_NOT_FOUND")?;
        let stamp = match o.lifecycle.billing {
            BillingState::Paid => if duplicate { InvoiceStamp::Duplicate } else { InvoiceStamp::Paid },
            BillingState::Voided => InvoiceStamp::Void,
            _ => InvoiceStamp::None,
        };
        let tracking = o.invoice_no.clone().unwrap_or_else(|| o.id.clone());
        let mut summary_rows = vec![
            ("Taxable".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.taxable_paise))),
        ];
        if o.pricing.discount_paise > 0 {
            summary_rows.push(("Discount".to_owned(), format!("-₹{}", format_paise_inr_exact(o.pricing.discount_paise))));
        }
        if o.pricing.cgst_paise > 0 {
            summary_rows.push(("CGST".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.cgst_paise))));
        }
        if o.pricing.sgst_paise > 0 {
            summary_rows.push(("SGST".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.sgst_paise))));
        }
        if o.pricing.cgst_paise == 0 && o.pricing.sgst_paise == 0 && o.pricing.total_tax_paise > 0 {
            summary_rows.push(("GST".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.total_tax_paise))));
        }
        if o.pricing.rounding_paise != 0 {
            summary_rows.push(("Round Off".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.rounding_paise))));
        }
        let inv = PdfInvoice {
            title: format!("{} TAX INVOICE", self.tools.settings.business_name),
            outlet_name: self.outlets.get(&o.outlet_id).map(|x| x.name.clone()).unwrap_or_else(|| o.outlet_id.clone()),
            gstin: Some(self.tools.settings.gstin.clone()),
            tracking: tracking.clone(),
            issued_at: o.business_date.clone(),
            customer: o.customer_phone.clone().unwrap_or_else(|| "Walk-in".to_owned()),
            lines: o.items.iter().map(|it| {
                (it.item_name.clone(), format!("{}x", it.qty), format!("₹{}", format_paise_inr_exact(it.unit_price_paise * it.qty)))
            }).collect(),
            summary_rows,
            grand_total: format!("₹{}", format_paise_inr_exact(o.pricing.grand_total_paise)),
            payment_summary: format!("{} | FSSAI: {}", o.payment_method.to_ascii_uppercase(), self.tools.settings.fssai),
            stamp,
            watermark_text: Some(brand::APP_NAME.to_owned()),
        };
        let (pdf_bytes, unicode_font) = match load_runtime_unicode_ttf() {
            Some(ttf) => match render_invoice_pdf_unicode(&inv, &ttf, &ttf) {
                Ok(b) => (b, true),
                Err(_) => (render_invoice_pdf(&inv), false),
            },
            None => (render_invoice_pdf(&inv), false),
        };
        Ok((o.outlet_id.clone(), tracking, pdf_bytes, unicode_font))
    }

    fn msg_send_order_pdf(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let order_id = v.get("order_id").and_then(Value::as_str).unwrap_or("").trim();
        let force = v.get("force").and_then(Value::as_bool).unwrap_or(false);
        let Some(ord_outlet) = self.orders.get(order_id).map(|o| o.outlet_id.clone()) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &ord_outlet, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let already_sent_any = self.messaging_ops.outbox.iter().any(|x| x.kind == "pdf_bill" && x.order_id.as_deref() == Some(order_id) && x.status == "sent");
        let duplicate = v.get("duplicate").and_then(Value::as_bool).unwrap_or(false) || (force && already_sent_any);
        let (outlet_id, tracking, pdf_bytes, unicode_font) = match self.render_order_invoice_pdf(order_id, duplicate) {
            Ok(x) => x,
            Err(e) => return HttpResponse::json("404 Not Found", json!({ "error": e })),
        };
        let default_phone = self.orders.get(order_id).and_then(|o| o.customer_phone.clone()).unwrap_or_default();
        let recipient_raw = v.get("recipient").and_then(Value::as_str).unwrap_or(&default_phone);
        let recipient = match sanitize_phone_or_id(recipient_raw) {
            Ok(r) => r,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let idem = format!("bill:{order_id}:{duplicate}:{recipient}");
        if !force {
            if let Some(prev) = self.messaging_ops.outbox.iter().find(|x| x.idempotency_key == idem && x.status == "sent") {
                return HttpResponse::json("200 OK", json!({ "duplicate_prevented": true, "outbox_item": prev }));
            }
        }
        if let Err(code) = self.phase6.pacer.check_and_record(&recipient, now) {
            let st = if code == "RECIPIENT_OPTED_OUT" { "403 Forbidden" } else { "429 Too Many Requests" };
            return HttpResponse::json(st, json!({ "error": code }));
        }
        let sha = hex_encode(&sha256(&pdf_bytes));
        let sim_fail = !self.cfg.production_mode && v.get("simulate_failure").and_then(Value::as_bool).unwrap_or(false);
        let mut item = MessagingOutboxItem {
            id: format!("MSG-{}", new_uuid_v7().to_ascii_uppercase()),
            idempotency_key: idem,
            kind: "pdf_bill".to_owned(),
            outlet_id: outlet_id.clone(),
            recipient: recipient.clone(),
            reference: tracking.clone(),
            payload_text: format!("Tax Invoice {tracking} from {}", self.tools.settings.business_name),
            order_id: Some(order_id.to_owned()),
            duplicate_stamp: duplicate,
            status: "queued".to_owned(),
            attempts: 1,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            next_retry_unix: now,
            last_attempt_unix: Some(now),
            alert_triggered: false,
            last_error: None,
            provider_message_id: None,
            payload_sha256: sha.clone(),
            created_unix: now,
        };
        let res = if sim_fail {
            Err("simulated_sidecar_offline".to_owned())
        } else {
            self.send_pdf_via_gateway(&recipient, &tracking, &pdf_bytes, &item.idempotency_key)
        };
        match res {
            Ok(mid) => {
                item.status = "sent".to_owned();
                item.provider_message_id = Some(mid.clone());
                self.messaging_ops.push_outbox(item.clone());
                self.log_audit(&sess.user_id, "messaging.send_order_pdf", &tracking, &outlet_id, now, &recipient);
                HttpResponse::json(
                    "200 OK",
                    json!({
                        "message_id": mid,
                        "invoice_no": tracking,
                        "size_bytes": pdf_bytes.len(),
                        "unicode_font": unicode_font,
                        "pdf_sha256": sha,
                        "outbox_item": item,
                    }),
                )
            }
            Err(e) => {
                item.status = "failed".to_owned();
                item.last_error = Some(e.clone());
                item.next_retry_unix = now + RETRY_BACKOFF_SECS[0];
                self.messaging_ops.push_outbox(item.clone());
                HttpResponse::json("502 Bad Gateway", json!({ "error": e, "outbox_item": item }))
            }
        }
    }

    // ── #74 Live Nightly P&L Message ─────────────────────────────────────────

    fn msg_send_nightly_pnl(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let default_rec = self.messaging_ops.config.nightly_pnl_recipient.clone().unwrap_or_default();
        let recipient_raw = v.get("recipient").and_then(Value::as_str).unwrap_or(&default_rec);
        let recipient = match sanitize_phone_or_id(recipient_raw) {
            Ok(r) => r,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let default_bdate = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string();
        let bdate = v.get("business_date").and_then(Value::as_str).map(str::trim).filter(|s| s.len() == 10).unwrap_or(&default_bdate).to_owned();
        let month_key = bdate[0..7].to_owned();
        let date_scoped = !v.get("include_all_dates").and_then(Value::as_bool).unwrap_or(false);
        let force = v.get("force").and_then(Value::as_bool).unwrap_or(false);
        let idem_key = format!("pnl:{}:{bdate}:{recipient}", outlet_id.unwrap_or("all"));
        if !force {
            if let Some(prev) = self.messaging_ops.outbox.iter().find(|x| x.idempotency_key == idem_key && x.status == "sent") {
                return HttpResponse::json("200 OK", json!({ "duplicate_prevented": true, "business_date": bdate, "outbox_item": prev }));
            }
        }
        let outlet_label = outlet_id
            .and_then(|id| self.outlets.get(id).map(|o| o.name.clone()))
            .unwrap_or_else(|| "All Outlets".to_owned());

        let (mut paid_orders, mut voids_count, mut sales_paise, mut gst_paise) = (0u32, 0u32, 0i64, 0i64);
        for o in self.orders.values() {
            if outlet_id.is_some_and(|x| o.outlet_id != x) { continue; }
            if date_scoped && o.business_date != bdate { continue; }
            match o.lifecycle.billing {
                BillingState::Paid | BillingState::PartiallyRefunded | BillingState::Refunded => {
                    paid_orders += 1;
                    sales_paise += o.pricing.taxable_paise;
                    gst_paise += o.pricing.total_tax_paise;
                }
                BillingState::Voided => voids_count += 1,
                _ => {}
            }
        }
        let refunds_paise: i64 = self.settlement_ext.refunds.iter()
            .filter(|r| outlet_id.map_or(true, |x| r.outlet_id == x))
            .filter(|r| {
                if !date_scoped { return true; }
                let rd = DateTime::<Utc>::from_timestamp(r.created_unix as i64, 0).unwrap_or_else(Utc::now);
                business_date_ist(rd, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string() == bdate
            })
            .map(|r| r.amount_paise).sum();
        let net_sales_paise = sales_paise - refunds_paise;
        let cogs_paise: i64 = self.stock_costing_ext.consumption_log.iter()
            .filter(|c| outlet_id.map_or(true, |x| c.outlet_id == x))
            .filter(|c| {
                if !date_scoped { return true; }
                let cd = DateTime::<Utc>::from_timestamp(c.ts_unix as i64, 0).unwrap_or_else(Utc::now);
                business_date_ist(cd, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string() == bdate
            })
            .map(|c| c.cogs_paise).sum();
        let cash_exp: i64 = self.cash_entries.iter()
            .filter(|c| c.direction == "out" && c.status != "rejected" && outlet_id.map_or(true, |x| c.outlet_id == x))
            .filter(|c| {
                if !date_scoped { return true; }
                let cd = DateTime::<Utc>::from_timestamp(c.created_unix as i64, 0).unwrap_or_else(Utc::now);
                business_date_ist(cd, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string() == bdate
            })
            .map(|c| c.amount_paise).sum();
        let direct_exp: i64 = self.expenses.expenses.values()
            .filter(|e| e.status == "approved" && outlet_id.map_or(true, |x| e.outlet_id == x))
            .filter(|e| !date_scoped || e.expense_date == bdate)
            .map(|e| e.sanctioned_amount_paise).sum();
        let util_exp: i64 = self.phase4.utilities.iter()
            .filter(|u| outlet_id.map_or(true, |x| u.outlet_id == x))
            .filter(|u| !date_scoped || u.business_date == bdate)
            .filter_map(|u| u.total_cost_paise().ok()).sum();
        let payroll_exp: i64 = self.tools.payroll_runs.iter()
            .filter(|r| outlet_id.map_or(true, |x| r.outlet_id == x))
            .filter(|r| !date_scoped || r.month_key == month_key)
            .map(|r| r.gross_paise).sum();
        let total_opex = cogs_paise + cash_exp + direct_exp + util_exp + payroll_exp;
        let net_paise = net_sales_paise - total_opex;

        let mut summary = format_nightly_pnl_summary(&bdate, &outlet_label, net_sales_paise, total_opex, voids_count);
        summary.push_str(&format!(
            "\nPaid Orders: {paid_orders}\nRefunds: INR {}\nCOGS: INR {}\nGST Collected: INR {}\nDirect Expenses: INR {}\nCash-Out: INR {}\nUtilities: INR {}\nPayroll: INR {}",
            format_paise_inr_exact(refunds_paise),
            format_paise_inr_exact(cogs_paise),
            format_paise_inr_exact(gst_paise),
            format_paise_inr_exact(direct_exp),
            format_paise_inr_exact(cash_exp),
            format_paise_inr_exact(util_exp),
            format_paise_inr_exact(payroll_exp),
        ));

        if let Err(code) = self.phase6.pacer.check_and_record(&recipient, now) {
            let st = if code == "RECIPIENT_OPTED_OUT" { "403 Forbidden" } else { "429 Too Many Requests" };
            return HttpResponse::json(st, json!({ "error": code }));
        }
        let sim_fail = !self.cfg.production_mode && v.get("simulate_failure").and_then(Value::as_bool).unwrap_or(false);
        let sha = hex_encode(&sha256(summary.as_bytes()));
        let mut item = MessagingOutboxItem {
            id: format!("MSG-{}", new_uuid_v7().to_ascii_uppercase()),
            idempotency_key: idem_key,
            kind: "nightly_pnl".to_owned(),
            outlet_id: outlet_id.unwrap_or("*").to_owned(),
            recipient: recipient.clone(),
            reference: format!("PNL-{bdate}"),
            payload_text: summary.clone(),
            order_id: None,
            duplicate_stamp: false,
            status: "queued".to_owned(),
            attempts: 1,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            next_retry_unix: now,
            last_attempt_unix: Some(now),
            alert_triggered: false,
            last_error: None,
            provider_message_id: None,
            payload_sha256: sha,
            created_unix: now,
        };
        let res = if sim_fail {
            Err("simulated_gateway_down".to_owned())
        } else {
            self.send_text_via_gateway(&recipient, &summary, &item.idempotency_key)
        };
        match res {
            Ok(mid) => {
                item.status = "sent".to_owned();
                item.provider_message_id = Some(mid.clone());
                self.messaging_ops.config.last_nightly_pnl_date = Some(bdate.clone());
                self.messaging_ops.config.last_nightly_pnl_unix = Some(now);
                self.messaging_ops.push_outbox(item.clone());
                self.log_audit(&sess.user_id, "messaging.nightly_pnl", &bdate, outlet_id.unwrap_or("*"), now, &recipient);
                HttpResponse::json(
                    "200 OK",
                    json!({
                        "message_id": mid,
                        "business_date": bdate,
                        "recipient": recipient,
                        "metrics": {
                            "paid_orders": paid_orders,
                            "voids_count": voids_count,
                            "revenue_paise": sales_paise,
                            "gst_paise": gst_paise,
                            "direct_expenses_paise": direct_exp,
                            "cash_expenses_paise": cash_exp,
                            "utilities_paise": util_exp,
                            "payroll_paise": payroll_exp,
                            "total_opex_paise": total_opex,
                            "net_profit_paise": net_paise,
                        },
                        "summary": summary,
                        "outbox_item": item,
                    }),
                )
            }
            Err(e) => {
                item.status = "failed".to_owned();
                item.last_error = Some(e.clone());
                item.next_retry_unix = now + RETRY_BACKOFF_SECS[0];
                self.messaging_ops.push_outbox(item.clone());
                HttpResponse::json("502 Bad Gateway", json!({ "error": e, "outbox_item": item }))
            }
        }
    }

    // ── #75 Failed Message Outbox & Backoff Retry / DLQ ──────────────────────

    fn msg_list_outbox(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let st_f = query_param(req, "status");
        let kind_f = query_param(req, "kind");
        let oid = query_param(req, "outlet_id");
        let alert_only = query_param(req, "alert_only").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let allow_item = |x: &MessagingOutboxItem| {
            (x.outlet_id == "*" || bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &x.outlet_id, &self.rbac_policy))
                && oid.map_or(true, |o| x.outlet_id == o)
        };
        let (mut queued, mut sent, mut failed, mut dead_letter, mut alerts) = (0usize, 0usize, 0usize, 0usize, 0usize);
        for x in self.messaging_ops.outbox.iter().filter(|x| allow_item(x)) {
            match x.status.as_str() {
                "queued" => queued += 1,
                "sent" => sent += 1,
                "failed" => failed += 1,
                "dead_letter" => dead_letter += 1,
                _ => {}
            }
            if x.alert_triggered && x.status != "sent" { alerts += 1; }
        }
        let items: Vec<_> = self.messaging_ops.outbox.iter()
            .filter(|x| allow_item(x))
            .filter(|x| st_f.map_or(true, |s| x.status.eq_ignore_ascii_case(s)))
            .filter(|x| kind_f.map_or(true, |k| x.kind.eq_ignore_ascii_case(k)))
            .filter(|x| !alert_only || x.alert_triggered)
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "retry_backoff_secs": RETRY_BACKOFF_SECS,
                "resend_cooldown_secs": RESEND_COOLDOWN_SECS,
                "max_resends_per_hour": MAX_RESENDS_PER_HOUR,
                "alert_after_fails": ALERT_AFTER_FAILS,
                "counts": {
                    "queued": queued,
                    "sent": sent,
                    "failed": failed,
                    "dead_letter": dead_letter,
                    "active_alerts": alerts,
                },
                "count": items.len(),
                "items": items,
            }),
        )
    }

    fn execute_retry_index(&mut self, idx: usize, now: u64, sim_fail: bool) -> Result<String, String> {
        let item = self.messaging_ops.outbox[idx].clone();
        if let Err(code) = self.phase6.pacer.check_and_record(&item.recipient, now) {
            return Err(code.to_owned());
        }
        let send_res = if sim_fail {
            Err("simulated_retry_failure".to_owned())
        } else if item.kind == "pdf_bill" {
            if let Some(ref oid) = item.order_id {
                match self.render_order_invoice_pdf(oid, item.duplicate_stamp) {
                    Ok((_, tracking, pdf_bytes, _)) => self.send_pdf_via_gateway(&item.recipient, &tracking, &pdf_bytes, &item.idempotency_key),
                    Err(e) => Err(e.to_owned()),
                }
            } else {
                self.send_text_via_gateway(&item.recipient, &item.payload_text, &item.idempotency_key)
            }
        } else {
            self.send_text_via_gateway(&item.recipient, &item.payload_text, &item.idempotency_key)
        };
        let slot = &mut self.messaging_ops.outbox[idx];
        slot.attempts = slot.attempts.saturating_add(1);
        slot.last_attempt_unix = Some(now);
        match send_res {
            Ok(mid) => {
                slot.status = "sent".to_owned();
                slot.last_error = None;
                slot.alert_triggered = false;
                slot.provider_message_id = Some(mid.clone());
                Ok(mid)
            }
            Err(e) => {
                slot.last_error = Some(e.clone());
                if slot.attempts >= ALERT_AFTER_FAILS {
                    slot.alert_triggered = true;
                }
                if slot.attempts >= slot.max_attempts {
                    slot.status = "dead_letter".to_owned();
                    slot.next_retry_unix = now;
                } else {
                    slot.status = "failed".to_owned();
                    let bi = (slot.attempts as usize).saturating_sub(1).min(RETRY_BACKOFF_SECS.len() - 1);
                    slot.next_retry_unix = now + RETRY_BACKOFF_SECS[bi];
                }
                Err(e)
            }
        }
    }

    fn msg_get_outbox_item(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(item) = self.messaging_ops.outbox.iter().find(|x| x.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTBOX_ITEM_NOT_FOUND" }));
        };
        if item.outlet_id != "*" && !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &item.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        HttpResponse::json("200 OK", json!({ "item": item }))
    }

    fn msg_discard_outbox(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Some(pos) = self.messaging_ops.outbox.iter().position(|x| x.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTBOX_ITEM_NOT_FOUND" }));
        };
        if self.messaging_ops.outbox[pos].status == "sent" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_SENT" }));
        }
        let outlet_id = self.messaging_ops.outbox[pos].outlet_id.clone();
        self.messaging_ops.outbox[pos].status = "discarded".to_owned();
        self.messaging_ops.outbox[pos].alert_triggered = false;
        let snap = self.messaging_ops.outbox[pos].clone();
        self.log_audit(&sess.user_id, "messaging.outbox_discard", id, &outlet_id, now, "discarded");
        HttpResponse::json("200 OK", json!({ "item": snap }))
    }

    fn msg_retry_item(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let force = body.get("force").and_then(Value::as_bool).unwrap_or(false) && sess.role.is_global_access();
        let sim_fail = !self.cfg.production_mode && body.get("simulate_failure").and_then(Value::as_bool).unwrap_or(false);
        let Some(idx) = self.messaging_ops.outbox.iter().position(|x| x.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTBOX_ITEM_NOT_FOUND" }));
        };
        let oid = self.messaging_ops.outbox[idx].outlet_id.clone();
        if oid != "*" && !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &oid, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let status = self.messaging_ops.outbox[idx].status.clone();
        let next_retry = self.messaging_ops.outbox[idx].next_retry_unix;
        if status == "sent" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_SENT" }));
        }
        if status == "dead_letter" && !force {
            return HttpResponse::json("409 Conflict", json!({ "error": "DEAD_LETTER_FORCE_REQUIRED" }));
        }
        if !force && now < next_retry {
            return HttpResponse::json(
                "429 Too Many Requests",
                json!({ "error": "RETRY_BACKOFF_ACTIVE", "next_retry_unix": next_retry }),
            );
        }
        if let Err(code) = self.messaging_ops.check_manual_retry_limit(id, now) {
            return HttpResponse::json("429 Too Many Requests", json!({ "error": code }));
        }
        let res = self.execute_retry_index(idx, now, sim_fail);
        let snap = self.messaging_ops.outbox[idx].clone();
        self.log_audit(&sess.user_id, "messaging.outbox_retry", id, &snap.outlet_id, now, &snap.status);
        match res {
            Ok(mid) => HttpResponse::json("200 OK", json!({ "message_id": mid, "item": snap })),
            Err(e) => {
                let st = if e == "RECIPIENT_OPTED_OUT" { "403 Forbidden" } else if e.contains("PACING") || e.contains("CAP") { "429 Too Many Requests" } else { "502 Bad Gateway" };
                HttpResponse::json(st, json!({ "error": e, "item": snap }))
            }
        }
    }

    fn msg_retry_all_failed(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let force = body.get("force").and_then(Value::as_bool).unwrap_or(false) && sess.role.is_global_access();
        let (mut attempted, mut sent, mut failed, mut skipped_backoff, mut dead_lettered) = (0usize, 0usize, 0usize, 0usize, 0usize);
        let mut cursor_now = now;
        for idx in 0..self.messaging_ops.outbox.len() {
            if self.messaging_ops.outbox[idx].status != "failed" {
                continue;
            }
            if !force && now < self.messaging_ops.outbox[idx].next_retry_unix {
                skipped_backoff += 1;
                continue;
            }
            attempted += 1;
            match self.execute_retry_index(idx, cursor_now, false) {
                Ok(_) => {
                    sent += 1;
                    // Respect pacer gap sequentially when draining multiple messages.
                    cursor_now = cursor_now.saturating_add(self.phase6.pacer.min_gap_secs);
                }
                Err(_) => {
                    if self.messaging_ops.outbox[idx].status == "dead_letter" {
                        dead_lettered += 1;
                    } else {
                        failed += 1;
                    }
                }
            }
        }
        self.log_audit(&sess.user_id, "messaging.outbox_retry_all", "batch", "*", now, &format!("attempted={attempted},sent={sent},failed={failed}"));
        HttpResponse::json(
            "200 OK",
            json!({
                "attempted": attempted,
                "sent": sent,
                "failed": failed,
                "skipped_backoff": skipped_backoff,
                "dead_lettered": dead_lettered,
            }),
        )
    }

    fn msg_openwa_setup_probe(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        match bhojantra_messaging::setup::probe_whatsapp_environment() {
            Ok(probe) => HttpResponse::json("200 OK", json!({ "ok": true, "probe": probe })),
            Err(err) => HttpResponse::json("503 Service Unavailable", json!({ "ok": false, "error": "PROBE_UNAVAILABLE", "message": err })),
        }
    }

    fn msg_openwa_setup_plan(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let mode = serde_json::from_slice::<Value>(&req.body)
            .ok()
            .and_then(|v| v.get("mode").and_then(Value::as_str).map(bhojantra_messaging::setup::SetupMode::from_str_lossy))
            .unwrap_or(bhojantra_messaging::setup::SetupMode::Docker);
        match bhojantra_messaging::setup::build_whatsapp_setup_plan(mode) {
            Ok(plan) => HttpResponse::json("200 OK", json!({ "ok": true, "plan": plan })),
            Err(err) => HttpResponse::json("503 Service Unavailable", json!({ "ok": false, "error": "PLAN_UNAVAILABLE", "message": err })),
        }
    }

    fn msg_openwa_setup_run(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let mode = v
            .get("mode")
            .and_then(Value::as_str)
            .map(bhojantra_messaging::setup::SetupMode::from_str_lossy)
            .unwrap_or(bhojantra_messaging::setup::SetupMode::Docker);
        let dry_run = v.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
        let confirm = v.get("confirm").and_then(Value::as_bool).unwrap_or(false);
        if !dry_run && !confirm {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({
                    "error": "CONFIRMATION_REQUIRED",
                    "message": "Pass confirm=true after reviewing the setup plan to execute install/start commands."
                }),
            );
        }
        match self.messaging_ops.setup_runner.start(mode, dry_run, confirm) {
            Ok(()) => {
                self.log_audit(
                    &sess.user_id,
                    "messaging.openwa_setup_run",
                    mode.as_arg(),
                    "*",
                    now,
                    if dry_run { "dry_run" } else { "execute" },
                );
                HttpResponse::json("202 Accepted", json!({ "ok": true, "status": self.messaging_ops.setup_runner.snapshot() }))
            }
            Err(err) => HttpResponse::json("409 Conflict", json!({ "ok": false, "error": "SETUP_START_FAILED", "message": err })),
        }
    }

    fn msg_openwa_setup_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        HttpResponse::json("200 OK", json!({ "ok": true, "status": self.messaging_ops.setup_runner.snapshot() }))
    }

    fn msg_openwa_setup_cancel(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let cancelled = self.messaging_ops.setup_runner.cancel();
        HttpResponse::json("200 OK", json!({ "ok": cancelled }))
    }
}
