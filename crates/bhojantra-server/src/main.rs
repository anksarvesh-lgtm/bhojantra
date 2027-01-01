//! Clean-room BHOJANTRA HTTP API server foundation (zero external server code).
//! Serves all 17 backend domain modules over multi-threaded HTTP/1.1 with
//! dedicated secret enforcement, origin checks, security headers, correlation IDs,
//! bounded body reading, and comprehensive unit tests.
//!
//! Note: Backup archives use **AES-256-GCM** AEAD encryption with the dedicated
//! `BHOJANTRA_BACKUP_ENC_KEY` paired with HMAC-SHA256 manifest verification.
//! Runtime state persists atomically to `BHOJANTRA_DATA_DIR/bhojantra_tools_db.json`;
//! SQL DDL migrations `001`+`002` are ready for external MariaDB/MySQL deployment.

mod accounts_franchise_routes;
mod aggregator_ext_routes;
mod assets_ext_routes;
mod audit_log_routes;
mod auth;
mod backends;
mod backup;
mod backup_ops_routes;
mod bar_ml_ext_routes;
mod billing_orders_routes;
mod cash_franchise_einvoice_ext_routes;
mod config;
mod counters_dayclose_ext_routes;
mod coupons_promos_ext_routes;
mod course_watchdog_ext_routes;
mod customers_ext_routes;
mod dashboard_live_routes;
mod double_entry_ext_routes;
mod dpdp_routes;
mod excel_io_routes;
mod expense_reports_routes;
mod face_and_suite_routes;
mod finance_ops_ext_routes;
mod founder_tools_ext_routes;
mod micro_llm_routes;
mod services_hub_routes;
mod staff_portals_ext_routes;
mod gst_reports_routes;
mod guest_rooms_ext_routes;
mod hr_lifecycle_ext_routes;
mod hr_ops_routes;
mod hr_staff_ext_routes;
mod ingredients_ext_routes;
mod integrations_ext_routes;
mod kds_display_ext_routes;
mod kitchen_floor_bar_rooms_routes;
mod kot_tickets_ext_routes;
mod menu_categories_routes;
mod menu_items_routes;
mod menu_rules_routes;
#[cfg(not(target_os = "android"))]
mod messaging_ops_routes;
mod modifiers_routes;
mod offline_sync_ext_routes;
mod ops_inbox_tasks_outlets_ext_routes;
mod order_cancel_ext_routes;
mod order_pricing_ext_routes;
mod order_stages_ext_routes;
mod outbox;
mod outlet_attendance_qr_routes;
mod pause_allergens_ext_routes;
mod period_locks_ext_routes;
mod pay_at_outlet_policy_routes;
mod phase3_routes;
mod phase4_routes;
mod phase5_routes;
#[cfg(not(target_os = "android"))]
mod phase6_routes;
mod phase7_routes;
mod pickup_points_ext_routes;
mod pnl_ext_routes;
mod po_grn_ext_routes;
mod print_qr_routes;
mod printers_pdf_qr_ext_routes;
mod qr_dining_ext_routes;
mod reorder_reconcile_ext_routes;
mod settings_print_ext_routes;
mod reservations_ext_routes;
mod safe_csv_routes;
mod sales_reports_routes;
mod settlement_ledger_ext_routes;
mod signed_links_routes;
mod smart_suggestions_routes;
mod stock_alerts_ext_routes;
mod stock_costing_ext_routes;
mod stock_suppliers_routes;
mod stock_transfers_ext_routes;
mod suppliers_ext_routes;
mod table_ops_ext_routes;
mod tables_pin_ext_routes;
mod ui_manifest_ext_routes;
mod utilities_ext_routes;
mod tax_rules_ext_routes;
mod tools;

use backends::{HttpRequest, HttpResponse, ServerState};
use bhojantra_core::brand;
use config::ServerConfig;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_IMPORT_BODY_BYTES: usize = 7 * 1024 * 1024;

fn parse_http_request(stream: &mut TcpStream) -> Result<Option<HttpRequest>, &'static str> {
    let mut raw = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let header_end;
    loop {
        let n = match stream.read(&mut chunk) {
            Ok(0) => return Ok(None),
            Ok(n) => n,
            Err(_) => return Ok(None),
        };
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if raw.len() > MAX_HEADER_BYTES {
            return Err("HEADER_TOO_LARGE");
        }
    }

    let header_str = String::from_utf8_lossy(&raw[..header_end - 4]);
    let mut lines = header_str.lines();
    let req_line = lines.next().unwrap_or_default();
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_owned(), q.to_owned()),
        None => (raw_target.to_owned(), String::new()),
    };

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let max_body = if path.starts_with("/v1/imports/") {
        MAX_IMPORT_BODY_BYTES
    } else {
        MAX_BODY_BYTES
    };
    if content_len > max_body {
        return Err("BODY_TOO_LARGE");
    }

    let mut body = raw[header_end..].to_vec();
    while body.len() < content_len {
        let n = match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => return Err("BODY_READ_FAILED"),
        };
        body.extend_from_slice(&chunk[..n]);
        if body.len() > max_body {
            return Err("BODY_TOO_LARGE");
        }
    }
    body.truncate(content_len);

    Ok(Some(HttpRequest {
        method,
        path,
        query,
        headers,
        body,
    }))
}

fn write_http_response(stream: &mut TcpStream, method: &str, corr_id: &str, resp: &HttpResponse) {
    let payload: &[u8] = resp
        .raw_body
        .as_deref()
        .unwrap_or_else(|| resp.body.as_bytes());
    let has_content_type = resp
        .extra_headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    let ct_line = if has_content_type {
        ""
    } else {
        "Content-Type: application/json; charset=utf-8\r\n"
    };
    let mut out = format!(
        "HTTP/1.1 {}\r\n\
         {ct_line}\
         Content-Length: {}\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Correlation-Id: {}\r\n",
        resp.status,
        payload.len(),
        corr_id
    );
    for (k, v) in &resp.extra_headers {
        out.push_str(k);
        out.push_str(": ");
        out.push_str(v);
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");
    let _ = stream.write_all(out.as_bytes());
    if method != "HEAD" {
        let _ = stream.write_all(payload);
    }
    let _ = stream.flush();
}

fn handle_client(mut stream: TcpStream, state: Arc<Mutex<ServerState>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let req = match parse_http_request(&mut stream) {
        Ok(Some(r)) => r,
        Ok(None) => return,
        Err(code) => {
            let status = if code == "BODY_TOO_LARGE" {
                "413 Payload Too Large"
            } else {
                "400 Bad Request"
            };
            let resp = HttpResponse::json(status, serde_json::json!({ "error": code }));
            write_http_response(&mut stream, "GET", "req-err", &resp);
            return;
        }
    };
    let corr_id = req
        .header("x-correlation-id")
        .filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
        .map(str::to_owned)
        .unwrap_or_else(bhojantra_core::ledger_math::new_uuid_v7);

    let resp = match state.lock() {
        Ok(mut guard) => guard.dispatch(&req),
        Err(_) => HttpResponse::json(
            "500 Internal Server Error",
            serde_json::json!({ "error": "STATE_LOCK_POISONED" }),
        ),
    };
    write_http_response(&mut stream, &req.method, &corr_id, &resp);
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = ServerConfig::from_env().map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let bind_addr = cfg.bind_addr.clone();
    let state = Arc::new(Mutex::new(ServerState::seeded(cfg)));
    let listener = TcpListener::bind(&bind_addr)?;
    eprintln!(
        "{} server v{} listening on http://{} ({} modules)",
        brand::APP_NAME,
        brand::APP_VERSION,
        bind_addr,
        backends::BACKEND_MODULES.len()
    );
    for stream in listener.incoming().flatten() {
        let shared = Arc::clone(&state);
        thread::spawn(move || handle_client(stream, shared));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use auth::AuthStore;
    use backup::{redact_backup_json, sign_backup_manifest, validate_restore_payload, REDACTED_COLUMNS, SKIPPED_COLUMNS};
    use bhojantra_core::api_contract::menu_cache_key;
    use bhojantra_core::ledger_math::MAX_BACKUP_RESTORE_BYTES;
    use bhojantra_core::security::{issue_attendance_qr, totp_code_at};
    use outbox::RETRY_BACKOFF_SECS;
    use serde_json::{json, Value};

    const NOW: u64 = 1_798_600_000;

    fn mk_req(method: &str, path: &str, headers: &[(&str, &str)], body: Value) -> HttpRequest {
        let mut h = HashMap::new();
        for (k, v) in headers {
            h.insert(k.to_ascii_lowercase(), (*v).to_owned());
        }
        HttpRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            query: String::new(),
            headers: h,
            body: if body.is_null() { Vec::new() } else { body.to_string().into_bytes() },
        }
    }

    fn seeded_state() -> ServerState {
        ServerState::seeded(ServerConfig::dev_default())
    }

    fn login_founder(st: &mut ServerState) -> String {
        let req = mk_req(
            "POST",
            "/v1/auth/login-id",
            &[("Origin", "http://127.0.0.1:8080")],
            json!({ "login_id": "founder01", "password": "ChangeMe!2026" }),
        );
        let resp = st.dispatch_at(&req, NOW);
        assert_eq!(resp.status, "200 OK");
        assert!(resp.extra_headers.iter().any(|(k, v)| k == "Set-Cookie" && v.contains("HttpOnly") && v.contains("Secure")));
        let v: Value = serde_json::from_str(&resp.body).unwrap();
        v["token"].as_str().unwrap().to_owned()
    }

    #[test]
    fn health_brand_and_modules_routes() {
        let mut st = seeded_state();
        let r = st.dispatch_at(&mk_req("GET", "/health", &[], Value::Null), NOW);
        assert_eq!(r.status, "200 OK");
        assert!(r.body.contains("\"BHOJANTRA\""));

        let b = st.dispatch_at(&mk_req("GET", "/api/v1/brand", &[], Value::Null), NOW);
        assert!(b.body.contains("com.bhojantra.app") && b.body.contains("com.bhojantra.macos"));
        assert!(b.body.contains("Campus wali coffee") && b.body.contains("Bhojanantra app by Agrigence") && b.body.contains("info@agrigence.in"));

        let m = st.dispatch_at(&mk_req("GET", "/v1/modules", &[], Value::Null), NOW);
        assert_eq!(m.status, "200 OK");
        assert!(m.body.contains("\"count\":17"));
        assert!(m.body.contains("\"payroll_v2\""));
    }

    #[test]
    fn secret_validation_rejects_short_and_duplicate_keys() {
        let mut cfg = ServerConfig::dev_default();
        assert!(cfg.validate_secrets().is_ok());

        cfg.csrf_secret = "too-short".into();
        assert!(cfg.validate_secrets().is_err());

        cfg.csrf_secret = cfg.session_secret.clone();
        assert!(cfg.validate_secrets().is_err());
    }

    #[test]
    fn pbkdf2_login_origin_check_lockout_and_2fa() {
        // Real RFC 2898 PBKDF2 sanity check
        let derived = auth::pbkdf2_hmac_sha256(b"pass", b"salt", 10);
        let hex = bhojantra_core::security::hex_encode(&derived);
        assert!(auth::verify_pbkdf2_password("pass", b"salt", &hex, 10));
        assert!(!auth::verify_pbkdf2_password("wrong", b"salt", &hex, 10));

        let mut st = seeded_state();
        // Disallowed origin MUST fail with 403
        let bad_orig = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/auth/login-id",
                &[("Origin", "https://evil.example")],
                json!({ "login_id": "founder01", "password": "ChangeMe!2026" }),
            ),
            NOW,
        );
        assert_eq!(bad_orig.status, "403 Forbidden");

        // 5 bad attempts -> 15m lock
        for _ in 0..5 {
            let r = st.dispatch_at(
                &mk_req(
                    "POST",
                    "/v1/auth/login-id",
                    &[("Origin", "http://127.0.0.1:8080")],
                    json!({ "login_id": "biller01", "password": "wrong" }),
                ),
                NOW,
            );
            assert_eq!(r.status, "401 Unauthorized");
        }
        let locked = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/auth/login-id",
                &[("Origin", "http://127.0.0.1:8080")],
                json!({ "login_id": "biller01", "password": "ChangeMe!2026" }),
            ),
            NOW + 60,
        );
        assert_eq!(locked.status, "423 Locked");

        // Founder login + TOTP daily 2FA verification
        let tok = login_founder(&mut st);
        let code = totp_code_at(b"BHOJANTRA-TOTP-DEMO-2026", NOW, 30);
        let auth_hdr = format!("Bearer {tok}");
        let v2 = st.dispatch_at(
            &mk_req("POST", "/v1/auth/verify-2fa", &[("Authorization", &auth_hdr)], json!({ "code": code })),
            NOW,
        );
        assert_eq!(v2.status, "200 OK");
    }

    #[test]
    fn staff_portal_logout_revokes_session_and_kds_url_needs_pin() {
        let mut st = seeded_state();
        // KDS URL alone grants ZERO access
        let url_only = st.dispatch_at(
            &mk_req("POST", "/v1/kds/verify-url", &[], json!({ "url_token": "kds-live-9a4e2c" })),
            NOW,
        );
        assert_eq!(url_only.status, "401 Unauthorized");
        assert!(url_only.body.contains("KDS_CREDENTIALS_REQUIRED"));

        // Staff PIN login -> verify /v1/me -> /v1/staff-portal/logout revokes session!
        let pin_login = st.dispatch_at(
            &mk_req("POST", "/v1/staff-pin/login", &[], json!({ "emp_code": "EMP-104", "pin": "639148" })),
            NOW,
        );
        assert_eq!(pin_login.status, "200 OK");
        let tok = serde_json::from_str::<Value>(&pin_login.body).unwrap()["token"].as_str().unwrap().to_owned();
        let hdr = format!("Bearer {tok}");
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/me", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        let logout = st.dispatch_at(&mk_req("POST", "/v1/staff-portal/logout", &[("Authorization", &hdr)], Value::Null), NOW);
        assert_eq!(logout.status, "200 OK");
        assert!(logout.body.contains("\"session_revoked\":true"));
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/me", &[("Authorization", &hdr)], Value::Null), NOW).status, "401 Unauthorized");

        // Indian mobile check (bare 10-digit and +91 prefixed)
        assert!(AuthStore::validate_indian_mobile("+91 9876543210"));
        assert!(AuthStore::validate_indian_mobile("9876543210"));
        assert!(!AuthStore::validate_indian_mobile("+91 1234567890"));
        assert!(!AuthStore::validate_indian_mobile("1234567890"));
    }

    #[test]
    fn pay_at_outlet_cas_409_kds_projection_and_void_outbox() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Online payment strictly returns 410 Gone
        let online = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/orders",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "payment_method": "razorpay",
                    "items": [{ "item_name": "Chai", "station": "hot", "notes": "", "unit_price_paise": 5000, "qty": 1 }]
                }),
            ),
            NOW,
        );
        assert_eq!(online.status, "410 Gone");
        assert!(online.body.contains("ONLINE_PAYMENT_DISABLED"));

        // Cash order succeeds with UUIDv7 and NO invoice until mark-paid
        let created = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/orders",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "temp_offline_id": "TMP-BJ01-000042",
                    "payment_method": "cash",
                    "customer_phone": "9876543210",
                    "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "less sugar", "unit_price_paise": 4000, "qty": 2, "tax_bps": 500 }]
                }),
            ),
            NOW,
        );
        assert_eq!(created.status, "201 Created");
        let ov: Value = serde_json::from_str(&created.body).unwrap();
        let oid = ov["order"]["id"].as_str().unwrap().to_owned();
        assert_eq!(&oid[14..15], "7"); // UUIDv7
        assert!(ov["order"]["invoice_no"].is_null());

        // KDS projection MUST strip every forbidden field
        let kds = st.dispatch_at(&mk_req("GET", "/v1/kds/orders", &[("Authorization", &hdr)], Value::Null), NOW);
        assert_eq!(kds.status, "200 OK");
        for field in bhojantra_core::rbac::KDS_FORBIDDEN_FIELDS {
            assert!(!kds.body.contains(field), "KDS leaked forbidden field: {field}");
        }
        assert!(!kds.body.contains("9876543210"));

        // CAS 409 conflict on stale version
        let stale = st.dispatch_at(
            &mk_req("PATCH", &format!("/v1/orders/{oid}/lifecycle"), &[("Authorization", &hdr)], json!({ "expected_version": 99, "kot": "Preparing" })),
            NOW,
        );
        assert_eq!(stale.status, "409 Conflict");

        // Mark-paid issues GST FY invoice
        let paid = st.dispatch_at(
            &mk_req("POST", &format!("/v1/orders/{oid}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })),
            NOW,
        );
        assert_eq!(paid.status, "200 OK");
        let pv: Value = serde_json::from_str(&paid.body).unwrap();
        assert!(pv["order"]["invoice_no"].as_str().unwrap().starts_with("BJ01-"));

        // Void logs audit + queues outbox alert
        let voided = st.dispatch_at(
            &mk_req("POST", &format!("/v1/orders/{oid}/void"), &[("Authorization", &hdr)], json!({ "expected_version": 2, "reason": "duplicate punch" })),
            NOW,
        );
        assert_eq!(voided.status, "200 OK");
        assert_eq!(st.outbox.jobs.len(), 1);

        // Unified menu:v3: cache invalidation
        let inv = st.dispatch_at(
            &mk_req("POST", "/v1/menu/invalidate", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })),
            NOW,
        );
        assert_eq!(inv.status, "200 OK");
        assert!(inv.body.contains(&menu_cache_key("out-main")));
    }

    #[test]
    fn noself_cash_approval_and_attendance_qr_geofence() {
        let mut st = seeded_state();
        let biller_login = st.dispatch_at(
            &mk_req("POST", "/v1/auth/login-id", &[], json!({})),
            NOW,
        );
        assert_eq!(biller_login.status, "403 Forbidden"); // Origin missing -> blocked

        // Biller logs in via PIN and submits a cash entry
        let pin = st.dispatch_at(
            &mk_req("POST", "/v1/staff-pin/login", &[], json!({ "emp_code": "EMP-104", "pin": "639148" })),
            NOW,
        );
        let btok = serde_json::from_str::<Value>(&pin.body).unwrap()["token"].as_str().unwrap().to_owned();
        let bhdr = format!("Bearer {btok}");
        let ce = st.dispatch_at(
            &mk_req("POST", "/v1/cash/entries", &[("Authorization", &bhdr)], json!({ "outlet_id": "out-main", "category": "petty_expense", "amount_paise": 50_000, "direction": "out", "note": "ice" })),
            NOW,
        );
        assert_eq!(ce.status, "201 Created");

        // Promote a manager session to verify NoSelf refusal on own entry
        let mgr_acct = {
            let mut a = st.auth.accounts["usr-biller"].clone();
            a.user_id = "usr-mgr".into();
            a.role = bhojantra_core::Role::Manager;
            a
        };
        st.auth.accounts.insert("usr-mgr".into(), mgr_acct.clone());
        let (mtok, _) = st.auth.issue_session(&mgr_acct, "management", NOW, true);
        let mhdr = format!("Bearer {mtok}");
        let mce = st.dispatch_at(
            &mk_req("POST", "/v1/cash/entries", &[("Authorization", &mhdr)], json!({ "outlet_id": "out-main", "category": "petty_expense", "amount_paise": 10_000, "direction": "out" })),
            NOW,
        );
        let mid = serde_json::from_str::<Value>(&mce.body).unwrap()["entry"]["id"].as_u64().unwrap();
        let self_dec = st.dispatch_at(
            &mk_req("POST", &format!("/v1/cash/entries/{mid}/decide"), &[("Authorization", &mhdr)], json!({ "approve": true })),
            NOW,
        );
        assert_eq!(self_dec.status, "403 Forbidden");
        assert!(self_dec.body.contains("NO_SELF_APPROVAL"));

        // Attendance QR + polygon geofence
        let qr = issue_attendance_qr("out-main", "outlet-main-qr-secret-2026", NOW, 60);
        let inside = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/checkin", &[("Authorization", &bhdr)], json!({ "outlet_id": "out-main", "qr_token": qr, "lat": 26.7606, "lng": 83.3732, "accuracy_m": 20.0 })),
            NOW,
        );
        assert_eq!(inside.status, "200 OK");
        let outside = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/checkin", &[("Authorization", &bhdr)], json!({ "outlet_id": "out-main", "qr_token": qr, "lat": 26.8000, "lng": 83.4200, "accuracy_m": 20.0 })),
            NOW,
        );
        assert_eq!(outside.status, "403 Forbidden");
    }

    #[test]
    fn outbox_backoff_cooldown_and_backup_redaction_rules() {
        // Outbox schedule [60, 300, 900, 3600, 21600], 3-fail alert, 120s/5hr limits
        let mut ob = outbox::RetryOutbox::default();
        let id = ob.enqueue("email", "receipt", "a@b.local", "ORD-1", NOW);
        for (i, &delay) in RETRY_BACKOFF_SECS.iter().enumerate() {
            ob.record_failure(id, "smtp timeout", NOW);
            let job = &ob.jobs[0];
            assert_eq!(job.next_retry_unix, NOW + delay);
            assert_eq!(job.alert_triggered, i + 1 >= 3);
        }
        assert!(ob.can_resend("ORD-1", NOW).is_ok());
        assert_eq!(ob.can_resend("ORD-1", NOW + 30), Err("RESEND_COOLDOWN_120S"));
        for k in 1..5 {
            assert!(ob.can_resend("ORD-1", NOW + k * 200).is_ok());
        }
        assert_eq!(ob.can_resend("ORD-1", NOW + 1_200), Err("RESEND_HOURLY_LIMIT_5"));

        // Backup 19 skipped, 17 redacted (incl. biometric columns), 32 MB restore cap + HMAC integrity
        assert_eq!(SKIPPED_COLUMNS.len(), 19);
        assert_eq!(REDACTED_COLUMNS.len(), 17);
        let mut doc = json!({
            "session_token": "secret",
            "password_hash": "hash",
            "face_embedding": "vec",
            "biometric_template": "blob",
            "nested": { "totp_secret": "base32", "csrf_secret": "drop", "name": "ok" }
        });
        redact_backup_json(&mut doc);
        assert!(doc.get("session_token").is_none());
        assert_eq!(doc["password_hash"], "[REDACTED]");
        assert_eq!(doc["face_embedding"], "[REDACTED]");
        assert_eq!(doc["biometric_template"], "[REDACTED]");
        assert_eq!(doc["nested"]["totp_secret"], "[REDACTED]");
        assert!(doc["nested"].get("csrf_secret").is_none());
        assert_eq!(doc["nested"]["name"], "ok");

        let env = sign_backup_manifest("test-backup-key-0123456789abcdef01", b"{}", "2026-12-30T03:00IST");
        assert!(validate_restore_payload("test-backup-key-0123456789abcdef01", b"{}", &env.mac_hex).is_ok());
        assert_eq!(
            validate_restore_payload("test-backup-key-0123456789abcdef01", b"{tamper}", &env.mac_hex),
            Err("BACKUP_INTEGRITY_FAILED")
        );
        let oversized = vec![0u8; MAX_BACKUP_RESTORE_BYTES + 1];
        assert_eq!(
            validate_restore_payload("test-backup-key-0123456789abcdef01", &oversized, &env.mac_hex),
            Err("BACKUP_EXCEEDS_32MB_CAP")
        );
    }

    #[test]
    fn phase3_kot_subpos_floor_bar_allergens_and_otp_routes() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Print-once KOT -> 409 repeat -> REPRINT succeeds
        let kot_body = json!({
            "kot_id": "KOT-301",
            "table": "T1",
            "lines": [{ "item_id": "d1", "name": "Chai", "station": "hot", "qty": 2, "notes": "" }]
        });
        let k1 = st.dispatch_at(&mk_req("POST", "/v1/kds/kot-diff", &[("Authorization", &hdr)], kot_body.clone()), NOW);
        assert_eq!(k1.status, "200 OK");
        assert!(k1.body.contains("\"stamp\":\"ORIGINAL\""));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/kds/kot-diff", &[("Authorization", &hdr)], kot_body), NOW).status, "409 Conflict");
        let k3 = st.dispatch_at(
            &mk_req("POST", "/v1/kds/kot-diff", &[("Authorization", &hdr)], json!({ "kot_id": "KOT-301", "table": "T1", "reprint": true, "lines": [{ "item_id": "d1", "name": "Chai", "station": "hot", "qty": 3, "notes": "" }] })),
            NOW,
        );
        assert!(k3.body.contains("\"stamp\":\"REPRINT\"") && k3.body.contains("2 -> 3 (+1)"));

        // Sub-POS closing guard: main blocked while bar is open
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/pos/registers/close", &[("Authorization", &hdr)], json!({ "register_id": "reg-main" })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/pos/registers/close", &[("Authorization", &hdr)], json!({ "register_id": "reg-bar" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/pos/registers/close", &[("Authorization", &hdr)], json!({ "register_id": "reg-main" })), NOW).status, "200 OK");

        // Floor cluster merge + integer-mL bar pour + transitive allergens
        let mg = st.dispatch_at(&mk_req("POST", "/v1/floor/clusters/merge", &[("Authorization", &hdr)], json!({ "cluster_id": "C1", "table_ids": ["T1", "T2"] })), NOW);
        assert!(mg.body.contains("\"total_seats\":8"));
        let pour = st.dispatch_at(&mk_req("POST", "/v1/bar/pour", &[("Authorization", &hdr)], json!({ "sku": "BR-MALT-750", "pour_ml": 60 })), NOW);
        assert!(pour.body.contains("\"stock_ml\":1440"));
        let mut req_alg = mk_req("GET", "/v1/allergens", &[("Authorization", &hdr)], Value::Null);
        req_alg.query = "item=paneer-makhani".to_owned();
        let alg = st.dispatch_at(&req_alg, NOW);
        assert!(alg.body.contains("dairy") && alg.body.contains("nuts"));

        // Guest Room upsert + weak PIN block + Email OTP
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/rooms", &[("Authorization", &hdr)], json!({ "name": "Suite 101", "rate_paise": 450000 })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/tables/seating-pin", &[("Authorization", &hdr)], json!({ "table_id": "T1", "action": "issue", "pin": "123456" })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/email-otp/issue", &[], json!({ "email": "guest@bhojantra.local", "test_code": "839204" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/email-otp/verify", &[], json!({ "email": "guest@bhojantra.local", "code": "839204" })), NOW).status, "200 OK");
    }

    #[test]
    fn phase4_erp_and_hrms_routes() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // GRN receive (Passed) + FIFO consume
        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", "/v1/erp/grn/receive", &[("Authorization", &hdr)], json!({ "lot_id": "L1", "sku": "BEANS", "batch_no": "B1", "expiry_date": "2027-06-01", "qty_milli": 2000, "unit_cost_paise": 80000, "inspection": "Passed" })),
                NOW,
            ).status,
            "201 Created"
        );
        let cf = st.dispatch_at(
            &mk_req("POST", "/v1/erp/grn/consume-fifo", &[("Authorization", &hdr)], json!({ "sku": "BEANS", "qty_milli": 500 })),
            NOW,
        );
        assert!(cf.body.contains("\"cogs_paise\":40000"));

        // Utility meter reading
        let ut = st.dispatch_at(
            &mk_req("POST", "/v1/erp/utilities/reading", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "business_date": "2026-12-30", "elec_open_kwh_x10": 100, "elec_close_kwh_x10": 200, "elec_tariff_paise_per_kwh": 900, "gas_open_kg_x10": 0, "gas_close_kg_x10": 0, "gas_tariff_paise_per_kg": 0, "water_open_kl_x10": 0, "water_close_kl_x10": 0, "water_tariff_paise_per_kl": 0 })),
            NOW,
        );
        assert!(ut.body.contains("\"total_cost_paise\":9000"));

        // HRMS Payroll v2 & Gratuity
        let pay = st.dispatch_at(
            &mk_req("POST", "/v1/hrms/payroll/run", &[("Authorization", &hdr)], json!({ "emp_id": "E1", "basis": "Monthly", "base_rate_paise": 3000000, "units_worked": 1, "components": [], "additional_earnings_paise": 0, "additional_penalties_paise": 0, "arrears_paise": 0, "advance_balance_paise": 500000, "max_advance_deduction_paise": 200000, "annual_verified_exemptions_paise": 0 })),
            NOW,
        );
        assert!(pay.body.contains("\"advance_deducted_paise\":200000"));
        let grat = st.dispatch_at(
            &mk_req("POST", "/v1/hrms/gratuity/calc", &[("Authorization", &hdr)], json!({ "last_drawn_basic_paise": 5000000, "completed_years": 6 })),
            NOW,
        );
        assert_eq!(grat.status, "200 OK");
    }

    #[test]
    fn phase5_sync_idempotency_and_aggregator_dlq_routes() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Sync probe echoes correlation ID
        let pr = st.dispatch_at(&mk_req("GET", "/v1/sync/probe", &[("X-Correlation-Id", "probe-99")], Value::Null), NOW);
        assert_eq!(pr.status, "200 OK");
        assert!(pr.body.contains("probe-99"));

        // Sync push reconciles TMP-* once; replay returns cached 200 OK
        let s1 = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/sync/push",
                &[
                    ("Authorization", &hdr),
                    ("X-Idempotency-Key", "idem-p5-1"),
                    ("X-Correlation-Id", "corr-p5-1"),
                    ("X-Station-Id", "pos-main"),
                ],
                json!({ "temp_offline_id": "TMP-BJ01-000101" }),
            ),
            NOW,
        );
        assert_eq!(s1.status, "201 Created");
        let s2 = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/sync/push",
                &[
                    ("Authorization", &hdr),
                    ("X-Idempotency-Key", "idem-p5-1"),
                    ("X-Correlation-Id", "corr-p5-2"),
                    ("X-Station-Id", "pos-main"),
                ],
                json!({ "temp_offline_id": "TMP-BJ01-000101" }),
            ),
            NOW,
        );
        assert_eq!(s2.status, "200 OK");
        assert!(s2.extra_headers.iter().any(|(k, v)| k == "X-Idempotent-Replay" && v == "true"));

        // Aggregator webhook HMAC -> malformed items -> DLQ -> manual retry
        let secret = st.phase5.webhook_secret.clone();
        let bad_payload = json!({ "event_id": "WH-99", "items": [] });
        let raw_bytes = bad_payload.to_string();
        let sig = bhojantra_core::security::hex_encode(&bhojantra_core::security::hmac_sha256(secret.as_bytes(), raw_bytes.as_bytes()));
        let ing = st.dispatch_at(
            &mk_req("POST", "/v1/webhooks/aggregator", &[("X-Aggregator-Provider", "swiggy"), ("X-Webhook-Signature", &sig)], bad_payload),
            NOW,
        );
        assert_eq!(ing.status, "202 Accepted");
        assert!(ing.body.contains("\"status\":\"dlq\""));
        let dlq_id = serde_json::from_str::<Value>(&ing.body).unwrap()["envelope_id"].as_u64().unwrap();

        let retry = st.dispatch_at(
            &mk_req("POST", "/v1/webhooks/dlq/retry", &[("Authorization", &hdr)], json!({ "envelope_id": dlq_id, "override_body": r#"{"event_id":"WH-99","items":[{"name":"Chai","qty":1}]}"# })),
            NOW,
        );
        assert_eq!(retry.status, "200 OK");
        assert!(retry.body.contains("Processed"));
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn phase6_desktop_messaging_gateway_hmac_fsm_and_pdf_bill() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Reject unsigned webhook
        let unsigned = st.dispatch_at(&mk_req("POST", "/v1/messaging/webhook", &[], json!({ "from": "+919876543210", "text": "MENU" })), NOW);
        assert_eq!(unsigned.status, "401 Unauthorized");

        // Signed webhook advances FSM
        let secret = st.phase6.webhook_secret.clone();
        let payload = json!({ "from": "+919876543210", "text": "AGENT" });
        let sig = bhojantra_core::security::hex_encode(&bhojantra_core::security::hmac_sha256(secret.as_bytes(), payload.to_string().as_bytes()));
        let ok = st.dispatch_at(&mk_req("POST", "/v1/messaging/webhook", &[("X-Gateway-Signature", &sig)], payload), NOW);
        assert_eq!(ok.status, "200 OK");
        assert!(ok.body.contains("\"handoff_opened\":true"));

        // Send PDF bill (base64 + PAID stamp) & nightly P&L
        let bill = st.dispatch_at(&mk_req("POST", "/v1/messaging/send-bill", &[("Authorization", &hdr)], json!({ "recipient": "+919876543210", "invoice_no": "BJ01-2627-000010", "grand_total": "INR 250.00" })), NOW);
        assert_eq!(bill.status, "200 OK");
        assert_eq!(st.phase6.provider.sent.len(), 1);
        let pnl = st.dispatch_at(&mk_req("POST", "/v1/messaging/nightly-pnl", &[("Authorization", &hdr)], json!({ "recipient": "+919876543210", "business_date": "2026-12-30", "gross_sales_paise": 500000, "expenses_paise": 150000, "voids_count": 0 })), NOW);
        assert!(pnl.body.contains("INR 3500.00"));
    }

    #[test]
    fn phase7_revenue_ai_voice_signed_links_and_dpdp_routes() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        let vi = st.dispatch_at(&mk_req("POST", "/v1/ai/voice-intent", &[("Authorization", &hdr)], json!({ "utterance": "do chai add karo" })), NOW);
        assert_eq!(vi.status, "200 OK");
        assert!(vi.body.contains("server_catalog_only") && vi.body.contains("\"qty\":2"));

        let ln = st.dispatch_at(&mk_req("POST", "/v1/links/sign", &[("Authorization", &hdr)], json!({ "kind": "track", "resource_id": "ORD-77", "ttl_secs": 900 })), NOW);
        assert!(ln.body.contains("/track/track.ORD-77."));

        let dp = st.dispatch_at(&mk_req("POST", "/v1/dpdp/erase", &[("Authorization", &hdr)], json!({ "customer_id": "C-9", "name": "Ravi", "phone": "9876543210", "email": "r@x.com", "invoice_no": "BJ01-2627-000099", "total_paise": 15000, "anonymized": false })), NOW);
        assert!(dp.body.contains("[ERASED-DPDP]") && dp.body.contains("BJ01-2627-000099"));
    }

    #[test]
    fn phase8_concurrency_cas_race_and_slo_p95_gates() {
        use std::time::Instant;

        let shared = Arc::new(Mutex::new(seeded_state()));
        let tok = {
            let mut g = shared.lock().unwrap();
            login_founder(&mut g)
        };
        let hdr = format!("Bearer {tok}");

        // Create 1 order and race 8 threads attempting CAS transition from version 1
        let order_id = {
            let mut g = shared.lock().unwrap();
            let r = g.dispatch_at(
                &mk_req(
                    "POST",
                    "/v1/orders",
                    &[("Authorization", &hdr)],
                    json!({
                        "outlet_id": "out-main",
                        "payment_method": "cash",
                        "items": [{ "item_name": "Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1 }]
                    }),
                ),
                NOW,
            );
            assert_eq!(r.status, "201 Created");
            serde_json::from_str::<Value>(&r.body).unwrap()["order"]["id"].as_str().unwrap().to_owned()
        };

        let mut handles = Vec::new();
        for _ in 0..8 {
            let st_c = Arc::clone(&shared);
            let h_c = hdr.clone();
            let oid = order_id.clone();
            handles.push(thread::spawn(move || {
                let mut g = st_c.lock().unwrap();
                let resp = g.dispatch_at(
                    &mk_req("PATCH", &format!("/v1/orders/{oid}/lifecycle"), &[("Authorization", &h_c)], json!({ "expected_version": 1, "kot": "Preparing" })),
                    NOW,
                );
                resp.status
            }));
        }
        let statuses: Vec<&'static str> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(statuses.iter().filter(|&&s| s == "200 OK").count(), 1);
        assert_eq!(statuses.iter().filter(|&&s| s == "409 Conflict").count(), 7);

        // SLO p95 gates (200 iterations each)
        let p95_ms = |mut durs: Vec<f64>| -> f64 {
            durs.sort_by(|a, b| a.partial_cmp(b).unwrap());
            durs[(durs.len() * 95 / 100).min(durs.len() - 1)]
        };
        let mut g = shared.lock().unwrap();
        let mut order_ms = Vec::with_capacity(200);
        let mut search_ms = Vec::with_capacity(200);
        let mut dash_ms = Vec::with_capacity(200);
        let mut kot_ms = Vec::with_capacity(200);
        for _ in 0..200 {
            let t0 = Instant::now();
            let _ = g.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "payment_method": "cash", "items": [{ "item_name": "Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1 }] })), NOW);
            order_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            let mut sr = mk_req("GET", "/v1/allergens", &[("Authorization", &hdr)], Value::Null);
            sr.query = "item=paneer-makhani".to_owned();
            let _ = g.dispatch_at(&sr, NOW);
            search_ms.push(t1.elapsed().as_secs_f64() * 1000.0);

            let t2 = Instant::now();
            let _ = g.dispatch_at(&mk_req("GET", "/v1/me", &[("Authorization", &hdr)], Value::Null), NOW);
            dash_ms.push(t2.elapsed().as_secs_f64() * 1000.0);

            let t3 = Instant::now();
            let _ = g.dispatch_at(&mk_req("GET", "/v1/kds/orders", &[("Authorization", &hdr)], Value::Null), NOW);
            kot_ms.push(t3.elapsed().as_secs_f64() * 1000.0);
        }
        let (o95, s95, d95, k95) = (p95_ms(order_ms), p95_ms(search_ms), p95_ms(dash_ms), p95_ms(kot_ms));
        eprintln!("SLO p95 (ms): order_save={o95:.3} search={s95:.3} dashboard={d95:.3} kot_push={k95:.3}");
        assert!(o95 < 500.0 && s95 < 500.0 && d95 < 2000.0 && k95 < 1000.0);
    }

    #[test]
    fn suite_profiles_kds_url_gate_and_encrypted_face_sync() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // 6 app profiles exposed
        let prof = st.dispatch_at(&mk_req("GET", "/v1/suite/profiles", &[], Value::Null), NOW);
        assert_eq!(prof.status, "200 OK");
        assert!(prof.body.contains("\"count\":6"));

        // Manager/Founder generates Kitchen URL -> Kitchen validates pasted URL
        let gen = st.dispatch_at(
            &mk_req("POST", "/v1/kds/url/generate", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })),
            NOW,
        );
        assert_eq!(gen.status, "201 Created");
        let launch_url = serde_json::from_str::<Value>(&gen.body).unwrap()["launch_url"].as_str().unwrap().to_owned();
        let ok = st.dispatch_at(&mk_req("POST", "/v1/kds/url/validate", &[], json!({ "url": launch_url })), NOW);
        assert_eq!(ok.status, "200 OK");
        let bad = st.dispatch_at(&mk_req("POST", "/v1/kds/url/validate", &[], json!({ "url": "https://app.bhojantra.local/kds/invalid99" })), NOW);
        assert_eq!(bad.status, "401 Unauthorized");

        // Enrol blocked without explicit DPDP consent -> record consent -> enrol -> sync -> revoke/wipe
        let tpl = bhojantra_core::face_vault::FaceTemplate::from_seed("EMP-104");
        let env = bhojantra_core::face_vault::encrypt_face_template(&st.suite_face.face_master_key, "k1", "EMP-104", "phone-1", 1, NOW, &tpl).unwrap();
        let blocked_enrol = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/face/enrol", &[("Authorization", &hdr)], serde_json::to_value(&env).unwrap()),
            NOW,
        );
        assert_eq!(blocked_enrol.status, "403 Forbidden");
        assert!(blocked_enrol.body.contains("FACE_CONSENT_REQUIRED"));

        let consent = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/face/consent", &[("Authorization", &hdr)], json!({ "emp_code": "EMP-104", "outlet_id": "out-main", "device_id": "phone-1" })),
            NOW,
        );
        assert_eq!(consent.status, "201 Created");

        let enrol = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/face/enrol", &[("Authorization", &hdr)], serde_json::to_value(&env).unwrap()),
            NOW,
        );
        assert_eq!(enrol.status, "201 Created");

        // Cross-device sync returns download on rev 0, up_to_date on rev 1
        let sync_dl = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/face/sync", &[("Authorization", &hdr)], json!({ "emp_code": "EMP-104", "client_revision": 0, "version": 1 })),
            NOW,
        );
        assert!(sync_dl.body.contains("\"status\":\"download\""));
        let sync_cur = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/face/sync", &[("Authorization", &hdr)], json!({ "emp_code": "EMP-104", "client_revision": 1, "version": 1 })),
            NOW,
        );
        assert!(sync_cur.body.contains("\"status\":\"up_to_date\""));

        let mut fetch_req = mk_req("GET", "/v1/attendance/face/template", &[("Authorization", &hdr)], Value::Null);
        fetch_req.query = "emp_code=EMP-104".to_owned();
        let fetched = st.dispatch_at(&fetch_req, NOW);
        assert_eq!(fetched.status, "200 OK");
        assert!(fetched.body.contains(&env.ciphertext_hex));

        let qr = issue_attendance_qr("out-main", "outlet-main-qr-secret-2026", NOW, 60);
        let ok_ci = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/face-qr/checkin", &[("Authorization", &hdr)], json!({ "emp_code": "EMP-104", "outlet_id": "out-main", "qr_token": qr, "probe": tpl })),
            NOW,
        );
        assert_eq!(ok_ci.status, "200 OK");
        assert!(ok_ci.body.contains("\"face_verified\":true") && ok_ci.body.contains("\"qr_verified\":true"));

        let wrong_tpl = bhojantra_core::face_vault::FaceTemplate::from_seed("STRANGER");
        let fail_ci = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/face-qr/checkin", &[("Authorization", &hdr)], json!({ "emp_code": "EMP-104", "outlet_id": "out-main", "qr_token": qr, "probe": wrong_tpl })),
            NOW,
        );
        assert_eq!(fail_ci.status, "401 Unauthorized");

        // External liveness Face+QR attendance backend routes (config, raw enrol, sync fetch, checkin, spoof guard)
        let cfg_r = st.dispatch_at(&mk_req("GET", "/v1/attendance/face/config", &[("Authorization", &hdr)], Value::Null), NOW);
        assert_eq!(cfg_r.status, "200 OK");
        assert!(cfg_r.body.contains("\"scope\":\"attendance_qr_only\"") && cfg_r.body.contains("\"liveness_threshold_x1000\":700"));

        let raw_tpl = vec![0x5Au8; 1024];
        let raw_env = bhojantra_core::face_vault::encrypt_raw_face_template(
            &st.suite_face.face_master_key,
            "k2",
            "EMP-104",
            "android-att-1",
            1,
            NOW,
            0,
            &raw_tpl,
        )
        .unwrap();
        let good_box = json!({ "x1": 100, "y1": 100, "x2": 400, "y2": 480, "liveness_x1000": 920, "yaw_deg": 4.0, "roll_deg": 1.0, "pitch_deg": -2.0 });
        let raw_enrol = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/face/raw/enrol", &[("Authorization", &hdr)], json!({ "face_count": 1, "face_box": good_box, "envelope": raw_env })),
            NOW,
        );
        assert_eq!(raw_enrol.status, "201 Created");

        let mut rf = mk_req("GET", "/v1/attendance/face/raw/template", &[("Authorization", &hdr)], Value::Null);
        rf.query = "emp_code=EMP-104".to_owned();
        let raw_fetch = st.dispatch_at(&rf, NOW);
        assert_eq!(raw_fetch.status, "200 OK");
        assert!(raw_fetch.body.contains(&raw_env.ciphertext_hex));

        let ext_ok = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/attendance/face-qr/external-checkin",
                &[("Authorization", &hdr)],
                json!({ "emp_code": "EMP-104", "outlet_id": "out-main", "qr_token": qr, "face_count": 1, "face_box": good_box, "similarity_x1000": 890 }),
            ),
            NOW,
        );
        assert_eq!(ext_ok.status, "200 OK");
        assert!(ext_ok.body.contains("\"liveness_verified\":true") && ext_ok.body.contains("\"qr_verified\":true"));
        assert!(st.tools.attendance_logs.iter().any(|l| l.mode == "face_liveness_qr"));

        let spoof_box = json!({ "x1": 100, "y1": 100, "x2": 400, "y2": 480, "liveness_x1000": 300, "yaw_deg": 0.0, "roll_deg": 0.0, "pitch_deg": 0.0 });
        let ext_spoof = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/attendance/face-qr/external-checkin",
                &[("Authorization", &hdr)],
                json!({ "emp_code": "EMP-104", "outlet_id": "out-main", "qr_token": qr, "face_count": 1, "face_box": spoof_box, "similarity_x1000": 990 }),
            ),
            NOW,
        );
        assert_eq!(ext_spoof.status, "422 Unprocessable Entity");
        assert!(ext_spoof.body.contains("FACE_LIVENESS_FAILED"));

        // Persist face vault atomically & reload -> revoke wipes server copies & queues wipe signal
        let fv_tmp = std::env::temp_dir().join(format!("bhojantra_fv_{}.json", bhojantra_core::ledger_math::new_uuid_v7()));
        st.suite_face.save_atomic(&fv_tmp).unwrap();
        let mut reloaded = face_and_suite_routes::SuiteAndFaceState::seeded(false);
        reloaded.load_into(&fv_tmp).unwrap();
        assert!(reloaded.raw_face_envelopes.contains_key("EMP-104") && reloaded.has_active_consent("EMP-104"));
        let _ = std::fs::remove_file(&fv_tmp);

        let rev = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/face/revoke", &[("Authorization", &hdr)], json!({ "emp_code": "EMP-104", "outlet_id": "out-main", "reason": "Employee resigned end of month" })),
            NOW + 10,
        );
        assert_eq!(rev.status, "200 OK");
        assert!(rev.body.contains("\"biometric_wipe_queued\":true"));
        assert!(!st.suite_face.server_face_envelopes.contains_key("EMP-104"));
        assert!(!st.suite_face.raw_face_envelopes.contains_key("EMP-104"));

        let wipe_sync = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/face/sync", &[("Authorization", &hdr)], json!({ "emp_code": "EMP-104", "client_revision": 1, "version": 2 })),
            NOW + 11,
        );
        assert!(wipe_sync.body.contains("\"wiped\":true") && wipe_sync.body.contains("wipe_local_cache"));

        let mut revs_req = mk_req("GET", "/v1/attendance/face/revocations", &[("Authorization", &hdr)], Value::Null);
        revs_req.query = "outlet_id=out-main".to_owned();
        let revs = st.dispatch_at(&revs_req, NOW + 12);
        assert!(revs.body.contains("\"count\":1"));
    }

    #[test]
    fn feature_1_rotating_30s_outlet_qr_geofence_device_binding_and_offline_events() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // 1. Issue 30s opaque rotating QR (BJ-ATT:<43-char>, branded SVG, zero plaintext stored)
        let issued = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/outlet-qr/issue", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })),
            NOW,
        );
        assert_eq!(issued.status, "201 Created");
        let iv: Value = serde_json::from_str(&issued.body).unwrap();
        let payload = iv["payload"].as_str().unwrap().to_owned();
        assert!(payload.starts_with("BJ-ATT:") && iv["svg"].as_str().unwrap().starts_with("<svg "));
        assert!(!st.att_qr.tokens.keys().any(|k| payload.contains(k))); // hash only

        // 2. Verify location pre-camera check (valid inside, rejected outside, rejected low accuracy)
        let loc_ok = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/outlet-qr/verify-location", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "emp_code": "EMP-104", "lat": 26.7606, "lng": 83.3732, "accuracy_m": 18.0 })),
            NOW,
        );
        assert_eq!(loc_ok.status, "200 OK");
        let loc_far = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/outlet-qr/verify-location", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "emp_code": "EMP-104", "lat": 26.7640, "lng": 83.3732, "accuracy_m": 12.0 })),
            NOW,
        );
        assert_eq!(loc_far.status, "400 Bad Request");
        assert!(loc_far.body.contains("ATT_GEO_TOO_FAR"));

        // 3. Staff (Biller) scans first time -> auto-enrolls phone A & marks check_in; double-scan same QR returns 409
        let pin = st.dispatch_at(
            &mk_req("POST", "/v1/staff-pin/login", &[], json!({ "emp_code": "EMP-104", "pin": "639148" })),
            NOW,
        );
        let btok = serde_json::from_str::<Value>(&pin.body).unwrap()["token"].as_str().unwrap().to_owned();
        let bhdr = format!("Bearer {btok}");
        let dev_a = "device-token-aaaa-1111-2222-3333";
        let s1 = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/attendance/outlet-qr/scan",
                &[("Authorization", &bhdr)],
                json!({ "outlet_id": "out-main", "emp_code": "EMP-104", "raw_token": payload, "action": "check_in", "lat": 26.7606, "lng": 83.3732, "accuracy_m": 18.0, "device_token": dev_a }),
            ),
            NOW + 5,
        );
        assert_eq!(s1.status, "200 OK");
        assert!(s1.body.contains("\"device_enrolled_now\":true"));
        let dup = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/attendance/outlet-qr/scan",
                &[("Authorization", &bhdr)],
                json!({ "outlet_id": "out-main", "emp_code": "EMP-104", "raw_token": payload, "action": "check_in", "lat": 26.7606, "lng": 83.3732, "accuracy_m": 18.0, "device_token": dev_a }),
            ),
            NOW + 6,
        );
        assert_eq!(dup.status, "409 Conflict");
        assert!(dup.body.contains("ATT_QR_ALREADY_SCANNED"));

        // 4. Expired QR (>30s) MUST fail
        let exp = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/attendance/outlet-qr/scan",
                &[("Authorization", &bhdr)],
                json!({ "outlet_id": "out-main", "emp_code": "EMP-104", "raw_token": payload, "action": "check_out", "lat": 26.7606, "lng": 83.3732, "accuracy_m": 18.0, "device_token": dev_a }),
            ),
            NOW + 35,
        );
        assert_eq!(exp.status, "400 Bad Request");
        assert!(exp.body.contains("ATT_QR_EXPIRED"));

        // 5. Second phone B blocked & creates pending approval request; Founder approves -> phone B works
        let issued2 = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/outlet-qr/issue", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })),
            NOW + 40,
        );
        let payload2 = serde_json::from_str::<Value>(&issued2.body).unwrap()["payload"].as_str().unwrap().to_owned();
        let dev_b = "device-token-bbbb-4444-5555-6666";
        let blocked = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/attendance/outlet-qr/scan",
                &[("Authorization", &bhdr)],
                json!({ "outlet_id": "out-main", "emp_code": "EMP-104", "raw_token": payload2, "action": "check_out", "lat": 26.7606, "lng": 83.3732, "accuracy_m": 18.0, "device_token": dev_b }),
            ),
            NOW + 45,
        );
        assert_eq!(blocked.status, "403 Forbidden");
        assert!(blocked.body.contains("ATT_DEVICE_NOT_APPROVED"));

        let mut dlist_req = mk_req("GET", "/v1/attendance/device-requests", &[("Authorization", &hdr)], Value::Null);
        dlist_req.query = "outlet_id=out-main".to_owned();
        let dlist = st.dispatch_at(&dlist_req, NOW + 46);
        let req_id = serde_json::from_str::<Value>(&dlist.body).unwrap()["requests"][0]["id"].as_str().unwrap().to_owned();
        // Self-approval by biller MUST fail
        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", &format!("/v1/attendance/device-requests/{req_id}/decide"), &[("Authorization", &bhdr)], json!({ "decision": "approve" })),
                NOW + 47,
            ).status,
            "403 Forbidden"
        );
        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", &format!("/v1/attendance/device-requests/{req_id}/decide"), &[("Authorization", &hdr)], json!({ "decision": "approve", "note": "new phone" })),
                NOW + 47,
            ).status,
            "200 OK"
        );
        assert_eq!(
            st.dispatch_at(
                &mk_req(
                    "POST",
                    "/v1/attendance/outlet-qr/scan",
                    &[("Authorization", &bhdr)],
                    json!({ "outlet_id": "out-main", "emp_code": "EMP-104", "raw_token": payload2, "action": "check_out", "lat": 26.7606, "lng": 83.3732, "accuracy_m": 18.0, "device_token": dev_b }),
                ),
                NOW + 50,
            ).status,
            "200 OK"
        );

        // 6. Settings update logs geofence audit + notifies admin/founder
        let put_s = st.dispatch_at(
            &mk_req("PUT", "/v1/attendance/settings", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "attendance_radius_m": 120.0, "attendance_max_accuracy_m": 45.0 })),
            NOW + 55,
        );
        assert_eq!(put_s.status, "200 OK");
        assert_eq!(st.att_qr.geofence_logs.len(), 1);
        assert_eq!(st.att_qr.admin_notifications.len(), 2);

        // 7. Offline event idempotency + Kitchen employee link uniqueness
        let ev1 = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/events", &[("Authorization", &hdr)], json!({ "type": "IN", "outlet_id": "out-main", "emp_code": "EMP-999", "at_unix": NOW, "idempotency_key": "offline-key-1234" })),
            NOW + 60,
        );
        assert_eq!(ev1.status, "201 Created");
        let ev_dup = st.dispatch_at(
            &mk_req("POST", "/v1/attendance/events", &[("Authorization", &hdr)], json!({ "type": "IN", "outlet_id": "out-main", "emp_code": "EMP-999", "at_unix": NOW, "idempotency_key": "offline-key-1234" })),
            NOW + 61,
        );
        assert_eq!(ev_dup.status, "200 OK");
        assert!(ev_dup.body.contains("\"idempotent_replay\":true"));

        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", "/v1/attendance/kitchen-link", &[("Authorization", &hdr)], json!({ "kitchen_user_id": "ku-1", "outlet_id": "out-main", "emp_code": "EMP-104" })),
                NOW + 62,
            ).status,
            "200 OK"
        );
        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", "/v1/attendance/kitchen-link", &[("Authorization", &hdr)], json!({ "kitchen_user_id": "ku-2", "outlet_id": "out-main", "emp_code": "EMP-104" })),
                NOW + 63,
            ).status,
            "409 Conflict"
        );
    }

    #[test]
    fn tools_full_crud_double_entry_period_lock_po_transfer_and_restart_persist() {
        let mut st = seeded_state();
        let tmp_path = std::env::temp_dir().join(format!(
            "bhojantra_tools_test_{}.json",
            bhojantra_core::ledger_math::new_uuid_v7()
        ));
        st.data_path = Some(tmp_path.clone());
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // 1. Tools manifest covers all 14 tool groups
        let man = st.dispatch_at(&mk_req("GET", "/v1/tools/manifest", &[], Value::Null), NOW);
        assert_eq!(man.status, "200 OK");
        assert!(man.body.contains("\"count\":14"));

        // 2. Catalog item create -> bumps menu:v3:out-main cache -> patch -> delete
        let cache_before = st.menu_cache["menu:v3:out-main"];
        let c_item = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/catalog/items",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "category_id": "cat-food",
                    "sku": "FOOD-900",
                    "name": "Dal Makhani",
                    "price_paise": 28000,
                    "cost_paise": 9000,
                    "tax_bps": 500,
                    "station": "curry"
                }),
            ),
            NOW,
        );
        assert_eq!(c_item.status, "201 Created");
        let item_id = serde_json::from_str::<Value>(&c_item.body).unwrap()["item"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(st.menu_cache["menu:v3:out-main"], cache_before + 1);
        assert_eq!(
            st.dispatch_at(
                &mk_req("PATCH", &format!("/v1/catalog/items/{item_id}"), &[("Authorization", &hdr)], json!({ "price_paise": 30000 })),
                NOW,
            )
            .status,
            "200 OK"
        );
        assert_eq!(
            st.dispatch_at(
                &mk_req("DELETE", &format!("/v1/catalog/items/{item_id}"), &[("Authorization", &hdr)], Value::Null),
                NOW,
            )
            .status,
            "200 OK"
        );

        // 3. Order -> imbalanced split-pay rejected (422) -> balanced split-pay issues FY invoice + journal
        let ord = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/orders",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "payment_method": "cash",
                    "items": [{ "item_name": "Paneer Roll", "station": "grill", "notes": "", "unit_price_paise": 20000, "qty": 2, "tax_bps": 500 }]
                }),
            ),
            NOW,
        );
        assert_eq!(ord.status, "201 Created");
        let ov: Value = serde_json::from_str(&ord.body).unwrap();
        let oid = ov["order"]["id"].as_str().unwrap().to_owned();
        let grand = ov["order"]["pricing"]["grand_total_paise"].as_i64().unwrap();
        assert_eq!(grand, 42000); // 40000 + 5% GST (2000)

        let bad_split = st.dispatch_at(
            &mk_req(
                "POST",
                &format!("/v1/orders/{oid}/split-pay"),
                &[("Authorization", &hdr)],
                json!({ "legs": [{ "method": "cash", "amount_paise": 20000 }, { "method": "upi", "amount_paise": 20000 }] }),
            ),
            NOW,
        );
        assert_eq!(bad_split.status, "422 Unprocessable Entity");
        let ok_split = st.dispatch_at(
            &mk_req(
                "POST",
                &format!("/v1/orders/{oid}/split-pay"),
                &[("Authorization", &hdr)],
                json!({ "legs": [{ "method": "cash", "amount_paise": 22000 }, { "method": "upi", "amount_paise": 20000 }] }),
            ),
            NOW,
        );
        assert_eq!(ok_split.status, "200 OK");
        assert!(ok_split.body.contains("BJ01-"));

        // Dashboard summary, GST report & CWE-1236 CSV export
        let dash = st.dispatch_at(&mk_req("GET", "/v1/dashboard/summary", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(dash.body.contains("\"net_sales_paise\":40000") && dash.body.contains("\"gst_payable_paise\":2000"));
        let gst = st.dispatch_at(&mk_req("GET", "/v1/reports/gst", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(gst.body.contains("\"total_gst_paise\":2000"));
        let csv = st.dispatch_at(&mk_req("GET", "/v1/reports/export.csv", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(csv.body.contains("invoice_no,business_date") && csv.body.contains("420.00"));

        // 4. Supplier -> PO create -> receive (increases stock, creates GRN lot, AP & journal)
        let sup = st.dispatch_at(
            &mk_req("POST", "/v1/suppliers", &[("Authorization", &hdr)], json!({ "name": "Dairy Co", "gstin": "09XYZAB1234C1Z2" })),
            NOW,
        );
        assert_eq!(sup.status, "201 Created");
        let sid = serde_json::from_str::<Value>(&sup.body).unwrap()["supplier"]["id"].as_str().unwrap().to_owned();
        let milk_before = st.tools.ingredients["ing-milk"].stock_milli;
        let po = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/purchase-orders",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "supplier_id": sid,
                    "items": [{ "ingredient_id": "ing-milk", "sku": "MILK-FULL", "qty_milli": 5000, "unit_cost_paise": 6000 }]
                }),
            ),
            NOW,
        );
        assert_eq!(po.status, "201 Created");
        let po_id = serde_json::from_str::<Value>(&po.body).unwrap()["purchase_order"]["id"].as_str().unwrap().to_owned();
        let rec = st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{po_id}/receive"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert_eq!(rec.status, "200 OK");
        assert_eq!(st.tools.ingredients["ing-milk"].stock_milli, milk_before + 5000);
        assert_eq!(st.tools.suppliers[&sid].payable_paise, 30000);

        // 5. Atomic inter-outlet stock transfer out-main -> out-north (exact qty conservation)
        let total_before = st.tools.ingredients["ing-milk"].stock_milli + st.tools.ingredients["ing-milk-n"].stock_milli;
        let tr = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/stock-transfers",
                &[("Authorization", &hdr)],
                json!({ "from_outlet_id": "out-main", "to_outlet_id": "out-north", "ingredient_sku": "MILK-FULL", "qty_milli": 2000 }),
            ),
            NOW,
        );
        let tr_id = serde_json::from_str::<Value>(&tr.body).unwrap()["transfer"]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", &format!("/v1/stock-transfers/{tr_id}/transition"), &[("Authorization", &hdr)], json!({ "status": "received" })),
                NOW,
            )
            .status,
            "200 OK"
        );
        let total_after = st.tools.ingredients["ing-milk"].stock_milli + st.tools.ingredients["ing-milk-n"].stock_milli;
        assert_eq!(total_before, total_after);
        assert_eq!(st.tools.ingredients["ing-milk-n"].stock_milli, 6000);

        // 6. Double-entry ledger balance check + period lock (409 PERIOD_LOCKED)
        let bad_je = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/finance/ledger",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "entry_date": "2026-12-30",
                    "lines": [
                        { "account_head": "5000 Expense", "debit_paise": 1000, "credit_paise": 0 },
                        { "account_head": "1000 Cash", "debit_paise": 0, "credit_paise": 900 }
                    ]
                }),
            ),
            NOW,
        );
        assert_eq!(bad_je.status, "422 Unprocessable Entity");
        let ok_je = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/finance/ledger",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "entry_date": "2026-12-30",
                    "lines": [
                        { "account_head": "5000 Expense", "debit_paise": 1000, "credit_paise": 0 },
                        { "account_head": "1000 Cash", "debit_paise": 0, "credit_paise": 1000 }
                    ]
                }),
            ),
            NOW,
        );
        assert_eq!(ok_je.status, "201 Created");

        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", "/v1/finance/period-locks", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "month_key": "2026-12" })),
                NOW,
            )
            .status,
            "201 Created"
        );
        let locked_je = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/finance/ledger",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "entry_date": "2026-12-30",
                    "lines": [
                        { "account_head": "5000 Expense", "debit_paise": 500, "credit_paise": 0 },
                        { "account_head": "1000 Cash", "debit_paise": 0, "credit_paise": 500 }
                    ]
                }),
            ),
            NOW,
        );
        assert_eq!(locked_je.status, "409 Conflict");
        assert!(locked_je.body.contains("PERIOD_LOCKED"));

        // 7. Franchise partner & royalty run (18% GST from paid orders on out-main)
        let fp = st.dispatch_at(
            &mk_req("POST", "/v1/franchise/partners", &[("Authorization", &hdr)], json!({ "partner_name": "North Partner", "outlet_id": "out-main", "royalty_bps": 1000 })),
            NOW,
        );
        let fp_id = serde_json::from_str::<Value>(&fp.body).unwrap()["partner"]["id"].as_str().unwrap().to_owned();
        let roy = st.dispatch_at(
            &mk_req("POST", "/v1/franchise/royalties/run", &[("Authorization", &hdr)], json!({ "partner_id": fp_id, "month_key": "2027-01" })),
            NOW,
        );
        assert_eq!(roy.status, "201 Created");
        // 10% of 40000 = 4000 royalty; 18% GST = 720; total = 4720
        assert!(roy.body.contains("\"royalty_paise\":4000") && roy.body.contains("\"gst_paise\":720"));

        // 8. HR employee -> Manager leave request -> NoSelf rejection (403) -> Founder approval (200) -> payroll run (2027-01) -> live P&L
        let emp = st.dispatch_at(
            &mk_req("POST", "/v1/hr/employees", &[("Authorization", &hdr)], json!({ "emp_code": "EMP-205", "outlet_id": "out-main", "full_name": "Ravi", "monthly_ctc_paise": 2500000 })),
            NOW,
        );
        let eid = serde_json::from_str::<Value>(&emp.body).unwrap()["employee"]["id"].as_str().unwrap().to_owned();
        let mut mgr_acct = st.auth.accounts["usr-founder"].clone();
        mgr_acct.user_id = "usr-mgr-hr".into();
        mgr_acct.role = bhojantra_core::Role::Manager;
        st.auth.accounts.insert("usr-mgr-hr".into(), mgr_acct.clone());
        let (mtok, _) = st.auth.issue_session(&mgr_acct, "management", NOW, true);
        let mhdr = format!("Bearer {mtok}");
        let lv = st.dispatch_at(
            &mk_req("POST", "/v1/hr/leaves", &[("Authorization", &mhdr)], json!({ "employee_id": eid, "days": 2 })),
            NOW,
        );
        let lv_id = serde_json::from_str::<Value>(&lv.body).unwrap()["leave"]["id"].as_str().unwrap().to_owned();
        // Manager tries to approve own leave request -> 403 NO_SELF_APPROVAL
        let self_lv = st.dispatch_at(
            &mk_req("POST", &format!("/v1/hr/leaves/{lv_id}/decide"), &[("Authorization", &mhdr)], json!({ "approve": true })),
            NOW,
        );
        assert_eq!(self_lv.status, "403 Forbidden");
        assert!(self_lv.body.contains("NO_SELF_APPROVAL"));

        // Founder approves leave -> leaves_used increments by 2
        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", &format!("/v1/hr/leaves/{lv_id}/decide"), &[("Authorization", &hdr)], json!({ "approve": true })),
                NOW,
            )
            .status,
            "200 OK"
        );
        assert_eq!(st.tools.employees[&eid].leaves_used, 2);

        // Payroll run in unlocked month 2027-01 posts journal and flows into live P&L
        let pr = st.dispatch_at(
            &mk_req("POST", "/v1/hr/payroll-runs/execute", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "month_key": "2027-01" })),
            NOW,
        );
        assert_eq!(pr.status, "201 Created");
        let pnl = st.dispatch_at(&mk_req("GET", "/v1/finance/pnl", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(pnl.body.contains("\"revenue_paise\":40000") && pnl.body.contains("\"payroll_paise\":17500000"));

        // 9. Restart persistence via dispatch() + save_atomic() -> load_from()
        let task_resp = st.dispatch(&mk_req("POST", "/v1/ops/tasks", &[("Authorization", &hdr)], json!({ "title": "Close register" })));
        assert_eq!(task_resp.status, "201 Created");
        let reloaded = tools::ToolsDb::load_from(&tmp_path).expect("reload persisted ToolsDb");
        assert!(reloaded.ops_tasks.values().any(|t| t.title == "Close register"));
        assert!(reloaded.employees.contains_key(&eid));
        assert!(reloaded.is_period_locked("out-main", "2026-12"));
        assert_eq!(reloaded.payroll_runs.len(), 1);
        let _ = std::fs::remove_file(&tmp_path);

        // 10. Real AES-256-GCM backup archive roundtrip & 1-byte tamper rejection
        let created_bk = st.dispatch_at(&mk_req("POST", "/v1/backups/create", &[("Authorization", &hdr)], Value::Null), NOW);
        assert_eq!(created_bk.status, "201 Created");
        let bkv: Value = serde_json::from_str(&created_bk.body).unwrap();
        assert_eq!(bkv["envelope"]["cipher"], "AES-256-GCM");
        let nonce_hex = bkv["envelope"]["nonce_hex"].as_str().unwrap();
        let mac_hex = bkv["envelope"]["mac_hex"].as_str().unwrap();
        let ct_hex = bkv["ciphertext_hex"].as_str().unwrap();

        let restore_ok = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/backups/restore",
                &[("Authorization", &hdr)],
                json!({ "ciphertext_hex": ct_hex, "nonce_hex": nonce_hex, "mac_hex": mac_hex }),
            ),
            NOW,
        );
        assert_eq!(restore_ok.status, "200 OK");
        assert!(restore_ok.body.contains("\"cipher\":\"AES-256-GCM\""));

        // Flip 1 nibble of ciphertext -> GCM auth tag rejects it
        let mut tampered_ct = ct_hex.to_owned();
        let last = if tampered_ct.ends_with('0') { '1' } else { '0' };
        tampered_ct.pop();
        tampered_ct.push(last);
        let restore_bad = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/backups/restore",
                &[("Authorization", &hdr)],
                json!({ "ciphertext_hex": tampered_ct, "nonce_hex": nonce_hex, "mac_hex": mac_hex }),
            ),
            NOW,
        );
        assert_eq!(restore_bad.status, "400 Bad Request");
        assert!(restore_bad.body.contains("BACKUP_DECRYPT_AUTH_FAILED"));
    }

    #[test]
    fn feature_3_locked_backups_download_links_schedule_prune_and_safe_restore() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // 1. Canonical IST filename & safe name validator
        let fname = backup::format_backup_filename("bj-01", NOW);
        assert!(fname.starts_with("BJ01-") && fname.ends_with("IST.json.enc"));
        assert!(backup::is_safe_backup_name(&fname));
        assert!(!backup::is_safe_backup_name("../evil.enc"));

        // 2. Password-locked portable AES-256-GCM archive roundtrip + wrong-password block
        let locked = backup::lock_backup_with_password("OwnerPass!9", br#"{"ok":true}"#, 1_000).unwrap();
        assert_eq!(backup::unlock_backup_with_password(&locked, "OwnerPass!9").unwrap(), br#"{"ok":true}"#);
        assert_eq!(
            backup::unlock_backup_with_password(&locked, "WrongPass"),
            Err("BACKUP_WRONG_PASSWORD_OR_CORRUPT")
        );

        // 3. Create global encrypted snapshot via API & verify 15-min user-bound download link
        let created = st.dispatch_at(&mk_req("POST", "/v1/backups/create", &[("Authorization", &hdr)], json!({ "scope": "global" })), NOW);
        assert_eq!(created.status, "201 Created");
        let cv: Value = serde_json::from_str(&created.body).unwrap();
        let bid = cv["id"].as_str().unwrap().to_owned();
        assert!(cv["file_name"].as_str().unwrap().ends_with("IST.json.enc"));

        let link = st.dispatch_at(&mk_req("POST", &format!("/v1/backups/{bid}/download-link"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert_eq!(link.status, "201 Created");
        let dl_tok = serde_json::from_str::<Value>(&link.body).unwrap()["token"].as_str().unwrap().to_owned();

        let mut dl_req = mk_req("GET", "/v1/backups/download", &[("Authorization", &hdr)], Value::Null);
        dl_req.query = format!("token={dl_tok}");
        assert_eq!(st.dispatch_at(&dl_req, NOW + 60).status, "200 OK");
        assert_eq!(st.dispatch_at(&dl_req, NOW + 1000).status, "410 Gone"); // expired > 15m

        // Different user cannot reuse link
        let mut mgr = st.auth.accounts["usr-founder"].clone();
        mgr.user_id = "usr-admin-dl".into();
        mgr.role = bhojantra_core::Role::Admin;
        st.auth.accounts.insert("usr-admin-dl".into(), mgr.clone());
        let (atok, _) = st.auth.issue_session(&mgr, "management", NOW, true);
        let ahdr = format!("Bearer {atok}");
        let mut dl_other = mk_req("GET", "/v1/backups/download", &[("Authorization", &ahdr)], Value::Null);
        dl_other.query = format!("token={dl_tok}");
        assert_eq!(st.dispatch_at(&dl_other, NOW + 10).status, "403 Forbidden");

        // 4. Restore blocked for Admin (Founder/Owner only), dry-run OK, missing RESTORE rejected, real restore creates safety snapshot & merges deleted category!
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/backups/restore", &[("Authorization", &ahdr)], json!({ "backup_id": bid, "dry_run": true })), NOW).status,
            "403 Forbidden"
        );
        let dry = st.dispatch_at(&mk_req("POST", "/v1/backups/restore", &[("Authorization", &hdr)], json!({ "backup_id": bid, "dry_run": true })), NOW);
        assert!(dry.status == "200 OK" && dry.body.contains("\"mode\":\"dry_run\""));
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/backups/restore", &[("Authorization", &hdr)], json!({ "backup_id": bid, "confirm": "NO", "reason": "testing" })), NOW).status,
            "400 Bad Request"
        );
        st.tools.categories.remove("cat-bev");
        let real = st.dispatch_at(&mk_req("POST", "/v1/backups/restore", &[("Authorization", &hdr)], json!({ "backup_id": bid, "confirm": "RESTORE", "reason": "recover deleted category" })), NOW + 20);
        assert_eq!(real.status, "200 OK");
        assert!(real.body.contains("\"categories_merged\":1"));
        assert!(st.tools.categories.contains_key("cat-bev"));
        assert_eq!(st.backups.len(), 2); // original + pre-restore safety snapshot

        // 5. Schedule update & retention prune
        assert_eq!(
            st.dispatch_at(&mk_req("PUT", "/v1/backups/schedule", &[("Authorization", &hdr)], json!({ "retention_days": 45, "cron_ist": "02:30 IST" })), NOW).status,
            "200 OK"
        );
        let pruned = st.dispatch_at(&mk_req("POST", "/v1/backups/prune", &[("Authorization", &hdr)], Value::Null), NOW + 46 * 86_400);
        assert!(pruned.status == "200 OK" && pruned.body.contains("\"removed\":2"));
    }

    #[test]
    fn feature_4_immutable_hash_chained_audit_log_verify_filter_export_and_405() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Generate a few audit events (including a NUL byte that must be stripped)
        st.log_audit("usr-founder", "order.void", "ORD-1", "out-main", NOW, "dup\0reason");
        st.log_audit("usr-founder", "menu.edit", "ITEM-9", "out-north", NOW + 1, "=SUM(A1)");
        assert!(!st.audit_logs.iter().any(|e| e.detail.contains('\0')));

        // 1. Any edit or delete attempt MUST return 405 AUDIT_LOG_IMMUTABLE
        assert_eq!(st.dispatch_at(&mk_req("DELETE", "/v1/ops/audit-logs/1", &[("Authorization", &hdr)], Value::Null), NOW).status, "405 Method Not Allowed");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/ops/audit-logs/1", &[("Authorization", &hdr)], json!({ "detail": "hacked" })), NOW).status, "405 Method Not Allowed");
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/ops/audit-logs", &[("Authorization", &hdr)], json!({})), NOW).status, "405 Method Not Allowed");

        // 2. Filtering, pagination, entity chips, and CWE-1236 safe CSV export
        let mut list_req = mk_req("GET", "/v1/ops/audit-logs", &[("Authorization", &hdr)], Value::Null);
        list_req.query = "outlet_id=out-main&page=1&page_size=10".to_owned();
        let lr = st.dispatch_at(&list_req, NOW);
        assert!(lr.status == "200 OK" && lr.body.contains("\"immutable\":true") && lr.body.contains("ORD-1") && !lr.body.contains("ITEM-9"));

        let ent = st.dispatch_at(&mk_req("GET", "/v1/ops/audit-logs/entities", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(ent.body.contains("order.void") && ent.body.contains("menu.edit"));

        let csv = st.dispatch_at(&mk_req("GET", "/v1/ops/audit-logs/export.csv", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(csv.body.contains("entry_hash") && csv.body.contains("'=SUM(A1)")); // CWE-1236 neutralized

        // 3. Hash chain verifies cleanly before tamper & detects 1-char edit with 409
        let ok_ver = st.dispatch_at(&mk_req("GET", "/v1/ops/audit-logs/verify", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(ok_ver.status == "200 OK" && ok_ver.body.contains("\"valid\":true"));

        st.audit_logs[1].detail = "TAMPERED".to_owned();
        let bad_ver = st.dispatch_at(&mk_req("GET", "/v1/ops/audit-logs/verify", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(bad_ver.status == "409 Conflict" && bad_ver.body.contains("ENTRY_HASH_TAMPERED"));

        // 4. Safe proxy-hop IP resolution check
        let peer: Option<std::net::IpAddr> = Some("10.0.0.2".parse().unwrap());
        assert_eq!(
            audit_log_routes::pick_client_ip(Some("9.9.9.9, 1.1.1.1, 10.0.0.9"), None, peer, 2, false),
            Some("1.1.1.1".parse().unwrap())
        );
    }

    #[test]
    fn feature_5_dpdp_consent_parental_gate_export_and_live_erasure_keeps_gst_bills() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Create customer + paid GST order with customer phone
        let cust = st.dispatch_at(
            &mk_req("POST", "/v1/customers", &[("Authorization", &hdr)], json!({ "name": "Riya Verma", "phone": "+91 9876543210", "email": "riya@example.com", "gstin": "09ABCDE1234F1Z5" })),
            NOW,
        );
        let cid = serde_json::from_str::<Value>(&cust.body).unwrap()["customer"]["id"].as_str().unwrap().to_owned();
        let ord = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/orders",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "payment_method": "cash",
                    "customer_phone": "9876543210",
                    "items": [{ "item_name": "Chai", "station": "hot", "notes": "", "unit_price_paise": 10000, "qty": 1, "tax_bps": 500 }]
                }),
            ),
            NOW,
        );
        let oid = serde_json::from_str::<Value>(&ord.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let paid = st.dispatch_at(
            &mk_req("POST", &format!("/v1/orders/{oid}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })),
            NOW,
        );
        let inv_no = serde_json::from_str::<Value>(&paid.body).unwrap()["order"]["invoice_no"].as_str().unwrap().to_owned();

        // 1. Minor consent without parental_consent_ack MUST fail
        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", "/v1/dpdp/consent", &[("Authorization", &hdr)], json!({ "customer_id": cid, "dpdp_consent": true, "is_minor_flag": true, "parental_consent_ack": false })),
                NOW,
            ).status,
            "422 Unprocessable Entity"
        );
        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", "/v1/dpdp/consent", &[("Authorization", &hdr)], json!({ "customer_id": cid, "dpdp_consent": true, "is_minor_flag": false })),
                NOW,
            ).status,
            "201 Created"
        );

        // 2. Open DPDP erasure request & test Right-to-Access export
        assert_eq!(
            st.dispatch_at(
                &mk_req("POST", "/v1/dpdp/requests", &[("Authorization", &hdr)], json!({ "customer_id": cid, "request_type": "erasure", "reason": "Remove my contact info" })),
                NOW,
            ).status,
            "201 Created"
        );
        let mut exp_req = mk_req("GET", "/v1/dpdp/export", &[("Authorization", &hdr)], Value::Null);
        exp_req.query = format!("customer_id={cid}");
        let exp = st.dispatch_at(&exp_req, NOW);
        assert!(exp.status == "200 OK" && exp.body.contains("Riya Verma") && exp.body.contains(&inv_no));

        // 3. Execute live erasure: scrubs customer PII & order phone, retains GST invoice + totals, stores zero PII in receipt/audit
        let erased = st.dispatch_at(
            &mk_req("POST", "/v1/dpdp/erase-customer", &[("Authorization", &hdr)], json!({ "customer_id": cid, "reason": "Verified DPDP 2023 request" })),
            NOW + 10,
        );
        assert_eq!(erased.status, "200 OK");
        assert!(erased.body.contains("\"invoices_retained_count\":1") && erased.body.contains("\"orders_scrubbed_count\":1"));
        assert!(!erased.body.contains("Riya") && !erased.body.contains("9876543210"));

        let c_after = &st.tools.customers[&cid];
        assert_eq!(c_after.name, "[ERASED-DPDP]");
        assert!(c_after.phone.is_empty() && c_after.email.is_empty());

        let o_after = &st.orders[&oid];
        assert!(o_after.customer_phone.is_none());
        assert_eq!(o_after.invoice_no.as_deref(), Some(inv_no.as_str()));
        assert_eq!(o_after.pricing.grand_total_paise, 10_500);
        assert!(st.dpdp.requests.values().all(|r| r.status == "completed"));
    }

    #[test]
    fn feature_6_signed_bill_and_track_links_purpose_isolation_views_expiry_and_revoke() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        let ord = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/orders",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "payment_method": "cash",
                    "customer_phone": "9876543210",
                    "items": [{ "item_name": "Chai", "station": "hot", "notes": "", "unit_price_paise": 5000, "qty": 2, "tax_bps": 500 }]
                }),
            ),
            NOW,
        );
        let oid = serde_json::from_str::<Value>(&ord.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })), NOW);

        // Issue bill link (max_views=1) and tracking link
        let bill_sign = st.dispatch_at(&mk_req("POST", "/v1/links/sign", &[("Authorization", &hdr)], json!({ "kind": "bill", "resource_id": oid, "ttl_secs": 300, "max_views": 1 })), NOW);
        let bill_tok = serde_json::from_str::<Value>(&bill_sign.body).unwrap()["token"].as_str().unwrap().to_owned();
        let track_sign = st.dispatch_at(&mk_req("POST", "/v1/links/sign", &[("Authorization", &hdr)], json!({ "kind": "track", "resource_id": oid, "ttl_secs": 600 })), NOW);
        let track_tok = serde_json::from_str::<Value>(&track_sign.body).unwrap()["token"].as_str().unwrap().to_owned();

        // Cross-purpose replay MUST fail with 401
        assert_eq!(st.dispatch_at(&mk_req("GET", &format!("/v1/public/bill/{track_tok}"), &[], Value::Null), NOW + 1).status, "401 Unauthorized");
        assert_eq!(st.dispatch_at(&mk_req("GET", &format!("/v1/public/track/{bill_tok}"), &[], Value::Null), NOW + 1).status, "401 Unauthorized");

        // Bill resolves with no-store & strips customer phone; 2nd view blocked by max_views=1
        let br = st.dispatch_at(&mk_req("GET", &format!("/v1/public/bill/{bill_tok}"), &[], Value::Null), NOW + 2);
        assert_eq!(br.status, "200 OK");
        assert!(br.extra_headers.iter().any(|(k, v)| k == "Cache-Control" && v == "no-store"));
        assert!(!br.body.contains("9876543210") && br.body.contains("\"grand_total_paise\":10500"));
        assert_eq!(st.dispatch_at(&mk_req("GET", &format!("/bill/{bill_tok}"), &[], Value::Null), NOW + 3).status, "410 Gone");

        // Track resolves without prices or phone; expiry (>600s) and manual revoke return 410 Gone
        let tr = st.dispatch_at(&mk_req("GET", &format!("/track/{track_tok}"), &[], Value::Null), NOW + 2);
        assert_eq!(tr.status, "200 OK");
        assert!(!tr.body.contains("9876543210") && !tr.body.contains("grand_total_paise"));
        assert_eq!(st.dispatch_at(&mk_req("GET", &format!("/track/{track_tok}"), &[], Value::Null), NOW + 601).status, "410 Gone");

        let rev = st.dispatch_at(&mk_req("POST", "/v1/links/revoke", &[("Authorization", &hdr)], json!({ "token": track_tok })), NOW + 5);
        assert!(rev.status == "200 OK" && rev.body.contains("\"revoked_count\":1"));
        assert_eq!(st.dispatch_at(&mk_req("GET", &format!("/track/{track_tok}"), &[], Value::Null), NOW + 6).status, "410 Gone");
    }

    #[test]
    fn feature_7_live_dashboard_kpis_trends_red_flags_aging_cadence_and_prefs() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Paid order + pending high cash entry + overdue payable
        let ord = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/orders",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "payment_method": "upi",
                    "items": [{ "item_name": "Paneer Roll", "station": "grill", "notes": "", "unit_price_paise": 20000, "qty": 1, "tax_bps": 500 }]
                }),
            ),
            NOW,
        );
        let oid = serde_json::from_str::<Value>(&ord.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })), NOW);
        let _ = st.dispatch_at(&mk_req("POST", "/v1/cash/entries", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "category": "petty_expense", "amount_paise": 80000, "direction": "out" })), NOW);
        let _ = st.dispatch_at(&mk_req("POST", "/v1/finance/party-invoices", &[("Authorization", &hdr)], json!({ "kind": "payable", "party_name": "Dairy Co", "amount_paise": 50000, "due_date": "2020-01-01" })), NOW);

        let sum = st.dispatch_at(&mk_req("GET", "/v1/dashboard/summary", &[("Authorization", &hdr)], Value::Null), NOW);
        assert_eq!(sum.status, "200 OK");
        assert!(sum.body.contains("\"net_sales_paise\":20000") && sum.body.contains("\"cgst_paise\":500") && sum.body.contains("\"sgst_paise\":500"));
        assert!(sum.body.contains("\"pending_approvals_count\":1") && sum.body.contains("\"last_sold_items\":[{\"invoice_no\":"));

        let tr = st.dispatch_at(&mk_req("GET", "/v1/dashboard/trends", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(tr.status == "200 OK" && tr.body.contains("\"bar_pct\":100"));

        let rf = st.dispatch_at(&mk_req("GET", "/v1/dashboard/red-flags", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(rf.status == "200 OK" && rf.body.contains("CRITICAL") && rf.body.contains("Overdue Payable"));

        let ag = st.dispatch_at(&mk_req("GET", "/v1/dashboard/aging", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(ag.status == "200 OK" && ag.body.contains("\"overdue_paise\":50000"));

        let cad = st.dispatch_at(&mk_req("GET", "/v1/dashboard/cadence", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(cad.status == "200 OK" && cad.body.contains("DAILY") && cad.body.contains("QUARTERLY"));

        assert_eq!(
            st.dispatch_at(&mk_req("PUT", "/v1/dashboard/preferences", &[("Authorization", &hdr)], json!({ "visible_widgets": ["sales", "gst"], "compact_mode": true })), NOW).status,
            "200 OK"
        );
    }

    #[test]
    fn feature_8_sales_report_categories_top_items_monthly_zreport_and_bill_patch() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Create two paid orders (Masala Chai & Paneer Tikka Roll)
        let o1 = st.dispatch_at(
            &mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "payment_method": "cash", "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 3, "tax_bps": 500 }] })),
            NOW,
        );
        let o1_id = serde_json::from_str::<Value>(&o1.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o1_id}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })), NOW);

        let o2 = st.dispatch_at(
            &mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "payment_method": "upi", "items": [{ "item_name": "Paneer Tikka Roll", "station": "grill", "notes": "", "unit_price_paise": 22000, "qty": 1, "tax_bps": 500 }] })),
            NOW,
        );
        let o2_id = serde_json::from_str::<Value>(&o2.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o2_id}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })), NOW);

        let sr = st.dispatch_at(&mk_req("GET", "/v1/reports/sales", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(sr.status == "200 OK" && sr.body.contains("\"order_count\":2") && sr.body.contains("\"by_hour_ist\"") && sr.body.contains("\"avg_order_value_paise\""));

        let cat = st.dispatch_at(&mk_req("GET", "/v1/reports/sales/categories", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(cat.status == "200 OK" && cat.body.contains("Beverages") && cat.body.contains("Kitchen Specials"));

        let top = st.dispatch_at(&mk_req("GET", "/v1/reports/sales/top-items", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(top.status == "200 OK" && top.body.contains("Paneer Tikka Roll") && top.body.contains("\"share_bps\""));

        let mo = st.dispatch_at(&mk_req("GET", "/v1/reports/sales/monthly", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(mo.status == "200 OK" && mo.body.contains("\"months\":["));

        // Z-Report strips control bytes & renders BHOJANTRA header
        assert!(!sales_reports_routes::sanitize_print_text("ESC\x1b[31mSAFE\x07", 32).contains('\x1b'));
        let mut zr_req = mk_req("GET", "/v1/reports/z-report", &[("Authorization", &hdr)], Value::Null);
        zr_req.query = "width=58".to_owned();
        let zr = st.dispatch_at(&zr_req, NOW);
        assert!(zr.status == "200 OK" && zr.body.contains("BHOJANTRA") && zr.body.contains("\"width_cols\":32"));

        // Bill patch updates payment_method with mandatory reason & leaves totals intact
        let pb = st.dispatch_at(&mk_req("PATCH", &format!("/v1/reports/bills/{o1_id}"), &[("Authorization", &hdr)], json!({ "payment_method": "card", "reason": "wrong tender" })), NOW);
        assert!(pb.status == "200 OK" && st.orders[&o1_id].payment_method == "card");
        assert_eq!(st.orders[&o1_id].pricing.taxable_paise, 12_000);
    }

    #[test]
    fn feature_9_gst_report_slabs_hsn_b2b_b2cs_gstr1_gstr3b_and_csv() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Register a B2B customer with GSTIN & create one B2B + one B2C paid order
        let _ = st.dispatch_at(
            &mk_req("POST", "/v1/customers", &[("Authorization", &hdr)], json!({ "name": "Acme Corp", "phone": "9988776655", "gstin": "09AAACA1234A1Z5" })),
            NOW,
        );
        let b2b = st.dispatch_at(
            &mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "payment_method": "card", "customer_phone": "9988776655", "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 10000, "qty": 2, "tax_bps": 500 }] })),
            NOW,
        );
        let b2b_id = serde_json::from_str::<Value>(&b2b.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{b2b_id}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })), NOW);

        let b2c = st.dispatch_at(
            &mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "payment_method": "cash", "inter_state_igst": true, "items": [{ "item_name": "Paneer Tikka Roll", "station": "grill", "notes": "", "unit_price_paise": 10000, "qty": 1, "tax_bps": 1800 }] })),
            NOW,
        );
        let b2c_id = serde_json::from_str::<Value>(&b2c.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{b2c_id}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })), NOW);

        let gst = st.dispatch_at(&mk_req("GET", "/v1/reports/gst", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(gst.status == "200 OK" && gst.body.contains("\"total_gst_paise\":2800") && gst.body.contains("\"b2b_count\":1") && gst.body.contains("2101") && gst.body.contains("996331"));

        let g1 = st.dispatch_at(&mk_req("GET", "/v1/reports/gst/gstr1", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(g1.status == "200 OK" && g1.body.contains("09AAACA1234A1Z5") && g1.body.contains("\"issued\":2"));

        let g3 = st.dispatch_at(&mk_req("GET", "/v1/reports/gst/gstr3b", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(g3.status == "200 OK" && g3.body.contains("\"total_output_gst_paise\":2800") && g3.body.contains("\"net_cash_payable_paise\":2800"));

        let mo = st.dispatch_at(&mk_req("GET", "/v1/reports/gst/monthly", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(mo.status == "200 OK" && mo.body.contains("\"gst_paise\":2800"));

        let csv = st.dispatch_at(&mk_req("GET", "/v1/reports/gst/export.csv", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(csv.status == "200 OK" && csv.body.contains("customer_gstin,supply_type") && csv.body.contains("INTER_STATE"));
    }

    #[test]
    fn feature_10_expense_report_types_idempotency_noself_monthly_and_csv() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Setup Manager (out-main) and Biller (out-main) accounts
        let mut mgr_acct = st.auth.accounts["usr-founder"].clone();
        mgr_acct.user_id = "usr-mgr-exp".into();
        mgr_acct.role = bhojantra_core::Role::Manager;
        mgr_acct.assigned_outlets = vec!["out-main".into()];
        st.auth.accounts.insert("usr-mgr-exp".into(), mgr_acct.clone());
        let (mtok, _) = st.auth.issue_session(&mgr_acct, "management", NOW, true);
        let mhdr = format!("Bearer {mtok}");

        let mut stf_acct = st.auth.accounts["usr-founder"].clone();
        stf_acct.user_id = "usr-stf-exp".into();
        stf_acct.role = bhojantra_core::Role::Biller;
        stf_acct.assigned_outlets = vec!["out-main".into()];
        st.auth.accounts.insert("usr-stf-exp".into(), stf_acct.clone());
        let (stok, _) = st.auth.issue_session(&stf_acct, "employee", NOW, true);
        let shdr = format!("Bearer {stok}");

        // 1. Expense types: defaults present, create custom, duplicate 409, delete unused 200
        let tl = st.dispatch_at(&mk_req("GET", "/v1/expenses/types", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(tl.status == "200 OK" && tl.body.contains("et-raw-materials"));
        let tc = st.dispatch_at(&mk_req("POST", "/v1/expenses/types", &[("Authorization", &hdr)], json!({ "title": "Coffee Beans" })), NOW);
        assert_eq!(tc.status, "201 Created");
        let et_id = serde_json::from_str::<Value>(&tc.body).unwrap()["type"]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/expenses/types", &[("Authorization", &hdr)], json!({ "title": "coffee beans" })), NOW).status,
            "409 Conflict"
        );
        let unused = st.dispatch_at(&mk_req("POST", "/v1/expenses/types", &[("Authorization", &hdr)], json!({ "title": "Unused Cat" })), NOW);
        let unused_id = serde_json::from_str::<Value>(&unused.body).unwrap()["type"]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            st.dispatch_at(&mk_req("DELETE", &format!("/v1/expenses/types/{unused_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status,
            "200 OK"
        );

        // 2. Manager submits expense even with auto_approve:true -> stays pending (NoSelf enforced)
        let e1 = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/expenses",
                &[("Authorization", &mhdr)],
                json!({
                    "outlet_id": "out-main",
                    "expense_type_id": et_id,
                    "title": "=CMD|' /C calc'!A0 Espresso Roast",
                    "paid_to": "Roaster Co",
                    "expense_date": "2026-12-15",
                    "amount_paise": 50000,
                    "paid_from_cash": true,
                    "department": "Barista",
                    "client_request_id": "crid-exp-1",
                    "auto_approve": true
                }),
            ),
            NOW,
        );
        assert_eq!(e1.status, "201 Created");
        let e1_json: Value = serde_json::from_str(&e1.body).unwrap();
        let e1_id = e1_json["expense"]["id"].as_str().unwrap().to_owned();
        assert_eq!(e1_json["expense"]["status"], "pending");

        // Idempotent replay returns same ID; different outlet clashes with 409
        let replay = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/expenses",
                &[("Authorization", &mhdr)],
                json!({ "outlet_id": "out-main", "title": "Retry", "amount_paise": 50000, "client_request_id": "crid-exp-1" }),
            ),
            NOW,
        );
        assert!(replay.status == "200 OK" && replay.body.contains(&e1_id) && replay.body.contains("\"idempotent_replay\":true"));
        assert_eq!(
            st.dispatch_at(
                &mk_req(
                    "POST",
                    "/v1/expenses",
                    &[("Authorization", &hdr)],
                    json!({ "outlet_id": "out-north", "title": "Clash", "amount_paise": 50000, "client_request_id": "crid-exp-1" }),
                ),
                NOW,
            ).status,
            "409 Conflict"
        );

        // In-use expense type cannot be deleted (422)
        assert_eq!(
            st.dispatch_at(&mk_req("DELETE", &format!("/v1/expenses/types/{et_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status,
            "422 Unprocessable Entity"
        );

        // Biller can read /mine, cannot decide (403); Manager cannot self-approve (403)
        let _ = st.dispatch_at(
            &mk_req("POST", "/v1/expenses", &[("Authorization", &shdr)], json!({ "outlet_id": "out-main", "title": "Milk Run", "expense_date": "2026-12-16", "amount_paise": 12000 })),
            NOW,
        );
        assert!(st.dispatch_at(&mk_req("GET", "/v1/expenses/mine", &[("Authorization", &shdr)], Value::Null), NOW).body.contains("Milk Run"));
        assert_eq!(
            st.dispatch_at(&mk_req("POST", &format!("/v1/expenses/{e1_id}/decide"), &[("Authorization", &shdr)], json!({ "approve": true })), NOW).status,
            "403 Forbidden"
        );
        let self_app = st.dispatch_at(&mk_req("POST", &format!("/v1/expenses/{e1_id}/decide"), &[("Authorization", &mhdr)], json!({ "approve": true })), NOW);
        assert!(self_app.status == "403 Forbidden" && self_app.body.contains("NO_SELF_APPROVAL"), "self_app: {} {}", self_app.status, self_app.body);

        // Reject without reason -> 400; Founder approves with partial sanction 45000 -> 200; double decide -> 409; delete -> 409
        assert_eq!(
            st.dispatch_at(&mk_req("POST", &format!("/v1/expenses/{e1_id}/decide"), &[("Authorization", &hdr)], json!({ "approve": false, "note": "" })), NOW).status,
            "400 Bad Request"
        );
        let dec = st.dispatch_at(
            &mk_req("POST", &format!("/v1/expenses/{e1_id}/decide"), &[("Authorization", &hdr)], json!({ "approve": true, "sanctioned_amount_paise": 45000, "note": "bill discount" })),
            NOW,
        );
        assert!(dec.status == "200 OK" && dec.body.contains("\"paid_status\":\"paid\"") && dec.body.contains("\"sanctioned_amount_paise\":45000"));
        assert_eq!(
            st.dispatch_at(&mk_req("POST", &format!("/v1/expenses/{e1_id}/decide"), &[("Authorization", &hdr)], json!({ "approve": false, "note": "too late" })), NOW).status,
            "409 Conflict"
        );
        assert_eq!(
            st.dispatch_at(&mk_req("DELETE", &format!("/v1/expenses/{e1_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status,
            "409 Conflict"
        );

        // 3. Period lock blocks expense creation in locked month (2026-11)
        let _ = st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "month_key": "2026-11" })), NOW);
        let locked = st.dispatch_at(
            &mk_req("POST", "/v1/expenses", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "title": "Late Bill", "expense_date": "2026-11-20", "amount_paise": 5000 })),
            NOW,
        );
        assert!(locked.status == "409 Conflict" && locked.body.contains("PERIOD_LOCKED"));

        // 4. Add one cash-out entry + one utility reading -> verify unified report, monthly & CWE-1236 CSV
        let ce = st.dispatch_at(
            &mk_req("POST", "/v1/cash/entries", &[("Authorization", &mhdr)], json!({ "outlet_id": "out-main", "category": "petty_expense", "amount_paise": 10000, "direction": "out", "note": "Ice bags" })),
            NOW,
        );
        let cid = serde_json::from_str::<Value>(&ce.body).unwrap()["entry"]["id"].as_u64().unwrap();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/cash/entries/{cid}/decide"), &[("Authorization", &hdr)], json!({ "approve": true })), NOW);
        let _ = st.dispatch_at(
            &mk_req("POST", "/v1/erp/utilities/reading", &[("Authorization", &hdr)], json!({
                "outlet_id": "out-main", "business_date": "2026-12-15",
                "elec_open_kwh_x10": 100, "elec_close_kwh_x10": 200, "elec_tariff_paise_per_kwh": 1000,
                "gas_open_kg_x10": 0, "gas_close_kg_x10": 0, "gas_tariff_paise_per_kg": 0,
                "water_open_kl_x10": 0, "water_close_kl_x10": 0, "water_tariff_paise_per_kl": 0
            })),
            NOW,
        );

        let rpt = st.dispatch_at(&mk_req("GET", "/v1/reports/expenses", &[("Authorization", &hdr)], Value::Null), NOW);
        // 45000 approved direct + 10000 cash out + 10000 electricity (10 kWh * 1000 paise) = 65000; 1 pending = 12000
        assert!(
            rpt.status == "200 OK"
                && rpt.body.contains("\"total_expenses_paise\":65000")
                && rpt.body.contains("\"direct_expenses_paise\":45000")
                && rpt.body.contains("\"cash_out_paise\":10000")
                && rpt.body.contains("\"utilities_paise\":10000")
                && rpt.body.contains("\"pending_count\":1")
                && rpt.body.contains("\"pending_amount_paise\":12000"),
            "unexpected report: {}",
            rpt.body
        );

        let mut mo_req = mk_req("GET", "/v1/reports/expenses/monthly", &[("Authorization", &hdr)], Value::Null);
        mo_req.query = "year=2026".to_owned();
        let mo = st.dispatch_at(&mo_req, NOW);
        assert!(mo.status == "200 OK" && mo.body.contains("\"month\":12") && mo.body.contains("\"total_expenses_paise\":65000"));

        let csv = st.dispatch_at(&mk_req("GET", "/v1/reports/expenses/export.csv", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(csv.status == "200 OK" && csv.body.contains("'=CMD|") && csv.body.contains("450.00"));

        // 5. Atomic save/reload round-trip
        let tmp_dir = std::env::temp_dir().join(format!("bhojantra-exp-test-{NOW}"));
        let p = tmp_dir.join("bhojantra_expenses.json");
        st.expenses.save_atomic(&p).unwrap();
        let loaded = expense_reports_routes::ExpenseState::load_from(&p).unwrap();
        assert_eq!(loaded.expenses.len(), 2);
        assert!(loaded.types.contains_key(&et_id));
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn feature_11_safe_csv_export_hub_bom_download_rbac_audit_and_cwe1236() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Setup Biller (out-main) and Manager (out-main only)
        let mut stf_acct = st.auth.accounts["usr-founder"].clone();
        stf_acct.user_id = "usr-stf-csv".into();
        stf_acct.role = bhojantra_core::Role::Biller;
        stf_acct.assigned_outlets = vec!["out-main".into()];
        st.auth.accounts.insert("usr-stf-csv".into(), stf_acct.clone());
        let (stok, _) = st.auth.issue_session(&stf_acct, "employee", NOW, true);
        let shdr = format!("Bearer {stok}");

        let mut mgr_acct = st.auth.accounts["usr-founder"].clone();
        mgr_acct.user_id = "usr-mgr-csv".into();
        mgr_acct.role = bhojantra_core::Role::Manager;
        mgr_acct.assigned_outlets = vec!["out-main".into()];
        st.auth.accounts.insert("usr-mgr-csv".into(), mgr_acct.clone());
        let (mtok, _) = st.auth.issue_session(&mgr_acct, "management", NOW, true);
        let mhdr = format!("Bearer {mtok}");

        // 1. Catalog lists all 18 safe CSV export resources
        let cat = st.dispatch_at(&mk_req("GET", "/v1/exports/csv/resources", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(cat.status == "200 OK" && cat.body.contains("\"count\":18") && cat.body.contains("\"cwe_1236_protected\":true"));

        // 2. Seed formula-injection + Hindi/₹ customer & two outlet sales (out-main + out-north)
        let _ = st.dispatch_at(
            &mk_req("POST", "/v1/customers", &[("Authorization", &hdr)], json!({
                "name": "  =HYPERLINK(\"http://evil\",\"चाय ₹50\")",
                "phone": "9876543210",
                "email": "guest@example.com"
            })),
            NOW,
        );
        let om = st.dispatch_at(
            &mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "payment_method": "cash", "items": [{ "item_name": "Chai", "station": "hot", "notes": "", "unit_price_paise": 5000, "qty": 1, "tax_bps": 500 }] })),
            NOW,
        );
        let om_id = serde_json::from_str::<Value>(&om.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{om_id}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })), NOW);

        let on = st.dispatch_at(
            &mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({ "outlet_id": "out-north", "payment_method": "upi", "items": [{ "item_name": "Coffee", "station": "hot", "notes": "", "unit_price_paise": 8000, "qty": 1, "tax_bps": 500 }] })),
            NOW,
        );
        let on_id = serde_json::from_str::<Value>(&on.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{on_id}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })), NOW);

        // 3. JSON envelope mode verifies SHA-256, BOM, CWE-1236 neutralization & PII masking via POST
        let exp = st.dispatch_at(
            &mk_req("POST", "/v1/exports/csv", &[("Authorization", &hdr)], json!({ "resource": "customers", "delimiter": ";", "redact_pii": true, "bom": true })),
            NOW,
        );
        assert_eq!(exp.status, "200 OK");
        let ej: Value = serde_json::from_str(&exp.body).unwrap();
        let csv_body = ej["csv"].as_str().unwrap();
        assert!(csv_body.starts_with('\u{FEFF}'));
        assert!(csv_body.contains("'=HYPERLINK") && csv_body.contains("चाय ₹50"));
        assert!(csv_body.contains("XXXXXX3210") && csv_body.contains("***@example.com"));
        let expected_sha = bhojantra_core::security::hex_encode(&bhojantra_core::security::sha256(csv_body.as_bytes()));
        assert_eq!(ej["sha256"].as_str().unwrap(), expected_sha);

        // 4. Raw download mode (`?download=1`) returns proper text/csv attachment headers & CRLF
        let mut dl_req = mk_req("GET", "/v1/exports/csv/sales", &[("Authorization", &mhdr)], Value::Null);
        dl_req.query = "download=1".to_owned();
        let dl = st.dispatch_at(&dl_req, NOW);
        assert_eq!(dl.status, "200 OK");
        assert!(dl.body.starts_with('\u{FEFF}') && dl.body.contains("\r\n"));
        // Manager assigned only to out-main sees out-main row, NOT out-north row
        assert!(dl.body.contains("out-main") && !dl.body.contains("out-north"));
        let hdr_get = |k: &str| dl.extra_headers.iter().find(|(hk, _)| hk.eq_ignore_ascii_case(k)).map(|(_, hv)| hv.as_str());
        assert_eq!(hdr_get("Content-Type"), Some("text/csv; charset=utf-8"));
        assert_eq!(hdr_get("Cache-Control"), Some("private, no-store"));
        assert!(hdr_get("Content-Disposition").unwrap().contains("attachment; filename=\"bhojantra-sales.csv\""));
        assert_eq!(hdr_get("X-Export-Row-Count"), Some("1"));

        // 5. RBAC blocks Biller from sensitive exports; unknown resource returns 404
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/exports/csv/audit_logs", &[("Authorization", &shdr)], Value::Null), NOW).status, "403 Forbidden");
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/exports/csv/ledger", &[("Authorization", &shdr)], Value::Null), NOW).status, "403 Forbidden");
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/exports/csv/employees", &[("Authorization", &shdr)], Value::Null), NOW).status, "403 Forbidden");
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/exports/csv/unknown", &[("Authorization", &hdr)], Value::Null), NOW).status, "404 Not Found");

        // 6. Audit log records every export with row count + SHA-256 prefix
        assert!(st.audit_logs.iter().any(|a| a.action == "export.csv" && a.target == "sales" && a.detail.contains("rows=1;sha256=")));
    }

    #[test]
    fn feature_12_excel_import_preview_confirm_undo_templates_and_xlsx_export() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Setup Manager (cannot import cash -> 403)
        let mut mgr_acct = st.auth.accounts["usr-founder"].clone();
        mgr_acct.user_id = "usr-mgr-xl".into();
        mgr_acct.role = bhojantra_core::Role::Manager;
        mgr_acct.assigned_outlets = vec!["out-main".into()];
        st.auth.accounts.insert("usr-mgr-xl".into(), mgr_acct.clone());
        let (mtok, _) = st.auth.issue_session(&mgr_acct, "management", NOW, true);
        let mhdr = format!("Bearer {mtok}");

        // 1. Download template (.xlsx binary via ?download=1 + JSON base64 envelope)
        let mut tpl_dl = mk_req("GET", "/v1/imports/excel/templates/cash", &[("Authorization", &hdr)], Value::Null);
        tpl_dl.query = "download=1".to_owned();
        let bin_resp = st.dispatch_at(&tpl_dl, NOW);
        assert_eq!(bin_resp.status, "200 OK");
        let tpl_bytes = bin_resp.raw_body.expect("binary xlsx bytes");
        assert!(tpl_bytes.starts_with(b"PK"));

        let tpl_json = st.dispatch_at(&mk_req("GET", "/v1/imports/excel/templates/menu_items", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(tpl_json.status == "200 OK" && tpl_json.body.contains("spreadsheetml.sheet") && tpl_json.body.contains("data_base64"));

        // 2. Manager blocked from cash import (403); macro .xlsm rejected (422)
        let b64_cash = bhojantra_core::xlsx_io::encode_base64_std(&tpl_bytes);
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/imports/excel/preview", &[("Authorization", &mhdr)], json!({ "kind": "cash", "outlet_id": "out-main", "filename": "c.xlsx", "data_base64": b64_cash })), NOW).status,
            "403 Forbidden"
        );
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/imports/excel/preview", &[("Authorization", &hdr)], json!({ "kind": "cash", "outlet_id": "out-main", "filename": "evil.xlsm", "data_base64": b64_cash })), NOW).status,
            "422 Unprocessable Entity"
        );

        // 3. Staged cash import: preview (zero live writes) -> confirm (pending!) -> undo (offsetting reversals, zero hard deletes)
        let pre = st.dispatch_at(
            &mk_req("POST", "/v1/imports/excel/preview", &[("Authorization", &hdr)], json!({ "kind": "cash", "outlet_id": "out-main", "filename": "cash.xlsx", "data_base64": b64_cash })),
            NOW,
        );
        assert_eq!(pre.status, "201 Created");
        let pj: Value = serde_json::from_str(&pre.body).unwrap();
        let bid = pj["batch"]["id"].as_str().unwrap().to_owned();
        assert_eq!(pj["batch"]["valid_count"], 2);
        assert_eq!(st.cash_entries.len(), 0); // Nothing written during preview

        let conf = st.dispatch_at(&mk_req("POST", &format!("/v1/imports/excel/batches/{bid}/confirm"), &[("Authorization", &hdr)], json!({})), NOW);
        assert!(conf.status == "200 OK" && conf.body.contains("\"committed_count\":2"));
        assert_eq!(st.cash_entries.len(), 2);
        assert!(st.cash_entries.iter().all(|c| c.status == "pending")); // Always pending for NoSelf

        // Undo requires >=5 char reason; creates 2 offsetting reversal entries (total 4, zero hard deletes)
        assert_eq!(
            st.dispatch_at(&mk_req("POST", &format!("/v1/imports/excel/batches/{bid}/undo"), &[("Authorization", &hdr)], json!({ "reason": "no" })), NOW).status,
            "400 Bad Request"
        );
        let undo = st.dispatch_at(&mk_req("POST", &format!("/v1/imports/excel/batches/{bid}/undo"), &[("Authorization", &hdr)], json!({ "reason": "wrong outlet sheet uploaded" })), NOW);
        assert!(undo.status == "200 OK" && undo.body.contains("\"reversals_created\":2"));
        assert_eq!(st.cash_entries.len(), 4);
        assert!(st.cash_entries.iter().any(|c| c.note.contains(&format!("REVERSAL[{bid}]"))));

        // 4. Period-locked expense CSV import flags error & blocks confirm until skip_invalid:true
        let _ = st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "month_key": "2026-11" })), NOW);
        let exp_csv = "expense_date,category,title,paid_to,amount_inr,receipt_ref,department\n2026-11-10,et-misc,Old Bill,Vendor,100.00,R1,Ops\n2026-12-18,et-misc,Good Bill,Vendor,250.50,R2,Ops\n";
        let ep = st.dispatch_at(&mk_req("POST", "/v1/imports/excel/preview", &[("Authorization", &hdr)], json!({ "kind": "expenses", "outlet_id": "out-main", "filename": "exp.csv", "csv_text": exp_csv })), NOW);
        let ebid = serde_json::from_str::<Value>(&ep.body).unwrap()["batch"]["id"].as_str().unwrap().to_owned();
        assert_eq!(serde_json::from_str::<Value>(&ep.body).unwrap()["batch"]["locked_period_count"], 1);
        assert_eq!(
            st.dispatch_at(&mk_req("POST", &format!("/v1/imports/excel/batches/{ebid}/confirm"), &[("Authorization", &hdr)], json!({})), NOW).status,
            "422 Unprocessable Entity"
        );
        let ec = st.dispatch_at(&mk_req("POST", &format!("/v1/imports/excel/batches/{ebid}/confirm"), &[("Authorization", &hdr)], json!({ "skip_invalid": true })), NOW);
        assert!(ec.status == "200 OK" && ec.body.contains("\"committed_count\":1"));
        assert!(st.expenses.expenses.values().any(|e| e.title == "Good Bill" && e.is_imported && e.sanctioned_amount_paise == 25_050));

        // 5. XLSX export of expenses returns valid OOXML ZIP and parses back cleanly
        let mut xdl = mk_req("GET", "/v1/exports/xlsx/expenses", &[("Authorization", &hdr)], Value::Null);
        xdl.query = "download=1".to_owned();
        let xresp = st.dispatch_at(&xdl, NOW);
        assert_eq!(xresp.status, "200 OK");
        let parsed = bhojantra_core::xlsx_io::parse_tabular_xlsx("exp.xlsx", xresp.raw_body.as_ref().unwrap()).unwrap();
        assert_eq!(parsed.rows.len(), 1);
        assert!(parsed.rows[0].cells.iter().any(|c| c == "Good Bill"));

        // 6. Persist/reload round-trip of import batch audit state
        let tmp_dir = std::env::temp_dir().join(format!("bhojantra-xl-test-{NOW}"));
        let p = tmp_dir.join("bhojantra_excel_imports.json");
        st.excel_imports.save_atomic(&p).unwrap();
        let loaded = excel_io_routes::ExcelImportState::load_from(&p).unwrap();
        assert_eq!(loaded.batches.len(), 2);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn feature_13_menu_categories_hierarchy_unique_reorder_xss_and_safe_delete() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // 1. Seeded categories enriched with linked_item_count
        let lst = st.dispatch_at(&mk_req("GET", "/v1/catalog/categories", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(lst.status == "200 OK" && lst.body.contains("Beverages") && lst.body.contains("\"linked_item_count\":"));

        // 2. Duplicate name rejected (409); unsafe javascript: URL rejected (422); bad hex rejected (422)
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/categories", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "beverages" })), NOW).status,
            "409 Conflict"
        );
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/categories", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "XSS", "image_url": "javascript:alert(1)" })), NOW).status,
            "422 Unprocessable Entity"
        );
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/categories", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "BadHex", "color_hex": "red" })), NOW).status,
            "422 Unprocessable Entity"
        );

        // 3. Create parent -> child hierarchy; detect cycle on PATCH parent_id
        let p = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/categories", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "Cold Drinks", "icon": "CupSoda", "color_hex": "#3B5998", "course_hint": "drink" })),
            NOW,
        );
        assert_eq!(p.status, "201 Created");
        let pid = serde_json::from_str::<Value>(&p.body).unwrap()["category"]["id"].as_str().unwrap().to_owned();
        let ch = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/categories", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "Iced Coffee", "parent_id": pid })),
            NOW,
        );
        let ch_id = serde_json::from_str::<Value>(&ch.body).unwrap()["category"]["id"].as_str().unwrap().to_owned();
        let cyc = st.dispatch_at(
            &mk_req("PATCH", &format!("/v1/catalog/categories/{pid}"), &[("Authorization", &hdr)], json!({ "parent_id": ch_id })),
            NOW,
        );
        assert!(cyc.status == "422 Unprocessable Entity" && cyc.body.contains("CATEGORY_CYCLE_DETECTED"));

        // 4. Atomic reorder updates sort_order & bumps menu:v3 cache
        let v_before = st.menu_cache["menu:v3:out-main"];
        let ro = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/categories/reorder", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "ordered_ids": [ch_id, pid] })),
            NOW,
        );
        assert!(ro.status == "200 OK" && ro.body.contains("\"updated\":2"));
        assert!(st.menu_cache["menu:v3:out-main"] > v_before);
        assert_eq!(st.tools.categories[&ch_id].sort_order, 1);

        // 5. Safe delete restrict blocks deleting parent w/ children (409) and cat-bev w/ items (409)
        let del_p = st.dispatch_at(&mk_req("DELETE", &format!("/v1/catalog/categories/{pid}"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(del_p.status == "409 Conflict" && del_p.body.contains("CATEGORY_HAS_CHILDREN"));
        let del_bev = st.dispatch_at(&mk_req("DELETE", "/v1/catalog/categories/cat-bev", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(del_bev.status == "409 Conflict" && del_bev.body.contains("CATEGORY_HAS_ITEMS"));

        // 6. Batch delete in restrict mode deletes child & skips parent w/ item; unlink removes parent cleanly
        let bd = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/categories/batch-delete", &[("Authorization", &hdr)], json!({ "ids": [ch_id, "cat-bev"], "mode": "restrict" })),
            NOW,
        );
        assert!(bd.status == "200 OK" && bd.body.contains(&ch_id) && bd.body.contains("CATEGORY_HAS_ITEMS"));
        let mut del_u = mk_req("DELETE", "/v1/catalog/categories/cat-bev", &[("Authorization", &hdr)], Value::Null);
        del_u.query = "mode=unlink".to_owned();
        assert_eq!(st.dispatch_at(&del_u, NOW).status, "200 OK");
    }

    #[test]
    fn feature_14_menu_items_variants_recipes_weighted_matrix_and_pause_preserve() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // 1. Seeded items include computed integer margin_paise & margin_bps
        let lst = st.dispatch_at(&mk_req("GET", "/v1/catalog/items", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(lst.status == "200 OK" && lst.body.contains("Masala Chai") && lst.body.contains("\"margin_paise\":2800"));

        // 2. Weighted item invariants & bad half_price rejected (422)
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/items", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "category_id": "cat-food", "name": "Sweet Box", "price_paise": 50000, "sold_by_weight": true })), NOW).status,
            "422 Unprocessable Entity"
        );
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/items", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "category_id": "cat-food", "name": "BadHalf", "price_paise": 20000, "half_price_paise": 25000 })), NOW).status,
            "422 Unprocessable Entity"
        );

        // 3. Unknown recipe ingredient rejected (422); create valid item with variants + recipe + auto SKU + expiry
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/items", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "category_id": "cat-food", "name": "BadRec", "price_paise": 10000, "recipe": [{ "ingredient_id": "ing-ghost", "qty_milli": 100 }] })), NOW).status,
            "422 Unprocessable Entity"
        );
        let ing_id = st.tools.ingredients.keys().next().unwrap().clone();
        let created = st.dispatch_at(
            &mk_req(
                "POST",
                "/v1/catalog/items",
                &[("Authorization", &hdr)],
                json!({
                    "outlet_id": "out-main",
                    "category_id": "cat-food",
                    "name": "Dal Makhani",
                    "price_paise": 26000,
                    "cost_paise": 7000,
                    "half_price_paise": 15000,
                    "spice_level": "MILD",
                    "expiry_date": "2026-01-01",
                    "variants": [{ "name": "Family Pack", "price_paise": 48000, "cost_paise": 13000 }],
                    "recipe": [{ "ingredient_id": ing_id, "qty_milli": 250 }],
                    "allergens": ["dairy"]
                }),
            ),
            NOW,
        );
        assert_eq!(created.status, "201 Created");
        let cj: Value = serde_json::from_str(&created.body).unwrap();
        let iid = cj["item"]["id"].as_str().unwrap().to_owned();
        let vid = cj["item"]["variants"][0]["id"].as_str().unwrap().to_owned();
        assert!(cj["item"]["sku"].as_str().unwrap().starts_with("DAL-"));
        assert_eq!(cj["item"]["is_expired"], true);
        assert_eq!(cj["item"]["is_orderable_now"], false);

        // 4. Duplicate name/SKU rejected (409)
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/items", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "category_id": "cat-food", "name": "dal makhani", "price_paise": 26000 })), NOW).status,
            "409 Conflict"
        );

        // 5. Generic PATCH preserves paused_until_unix & bumps menu cache
        st.tools.menu_items.get_mut(&iid).unwrap().paused_until_unix = Some(NOW + 3600);
        let v_before = st.menu_cache["menu:v3:out-main"];
        let upd = st.dispatch_at(&mk_req("PATCH", &format!("/v1/catalog/items/{iid}"), &[("Authorization", &hdr)], json!({ "price_paise": 28000, "paused_until_unix": null })), NOW);
        assert_eq!(upd.status, "200 OK");
        assert_eq!(st.tools.menu_items[&iid].paused_until_unix, Some(NOW + 3600));
        assert!(st.menu_cache["menu:v3:out-main"] > v_before);

        // 6. Branch availability matrix + delete variant + batch delete
        let mat = st.dispatch_at(&mk_req("GET", "/v1/catalog/items/branch-availability", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(mat.status == "200 OK" && mat.body.contains("Dal Makhani") && mat.body.contains("out-north"));

        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/catalog/items/{iid}/variants/{vid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.tools.menu_items[&iid].variants.len(), 0);

        let bd = st.dispatch_at(&mk_req("POST", "/v1/catalog/items/batch-delete", &[("Authorization", &hdr)], json!({ "ids": [iid] })), NOW);
        assert!(bd.status == "200 OK" && !st.tools.menu_items.contains_key(&iid));
    }

    #[test]
    fn feature_15_modifiers_groups_choice_validation_soft_hide_and_bulk_price() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // 1. Create modifiers with cost, ingredient link, kitchen note & allergen tag
        let ing_id = st.tools.ingredients.keys().next().unwrap().clone();
        let m1 = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/modifiers", &[("Authorization", &hdr)], json!({
                "outlet_id": "out-main", "name": "Extra Cheese", "price_paise": 4000, "cost_paise": 1200,
                "category_id": "cat-food", "kitchen_note": "Melt well", "allergens": ["dairy"],
                "ingredients": [{ "ingredient_id": ing_id, "qty_milli": 50 }]
            })),
            NOW,
        );
        assert_eq!(m1.status, "201 Created");
        let m1_id = serde_json::from_str::<Value>(&m1.body).unwrap()["modifier"]["id"].as_str().unwrap().to_owned();
        let m2 = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/modifiers", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "Mint Chutney", "price_paise": 2000 })),
            NOW,
        );
        let m2_id = serde_json::from_str::<Value>(&m2.body).unwrap()["modifier"]["id"].as_str().unwrap().to_owned();

        // Duplicate name rejected (409)
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/modifiers", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "extra cheese" })), NOW).status,
            "409 Conflict"
        );

        // 2. Impossible choice group (required but max_select=0) rejected (422)
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/modifier-groups", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "Bad", "is_required": true, "min_select": 0, "max_select": 0 })), NOW).status,
            "422 Unprocessable Entity"
        );

        // 3. Create valid group, attach to itm-paneer, validate selection bounds & sum paise
        let g = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/modifier-groups", &[("Authorization", &hdr)], json!({
                "outlet_id": "out-main", "name": "Toppings", "is_required": true, "min_select": 1, "max_select": 2, "modifier_ids": [m1_id, m2_id]
            })),
            NOW,
        );
        assert_eq!(g.status, "201 Created");
        let gid = serde_json::from_str::<Value>(&g.body).unwrap()["group"]["id"].as_str().unwrap().to_owned();
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/items/itm-paneer/modifier-groups", &[("Authorization", &hdr)], json!({ "modifier_group_ids": [gid] })), NOW).status,
            "200 OK"
        );
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/modifier-groups/validate-selection", &[("Authorization", &hdr)], json!({ "group_id": gid, "modifier_ids": [] })), NOW).status,
            "422 Unprocessable Entity"
        );
        let ok_sel = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/modifier-groups/validate-selection", &[("Authorization", &hdr)], json!({ "group_id": gid, "modifier_ids": [m1_id, m2_id] })),
            NOW,
        );
        assert!(ok_sel.status == "200 OK" && ok_sel.body.contains("\"addon_total_paise\":6000"));

        // 4. Delete group blocked while attached (409); delete referenced modifier soft-hides instead of deleting
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/catalog/modifier-groups/{gid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        let del_m = st.dispatch_at(&mk_req("DELETE", &format!("/v1/catalog/modifiers/{m1_id}"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(del_m.status == "200 OK" && del_m.body.contains("soft_hidden"));
        assert!(!st.tools.modifiers[&m1_id].active);

        // 5. Bulk price change: preview=true leaves price untouched; preview=false raises +10% (4000 -> 4400)
        let prev = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/items/bulk-price-change", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "category_id": "cat-bev", "percent_bps": 1000, "preview": true })),
            NOW,
        );
        assert!(prev.status == "200 OK" && prev.body.contains("\"after_paise\":4400"));
        assert_eq!(st.tools.menu_items["itm-chai"].price_paise, 4000);
        let apply = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/items/bulk-price-change", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "category_id": "cat-bev", "percent_bps": 1000, "preview": false })),
            NOW,
        );
        assert!(apply.status == "200 OK" && st.tools.menu_items["itm-chai"].price_paise == 4400);
    }

    #[test]
    fn features_16_to_19_taxes_coupons_pickup_pause_and_allergens() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #16 Tax rules: create, preview GST breakup, block delete of default gst-5 (409), delete custom (200)
        let tx = st.dispatch_at(
            &mk_req("POST", "/v1/catalog/taxes", &[("Authorization", &hdr)], json!({ "title": "GST 12%", "rate_bps": 1200, "inclusive": false })),
            NOW,
        );
        assert_eq!(tx.status, "201 Created");
        let tx_id = serde_json::from_str::<Value>(&tx.body).unwrap()["tax"]["id"].as_str().unwrap().to_owned();
        let prev = st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes/preview", &[("Authorization", &hdr)], json!({ "tax_id": tx_id, "amount_paise": 10000 })), NOW);
        assert!(prev.status == "200 OK" && prev.body.contains("\"total_tax_paise\":1200") && prev.body.contains("\"cgst_paise\":600"));
        assert_eq!(st.dispatch_at(&mk_req("DELETE", "/v1/catalog/taxes/gst-5", &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/catalog/taxes/{tx_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // #17 Coupons: FLAT coupon with usage_limit=1 & expiry window
        assert_eq!(
            st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons", &[("Authorization", &hdr)], json!({ "code": "FLAT50", "kind": "FLAT", "flat_discount_paise": 5000, "min_order_paise": 20000, "max_discount_paise": 5000, "usage_limit": 1, "valid_until_unix": NOW + 3600 })), NOW).status,
            "201 Created"
        );
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons/validate", &[("Authorization", &hdr)], json!({ "code": "FLAT50", "order_paise": 10000 })), NOW).status, "422 Unprocessable Entity");
        let red = st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons/redeem", &[("Authorization", &hdr)], json!({ "code": "FLAT50", "order_paise": 30000 })), NOW);
        assert!(red.status == "200 OK" && red.body.contains("\"discount_paise\":5000") && red.body.contains("\"used_count\":1"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons/redeem", &[("Authorization", &hdr)], json!({ "code": "FLAT50", "order_paise": 30000 })), NOW).status, "422 Unprocessable Entity");

        // #18 Pickup points: create, duplicate blocked (409), PATCH, DELETE
        let pp = st.dispatch_at(&mk_req("POST", "/v1/catalog/pickup-points", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "Gate 2 Counter", "person_name": "Kiran" })), NOW);
        assert_eq!(pp.status, "201 Created");
        let pp_id = serde_json::from_str::<Value>(&pp.body).unwrap()["pickup_point"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/pickup-points", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "gate 2 counter" })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/catalog/pickup-points/{pp_id}"), &[("Authorization", &hdr)], json!({ "instructions": "Ring bell" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/catalog/pickup-points/{pp_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // #19 Pause sync & allergen DAG resolution across dish + modifier + SHA-256 fingerprint
        let p = st.dispatch_at(&mk_req("POST", "/v1/catalog/items/itm-paneer/pause", &[("Authorization", &hdr)], json!({ "duration_secs": 900, "reason": "Out of paneer" })), NOW);
        assert!(p.status == "200 OK" && st.tools.menu_items["itm-paneer"].paused_until_unix.is_some());
        assert!(st.dispatch_at(&mk_req("GET", "/v1/catalog/items/paused", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("itm-paneer"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/items/itm-paneer/resume", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert!(st.tools.menu_items["itm-paneer"].paused_until_unix.is_none());

        let _ = st.dispatch_at(&mk_req("POST", "/v1/allergens/dependencies", &[("Authorization", &hdr)], json!({ "node": "itm-paneer", "depends_on": "makhani-sauce" })), NOW);
        let ar = st.dispatch_at(&mk_req("POST", "/v1/allergens/graph/resolve", &[("Authorization", &hdr)], json!({ "item_id": "itm-paneer" })), NOW);
        assert!(ar.status == "200 OK" && ar.body.contains("dairy") && ar.body.contains("nuts") && ar.body.contains("fingerprint_sha256"));
    }

    #[test]
    fn features_20_to_28_billing_orders_customers_counters_sync_and_aggregator() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #20 Quote dry-run with coupon & rounding; #21 Payment policy blocks online tenders
        let _ = st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons", &[("Authorization", &hdr)], json!({ "code": "SAVE10", "kind": "PERCENT", "pct_bps": 1000, "max_discount_paise": 5000, "min_order_paise": 10000 })), NOW);
        let qt = st.dispatch_at(&mk_req("POST", "/v1/orders/quote", &[("Authorization", &hdr)], json!({ "coupon_code": "SAVE10", "round_to_rupee": true, "items": [{ "item_name": "Meal", "station": "hot", "notes": "", "unit_price_paise": 20000, "qty": 1, "tax_bps": 500 }] })), NOW);
        assert!(qt.status == "200 OK" && qt.body.contains("\"discount_paise\":2000") && st.orders.is_empty());
        let pol = st.dispatch_at(&mk_req("GET", "/v1/payments/policy", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(pol.status == "200 OK" && pol.body.contains("PAY_AT_OUTLET_ONLY"));

        // #25 Customer CRUD + duplicate phone 409 + invalid GSTIN 422
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/customers", &[("Authorization", &hdr)], json!({ "name": "Bad", "gstin": "123" })), NOW).status, "422 Unprocessable Entity");
        let cu = st.dispatch_at(&mk_req("POST", "/v1/customers", &[("Authorization", &hdr)], json!({ "name": "Meera Nair", "phone": "9811223344", "email": "meera@example.com", "gstin": "09AAACA1234A1Z5" })), NOW);
        assert_eq!(cu.status, "201 Created");
        let cid = serde_json::from_str::<Value>(&cu.body).unwrap()["customer"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/customers", &[("Authorization", &hdr)], json!({ "name": "Dup", "phone": "9811223344" })), NOW).status, "409 Conflict");

        // #22, #23 Order -> reject online split-pay (410) -> atomic settle posts journal & credits customer -> timeline
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "payment_method": "cash", "customer_phone": "9811223344", "items": [{ "item_name": "Chai", "station": "hot", "notes": "", "unit_price_paise": 10000, "qty": 2, "tax_bps": 500 }] })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/split-pay"), &[("Authorization", &hdr)], json!({ "legs": [{ "method": "razorpay", "amount_paise": 21000 }] })), NOW).status, "410 Gone");
        let stl = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "upi", "expected_version": 1 })), NOW);
        assert!(stl.status == "200 OK" && stl.body.contains("\"journal_posted\":true"));
        assert_eq!(st.tools.customers[&cid].visits, 1);
        assert_eq!(st.tools.customers[&cid].total_spent_paise, 21_000);
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/customers/{cid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        let tl = st.dispatch_at(&mk_req("GET", &format!("/v1/orders/{oid}/timeline"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(tl.status == "200 OK" && tl.body.contains("order.settle"));

        // #24 Voided list
        let o2 = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "payment_method": "cash", "items": [{ "item_name": "Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }] })), NOW);
        let o2_id = serde_json::from_str::<Value>(&o2.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o2_id}/void"), &[("Authorization", &hdr)], json!({ "expected_version": 1, "reason": "guest changed mind" })), NOW);
        assert!(st.dispatch_at(&mk_req("GET", "/v1/orders/voided", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("guest changed mind"));

        // #26 Day-close preflight detects open sub-POS register (409)
        let dc = st.dispatch_at(&mk_req("GET", "/v1/day-close/preflight", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(dc.status == "409 Conflict" && dc.body.contains("DAY_CLOSE_BLOCKED"));

        // #27 Offline batch sync deduplicates TMP-* IDs cleanly
        let sb = st.dispatch_at(&mk_req("POST", "/v1/sync/batch", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main",
            "orders": [
                { "temp_offline_id": "TMP-BATCH-1", "payment_method": "cash", "items": [{ "item_name": "Tea", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }] },
                { "temp_offline_id": "TMP-BATCH-1", "payment_method": "cash", "items": [{ "item_name": "Tea", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }] },
                { "temp_offline_id": "BAD-ID", "items": [] }
            ]
        })), NOW);
        assert!(sb.status == "200 OK" && sb.body.contains("\"synced\":1") && sb.body.contains("\"replayed\":1") && sb.body.contains("\"rejected\":1"));

        // #28 Aggregator orders listing
        let agg = st.dispatch_at(&mk_req("GET", "/v1/aggregator/orders", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(agg.status == "200 OK" && agg.body.contains("\"dlq_count\":"));
    }

    #[test]
    fn features_29_to_37_kds_station_tickets_courses_tables_res_bar_rooms_qr() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #29 Zero-price, zero-PII station KDS projection
        let _ = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash", "customer_phone": "9999888877",
            "items": [{ "item_name": "Tikka", "station": "grill", "notes": "less spice", "unit_price_paise": 22000, "qty": 2, "tax_bps": 500 }]
        })), NOW);
        let kds = st.dispatch_at(&mk_req("GET", "/v1/kds/orders/station/grill", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(kds.status == "200 OK" && kds.body.contains("Tikka") && !kds.body.contains("22000") && !kds.body.contains("9999888877"));

        // #30, #31 KOT snapshot + courses + watchdog
        let _ = st.dispatch_at(&mk_req("POST", "/v1/kds/kot-diff", &[("Authorization", &hdr)], json!({
            "kot_id": "KOT-1", "table": "T1", "lines": [{ "item_id": "itm-tikka", "name": "Tikka", "station": "grill", "qty": 2, "notes": "" }]
        })), NOW);
        assert!(st.dispatch_at(&mk_req("GET", "/v1/kds/tickets/KOT-1", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("waiter_slip"));
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/kds/watchdog", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // #32, #33 Tables update/delete guard, order transfer & exact equal split-bill (remainder on share #1)
        let t1 = st.dispatch_at(&mk_req("POST", "/v1/tables", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "label": "T-A", "capacity": 4 })), NOW);
        let t1_id = serde_json::from_str::<Value>(&t1.body).unwrap()["table"]["id"].as_str().unwrap().to_owned();
        let t2 = st.dispatch_at(&mk_req("POST", "/v1/tables", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "label": "T-B", "capacity": 4 })), NOW);
        let t2_id = serde_json::from_str::<Value>(&t2.body).unwrap()["table"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("PATCH", &format!("/v1/tables/{t1_id}"), &[("Authorization", &hdr)], json!({ "active_order_id": "ORD-1" })), NOW);
        let tr = st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{t1_id}/transfer-order"), &[("Authorization", &hdr)], json!({ "to_table_id": t2_id })), NOW);
        assert!(tr.status == "200 OK" && st.tools.tables[&t2_id].active_order_id.as_deref() == Some("ORD-1"));
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/tables/{t2_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        let sp = st.dispatch_at(&mk_req("POST", "/v1/tables/split-bill", &[("Authorization", &hdr)], json!({ "total_paise": 1000, "ways": 3 })), NOW);
        assert!(sp.status == "200 OK" && sp.body.contains("[334,333,333]"));

        // #34 Reservations list & cancel
        let rb = st.dispatch_at(&mk_req("POST", "/v1/reservations/book", &[("Authorization", &hdr)], json!({ "table_id": "T1", "guest_name": "Arjun", "start_unix": NOW + 3600 })), NOW);
        let rid = serde_json::from_str::<Value>(&rb.body).unwrap()["reservation"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/reservations/{rid}/cancel"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // #35 Bar bottle register & list
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/bar/bottles", &[("Authorization", &hdr)], json!({ "sku": "BR-GIN-750", "name": "Dry Gin 750mL", "bottle_ml": 750, "stock_ml": 1500 })), NOW).status, "201 Created");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/bar/bottles", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("BR-GIN-750"));

        // #36 Guest room booking with overlap conflict guard (409)
        let rm = st.dispatch_at(&mk_req("POST", "/v1/rooms", &[("Authorization", &hdr)], json!({ "id": "RM-101", "name": "Suite 101", "rate_paise": 400000 })), NOW);
        assert_eq!(rm.status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/rooms/bookings", &[("Authorization", &hdr)], json!({ "room_id": "RM-101", "guest_name": "Guest A", "check_in_unix": NOW, "check_out_unix": NOW + 86400 })), NOW).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/rooms/bookings", &[("Authorization", &hdr)], json!({ "room_id": "RM-101", "guest_name": "Guest B", "check_in_unix": NOW + 3600, "check_out_unix": NOW + 90000 })), NOW).status, "409 Conflict");

        // #37 QR dining session with Email OTP check
        let _ = st.dispatch_at(&mk_req("POST", "/v1/qr/email-otp/issue", &[], json!({ "email": "diner@example.com", "test_code": "482913" })), NOW);
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/dining/session", &[], json!({ "table_id": "T1", "email": "diner@example.com", "otp_code": "000000" })), NOW).status, "401 Unauthorized");
        let qs = st.dispatch_at(&mk_req("POST", "/v1/qr/dining/session", &[], json!({ "table_id": "T1", "email": "diner@example.com", "otp_code": "482913" })), NOW);
        assert!(qs.status == "201 Created" && qs.body.contains("dining_session_token"));
    }

    #[test]
    fn features_38_to_46_stock_alerts_supplier_pay_po_valuation_assets_utilities() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #38, #39 Ingredient expiry alerts + auto-reorder scan (#43) + delete guard (409 on non-zero stock)
        let ing = st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "ING-MILK-T", "name": "Toned Milk", "unit": "L",
            "stock_milli": 2000, "alert_milli": 5000, "unit_cost_paise": 6000, "expiry_date": "2026-01-01"
        })), NOW);
        let ing_id = serde_json::from_str::<Value>(&ing.body).unwrap()["ingredient"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/inventory/ingredients/{ing_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        let al = st.dispatch_at(&mk_req("GET", "/v1/inventory/alerts", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(al.status == "200 OK" && al.body.contains("\"expired_count\":1") && al.body.contains("ING-MILK-T"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/erp/stock/reorder-auto", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("ING-MILK-T"));

        // #40, #41 Supplier -> PO -> receive (creates payable + GRN lot) -> pay dues -> delete guard lifted; #42 valuation
        let sup = st.dispatch_at(&mk_req("POST", "/v1/suppliers", &[("Authorization", &hdr)], json!({ "name": "Dairy Farms" })), NOW);
        let sid = serde_json::from_str::<Value>(&sup.body).unwrap()["supplier"]["id"].as_str().unwrap().to_owned();
        let po = st.dispatch_at(&mk_req("POST", "/v1/purchase-orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "supplier_id": sid,
            "items": [{ "ingredient_id": ing_id, "sku": "ING-MILK-T", "qty_milli": 10000, "unit_cost_paise": 6000 }]
        })), NOW);
        let pid = serde_json::from_str::<Value>(&po.body).unwrap()["purchase_order"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{pid}/receive"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{pid}/cancel"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/suppliers/{sid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/suppliers/{sid}/pay"), &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "amount_paise": 60000 })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/suppliers/{sid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/erp/stock/valuation", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"total_valuation_paise\":60000"));

        // #44 Transfer cancel
        let tr = st.dispatch_at(&mk_req("POST", "/v1/stock-transfers", &[("Authorization", &hdr)], json!({ "from_outlet_id": "out-main", "to_outlet_id": "out-north", "ingredient_sku": "ING-MILK-T", "qty_milli": 1000 })), NOW);
        let tid = serde_json::from_str::<Value>(&tr.body).unwrap()["transfer"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/stock-transfers/{tid}/cancel"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // #45 Assets list & #46 Utilities list
        let _ = st.dispatch_at(&mk_req("POST", "/v1/erp/assets/depreciate", &[("Authorization", &hdr)], json!({
            "asset_id": "AST-1", "name": "Espresso Machine", "purchase_cost_paise": 1200000, "salvage_value_paise": 0, "useful_life_months": 12, "accumulated_dep_paise": 0, "next_maintenance_date": "2027-02-01"
        })), NOW);
        assert!(st.dispatch_at(&mk_req("GET", "/v1/erp/assets", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("Espresso Machine"));
        let _ = st.dispatch_at(&mk_req("POST", "/v1/erp/utilities/reading", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "business_date": "2026-12-20",
            "elec_open_kwh_x10": 100, "elec_close_kwh_x10": 150, "elec_tariff_paise_per_kwh": 1000,
            "gas_open_kg_x10": 0, "gas_close_kg_x10": 0, "gas_tariff_paise_per_kg": 0,
            "water_open_kl_x10": 0, "water_close_kl_x10": 0, "water_tariff_paise_per_kl": 0
        })), NOW);
        assert!(st.dispatch_at(&mk_req("GET", "/v1/erp/utilities/readings", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"total_cost_paise\":5000"));
    }

    #[test]
    fn features_47_to_55_trial_balance_unlock_pnl_budget_dept_cash_royalty_upi() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #47 Balanced trial balance after posting journal
        let _ = st.dispatch_at(&mk_req("POST", "/v1/finance/ledger", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "entry_date": "2026-12-20", "reference": "TB-1",
            "lines": [{ "account_head": "1000 Cash", "debit_paise": 50000, "credit_paise": 0 }, { "account_head": "4000 Sales", "debit_paise": 0, "credit_paise": 50000 }]
        })), NOW);
        let tb = st.dispatch_at(&mk_req("GET", "/v1/finance/trial-balance", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(tb.status == "200 OK" && tb.body.contains("\"balanced\":true") && tb.body.contains("\"total_debit_paise\":50000"));

        // #48 Period lock + unlock with reason
        let _ = st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "month_key": "2026-10" })), NOW);
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks/unlock", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "month_key": "2026-10", "reason": "no" })), NOW).status, "400 Bad Request");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks/unlock", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "month_key": "2026-10", "reason": "audit adjustment approved" })), NOW).status, "200 OK");

        // #49, #50, #51 Expense feeds live P&L, budget variance & department costs
        let _ = st.dispatch_at(&mk_req("POST", "/v1/expenses", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "title": "Kitchen Gas", "expense_date": "2026-12-15", "amount_paise": 15000, "department": "Kitchen", "auto_approve": true
        })), NOW);
        let _ = st.dispatch_at(&mk_req("POST", "/v1/finance/budgets", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "month_key": "2026-12", "category": "Miscellaneous Operating", "planned_paise": 10000
        })), NOW);
        assert!(st.dispatch_at(&mk_req("GET", "/v1/finance/pnl", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"direct_expenses_paise\":15000"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/finance/budgets/variance", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"over_budget\":true"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/finance/department-costs", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"Kitchen\":15000"));

        // #52 Overdue AP/AR bill
        let _ = st.dispatch_at(&mk_req("POST", "/v1/finance/party-invoices", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "kind": "payable", "party_name": "Vendor X", "amount_paise": 25000, "due_date": "2026-01-01" })), NOW);
        assert!(st.dispatch_at(&mk_req("GET", "/v1/finance/party-invoices/overdue", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"total_overdue_paise\":25000"));

        // #53 Cash counter entries list & drawer summary
        let ce = st.dispatch_at(&mk_req("POST", "/v1/cash/entries", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "category": "opening_float", "direction": "in", "amount_paise": 100000 })), NOW);
        let cid = serde_json::from_str::<Value>(&ce.body).unwrap()["entry"]["id"].as_u64().unwrap();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/cash/entries/{cid}/decide"), &[("Authorization", &hdr)], json!({ "approve": true })), NOW);
        assert!(st.dispatch_at(&mk_req("GET", "/v1/cash/summary", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"expected_drawer_paise\":100000"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/cash/entries", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("opening_float"));

        // #54 Royalties history & #55 UPI intent link
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/franchise/royalties", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        let upi = st.dispatch_at(&mk_req("POST", "/v1/finance/upi-link", &[("Authorization", &hdr)], json!({ "vpa": "pay@bhojantra", "amount_paise": 25050, "order_ref": "INV-1" })), NOW);
        assert!(upi.status == "200 OK" && upi.body.contains("upi://pay?pa=pay@bhojantra") && upi.body.contains("am=250.50"));
    }

    #[test]
    fn features_56_to_65_hr_comp_off_tenure_boarding_inbox_outlets_and_settings() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #56, #57, #58 Employee rich profile, leave balance & warnings filter
        assert!(st.dispatch_at(&mk_req("GET", "/v1/hr/employees/emp-101", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("leave_remaining"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/hr/leaves/balance/emp-101", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"remaining_days\":22"));
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/hr/warnings/employee/emp-101", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // #61 Comp-off earn + redeem guard + tenure/gratuity calculation
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/comp-off", &[("Authorization", &hdr)], json!({ "employee_id": "emp-101", "days_delta": 2, "reason": "Diwali shift" })), NOW).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/comp-off", &[("Authorization", &hdr)], json!({ "employee_id": "emp-101", "days_delta": -5 })), NOW).status, "409 Conflict");
        let tn = st.dispatch_at(&mk_req("POST", "/v1/hr/tenure", &[("Authorization", &hdr)], json!({ "joining_date": "2020-01-01", "as_of_date": "2026-12-31", "last_monthly_basic_paise": 3000000 })), NOW);
        assert!(tn.status == "200 OK" && tn.body.contains("\"gratuity_eligible\":true"));

        // #60 Boarding checklist create -> list -> toggle
        let _ = st.dispatch_at(&mk_req("POST", "/v1/hrms/boarding/create", &[("Authorization", &hdr)], json!({
            "kind": "onboarding", "emp_id": "emp-104",
            "activities": [{ "id": "act-1", "title": "Issue ID Card", "mandatory": true, "completed": false }]
        })), NOW);
        assert!(st.dispatch_at(&mk_req("GET", "/v1/hrms/boarding", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"progress_pct\":0"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/hrms/boarding/emp-104/toggle", &[("Authorization", &hdr)], json!({ "title": "Issue ID Card" })), NOW).body.contains("\"progress_pct\":100"));

        // #62 Unified approvals inbox aggregates leave + expense + cash + ops approval
        let _ = st.dispatch_at(&mk_req("POST", "/v1/hr/leaves", &[("Authorization", &hdr)], json!({ "employee_id": "emp-104", "outlet_id": "out-main", "days": 1 })), NOW);
        let _ = st.dispatch_at(&mk_req("POST", "/v1/expenses", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "title": "Broom", "amount_paise": 2000 })), NOW);
        let _ = st.dispatch_at(&mk_req("POST", "/v1/cash/entries", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "category": "petty_expense", "direction": "out", "amount_paise": 500 })), NOW);
        let _ = st.dispatch_at(&mk_req("POST", "/v1/ops/approvals", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "kind": "void", "summary": "Approve void" })), NOW);
        let ib = st.dispatch_at(&mk_req("GET", "/v1/ops/approvals/inbox", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(ib.status == "200 OK" && ib.body.contains("\"count\":4") && ib.body.contains("leave") && ib.body.contains("expense") && ib.body.contains("cash_entry") && ib.body.contains("ops_approval"));

        // #63 Task delete, #64 Outlet create & #65 Settings PATCH
        let t = st.dispatch_at(&mk_req("POST", "/v1/ops/tasks", &[("Authorization", &hdr)], json!({ "title": "Sweep patio" })), NOW);
        let tid = serde_json::from_str::<Value>(&t.body).unwrap()["task"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/ops/tasks/{tid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/outlets", &[("Authorization", &hdr)], json!({ "id": "out-east", "code": "BJ-04", "name": "BHOJANTRA East" })), NOW).status, "201 Created");
        assert!(st.dispatch_at(&mk_req("PATCH", "/v1/settings", &[("Authorization", &hdr)], json!({ "business_name": "BHOJANTRA Hospitality" })), NOW).body.contains("BHOJANTRA Hospitality"));
    }

    #[test]
    fn features_66_to_70_print_profiles_kot_receipt_pdf_and_qr() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #68 Printer validation & CRUD (LAN safe RFC1918 + OS spooler + reject public IP SSRF)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/printers/validate", &[("Authorization", &hdr)], json!({ "transport": "lan", "target": "8.8.8.8:9100" })), NOW).status, "422 Unprocessable Entity");
        let pr = st.dispatch_at(&mk_req("POST", "/v1/printers", &[("Authorization", &hdr)], json!({ "name": "Kitchen LAN", "transport": "lan", "target": "192.168.1.50:9100", "station": "hot" })), NOW);
        assert_eq!(pr.status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/printers/validate", &[("Authorization", &hdr)], json!({ "transport": "os_spooler", "target": "BHOJANTRA_Thermal" })), NOW).status, "200 OK");

        // #66, #67 KOT & Receipt ESC/POS encoding + queue retry
        let kot = st.dispatch_at(&mk_req("POST", "/v1/print/kot", &[("Authorization", &hdr)], json!({
            "kot_no": "KOT-9", "station": "Hot", "duplicate": true,
            "lines": [{ "name": "Masala Chai", "qty": 2, "amount": "", "note": "Less sugar" }]
        })), NOW);
        assert!(kot.status == "201 Created" && kot.body.contains("escpos_base64"));
        let jid = serde_json::from_str::<Value>(&kot.body).unwrap()["job"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/print/jobs/{jid}/retry"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "मसाला चाय", "station": "hot", "notes": "", "unit_price_paise": 5000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 1 })), NOW);
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/print/receipt", &[("Authorization", &hdr)], json!({ "order_id": oid })), NOW).status, "201 Created");

        // #69 PDF invoice binary (%PDF-1.4 header)
        let mut pdf_req = mk_req("GET", &format!("/v1/orders/{oid}/invoice.pdf"), &[("Authorization", &hdr)], Value::Null);
        pdf_req.query = "download=1".to_owned();
        let pdf = st.dispatch_at(&pdf_req, NOW);
        assert_eq!(pdf.status, "200 OK");
        assert!(pdf.raw_body.as_ref().unwrap().starts_with(b"%PDF-"));

        // #70 QR-H SVG generation
        let qr = st.dispatch_at(&mk_req("POST", "/v1/qr/generate", &[("Authorization", &hdr)], json!({ "payload": "https://bhojantra.local/t/T1" })), NOW);
        assert!(qr.status == "200 OK" && qr.body.contains("<svg") && qr.body.contains("\"ec_level\":\"H\""));
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn features_71_to_75_desktop_messaging_handover_pdf_pnl_and_retry() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");
        let secret = st.phase6.webhook_secret.clone();
        let sign = |val: &Value| {
            bhojantra_core::security::hex_encode(&bhojantra_core::security::hmac_sha256(
                secret.as_bytes(),
                val.to_string().as_bytes(),
            ))
        };

        // #71 Secure gateway config masks secret & enforces loopback sidecar URL
        let cfg = st.dispatch_at(&mk_req("GET", "/v1/messaging/config", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(cfg.status == "200 OK" && cfg.body.contains("\"secret_configured\":true") && !cfg.body.contains(&secret));
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/messaging/config", &[("Authorization", &hdr)], json!({ "sidecar_url": "https://evil.example:2785" })), NOW).status, "422 Unprocessable Entity");
        let ok_cfg = st.dispatch_at(&mk_req("PATCH", "/v1/messaging/config", &[("Authorization", &hdr)], json!({
            "sidecar_url": "http://127.0.0.1:2785", "enforce_allowlist": true,
            "allowlist_senders": ["+919876543210"], "nightly_pnl_recipient": "+919999000011"
        })), NOW);
        assert!(ok_cfg.status == "200 OK" && ok_cfg.body.contains("http://127.0.0.1:2785"));

        // Allowlist blocks unlisted sender; idempotency deduplicates replays
        let blocked = json!({ "from": "+910000000000", "text": "MENU" });
        let bs = sign(&blocked);
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/webhook", &[("X-Gateway-Signature", &bs)], blocked), NOW).status, "403 Forbidden");

        let menu_ev = json!({ "idempotency_key": "evt-1", "from": "+919876543210", "text": "MENU" });
        let ms = sign(&menu_ev);
        let r1 = st.dispatch_at(&mk_req("POST", "/v1/messaging/webhook", &[("X-Gateway-Signature", &ms)], menu_ev.clone()), NOW);
        let r2 = st.dispatch_at(&mk_req("POST", "/v1/messaging/webhook", &[("X-Gateway-Signature", &ms)], menu_ev), NOW + 1);
        assert!(r1.status == "200 OK" && r1.body.contains("Masala Chai"));
        assert!(r2.status == "200 OK" && r2.body.contains("\"duplicate\":true"));

        // #72 Human handover pauses bot, agent replies, resume restores bot
        let ho = st.dispatch_at(&mk_req("POST", "/v1/messaging/conversations/%2B919876543210/handover", &[("Authorization", &hdr)], json!({ "note": "VIP query" })), NOW + 2);
        assert!(ho.status == "200 OK" && ho.body.contains("\"mode\":\"human\""));
        let paused_ev = json!({ "idempotency_key": "evt-2", "from": "+919876543210", "text": "MENU" });
        let ps = sign(&paused_ev);
        assert!(st.dispatch_at(&mk_req("POST", "/v1/messaging/webhook", &[("X-Gateway-Signature", &ps)], paused_ev), NOW + 3).body.contains("\"bot_paused\":true"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/conversations/%2B919876543210/reply", &[("Authorization", &hdr)], json!({ "text": "Chef says ready in 5 min" })), NOW + 4).status, "200 OK");
        let mut conv_req = mk_req("GET", "/v1/messaging/conversations", &[("Authorization", &hdr)], Value::Null);
        conv_req.query = "mode=human".to_owned();
        assert!(st.dispatch_at(&conv_req, NOW + 4).body.contains("Chef says ready in 5 min"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/messaging/conversations/%2B919876543210/resume-bot", &[("Authorization", &hdr)], Value::Null), NOW + 5).body.contains("\"mode\":\"bot\""));

        // #73 Real order PDF bill (idempotency prevents duplicate send)
        let ord = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash", "customer_phone": "+919876543210",
            "items": [{ "item_name": "Cold Brew", "station": "bar", "notes": "", "unit_price_paise": 20000, "qty": 2, "tax_bps": 500 }]
        })), NOW + 6);
        let oid = serde_json::from_str::<Value>(&ord.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 1 })), NOW + 6);
        let pdf_sent = st.dispatch_at(&mk_req("POST", "/v1/messaging/send-order-pdf", &[("Authorization", &hdr)], json!({ "order_id": oid })), NOW + 10);
        assert!(pdf_sent.status == "200 OK" && pdf_sent.body.contains("pdf_sha256"));
        let pdf_dup = st.dispatch_at(&mk_req("POST", "/v1/messaging/send-order-pdf", &[("Authorization", &hdr)], json!({ "order_id": oid })), NOW + 15);
        assert!(pdf_dup.status == "200 OK" && pdf_dup.body.contains("\"duplicate_prevented\":true"));

        // #74 Live nightly P&L pulls actual order revenue & approved expenses
        let _ = st.dispatch_at(&mk_req("POST", "/v1/expenses", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "title": "Coffee Beans", "amount_paise": 10000, "auto_approve": true
        })), NOW + 16);
        let pnl = st.dispatch_at(&mk_req("POST", "/v1/messaging/send-nightly-pnl", &[("Authorization", &hdr)], json!({})), NOW + 20);
        assert!(pnl.status == "200 OK" && pnl.body.contains("\"revenue_paise\":40000") && pnl.body.contains("\"direct_expenses_paise\":10000") && pnl.body.contains("\"net_profit_paise\":30000"));

        // #75 Failed message lands in durable outbox; backoff guards early retry; retry succeeds after backoff
        let fail = st.dispatch_at(&mk_req("POST", "/v1/messaging/send-order-pdf", &[("Authorization", &hdr)], json!({ "order_id": oid, "recipient": "+919876540000", "simulate_failure": true })), NOW + 25);
        assert_eq!(fail.status, "502 Bad Gateway");
        let mid = serde_json::from_str::<Value>(&fail.body).unwrap()["outbox_item"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/messaging/outbox/{mid}/retry"), &[("Authorization", &hdr)], Value::Null), NOW + 30).status, "429 Too Many Requests");
        let mut ob_req = mk_req("GET", "/v1/messaging/outbox", &[("Authorization", &hdr)], Value::Null);
        ob_req.query = "status=failed".to_owned();
        let ob = st.dispatch_at(&ob_req, NOW + 30);
        assert!(ob.status == "200 OK" && ob.body.contains("\"failed\":1"));
        let retried = st.dispatch_at(&mk_req("POST", &format!("/v1/messaging/outbox/{mid}/retry"), &[("Authorization", &hdr)], Value::Null), NOW + 90);
        assert!(retried.status == "200 OK" && retried.body.contains("\"status\":\"sent\""));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/outbox/retry-all-failed", &[("Authorization", &hdr)], Value::Null), NOW + 100).status, "200 OK");
    }

    #[test]
    fn features_76_to_80_live_bcg_combos_upsell_auto86_and_voice() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Seed ingredient (4000 -> -3500 usage -> 500 remaining, below 1000 alert) + menu items with recipes
        let ing = st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "ING-MILK", "name": "Whole Milk", "unit": "L",
            "stock_milli": 4000, "alert_milli": 1000, "unit_cost_paise": 6000
        })), NOW - 2 * 86_400);
        assert_eq!(ing.status, "201 Created");
        let ing_id = serde_json::from_str::<Value>(&ing.body).unwrap()["ingredient"]["id"].as_str().unwrap().to_owned();
        // Record usage movement via PATCH so stockout ETA computes from real movement history (500 * 168 / 3500 = 24 hrs)
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/inventory/ingredients/{ing_id}"), &[("Authorization", &hdr)], json!({
            "kind": "waste", "qty_delta_milli": -3500, "reason": "shift usage"
        })), NOW - 86_400).status, "200 OK");

        // Attach recipe to seeded Masala Chai (itm-chai, SKU BEV-001, 4000 paise)
        let chai = st.dispatch_at(&mk_req("PATCH", "/v1/catalog/items/itm-chai", &[("Authorization", &hdr)], json!({
            "recipe": [{ "ingredient_id": ing_id, "qty_milli": 200 }]
        })), NOW);
        assert_eq!(chai.status, "200 OK");
        let chai_id = "itm-chai".to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/items", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "category_id": "cat-food", "sku": "SAM-01", "name": "Samosa",
            "price_paise": 3000, "cost_paise": 1000, "tax_bps": 500
        })), NOW).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/items", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "category_id": "cat-food", "sku": "CK-01", "name": "Butter Cookie",
            "price_paise": 5000, "cost_paise": 2000, "tax_bps": 500
        })), NOW).status, "201 Created");

        // Two paid orders with Masala Chai + Samosa co-occurrence
        for i in 0..2 {
            let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
                "outlet_id": "out-main", "payment_method": "cash",
                "items": [
                    { "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": if i == 0 { 4 } else { 2 }, "tax_bps": 500 },
                    { "item_name": "Samosa", "station": "hot", "notes": "", "unit_price_paise": 3000, "qty": 1, "tax_bps": 500 }
                ]
            })), NOW + i);
            let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
            let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 1 })), NOW + i);
        }

        // #76 Live best/worst selling dish analysis + zero-sale detection
        let anal = st.dispatch_at(&mk_req("GET", "/v1/ai/dishes/analysis", &[("Authorization", &hdr)], Value::Null), NOW + 5);
        assert!(anal.status == "200 OK" && anal.body.contains("\"total_units_sold\":8") && anal.body.contains("CK-01"));

        // #77 Live combo mining + persistent pin/unpin
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/ai/combos/pin", &[("Authorization", &hdr)], json!({ "sku_a": "BEV-001", "sku_b": "CK-01", "discount_bps": 1000 })), NOW + 5).status, "201 Created");
        let combos = st.dispatch_at(&mk_req("GET", "/v1/ai/combos/live", &[("Authorization", &hdr)], Value::Null), NOW + 5);
        assert!(combos.status == "200 OK" && combos.body.contains("BEV-001") && combos.body.contains("CK-01") && combos.body.contains("SAM-01"));

        // #78 Live upsell returns server-priced add-ons
        let up = st.dispatch_at(&mk_req("POST", "/v1/ai/upsell/live", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "cart_skus": ["BEV-001"], "max_count": 2 })), NOW + 5);
        assert!(up.status == "200 OK" && up.body.contains("CK-01") && up.body.contains("\"pricing_source\":\"server_catalog_only\""));

        // #80 Multi-item Hinglish & Hindi voice orders resolve server catalog prices
        let vh = st.dispatch_at(&mk_req("POST", "/v1/ai/voice-order", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "utterance": "do masala chai aur ek samosa add karo" })), NOW + 5);
        assert!(vh.status == "200 OK" && vh.body.contains("\"language_hint\":\"hinglish\"") && vh.body.contains("\"taxable_paise\":11000") && vh.body.contains("\"grand_total_paise\":11550"));
        let vhi = st.dispatch_at(&mk_req("POST", "/v1/ai/voice-order", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "utterance": "2 चाय और 1 समोसा" })), NOW + 5);
        assert!(vhi.status == "200 OK" && vhi.body.contains("\"language_hint\":\"hi\"") && vhi.body.contains("BEV-001") && vhi.body.contains("SAM-01"));

        // #79 Live stockout ETA & Auto-86 disables affected menu item + bumps cache + records history
        let so = st.dispatch_at(&mk_req("GET", "/v1/ai/stockout/live", &[("Authorization", &hdr)], Value::Null), NOW + 5);
        assert!(so.status == "200 OK" && so.body.contains("\"basis\":\"movement_history\"") && so.body.contains("\"eta_hours\":24"));
        let a86 = st.dispatch_at(&mk_req("POST", "/v1/ai/auto-86/apply", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "use_alert_threshold": true, "pause_duration_secs": 1800 })), NOW + 5);
        assert!(a86.status == "200 OK" && a86.body.contains(&chai_id));
        assert!(!st.tools.menu_items.get(&chai_id).unwrap().available);
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/ai/auto-86/history", &[("Authorization", &hdr)], Value::Null), NOW + 6).status, "200 OK");
        // Now upsell on Samosa filters out disabled BEV-001
        let up_after = st.dispatch_at(&mk_req("POST", "/v1/ai/upsell/live", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "cart_skus": ["SAM-01"], "max_count": 2 })), NOW + 6);
        assert!(up_after.status == "200 OK" && !up_after.body.contains("BEV-001"));
    }

    #[test]
    fn feature_16_hardened_tax_crud_fixed_vat_regimes_and_assignments() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Fixed flat tax + VAT mutual exclusion + update all fields + duplicate title guard
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes", &[("Authorization", &hdr)], json!({ "title": "Bad Mix", "is_vat": true, "is_inter_state_igst": true })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes", &[("Authorization", &hdr)], json!({ "title": "Zero Fixed", "is_fixed": true, "fixed_amount_paise": 0 })), NOW).status, "422 Unprocessable Entity");

        let fx = st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes", &[("Authorization", &hdr)], json!({
            "title": "Eco Fee", "is_fixed": true, "fixed_amount_paise": 500, "tax_code": "ECO-1"
        })), NOW);
        assert_eq!(fx.status, "201 Created");
        let fx_id = serde_json::from_str::<Value>(&fx.body).unwrap()["tax"]["id"].as_str().unwrap().to_owned();
        let fx_prev = st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes/preview", &[("Authorization", &hdr)], json!({
            "tax_id": fx_id, "amount_paise": 10000, "qty": 3
        })), NOW);
        assert!(fx_prev.status == "200 OK" && fx_prev.body.contains("\"total_tax_paise\":1500") && fx_prev.body.contains("\"gross_paise\":31500"));

        // PATCH updates fixed_amount_paise, tax_code, rejects duplicate title
        let vt = st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes", &[("Authorization", &hdr)], json!({
            "title": "Hospitality VAT", "rate_bps": 1000, "is_vat": true, "inclusive": true
        })), NOW);
        let vt_id = serde_json::from_str::<Value>(&vt.body).unwrap()["tax"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/catalog/taxes/{vt_id}"), &[("Authorization", &hdr)], json!({ "title": "Eco Fee" })), NOW).status, "409 Conflict");
        assert!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/catalog/taxes/{fx_id}"), &[("Authorization", &hdr)], json!({ "fixed_amount_paise": 700, "tax_code": "ECO-2" })), NOW).body.contains("ECO-2"));

        // VAT single-line preview (no CGST/SGST split) + POS-safe view omits tax_code
        let vp = st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes/preview", &[("Authorization", &hdr)], json!({ "tax_id": vt_id, "amount_paise": 11000 })), NOW);
        assert!(vp.status == "200 OK" && vp.body.contains("\"vat_paise\":1000") && vp.body.contains("\"cgst_paise\":0"));
        let pos = st.dispatch_at(&mk_req("GET", "/v1/catalog/taxes/pos", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(pos.status == "200 OK" && !pos.body.contains("tax_code") && !pos.body.contains("ECO-2"));

        // Regimes & branch settings
        assert!(st.dispatch_at(&mk_req("GET", "/v1/catalog/taxes/regimes", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("INDIA_GST"));
        let br = st.dispatch_at(&mk_req("PUT", "/v1/catalog/taxes/branch/out-north", &[("Authorization", &hdr)], json!({
            "regime": "EU_VAT", "tax_label_override": "MWST", "tax_id": "DE123456"
        })), NOW);
        assert!(br.status == "200 OK" && br.body.contains("\"effective_label\":\"MWST\"") && br.body.contains("\"tax_mode\":\"INCLUSIVE\""));

        // Conditional assignment rules: overlap conflict (409), delete guard (409), specificity resolve (IGST when billing != shipping)
        let ar1 = st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes/assignments", &[("Authorization", &hdr)], json!({
            "tax_type": "Sales", "tax_id": fx_id, "outlet_id": "out-main", "valid_from": "2026-01-01", "valid_to": "2026-12-31", "priority": 1
        })), NOW);
        assert_eq!(ar1.status, "201 Created");
        let ar1_id = serde_json::from_str::<Value>(&ar1.body).unwrap()["assignment"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes/assignments", &[("Authorization", &hdr)], json!({
            "tax_type": "Sales", "tax_id": fx_id, "outlet_id": "out-main", "valid_from": "2026-06-01", "valid_to": "2027-01-31", "priority": 1
        })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/catalog/taxes/{fx_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");

        let g12 = st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes", &[("Authorization", &hdr)], json!({ "title": "GST 12% Special", "rate_bps": 1200 })), NOW);
        let g12_id = serde_json::from_str::<Value>(&g12.body).unwrap()["tax"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes/assignments", &[("Authorization", &hdr)], json!({
            "tax_type": "Sales", "tax_id": g12_id, "outlet_id": "out-main", "customer_group": "CORP", "valid_from": "2026-01-01", "valid_to": "2026-12-31", "priority": 1
        })), NOW).status, "201 Created");

        let res = st.dispatch_at(&mk_req("POST", "/v1/catalog/taxes/resolve", &[("Authorization", &hdr)], json!({
            "tax_type": "Sales", "outlet_id": "out-main", "customer_group": "CORP",
            "billing_state": "UP", "shipping_state": "MH", "date": "2026-06-15", "amount_paise": 10000
        })), NOW);
        assert!(res.status == "200 OK" && res.body.contains("\"matched_keys_count\":2") && res.body.contains("\"igst_paise\":1200") && res.body.contains("\"mode\":\"IGST\""));
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/catalog/taxes/assignments/{ar1_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
    }

    #[test]
    fn feature_17_hardened_coupons_giftcards_promotions_and_best_of_resolve() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Validation guards: zero FLAT rejected, GIFT_CARD requires customer_id
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons", &[("Authorization", &hdr)], json!({ "code": "BADFLAT", "kind": "FLAT", "flat_discount_paise": 0 })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons", &[("Authorization", &hdr)], json!({ "coupon_type": "GIFT_CARD", "flat_discount_paise": 50000 })), NOW).status, "422 Unprocessable Entity");

        // Auto-generated Gift Card bound to cust-1 (forced usage_limit = 1)
        let gc = st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons", &[("Authorization", &hdr)], json!({
            "coupon_type": "GIFT_CARD", "name": "Diwali Gift", "customer_id": "cust-1", "flat_discount_paise": 20000
        })), NOW);
        assert_eq!(gc.status, "201 Created");
        let gc_code = serde_json::from_str::<Value>(&gc.body).unwrap()["coupon"]["code"].as_str().unwrap().to_owned();
        assert!(gc_code.starts_with("GC"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons/redeem", &[("Authorization", &hdr)], json!({ "code": gc_code, "order_paise": 50000, "customer_id": "cust-2" })), NOW).status, "422 Unprocessable Entity");
        let red = st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons/redeem", &[("Authorization", &hdr)], json!({ "code": gc_code, "order_id": "ord-g1", "order_paise": 50000, "customer_id": "cust-1" })), NOW);
        assert!(red.status == "200 OK" && red.body.contains("\"discount_paise\":20000") && red.body.contains("\"used_count\":1"));
        assert!(st.dispatch_at(&mk_req("GET", &format!("/v1/catalog/coupons/{gc_code}/redemptions"), &[("Authorization", &hdr)], Value::Null), NOW).body.contains("ord-g1"));
        // Void/cancel reversal restores usage count
        assert!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons/revert", &[("Authorization", &hdr)], json!({ "order_id": "ord-g1" })), NOW).body.contains("\"used_count\":0"));

        // PATCH updates kind, flat_discount_paise & rejects usage_limit < used_count; per-outlet & per-customer limits
        let cp = st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons", &[("Authorization", &hdr)], json!({
            "code": "SAVE10", "kind": "PERCENT", "pct_bps": 1000, "outlet_id": "out-main", "per_customer_limit": 1
        })), NOW);
        assert_eq!(cp.status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons/validate", &[("Authorization", &hdr)], json!({ "code": "SAVE10", "outlet_id": "out-north", "order_paise": 50000 })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons/redeem", &[("Authorization", &hdr)], json!({ "code": "SAVE10", "outlet_id": "out-main", "customer_id": "cust-9", "order_paise": 50000 })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons/validate", &[("Authorization", &hdr)], json!({ "code": "SAVE10", "outlet_id": "out-main", "customer_id": "cust-9", "order_paise": 50000 })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/catalog/coupons/SAVE10", &[("Authorization", &hdr)], json!({ "usage_limit": 0 })), NOW).status, "422 Unprocessable Entity");
        assert!(st.dispatch_at(&mk_req("PATCH", "/v1/catalog/coupons/SAVE10", &[("Authorization", &hdr)], json!({ "kind": "FLAT", "flat_discount_paise": 4000 })), NOW).body.contains("\"flat_discount_paise\":4000"));
        assert!(st.dispatch_at(&mk_req("PATCH", "/v1/catalog/coupons/SAVE10/active", &[("Authorization", &hdr)], json!({ "active": false })), NOW).body.contains("\"active\":false"));

        // Happy-hour promotion (all-day 00:00-24:00) beats smaller coupon non-stacking
        let pr = st.dispatch_at(&mk_req("POST", "/v1/catalog/promotions", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "name": "All Day Happy Hour", "kind": "PERCENT", "pct_bps": 2000,
            "days_of_week": [0, 1, 2, 3, 4, 5, 6], "start_time": "00:00", "end_time": "24:00"
        })), NOW);
        assert_eq!(pr.status, "201 Created");
        let _ = st.dispatch_at(&mk_req("PATCH", "/v1/catalog/coupons/SAVE10/active", &[("Authorization", &hdr)], json!({ "active": true })), NOW);
        let best = st.dispatch_at(&mk_req("POST", "/v1/catalog/discounts/resolve", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "order_paise": 50000, "coupon_code": "SAVE10"
        })), NOW);
        assert!(best.status == "200 OK" && best.body.contains("\"source\":\"promotion\"") && best.body.contains("\"discount_paise\":10000") && best.body.contains("\"stacking\":false"));
        // Invalid explicit coupon returns 422 rather than silently ignoring
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/discounts/resolve", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "order_paise": 50000, "coupon_code": "NOPE" })), NOW).status, "422 Unprocessable Entity");
    }

    #[test]
    fn feature_18_hardened_pickup_points_hours_pos_capacity_and_delete_guard() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Reject invalid outlet, bad phone, invalid coords, short name on create
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/pickup-points", &[("Authorization", &hdr)], json!({ "outlet_id": "missing", "name": "Gate 1" })), NOW).status, "404 Not Found");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/pickup-points", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "Gate 1", "phone": "abc" })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/pickup-points", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "Gate 1", "lat": 120.0 })), NOW).status, "422 Unprocessable Entity");

        // Valid pickup point with capacity=1, IST hours & default flag
        let pp = st.dispatch_at(&mk_req("POST", "/v1/catalog/pickup-points", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "place_title": "Express Window", "person_name": "Asha",
            "phone": "+91 98765 43210", "address": "North Porch", "open_time": "00:00", "close_time": "23:59",
            "max_concurrent_orders": 1, "lat": 26.7606, "lng": 83.3732, "is_default": true
        })), NOW);
        assert!(pp.status == "201 Created" && pp.body.contains("\"is_default\":true") && pp.body.contains("\"is_open_now_ist\":true"));
        let pid = serde_json::from_str::<Value>(&pp.body).unwrap()["pickup_point"]["id"].as_str().unwrap().to_owned();

        // PATCH rejects short name, POS view lists active point
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/catalog/pickup-points/{pid}"), &[("Authorization", &hdr)], json!({ "name": "X" })), NOW).status, "422 Unprocessable Entity");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/catalog/pickup-points/pos", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("Express Window"));

        // Assign 1st order succeeds, 2nd hits capacity guard (409), cross-outlet mismatch (422), delete blocked (409)
        let o1 = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let o1_id = serde_json::from_str::<Value>(&o1.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let o2 = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let o2_id = serde_json::from_str::<Value>(&o2.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let o_other = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-north", "payment_method": "cash",
            "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let o_other_id = serde_json::from_str::<Value>(&o_other.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();

        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/catalog/pickup-points/{pid}/assign-order"), &[("Authorization", &hdr)], json!({ "order_id": o1_id })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/catalog/pickup-points/{pid}/assign-order"), &[("Authorization", &hdr)], json!({ "order_id": o2_id })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/catalog/pickup-points/{pid}/assign-order"), &[("Authorization", &hdr)], json!({ "order_id": o_other_id })), NOW).status, "422 Unprocessable Entity");
        assert!(st.dispatch_at(&mk_req("GET", &format!("/v1/catalog/pickup-points/{pid}/orders"), &[("Authorization", &hdr)], Value::Null), NOW).body.contains(&o1_id));
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/catalog/pickup-points/{pid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");

        // Deactivate hides from POS list
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/catalog/pickup-points/{pid}/active"), &[("Authorization", &hdr)], json!({ "active": false })), NOW).status, "200 OK");
        assert!(!st.dispatch_at(&mk_req("GET", "/v1/catalog/pickup-points/pos", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("Express Window"));
    }

    #[test]
    fn feature_19_hardened_dish_pauses_bulk_sweep_and_allergen_governance() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Bulk pause by category + reason shown in paused list + auto-resume sweep after expiry
        let bp = st.dispatch_at(&mk_req("POST", "/v1/catalog/items/pause-bulk", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "category_id": "cat-bev", "duration_secs": 120, "reason": "Boiler maintenance"
        })), NOW);
        assert!(bp.status == "200 OK" && bp.body.contains("itm-chai"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/catalog/items/paused", &[("Authorization", &hdr)], Value::Null), NOW + 10).body.contains("Boiler maintenance"));
        let sw = st.dispatch_at(&mk_req("POST", "/v1/catalog/items/pauses/sweep", &[("Authorization", &hdr)], Value::Null), NOW + 121);
        assert!(sw.status == "200 OK" && sw.body.contains("itm-chai"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/catalog/items/pauses/history", &[("Authorization", &hdr)], Value::Null), NOW + 121).body.contains("auto_resume"));

        // Indefinite pause + manual resume
        assert!(st.dispatch_at(&mk_req("POST", "/v1/catalog/items/itm-chai/pause", &[("Authorization", &hdr)], json!({ "indefinite": true, "reason": "Seasonal" })), NOW).body.contains("\"indefinite\":true"));
        assert!(!st.tools.menu_items.get("itm-chai").unwrap().available);
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/items/itm-chai/resume", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert!(st.tools.menu_items.get("itm-chai").unwrap().available);

        // Allergen settings CAS guard (409 on stale expected_version)
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/allergens/settings", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "expected_version": "stale" })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/allergens/settings", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "expected_version": "v1", "enabled": true })), NOW).status, "200 OK");

        // Revision + review + cart allergen conflict check + safe-menu filter
        let rev = st.dispatch_at(&mk_req("POST", "/v1/allergens/menu/itm-chai/revisions", &[("Authorization", &hdr)], json!({
            "contains": ["milk"], "may_contain": ["tree_nuts"], "supplier_name": "Dairy Co", "note": "Whole milk"
        })), NOW);
        assert!(rev.status == "201 Created" && rev.body.contains("\"status\":\"CONTAINS\""));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/allergens/menu/itm-chai/reviews", &[("Authorization", &hdr)], json!({ "decision": "APPROVED", "note": "Verified label" })), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/allergens/workspace", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"reviewed\":true"));

        let chk = st.dispatch_at(&mk_req("POST", "/v1/allergens/check-cart", &[("Authorization", &hdr)], json!({
            "item_ids": ["itm-chai", "itm-paneer"], "avoid_allergens": ["milk"]
        })), NOW);
        assert!(chk.status == "200 OK" && chk.body.contains("\"safe\":false") && chk.body.contains("itm-chai"));

        let mut safe_req = mk_req("GET", "/v1/allergens/safe-menu", &[("Authorization", &hdr)], Value::Null);
        safe_req.query = "outlet_id=out-main&exclude=milk".to_owned();
        let safe = st.dispatch_at(&safe_req, NOW);
        assert!(safe.status == "200 OK" && !safe.body.contains("itm-chai") && safe.body.contains("itm-paneer"));
    }

    #[test]
    fn feature_20_hardened_quote_pricing_config_verified_order_sc_and_rounding() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Configure outlet pricing defaults: 5% voluntary SC, rupee rounding, max 20% discount
        let cfg = st.dispatch_at(&mk_req("PUT", "/v1/orders/pricing-config/out-main", &[("Authorization", &hdr)], json!({
            "service_charge_enabled": true, "service_charge_bps": 500, "round_to_rupee": true,
            "default_packaging_fee_paise": 1000, "max_order_discount_bps": 2000
        })), NOW);
        assert!(cfg.status == "200 OK" && cfg.body.contains("\"service_charge_bps\":500"));

        // Invalid coupon rejected (422), discount above outlet cap rejected (422)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/orders/quote", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "coupon_code": "BADCODE", "items": [{ "item_id": "itm-chai", "qty": 2 }]
        })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/orders/quote", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "order_discount_bps": 2500, "items": [{ "item_id": "itm-chai", "qty": 2 }]
        })), NOW).status, "422 Unprocessable Entity");

        // Catalog-verified quote: ignores forged client unit_price_paise=1; uses 4000 paise * 3 = 12000
        // GST 5% = 600, voluntary SC 5% = 600, pre-round = 13200, non-taxable tip = 500 -> grand_with_tip = 13700
        let q = st.dispatch_at(&mk_req("POST", "/v1/orders/quote", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "tip_paise": 500,
            "items": [{ "item_id": "itm-chai", "unit_price_paise": 1, "qty": 3 }]
        })), NOW);
        assert!(q.status == "200 OK"
            && q.body.contains("\"pricing_source\":\"catalog_verified\"")
            && q.body.contains("\"taxable_paise\":12000")
            && q.body.contains("\"total_tax_paise\":600")
            && q.body.contains("\"service_charge_paise\":600")
            && q.body.contains("\"grand_total_with_tip_paise\":13700"));

        // Waiving voluntary service charge zeroes SC; billing_state != shipping_state switches to IGST
        let qw = st.dispatch_at(&mk_req("POST", "/v1/orders/quote", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "waive_service_charge": true,
            "billing_state": "UP", "shipping_state": "MH",
            "items": [{ "item_id": "itm-chai", "qty": 1 }]
        })), NOW);
        assert!(qw.status == "200 OK"
            && qw.body.contains("\"service_charge_paise\":0")
            && qw.body.contains("\"service_charge_waived\":true")
            && qw.body.contains("\"igst_paise\":200"));

        // Paused item blocked from verified order creation (409)
        let _ = st.dispatch_at(&mk_req("POST", "/v1/catalog/items/itm-chai/pause", &[("Authorization", &hdr)], json!({ "duration_secs": 300 })), NOW);
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/orders/verified", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "items": [{ "item_id": "itm-chai", "qty": 1 }]
        })), NOW).status, "409 Conflict");
        let _ = st.dispatch_at(&mk_req("POST", "/v1/catalog/items/itm-chai/resume", &[("Authorization", &hdr)], Value::Null), NOW);

        // Verified order creation with takeaway packaging fee + allergen warning
        let _ = st.dispatch_at(&mk_req("POST", "/v1/allergens/menu/itm-chai/revisions", &[("Authorization", &hdr)], json!({ "contains": ["milk"] })), NOW);
        let _ = st.dispatch_at(&mk_req("POST", "/v1/allergens/dependencies", &[("Authorization", &hdr)], json!({ "node": "itm-chai", "allergen": "milk" })), NOW);
        let ord = st.dispatch_at(&mk_req("POST", "/v1/orders/verified", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "order_type": "takeaway", "avoid_allergens": ["milk"],
            "items": [{ "item_id": "itm-chai", "qty": 1 }]
        })), NOW);
        // 4000 taxable + 200 GST + 200 SC + 1000 packaging = 5400
        assert!(ord.status == "201 Created"
            && ord.body.contains("\"grand_total_paise\":5400")
            && ord.body.contains("milk"));
    }

    #[test]
    fn feature_21_strict_pay_at_outlet_policy_locks_tombstones_and_all_routes() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Default policy: Pay-at-Outlet locked, POS methods list returns only at-outlet tenders
        let pol = st.dispatch_at(&mk_req("GET", "/v1/payments/policy", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(pol.status == "200 OK" && pol.body.contains("\"pay_at_outlet_locked\":true") && pol.body.contains("\"PAY_AT_OUTLET_ONLY\""));
        let meth = st.dispatch_at(&mk_req("GET", "/v1/payments/methods", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(meth.status == "200 OK" && meth.body.contains("Cash (Counter)") && !meth.body.contains("razorpay"));

        // Enabling online payments while locked returns 409 Conflict
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/payments/policy/out-main", &[("Authorization", &hdr)], json!({ "online_payments_enabled": true })), NOW).status, "409 Conflict");
        // Adding online tender to allowed_tenders returns 410 Gone
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/payments/policy/out-main", &[("Authorization", &hdr)], json!({ "allowed_tenders": ["cash", "online_upi"] })), NOW).status, "410 Gone");

        // All online tenders blocked across create, verified, settle, split-pay, mark-paid & tombstones (410)
        for tender in ["stripe", "cashfree", "netbanking", "payment_link", "online_upi"] {
            assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
                "outlet_id": "out-main", "payment_method": tender,
                "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }]
            })), NOW).status, "410 Gone");
        }
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/mark-paid"), &[("Authorization", &hdr)], json!({ "payment_method": "cashfree", "expected_version": 1 })), NOW).status, "410 Gone");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "netbanking", "expected_version": 1 })), NOW).status, "410 Gone");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/split-pay"), &[("Authorization", &hdr)], json!({ "legs": [{ "method": "paypal", "amount_paise": 4200 }] })), NOW).status, "410 Gone");

        // Explicit 410 tombstones on online payment endpoints + blocked attempt counter incremented
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/payments/checkout", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })), NOW).status, "410 Gone");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/payments/webhook/stripe", &[], json!({ "outlet_id": "out-main" })), NOW).status, "410 Gone");
        let pol_after = st.dispatch_at(&mk_req("GET", "/v1/payments/policy", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(pol_after.body.contains("\"blocked_attempts\":8"));
    }

    #[test]
    fn feature_22_hardened_order_stages_accept_kot_reprint_bill_and_guards() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "less sugar", "unit_price_paise": 4000, "qty": 2, "tax_bps": 500 }]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();

        // Invalid/missing lifecycle stage rejected (422 instead of silent 200)
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/orders/{oid}/lifecycle"), &[("Authorization", &hdr)], json!({ "expected_version": 1 })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/orders/{oid}/lifecycle"), &[("Authorization", &hdr)], json!({ "expected_version": 1, "kot": "BOGUS" })), NOW).status, "422 Unprocessable Entity");

        // Fire KOT -> sequential number, diff returned; reprint marks duplicate=true & copy=2
        let k1 = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/fire-kot"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(k1.status == "200 OK" && k1.body.contains("KOT-BJ01-0001") && k1.body.contains("\"duplicate\":false"));
        let k2 = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/fire-kot"), &[("Authorization", &hdr)], json!({ "reprint": true })), NOW + 5);
        assert!(k2.status == "200 OK" && k2.body.contains("\"duplicate\":true") && k2.body.contains("\"print_count\":2"));

        // Issue provisional bill -> board shows in bill_issued -> stages shows timestamps & allowed actions
        let bi = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/issue-bill"), &[("Authorization", &hdr)], Value::Null), NOW + 10);
        assert!(bi.status == "200 OK" && bi.body.contains("\"bill_issued\":true") && bi.body.contains("\"provisional\":true"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/orders/stages/board", &[("Authorization", &hdr)], Value::Null), NOW + 10).body.contains("bill_issued"));
        let stages = st.dispatch_at(&mk_req("GET", &format!("/v1/orders/{oid}/stages"), &[("Authorization", &hdr)], Value::Null), NOW + 10);
        assert!(stages.status == "200 OK" && stages.body.contains("order.kot_fire") && stages.body.contains("order.issue_bill") && stages.body.contains("settle"));

        // Void order -> terminal guard blocks subsequent KOT/bill/lifecycle transitions (409)
        let cur_ver = serde_json::from_str::<Value>(&bi.body).unwrap()["order"]["lifecycle"]["version"].as_u64().unwrap();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/void"), &[("Authorization", &hdr)], json!({ "expected_version": cur_ver, "reason": "Customer changed mind" })), NOW + 15).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/fire-kot"), &[("Authorization", &hdr)], Value::Null), NOW + 20).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/issue-bill"), &[("Authorization", &hdr)], Value::Null), NOW + 20).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/orders/{oid}/lifecycle"), &[("Authorization", &hdr)], json!({ "expected_version": cur_ver + 1, "kot": "Ready" })), NOW + 20).status, "409 Conflict");

        // Pending order cannot fire KOT before accept; reject requires reason >= 3
        let o2 = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let o2_id = serde_json::from_str::<Value>(&o2.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        st.orders.get_mut(&o2_id).unwrap().lifecycle.acceptance = bhojantra_core::ledger_math::AcceptanceState::Pending;
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o2_id}/fire-kot"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o2_id}/reject"), &[("Authorization", &hdr)], json!({ "reason": "no" })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o2_id}/accept"), &[("Authorization", &hdr)], json!({ "auto_fire_kot": true })), NOW).status, "200 OK");
    }

    #[test]
    fn feature_23_hardened_settlement_balanced_journals_no_gaps_and_refunds() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Order with taxable 3333 + GST 5% (~167 -> CGST 83 + SGST 84) + packaging 1000 + rounding -> round_to_rupee=true
        let o1 = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "packaging_fee_paise": 1000, "voluntary_service_charge_paise": 500, "round_to_rupee": true,
            "items": [{ "item_name": "Special Tea", "station": "hot", "notes": "", "unit_price_paise": 3333, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let o1_val = serde_json::from_str::<Value>(&o1.body).unwrap();
        let o1_id = o1_val["order"]["id"].as_str().unwrap().to_owned();
        let grand = o1_val["order"]["pricing"]["grand_total_paise"].as_i64().unwrap();

        // Stale expected_version fails WITHOUT burning invoice serial!
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o1_id}/mark-paid"), &[("Authorization", &hdr)], json!({ "expected_version": 99 })), NOW).status, "409 Conflict");
        assert_eq!(st.outlets.get("out-main").unwrap().invoice_serial, 0);

        // Split payment (Cash + UPI) posts EXACT balanced journal including CGST, SGST, Charges & Rounding!
        let part_a = grand / 2;
        let part_b = grand - part_a;
        let sp = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o1_id}/split-pay"), &[("Authorization", &hdr)], json!({
            "expected_version": 1,
            "legs": [{ "method": "cash", "amount_paise": part_a }, { "method": "upi", "amount_paise": part_b }]
        })), NOW);
        assert!(sp.status == "200 OK"
            && sp.body.contains("BJ01-")
            && sp.body.contains("000001")
            && sp.body.contains("1001 Cash in Drawer")
            && sp.body.contains("1002 UPI / Bank Clearing")
            && sp.body.contains("2101 CGST Output Payable")
            && sp.body.contains("2102 SGST Output Payable")
            && sp.body.contains("4100 Service, Packaging & Delivery Charges"));

        // Double-settlement blocked (409) and serial stays 1 (no gap!)
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o1_id}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 2 })), NOW).status, "409 Conflict");
        assert_eq!(st.outlets.get("out-main").unwrap().invoice_serial, 1);

        // Partial refund posts reversing journal, updates billing -> PartiallyRefunded; full refund -> Refunded
        let rf1 = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o1_id}/refund"), &[("Authorization", &hdr)], json!({ "amount_paise": 1000, "method": "cash", "reason": "Packaging damaged" })), NOW);
        assert!(rf1.status == "200 OK" && rf1.body.contains("PartiallyRefunded") && rf1.body.contains("4010 Sales Returns & Refunds"));
        assert!(st.dispatch_at(&mk_req("GET", &format!("/v1/orders/{o1_id}/payments"), &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"refunded_paise\":1000"));
        assert!(st.dispatch_at(&mk_req("GET", &format!("/v1/orders/{o1_id}/journal"), &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"count\":2"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/invoices", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("000001"));
    }

    #[test]
    fn feature_24_hardened_cancel_void_cleanup_reversal_and_summary() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Reason catalog & validation guards
        assert!(st.dispatch_at(&mk_req("GET", "/v1/orders/cancel-reasons", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("customer_request"));

        let o1 = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 2, "tax_bps": 500 }]
        })), NOW);
        let o1_id = serde_json::from_str::<Value>(&o1.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();

        // Short reason & invalid reason_code rejected (422)
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o1_id}/cancel"), &[("Authorization", &hdr)], json!({ "reason": "no" })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o1_id}/cancel"), &[("Authorization", &hdr)], json!({ "reason": "wrong item", "reason_code": "made_up" })), NOW).status, "422 Unprocessable Entity");

        // Link coupon redemption + pickup point, then cancel -> automatically reverted & released!
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons", &[("Authorization", &hdr)], json!({ "code": "CNL10", "kind": "FLAT", "flat_discount_paise": 1000 })), NOW).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/catalog/coupons/redeem", &[("Authorization", &hdr)], json!({ "code": "CNL10", "order_id": o1_id, "order_paise": 8000 })), NOW).status, "200 OK");
        let pp = st.dispatch_at(&mk_req("POST", "/v1/catalog/pickup-points", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "name": "Counter Z" })), NOW);
        let pid = serde_json::from_str::<Value>(&pp.body).unwrap()["pickup_point"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/catalog/pickup-points/{pid}/assign-order"), &[("Authorization", &hdr)], json!({ "order_id": o1_id })), NOW).status, "200 OK");

        let cnl = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o1_id}/cancel"), &[("Authorization", &hdr)], json!({
            "reason_code": "customer_request", "reason": "Guest walked out"
        })), NOW);
        assert!(cnl.status == "200 OK" && cnl.body.contains("\"coupon_reverted\":true") && cnl.body.contains("\"pickup_released\":true"));
        assert_eq!(st.tools.coupons.get("CNL10").unwrap().used_count, 0);
        // Double cancel rejected (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o1_id}/cancel"), &[("Authorization", &hdr)], json!({ "reason": "Again here" })), NOW).status, "409 Conflict");

        // Void paid bill posts reversing journal + double void blocked (409) + leakage summary populated
        let o2 = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 10000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let o2_id = serde_json::from_str::<Value>(&o2.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o2_id}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 1 })), NOW);
        let vd = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o2_id}/void"), &[("Authorization", &hdr)], json!({
            "expected_version": 2, "reason_code": "duplicate_entry", "reason": "Duplicate bill punched"
        })), NOW);
        assert!(vd.status == "200 OK" && vd.body.contains("\"reversal_journal_id\":\"") && st.outbox.jobs.len() == 1);
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o2_id}/void"), &[("Authorization", &hdr)], json!({ "expected_version": 3, "reason": "Twice" })), NOW).status, "409 Conflict");
        let sum = st.dispatch_at(&mk_req("GET", "/v1/orders/voided/summary", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(sum.status == "200 OK" && sum.body.contains("\"total_count\":2") && sum.body.contains("duplicate_entry"));
    }

    #[test]
    fn feature_25_hardened_customers_lookup_merge_loyalty_dues_and_guards() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        let c1 = st.dispatch_at(&mk_req("POST", "/v1/customers", &[("Authorization", &hdr)], json!({
            "name": "Asha Sharma", "phone": "+91 98765 11111", "tags": ["vip"], "allergies": ["peanuts"]
        })), NOW);
        let c2 = st.dispatch_at(&mk_req("POST", "/v1/customers", &[("Authorization", &hdr)], json!({
            "name": "Asha S", "phone": "9876522222", "gstin": "09ABCDE1234F1Z5", "shipping_addresses": ["Office B"]
        })), NOW);
        assert_eq!(c1.status, "201 Created");
        assert_eq!(c2.status, "201 Created");
        let c1_id = serde_json::from_str::<Value>(&c1.body).unwrap()["customer"]["id"].as_str().unwrap().to_owned();
        let c2_id = serde_json::from_str::<Value>(&c2.body).unwrap()["customer"]["id"].as_str().unwrap().to_owned();

        // Update phone collision blocked (409) & short name blocked (422)
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/customers/{c2_id}"), &[("Authorization", &hdr)], json!({ "phone": "9876511111" })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/customers/{c2_id}"), &[("Authorization", &hdr)], json!({ "name": "A" })), NOW).status, "422 Unprocessable Entity");

        // Phone lookup finds customer by last 10 digits
        let mut lu = mk_req("GET", "/v1/customers/lookup", &[("Authorization", &hdr)], Value::Null);
        lu.query = "phone=98765-11111".to_owned();
        assert!(st.dispatch_at(&lu, NOW).body.contains("Asha Sharma"));

        // Loyalty ledger + insufficient balance guard (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/customers/{c1_id}/loyalty"), &[("Authorization", &hdr)], json!({ "delta_points": 50, "reason": "welcome" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/customers/{c1_id}/loyalty"), &[("Authorization", &hdr)], json!({ "delta_points": -80 })), NOW).status, "409 Conflict");

        // Credit dues charge + idempotent payment + overpayment guard (422) + delete guard (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/customers/{c1_id}/dues/charge"), &[("Authorization", &hdr)], json!({ "amount_paise": 50000, "request_id": "chg-1" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/customers/{c1_id}/dues/payment"), &[("Authorization", &hdr)], json!({ "amount_paise": 60000, "method": "cash" })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/customers/{c1_id}/dues/payment"), &[("Authorization", &hdr)], json!({ "amount_paise": 20000, "method": "upi", "request_id": "pay-1" })), NOW).status, "200 OK");
        // Replay same request_id does not double-deduct
        let replay = st.dispatch_at(&mk_req("POST", &format!("/v1/customers/{c1_id}/dues/payment"), &[("Authorization", &hdr)], json!({ "amount_paise": 20000, "method": "upi", "request_id": "pay-1" })), NOW);
        assert!(replay.body.contains("\"idempotent_replay\":true") && replay.body.contains("\"due_balance_paise\":30000"));
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/customers/{c1_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/customers/dues", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"total_outstanding_paise\":30000"));

        // Merge duplicate c2 -> c1 transfers GSTIN, shipping address & removes c2
        let mg = st.dispatch_at(&mk_req("POST", "/v1/customers/merge", &[("Authorization", &hdr)], json!({ "source_id": c2_id, "target_id": c1_id })), NOW);
        assert!(mg.status == "200 OK" && mg.body.contains("09ABCDE1234F1Z5") && mg.body.contains("Office B"));
        assert_eq!(st.dispatch_at(&mk_req("GET", &format!("/v1/customers/{c2_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "404 Not Found");
    }

    #[test]
    fn feature_26_hardened_extra_counters_variance_preflight_and_day_close() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Add extra billing counter (sub-POS) with opening float
        let reg = st.dispatch_at(&mk_req("POST", "/v1/pos/registers", &[("Authorization", &hdr)], json!({
            "id": "reg-patio", "label": "Patio Counter", "outlet_id": "out-main", "opening_float_paise": 50000
        })), NOW);
        assert!(reg.status == "201 Created" && reg.body.contains("\"is_main\":false"));

        // BillIssued order blocks day-close preflight (previously only checked Unpaid!)
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/issue-bill"), &[("Authorization", &hdr)], Value::Null), NOW);
        let pf = st.dispatch_at(&mk_req("POST", "/v1/day-close/preflight", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })), NOW);
        assert!(pf.status == "409 Conflict" && pf.body.contains("\"bill_issued_orders_count\":1") && pf.body.contains("Patio Counter"));

        // Close sub-POS with variance tracking; incomplete checklist still blocks execute
        let cl = st.dispatch_at(&mk_req("POST", "/v1/pos/registers/close", &[("Authorization", &hdr)], json!({
            "register_id": "reg-patio", "counted_paise": 49500, "note": "Short Rs 5"
        })), NOW);
        assert!(cl.status == "200 OK" && cl.body.contains("\"variance_paise\":-500") && cl.body.contains("\"variance_kind\":\"short\""));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/pos/registers/close", &[("Authorization", &hdr)], json!({ "register_id": "reg-bar" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 2 })), NOW).status, "200 OK");

        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/day-close/execute", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main",
            "checklist": { "items_confirmed": true, "discounts_approved": false, "complimentary_logged": true, "tax_mode_checked": true, "table_cleared": true }
        })), NOW).status, "409 Conflict");

        // All clear -> day-close succeeds & records immutable Z-record + summary
        let dc = st.dispatch_at(&mk_req("POST", "/v1/day-close/execute", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "note": "Clean close",
            "checklist": { "items_confirmed": true, "discounts_approved": true, "complimentary_logged": true, "tax_mode_checked": true, "table_cleared": true }
        })), NOW);
        assert!(dc.status == "200 OK" && dc.body.contains("\"paid_sales_paise\":4200"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/day-close/history", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("Clean close"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/pos/registers/summary", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"open_count\":0"));
    }

    #[test]
    fn feature_27_hardened_offline_sync_pricing_conflicts_and_mappings() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Lock previous month to test offline period-lock quarantine
        let prev_day_ts = NOW - 86_400;
        let sb = st.dispatch_at(&mk_req("POST", "/v1/sync/batch", &[("Authorization", &hdr), ("X-Station-Id", "pos-tab-2")], json!({
            "outlet_id": "out-main",
            "orders": [
                {
                    "temp_offline_id": "TMP-OFF-001", "payment_method": "cash", "created_unix": prev_day_ts,
                    "packaging_fee_paise": 500, "round_to_rupee": true,
                    "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 2, "tax_bps": 500 }]
                },
                {
                    "temp_offline_id": "TMP-OFF-001", "payment_method": "cash", "created_unix": prev_day_ts,
                    "packaging_fee_paise": 500, "round_to_rupee": true,
                    "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 9999, "qty": 2, "tax_bps": 500 }]
                },
                {
                    "temp_offline_id": "TMP-OFF-ONL", "payment_method": "stripe",
                    "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }]
                }
            ]
        })), NOW);
        // 1 synced (with packaging 500 preserved -> 8000+400+500=8900), 1 tampered duplicate conflict, 1 online tender rejected!
        assert!(sb.status == "200 OK"
            && sb.body.contains("\"synced\":1")
            && sb.body.contains("\"conflicts\":1")
            && sb.body.contains("\"rejected\":1")
            && sb.body.contains("DUPLICATE_TMP_PAYLOAD_MISMATCH")
            && sb.body.contains("ONLINE_PAYMENT_DISABLED"));

        let maps = st.dispatch_at(&mk_req("GET", "/v1/sync/mappings", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(maps.status == "200 OK" && maps.body.contains("TMP-OFF-001"));
        let oid = serde_json::from_str::<Value>(&maps.body).unwrap()["mappings"][0]["server_order_id"].as_str().unwrap().to_owned();
        assert_eq!(st.orders.get(&oid).unwrap().pricing.grand_total_paise, 8_900);
        assert_eq!(st.orders.get(&oid).unwrap().created_unix, prev_day_ts);

        let cf = st.dispatch_at(&mk_req("GET", "/v1/sync/conflicts", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(cf.status == "200 OK" && cf.body.contains("\"count\":2"));
        let cid = serde_json::from_str::<Value>(&cf.body).unwrap()["conflicts"][0]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/sync/conflicts/{cid}/resolve"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/sync/status", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"open_conflicts\":1"));
    }

    #[test]
    fn feature_28_hardened_aggregator_lifecycle_menu_map_cancel_and_reconciliation() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Configure provider with per-provider secret (masked on read), commission 20% + 18% GST + 1% TCS, strict menu match
        let prov_secret = "alpha-platform-secret-2026-xyz";
        let pc = st.dispatch_at(&mk_req("PUT", "/v1/aggregator/providers/delivery_alpha", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main",
            "display_label": "Alpha Delivery",
            "store_ref": "STORE-A1",
            "strict_menu_match": true,
            "commission_bps": 2000,
            "commission_gst_bps": 1800,
            "tcs_bps": 100,
            "webhook_secret": prov_secret
        })), NOW);
        assert!(pc.status == "200 OK" && pc.body.contains("\"webhook_secret_set\":true") && !pc.body.contains(prov_secret));

        // Map external SKU to live Masala Chai catalog item with platform price 5000 paise
        let mm = st.dispatch_at(&mk_req("POST", "/v1/aggregator/menu-map", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main",
            "provider": "delivery_alpha",
            "external_item_id": "EXT-CHAI-1",
            "external_name": "Hot Masala Chai",
            "menu_item_id": "itm-chai",
            "platform_price_paise": 5000
        })), NOW);
        assert_eq!(mm.status, "200 OK");

        // Signed webhook with timestamp + forged client price (must use mapped price 5000, not 1!)
        let order_payload = json!({
            "event_id": "PLAT-101",
            "store_ref": "STORE-A1",
            "order_type": "delivery",
            "payment_mode": "prepaid",
            "customer": { "name": "Ravi", "phone": "9876543210" },
            "delivery": { "address": "12 MG Road", "pincode": "273001" },
            "items": [{ "external_item_id": "EXT-CHAI-1", "name": "Hot Masala Chai", "qty": 2, "unit_price_paise": 1 }]
        });
        let raw = order_payload.to_string();
        let ts_s = NOW.to_string();
        let signed = format!("{ts_s}.{raw}");
        let sig = bhojantra_core::security::hex_encode(&bhojantra_core::security::hmac_sha256(prov_secret.as_bytes(), signed.as_bytes()));
        let ing = st.dispatch_at(&mk_req(
            "POST", "/v1/webhooks/aggregator",
            &[("X-Aggregator-Provider", "delivery_alpha"), ("X-Webhook-Timestamp", &ts_s), ("X-Webhook-Signature", &format!("sha256={sig}"))],
            order_payload,
        ), NOW);
        // 2 * 5000 = 10000 + 5% GST 500 = 10500; commission 2100, gst 378, tcs 105 -> net 7917
        assert!(ing.status == "201 Created" && ing.body.contains("\"gross_paise\":10500") && ing.body.contains("\"net_payout_paise\":7917"));

        // Verify stale timestamp is rejected (401)
        let old_ts = (NOW - 600).to_string();
        let stale = st.dispatch_at(&mk_req(
            "POST", "/v1/webhooks/aggregator",
            &[("X-Aggregator-Provider", "delivery_alpha"), ("X-Webhook-Timestamp", &old_ts), ("X-Webhook-Signature", "sha256=bad")],
            json!({ "event": "ping" }),
        ), NOW);
        assert_eq!(stale.status, "401 Unauthorized");

        // Verify GET /v1/aggregator/orders returns non-null payload & masked phone
        let list = st.dispatch_at(&mk_req("GET", "/v1/aggregator/orders", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(list.status == "200 OK" && list.body.contains("PLAT-101") && list.body.contains("******3210") && !list.body.contains("9876543210") && !list.body.contains("\"payload\":null"));

        // Lifecycle: accept -> preparing (auto-updates linked StoredOrder KOT) -> platform cancel triggers needs_attention!
        let acc = st.dispatch_at(&mk_req("POST", "/v1/aggregator/orders/PLAT-101/accept", &[("Authorization", &hdr)], json!({ "prep_time_minutes": 25, "auto_fire_kot": true })), NOW);
        assert!(acc.status == "200 OK" && acc.body.contains("\"prep_time_minutes\":25"));
        let st_upd = st.dispatch_at(&mk_req("POST", "/v1/aggregator/orders/PLAT-101/status", &[("Authorization", &hdr)], json!({
            "status": "preparing", "rider_name": "Arjun", "rider_phone": "9988776655", "eta_minutes": 18
        })), NOW);
        assert!(st_upd.status == "200 OK" && st_upd.body.contains("******6655"));

        // Signed platform cancel after kitchen started flags needs_attention instead of silently cancelling!
        let c_payload = json!({ "event": "order.cancelled", "event_id": "PLAT-101", "reason": "Customer called support" });
        let c_sig = bhojantra_core::security::hex_encode(&bhojantra_core::security::hmac_sha256(prov_secret.as_bytes(), c_payload.to_string().as_bytes()));
        let cancel = st.dispatch_at(&mk_req(
            "POST", "/v1/webhooks/aggregator",
            &[("X-Aggregator-Provider", "delivery_alpha"), ("X-Webhook-Signature", &c_sig)],
            c_payload,
        ), NOW);
        assert!(cancel.status == "200 OK" && cancel.body.contains("\"needs_attention\":true"));

        // Pause store blocks new orders (409 STORE_PAUSED)
        let pause = st.dispatch_at(&mk_req("POST", "/v1/aggregator/providers/delivery_alpha/pause", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "paused": true, "reason": "Rush hour" })), NOW);
        assert!(pause.status == "200 OK" && pause.body.contains("\"paused\":true"));
        let p2 = json!({ "event_id": "PLAT-102", "items": [{ "external_item_id": "EXT-CHAI-1", "qty": 1 }] });
        let p2_sig = bhojantra_core::security::hex_encode(&bhojantra_core::security::hmac_sha256(prov_secret.as_bytes(), p2.to_string().as_bytes()));
        let paused_ing = st.dispatch_at(&mk_req("POST", "/v1/webhooks/aggregator", &[("X-Aggregator-Provider", "delivery_alpha"), ("X-Webhook-Signature", &p2_sig)], p2), NOW);
        assert!(paused_ing.status == "409 Conflict" && paused_ing.body.contains("STORE_PAUSED"));

        // Reconciliation & outbound callback audit log
        let rec = st.dispatch_at(&mk_req("GET", "/v1/aggregator/reconciliation", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(rec.status == "200 OK" && rec.body.contains("\"net_payout_paise\":7917") && rec.body.contains("\"commission_paise\":2100"));
        let cbs = st.dispatch_at(&mk_req("GET", "/v1/aggregator/callbacks", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(cbs.status == "200 OK" && cbs.body.contains("order.accepted") && cbs.body.contains("order.preparing"));
    }

    #[test]
    fn feature_29_hardened_zero_price_zero_pii_kds_sla_bump_recall_and_perf() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Configure SLA warning=5m, overdue=10m
        let cfg = st.dispatch_at(&mk_req("PUT", "/v1/kds/config/out-main", &[("Authorization", &hdr)], json!({
            "warning_minutes": 5, "overdue_minutes": 10, "include_unassigned_station": true
        })), NOW);
        assert!(cfg.status == "200 OK" && cfg.body.contains("\"warning_minutes\":5"));

        // Create order with accidental phone & email inside kitchen note + unassigned item + priced item
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash", "customer_phone": "9876543210",
            "items": [
                { "item_name": "Paneer Tikka", "station": "grill", "notes": "call 98765-43210 or chef@example.com", "unit_price_paise": 26000, "qty": 2, "tax_bps": 500 },
                { "item_name": "Extra Mint Chutney", "station": "", "notes": "side cup", "unit_price_paise": 2000, "qty": 1, "tax_bps": 500 }
            ]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();

        // Pinned grill station shows Tikka AND unassigned Chutney, with ZERO prices/phones/emails
        let grill = st.dispatch_at(&mk_req("GET", "/v1/kds/orders/station/grill", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(grill.status == "200 OK"
            && grill.body.contains("Paneer Tikka")
            && grill.body.contains("Extra Mint Chutney")
            && grill.body.contains("[redacted]")
            && !grill.body.contains("26000")
            && !grill.body.contains("9876543210")
            && !grill.body.contains("98765-43210")
            && !grill.body.contains("chef@example.com"));
        for field in bhojantra_core::rbac::KDS_FORBIDDEN_FIELDS {
            assert!(!grill.body.contains(field), "KDS leaked forbidden field: {field}");
        }

        // Priority rush -> Preparing -> Ready -> Served hides from live board -> appears in /served -> Recall brings back!
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/kds/orders/{oid}/priority"), &[("Authorization", &hdr)], json!({ "priority": true })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/kds/orders/{oid}/status"), &[("Authorization", &hdr)], json!({ "status": "preparing" })), NOW + 60).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/kds/orders/{oid}/status"), &[("Authorization", &hdr)], json!({ "status": "ready" })), NOW + 420).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/kds/orders/{oid}/status"), &[("Authorization", &hdr)], json!({ "status": "served" })), NOW + 480).status, "200 OK");

        // Served ticket disappears from active board
        let live_after = st.dispatch_at(&mk_req("GET", "/v1/kds/orders", &[("Authorization", &hdr)], Value::Null), NOW + 500);
        assert!(!live_after.body.contains(&oid));

        // Served ticket appears in /served recall board & performance report records 360s prep time (420-60)
        assert!(st.dispatch_at(&mk_req("GET", "/v1/kds/served", &[("Authorization", &hdr)], Value::Null), NOW + 500).body.contains(&oid));
        let perf = st.dispatch_at(&mk_req("GET", "/v1/kds/performance", &[("Authorization", &hdr)], Value::Null), NOW + 500);
        assert!(perf.status == "200 OK" && perf.body.contains("\"avg_prep_secs\":360"));

        // Recall brings it back to active board as Preparing with recalled_count=1
        let rec = st.dispatch_at(&mk_req("POST", &format!("/v1/kds/orders/{oid}/recall"), &[("Authorization", &hdr)], Value::Null), NOW + 510);
        assert!(rec.status == "200 OK" && rec.body.contains("\"recalled_count\":1"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/kds/orders", &[("Authorization", &hdr)], Value::Null), NOW + 520).body.contains(&oid));
    }

    #[test]
    fn feature_30_hardened_kot_tickets_station_splits_waiter_slips_and_reprints() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // First print creates NEW ticket with station splits & scrubbed note
        let k1 = st.dispatch_at(&mk_req("POST", "/v1/kds/kot-diff", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "kot_id": "KOT-500", "table": "T-12", "order_type": "dine_in",
            "lines": [
                { "item_id": "itm-tikka", "name": "Paneer Tikka", "station": "grill", "qty": 2, "notes": "call 9876543210" },
                { "item_id": "itm-chai", "name": "Masala Chai", "station": "hot", "qty": 1, "notes": "less sugar" }
            ]
        })), NOW);
        assert!(k1.status == "200 OK"
            && k1.body.contains("\"ticket_type\":\"NEW\"")
            && k1.body.contains("\"grill\"")
            && k1.body.contains("\"hot\"")
            && k1.body.contains("[redacted]")
            && !k1.body.contains("9876543210"));

        // Duplicate non-reprint -> 409; explicit reprint without reason -> 422; unprinted ticket reprint -> 409
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/kds/kot-diff", &[("Authorization", &hdr)], json!({
            "kot_id": "KOT-500", "lines": []
        })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/kds/tickets/KOT-999/reprint", &[("Authorization", &hdr)], json!({ "reason": "lost slip" })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/kds/tickets/KOT-500/reprint", &[("Authorization", &hdr)], json!({ "reason": "x" })), NOW).status, "422 Unprocessable Entity");

        // Explicit reprint with reason stamps *** REPRINT #1 *** and logs history
        let rp = st.dispatch_at(&mk_req("POST", "/v1/kds/tickets/KOT-500/reprint", &[("Authorization", &hdr)], json!({ "reason": "printer jammed" })), NOW + 10);
        assert!(rp.status == "200 OK" && rp.body.contains("*** REPRINT #1 ***") && rp.body.contains("\"reprint_count\":1"));
        let slip = st.dispatch_at(&mk_req("GET", "/v1/kds/tickets/KOT-500/waiter-slip", &[("Authorization", &hdr)], Value::Null), NOW + 12);
        assert!(slip.status == "200 OK" && slip.body.contains("STATION: GRILL") && slip.body.contains("T-12") && slip.body.contains("*** REPRINT #1 ***"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/kds/tickets/KOT-500/reprints", &[("Authorization", &hdr)], Value::Null), NOW + 15).body.contains("printer jammed"));

        // Partial cancellation -> PARTIALLY_CANCELLED -> manager verify-cancel succeeds!
        let mod_k = st.dispatch_at(&mk_req("POST", "/v1/kds/kot-diff", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "kot_id": "KOT-500", "table": "T-12", "reprint": true,
            "lines": [{ "item_id": "itm-tikka", "name": "Paneer Tikka", "station": "grill", "qty": 2, "notes": "" }]
        })), NOW + 20);
        assert!(mod_k.status == "200 OK" && mod_k.body.contains("\"ticket_type\":\"PARTIALLY_CANCELLED\""));
        let vc = st.dispatch_at(&mk_req("POST", "/v1/kds/tickets/KOT-500/verify-cancel", &[("Authorization", &hdr)], Value::Null), NOW + 25);
        assert!(vc.status == "200 OK" && vc.body.contains("\"cancel_verified\":true"));

        // Disabling reprint in policy blocks subsequent reprints (403)
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/kds/print-policy/out-main", &[("Authorization", &hdr)], json!({ "enable_reprint": false })), NOW + 30).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/kds/tickets/KOT-500/reprint", &[("Authorization", &hdr)], json!({ "reason": "second jam" })), NOW + 35).status, "403 Forbidden");
    }

    #[test]
    fn feature_31_hardened_course_timing_fire_next_delayed_and_watchdog() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Configure pacing gaps & overdue threshold
        let pc = st.dispatch_at(&mk_req("PUT", "/v1/kds/courses/pacing/out-main", &[("Authorization", &hdr)], json!({
            "warning_secs": 120, "overdue_secs": 300,
            "course_gaps_minutes": { "Drink": 0, "Starter": 2, "Main": 10, "Dessert": 20 }
        })), NOW);
        assert!(pc.status == "200 OK" && pc.body.contains("\"overdue_secs\":300"));

        // Hold Starter (due in 2m) and Main (due in 10m)
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Dal", "station": "hot", "notes": "", "unit_price_paise": 18000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/kds/courses", &[("Authorization", &hdr)], json!({
            "order_id": oid, "course": "Starter", "state": "Hold"
        })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/kds/courses", &[("Authorization", &hdr)], json!({
            "order_id": oid, "course": "Main", "state": "Hold"
        })), NOW).status, "200 OK");

        // At NOW + 180s Starter is due_to_fire & delayed! Watchdog tick generates alerts.
        let del = st.dispatch_at(&mk_req("GET", "/v1/kds/courses/delayed", &[("Authorization", &hdr)], Value::Null), NOW + 180);
        assert!(del.status == "200 OK" && del.body.contains("Starter") && !del.body.contains("Main"));
        let tick = st.dispatch_at(&mk_req("POST", "/v1/kds/watchdog/tick", &[("Authorization", &hdr)], Value::Null), NOW + 400);
        assert!(tick.status == "200 OK" && tick.body.contains("\"delayed_courses_count\":1") && tick.body.contains("\"delayed_orders_count\":1"));

        // fire-next fires Starter -> then fires Main -> then 409 NO_HELD_COURSE
        let fn1 = st.dispatch_at(&mk_req("POST", &format!("/v1/kds/courses/{oid}/fire-next"), &[("Authorization", &hdr)], Value::Null), NOW + 410);
        assert!(fn1.status == "200 OK" && fn1.body.contains("\"course\":\"Starter\""));
        let fn2 = st.dispatch_at(&mk_req("POST", &format!("/v1/kds/courses/{oid}/fire-next"), &[("Authorization", &hdr)], Value::Null), NOW + 420);
        assert!(fn2.status == "200 OK" && fn2.body.contains("\"course\":\"Main\""));
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/kds/courses/{oid}/fire-next"), &[("Authorization", &hdr)], Value::Null), NOW + 425).status, "409 Conflict");

        // Ack clears alerts
        let ack = st.dispatch_at(&mk_req("POST", "/v1/kds/watchdog/ack", &[("Authorization", &hdr)], Value::Null), NOW + 430);
        assert!(ack.status == "200 OK" && ack.body.contains("\"acknowledged\":true"));
    }

    #[test]
    fn feature_32_hardened_tables_salted_pin_lockout_unpaid_close_and_turnover() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Create table + duplicate label guard (409)
        let t = st.dispatch_at(&mk_req("POST", "/v1/tables", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "label": "VIP-9", "zone": "Terrace", "capacity": 6
        })), NOW);
        assert_eq!(t.status, "201 Created");
        let tid = serde_json::from_str::<Value>(&t.body).unwrap()["table"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/tables", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "label": "vip-9", "zone": "Terrace", "capacity": 4
        })), NOW).status, "409 Conflict");

        // Open without PIN generates non-weak 6-digit PIN (never leaks hash in GET!)
        let op = st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{tid}/open"), &[("Authorization", &hdr)], json!({ "guest_count": 4, "guest_name": "Meera" })), NOW);
        assert_eq!(op.status, "200 OK");
        let pin = serde_json::from_str::<Value>(&op.body).unwrap()["issued_pin"].as_str().unwrap().to_owned();
        assert!(pin.len() == 6 && pin != "749281");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{tid}/open"), &[("Authorization", &hdr)], json!({})), NOW).status, "409 Conflict");

        let get_t = st.dispatch_at(&mk_req("GET", &format!("/v1/tables/{tid}"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(get_t.status == "200 OK" && get_t.body.contains("\"pin_set\":true") && !get_t.body.contains("seating_pin_hash"));

        // Verify valid PIN -> wrong PINs 5x lock out table (423 Locked)
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{tid}/verify-pin"), &[], json!({ "pin": pin })), NOW).status, "200 OK");
        for _ in 0..4 {
            assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{tid}/verify-pin"), &[], json!({ "pin": "000000" })), NOW).status, "401 Unauthorized");
        }
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{tid}/verify-pin"), &[], json!({ "pin": "000000" })), NOW).status, "423 Locked");

        // Rotate PIN clears lockout & updates PIN
        let rot = st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{tid}/rotate-pin"), &[("Authorization", &hdr)], json!({ "pin": "839204" })), NOW + 10);
        assert_eq!(rot.status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{tid}/verify-pin"), &[], json!({ "pin": "839204" })), NOW + 11).status, "200 OK");

        // Link unpaid order -> close blocked (409 TABLE_HAS_UNPAID_ORDER) -> force_override succeeds & records turnover!
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 1, "tax_bps": 500 }]
        })), NOW + 20);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("PATCH", &format!("/v1/tables/{tid}"), &[("Authorization", &hdr)], json!({ "active_order_id": oid })), NOW + 20);
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{tid}/close"), &[("Authorization", &hdr)], json!({})), NOW + 1800).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{tid}/close"), &[("Authorization", &hdr)], json!({ "force_override": true })), NOW + 1800).status, "200 OK");

        let tv = st.dispatch_at(&mk_req("GET", "/v1/tables/turnovers", &[("Authorization", &hdr)], Value::Null), NOW + 1805);
        assert!(tv.status == "200 OK" && tv.body.contains("\"duration_minutes\":30") && tv.body.contains("VIP-9"));
    }

    #[test]
    fn feature_33_hardened_table_move_merge_unmerge_combine_and_splits() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        let mk_tbl = |st: &mut ServerState, label: &str, zone: &str| {
            let r = st.dispatch_at(&mk_req("POST", "/v1/tables", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "label": label, "zone": zone, "capacity": 4 })), NOW);
            serde_json::from_str::<Value>(&r.body).unwrap()["table"]["id"].as_str().unwrap().to_owned()
        };
        let t1 = mk_tbl(&mut st, "M-1", "Hall");
        let t2 = mk_tbl(&mut st, "M-2", "Hall");
        let t3 = mk_tbl(&mut st, "M-3", "Hall");
        let patio = mk_tbl(&mut st, "P-1", "Patio");

        // Cross-zone merge blocked (409); same-zone merge succeeds with combined_capacity=8
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{t1}/merge"), &[("Authorization", &hdr)], json!({ "table_ids": [patio] })), NOW).status, "409 Conflict");
        let mg = st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{t1}/merge"), &[("Authorization", &hdr)], json!({ "table_ids": [t2] })), NOW);
        assert!(mg.status == "200 OK" && mg.body.contains("\"combined_capacity\":8"));
        // Double merge blocked (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{t2}/merge"), &[("Authorization", &hdr)], json!({ "table_ids": [t3] })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{t1}/unmerge"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // Open t1 with PIN, attach order -> transfer to t3 migrates PIN & empties t1!
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{t1}/open"), &[("Authorization", &hdr)], json!({ "pin": "582914", "guest_count": 3 })), NOW);
        let o1 = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [
                { "item_name": "Roti", "station": "tandoor", "notes": "", "unit_price_paise": 2000, "qty": 4, "tax_bps": 500 },
                { "item_name": "Paneer", "station": "curry", "notes": "", "unit_price_paise": 20000, "qty": 1, "tax_bps": 500 }
            ]
        })), NOW);
        let o1_id = serde_json::from_str::<Value>(&o1.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("PATCH", &format!("/v1/tables/{t1}"), &[("Authorization", &hdr)], json!({ "active_order_id": o1_id })), NOW);
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{t1}/transfer-order"), &[("Authorization", &hdr)], json!({ "to_table_id": t3 })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{t1}/verify-pin"), &[], json!({ "pin": "582914" })), NOW).status, "404 Not Found");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{t3}/verify-pin"), &[], json!({ "pin": "582914" })), NOW).status, "200 OK");

        // Item-level split conserves exact total: 2 Roti (4200) split out from (8400+21000=29400) -> parent=25200, child=4200
        let si = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{o1_id}/split-items"), &[("Authorization", &hdr)], json!({
            "lines": [{ "index": 0, "qty": 2 }]
        })), NOW);
        assert!(si.status == "201 Created" && si.body.contains("\"parent_total_paise\":25200") && si.body.contains("\"child_total_paise\":4200"));
        let child_id = serde_json::from_str::<Value>(&si.body).unwrap()["child_order_id"].as_str().unwrap().to_owned();

        // Combine orders merges child back into parent (29400) & frees source table t2!
        let _ = st.dispatch_at(&mk_req("PATCH", &format!("/v1/tables/{t2}"), &[("Authorization", &hdr)], json!({ "active_order_id": child_id })), NOW);
        let cb = st.dispatch_at(&mk_req("POST", &format!("/v1/tables/{t3}/combine-orders"), &[("Authorization", &hdr)], json!({ "from_table_id": t2 })), NOW);
        assert!(cb.status == "200 OK" && cb.body.contains("\"new_total_paise\":29400"));

        // Custom & ratio split-bill modes
        assert!(st.dispatch_at(&mk_req("POST", "/v1/tables/split-bill", &[("Authorization", &hdr)], json!({ "total_paise": 1000, "amounts_paise": [600, 400] })), NOW).status == "200 OK");
        assert!(st.dispatch_at(&mk_req("POST", "/v1/tables/split-bill", &[("Authorization", &hdr)], json!({ "total_paise": 1000, "amounts_paise": [600, 300] })), NOW).status == "422 Unprocessable Entity");
        assert!(st.dispatch_at(&mk_req("POST", "/v1/tables/split-bill", &[("Authorization", &hdr)], json!({ "total_paise": 1000, "weights_bps": [5000, 3000, 2000] })), NOW).body.contains("[500,300,200]"));
    }

    #[test]
    fn feature_34_hardened_reservations_deposits_waitlist_and_noshow_sweep() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Reject past booking (422) and valid booking masks phone
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/reservations/book", &[("Authorization", &hdr)], json!({
            "table_id": "T1", "guest_name": "Kiran", "party_size": 2, "start_unix": NOW - 600
        })), NOW).status, "422 Unprocessable Entity");
        let r1 = st.dispatch_at(&mk_req("POST", "/v1/reservations/book", &[("Authorization", &hdr)], json!({
            "table_id": "T1", "guest_name": "Kiran", "phone": "9811223344", "party_size": 2,
            "start_unix": NOW + 3600, "turnover_minutes": 60, "grace_minutes": 15
        })), NOW);
        assert!(r1.status == "201 Created" && r1.body.contains("******3344") && !r1.body.contains("9811223344"));
        let r1_id = serde_json::from_str::<Value>(&r1.body).unwrap()["reservation"]["id"].as_str().unwrap().to_owned();

        // Overlapping booking rejected (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/reservations/book", &[("Authorization", &hdr)], json!({
            "table_id": "T1", "guest_name": "Other", "party_size": 2, "start_unix": NOW + 4200, "turnover_minutes": 60
        })), NOW).status, "409 Conflict");

        // Deposit (offline cash allowed, online blocked 410, over-refund blocked 422)
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/reservations/{r1_id}/deposit"), &[("Authorization", &hdr)], json!({ "amount_paise": 50000, "method": "stripe" })), NOW).status, "410 Gone");
        let dep = st.dispatch_at(&mk_req("POST", &format!("/v1/reservations/{r1_id}/deposit"), &[("Authorization", &hdr)], json!({ "amount_paise": 50000, "method": "cash" })), NOW);
        assert!(dep.status == "200 OK" && dep.body.contains("\"net_deposit_paise\":50000"));
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/reservations/{r1_id}/refund-deposit"), &[("Authorization", &hdr)], json!({ "amount_paise": 60000, "method": "cash" })), NOW).status, "422 Unprocessable Entity");
        assert!(st.dispatch_at(&mk_req("POST", &format!("/v1/reservations/{r1_id}/refund-deposit"), &[("Authorization", &hdr)], json!({ "amount_paise": 20000, "method": "cash" })), NOW).body.contains("\"net_deposit_paise\":30000"));

        // Sweep no-show releases overdue reservation & terminal cancel is blocked (409)!
        let sw = st.dispatch_at(&mk_req("POST", "/v1/reservations/sweep-no-shows", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })), NOW + 3600 + 16 * 60);
        assert!(sw.status == "200 OK" && sw.body.contains(&r1_id));
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/reservations/{r1_id}/cancel"), &[("Authorization", &hdr)], json!({ "reason": "late" })), NOW + 5000).status, "409 Conflict");

        // Waitlist add -> seat creates Seated reservation
        let wl = st.dispatch_at(&mk_req("POST", "/v1/reservations/waitlist", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "guest_name": "Neha", "phone": "9900112233", "party_size": 2
        })), NOW);
        assert_eq!(wl.status, "201 Created");
        let wid = serde_json::from_str::<Value>(&wl.body).unwrap()["entry"]["id"].as_str().unwrap().to_owned();
        let wls = st.dispatch_at(&mk_req("POST", &format!("/v1/reservations/waitlist/{wid}/seat"), &[("Authorization", &hdr)], json!({ "table_id": "T2" })), NOW);
        assert!(wls.status == "200 OK" && wls.body.contains("\"status\":\"Seated\""));
    }

    #[test]
    fn feature_35_hardened_bar_ml_wastage_reconcile_and_alerts() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Register bottle with cost (750mL @ ₹3000 = 300000 paise -> 30mL peg = 12000 paise)
        let b = st.dispatch_at(&mk_req("POST", "/v1/bar/bottles", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "BR-RUM-750", "name": "Aged Rum 750mL",
            "bottle_ml": 750, "stock_ml": 1500, "default_pour_ml": 30, "reorder_ml": 1000, "cost_per_bottle_paise": 300000
        })), NOW);
        assert!(b.status == "201 Created" && b.body.contains("\"cost_per_default_pour_paise\":12000"));
        // Duplicate SKU rejected (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/bar/bottles", &[("Authorization", &hdr)], json!({
            "sku": "BR-RUM-750", "name": "Dup", "bottle_ml": 750
        })), NOW).status, "409 Conflict");

        // Receive 1 case (6 x 750 = +4500 -> 6000mL), pour 60mL (5940mL), wastage 90mL (5850mL)
        assert!(st.dispatch_at(&mk_req("POST", "/v1/bar/receive-cases", &[("Authorization", &hdr)], json!({ "sku": "BR-RUM-750", "cases": 1, "bottles_per_case": 6 })), NOW).body.contains("\"stock_ml\":6000"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/bar/pour", &[("Authorization", &hdr)], json!({ "sku": "BR-RUM-750", "pour_ml": 60 })), NOW).body.contains("\"stock_ml\":5940"));
        let w = st.dispatch_at(&mk_req("POST", "/v1/bar/wastage", &[("Authorization", &hdr)], json!({ "sku": "BR-RUM-750", "ml": 90, "reason": "broken neck" })), NOW);
        assert!(w.status == "200 OK" && w.body.contains("\"stock_ml\":5850") && w.body.contains("\"cost_impact_paise\":-36000"));

        // Physical reconcile drops stock to 900mL -> triggers low-stock alert!
        let rec = st.dispatch_at(&mk_req("POST", "/v1/bar/reconcile", &[("Authorization", &hdr)], json!({ "sku": "BR-RUM-750", "physical_ml": 900, "reason": "audit" })), NOW);
        assert!(rec.status == "200 OK" && rec.body.contains("\"variance_ml\":-4950"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/bar/alerts", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("BR-RUM-750"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/bar/movements", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("broken neck"));
    }

    #[test]
    fn feature_36_hardened_guest_rooms_gst_folio_housekeeping_and_availability() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Tariff ₹8000/night (800000 paise) -> 18% GST slab!
        let r = st.dispatch_at(&mk_req("POST", "/v1/rooms", &[("Authorization", &hdr)], json!({
            "id": "RM-201", "outlet_id": "out-main", "name": "Royal Suite", "rate_paise": 800000, "capacity": 3
        })), NOW);
        assert!(r.status == "200 OK" && r.body.contains("\"gst_bps\":1800"));

        // Book 2 nights (1600000 + 288000 GST = 1888000), phone masked
        let b = st.dispatch_at(&mk_req("POST", "/v1/rooms/bookings", &[("Authorization", &hdr)], json!({
            "room_id": "RM-201", "guest_name": "Vikram", "phone": "9876501234",
            "check_in_unix": NOW, "check_out_unix": NOW + 2 * 86_400
        })), NOW);
        assert!(b.status == "201 Created" && b.body.contains("\"room_gst_paise\":288000") && b.body.contains("******1234") && !b.body.contains("9876501234"));
        let bid = serde_json::from_str::<Value>(&b.body).unwrap()["booking"]["id"].as_str().unwrap().to_owned();

        // Check-in -> add room-service folio charge (50000) -> check-out blocks online (410) -> cash settles 1938000 & sets dirty!
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/rooms/bookings/{bid}/check-in"), &[("Authorization", &hdr)], Value::Null), NOW + 10).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/rooms/bookings/{bid}/charge"), &[("Authorization", &hdr)], json!({ "description": "Room Dinner", "amount_paise": 50000 })), NOW + 20).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/rooms/bookings/{bid}/check-out"), &[("Authorization", &hdr)], json!({ "payment_method": "stripe" })), NOW + 30).status, "410 Gone");
        let co = st.dispatch_at(&mk_req("POST", &format!("/v1/rooms/bookings/{bid}/check-out"), &[("Authorization", &hdr)], json!({ "payment_method": "cash" })), NOW + 30);
        assert!(co.status == "200 OK" && co.body.contains("\"paid_paise\":1938000") && co.body.contains("\"housekeeping\":\"dirty\""));

        // After check-out, room is available again for same dates!
        let mut av_req = mk_req("GET", "/v1/rooms/available", &[("Authorization", &hdr)], Value::Null);
        av_req.query = format!("check_in_unix={NOW}&check_out_unix={}", NOW + 86_400);
        assert!(st.dispatch_at(&av_req, NOW + 40).body.contains("RM-201"));
    }

    #[test]
    fn feature_37_hardened_qr_dining_otp_cooldown_menu_order_and_revoke() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Issue OTP -> immediate repeat blocked by cooldown (429)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/email-otp/issue", &[], json!({ "email": "guest37@example.com", "test_code": "593827" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/email-otp/issue", &[], json!({ "email": "guest37@example.com", "test_code": "112233" })), NOW + 5).status, "429 Too Many Requests");

        // Verify OTP -> single-use consumed (replay rejected 401!)
        let qs = st.dispatch_at(&mk_req("POST", "/v1/qr/dining/session", &[], json!({ "table_id": "T1", "email": "guest37@example.com", "otp_code": "593827" })), NOW + 10);
        assert_eq!(qs.status, "201 Created");
        let qv: Value = serde_json::from_str(&qs.body).unwrap();
        let dtok = qv["dining_session_token"].as_str().unwrap().to_owned();
        let sid = qv["session_id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/dining/session", &[], json!({ "table_id": "T1", "email": "guest37@example.com", "otp_code": "593827" })), NOW + 11).status, "401 Unauthorized");

        // Token-gated guest menu hides cost fields; guest order uses server price (4000+5%=4200, ignoring forged 1!)
        let gm = st.dispatch_at(&mk_req("GET", "/v1/qr/dining/menu", &[("X-Dining-Token", &dtok)], Value::Null), NOW + 12);
        assert!(gm.status == "200 OK" && gm.body.contains("Masala Chai") && !gm.body.contains("cost_paise"));
        let go = st.dispatch_at(&mk_req("POST", "/v1/qr/dining/orders", &[("X-Dining-Token", &dtok)], json!({
            "items": [{ "menu_item_id": "itm-chai", "qty": 1, "unit_price_paise": 1 }]
        })), NOW + 15);
        assert!(go.status == "201 Created" && go.body.contains("\"grand_total_paise\":4200") && go.body.contains("pay_at_outlet"));

        // Call waiter -> revoke session invalidates token immediately (401)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/dining/call-waiter", &[("X-Dining-Token", &dtok)], json!({ "kind": "bill" })), NOW + 20).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/qr/dining/sessions/{sid}/revoke"), &[("Authorization", &hdr)], Value::Null), NOW + 25).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/qr/dining/menu", &[("X-Dining-Token", &dtok)], Value::Null), NOW + 26).status, "401 Unauthorized");

        // Prod mode blocks test_code override (403)
        st.cfg.production_mode = true;
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/email-otp/issue", &[], json!({ "email": "prod@example.com", "test_code": "654321" })), NOW + 40).status, "403 Forbidden");
    }

    #[test]
    fn feature_39_hardened_stock_expiry_alerts_lots_snooze_and_writeoff() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Add expired ingredient (2.000 L @ 6000 = 12000 paise loss) + expired GRN lot + depleted expired item (ignored!)
        let e1 = st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "EXP-CREAM", "name": "Heavy Cream", "unit": "L",
            "stock_milli": 2000, "alert_milli": 3000, "unit_cost_paise": 6000, "expiry_date": "2026-01-10"
        })), NOW);
        let e1_id = serde_json::from_str::<Value>(&e1.body).unwrap()["ingredient"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "EMPTY-OLD", "name": "Depleted Sauce", "unit": "L",
            "stock_milli": 0, "alert_milli": 1000, "unit_cost_paise": 5000, "expiry_date": "2025-12-01"
        })), NOW);

        // Alerts include EXP-CREAM (expired, 12000) + 2 seeded milk rows expiring within 7d of 2026-12-30 (74400+24800=99200),
        // ignore zero-stock EMPTY-OLD in expired! Total value at risk = 111200.
        let al = st.dispatch_at(&mk_req("GET", "/v1/inventory/alerts", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(al.status == "200 OK"
            && al.body.contains("\"expired_count\":1")
            && al.body.contains("\"expiring_soon_count\":2")
            && al.body.contains("\"total_value_at_risk_paise\":111200")
            && al.body.contains("EXP-CREAM")
            && !al.body.contains("\"sku\":\"EMPTY-OLD\",\"name\":\"Depleted Sauce\",\"batch_no\":\"\",\"stock_milli\":0,\"expiry_date\""));

        // Snooze alert hides it from active alerts
        let ack = st.dispatch_at(&mk_req("POST", "/v1/inventory/alerts/ack", &[("Authorization", &hdr)], json!({
            "alert_key": format!("exp:{e1_id}"), "outlet_id": "out-main", "snooze_hours": 12, "note": "awaiting pickup"
        })), NOW);
        assert_eq!(ack.status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/inventory/alerts", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"expired_count\":0"));

        // Write-off expired zeroes stock, logs waste movement & posts balanced Dr 5200 / Cr 1300 journal!
        let wo = st.dispatch_at(&mk_req("POST", "/v1/inventory/alerts/write-off-expired", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })), NOW);
        assert!(wo.status == "200 OK" && wo.body.contains("\"total_loss_paise\":12000"));
        assert_eq!(st.tools.ingredients[&e1_id].stock_milli, 0);
        assert!(st.tools.journal.iter().any(|j| j.lines.iter().any(|l| l.account_head.contains("5200") && l.debit_paise == 12000)));
    }

    #[test]
    fn feature_40_hardened_suppliers_validation_idem_pay_adjust_and_statement() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Invalid GSTIN rejected (422); valid supplier created; duplicate name/GSTIN rejected (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/suppliers", &[("Authorization", &hdr)], json!({ "name": "Bad Co", "gstin": "123" })), NOW).status, "422 Unprocessable Entity");
        let s = st.dispatch_at(&mk_req("POST", "/v1/suppliers", &[("Authorization", &hdr)], json!({
            "name": "Fresh Mills", "gstin": "09ABCDE1234F1Z5", "email": "ap@freshmills.example", "phone": "9810001122"
        })), NOW);
        assert_eq!(s.status, "201 Created");
        let sid = serde_json::from_str::<Value>(&s.body).unwrap()["supplier"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/suppliers", &[("Authorization", &hdr)], json!({ "name": "fresh mills" })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/suppliers", &[("Authorization", &hdr)], json!({ "name": "Other Co", "gstin": "09ABCDE1234F1Z5" })), NOW).status, "409 Conflict");

        // Increase opening dues via adjustment -> delete blocked (409) -> idempotent pay replays safely!
        let adj = st.dispatch_at(&mk_req("POST", &format!("/v1/suppliers/{sid}/adjust-dues"), &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "direction": "increase", "amount_paise": 50000, "reason": "opening balance"
        })), NOW);
        assert!(adj.status == "200 OK" && adj.body.contains("\"remaining_payable_paise\":50000"));
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/suppliers/{sid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");

        let p1 = st.dispatch_at(&mk_req("POST", &format!("/v1/suppliers/{sid}/pay"), &[("Authorization", &hdr), ("X-Idempotency-Key", "sup-idem-1")], json!({
            "outlet_id": "out-main", "amount_paise": 30000, "method": "upi", "reference": "UTR-77"
        })), NOW);
        assert!(p1.status == "200 OK" && p1.body.contains("\"remaining_payable_paise\":20000") && p1.body.contains("\"replayed\":false"));
        let p2 = st.dispatch_at(&mk_req("POST", &format!("/v1/suppliers/{sid}/pay"), &[("Authorization", &hdr), ("X-Idempotency-Key", "sup-idem-1")], json!({
            "outlet_id": "out-main", "amount_paise": 30000
        })), NOW);
        assert!(p2.status == "200 OK" && p2.body.contains("\"replayed\":true") && p2.body.contains("\"remaining_payable_paise\":20000"));

        // Statement & dues summary reflect exact remaining 20000 paise
        let st_resp = st.dispatch_at(&mk_req("GET", &format!("/v1/suppliers/{sid}/statement"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(st_resp.status == "200 OK" && st_resp.body.contains("UTR-77") && st_resp.body.contains("\"payable_paise\":20000"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/suppliers/dues/summary", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"total_paid_logged_paise\":30000"));
    }

    #[test]
    fn feature_41_hardened_po_draft_approve_partial_qc_grn_and_cancel_guard() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        let sup = st.dispatch_at(&mk_req("POST", "/v1/suppliers", &[("Authorization", &hdr)], json!({ "name": "Spice Hub" })), NOW);
        let sid = serde_json::from_str::<Value>(&sup.body).unwrap()["supplier"]["id"].as_str().unwrap().to_owned();
        let ing = st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "SP-CARD", "name": "Cardamom", "unit": "kg",
            "stock_milli": 0, "alert_milli": 500, "unit_cost_paise": 200000
        })), NOW);
        let iid = serde_json::from_str::<Value>(&ing.body).unwrap()["ingredient"]["id"].as_str().unwrap().to_owned();

        // Draft PO cannot be received until approved
        let po = st.dispatch_at(&mk_req("POST", "/v1/purchase-orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "supplier_id": sid, "status": "draft",
            "items": [{ "ingredient_id": iid, "sku": "SP-CARD", "qty_milli": 5000, "unit_cost_paise": 200000 }]
        })), NOW);
        let pid = serde_json::from_str::<Value>(&po.body).unwrap()["purchase_order"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{pid}/receive"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{pid}/approve"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // Partial GRN #1: 2kg Passed (400000 paise) -> stock 2000, AP 400000, cancel blocked!
        let g1 = st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{pid}/receive"), &[("Authorization", &hdr)], json!({
            "supplier_invoice_no": "INV-SP-1",
            "items": [{ "ingredient_id": iid, "qty_milli": 2000, "batch_no": "B-SP1", "expiry_date": "2027-12-01", "inspection": "Passed" }]
        })), NOW);
        assert!(g1.status == "200 OK" && g1.body.contains("partially_received") && g1.body.contains("B-SP1"));
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{pid}/cancel"), &[("Authorization", &hdr)], json!({ "reason": "nope" })), NOW).status, "409 Conflict");

        // Over-receipt blocked (422)
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{pid}/receive"), &[("Authorization", &hdr)], json!({
            "items": [{ "ingredient_id": iid, "qty_milli": 4000 }]
        })), NOW).status, "422 Unprocessable Entity");

        // Partial GRN #2: 3kg Quarantine -> completes PO receipt WITHOUT increasing sellable stock or AP payable!
        let g2 = st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{pid}/receive"), &[("Authorization", &hdr)], json!({
            "items": [{ "ingredient_id": iid, "qty_milli": 3000, "batch_no": "B-SP2", "expiry_date": "2027-12-15", "inspection": "Quarantine" }]
        })), NOW);
        assert!(g2.status == "200 OK" && g2.body.contains("\"status\":\"received\""));
        assert_eq!(st.tools.ingredients[&iid].stock_milli, 2000);
        assert_eq!(st.tools.suppliers[&sid].payable_paise, 400_000);
        assert!(st.dispatch_at(&mk_req("GET", &format!("/v1/purchase-orders/{pid}/grns"), &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"count\":2"));

        // Cancelled PO cannot be received (409 PO_CANCELLED)
        let po2 = st.dispatch_at(&mk_req("POST", "/v1/purchase-orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "supplier_id": sid,
            "items": [{ "ingredient_id": iid, "sku": "SP-CARD", "qty_milli": 1000, "unit_cost_paise": 200000 }]
        })), NOW);
        let p2_id = serde_json::from_str::<Value>(&po2.body).unwrap()["purchase_order"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{p2_id}/cancel"), &[("Authorization", &hdr)], json!({ "reason": "wrong price" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{p2_id}/receive"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
    }

    #[test]
    fn feature_42_hardened_stock_costing_fifo_fefo_wavg_and_lot_inspect() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Receive 2 Passed lots: older arrival @ 10000 (later expiry) + newer @ 20000 (earlier expiry) + 1 Hold lot
        let _ = st.dispatch_at(&mk_req("POST", "/v1/erp/grn/receive", &[("Authorization", &hdr)], json!({
            "lot_id": "LT-1", "sku": "OIL-EVOO", "batch_no": "B1", "expiry_date": "2028-01-01", "qty_milli": 1000, "unit_cost_paise": 10000, "inspection": "Passed"
        })), NOW);
        let _ = st.dispatch_at(&mk_req("POST", "/v1/erp/grn/receive", &[("Authorization", &hdr)], json!({
            "lot_id": "LT-2", "sku": "OIL-EVOO", "batch_no": "B2", "expiry_date": "2027-03-01", "qty_milli": 1000, "unit_cost_paise": 20000, "inspection": "Passed"
        })), NOW);
        let _ = st.dispatch_at(&mk_req("POST", "/v1/erp/grn/receive", &[("Authorization", &hdr)], json!({
            "lot_id": "LT-HOLD", "sku": "OIL-EVOO", "batch_no": "BH", "expiry_date": "2028-06-01", "qty_milli": 1000, "unit_cost_paise": 30000, "inspection": "Hold"
        })), NOW);

        // Valuation separates Passed (30000) vs Quarantined Hold (30000)
        let val = st.dispatch_at(&mk_req("GET", "/v1/erp/stock/valuation", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(val.status == "200 OK" && val.body.contains("\"total_valuation_paise\":30000") && val.body.contains("\"total_quarantined_value_paise\":30000"));

        // Consume 500mL via FEFO takes LT-2 (20000/unit -> cogs 10000); consume 500mL via FIFO takes LT-1 (10000/unit -> cogs 5000)!
        let c_fefo = st.dispatch_at(&mk_req("POST", "/v1/erp/stock/consume", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "OIL-EVOO", "qty_milli": 500, "method": "fefo", "post_journal": true
        })), NOW);
        assert!(c_fefo.status == "200 OK" && c_fefo.body.contains("\"cogs_paise\":10000"));
        let c_fifo = st.dispatch_at(&mk_req("POST", "/v1/erp/stock/consume", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "OIL-EVOO", "qty_milli": 500, "method": "fifo"
        })), NOW);
        assert!(c_fifo.status == "200 OK" && c_fifo.body.contains("\"cogs_paise\":5000"));

        // Inspect Hold lot -> Passed increases active qty from 1000 to 2000!
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/erp/stock/lots/LT-HOLD/inspect", &[("Authorization", &hdr)], json!({ "inspection": "Passed" })), NOW).status, "200 OK");
        assert_eq!(st.phase4.lot_inventory.active_qty_milli("OIL-EVOO"), 2000);
        assert!(st.dispatch_at(&mk_req("GET", "/v1/erp/stock/consumptions", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"count\":2"));
    }

    #[test]
    fn feature_43_hardened_reorder_open_po_dedupe_draft_gen_and_stocktake_apply() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        let sup = st.dispatch_at(&mk_req("POST", "/v1/suppliers", &[("Authorization", &hdr)], json!({ "name": "Grain Mart" })), NOW);
        let sid = serde_json::from_str::<Value>(&sup.body).unwrap()["supplier"]["id"].as_str().unwrap().to_owned();
        let ing = st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "FLOUR-WW", "name": "Atta", "unit": "kg",
            "stock_milli": 2000, "alert_milli": 5000, "unit_cost_paise": 4000
        })), NOW);
        let iid = serde_json::from_str::<Value>(&ing.body).unwrap()["ingredient"]["id"].as_str().unwrap().to_owned();

        // Set reorder rule target=12000 with preferred supplier -> suggests 10000 -> auto-creates draft PO!
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/erp/stock/reorder-rules", &[("Authorization", &hdr)], json!({
            "ingredient_id": iid, "target_milli": 12000, "preferred_supplier_id": sid
        })), NOW).status, "200 OK");
        let ra = st.dispatch_at(&mk_req("GET", "/v1/erp/stock/reorder-auto", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(ra.status == "200 OK" && ra.body.contains("\"suggested_order_milli\":10000"));
        let cp = st.dispatch_at(&mk_req("POST", "/v1/erp/stock/reorder-auto/create-pos", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })), NOW);
        assert!(cp.status == "201 Created" && cp.body.contains("\"count\":1"));

        // After draft PO exists for 10000, reorder-auto suppresses duplicate suggestion!
        let ra2 = st.dispatch_at(&mk_req("GET", "/v1/erp/stock/reorder-auto", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(ra2.status == "200 OK" && !ra2.body.contains("FLOUR-WW"));

        // Apply physical stocktake (1500 vs 2000 = -500milli, -2000 paise) -> posts Dr 5210 Stock Shrinkage!
        let st_app = st.dispatch_at(&mk_req("POST", "/v1/erp/stock/reconcile/apply", &[("Authorization", &hdr)], json!({
            "ingredient_id": iid, "physical_milli": 1500, "reason": "spillage count"
        })), NOW);
        assert!(st_app.status == "200 OK" && st_app.body.contains("\"variance_milli\":-500") && st_app.body.contains("\"variance_value_paise\":-2000"));
        assert_eq!(st.tools.ingredients[&iid].stock_milli, 1500);
        assert!(st.tools.journal.iter().any(|j| j.lines.iter().any(|l| l.account_head.contains("5210") && l.debit_paise == 2000)));
    }

    #[test]
    fn feature_44_hardened_stock_transfers_transit_restore_shortage_and_guards() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Dispatch MILK-FULL (seeded 12000 in out-main, 4000 in out-north) -> deducts source NOW (10000)
        let tr1 = st.dispatch_at(&mk_req("POST", "/v1/stock-transfers", &[("Authorization", &hdr)], json!({
            "from_outlet_id": "out-main", "to_outlet_id": "out-north", "ingredient_sku": "MILK-FULL", "qty_milli": 2000
        })), NOW);
        let t1 = serde_json::from_str::<Value>(&tr1.body).unwrap()["transfer"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/stock-transfers/{t1}/transition"), &[("Authorization", &hdr)], json!({ "status": "dispatched" })), NOW).status, "200 OK");
        assert_eq!(st.tools.ingredients["ing-milk"].stock_milli, 10_000);
        assert!(st.dispatch_at(&mk_req("GET", "/v1/stock-transfers/in-transit", &[("Authorization", &hdr)], Value::Null), NOW).body.contains(&t1));

        // Cancel dispatched transfer restores source back to 12000, and subsequent receive is blocked (409)!
        let c1 = st.dispatch_at(&mk_req("POST", &format!("/v1/stock-transfers/{t1}/cancel"), &[("Authorization", &hdr)], json!({ "reason": "van broke" })), NOW);
        assert!(c1.status == "200 OK" && c1.body.contains("\"restored_source_stock\":true"));
        assert_eq!(st.tools.ingredients["ing-milk"].stock_milli, 12_000);
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/stock-transfers/{t1}/transition"), &[("Authorization", &hdr)], json!({ "status": "received" })), NOW).status, "409 Conflict");

        // Dispatch 2000 -> receive 1800 tracks shortage_milli=200 & blocks re-opening received (409)
        let tr2 = st.dispatch_at(&mk_req("POST", "/v1/stock-transfers", &[("Authorization", &hdr)], json!({
            "from_outlet_id": "out-main", "to_outlet_id": "out-north", "ingredient_sku": "MILK-FULL", "qty_milli": 2000
        })), NOW);
        let t2 = serde_json::from_str::<Value>(&tr2.body).unwrap()["transfer"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/stock-transfers/{t2}/transition"), &[("Authorization", &hdr)], json!({ "status": "dispatched" })), NOW);
        let r2 = st.dispatch_at(&mk_req("POST", &format!("/v1/stock-transfers/{t2}/transition"), &[("Authorization", &hdr)], json!({ "status": "received", "received_qty_milli": 1800 })), NOW);
        assert!(r2.status == "200 OK" && r2.body.contains("\"shortage_milli\":200"));
        assert_eq!(st.tools.ingredients["ing-milk-n"].stock_milli, 5_800);
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/stock-transfers/{t2}/transition"), &[("Authorization", &hdr)], json!({ "status": "pending" })), NOW).status, "409 Conflict");
    }

    #[test]
    fn feature_45_hardened_assets_depreciation_no_dup_wdv_maint_and_disposal() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Register AST-OVEN (1,200,000 cost, 12m SL -> 100,000/mo, overdue maintenance) + dup guard 409
        let reg = st.dispatch_at(&mk_req("POST", "/v1/erp/assets", &[("Authorization", &hdr)], json!({
            "asset_id": "AST-OVEN", "name": "Deck Oven", "outlet_id": "out-main",
            "purchase_cost_paise": 1200000, "salvage_value_paise": 0, "useful_life_months": 12,
            "method": "straight_line", "next_maintenance_date": "2026-12-01"
        })), NOW);
        assert_eq!(reg.status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/erp/assets", &[("Authorization", &hdr)], json!({
            "asset_id": "AST-OVEN", "name": "Dup Oven", "purchase_cost_paise": 100000, "useful_life_months": 12
        })), NOW).status, "409 Conflict");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/erp/assets/maintenance-due", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("AST-OVEN"));

        // Monthly depreciate posts Dr 5300 / Cr 1510 (100,000) & blocks duplicate month (409)
        let d1 = st.dispatch_at(&mk_req("POST", "/v1/erp/assets/AST-OVEN/depreciate", &[("Authorization", &hdr)], json!({ "month_key": "2026-12" })), NOW);
        assert!(d1.status == "200 OK" && d1.body.contains("\"depreciation_paise\":100000") && d1.body.contains("\"book_value_paise\":1100000"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/erp/assets/AST-OVEN/depreciate", &[("Authorization", &hdr)], json!({ "month_key": "2026-12" })), NOW).status, "409 Conflict");
        assert!(st.tools.journal.iter().any(|j| j.lines.iter().any(|l| l.account_head.contains("5300") && l.debit_paise == 100000)));

        // Legacy POST /v1/erp/assets/depreciate upserts existing asset instead of duplicating!
        let leg = st.dispatch_at(&mk_req("POST", "/v1/erp/assets/depreciate", &[("Authorization", &hdr)], json!({
            "asset_id": "AST-OVEN", "name": "Deck Oven", "purchase_cost_paise": 1200000, "salvage_value_paise": 0, "useful_life_months": 12, "accumulated_dep_paise": 0, "next_maintenance_date": "2026-12-01"
        })), NOW);
        assert!(leg.status == "200 OK" && leg.body.contains("\"book_value_paise\":1000000"));
        assert_eq!(st.phase4.assets.iter().filter(|a| a.asset_id == "AST-OVEN").count(), 1);

        // Dispose for 900,000 vs book value 1,000,000 -> loss -100,000 & blocks further depreciation (409)
        let disp = st.dispatch_at(&mk_req("POST", "/v1/erp/assets/AST-OVEN/dispose", &[("Authorization", &hdr)], json!({ "proceeds_paise": 900000 })), NOW);
        assert!(disp.status == "200 OK" && disp.body.contains("\"gain_loss_paise\":-100000"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/erp/assets/AST-OVEN/depreciate", &[("Authorization", &hdr)], json!({ "month_key": "2027-01" })), NOW).status, "409 Conflict");
    }

    #[test]
    fn feature_46_hardened_utilities_tariffs_continuity_spikes_and_journal() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Configure outlet default tariffs (elec 1000/kWh, gas 900/kg, water 500/kL, spike 150%)
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/erp/utilities/tariffs/out-main", &[("Authorization", &hdr)], json!({
            "elec_tariff_paise_per_kwh": 1000, "gas_tariff_paise_per_kg": 900,
            "water_tariff_paise_per_kl": 500, "spike_pct_bps": 15000
        })), NOW).status, "200 OK");

        // Negative meter & invalid date rejected (422)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/erp/utilities/reading", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "business_date": "2026-13-99", "elec_open_kwh_x10": 0, "elec_close_kwh_x10": 10
        })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/erp/utilities/reading", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "business_date": "2026-12-01", "elec_open_kwh_x10": -5, "elec_close_kwh_x10": 10
        })), NOW).status, "422 Unprocessable Entity");

        // Day 1 & Day 2 use configured default tariffs: 10 kWh = 10000 paise each
        let r1 = st.dispatch_at(&mk_req("POST", "/v1/erp/utilities/reading", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "business_date": "2026-12-01",
            "elec_open_kwh_x10": 100, "elec_close_kwh_x10": 200
        })), NOW);
        assert!(r1.status == "201 Created" && r1.body.contains("\"total_cost_paise\":10000"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/erp/utilities/reading", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "business_date": "2026-12-01",
            "elec_open_kwh_x10": 200, "elec_close_kwh_x10": 300
        })), NOW).status, "409 Conflict");
        let r2 = st.dispatch_at(&mk_req("POST", "/v1/erp/utilities/reading", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "business_date": "2026-12-02",
            "elec_open_kwh_x10": 200, "elec_close_kwh_x10": 300
        })), NOW);
        assert_eq!(r2.status, "201 Created");

        // Meter rollback rejected (422), allowed with allow_meter_reset=true; spike detected (30 kWh = 30000 > 150% of 10000)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/erp/utilities/reading", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "business_date": "2026-12-03",
            "elec_open_kwh_x10": 0, "elec_close_kwh_x10": 300
        })), NOW).status, "422 Unprocessable Entity");
        let r3 = st.dispatch_at(&mk_req("POST", "/v1/erp/utilities/reading", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "business_date": "2026-12-03",
            "elec_open_kwh_x10": 0, "elec_close_kwh_x10": 300, "allow_meter_reset": true, "notes": "New meter installed"
        })), NOW);
        assert!(r3.status == "201 Created" && r3.body.contains("\"spike_alert\":true") && r3.body.contains("\"total_cost_paise\":30000"));

        // Post journal for Day 1 (Dr 5400 / Cr 2100); duplicate post & edit/delete blocked (409)
        let id1 = "UTIL-out-main-2026-12-01";
        let pj = st.dispatch_at(&mk_req("POST", &format!("/v1/erp/utilities/readings/{id1}/post-journal"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(pj.status == "200 OK" && pj.body.contains("\"amount_paise\":10000"));
        assert!(st.tools.journal.iter().any(|j| j.lines.iter().any(|l| l.account_head.contains("5400") && l.debit_paise == 10000)));
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/erp/utilities/readings/{id1}/post-journal"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/erp/utilities/readings/{id1}"), &[("Authorization", &hdr)], json!({ "notes": "tamper" })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/erp/utilities/readings/{id1}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");

        // Update & delete unposted reading; check summary totals
        let mut sum_req = mk_req("GET", "/v1/erp/utilities/summary", &[("Authorization", &hdr)], Value::Null);
        sum_req.query = "outlet_id=out-main".to_owned();
        let sum = st.dispatch_at(&sum_req, NOW);
        assert!(sum.status == "200 OK" && sum.body.contains("\"total_cost_paise\":50000") && sum.body.contains("\"meter_resets_count\":1") && sum.body.contains("UTIL-out-main-2026-12-03"));
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/erp/utilities/readings/UTIL-out-main-2026-12-02", &[("Authorization", &hdr)], json!({ "elec_close_kwh_x10": 350 })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", "/v1/erp/utilities/readings/UTIL-out-main-2026-12-02", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
    }

    #[test]
    fn feature_47_hardened_double_entry_coa_idempotency_reversal_and_balance_sheet() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Seeded CoA includes 1000 Cash & Bank Clearing; create custom 5500 Marketing & toggle inactive guard
        assert!(st.dispatch_at(&mk_req("GET", "/v1/finance/accounts", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("1000"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/accounts", &[("Authorization", &hdr)], json!({
            "code": "5500", "name": "Marketing Ads", "account_type": "expense"
        })), NOW).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/finance/accounts/5500", &[("Authorization", &hdr)], json!({ "active": false })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/ledger", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "entry_date": "2026-12-20",
            "lines": [
                { "account_head": "5500 Marketing Ads", "debit_paise": 5000, "credit_paise": 0 },
                { "account_head": "1000 Cash", "debit_paise": 0, "credit_paise": 5000 }
            ]
        })), NOW).status, "409 Conflict");

        // Reject double-sided line (422) and invalid date (422); post valid idempotent entry -> replay returns 200
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/ledger", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "entry_date": "2026-12-20",
            "lines": [
                { "account_head": "5000 Expense", "debit_paise": 1000, "credit_paise": 500 },
                { "account_head": "1000 Cash", "debit_paise": 0, "credit_paise": 500 }
            ]
        })), NOW).status, "422 Unprocessable Entity");
        let je_body = json!({
            "outlet_id": "out-main", "entry_date": "2026-12-20", "reference": "SALE-1", "idempotency_key": "IDEM-JE-1", "strict_coa": true,
            "lines": [
                { "account_head": "1000 Cash", "debit_paise": 50000, "credit_paise": 0 },
                { "account_head": "4000 POS Sales", "debit_paise": 0, "credit_paise": 50000 }
            ]
        });
        let j1 = st.dispatch_at(&mk_req("POST", "/v1/finance/ledger", &[("Authorization", &hdr)], je_body.clone()), NOW);
        let j2 = st.dispatch_at(&mk_req("POST", "/v1/finance/ledger", &[("Authorization", &hdr)], je_body), NOW);
        assert_eq!(j1.status, "201 Created");
        assert!(j2.status == "200 OK" && j2.body.contains("\"replayed\":true"));
        let jid = serde_json::from_str::<Value>(&j1.body).unwrap()["entry"]["id"].as_str().unwrap().to_owned();

        // Immutability (405), Balance Sheet (Assets = Equity + Net Income = 50000), Account Ledger running balance & Verify
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/finance/ledger/{jid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "405 Method Not Allowed");
        let bs = st.dispatch_at(&mk_req("GET", "/v1/finance/balance-sheet", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(bs.status == "200 OK" && bs.body.contains("\"assets_paise\":50000") && bs.body.contains("\"current_period_net_income_paise\":50000") && bs.body.contains("\"balanced\":true"));
        let al = st.dispatch_at(&mk_req("GET", "/v1/finance/accounts/1000/ledger", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(al.status == "200 OK" && al.body.contains("\"closing_balance_paise\":50000"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/finance/ledger/verify", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"ok\":true"));

        // Reverse entry zeros out balance sheet & blocks double reversal (409)
        let rv = st.dispatch_at(&mk_req("POST", &format!("/v1/finance/ledger/{jid}/reverse"), &[("Authorization", &hdr)], json!({ "reason": "wrong outlet posted" })), NOW);
        assert_eq!(rv.status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/finance/ledger/{jid}/reverse"), &[("Authorization", &hdr)], json!({ "reason": "retry reverse" })), NOW).status, "409 Conflict");
        let bs2 = st.dispatch_at(&mk_req("GET", "/v1/finance/balance-sheet", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(bs2.body.contains("\"assets_paise\":0") && bs2.body.contains("\"balanced\":true"));
    }

    #[test]
    fn feature_48_hardened_period_locks_preflight_global_history_and_guards() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Reject malformed & future month keys (422)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "month_key": "2026-13" })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "month_key": "2027-02" })), NOW).status, "422 Unprocessable Entity");

        // Post pending expense in 2026-11 -> preflight blocks enforce_preflight=true (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/expenses", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "title": "Repair", "expense_date": "2026-11-12", "amount_paise": 3000
        })), NOW).status, "201 Created");
        let mut pf_req = mk_req("GET", "/v1/finance/period-locks/preflight", &[("Authorization", &hdr)], Value::Null);
        pf_req.query = "outlet_id=out-main&month_key=2026-11".to_owned();
        assert!(st.dispatch_at(&pf_req, NOW).body.contains("\"pending_expenses\":1"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "month_key": "2026-11", "enforce_preflight": true
        })), NOW).status, "409 Conflict");

        // Lock 2026-11 globally ("*"), duplicate rejected (409), check endpoint reports scope="global", journal blocked across outlets (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks", &[("Authorization", &hdr)], json!({
            "outlet_id": "*", "month_key": "2026-11", "notes": "Nov audit close"
        })), NOW).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks", &[("Authorization", &hdr)], json!({
            "outlet_id": "*", "month_key": "2026-11"
        })), NOW).status, "409 Conflict");
        let mut ck_req = mk_req("GET", "/v1/finance/period-locks/check", &[("Authorization", &hdr)], Value::Null);
        ck_req.query = "outlet_id=out-north&date=2026-11-15".to_owned();
        assert!(st.dispatch_at(&ck_req, NOW).body.contains("\"locked\":true") && st.dispatch_at(&ck_req, NOW).body.contains("\"scope\":\"global\""));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/ledger", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-north", "entry_date": "2026-11-15",
            "lines": [
                { "account_head": "5000 Expense", "debit_paise": 1000, "credit_paise": 0 },
                { "account_head": "1000 Cash", "debit_paise": 0, "credit_paise": 1000 }
            ]
        })), NOW).status, "409 Conflict");

        // Unlock preserves 400 on short reason, then unlocks cleanly and logs both locked + unlocked events in history
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks/unlock", &[("Authorization", &hdr)], json!({
            "outlet_id": "*", "month_key": "2026-11", "reason": "no"
        })), NOW).status, "400 Bad Request");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/period-locks/unlock", &[("Authorization", &hdr)], json!({
            "outlet_id": "*", "month_key": "2026-11", "reason": "reopen for audit entry"
        })), NOW).status, "200 OK");
        let hist = st.dispatch_at(&mk_req("GET", "/v1/finance/period-locks/history", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(hist.status == "200 OK" && hist.body.contains("\"count\":2") && hist.body.contains("\"locked\"") && hist.body.contains("\"unlocked\""));
    }

    #[test]
    fn feature_49_hardened_live_pnl_cogs_gl_reconcile_periods_compare_and_snapshot() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Paid order (revenue 40000) + approved expense (10000) + GL entry
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Thali", "station": "hot", "notes": "", "unit_price_paise": 20000, "qty": 2, "tax_bps": 500 }]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 1 })), NOW);
        let _ = st.dispatch_at(&mk_req("POST", "/v1/expenses", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "title": "Herbs", "expense_date": "2026-12-15", "amount_paise": 10000, "auto_approve": true
        })), NOW);

        // Live P&L shows revenue=40000, direct_expenses=10000, net_profit=30000, indicator=Green, plus GL reconciliation
        let pnl = st.dispatch_at(&mk_req("GET", "/v1/finance/pnl", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(pnl.status == "200 OK" && pnl.body.contains("\"revenue_paise\":40000") && pnl.body.contains("\"net_profit_paise\":30000") && pnl.body.contains("\"indicator\":\"Green\"") && pnl.body.contains("gl_reconciliation"));

        // Pure GL P&L excludes CLOSE- entries
        let _ = st.dispatch_at(&mk_req("POST", "/v1/finance/ledger", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "entry_date": "2026-12-30", "reference": "CLOSE-2026-12",
            "lines": [{ "account_head": "4000 POS Sales", "debit_paise": 40000, "credit_paise": 0 }, { "account_head": "3000 Owner Equity", "debit_paise": 0, "credit_paise": 40000 }]
        })), NOW);
        let gl = st.dispatch_at(&mk_req("GET", "/v1/finance/pnl/ledger", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(gl.status == "200 OK" && gl.body.contains("\"total_income_paise\":40000"));

        // Periodicity + compare + snapshot
        let mut pr = mk_req("GET", "/v1/finance/pnl/periods", &[("Authorization", &hdr)], Value::Null);
        pr.query = "periodicity=monthly&accumulated=true".to_owned();
        assert!(st.dispatch_at(&pr, NOW).body.contains("\"2026-12\""));
        let mut cmp = mk_req("GET", "/v1/finance/pnl/compare", &[("Authorization", &hdr)], Value::Null);
        cmp.query = "from=2026-12-01&to=2026-12-31&prev_from=2026-11-01&prev_to=2026-11-30".to_owned();
        assert!(st.dispatch_at(&cmp, NOW).body.contains("\"net_profit_delta_paise\":30000"));
        let snap = st.dispatch_at(&mk_req("POST", "/v1/finance/pnl/snapshots", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "from_date": "2026-12-01", "to_date": "2026-12-31", "label": "Dec 2026 Close"
        })), NOW);
        assert!(snap.status == "201 Created" && snap.body.contains("\"net_profit_paise\":30000"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/finance/pnl/snapshots", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("Dec 2026 Close"));
    }

    #[test]
    fn features_50_to_52_hardened_budgets_dept_bank_reconcile_and_party_aging() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #50 Annual budget distribution (sums exactly 1200000) & month-scoped variance (no cross-month cash leak!)
        let dist = st.dispatch_at(&mk_req("POST", "/v1/finance/budgets/annual-distribute", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "year": 2026, "category": "petty_expense", "annual_paise": 1200000
        })), NOW);
        assert_eq!(dist.status, "201 Created");
        let ce = st.dispatch_at(&mk_req("POST", "/v1/cash/entries", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "category": "petty_expense", "direction": "out", "amount_paise": 110000
        })), NOW);
        let cid = serde_json::from_str::<Value>(&ce.body).unwrap()["entry"]["id"].as_u64().unwrap();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/cash/entries/{cid}/decide"), &[("Authorization", &hdr)], json!({ "approve": true })), NOW);
        let mut bv_dec = mk_req("GET", "/v1/finance/budgets/variance", &[("Authorization", &hdr)], Value::Null);
        bv_dec.query = "outlet_id=out-main&month_key=2026-12".to_owned();
        assert!(st.dispatch_at(&bv_dec, NOW).body.contains("\"alert_level\":\"exceeded\""));
        let mut bv_jan = mk_req("GET", "/v1/finance/budgets/variance", &[("Authorization", &hdr)], Value::Null);
        bv_jan.query = "outlet_id=out-main&month_key=2026-01".to_owned();
        assert!(st.dispatch_at(&bv_jan, NOW).body.contains("\"actual_paise\":0"));

        // #51 Department costs + persistent bank import, auto-reconcile, manual unmatch/match & summary gap
        let dc = st.dispatch_at(&mk_req("GET", "/v1/finance/department-costs", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(dc.status == "200 OK" && dc.body.contains("\"Cash Counter\":110000"));
        let je = st.dispatch_at(&mk_req("POST", "/v1/finance/ledger", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "entry_date": "2026-12-20", "reference": "DEP-42",
            "lines": [{ "account_head": "1000 Cash & Bank Clearing", "debit_paise": 50000, "credit_paise": 0 }, { "account_head": "4000 POS Sales", "debit_paise": 0, "credit_paise": 50000 }]
        })), NOW);
        let jid = serde_json::from_str::<Value>(&je.body).unwrap()["entry"]["id"].as_str().unwrap().to_owned();
        let imp = st.dispatch_at(&mk_req("POST", "/v1/finance/bank/import", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main",
            "transactions": [
                { "id": "BT-1", "txn_date": "2026-12-20", "amount_paise": 50000, "reference": "UPI/DEP-42/OK" },
                { "id": "BT-1", "txn_date": "2026-12-20", "amount_paise": 50000, "reference": "DUP" }
            ]
        })), NOW);
        assert!(imp.status == "201 Created" && imp.body.contains("\"imported\":1") && imp.body.contains("\"skipped_duplicates\":1"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/finance/bank/reconcile/auto", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })), NOW).body.contains("\"matched_count\":1"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/bank/transactions/BT-1/unmatch", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/bank/transactions/BT-1/match", &[("Authorization", &hdr)], json!({ "ledger_id": jid })), NOW).status, "200 OK");
        let bsum = st.dispatch_at(&mk_req("GET", "/v1/finance/bank/statement-summary", &[("Authorization", &hdr)], Value::Null), NOW);
        // Approved petty_expense cash-out (110000) posted Cr 1000, so book cash is 50000 - 110000 = -60000 vs stmt 50000
        assert!(bsum.body.contains("\"book_cash_balance_paise\":-60000") && bsum.body.contains("\"gap_paise\":-110000"));

        // #52 AP/AR party invoice validation, aging buckets & journal-first settlement
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/party-invoices", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "kind": "invalid", "party_name": "X", "amount_paise": 1000
        })), NOW).status, "422 Unprocessable Entity");
        let inv = st.dispatch_at(&mk_req("POST", "/v1/finance/party-invoices", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "kind": "payable", "party_name": "Spice Co", "amount_paise": 40000, "due_date": "2026-11-15"
        })), NOW);
        let pid = serde_json::from_str::<Value>(&inv.body).unwrap()["party_invoice"]["id"].as_str().unwrap().to_owned();
        let ag = st.dispatch_at(&mk_req("GET", "/v1/finance/party-invoices/aging", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(ag.status == "200 OK" && ag.body.contains("\"days_31_60_paise\":40000"));
        let pay = st.dispatch_at(&mk_req("POST", &format!("/v1/finance/party-invoices/{pid}/pay"), &[("Authorization", &hdr)], json!({ "amount_paise": 40000 })), NOW);
        assert!(pay.status == "200 OK" && pay.body.contains("\"status\":\"paid\"") && pay.body.contains("\"journal_id\":\""));
        assert!(st.tools.journal.iter().any(|j| j.lines.iter().any(|l| l.account_head.contains("2000") && l.debit_paise == 40000)));
    }

    #[test]
    fn features_53_to_55_hardened_cash_franchise_einvoice_and_upi() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #53 Cash counter: invalid direction (422), approve posts journal, re-decide blocked (409), reconcile variance, void reverses journal
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/cash/entries", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "category": "opening_float", "direction": "sideways", "amount_paise": 5000
        })), NOW).status, "422 Unprocessable Entity");
        let ce = st.dispatch_at(&mk_req("POST", "/v1/cash/entries", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "category": "opening_float", "direction": "in", "amount_paise": 100000
        })), NOW);
        let cid = serde_json::from_str::<Value>(&ce.body).unwrap()["entry"]["id"].as_u64().unwrap();
        let dec = st.dispatch_at(&mk_req("POST", &format!("/v1/cash/entries/{cid}/decide"), &[("Authorization", &hdr)], json!({ "approve": true })), NOW);
        assert!(dec.status == "200 OK" && dec.body.contains("\"journal_id\":\""));
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/cash/entries/{cid}/decide"), &[("Authorization", &hdr)], json!({ "approve": false })), NOW).status, "409 Conflict");
        let rec = st.dispatch_at(&mk_req("POST", "/v1/cash/reconcile", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main", "counted_paise": 99500 })), NOW);
        assert!(rec.status == "201 Created" && rec.body.contains("\"variance_paise\":-500"));
        let vd = st.dispatch_at(&mk_req("POST", &format!("/v1/cash/entries/{cid}/void"), &[("Authorization", &hdr)], json!({ "reason": "wrong float entered" })), NOW);
        assert!(vd.status == "200 OK" && vd.body.contains("\"reversal_journal_id\":\""));

        // #54 Franchise partner validation + duplicate (409) + strict monthly royalty journal + delete guard (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/franchise/partners", &[("Authorization", &hdr)], json!({
            "partner_name": "Bad GSTIN", "outlet_id": "out-main", "gstin": "123"
        })), NOW).status, "422 Unprocessable Entity");
        let fp = st.dispatch_at(&mk_req("POST", "/v1/franchise/partners", &[("Authorization", &hdr)], json!({
            "partner_name": "East Ops", "outlet_id": "out-main", "gstin": "09AAACA1234A1Z5", "royalty_bps": 1000
        })), NOW);
        assert_eq!(fp.status, "201 Created");
        let pid = serde_json::from_str::<Value>(&fp.body).unwrap()["partner"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/franchise/partners", &[("Authorization", &hdr)], json!({
            "partner_name": "east ops", "outlet_id": "out-main"
        })), NOW).status, "409 Conflict");
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Meal", "station": "hot", "notes": "", "unit_price_paise": 20000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 1 })), NOW);
        let ry = st.dispatch_at(&mk_req("POST", "/v1/franchise/royalties/generate", &[("Authorization", &hdr)], json!({ "partner_id": pid, "month_key": "2026-12" })), NOW);
        assert!(ry.status == "201 Created" && ry.body.contains("\"royalty_paise\":2000") && ry.body.contains("\"gst_paise\":360") && ry.body.contains("\"journal_id\":\""));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/franchise/royalties/generate", &[("Authorization", &hdr)], json!({ "partner_id": pid, "month_key": "2026-12" })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/franchise/partners/{pid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/franchise/summary", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"total_invoiced_paise\":2360"));

        // #55 E-invoice rejects invalid GSTIN & IGST+CGST mix (422), returns NIC IRP v1.1 payload + order UPI link w/ encoding
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/gst/irp-preview", &[("Authorization", &hdr)], json!({
            "supplier_gstin": "BAD", "invoice_no": "INV-1", "taxable_paise": 10000
        })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/gst/irp-preview", &[("Authorization", &hdr)], json!({
            "supplier_gstin": "09AAACA1234A1Z5", "invoice_no": "INV-1", "taxable_paise": 10000, "cgst_paise": 250, "igst_paise": 500
        })), NOW).status, "422 Unprocessable Entity");
        let irp = st.dispatch_at(&mk_req("POST", "/v1/gst/irp-preview", &[("Authorization", &hdr)], json!({
            "supplier_gstin": "09AAACA1234A1Z5", "invoice_no": "INV-1", "hsn_sac": "996331",
            "taxable_paise": 10000, "cgst_paise": 250, "sgst_paise": 250, "include_qr": true
        })), NOW);
        assert!(irp.status == "200 OK" && irp.body.contains("\"irn_sha256\"") && irp.body.contains("\"TotInvValPaise\":10500") && irp.body.contains("<svg"));
        assert_eq!(st.dispatch_at(&mk_req("GET", &format!("/v1/orders/{oid}/einvoice-preview"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/finance/upi-link", &[("Authorization", &hdr)], json!({ "vpa": "bad vpa@", "amount_paise": 1000 })), NOW).status, "422 Unprocessable Entity");
        let upi = st.dispatch_at(&mk_req("POST", "/v1/finance/upi-link", &[("Authorization", &hdr)], json!({
            "vpa": "pay@bhojantra", "merchant": "BHOJANTRA & Co", "amount_paise": 12550, "order_ref": "INV-1", "include_qr": true
        })), NOW);
        assert!(upi.status == "200 OK" && upi.body.contains("BHOJANTRA%20%26%20Co") && upi.body.contains("<svg"));
        assert!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/upi-link"), &[("Authorization", &hdr)], json!({})), NOW).body.contains("\"amount_paise\":21000"));
    }

    #[test]
    fn features_56_to_58_hardened_hr_employees_leaves_warnings_and_grievances() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #56 Employee validation, duplicate emp_code (409), metadata & soft-offboard
        let e1 = st.dispatch_at(&mk_req("POST", "/v1/hr/employees", &[("Authorization", &hdr)], json!({
            "emp_code": "EMP-701", "outlet_id": "out-main", "full_name": "Karan Mehta",
            "department": "Kitchen", "joining_date": "2026-06-01", "annual_leave_cap": 5
        })), NOW);
        assert_eq!(e1.status, "201 Created");
        let eid = serde_json::from_str::<Value>(&e1.body).unwrap()["employee"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/employees", &[("Authorization", &hdr)], json!({
            "emp_code": "emp-701", "outlet_id": "out-main", "full_name": "Dup"
        })), NOW).status, "409 Conflict");

        // #57 Leaves: invalid type (422), insufficient balance (422), overlap (409), approve + double-decide (409) + cancel refund
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/leaves", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "leave_type": "mystery", "days": 1
        })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/leaves", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "leave_type": "casual", "days": 6, "start_date": "2027-02-01", "end_date": "2027-02-06"
        })), NOW).status, "422 Unprocessable Entity");
        let lv = st.dispatch_at(&mk_req("POST", "/v1/hr/leaves", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "leave_type": "casual", "days": 2, "start_date": "2027-02-01", "end_date": "2027-02-02"
        })), NOW);
        assert_eq!(lv.status, "201 Created");
        let lid = serde_json::from_str::<Value>(&lv.body).unwrap()["leave"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/leaves", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "leave_type": "casual", "days": 1, "start_date": "2027-02-02", "end_date": "2027-02-02"
        })), NOW).status, "409 Conflict");
        let mgr_acct = {
            let mut a = st.auth.accounts["usr-biller"].clone();
            a.user_id = "usr-mgr-lv".into();
            a.role = bhojantra_core::Role::Manager;
            a
        };
        st.auth.accounts.insert("usr-mgr-lv".into(), mgr_acct.clone());
        let (mtok, _) = st.auth.issue_session(&mgr_acct, "management", NOW, true);
        let mhdr = format!("Bearer {mtok}");
        // Manager submits leave; Founder approves; re-decide blocked (409); cancel refunds leaves_used!
        let lv2 = st.dispatch_at(&mk_req("POST", "/v1/hr/leaves", &[("Authorization", &mhdr)], json!({
            "employee_id": eid, "leave_type": "casual", "days": 2, "start_date": "2027-03-01", "end_date": "2027-03-02"
        })), NOW);
        let lid2 = serde_json::from_str::<Value>(&lv2.body).unwrap()["leave"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/hr/leaves/{lid2}/decide"), &[("Authorization", &hdr)], json!({ "approve": true })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/hr/leaves/{lid2}/decide"), &[("Authorization", &hdr)], json!({ "approve": false })), NOW).status, "409 Conflict");
        assert_eq!(st.tools.employees[&eid].leaves_used, 2);
        let cn = st.dispatch_at(&mk_req("POST", &format!("/v1/hr/leaves/{lid2}/cancel"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(cn.status == "200 OK" && cn.body.contains("\"balance_refunded\":true"));
        assert_eq!(st.tools.employees[&eid].leaves_used, 0);
        let _ = lid;

        // #58 Warnings (severity check + acknowledge) & Grievances (self-target blocked + resolve sets resolved_by)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/warnings", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "severity": "mega", "message": "oops"
        })), NOW).status, "422 Unprocessable Entity");
        let w = st.dispatch_at(&mk_req("POST", "/v1/hr/warnings", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "severity": "written", "message": "Late arrival twice"
        })), NOW);
        let wid = serde_json::from_str::<Value>(&w.body).unwrap()["warning"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/hr/warnings/{wid}/acknowledge"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/grievances", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "against_employee_id": eid, "subject": "self"
        })), NOW).status, "422 Unprocessable Entity");
        let g = st.dispatch_at(&mk_req("POST", "/v1/hr/grievances", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "subject": "Roster fairness"
        })), NOW);
        let gid = serde_json::from_str::<Value>(&g.body).unwrap()["grievance"]["id"].as_str().unwrap().to_owned();
        let gr = st.dispatch_at(&mk_req("PATCH", &format!("/v1/hr/grievances/{gid}"), &[("Authorization", &hdr)], json!({
            "status": "resolved", "resolution_note": "Shift schedule balanced"
        })), NOW);
        assert!(gr.status == "200 OK" && gr.body.contains("\"resolved_by\":\""));

        // Soft-offboard disables employee & blocks new leave (409)
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/hr/employees/{eid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/leaves", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "leave_type": "unpaid", "days": 1, "start_date": "2027-04-01", "end_date": "2027-04-01"
        })), NOW).status, "409 Conflict");
    }

    #[test]
    fn features_59_to_61_hardened_payroll_advances_appraisals_boarding_and_attendance() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #59 Issue advance (500000) to emp-101 -> payroll deducts advance, creates slips, posts split journal & blocks dup month (409)
        let adv = st.dispatch_at(&mk_req("POST", "/v1/hr/advances", &[("Authorization", &hdr)], json!({
            "employee_id": "emp-101", "amount_paise": 500000, "reason": "Festival advance"
        })), NOW);
        assert!(adv.status == "201 Created" && adv.body.contains("\"balance_paise\":500000"));
        let pr = st.dispatch_at(&mk_req("POST", "/v1/hr/payroll-runs/execute", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "month_key": "2027-01"
        })), NOW);
        assert!(pr.status == "201 Created" && pr.body.contains("\"advance_deducted_total_paise\":500000"));
        let rid = serde_json::from_str::<Value>(&pr.body).unwrap()["payroll_run"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/payroll-runs/execute", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "month_key": "2027-01"
        })), NOW).status, "409 Conflict");
        let slips = st.dispatch_at(&mk_req("GET", &format!("/v1/hr/payroll-runs/{rid}/slips"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(slips.status == "200 OK" && slips.body.contains("\"advance_deducted_paise\":500000"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/hr/advances", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"total_outstanding_paise\":0"));

        // #60 Gratuity negative check (422), persistent appraisal scoring & duplicate boarding guard (409)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hrms/gratuity/calc", &[("Authorization", &hdr)], json!({
            "last_drawn_basic_paise": -100, "completed_years": 6
        })), NOW).status, "422 Unprocessable Entity");
        let apr = st.dispatch_at(&mk_req("POST", "/v1/hrms/appraisals", &[("Authorization", &hdr)], json!({
            "employee_id": "emp-101", "period": "FY26-27",
            "goals": [{ "title": "Service", "weight_bps": 6000, "rating_x100": 450 }, { "title": "Hygiene", "weight_bps": 4000, "rating_x100": 400 }]
        })), NOW);
        assert!(apr.status == "201 Created" && apr.body.contains("\"score_x100\":430") && apr.body.contains("\"rating\":\"outstanding\""));
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/hrms/appraisals", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hrms/boarding/create", &[("Authorization", &hdr)], json!({
            "kind": "separation", "emp_id": "emp-101",
            "activities": [{ "id": "s1", "title": "Return keys", "mandatory": true, "completed": false }]
        })), NOW).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hrms/boarding/create", &[("Authorization", &hdr)], json!({
            "kind": "separation", "emp_id": "emp-101",
            "activities": [{ "id": "s1", "title": "Return keys", "mandatory": true, "completed": false }]
        })), NOW).status, "409 Conflict");
        assert!(st.dispatch_at(&mk_req("POST", "/v1/hrms/boarding/emp-101/toggle", &[("Authorization", &hdr)], json!({ "title": "Return keys" })), NOW).body.contains("\"progress_pct\":100"));

        // #61 Manual attendance log + distinct-day summary
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/attendance-logs", &[("Authorization", &hdr)], json!({
            "emp_code": "EMP-101", "outlet_id": "out-main", "timestamp_unix": NOW
        })), NOW).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/hr/attendance-logs", &[("Authorization", &hdr)], json!({
            "emp_code": "EMP-101", "outlet_id": "out-main", "timestamp_unix": NOW - 86_400
        })), NOW).status, "201 Created");
        let asum = st.dispatch_at(&mk_req("GET", "/v1/hr/attendance/summary", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(asum.status == "200 OK" && asum.body.contains("\"days_present\":2") && asum.body.contains("\"total_punches\":2"));
    }

    #[test]
    fn features_62_to_64_hardened_inbox_tasks_and_outlets_security() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #62 Unified approvals inbox + unified decide delegating NoSelf & double-decide (409)
        let mgr_acct = {
            let mut a = st.auth.accounts["usr-biller"].clone();
            a.user_id = "usr-mgr-ap".into();
            a.role = bhojantra_core::Role::Manager;
            a
        };
        st.auth.accounts.insert("usr-mgr-ap".into(), mgr_acct.clone());
        let (mtok, _) = st.auth.issue_session(&mgr_acct, "management", NOW, true);
        let mhdr = format!("Bearer {mtok}");
        let ap = st.dispatch_at(&mk_req("POST", "/v1/ops/approvals", &[("Authorization", &mhdr)], json!({
            "outlet_id": "out-main", "kind": "void", "summary": "Void bill #42"
        })), NOW);
        let aid = serde_json::from_str::<Value>(&ap.body).unwrap()["approval"]["id"].as_str().unwrap().to_owned();
        let mut ib_req = mk_req("GET", "/v1/ops/approvals/inbox", &[("Authorization", &hdr)], Value::Null);
        ib_req.query = "kind=ops_approval".to_owned();
        assert!(st.dispatch_at(&ib_req, NOW).body.contains("Void bill #42"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/ops/approvals/decide", &[("Authorization", &mhdr)], json!({
            "kind": "ops_approval", "id": aid, "approve": true
        })), NOW).status, "403 Forbidden");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/ops/approvals/decide", &[("Authorization", &hdr)], json!({
            "kind": "ops_approval", "id": aid, "approve": true
        })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/ops/approvals/decide", &[("Authorization", &hdr)], json!({
            "kind": "ops_approval", "id": aid, "approve": false
        })), NOW).status, "409 Conflict");

        // #63 Daily tasks validation, PATCH, toggle & summary
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/ops/tasks", &[("Authorization", &hdr)], json!({ "title": "Bad", "due_hhmm": "25:99" })), NOW).status, "422 Unprocessable Entity");
        let tk = st.dispatch_at(&mk_req("POST", "/v1/ops/tasks", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "title": "Clean fryer", "due_hhmm": "21:30", "priority": "high"
        })), NOW);
        let tid = serde_json::from_str::<Value>(&tk.body).unwrap()["task"]["id"].as_str().unwrap().to_owned();
        assert!(st.dispatch_at(&mk_req("GET", "/v1/ops/tasks/summary", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"high_priority_open\":1"));
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/ops/tasks/{tid}"), &[("Authorization", &hdr)], json!({ "title": "Deep clean fryer" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/ops/tasks/{tid}/toggle"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/ops/tasks/summary", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"completed\":1"));

        // #64 Outlets redact qr_secret, enforce unique code, apply service preset & lock online payments
        let out_list = st.dispatch_at(&mk_req("GET", "/v1/outlets", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(out_list.status == "200 OK" && !out_list.body.contains("outlet-main-qr-secret-2026") && out_list.body.contains("\"qr_secret_configured\":true"));
        let created = st.dispatch_at(&mk_req("POST", "/v1/outlets", &[("Authorization", &hdr)], json!({
            "id": "out-qsr", "code": "BJ-09", "name": "BHOJANTRA Express", "preset": "takeaway_only"
        })), NOW);
        assert!(created.status == "201 Created" && created.body.contains("Takeaway / QSR"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/outlets", &[("Authorization", &hdr)], json!({
            "id": "out-dup", "code": "bj-09", "name": "Dup Code"
        })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/outlets/out-qsr/preset", &[("Authorization", &hdr)], json!({ "preset": "both" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/outlets/out-qsr/capabilities", &[("Authorization", &hdr)], json!({
            "online_payments_enabled": true
        })), NOW).status, "403 Forbidden");
    }

    #[test]
    fn features_65_to_67_hardened_settings_print_daemon_and_auto_reprint_stamp() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #65 Business settings strict validation & history
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/settings", &[("Authorization", &hdr)], json!({ "gstin": "BAD" })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/settings", &[("Authorization", &hdr)], json!({ "fssai": "123" })), NOW).status, "422 Unprocessable Entity");
        let ps = st.dispatch_at(&mk_req("PATCH", "/v1/settings", &[("Authorization", &hdr)], json!({
            "business_name": "BHOJANTRA Fine Dine", "gstin": "09AAACA1234A1Z5", "fssai": "12724001000123",
            "upi_vpa": "bill@bhojantra", "receipt_footer": "Visit again!"
        })), NOW);
        assert!(ps.status == "200 OK" && ps.body.contains("\"version\":2") && ps.body.contains("Visit again!"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/settings/history", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"count\":1"));

        // #66 & #67 Station printer auto-routing, empty KOT rejected, stored escpos payload, daemon status & max-5 retry cap
        let pr = st.dispatch_at(&mk_req("POST", "/v1/printers", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "name": "Hot KOT", "transport": "lan", "target": "192.168.1.40:9100", "station": "hot"
        })), NOW);
        let pid = serde_json::from_str::<Value>(&pr.body).unwrap()["printer"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/print/kot", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "station": "hot", "lines": []
        })), NOW).status, "422 Unprocessable Entity");
        let kot = st.dispatch_at(&mk_req("POST", "/v1/print/kot", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "kot_no": "KOT-55", "station": "hot",
            "lines": [{ "name": "Dal Tadka", "qty": 1, "amount": "", "note": "Ghee" }]
        })), NOW);
        assert!(kot.status == "201 Created" && kot.body.contains(&pid));
        let jid = serde_json::from_str::<Value>(&kot.body).unwrap()["job"]["id"].as_str().unwrap().to_owned();
        assert!(st.dispatch_at(&mk_req("GET", &format!("/v1/print/jobs/{jid}"), &[("Authorization", &hdr)], Value::Null), NOW).body.contains("escpos_base64"));
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/print/jobs/{jid}/status"), &[("Authorization", &hdr)], json!({ "status": "failed", "error": "paper out" })), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/print/health", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"failed_jobs\":1"));
        for _ in 0..4 {
            assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/print/jobs/{jid}/retry"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        }
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/print/jobs/{jid}/retry"), &[("Authorization", &hdr)], Value::Null), NOW).status, "429 Too Many Requests");

        // Receipt second print automatically stamps duplicate=true
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Roti", "station": "hot", "notes": "", "unit_price_paise": 3000, "qty": 2, "tax_bps": 500 }]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let r1 = st.dispatch_at(&mk_req("POST", "/v1/print/receipt", &[("Authorization", &hdr)], json!({ "order_id": oid })), NOW);
        let r2 = st.dispatch_at(&mk_req("POST", "/v1/print/receipt", &[("Authorization", &hdr)], json!({ "order_id": oid })), NOW);
        assert!(r1.body.contains("\"duplicate\":false") && r1.body.contains("\"print_count\":1"));
        assert!(r2.body.contains("\"duplicate\":true") && r2.body.contains("\"print_count\":2"));
    }

    #[test]
    fn features_68_to_70_hardened_printers_pdf_hindi_meta_and_qr_rate_limits() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #68 Printer duplicate name guard (409), PATCH, test slip, delete guard while queued (409), force delete (200)
        let pr = st.dispatch_at(&mk_req("POST", "/v1/printers", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "name": "Bar Thermal", "transport": "lan", "target": "192.168.1.90:9100", "station": "bar"
        })), NOW);
        let pid = serde_json::from_str::<Value>(&pr.body).unwrap()["printer"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/printers", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "name": "bar thermal", "transport": "lan", "target": "192.168.1.91:9100"
        })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/printers/{pid}"), &[("Authorization", &hdr)], json!({ "paper_chars": 48 })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/printers/{pid}/test"), &[("Authorization", &hdr)], Value::Null), NOW).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/printers/{pid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "409 Conflict");
        let mut fdel = mk_req("DELETE", &format!("/v1/printers/{pid}"), &[("Authorization", &hdr)], Value::Null);
        fdel.query = "force=1".to_owned();
        assert_eq!(st.dispatch_at(&fdel, NOW).status, "200 OK");

        // #69 PDF invoice meta detects Devanagari Hindi & ₹ symbol
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "पनीर टिक्का", "station": "grill", "notes": "", "unit_price_paise": 25000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let meta = st.dispatch_at(&mk_req("GET", &format!("/v1/orders/{oid}/invoice.pdf/meta"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(meta.status == "200 OK" && meta.body.contains("\"has_devanagari\":true") && meta.body.contains("\"has_rupee_symbol\":true"));

        // #70 QR blocks unsafe URI scheme (422) & throttles VALID requests at configured quota (429 + Retry-After)
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/generate", &[("Authorization", &hdr)], json!({ "payload": "javascript:alert(1)" })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/qr/limits", &[("Authorization", &hdr)], json!({ "limit_per_window": 2, "window_secs": 60 })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/generate", &[("Authorization", &hdr)], json!({ "payload": "https://bhojantra.local/1" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/generate", &[("Authorization", &hdr)], json!({ "payload": "https://bhojantra.local/2" })), NOW).status, "200 OK");
        let lim = st.dispatch_at(&mk_req("POST", "/v1/qr/generate", &[("Authorization", &hdr)], json!({ "payload": "https://bhojantra.local/3" })), NOW);
        assert!(lim.status == "429 Too Many Requests" && lim.body.contains("QR_RATE_LIMITED"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/qr/generate", &[("Authorization", &hdr)], json!({ "payload": "https://bhojantra.local/3" })), NOW + 61).status, "200 OK");
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn features_71_to_73_hardened_replay_window_handoff_queue_and_pdf_dup() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");
        let secret = st.phase6.webhook_secret.clone();
        let sign = |val: &Value| {
            bhojantra_core::security::hex_encode(&bhojantra_core::security::hmac_sha256(
                secret.as_bytes(),
                val.to_string().as_bytes(),
            ))
        };

        // #71 Stale X-Gateway-Timestamp rejected (401); empty sender rejected (422)
        let ev = json!({ "idempotency_key": "r-1", "from": "+919800000001", "text": "MENU" });
        let sig = sign(&ev);
        let stale = (NOW - 600).to_string();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/webhook", &[("X-Gateway-Signature", &sig), ("X-Gateway-Timestamp", &stale)], ev.clone()), NOW).status, "401 Unauthorized");
        let fresh = NOW.to_string();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/webhook", &[("X-Gateway-Signature", &sig), ("X-Gateway-Timestamp", &fresh)], ev), NOW).status, "200 OK");
        let no_sender = json!({ "idempotency_key": "r-2", "from": "", "text": "HI" });
        let ns_sig = sign(&no_sender);
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/webhook", &[("X-Gateway-Signature", &ns_sig)], no_sender), NOW).status, "422 Unprocessable Entity");

        // #72 Single conversation detail & handoff tickets listing
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/conversations/%2B919800000001/handover", &[("Authorization", &hdr)], json!({ "note": "Allergy check" })), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/messaging/conversations/%2B919800000001", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"mode\":\"human\""));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/messaging/handoff", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("Allergy check"));

        // #73 Resending PDF bill with force=true auto-stamps duplicate_stamp=true & appears in bills history
        let o = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash", "customer_phone": "+919800000001",
            "items": [{ "item_name": "Pulao", "station": "hot", "notes": "", "unit_price_paise": 15000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let oid = serde_json::from_str::<Value>(&o.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 1 })), NOW);
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/send-order-pdf", &[("Authorization", &hdr)], json!({ "order_id": oid })), NOW).status, "200 OK");
        let resend = st.dispatch_at(&mk_req("POST", "/v1/messaging/send-order-pdf", &[("Authorization", &hdr)], json!({ "order_id": oid, "force": true })), NOW + 20);
        assert!(resend.status == "200 OK" && resend.body.contains("\"duplicate_stamp\":true"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/messaging/bills/history", &[("Authorization", &hdr)], Value::Null), NOW + 20).body.contains("\"count\":2"));
    }

    #[test]
    fn features_74_to_76_hardened_nightly_pnl_dates_dlq_discard_and_bcg_filters() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Seed yesterday & today paid orders
        let o_old = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Masala Chai", "station": "hot", "notes": "", "unit_price_paise": 4000, "qty": 2, "tax_bps": 500 }]
        })), NOW - 86_400);
        let oid_old = serde_json::from_str::<Value>(&o_old.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid_old}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 1 })), NOW - 86_400);

        let o_today = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash",
            "items": [{ "item_name": "Paneer Tikka", "station": "grill", "notes": "", "unit_price_paise": 25000, "qty": 1, "tax_bps": 500 }]
        })), NOW);
        let oid_today = serde_json::from_str::<Value>(&o_today.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid_today}/settle"), &[("Authorization", &hdr)], json!({ "payment_method": "cash", "expected_version": 1 })), NOW);

        // #74 Nightly P&L strictly scopes to today (25000, NOT 33000!) & prevents duplicate send without force
        #[cfg(not(target_os = "android"))]
        {
            let pnl = st.dispatch_at(&mk_req("POST", "/v1/messaging/send-nightly-pnl", &[("Authorization", &hdr)], json!({ "recipient": "+919900112233" })), NOW + 5);
            assert!(pnl.status == "200 OK" && pnl.body.contains("\"revenue_paise\":25000"));
            let dup = st.dispatch_at(&mk_req("POST", "/v1/messaging/send-nightly-pnl", &[("Authorization", &hdr)], json!({ "recipient": "+919900112233" })), NOW + 10);
            assert!(dup.status == "200 OK" && dup.body.contains("\"duplicate_prevented\":true"));

            // #75 Failed outbox item -> GET detail -> discard
            let fail = st.dispatch_at(&mk_req("POST", "/v1/messaging/send-order-pdf", &[("Authorization", &hdr)], json!({ "order_id": oid_today, "recipient": "+919900112244", "simulate_failure": true })), NOW + 15);
            let mid = serde_json::from_str::<Value>(&fail.body).unwrap()["outbox_item"]["id"].as_str().unwrap().to_owned();
            assert_eq!(st.dispatch_at(&mk_req("GET", &format!("/v1/messaging/outbox/{mid}"), &[("Authorization", &hdr)], Value::Null), NOW + 16).status, "200 OK");
            let disc = st.dispatch_at(&mk_req("POST", &format!("/v1/messaging/outbox/{mid}/discard"), &[("Authorization", &hdr)], Value::Null), NOW + 16);
            assert!(disc.status == "200 OK" && disc.body.contains("\"status\":\"discarded\""));
        }

        // #76 Dish analysis supports from/to date range & returns bcg_counts
        let mut da = mk_req("GET", "/v1/ai/dishes/analysis", &[("Authorization", &hdr)], Value::Null);
        da.query = "outlet_id=out-main&from=2026-12-30&to=2026-12-30".to_owned();
        let res = st.dispatch_at(&da, NOW);
        assert!(res.status == "200 OK" && res.body.contains("\"total_revenue_paise\":25000") && res.body.contains("\"bcg_counts\"") && !res.body.contains("\"total_revenue_paise\":33000"));
    }

    #[test]
    fn features_77_to_79_hardened_pinned_list_ghost_filter_and_auto86_restore() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #77 require_catalog rejects unknown SKU (404); pinned list returns saved pair
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/ai/combos/pin", &[("Authorization", &hdr)], json!({
            "sku_a": "BEV-001", "sku_b": "GHOST-999", "require_catalog": true
        })), NOW).status, "404 Not Found");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/ai/combos/pin", &[("Authorization", &hdr)], json!({
            "sku_a": "BEV-001", "sku_b": "GHOST-999", "discount_bps": 1000
        })), NOW).status, "201 Created");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/ai/combos/pinned", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("GHOST-999"));

        // #78 Ghost/non-catalog SKU is filtered out of live billing upsells!
        let up = st.dispatch_at(&mk_req("POST", "/v1/ai/upsell/live", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "cart_skus": ["BEV-001"], "max_count": 5
        })), NOW);
        assert!(up.status == "200 OK" && !up.body.contains("GHOST-999"));

        // #79 Auto-86 disables linked dish when ingredient stock=0, then /restore re-enables cleanly!
        let ing = st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "ING-ZERO", "name": "Rare Spice", "unit": "g",
            "stock_milli": 0, "alert_milli": 100, "unit_cost_paise": 500
        })), NOW);
        let ing_id = serde_json::from_str::<Value>(&ing.body).unwrap()["ingredient"]["id"].as_str().unwrap().to_owned();
        let _ = st.dispatch_at(&mk_req("PATCH", "/v1/catalog/items/itm-chai", &[("Authorization", &hdr)], json!({
            "recipe": [{ "ingredient_id": ing_id, "qty_milli": 10 }]
        })), NOW);
        let a86 = st.dispatch_at(&mk_req("POST", "/v1/ai/auto-86/apply", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "min_stock_milli": 0
        })), NOW);
        assert!(a86.status == "200 OK" && !st.tools.menu_items["itm-chai"].available);
        let rest = st.dispatch_at(&mk_req("POST", "/v1/ai/auto-86/restore", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "item_ids": ["itm-chai"]
        })), NOW);
        assert!(rest.status == "200 OK" && rest.body.contains("\"restored_count\":1") && st.tools.menu_items["itm-chai"].available);
    }

    #[test]
    fn features_80_to_82_hardened_voice_draft_screen_manifest_and_coffee_cream_theme() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // #80 Devanagari Hindi numeral voice order + create_draft_order=true + voice stats
        let vo = st.dispatch_at(&mk_req("POST", "/v1/ai/voice-order", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "utterance": "दो मसाला चाय add करो", "create_draft_order": true
        })), NOW);
        assert!(vo.status == "200 OK" && vo.body.contains("\"language_hint\":\"hi\"") && vo.body.contains("\"qty\":2") && vo.body.contains("\"draft_order_id\":\""));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/ai/voice-order/stats", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"voice_orders_parsed\":1"));

        // #81 App screen manifest excludes Desktop Messaging Gateway on Android, includes it on desktop
        let mut man_and = mk_req("GET", "/v1/ui/manifest", &[("Authorization", &hdr)], Value::Null);
        man_and.query = "platform=android".to_owned();
        let ra = st.dispatch_at(&man_and, NOW);
        assert!(ra.status == "200 OK" && ra.body.contains("\"messaging_gateway_enabled\":false") && !ra.body.contains("\"id\":\"comms\""));
        let mut man_mac = mk_req("GET", "/v1/ui/manifest", &[("Authorization", &hdr)], Value::Null);
        man_mac.query = "platform=macos".to_owned();
        let rm = st.dispatch_at(&man_mac, NOW);
        assert!(rm.status == "200 OK" && rm.body.contains("\"messaging_gateway_enabled\":true") && rm.body.contains("\"id\":\"comms\""));

        // #82 Coffee & Cream Liquid Glass theme tokens & persisted user prefs
        let dk = st.dispatch_at(&mk_req("GET", "/v1/ui/theme", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(dk.status == "200 OK" && dk.body.contains("#120404") && dk.body.contains("Times New Roman") && dk.body.contains("[32,20,14,12]"));
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/ui/theme", &[("Authorization", &hdr)], json!({ "mode": "light", "glass_intensity_pct": 90 })), NOW).status, "200 OK");
        let lt = st.dispatch_at(&mk_req("GET", "/v1/ui/theme", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(lt.body.contains("#F7EFE7") && lt.body.contains("\"glass_intensity_pct\":90"));
        assert_eq!(st.dispatch_at(&mk_req("PUT", "/v1/ui/preferences", &[("Authorization", &hdr)], json!({ "language": "hinglish" })), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/ui/preferences", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"language\":\"hinglish\""));
    }

    #[test]
    fn feature_38_hardened_ingredients_sku_recipe_guard_and_movement_summary() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Validation guards: empty SKU/name/unit, negative stock/cost, invalid expiry date
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": " ", "name": "Sugar", "unit": "kg"
        })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "SUG-1", "name": "Sugar", "unit": "kg", "stock_milli": -5
        })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "SUG-1", "name": "Sugar", "unit": "kg", "expiry_date": "2027-99-01"
        })), NOW).status, "422 Unprocessable Entity");

        // Create valid ingredient & reject case-insensitive duplicate SKU in same outlet
        let c = st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "sug-01", "name": "Cane Sugar", "unit": "kg",
            "stock_milli": 5000, "alert_milli": 2000, "unit_cost_paise": 4800,
            "expiry_date": "2027-08-31", "batch_no": "B-SUG-1", "reference_doc": "OPEN-01"
        })), NOW - 2 * 86_400);
        assert_eq!(c.status, "201 Created");
        assert!(c.body.contains("\"sku\":\"SUG-01\""));
        let iid = serde_json::from_str::<Value>(&c.body).unwrap()["ingredient"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/inventory/ingredients", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "sku": "SUG-01", "name": "Dup Sugar", "unit": "kg"
        })), NOW).status, "409 Conflict");

        // PATCH invalid kind rejected (422); metadata-only update skips zero-delta movement spam
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/inventory/ingredients/{iid}"), &[("Authorization", &hdr)], json!({
            "kind": "bogus_kind", "qty_delta_milli": 100
        })), NOW).status, "422 Unprocessable Entity");
        let meta_patch = st.dispatch_at(&mk_req("PATCH", &format!("/v1/inventory/ingredients/{iid}"), &[("Authorization", &hdr)], json!({
            "name": "Organic Cane Sugar", "alert_milli": 3000
        })), NOW);
        assert!(meta_patch.status == "200 OK" && meta_patch.body.contains("\"movement_recorded\":false"));

        // Negative stock blocked (409); valid waste + purchase movements recorded & reconciled
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/inventory/ingredients/{iid}"), &[("Authorization", &hdr)], json!({
            "kind": "waste", "qty_delta_milli": -9000
        })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/inventory/ingredients/{iid}"), &[("Authorization", &hdr)], json!({
            "kind": "waste", "qty_delta_milli": -5000, "reason": "batch use", "reference_doc": "KOT-10"
        })), NOW - 86_400).status, "200 OK");

        // Recipe guard blocks deleting zero-stock ingredient referenced by menu item
        let _ = st.dispatch_at(&mk_req("PATCH", "/v1/catalog/items/itm-chai", &[("Authorization", &hdr)], json!({
            "recipe": [{ "ingredient_id": iid, "qty_milli": 20 }]
        })), NOW);
        let del_rec = st.dispatch_at(&mk_req("DELETE", &format!("/v1/inventory/ingredients/{iid}"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(del_rec.status == "409 Conflict" && del_rec.body.contains("INGREDIENT_USED_IN_RECIPE"));

        // Unlink recipe & create open PO -> PO guard blocks deletion
        let _ = st.dispatch_at(&mk_req("PATCH", "/v1/catalog/items/itm-chai", &[("Authorization", &hdr)], json!({
            "recipe": []
        })), NOW);
        let sup = st.dispatch_at(&mk_req("POST", "/v1/suppliers", &[("Authorization", &hdr)], json!({ "name": "Sweet Co" })), NOW);
        let sid = serde_json::from_str::<Value>(&sup.body).unwrap()["supplier"]["id"].as_str().unwrap().to_owned();
        let po = st.dispatch_at(&mk_req("POST", "/v1/purchase-orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "supplier_id": sid,
            "items": [{ "ingredient_id": iid, "sku": "SUG-01", "qty_milli": 1000, "unit_cost_paise": 4800 }]
        })), NOW);
        let pid = serde_json::from_str::<Value>(&po.body).unwrap()["purchase_order"]["id"].as_str().unwrap().to_owned();
        let del_po = st.dispatch_at(&mk_req("DELETE", &format!("/v1/inventory/ingredients/{iid}"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(del_po.status == "409 Conflict" && del_po.body.contains("INGREDIENT_IN_OPEN_PO"));

        // Detail & summary reconcile (opening +5000, waste -5000 => live 0 == ledger 0) + invalid date filter (422)
        let det = st.dispatch_at(&mk_req("GET", &format!("/v1/inventory/ingredients/{iid}"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(det.status == "200 OK" && det.body.contains("\"reconciled\":true") && det.body.contains("\"movement_count\":2"));
        assert!(det.body.contains("\"reference_doc\":\"KOT-10\"") && det.body.contains("\"balance_after_milli\":0"));

        let mut bad_mv = mk_req("GET", "/v1/inventory/movements", &[("Authorization", &hdr)], Value::Null);
        bad_mv.query = "from=not-a-date".to_owned();
        assert_eq!(st.dispatch_at(&bad_mv, NOW).status, "422 Unprocessable Entity");

        let mut sum_req = mk_req("GET", "/v1/inventory/movements/summary", &[("Authorization", &hdr)], Value::Null);
        sum_req.query = format!("outlet_id=out-main&ingredient_id={iid}");
        let sr = st.dispatch_at(&sum_req, NOW);
        assert!(sr.status == "200 OK" && sr.body.contains("\"total_inflow_milli\":5000") && sr.body.contains("\"total_outflow_milli\":5000") && sr.body.contains("\"reconciled\":true"));

        // Cancel PO -> zero-stock unreferenced ingredient can now be deleted cleanly
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/purchase-orders/{pid}/cancel"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/inventory/ingredients/{iid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // Filtered list & low_stock work
        let mut ls = mk_req("GET", "/v1/inventory/ingredients", &[("Authorization", &hdr)], Value::Null);
        ls.query = "outlet_id=out-north&low_stock=true".to_owned();
        let lsr = st.dispatch_at(&ls, NOW);
        assert!(lsr.status == "200 OK" && lsr.body.contains("\"count\":1") && lsr.body.contains("ing-milk-n"));
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn openwa_hrms_and_erpnext_mock_tcp_end_to_end_integrations() {
        use bhojantra_core::security::{hex_encode, hmac_sha256};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Seed 1 employee, 1 leave, 1 attendance, 1 payroll run, 1 order (paid) + balanced JE
        let emp = st.dispatch_at(&mk_req("POST", "/v1/hr/employees", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "emp_code": "EMP-INT-1", "full_name": "Riya Verma",
            "designation": "Lead Barista", "monthly_ctc_paise": 3_000_000
        })), NOW);
        assert_eq!(emp.status, "201 Created");
        let eid = serde_json::from_str::<Value>(&emp.body).unwrap()["employee"]["id"].as_str().unwrap().to_owned();
        let lv = st.dispatch_at(&mk_req("POST", "/v1/hr/leaves", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "leave_type": "casual", "days": 2, "start_date": "2027-01-10", "end_date": "2027-01-11", "reason": "family"
        })), NOW);
        assert_eq!(lv.status, "201 Created");
        let lid = serde_json::from_str::<Value>(&lv.body).unwrap()["leave"]["id"].as_str().unwrap().to_owned();
        let att = st.dispatch_at(&mk_req("POST", "/v1/hr/attendance-logs", &[("Authorization", &hdr)], json!({
            "emp_code": "EMP-INT-1", "outlet_id": "out-main", "mode": "manual"
        })), NOW);
        assert_eq!(att.status, "201 Created");
        let pr = st.dispatch_at(&mk_req("POST", "/v1/hr/payroll-runs/execute", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "month_key": "2026-12"
        })), NOW);
        assert_eq!(pr.status, "201 Created");
        let ord = st.dispatch_at(&mk_req("POST", "/v1/orders", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "payment_method": "cash", "customer_phone": "+919876543210",
            "items": [{ "item_name": "Masala Chai", "station": "beverage", "notes": "", "unit_price_paise": 4000, "qty": 2, "tax_bps": 500 }]
        })), NOW);
        assert_eq!(ord.status, "201 Created");
        let oid = serde_json::from_str::<Value>(&ord.body).unwrap()["order"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{oid}/settle"), &[("Authorization", &hdr)], json!({
            "payment_method": "cash", "expected_version": 1
        })), NOW).status, "200 OK");

        // SSRF defense rejects non-loopback adapter URLs
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/integrations/hrms/config", &[("Authorization", &hdr)], json!({
            "base_url": "https://evil.example:8001"
        })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/integrations/erpnext/config", &[("Authorization", &hdr)], json!({
            "base_url": "https://evil.example:8002"
        })), NOW).status, "422 Unprocessable Entity");

        fn read_full_http_req(sock: &mut std::net::TcpStream) -> String {
            let mut data = Vec::with_capacity(4096);
            let mut tmp = [0u8; 8192];
            loop {
                let n = sock.read(&mut tmp).unwrap_or(0);
                if n == 0 { break; }
                data.extend_from_slice(&tmp[..n]);
                if let Some(hdr_end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&data[..hdr_end]);
                    let cl = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    if data.len() >= hdr_end + 4 + cl {
                        break;
                    }
                }
            }
            String::from_utf8_lossy(&data).into_owned()
        }

        // 1. OpenWA mock server (status, send-text x2 for HR/ERP alerts, send-document PDF, send-location, send-poll)
        std::env::set_var("TEST_OPENWA_KEY_INT", "owa-test-op-key");
        let owa_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let owa_addr = owa_listener.local_addr().unwrap();
        let owa_srv = thread::spawn(move || {
            for i in 0..6 {
                let (mut sock, _) = owa_listener.accept().unwrap();
                let req = read_full_http_req(&mut sock);
                let low = req.to_ascii_lowercase();
                assert!(low.contains("x-api-key: owa-test-op-key"));
                let body = match i {
                    0 => {
                        assert!(req.starts_with("GET /api/sessions/pos-whatsapp HTTP/1.1"));
                        r#"{"id":"pos-whatsapp","status":"READY"}"#
                    }
                    1 => {
                        assert!(req.starts_with("POST /api/sessions/pos-whatsapp/messages/send-document HTTP/1.1"));
                        assert!(req.contains("\"mimetype\":\"application/pdf\""));
                        r#"{"id":"owa-pdf-1"}"#
                    }
                    2 => {
                        assert!(req.starts_with("POST /api/sessions/pos-whatsapp/messages/send-location HTTP/1.1"));
                        r#"{"id":"owa-loc-1"}"#
                    }
                    3 => {
                        assert!(req.starts_with("POST /api/sessions/pos-whatsapp/messages/send-poll HTTP/1.1"));
                        r#"{"id":"owa-poll-1"}"#
                    }
                    4 => {
                        assert!(req.starts_with("POST /api/sessions/pos-whatsapp/messages/send-text HTTP/1.1"));
                        assert!(req.contains("BHOJANTRA HR Update"));
                        r#"{"id":"owa-hr-1"}"#
                    }
                    _ => {
                        assert!(req.starts_with("POST /api/sessions/pos-whatsapp/messages/send-text HTTP/1.1"));
                        assert!(req.contains("[BHOJANTRA ACCOUNTING]"));
                        r#"{"id":"owa-erp-1"}"#
                    }
                };
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = sock.write_all(resp.as_bytes());
            }
        });

        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/messaging/config", &[("Authorization", &hdr)], json!({
            "provider_mode": "openwa",
            "sidecar_url": format!("http://{owa_addr}"),
            "openwa_session_id": "pos-whatsapp",
            "openwa_api_key_env": "TEST_OPENWA_KEY_INT",
            "manager_alert_chat_id": "120363000000@g.us",
            "live_menu_sync": true
        })), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/messaging/openwa/status", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("READY"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/messaging/send-order-pdf", &[("Authorization", &hdr)], json!({
            "order_id": oid, "recipient": "+919876543210"
        })), NOW).body.contains("owa-pdf-1"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/send-location", &[("Authorization", &hdr)], json!({
            "recipient": "+919876543210", "latitude": 28.6139, "longitude": 77.2090, "description": "Pickup"
        })), NOW + 5).body.contains("owa-loc-1"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/send-poll", &[("Authorization", &hdr)], json!({
            "recipient": "+919876543210", "name": "Rate?", "options": ["5*", "4*"]
        })), NOW + 10).body.contains("owa-poll-1"));

        // OpenWA webhook envelope (X-OpenWA-Signature: sha256=<hex>) + fromMe ignore + STATUS lookup + live menu sync
        let wh_sec = st.phase6.webhook_secret.clone();
        let raw_wh = format!(r#"{{"event":"message.received","sessionId":"pos-whatsapp","idempotencyKey":"owa-ev-1","data":{{"from":"919876543210@c.us","body":"STATUS {oid}","fromMe":false}}}}"#);
        let sig_wh = format!("sha256={}", hex_encode(&hmac_sha256(wh_sec.as_bytes(), raw_wh.as_bytes())));
        let mut wh_req = HttpRequest { method: "POST".into(), path: "/v1/messaging/webhook".into(), query: String::new(), headers: std::collections::HashMap::new(), body: raw_wh.as_bytes().to_vec() };
        wh_req.headers.insert("x-openwa-signature".into(), sig_wh);
        let wh_resp = st.dispatch_at(&wh_req, NOW);
        assert!(wh_resp.status == "200 OK" && wh_resp.body.contains("Order "));

        let raw_fm = r#"{"event":"message.received","sessionId":"pos-whatsapp","idempotencyKey":"owa-ev-2","data":{"from":"919876543210@c.us","body":"echo","fromMe":true}}"#;
        let sig_fm = format!("sha256={}", hex_encode(&hmac_sha256(wh_sec.as_bytes(), raw_fm.as_bytes())));
        let mut fm_req = HttpRequest { method: "POST".into(), path: "/v1/messaging/webhook".into(), query: String::new(), headers: std::collections::HashMap::new(), body: raw_fm.as_bytes().to_vec() };
        fm_req.headers.insert("x-openwa-signature".into(), sig_fm);
        assert!(st.dispatch_at(&fm_req, NOW).body.contains("\"ignored_from_me\":true"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/messaging/bot/sync-menu", &[("Authorization", &hdr)], json!({})), NOW).body.contains("Masala Chai"));

        // 2. HRMS mock server (Employee + Leave + Attendance + Salary Slip + OpenWA leave notify)
        std::env::set_var("TEST_HRMS_KEY_INT", "hr-key");
        std::env::set_var("TEST_HRMS_SEC_INT", "hr-sec");
        let emp_count = st.tools.employees.len();
        let hr_total_posts = emp_count + 1 + 1 + 1;
        let hr_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let hr_addr = hr_listener.local_addr().unwrap();
        let hr_srv = thread::spawn(move || {
            for idx in 0..hr_total_posts {
                let (mut sock, _) = hr_listener.accept().unwrap();
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                assert!(req.contains("Authorization: token hr-key:hr-sec"));
                let body = format!(r#"{{"data":{{"name":"HR-DOC-{idx}"}}}}"#);
                let resp = format!("HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = sock.write_all(resp.as_bytes());
            }
        });
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/integrations/hrms/config", &[("Authorization", &hdr)], json!({
            "enabled": true, "base_url": format!("http://{hr_addr}"), "company": "BHOJANTRA",
            "api_key_env": "TEST_HRMS_KEY_INT", "api_secret_env": "TEST_HRMS_SEC_INT"
        })), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/hrms/sync-employees", &[("Authorization", &hdr)], json!({ "mode": "dry_run" })), NOW).body.contains("EMP-INT-1"));
        let hr_push = st.dispatch_at(&mk_req("POST", "/v1/integrations/hrms/sync-employees", &[("Authorization", &hdr)], json!({ "mode": "push" })), NOW);
        assert!(hr_push.status == "200 OK" && hr_push.body.contains(&format!("\"synced\":{emp_count}")));
        let hr_dup = st.dispatch_at(&mk_req("POST", "/v1/integrations/hrms/sync-employees", &[("Authorization", &hdr)], json!({ "mode": "push" })), NOW);
        assert!(hr_dup.status == "200 OK" && hr_dup.body.contains("\"synced\":0") && hr_dup.body.contains(&format!("\"skipped\":{emp_count}")));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/hrms/sync-leaves", &[("Authorization", &hdr)], json!({ "mode": "push" })), NOW).body.contains("\"synced\":1"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/hrms/sync-attendance", &[("Authorization", &hdr)], json!({ "mode": "push" })), NOW).body.contains("\"synced\":1"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/hrms/push-payroll", &[("Authorization", &hdr)], json!({ "mode": "push" })), NOW).body.contains("\"synced\":1"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/hrms/notify-leave-decision", &[("Authorization", &hdr)], json!({
            "leave_id": lid, "recipient": "+919876543210"
        })), NOW + 20).body.contains("owa-hr-1"));
        hr_srv.join().unwrap();

        // 3. ERPNext mock server (Journal Entry push, Sales Invoice push, Account CoA pull, reconcile, OpenWA alert)
        std::env::set_var("TEST_ERP_KEY_INT", "erp-key");
        std::env::set_var("TEST_ERP_SEC_INT", "erp-sec");
        let je_count = st.tools.journal.len();
        let erp_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let erp_addr = erp_listener.local_addr().unwrap();
        let erp_total = je_count + 1 + 1;
        let erp_srv = thread::spawn(move || {
            for idx in 0..erp_total {
                let (mut sock, _) = erp_listener.accept().unwrap();
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                assert!(req.contains("Authorization: token erp-key:erp-sec"));
                let body = if idx < je_count {
                    assert!(req.starts_with("POST /api/resource/Journal%20Entry HTTP/1.1"));
                    format!(r#"{{"data":{{"name":"ACC-JV-{idx}"}}}}"#)
                } else if idx == je_count {
                    assert!(req.starts_with("POST /api/resource/Sales%20Invoice HTTP/1.1"));
                    r#"{"data":{"name":"ACC-SINV-1"}}"#.to_owned()
                } else {
                    assert!(req.starts_with("GET /api/resource/Account?"));
                    r#"{"data":[{"name":"Petty Cash - BJ","account_number":"1099","account_name":"Petty Cash","root_type":"Asset","is_group":0}]}"#.to_owned()
                };
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = sock.write_all(resp.as_bytes());
            }
        });
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/integrations/erpnext/config", &[("Authorization", &hdr)], json!({
            "enabled": true, "base_url": format!("http://{erp_addr}"), "company": "BHOJANTRA",
            "cost_center": "Main - BJ", "api_key_env": "TEST_ERP_KEY_INT", "api_secret_env": "TEST_ERP_SEC_INT"
        })), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/erpnext/push-journals", &[("Authorization", &hdr)], json!({ "mode": "push" })), NOW).body.contains(&format!("\"synced\":{je_count}")));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/erpnext/push-journals", &[("Authorization", &hdr)], json!({ "mode": "push" })), NOW).body.contains("\"synced\":0"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/erpnext/push-sales-invoices", &[("Authorization", &hdr)], json!({ "mode": "push" })), NOW).body.contains("\"synced\":1"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/erpnext/pull-coa", &[("Authorization", &hdr)], json!({ "mode": "pull" })), NOW).body.contains("\"missing_locally_count\":1"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/erpnext/reconcile", &[("Authorization", &hdr)], json!({})), NOW).body.contains("\"reconciled\":true"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/integrations/erpnext/notify-alert", &[("Authorization", &hdr)], json!({
            "message": "Period closed for 2026-12"
        })), NOW + 25).body.contains("owa-erp-1"));
        erp_srv.join().unwrap();
        owa_srv.join().unwrap();

        // Unified status never echoes raw secrets!
        let ust = st.dispatch_at(&mk_req("GET", "/v1/integrations/status", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(ust.status == "200 OK" && !ust.body.contains("owa-test-op-key") && !ust.body.contains("hr-sec") && !ust.body.contains("erp-sec"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/integrations/logs", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("erpnext"));

        // Chat commerce end-to-end (switch back to dry_run so no extra TCP socket needed):
        // auto_create_order=true -> MENU -> 1 -> 2 -> TAKEAWAY -> CONFIRM creates real StoredOrder -> REORDER -> BILL PDF -> notify-order!
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/messaging/config", &[("Authorization", &hdr)], json!({
            "provider_mode": "dry_run", "auto_create_order": true
        })), NOW).status, "200 OK");
        let send_wh = |st: &mut ServerState, key: &str, body_txt: &str, t: u64| {
            let raw = format!(r#"{{"event":"message.received","sessionId":"pos-whatsapp","idempotencyKey":"{key}","data":{{"from":"919999888877@c.us","body":"{body_txt}","fromMe":false}}}}"#);
            let sig = format!("sha256={}", hex_encode(&hmac_sha256(wh_sec.as_bytes(), raw.as_bytes())));
            let mut r = HttpRequest { method: "POST".into(), path: "/v1/messaging/webhook".into(), query: String::new(), headers: std::collections::HashMap::new(), body: raw.as_bytes().to_vec() };
            r.headers.insert("x-openwa-signature".into(), sig);
            st.dispatch_at(&r, t)
        };
        assert_eq!(send_wh(&mut st, "cc-1", "MENU", NOW + 30).status, "200 OK");
        assert_eq!(send_wh(&mut st, "cc-2", "1", NOW + 31).status, "200 OK");
        assert_eq!(send_wh(&mut st, "cc-3", "2", NOW + 32).status, "200 OK");
        assert_eq!(send_wh(&mut st, "cc-4", "TAKEAWAY", NOW + 33).status, "200 OK");
        let conf = send_wh(&mut st, "cc-5", "CONFIRM", NOW + 34);
        let conf_v = serde_json::from_str::<Value>(&conf.body).unwrap();
        let wa_oid = conf_v["created_order_id"].as_str().unwrap().to_owned();
        assert!(st.orders.contains_key(&wa_oid));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/messaging/notify-order", &[("Authorization", &hdr)], json!({
            "order_id": wa_oid, "event": "ready"
        })), NOW + 40).body.contains("READY"));
        assert!(send_wh(&mut st, "cc-6", &format!("BILL {wa_oid}"), NOW + 41).body.contains("pdf_message_id"));
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/orders/{wa_oid}/settle"), &[("Authorization", &hdr)], json!({
            "payment_method": "cash", "expected_version": 1
        })), NOW + 42).status, "200 OK");
        assert!(send_wh(&mut st, "cc-7", "REORDER", NOW + 43).body.contains("Last order"));

        // Clean up test env vars
        std::env::remove_var("TEST_OPENWA_KEY_INT");
        std::env::remove_var("TEST_HRMS_KEY_INT");
        std::env::remove_var("TEST_HRMS_SEC_INT");
        std::env::remove_var("TEST_ERP_KEY_INT");
        std::env::remove_var("TEST_ERP_SEC_INT");
    }

    #[test]
    fn founder_27_tools_complete_backend_suite() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // 1. Canonical 27-tool manifest & branding
        let man = st.dispatch_at(&mk_req("GET", "/v1/founder/tools", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(man.status == "200 OK" && man.body.contains("\"count\":27") && man.body.contains("Campus wali coffee") && man.body.contains("Onboarding Records"));

        // Non-global role (biller) blocked (403)
        let biller_tok = {
            let r = st.dispatch_at(&mk_req("POST", "/v1/staff-portal/login", &[], json!({
                "emp_code": "EMP-104", "pin": "639148"
            })), NOW);
            serde_json::from_str::<Value>(&r.body).unwrap()["token"].as_str().unwrap_or("").to_owned()
        };
        if !biller_tok.is_empty() {
            let bhdr = format!("Bearer {biller_tok}");
            assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/founder/tools", &[("Authorization", &bhdr)], Value::Null), NOW).status, "403 Forbidden");
        }

        // 2. Role views
        assert!(st.dispatch_at(&mk_req("GET", "/v1/founder/role-views", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("Founder"));

        // 5. Daily sheets draft -> patch -> submit -> lock -> 409 guard
        let ds = st.dispatch_at(&mk_req("POST", "/v1/founder/daily-sheets", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "business_date": "2026-12-31", "opening_cash_paise": 250000, "gross_sales_paise": 100000, "closing_cash_paise": 350000
        })), NOW);
        assert_eq!(ds.status, "201 Created");
        let ds_id = serde_json::from_str::<Value>(&ds.body).unwrap()["daily_sheet"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/founder/daily-sheets/{ds_id}/submit"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/founder/daily-sheets/{ds_id}/lock"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/founder/daily-sheets/{ds_id}"), &[("Authorization", &hdr)], json!({ "gross_sales_paise": 1 })), NOW).status, "409 Conflict");

        // 6. Daily ops & R2 objects
        let r2 = st.dispatch_at(&mk_req("POST", "/v1/founder/r2-objects", &[("Authorization", &hdr)], json!({
            "object_key": "daily-ops/2026-12-31/open.json", "category": "daily_ops", "size_bytes": 512
        })), NOW);
        assert_eq!(r2.status, "201 Created");
        let r2_id = serde_json::from_str::<Value>(&r2.body).unwrap()["object"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/founder/daily-ops", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "business_date": "2026-12-31", "shift": "opening", "checklist_done": 8, "checklist_total": 8, "r2_object_id": r2_id
        })), NOW).status, "201 Created");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/founder/r2-objects/{r2_id}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // 9. Outlet audits
        let aud = st.dispatch_at(&mk_req("POST", "/v1/founder/outlet-audits", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "audit_date": "2026-12-31", "hygiene_score": 24, "safety_score": 23, "cash_score": 25, "sop_score": 22
        })), NOW);
        assert!(aud.status == "201 Created" && aud.body.contains("\"total_score\":94"));
        let aid = serde_json::from_str::<Value>(&aud.body).unwrap()["audit"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/founder/outlet-audits/{aid}"), &[("Authorization", &hdr)], json!({ "status": "closed" })), NOW).status, "200 OK");

        // 11. Agreements CRUD
        let agr = st.dispatch_at(&mk_req("POST", "/v1/founder/agreements", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "kind": "vendor", "party_name": "Roast Supply", "reference_no": "VND-01",
            "start_date": "2027-01-01", "end_date": "2027-12-31", "fee_paise": 500000
        })), NOW);
        assert_eq!(agr.status, "201 Created");
        let grid = serde_json::from_str::<Value>(&agr.body).unwrap()["agreement"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("PATCH", &format!("/v1/founder/agreements/{grid}"), &[("Authorization", &hdr)], json!({ "status": "expiring" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", &format!("/v1/founder/agreements/{grid}"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // 18. Staff Accounts (create, reset pin, toggle active, never leaks hashes)
        let sa = st.dispatch_at(&mk_req("POST", "/v1/founder/staff-accounts", &[("Authorization", &hdr)], json!({
            "login_id": "mgr99", "email": "mgr99@agrigence.in", "emp_code": "EMP-999", "role": "Manager", "pin": "492817"
        })), NOW);
        assert!(sa.status == "201 Created" && !sa.body.contains("pin_hash_hex") && !sa.body.contains("password_hash_hex"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/founder/staff-accounts/usr-mgr99/reset-pin", &[("Authorization", &hdr)], json!({ "new_pin": "837465" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/founder/staff-accounts/usr-mgr99/toggle-active", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/founder/staff-accounts/usr-founder/toggle-active", &[("Authorization", &hdr)], Value::Null), NOW).status, "422 Unprocessable Entity");

        // 19. Staff Requests unified inbox & decide
        let sr = st.dispatch_at(&mk_req("POST", "/v1/founder/staff-requests", &[("Authorization", &hdr)], json!({
            "emp_code": "EMP-104", "kind": "shift_swap", "summary": "Swap morning shift"
        })), NOW);
        let srid = serde_json::from_str::<Value>(&sr.body).unwrap()["request"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/founder/staff-requests/{srid}/decide"), &[("Authorization", &hdr)], json!({ "decision": "approved" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/founder/staff-requests/{srid}/decide"), &[("Authorization", &hdr)], json!({ "decision": "rejected" })), NOW).status, "409 Conflict");

        // 21. Control center & 22. Receipt branding & 24. Backups R2 stage & 25. Devices & 26. My Profile & 27. Onboarding Records
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/founder/control-center", &[("Authorization", &hdr)], json!({ "maintenance_mode": true, "r2_bucket": "cwc-prod-r2" })), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/founder/control-center", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("cwc-prod-r2"));
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/founder/receipt-branding", &[("Authorization", &hdr)], json!({ "outlet_app_name": "Campus wali coffee", "paper_width_mm": 58 })), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/founder/receipt-branding", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("info@agrigence.in"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/founder/backups/r2-stage", &[("Authorization", &hdr)], json!({})), NOW).status, "201 Created");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/founder/backups/r2-status", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("\"r2_backup_objects_count\":1"));
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/founder/devices", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/founder/profile", &[("Authorization", &hdr)], json!({ "display_name": "Founder Agrigence", "phone": "+919876500101" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/founder/profile/change-pin", &[("Authorization", &hdr)], json!({ "new_pin": "654987" })), NOW).status, "200 OK");

        let onb = st.dispatch_at(&mk_req("POST", "/v1/founder/onboarding-records", &[("Authorization", &hdr)], json!({
            "emp_code": "EMP-305", "full_name": "Meera Nair", "id_number": "ABCDE1234F", "bank_account": "123456789012"
        })), NOW);
        assert!(onb.status == "201 Created" && onb.body.contains("\"id_last4\":\"234F\"") && !onb.body.contains("ABCDE1234F"));
        let onb_id = serde_json::from_str::<Value>(&onb.body).unwrap()["record"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/founder/onboarding-records/{onb_id}/decide"), &[("Authorization", &hdr)], json!({ "decision": "approved" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/founder/control-center/force-logout-all", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
    }

    #[test]
    fn openwa_whatsapp_account_lifecycle_routes() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Validation & RBAC in dry_run mode
        let bad_name = st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/sessions", &[("Authorization", &hdr)], json!({
            "session_name": "bad name!"
        })), NOW);
        assert_eq!(bad_name.status, "422 Unprocessable Entity");

        let add1 = st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/sessions", &[("Authorization", &hdr)], json!({
            "session_name": "cwc-dry-1", "display_label": "Campus Main", "phone_number": "+91 98765 43210", "outlet_id": "out-main"
        })), NOW);
        assert!(add1.status == "201 Created" && add1.body.contains("\"is_default\":true"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/sessions", &[("Authorization", &hdr)], json!({
            "session_name": "cwc-dry-1"
        })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/sessions/cwc-dry-1/pairing-code", &[("Authorization", &hdr)], json!({
            "phone_number": "+91 98765 43210"
        })), NOW).status, "409 Conflict");
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/messaging/openwa/sessions/cwc-dry-1/qr", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("DELETE", "/v1/messaging/openwa/sessions/cwc-dry-1", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // Switch to live openwa mode backed by local TcpListener mock
        std::env::set_var("TEST_OPENWA_KEY_ACCT", "acct-test-key");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = thread::spawn(move || {
            for i in 0..7 {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let (status, body) = match i {
                    0 => {
                        assert!(req.starts_with("POST /api/sessions HTTP/1.1"));
                        ("201 Created", r#"{"id":"cwc-live","name":"cwc-live","status":"new"}"#)
                    }
                    1 => {
                        assert!(req.starts_with("GET /api/sessions HTTP/1.1"));
                        ("200 OK", r#"[{"id":"cwc-live","name":"cwc-live"}]"#)
                    }
                    2 => {
                        assert!(req.starts_with("POST /api/sessions/cwc-live/start HTTP/1.1"));
                        ("200 OK", r#"{"status":"qr_ready"}"#)
                    }
                    3 => {
                        assert!(req.starts_with("GET /api/sessions/cwc-live/qr HTTP/1.1"));
                        ("200 OK", r#"{"qrCode":"mock-qr-data"}"#)
                    }
                    4 => {
                        assert!(req.starts_with("POST /api/sessions/cwc-live/pairing-code HTTP/1.1"));
                        ("201 Created", r#"{"pairingCode":"WXYZ5678","status":"qr_ready"}"#)
                    }
                    5 => {
                        assert!(req.starts_with("POST /api/sessions/cwc-live/stop HTTP/1.1"));
                        ("200 OK", r#"{"status":"disconnected"}"#)
                    }
                    _ => {
                        assert!(req.starts_with("DELETE /api/sessions/cwc-live HTTP/1.1"));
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

        assert_eq!(st.dispatch_at(&mk_req("PATCH", "/v1/messaging/config", &[("Authorization", &hdr)], json!({
            "provider_mode": "openwa",
            "sidecar_url": format!("http://{addr}"),
            "openwa_api_key_env": "TEST_OPENWA_KEY_ACCT"
        })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/sessions", &[("Authorization", &hdr)], json!({
            "session_name": "cwc-live", "display_label": "CWC Live", "phone_number": "+919876543210", "set_default": true
        })), NOW).status, "201 Created");
        let list = st.dispatch_at(&mk_req("GET", "/v1/messaging/openwa/sessions", &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(list.status == "200 OK" && list.body.contains("cwc-live"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/sessions/cwc-live/start", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("qr_ready"));
        assert!(st.dispatch_at(&mk_req("GET", "/v1/messaging/openwa/sessions/cwc-live/qr", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("mock-qr-data"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/sessions/cwc-live/pairing-code", &[("Authorization", &hdr)], json!({ "phone_number": "+91 98765 43210" })), NOW).body.contains("WXYZ5678"));
        assert!(st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/sessions/cwc-live/stop", &[("Authorization", &hdr)], Value::Null), NOW).body.contains("stopped"));
        assert_eq!(st.dispatch_at(&mk_req("DELETE", "/v1/messaging/openwa/sessions/cwc-live", &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        srv.join().unwrap();
    }

    #[test]
    fn cwc_all_staff_roles_and_portals_backend_suite() {
        let mut st = seeded_state();
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // 1. Staff accounts: permanent reserved Login ID + 14-char temp pw + hierarchy + login-id + change-password
        let acct = st.dispatch_at(&mk_req("POST", "/v1/staff-accounts", &[("Authorization", &hdr)], json!({
            "full_name": "Neha Counter", "mobile": "9876543210", "role": "biller", "outlet_id": "out-main"
        })), NOW);
        assert_eq!(acct.status, "201 Created");
        let av: Value = serde_json::from_str(&acct.body).unwrap();
        let lid = av["login_id"].as_str().unwrap().to_owned();
        let tpw = av["temp_password"].as_str().unwrap().to_owned();
        let uid = av["user_id"].as_str().unwrap().to_owned();
        let eid = av["employee_id"].as_str().unwrap().to_owned();

        // Duplicate reserved login ID rejected
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/staff-accounts", &[("Authorization", &hdr)], json!({
            "full_name": "Dup", "mobile": "9876543211", "role": "biller", "outlet_id": "out-main", "login_id": lid
        })), NOW).status, "409 Conflict");

        // Login with Login ID + temp password -> change password
        let lresp = st.dispatch_at(&mk_req("POST", "/v1/auth/login-id", &[("Origin", "http://127.0.0.1:8080")], json!({
            "login_id": lid, "password": tpw
        })), NOW);
        assert!(lresp.status == "200 OK" && lresp.body.contains("\"must_change_password\":true"));
        let btok = serde_json::from_str::<Value>(&lresp.body).unwrap()["token"].as_str().unwrap().to_owned();
        let bhdr = format!("Bearer {btok}");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/auth/change-password", &[("Authorization", &bhdr)], json!({
            "new_password": "weak"
        })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/auth/change-password", &[("Authorization", &bhdr)], json!({
            "new_password": "Strong!Pass2027"
        })), NOW).status, "200 OK");

        // Biller blocked from creating staff or reading salary reports
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/staff-accounts", &[("Authorization", &bhdr)], Value::Null), NOW).status, "403 Forbidden");
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/payroll/reports", &[("Authorization", &bhdr)], Value::Null), NOW).status, "403 Forbidden");

        // 2. Staff Invite link (7-day SHA-256)
        let inv = st.dispatch_at(&mk_req("POST", "/v1/staff-requests/invites", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })), NOW);
        assert_eq!(inv.status, "201 Created");
        let itok = serde_json::from_str::<Value>(&inv.body).unwrap()["invite_token_once"].as_str().unwrap().to_owned();
        let mut vreq = mk_req("GET", "/v1/auth/staff-invite", &[], Value::Null);
        vreq.query = format!("token={itok}");
        assert!(st.dispatch_at(&vreq, NOW).body.contains("\"valid\":true"));
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/staff-requests/invites/revoke", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&vreq, NOW).status, "404 Not Found");

        // 3. Blind Cash Count (no expected/variance leaked)
        let bcc = st.dispatch_at(&mk_req("POST", "/v1/staff/blind-cash-counts", &[("Authorization", &bhdr)], json!({
            "outlet_id": "out-main", "shift_code": "morning", "opening_float_paise": 250000, "counted_cash_paise": 491500
        })), NOW);
        assert!(bcc.status == "201 Created" && !bcc.body.contains("variance") && !bcc.body.contains("expected"));

        // 4. Hardened Onboarding KYC (rejects full Aadhaar, masks fields, assigns ref, strips EXIF, reveal gated)
        let bad_onb = st.dispatch_at(&mk_req("POST", "/v1/onboarding/draft", &[("Authorization", &bhdr)], json!({
            "full_name": "Neha Counter", "current_address": "1234 5678 9012"
        })), NOW);
        assert_eq!(bad_onb.status, "422 Unprocessable Entity");
        let sub_onb = st.dispatch_at(&mk_req("POST", "/v1/onboarding/submit", &[("Authorization", &bhdr)], json!({
            "full_name": "Neha Counter", "dob": "2001-05-14", "mobile": "9876543210",
            "bank_account": "123456789012", "bank_ifsc": "SBIN0001234", "upi_id": "neha@okaxis",
            "id_type": "aadhaar_masked", "id_number": "9012", "pan": "ABCDE1234F",
            "medical_cert_pending": true, "decls": [true, true, true, true, true, true]
        })), NOW);
        assert!(sub_onb.status == "200 OK" && sub_onb.body.contains("CWC-ONB-") && sub_onb.body.contains("XXXX-XXXX-9012") && !sub_onb.body.contains("123456789012"));
        let fid = serde_json::from_str::<Value>(&sub_onb.body).unwrap()["form"]["id"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/onboarding/forms/{fid}/reveal"), &[("Authorization", &bhdr)], Value::Null), NOW).status, "403 Forbidden");
        let rev = st.dispatch_at(&mk_req("POST", &format!("/v1/onboarding/forms/{fid}/reveal"), &[("Authorization", &hdr)], Value::Null), NOW);
        assert!(rev.status == "200 OK" && rev.body.contains("123456789012"));
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/onboarding/forms/{fid}/edit"), &[("Authorization", &hdr)], json!({ "edit_reason": "x" })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/onboarding/forms/{fid}/review"), &[("Authorization", &hdr)], json!({ "decision": "approve", "reason": "verified" })), NOW).status, "200 OK");

        // 5. Isolated Staff-PIN Employee Portal & Published-Only Payslips
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/payroll/staff-pin", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "user_code": "NEHA01", "pin": "123456"
        })), NOW).status, "422 Unprocessable Entity");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/payroll/staff-pin", &[("Authorization", &hdr)], json!({
            "employee_id": eid, "user_code": "NEHA01", "pin": "741852"
        })), NOW).status, "200 OK");
        let plogin = st.dispatch_at(&mk_req("POST", "/v1/staff-pin/login", &[], json!({
            "user_code": "NEHA01", "pin": "741852"
        })), NOW);
        let ptok = serde_json::from_str::<Value>(&plogin.body).unwrap()["token"].as_str().unwrap().to_owned();
        let phdr = format!("Bearer {ptok}");

        // Generate draft salary report -> blocked from Staff-PIN until published!
        let rep = st.dispatch_at(&mk_req("POST", "/v1/payroll/reports/generate", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "period_month": "2026-12", "missing_checkout_count": 0
        })), NOW);
        let rid = serde_json::from_str::<Value>(&rep.body).unwrap()["report_id"].as_str().unwrap().to_owned();
        assert!(!st.dispatch_at(&mk_req("GET", "/v1/staff-pin/me", &[("Authorization", &phdr)], Value::Null), NOW).body.contains(&rid));
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/payroll/reports/{rid}/publish"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");
        assert!(st.dispatch_at(&mk_req("GET", "/v1/staff-pin/me", &[("Authorization", &phdr)], Value::Null), NOW).body.contains(&rid));
        assert_eq!(st.dispatch_at(&mk_req("GET", &format!("/v1/payroll/reports/{rid}/export.csv"), &[("Authorization", &hdr)], Value::Null), NOW).status, "200 OK");

        // 6. KDS URL + User ID + PIN + forced must_change_pin enforced on ALL KDS endpoints
        let kurl = st.dispatch_at(&mk_req("POST", "/v1/mo/kitchen/url/generate", &[("Authorization", &hdr)], json!({ "outlet_id": "out-main" })), NOW);
        let ktok = serde_json::from_str::<Value>(&kurl.body).unwrap()["url_token"].as_str().unwrap().to_owned();
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/mo/kitchen/users", &[("Authorization", &hdr)], json!({
            "outlet_id": "out-main", "user_code": "CHEF01", "display_name": "Line Chef", "temp_pin": "123456"
        })), NOW).status, "201 Created");
        let kl = st.dispatch_at(&mk_req("POST", "/v1/kds/login", &[], json!({
            "url_token": ktok, "user_code": "CHEF01", "pin": "123456"
        })), NOW);
        let ksess = serde_json::from_str::<Value>(&kl.body).unwrap()["session_token"].as_str().unwrap().to_owned();
        let khdr = format!("Bearer {ksess}");
        assert_eq!(st.dispatch_at(&mk_req("GET", "/v1/kds/board", &[("Authorization", &khdr)], Value::Null), NOW).status, "403 Forbidden");
        assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/kds/change-pin", &[("Authorization", &khdr)], json!({ "new_pin": "852963" })), NOW).status, "200 OK");
        let board = st.dispatch_at(&mk_req("GET", "/v1/kds/board", &[("Authorization", &khdr)], Value::Null), NOW);
        assert!(board.status == "200 OK" && !board.body.contains("unit_price") && !board.body.contains("customer_phone"));

        // 7. Transfer & disable & attendance-only summary
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/staff-accounts/{uid}/transfer"), &[("Authorization", &hdr)], json!({ "destination_outlet_id": "out-north" })), NOW).status, "200 OK");
        assert_eq!(st.dispatch_at(&mk_req("POST", &format!("/v1/staff-accounts/{uid}/disable"), &[("Authorization", &hdr)], json!({ "action": "disable" })), NOW).status, "200 OK");
        let mut areq = mk_req("GET", "/v1/payroll/attendance-summary", &[("Authorization", &hdr)], Value::Null);
        areq.query = "outlet_id=out-main".into();
        let att_sum = st.dispatch_at(&areq, NOW);
        assert!(att_sum.status == "200 OK" && !att_sum.body.contains("salary"));
    }

    #[test]
    fn micro_llm_backend_suite() {
        let mut st = seeded_state();
        // Unauthenticated requests blocked
        assert_eq!(
            st.dispatch_at(&mk_req("GET", "/v1/micro-llm/status", &[], Value::Null), NOW).status,
            "401 Unauthorized"
        );

        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        // Status starts unloaded
        let s0 = st.dispatch_at(&mk_req("GET", "/v1/micro-llm/status", &[("Authorization", &hdr)], Value::Null), NOW);
        assert_eq!(s0.status, "200 OK");
        let s0v: Value = serde_json::from_str(&s0.body).unwrap();
        assert_eq!(s0v["model_loaded"], false);
        assert_eq!(s0v["clause_max_chars"], 75);

        // Generate before load returns honest 409 MODEL_NOT_LOADED
        let gen0 = st.dispatch_at(&mk_req("POST", "/v1/micro-llm/generate", &[("Authorization", &hdr)], json!({
            "prompt": "Once upon a time", "steps": 16
        })), NOW);
        assert_eq!(gen0.status, "409 Conflict");
        assert!(gen0.body.contains("MODEL_NOT_LOADED"));

        // Synthetic self-test passes v0 + v2 Q8_0 + WAV
        let stest = st.dispatch_at(&mk_req("POST", "/v1/micro-llm/self-test", &[("Authorization", &hdr)], json!({})), NOW);
        assert_eq!(stest.status, "200 OK");
        let sv: Value = serde_json::from_str(&stest.body).unwrap();
        assert_eq!(sv["report"]["ok"], true);
        assert_eq!(sv["report"]["v0_ok"], true);
        assert_eq!(sv["report"]["q8_0_ok"], true);
        assert_eq!(sv["report"]["wav_ok"], true);

        // Presets + WAV synthesis
        let presets = st.dispatch_at(&mk_req("GET", "/v1/micro-llm/presets", &[("Authorization", &hdr)], Value::Null), NOW);
        assert_eq!(presets.status, "200 OK");
        assert!(presets.body.contains("clear_counter"));

        let wav = st.dispatch_at(&mk_req("POST", "/v1/micro-llm/tts-wav", &[("Authorization", &hdr)], json!({
            "text": "KOT 14 ready at online counter", "preset": "clear_counter"
        })), NOW);
        assert_eq!(wav.status, "200 OK");
        let wav_bytes = wav.raw_body.expect("wav bytes");
        assert!(wav_bytes.starts_with(b"RIFF") && &wav_bytes[8..12] == b"WAVE");

        let mut wav_json_req = mk_req("POST", "/v1/micro-llm/tts-wav", &[("Authorization", &hdr)], json!({
            "text": "CWC UPI ₹120 ready"
        }));
        wav_json_req.query = "format=json".to_owned();
        let wj = st.dispatch_at(&wav_json_req, NOW);
        assert_eq!(wj.status, "200 OK");
        assert!(wj.body.contains("rupees") && wj.body.contains("you pee eye"));

        // Real stories260K.bin integration & traversal rejection when repo data exists
        let data_dir = std::env::var("MICRO_LLM_DATA_DIR")
            .unwrap_or_else(|_| "../../../micro-llm/esp32-llm/data".to_owned());
        if std::path::Path::new(&data_dir).join("stories260K.bin").is_file() {
            st.micro_llm.models_dir = data_dir;
            // Reject traversal
            assert_eq!(st.dispatch_at(&mk_req("POST", "/v1/micro-llm/load", &[("Authorization", &hdr)], json!({
                "model_file": "../README.md", "tokenizer_file": "tok512_stories.bin"
            })), NOW).status, "400 Bad Request");
            // Load real checkpoint + tokenizer
            let loaded = st.dispatch_at(&mk_req("POST", "/v1/micro-llm/load", &[("Authorization", &hdr)], json!({
                "model_file": "stories260K.bin", "tokenizer_file": "tok512_stories.bin"
            })), NOW);
            assert_eq!(loaded.status, "200 OK");
            // Golden 48-step deterministic check
            let gv = st.dispatch_at(&mk_req("POST", "/v1/micro-llm/golden-verify", &[("Authorization", &hdr)], json!({})), NOW);
            assert_eq!(gv.status, "200 OK");
            assert!(gv.body.contains("\"golden_match\":true"));
            // Generate + Unload
            let g1 = st.dispatch_at(&mk_req("POST", "/v1/micro-llm/generate", &[("Authorization", &hdr)], json!({
                "prompt": "Once upon a time", "steps": 24, "temperature": 0.0
            })), NOW);
            assert_eq!(g1.status, "200 OK");
            assert!(g1.body.contains("Lily"));
            let ul = st.dispatch_at(&mk_req("POST", "/v1/micro-llm/unload", &[("Authorization", &hdr)], json!({})), NOW);
            assert_eq!(ul.status, "200 OK");
        }
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn openwa_setup_backend_suite() {
        let mut st = seeded_state();
        assert_eq!(
            st.dispatch_at(&mk_req("GET", "/v1/messaging/openwa/setup/probe", &[], Value::Null), NOW).status,
            "401 Unauthorized"
        );
        let tok = login_founder(&mut st);
        let hdr = format!("Bearer {tok}");

        let probe = st.dispatch_at(&mk_req("GET", "/v1/messaging/openwa/setup/probe", &[("Authorization", &hdr)], Value::Null), NOW);
        assert_eq!(probe.status, "200 OK", "{}", probe.body);
        assert!(probe.body.contains("\"openwa_repo_found\":true"));

        let plan = st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/setup/plan", &[("Authorization", &hdr)], json!({ "mode": "docker" })), NOW);
        assert_eq!(plan.status, "200 OK", "{}", plan.body);
        assert!(plan.body.contains("compose_up"));

        let denied = st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/setup/run", &[("Authorization", &hdr)], json!({ "mode": "docker", "dry_run": false, "confirm": false })), NOW);
        assert_eq!(denied.status, "422 Unprocessable Entity");
        assert!(denied.body.contains("CONFIRMATION_REQUIRED"));

        let started = st.dispatch_at(&mk_req("POST", "/v1/messaging/openwa/setup/run", &[("Authorization", &hdr)], json!({ "mode": "docker", "dry_run": true })), NOW);
        assert_eq!(started.status, "202 Accepted", "{}", started.body);
        for _ in 0..80 {
            let status = st.dispatch_at(&mk_req("GET", "/v1/messaging/openwa/setup/status", &[("Authorization", &hdr)], Value::Null), NOW);
            let sv: Value = serde_json::from_str(&status.body).unwrap();
            if sv["status"]["running"] == false {
                assert_eq!(sv["status"]["exit_code"], 0, "{}", status.body);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("openwa setup dry-run did not finish in time");
    }
}
