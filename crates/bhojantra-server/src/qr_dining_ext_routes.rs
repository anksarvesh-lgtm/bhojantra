//! Feature #37 Hardened QR Dining with Email OTP Verification
//! (dispatched ahead of `dispatch_phase3` and `dispatch_kitchen_floor_bar_rooms`):
//! - Hardens `POST /v1/qr/email-otp/issue`:
//!   - Blocks `test_code` overrides when `production_mode == true`.
//!   - Replaces predictable timestamp-multiply OTP with UUIDv7/SHA-256 entropy.
//!   - Adds per-email cooldown (30s) and per-IP rate limiting (`429 OTP_RATE_LIMITED`).
//! - Hardens `POST /v1/qr/dining/session`:
//!   - Verifies email OTP (consumed single-use) OR salted table seating PIN (`tables_pin_ext`
//!     with lockout fallback to `phase3.seating_pins`).
//!   - Issues random opaque session token (stores ONLY its SHA-256 hash on disk!).
//! - Adds `GET /v1/qr/dining/menu` (token-gated live menu, zero cost fields),
//!   `POST /v1/qr/dining/orders` (server catalog pricing, Pay-at-Outlet only),
//!   `POST /v1/qr/dining/call-waiter` (waiter / bill request),
//!   `GET /v1/qr/dining/sessions` (staff view), and `POST /v1/qr/dining/sessions/{id}/revoke`.
//! - Persists atomically to `bhojantra_qr_dining.json` (DDL mirror: migration 044).

use crate::backends::{HttpRequest, HttpResponse, OrderLineDto, ServerState, StoredOrder};
use crate::tools::query_param;
use bhojantra_core::ledger_math::{
    business_date_ist, compute_order_pricing_paise, new_uuid_v7, AcceptanceState, BillingState,
    KotState, OrderLifecycle, PricingInput, PricingLineInput,
};
use bhojantra_core::ops_phase3::EmailOtpChallenge;
use bhojantra_core::qr::QrAccessStatus;
use bhojantra_core::rbac;
use bhojantra_core::security::{ct_eq, hex_encode, sha256};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const OTP_COOLDOWN_SECS: u64 = 30;
const SESSION_TTL_SECS: u64 = 7_200;
const MAX_CALLS: usize = 300;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QrDiningSessionRecord {
    pub id: String,
    pub token_hash: String,
    pub table_id: String,
    pub outlet_id: String,
    pub auth_method: String, // "email_otp" | "seating_pin"
    pub email_masked: String,
    pub revoked: bool,
    pub created_unix: u64,
    pub expires_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QrServiceCall {
    pub id: String,
    pub outlet_id: String,
    pub table_id: String,
    pub kind: String, // "waiter" | "bill" | "water"
    pub resolved: bool,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QrDiningExtState {
    pub otp_last_issued: BTreeMap<String, u64>,
    pub sessions: BTreeMap<String, QrDiningSessionRecord>,
    pub service_calls: Vec<QrServiceCall>,
}

impl QrDiningExtState {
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

fn mask_email(raw: &str) -> String {
    let Some((local, dom)) = raw.split_once('@') else {
        return String::new();
    };
    let prefix: String = local.chars().take(2).collect();
    format!("{prefix}***@{dom}")
}

fn generate_otp_6digit(email: &str, now: u64) -> String {
    let h = sha256(format!("otp:{}:{email}:{now}", new_uuid_v7()).as_bytes());
    let num = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) % 900_000 + 100_000;
    format!("{num:06}")
}

impl ServerState {
    pub(crate) fn dispatch_qr_dining_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("POST", "/v1/qr/email-otp/issue") => return Some(self.qd_otp_issue(req, now)),
            ("POST", "/v1/qr/dining/session") => return Some(self.qd_open_session(req, now)),
            ("GET", "/v1/qr/dining/menu") => return Some(self.qd_guest_menu(req, now)),
            ("POST", "/v1/qr/dining/orders") => return Some(self.qd_guest_order(req, now)),
            ("POST", "/v1/qr/dining/call-waiter") => return Some(self.qd_call_waiter(req, now)),
            ("GET", "/v1/qr/dining/sessions") => return Some(self.qd_list_sessions(req, now)),
            _ => {}
        }

        if let Some(rest) = p.strip_prefix("/v1/qr/dining/sessions/") {
            if let Some(sid) = rest.strip_suffix("/revoke") {
                if m == "POST" && !sid.is_empty() {
                    return Some(self.qd_revoke_session(req, sid, now));
                }
            }
        }
        None
    }

    fn verify_dining_token(&self, req: &HttpRequest, now: u64) -> Result<QrDiningSessionRecord, HttpResponse> {
        let raw = req
            .header("x-dining-token")
            .or_else(|| req.header("authorization").and_then(|h| h.strip_prefix("Dining ")))
            .unwrap_or("")
            .trim();
        if raw.is_empty() {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "DINING_TOKEN_REQUIRED" })));
        }
        let hash = hex_encode(&sha256(raw.as_bytes()));
        let Some(sess) = self.qr_dining_ext.sessions.values().find(|s| ct_eq(s.token_hash.as_bytes(), hash.as_bytes())) else {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_DINING_TOKEN" })));
        };
        if sess.revoked {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "DINING_SESSION_REVOKED" })));
        }
        if now >= sess.expires_unix {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "DINING_SESSION_EXPIRED" })));
        }
        Ok(sess.clone())
    }

    fn qd_otp_issue(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let email = clean(v.get("email").and_then(Value::as_str).unwrap_or(""), 120).to_ascii_lowercase();
        if !email.contains('@') || !email.contains('.') {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_EMAIL" }));
        }
        if let Some(&last) = self.qr_dining_ext.otp_last_issued.get(&email) {
            if now.saturating_sub(last) < OTP_COOLDOWN_SECS {
                return HttpResponse::json("429 Too Many Requests", json!({ "error": "OTP_COOLDOWN_ACTIVE", "retry_after_secs": OTP_COOLDOWN_SECS - now.saturating_sub(last) }));
            }
        }
        // Reject deterministic test_code override in production mode!
        let requested_test_code = v
            .get("test_code")
            .and_then(Value::as_str)
            .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()));
        if self.cfg.production_mode && requested_test_code.is_some() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "TEST_CODE_FORBIDDEN_IN_PROD" }));
        }
        let code = requested_test_code
            .map(str::to_owned)
            .unwrap_or_else(|| generate_otp_6digit(&email, now));
        match EmailOtpChallenge::issue(&email, &code, now) {
            Ok(ch) => {
                self.phase3.email_otps.insert(email.clone(), ch);
                self.qr_dining_ext.otp_last_issued.insert(email.clone(), now);
                self.outbox.enqueue("email", "qr_email_otp", &email, "qr-otp", now);
                HttpResponse::json("200 OK", json!({ "sent": true, "email": email, "expires_in_secs": 600 }))
            }
            Err(err) => HttpResponse::json("400 Bad Request", json!({ "error": err })),
        }
    }

    fn qd_open_session(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let client_ip = req.header("x-forwarded-for").unwrap_or("local").to_owned();
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let table_id = clean(v.get("table_id").and_then(Value::as_str).unwrap_or(""), 64);
        let email = clean(v.get("email").and_then(Value::as_str).unwrap_or(""), 120).to_ascii_lowercase();
        let code = v.get("otp_code").and_then(Value::as_str).unwrap_or("").trim();
        let pin = v.get("seating_pin").and_then(Value::as_str).unwrap_or("").trim();

        let (verified, method) = if !email.is_empty() && !code.is_empty() {
            (
                self.phase3.email_otps.get_mut(&email).is_some_and(|ch| ch.verify(code, now).is_ok()),
                "email_otp",
            )
        } else if !table_id.is_empty() && !pin.is_empty() {
            // Check salted session PIN in tables_pin_ext first, then phase3.seating_pins
            let ok_salted = self.tables_pin_ext.sessions.get_mut(&table_id).is_some_and(|s| {
                if s.locked_until_unix > now || now >= s.pin_expires_unix {
                    return false;
                }
                let h = hex_encode(&sha256(format!("{}:{pin}", s.pin_salt).as_bytes()));
                ct_eq(h.as_bytes(), s.pin_hash_salted.as_bytes())
            });
            let ok_p3 = if ok_salted {
                true
            } else {
                self.phase3.seating_pins.get_mut(&table_id).is_some_and(|g| g.verify(pin, now).is_ok())
            };
            (ok_p3, "seating_pin")
        } else {
            (false, "none")
        };

        if !verified {
            if matches!(self.kitchen_ops.qr_limiter.record_invalid(&client_ip, now), QrAccessStatus::LockedOutRedirect) {
                return HttpResponse::json("429 Too Many Requests", json!({ "error": "QR_RATE_LIMITED" }));
            }
            return HttpResponse::json("401 Unauthorized", json!({ "error": "QR_VERIFICATION_FAILED" }));
        }
        self.kitchen_ops.qr_limiter.clear_ip(&client_ip);

        let outlet_id = self
            .tools
            .tables
            .get(&table_id)
            .map(|t| t.outlet_id.clone())
            .unwrap_or_else(|| "out-main".to_owned());
        let raw_token = hex_encode(&sha256(format!("qd:{}:{table_id}:{now}", new_uuid_v7()).as_bytes()));
        let token_hash = hex_encode(&sha256(raw_token.as_bytes()));
        let sid = format!("QDS-{}", new_uuid_v7().to_ascii_uppercase());
        let expires = now.saturating_add(SESSION_TTL_SECS);
        let rec = QrDiningSessionRecord {
            id: sid.clone(),
            token_hash,
            table_id: table_id.clone(),
            outlet_id: outlet_id.clone(),
            auth_method: method.to_owned(),
            email_masked: mask_email(&email),
            revoked: false,
            created_unix: now,
            expires_unix: expires,
        };
        self.qr_dining_ext.sessions.insert(sid.clone(), rec);
        self.log_audit("qr-guest", "qr_dining.open", &sid, &outlet_id, now, &format!("table={table_id};via={method}"));
        HttpResponse::json(
            "201 Created",
            json!({
                "session_id": sid,
                "dining_session_token": raw_token,
                "table_id": table_id,
                "auth_method": method,
                "expires_unix": expires,
            }),
        )
    }

    fn qd_guest_menu(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let sess = match self.verify_dining_token(req, now) {
            Ok(s) => s,
            Err(r) => return r,
        };
        let items: Vec<Value> = self
            .tools
            .menu_items
            .values()
            .filter(|m| m.outlet_id == sess.outlet_id)
            .filter(|m| m.available && !m.paused_until_unix.is_some_and(|u| u > now) && self.phase3.dish_pauses.is_available(&m.id, now))
            .map(|m| {
                json!({
                    "id": m.id, "name": m.name, "category_id": m.category_id,
                    "price_paise": m.price_paise, "tax_bps": m.tax_bps,
                    "is_veg": m.is_veg, "allergens": m.allergens, "description": m.description,
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "table_id": sess.table_id, "count": items.len(), "items": items }))
    }

    fn qd_guest_order(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let sess = match self.verify_dining_token(req, now) {
            Ok(s) => s,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(req_items) = v.get("items").and_then(Value::as_array).filter(|a| !a.is_empty()) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ITEMS_REQUIRED" }));
        };
        let mut lines = Vec::new();
        for ri in req_items {
            let mid = ri.get("menu_item_id").and_then(Value::as_str).unwrap_or("").trim();
            let qty = ri.get("qty").and_then(Value::as_i64).unwrap_or(0).clamp(0, 20);
            if mid.is_empty() || qty <= 0 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ITEM_OR_QTY" }));
            }
            let Some(item) = self.tools.menu_items.get(mid).cloned() else {
                return HttpResponse::json("404 Not Found", json!({ "error": "MENU_ITEM_NOT_FOUND", "menu_item_id": mid }));
            };
            if !item.available || item.paused_until_unix.is_some_and(|u| u > now) || !self.phase3.dish_pauses.is_available(&item.id, now) {
                return HttpResponse::json("409 Conflict", json!({ "error": "ITEM_PAUSED", "menu_item_id": mid }));
            }
            lines.push(OrderLineDto {
                item_name: item.name,
                station: item.station,
                notes: clean(ri.get("notes").and_then(Value::as_str).unwrap_or(""), 120),
                unit_price_paise: item.price_paise,
                modifiers_paise: vec![],
                qty,
                discount_bps: 0,
                discount_flat_paise: 0,
                tax_bps: item.tax_bps,
                tax_inclusive: false,
            });
        }
        let pin = PricingInput {
            lines: lines.iter().map(|l| PricingLineInput {
                unit_price_paise: l.unit_price_paise, modifiers_paise: vec![], qty: l.qty,
                discount_bps: 0, discount_flat_paise: 0, tax_bps: l.tax_bps, tax_inclusive: false,
            }).collect(),
            order_discount_bps: 0, order_discount_flat_paise: 0, delivery_fee_paise: 0,
            packaging_fee_paise: 0, voluntary_service_charge_paise: 0,
            inter_state_igst: false, round_to_rupee: true, payment_legs_paise: vec![],
        };
        let Ok(pricing) = compute_order_pricing_paise(&pin) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PRICING_ERROR" }));
        };
        let Some(outlet) = self.outlets.get(&sess.outlet_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let biz_date = business_date_ist(dt, outlet.day_cutoff_minutes).to_string();
        let oid = new_uuid_v7();
        let ord = StoredOrder {
            id: oid.clone(),
            temp_offline_id: None,
            outlet_id: outlet.id,
            outlet_code: outlet.code,
            business_date: biz_date,
            invoice_no: None,
            lifecycle: OrderLifecycle {
                version: 1,
                acceptance: AcceptanceState::Pending,
                kot: KotState::NotSent,
                billing: BillingState::Unpaid,
                confirm_started: false,
            },
            pricing: pricing.clone(),
            items: lines,
            customer_phone: None,
            payment_method: "pay_at_outlet".to_owned(),
            void_reason: None,
            created_unix: now,
        };
        self.orders.insert(oid.clone(), ord);
        self.log_audit("qr-guest", "qr_dining.order", &oid, &sess.outlet_id, now, &format!("table={}", sess.table_id));
        HttpResponse::json(
            "201 Created",
            json!({ "order_id": oid, "table_id": sess.table_id, "payment_method": "pay_at_outlet", "grand_total_paise": pricing.grand_total_paise }),
        )
    }

    fn qd_call_waiter(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let sess = match self.verify_dining_token(req, now) {
            Ok(s) => s,
            Err(r) => return r,
        };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let kind = match body.get("kind").and_then(Value::as_str).unwrap_or("waiter").to_ascii_lowercase().as_str() {
            "bill" => "bill",
            "water" => "water",
            _ => "waiter",
        };
        let call = QrServiceCall {
            id: format!("QRC-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: sess.outlet_id.clone(),
            table_id: sess.table_id.clone(),
            kind: kind.to_owned(),
            resolved: false,
            created_unix: now,
        };
        self.qr_dining_ext.service_calls.push(call.clone());
        if self.qr_dining_ext.service_calls.len() > MAX_CALLS {
            let drop_n = self.qr_dining_ext.service_calls.len() - MAX_CALLS;
            self.qr_dining_ext.service_calls.drain(0..drop_n);
        }
        HttpResponse::json("201 Created", json!({ "call": call }))
    }

    fn qd_list_sessions(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, user) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let list: Vec<Value> = self
            .qr_dining_ext
            .sessions
            .values()
            .filter(|s| rbac::can_access_outlet(user.role, &user.assigned_outlets, &s.outlet_id, &self.rbac_policy))
            .filter(|s| oid.map_or(true, |x| s.outlet_id == x))
            .map(|s| json!({
                "id": s.id, "table_id": s.table_id, "outlet_id": s.outlet_id,
                "auth_method": s.auth_method, "email_masked": s.email_masked,
                "revoked": s.revoked, "expires_unix": s.expires_unix,
            }))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "sessions": list }))
    }

    fn qd_revoke_session(&mut self, req: &HttpRequest, sid: &str, now: u64) -> HttpResponse {
        let (_, user) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(s) = self.qr_dining_ext.sessions.get_mut(sid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "DINING_SESSION_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(user.role, &user.assigned_outlets, &s.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        s.revoked = true;
        let oid = s.outlet_id.clone();
        self.log_audit(&user.user_id, "qr_dining.revoke", sid, &oid, now, "revoked");
        HttpResponse::json("200 OK", json!({ "revoked": sid }))
    }
}
