//! Cloudflare Workers (`wasm32`) HTTP router & cron handlers for BHOJANTRA reusable sync backend.
//!
//! Endpoints:
//!   GET  /health, /ready
//!   GET  /v1/sync?cursor=&outlet_id=&limit=
//!   POST /v1/sync                                (batch <= 50, idempotent, CAS 409)
//!   POST /v1/ws-ticket                           (30s single-use DO WebSocket ticket)
//!   GET  /v1/ws?outlet_id=&ticket=               (WebSocket Hibernation upgrade)
//!   POST /v1/qr-tokens                           (256-bit hash-only outlet/table QR)
//!   POST /v1/qr-tokens/:id/revoke
//!   GET  /v1/public/:outlet/menu, /v1/public/qr/:token/menu
//!   POST /v1/public/:outlet/orders, /v1/public/qr/:token/orders
//!   GET  /v1/public/orders/:token                (status only)
//!   GET  /v1/customer/orders, /v1/customer/orders/:id, /v1/customer/bills/:order_id
//!   PUT/GET /v1/files/:outlet_id/*key, GET /v1/files/sign/:outlet_id/*key
//!   POST /v1/admin/users/:uid/role, /v1/admin/users/:uid/revoke
//!   POST /v1/auth/handoff, /v1/auth/handoff/exchange

#![cfg(target_arch = "wasm32")]

use crate::crypto::{
    encode_opaque_token, is_allowed_upload_mime, is_valid_opaque_token, new_uuid_v7, random_bytes_32,
    sha256_hex, sign_r2_download, token_prefix, validate_r2_key, verify_r2_download,
};
use crate::email::{
    auto_thank_you_idempotency_key, build_brevo_params, render_fallback_html,
    should_enqueue_auto_bill_email,
};
use crate::firebase_wasm::{
    authenticate_request, firebase_update_user_security, now_unix_millis, now_unix_secs,
};
use crate::geofence::{verify_order_geofence, OutletGeofence};
use crate::permissions::{
    can_access_outlet, can_perform, can_read, project_read_record, validate_write_fields,
};
use crate::pricing::{
    format_gst_invoice_no, format_order_no, is_valid_temp_offline_id, ist_business_date_and_fy,
    normalize_indian_mobile_10, quote_lines_paise,
};
use crate::turnstile::verify_turnstile;
use crate::types::{
    match_cors_origin, ApiError, Collection, Role, SyncOp,
    HANDOFF_CODE_TTL_SECS, MAX_PUBLIC_ORDER_BODY_BYTES, MAX_SYNC_BATCH_ITEMS, MAX_SYNC_BODY_BYTES,
    MAX_SYNC_PULL_LIMIT, MAX_UPLOAD_BYTES, R2_SIGNED_URL_TTL_SECS, WS_TICKET_TTL_SECS,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use worker::{
    event, Context, D1Database, Env, Fetch, Headers, Method, Request, RequestInit, Response,
    Result as WorkerResult, ScheduleContext, ScheduledEvent,
};

fn var(env: &Env, key: &str) -> String {
    env.var(key).map(|v| v.to_string()).unwrap_or_default()
}

fn secret(env: &Env, key: &str) -> Result<String, ApiError> {
    env.secret(key)
        .map(|s| s.to_string())
        .map_err(|_| ApiError::Internal("REQUIRED_SECRET_MISSING"))
}

fn apply_cors(resp: &mut Response, cors_origin: Option<&str>) {
    let h = resp.headers_mut();
    let _ = h.set("X-Content-Type-Options", "nosniff");
    let _ = h.set("Referrer-Policy", "no-referrer");
    if let Some(origin) = cors_origin {
        let _ = h.set("Access-Control-Allow-Origin", origin);
        let _ = h.set("Vary", "Origin");
        let _ = h.set("Access-Control-Allow-Methods", "GET,POST,PUT,OPTIONS");
        let _ = h.set(
            "Access-Control-Allow-Headers",
            "Authorization,Content-Type,Idempotency-Key,X-Device-Id",
        );
    }
}

fn json_ok(val: Value, status: u16, cors_origin: Option<&str>) -> WorkerResult<Response> {
    let mut r = Response::from_json(&val)?;
    if status != 200 {
        r = r.with_status(status);
    }
    apply_cors(&mut r, cors_origin);
    Ok(r)
}

fn json_err(err: ApiError, cors_origin: Option<&str>) -> WorkerResult<Response> {
    let body = json!({ "error": err.code(), "status": err.status_code() });
    let mut r = Response::from_json(&body)?.with_status(err.status_code());
    apply_cors(&mut r, cors_origin);
    Ok(r)
}

async fn read_bounded_bytes(req: &mut Request, max_bytes: usize) -> Result<Vec<u8>, ApiError> {
    let bytes = req.bytes().await.map_err(|_| ApiError::BadRequest("BODY_READ_FAILED"))?;
    if bytes.len() > max_bytes {
        return Err(ApiError::PayloadTooLarge);
    }
    Ok(bytes)
}

async fn check_rate_limit(env: &Env, binding: &str, key: &str) -> Result<(), ApiError> {
    if let Ok(limiter) = env.rate_limiter(binding) {
        let out = limiter
            .limit(key.to_owned())
            .await
            .map_err(|_| ApiError::Internal("RATE_LIMIT_ERROR"))?;
        if !out.success {
            return Err(ApiError::RateLimited);
        }
    }
    Ok(())
}

fn client_ip(req: &Request) -> Option<String> {
    req.headers()
        .get("cf-connecting-ip")
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
}

fn auth_hdr(req: &Request) -> Option<String> {
    req.headers().get("authorization").ok().flatten()
}

fn query_param(req: &Request, key: &str) -> Option<String> {
    req.url().ok().and_then(|u| {
        u.query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    })
}

async fn next_sequence(
    db: &D1Database,
    table: &str,
    outlet_id: &str,
    fy_code: &str,
) -> Result<i64, ApiError> {
    let sql = format!(
        "INSERT INTO {table} (outlet_id, fy_code, last_serial) VALUES (?1, ?2, 1) \
         ON CONFLICT(outlet_id, fy_code) DO UPDATE SET last_serial = last_serial + 1 \
         RETURNING last_serial"
    );
    #[derive(Deserialize)]
    struct SeqRow {
        last_serial: i64,
    }
    let row: SeqRow = db
        .prepare(&sql)
        .bind(&[outlet_id.into(), fy_code.into()])
        .map_err(|_| ApiError::Internal("SEQ_BIND"))?
        .first(None)
        .await
        .map_err(|_| ApiError::Internal("SEQ_FAIL"))?
        .ok_or(ApiError::Internal("SEQ_EMPTY"))?;
    Ok(row.last_serial)
}

async fn notify_hub(env: &Env, outlet_id: &str, collections: &[String], cursor: i64) {
    if collections.is_empty() {
        return;
    }
    let Ok(ns) = env.durable_object("SYNC_HUB") else {
        return;
    };
    let Ok(stub) = ns.get_by_name(outlet_id) else {
        return;
    };
    let headers = Headers::new();
    let _ = headers.set("Content-Type", "application/json");
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(
            json!({
                "outlet_id": outlet_id,
                "collections": collections,
                "cursor": cursor
            })
            .to_string()
            .into(),
        ));
    if let Ok(r) = Request::new_with_init("https://do/broadcast", &init) {
        let _ = stub.fetch_with_request(r).await;
    }
}

async fn kick_hub_uid(env: &Env, outlet_id: &str, uid: &str) {
    let Ok(ns) = env.durable_object("SYNC_HUB") else {
        return;
    };
    let Ok(stub) = ns.get_by_name(outlet_id) else {
        return;
    };
    let headers = Headers::new();
    let _ = headers.set("Content-Type", "application/json");
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(json!({ "uid": uid }).to_string().into()));
    if let Ok(r) = Request::new_with_init("https://do/revoke-uid", &init) {
        let _ = stub.fetch_with_request(r).await;
    }
}

#[event(fetch)]
pub async fn fetch(mut req: Request, env: Env, _ctx: Context) -> WorkerResult<Response> {
    let origin = req.headers().get("origin").ok().flatten();
    let allowed = var(&env, "WEBSITE_ORIGINS");
    let cors_origin = match_cors_origin(origin.as_deref(), &allowed).map(str::to_owned);
    let cors_ref = cors_origin.as_deref();

    if req.method() == Method::Options {
        let mut r = Response::empty()?.with_status(204);
        apply_cors(&mut r, cors_ref);
        return Ok(r);
    }

    let path = req.path();
    let method = req.method();
    let result = dispatch(&mut req, &env, method, &path, cors_ref).await;
    match result {
        Ok(resp) => Ok(resp),
        Err(err) => json_err(err, cors_ref),
    }
}

async fn dispatch(
    req: &mut Request,
    env: &Env,
    method: Method,
    path: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    if method == Method::Get && path == "/health" {
        return json_ok(
            json!({
                "ok": true,
                "service": "bhojantra-sync-worker",
                "client": var(env, "CLIENT_SLUG"),
                "env": var(env, "ENVIRONMENT"),
            }),
            200,
            cors,
        )
        .map_err(|_| ApiError::Internal("RESP_ERROR"));
    }

    let db = env.d1("DB").map_err(|_| ApiError::Internal("DB_MISSING"))?;

    if method == Method::Get && path == "/ready" {
        let row: Option<Value> = db
            .prepare("SELECT 1 AS ok")
            .first(None)
            .await
            .map_err(|_| ApiError::Internal("DB_NOT_READY"))?;
        let fb_ok = env.secret("FIREBASE_SERVICE_ACCOUNT_JSON").is_ok();
        let ts_ok = env.secret("TURNSTILE_SECRET").is_ok();
        let ready = row.is_some() && fb_ok && ts_ok;
        return json_ok(
            json!({ "ok": ready, "d1": row.is_some(), "firebase_sa": fb_ok, "turnstile": ts_ok }),
            if ready { 200 } else { 503 },
            cors,
        )
        .map_err(|_| ApiError::Internal("RESP_ERROR"));
    }

    // ── Sync Pull / Push ─────────────────────────────────────────────────────
    if method == Method::Get && path == "/v1/sync" {
        return handle_sync_pull(req, env, &db, cors).await;
    }
    if method == Method::Post && path == "/v1/sync" {
        return handle_sync_push(req, env, &db, cors).await;
    }

    // ── WebSocket Ticket & Hibernatable DO Upgrade ───────────────────────────
    if method == Method::Post && path == "/v1/ws-ticket" {
        return handle_ws_ticket(req, env, &db, cors).await;
    }
    if method == Method::Get && path == "/v1/ws" {
        return handle_ws_upgrade(req, env, &db).await;
    }

    // ── Hash-Only 256-bit Outlet & Table QR Tokens ───────────────────────────
    if method == Method::Post && path == "/v1/qr-tokens" {
        return handle_create_qr_token(req, env, &db, cors).await;
    }
    if method == Method::Post && path.starts_with("/v1/qr-tokens/") && path.ends_with("/revoke") {
        let id = path
            .trim_start_matches("/v1/qr-tokens/")
            .trim_end_matches("/revoke")
            .trim_matches('/');
        return handle_revoke_qr_token(req, env, &db, id, cors).await;
    }

    // ── Public Website & QR APIs (NO anonymous orders!) ──────────────────────
    if method == Method::Get && path.starts_with("/v1/public/qr/") && path.ends_with("/menu") {
        let tok = path
            .trim_start_matches("/v1/public/qr/")
            .trim_end_matches("/menu")
            .trim_matches('/');
        return handle_public_qr_menu(&db, tok, cors).await;
    }
    if method == Method::Post && path.starts_with("/v1/public/qr/") && path.ends_with("/orders") {
        let tok = path
            .trim_start_matches("/v1/public/qr/")
            .trim_end_matches("/orders")
            .trim_matches('/');
        return handle_public_order(req, env, &db, None, Some(tok), cors).await;
    }
    if method == Method::Get && path.starts_with("/v1/public/orders/") {
        let tok = path.trim_start_matches("/v1/public/orders/").trim_matches('/');
        return handle_public_order_status(req, env, &db, tok, cors).await;
    }
    if method == Method::Get && path.starts_with("/v1/public/") && path.ends_with("/menu") {
        let outlet = path
            .trim_start_matches("/v1/public/")
            .trim_end_matches("/menu")
            .trim_matches('/');
        return handle_public_outlet_menu(&db, outlet, cors).await;
    }
    if method == Method::Post && path.starts_with("/v1/public/") && path.ends_with("/orders") {
        let outlet = path
            .trim_start_matches("/v1/public/")
            .trim_end_matches("/orders")
            .trim_matches('/');
        return handle_public_order(req, env, &db, Some(outlet), None, cors).await;
    }

    // ── Customer Self-Only History & Paid Bills ──────────────────────────────
    if method == Method::Get && path == "/v1/customer/orders" {
        return handle_customer_orders(req, env, &db, cors).await;
    }
    if method == Method::Get && path.starts_with("/v1/customer/orders/") {
        let id = path.trim_start_matches("/v1/customer/orders/").trim_matches('/');
        return handle_customer_order_detail(req, env, &db, id, cors).await;
    }
    if method == Method::Get && path.starts_with("/v1/customer/bills/") {
        let oid = path.trim_start_matches("/v1/customer/bills/").trim_matches('/');
        return handle_customer_bill(req, env, &db, oid, cors).await;
    }

    // ── Private R2 Proxy & Signed Downloads ──────────────────────────────────
    if path.starts_with("/v1/files/sign/") && method == Method::Get {
        let rest = path.trim_start_matches("/v1/files/sign/");
        return handle_sign_file(req, env, &db, rest, cors).await;
    }
    if path.starts_with("/v1/files/") {
        let rest = path.trim_start_matches("/v1/files/");
        return match method {
            Method::Put => handle_put_file(req, env, &db, rest, cors).await,
            Method::Get => handle_get_file(req, env, &db, rest, cors).await,
            _ => Err(ApiError::NotFound("NOT_FOUND")),
        };
    }

    // ── Admin User Security (Firebase Auth FIRST -> D1 read-only cache -> DO kick)
    if method == Method::Post && path.starts_with("/v1/admin/users/") && path.ends_with("/role") {
        let uid = path
            .trim_start_matches("/v1/admin/users/")
            .trim_end_matches("/role")
            .trim_matches('/');
        return handle_admin_set_role(req, env, &db, uid, cors).await;
    }
    if method == Method::Post && path.starts_with("/v1/admin/users/") && path.ends_with("/revoke") {
        let uid = path
            .trim_start_matches("/v1/admin/users/")
            .trim_end_matches("/revoke")
            .trim_matches('/');
        return handle_admin_revoke_user(req, env, &db, uid, cors).await;
    }

    // ── Unified Cross-Subdomain Staff Sign-In Handoff (CWC 0042) ─────────────
    if method == Method::Post && path == "/v1/auth/handoff" {
        return handle_create_handoff(req, env, &db, cors).await;
    }
    if method == Method::Post && path == "/v1/auth/handoff/exchange" {
        return handle_exchange_handoff(req, &db, cors).await;
    }

    Err(ApiError::NotFound("NOT_FOUND"))
}

// ── Sync Pull (`GET /v1/sync?cursor=&outlet_id=&limit=`) ─────────────────────

async fn handle_sync_pull(
    req: &Request,
    env: &Env,
    db: &D1Database,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let id = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
    let role = id.role.ok_or(ApiError::Forbidden("NO_ROLE"))?;
    let cursor = query_param(req, "cursor")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    let outlet_filter = query_param(req, "outlet_id").filter(|s| !s.trim().is_empty());
    if let Some(ref oid) = outlet_filter {
        if !can_access_outlet(&id, oid) {
            return Err(ApiError::Forbidden("OUTLET_ACCESS_DENIED"));
        }
    }
    let limit = query_param(req, "limit")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(200)
        .clamp(1, MAX_SYNC_PULL_LIMIT);

    #[derive(Deserialize)]
    struct LogRow {
        seq: i64,
        outlet_id: String,
        collection: String,
        record_id: String,
    }
    let fetch_lim = i64::from(limit) + 1;
    let logs: Vec<LogRow> = if let Some(ref oid) = outlet_filter {
        db.prepare(
            "SELECT seq, outlet_id, collection, record_id FROM sync_changelog \
             WHERE seq > ?1 AND outlet_id = ?2 ORDER BY seq ASC LIMIT ?3",
        )
        .bind(&[(cursor as f64).into(), oid.clone().into(), (fetch_lim as f64).into()])
        .map_err(|_| ApiError::Internal("SYNC_PULL_BIND"))?
        .all()
        .await
        .map_err(|_| ApiError::Internal("SYNC_PULL_FAIL"))?
        .results()
        .map_err(|_| ApiError::Internal("SYNC_PULL_DECODE"))?
    } else {
        db.prepare(
            "SELECT seq, outlet_id, collection, record_id FROM sync_changelog \
             WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2",
        )
        .bind(&[(cursor as f64).into(), (fetch_lim as f64).into()])
        .map_err(|_| ApiError::Internal("SYNC_PULL_BIND"))?
        .all()
        .await
        .map_err(|_| ApiError::Internal("SYNC_PULL_FAIL"))?
        .results()
        .map_err(|_| ApiError::Internal("SYNC_PULL_DECODE"))?
    };

    let has_more = logs.len() > limit as usize;
    let slice = if has_more { &logs[..limit as usize] } else { &logs[..] };
    let mut items = Vec::with_capacity(slice.len());
    let mut next_cursor = cursor;

    for row in slice {
        next_cursor = row.seq;
        let Some(col) = Collection::parse(&row.collection) else {
            continue;
        };
        if !can_read(&id, col, &row.outlet_id) {
            continue;
        }
        let sql = format!("SELECT * FROM {} WHERE id = ?1", col.table_name());
        let Some(val): Option<Value> = db
            .prepare(&sql)
            .bind(&[row.record_id.clone().into()])
            .map_err(|_| ApiError::Internal("ROW_BIND"))?
            .first(None)
            .await
            .map_err(|_| ApiError::Internal("ROW_FETCH"))?
        else {
            continue;
        };
        let Value::Object(obj) = val else { continue };
        let version = obj.get("version").and_then(Value::as_u64).unwrap_or(1);
        let updated_at = obj.get("updated_at").and_then(Value::as_i64).unwrap_or(0);
        let deleted_at = obj.get("deleted_at").and_then(Value::as_i64);
        let projected = project_read_record(role, col, obj);
        items.push(json!({
            "seq": row.seq,
            "collection": col.table_name(),
            "id": row.record_id,
            "outlet_id": row.outlet_id,
            "version": version,
            "updated_at": updated_at,
            "deleted_at": deleted_at,
            "data": Value::Object(projected),
        }));
    }

    json_ok(
        json!({ "items": items, "next_cursor": next_cursor, "has_more": has_more }),
        200,
        cors,
    )
    .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

// ── Sync Push (`POST /v1/sync`) ──────────────────────────────────────────────

#[derive(Deserialize)]
struct SyncPushReq {
    device_id: String,
    mutations: Vec<SyncMutationIn>,
}

#[derive(Deserialize)]
struct SyncMutationIn {
    idempotency_key: String,
    collection: String,
    op: SyncOp,
    #[serde(default)]
    record_id: Option<String>,
    outlet_id: String,
    #[serde(default)]
    expected_version: Option<u64>,
    #[serde(default)]
    temp_offline_id: Option<String>,
    #[serde(default)]
    data: Value,
}

async fn handle_sync_push(
    req: &mut Request,
    env: &Env,
    db: &D1Database,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let id = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
    check_rate_limit(env, "SYNC_WRITE_LIMITER", &id.uid).await?;
    let role = id.role.ok_or(ApiError::Forbidden("NO_ROLE"))?;
    let raw = read_bounded_bytes(req, MAX_SYNC_BODY_BYTES).await?;
    let body: SyncPushReq =
        serde_json::from_slice(&raw).map_err(|_| ApiError::BadRequest("INVALID_SYNC_JSON"))?;
    if body.mutations.is_empty() || body.mutations.len() > MAX_SYNC_BATCH_ITEMS {
        return Err(ApiError::BadRequest("INVALID_BATCH_SIZE"));
    }

    let now_ms = now_unix_millis();
    let now_s = now_unix_secs();
    let mut results = Vec::with_capacity(body.mutations.len());
    let mut touched: Vec<(String, String)> = Vec::new();
    let mut latest_cursor: i64 = 0;

    for m in &body.mutations {
        let Some(col) = Collection::parse(&m.collection) else {
            results.push(json!({ "idempotency_key": m.idempotency_key, "outcome": "rejected", "error_code": "UNKNOWN_COLLECTION" }));
            continue;
        };
        if !can_perform(&id, col, m.op, &m.outlet_id) {
            results.push(json!({ "idempotency_key": m.idempotency_key, "outcome": "rejected", "error_code": "FORBIDDEN" }));
            continue;
        }
        if let Some(ref tmp) = m.temp_offline_id {
            if !is_valid_temp_offline_id(tmp) {
                results.push(json!({ "idempotency_key": m.idempotency_key, "outcome": "rejected", "error_code": "INVALID_TEMP_OFFLINE_ID" }));
                continue;
            }
        }
        let scope = format!("sync:{}:{}", id.uid, col.table_name());
        #[derive(Deserialize)]
        struct IdemRow {
            response_json: String,
        }
        if let Ok(Some(hit)) = db
            .prepare("SELECT response_json FROM idempotency_keys WHERE scope = ?1 AND idem_key = ?2")
            .bind(&[scope.clone().into(), m.idempotency_key.clone().into()])
            .map_err(|_| ApiError::Internal("IDEM_BIND"))?
            .first::<IdemRow>(None)
            .await
        {
            if let Ok(mut prev) = serde_json::from_str::<Value>(&hit.response_json) {
                if let Some(obj) = prev.as_object_mut() {
                    obj.insert("outcome".to_owned(), Value::String("deduplicated".to_owned()));
                }
                results.push(prev);
                continue;
            }
        }

        let data_obj = match m.data.as_object() {
            Some(o) => o,
            None => &Map::new(),
        };
        if let Err(code) = validate_write_fields(role, col, data_obj) {
            results.push(json!({ "idempotency_key": m.idempotency_key, "outcome": "rejected", "error_code": code }));
            continue;
        }

        // Record-level CAS check for updates / deletes
        if matches!(m.op, SyncOp::Update | SyncOp::Delete) {
            let Some(ref rid) = m.record_id else {
                results.push(json!({ "idempotency_key": m.idempotency_key, "outcome": "rejected", "error_code": "MISSING_RECORD_ID" }));
                continue;
            };
            let Some(exp_v) = m.expected_version else {
                results.push(json!({ "idempotency_key": m.idempotency_key, "outcome": "rejected", "error_code": "MISSING_EXPECTED_VERSION" }));
                continue;
            };
            let sql = format!("SELECT * FROM {} WHERE id = ?1 AND outlet_id = ?2", col.table_name());
            let current_opt: Option<Value> = db
                .prepare(&sql)
                .bind(&[rid.clone().into(), m.outlet_id.clone().into()])
                .map_err(|_| ApiError::Internal("CAS_BIND"))?
                .first(None)
                .await
                .map_err(|_| ApiError::Internal("CAS_QUERY"))?;
            let Some(current) = current_opt else {
                results.push(json!({ "idempotency_key": m.idempotency_key, "outcome": "rejected", "error_code": "NOT_FOUND" }));
                continue;
            };
            let cur_v = current.get("version").and_then(Value::as_u64).unwrap_or(1);
            if cur_v != exp_v {
                let projected = current
                    .as_object()
                    .cloned()
                    .map(|o| Value::Object(project_read_record(role, col, o)))
                    .unwrap_or(Value::Null);
                results.push(json!({
                    "idempotency_key": m.idempotency_key,
                    "outcome": "conflict",
                    "record_id": rid,
                    "current": projected,
                    "error_code": "VERSION_CONFLICT",
                    "message": "Record was updated by another device."
                }));
                continue;
            }
        }

        // Order creation assigns `order_no` immediately while keeping `invoice_no` NULL until paid!
        let rec_id = m
            .record_id
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or(new_uuid_v7(now_ms as u64).map_err(ApiError::Internal)?);

        let mut assigned_order_no: Option<String> = None;
        let mut assigned_invoice_no: Option<String> = None;
        let new_ver = m.expected_version.unwrap_or(0) + 1;

        if col == Collection::Orders && m.op == SyncOp::Create {
            #[derive(Deserialize)]
            struct OutletCode {
                code: String,
                day_cutoff_minutes: i64,
            }
            let out_row = db
                .prepare("SELECT code, day_cutoff_minutes FROM outlets WHERE id = ?1")
                .bind(&[m.outlet_id.clone().into()])
                .map_err(|_| ApiError::Internal("OUTLET_BIND"))?
                .first::<OutletCode>(None)
                .await
                .map_err(|_| ApiError::Internal("OUTLET_QUERY"))?
                .ok_or(ApiError::BadRequest("OUTLET_NOT_FOUND"))?;
            let (biz_date, fy) = ist_business_date_and_fy(now_s, out_row.day_cutoff_minutes);
            let serial = next_sequence(db, "order_sequences", &m.outlet_id, &fy).await?;
            let order_no = format_order_no(&out_row.code, &fy, serial);
            assigned_order_no = Some(order_no.clone());
            let total_paise = data_obj.get("total_paise").and_then(Value::as_i64).unwrap_or(0);
            let subtotal_paise = data_obj.get("subtotal_paise").and_then(Value::as_i64).unwrap_or(total_paise);
            let items_json = data_obj
                .get("items_json")
                .and_then(Value::as_str)
                .unwrap_or("[]");
            db.prepare(
                "INSERT INTO orders (id, outlet_id, order_no, invoice_no, temp_offline_id, device_id, source, order_type, customer_name, customer_phone, items_json, subtotal_paise, total_paise, business_date, version, updated_at) \
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5, 'pos', 'dining', ?6, ?7, ?8, ?9, ?10, ?11, 1, ?12)",
            )
            .bind(&[
                rec_id.clone().into(),
                m.outlet_id.clone().into(),
                order_no.into(),
                m.temp_offline_id.clone().unwrap_or_default().into(),
                body.device_id.clone().into(),
                data_obj.get("customer_name").and_then(Value::as_str).unwrap_or("").into(),
                data_obj.get("customer_phone").and_then(Value::as_str).unwrap_or("").into(),
                items_json.into(),
                (subtotal_paise as f64).into(),
                (total_paise as f64).into(),
                biz_date.into(),
                (now_ms as f64).into(),
            ])
            .map_err(|_| ApiError::Internal("ORD_BIND"))?
            .run()
            .await
            .map_err(|_| ApiError::Conflict("ORDER_INSERT_CONFLICT"))?;
        } else if col == Collection::Payments && m.op == SyncOp::Create {
            // Append-only payment; if order reaches paid, atomically issue GST `invoice_no` & `bills` row!
            let order_id = data_obj
                .get("order_id")
                .and_then(Value::as_str)
                .ok_or(ApiError::BadRequest("MISSING_ORDER_ID"))?;
            let method = data_obj
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("cash");
            let amount_paise = data_obj
                .get("amount_paise")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if amount_paise <= 0 {
                results.push(json!({ "idempotency_key": m.idempotency_key, "outcome": "rejected", "error_code": "INVALID_PAYMENT_AMOUNT" }));
                continue;
            }
            let (biz_date, fy) = ist_business_date_and_fy(now_s, 180);
            db.prepare(
                "INSERT INTO payments (id, outlet_id, order_id, kind, method, amount_paise, recorded_by_uid, business_date, version, updated_at) \
                 VALUES (?1, ?2, ?3, 'payment', ?4, ?5, ?6, ?7, 1, ?8)",
            )
            .bind(&[
                rec_id.clone().into(),
                m.outlet_id.clone().into(),
                order_id.into(),
                method.into(),
                (amount_paise as f64).into(),
                id.uid.clone().into(),
                biz_date.into(),
                (now_ms as f64).into(),
            ])
            .map_err(|_| ApiError::Internal("PAY_BIND"))?
            .run()
            .await
            .map_err(|_| ApiError::Internal("PAY_INSERT_FAIL"))?;

            if let Some(inv) = maybe_issue_bill_when_paid(db, &m.outlet_id, order_id, method, &id.uid, &fy, now_ms, now_s).await? {
                assigned_invoice_no = Some(inv);
            }
        } else if col == Collection::Orders && m.op == SyncOp::Update {
            // Update order state; trigger automatic Brevo bill email ONLY when paid AND delivered!
            let delivery_state = data_obj.get("delivery_state").and_then(Value::as_str);
            let kot_state = data_obj.get("kot_state").and_then(Value::as_str);
            if let Some(ds) = delivery_state {
                db.prepare(
                    "UPDATE orders SET delivery_state = ?1, delivered_at = CASE WHEN ?1 = 'delivered' THEN ?2 ELSE delivered_at END, version = version + 1, updated_at = ?2 \
                     WHERE id = ?3 AND outlet_id = ?4 AND version = ?5",
                )
                .bind(&[
                    ds.into(),
                    (now_ms as f64).into(),
                    rec_id.clone().into(),
                    m.outlet_id.clone().into(),
                    (m.expected_version.unwrap_or(1) as f64).into(),
                ])
                .map_err(|_| ApiError::Internal("ORD_UPD_BIND"))?
                .run()
                .await
                .map_err(|_| ApiError::Internal("ORD_UPD_FAIL"))?;
                if ds == "delivered" {
                    maybe_enqueue_paid_delivered_email(db, &m.outlet_id, &rec_id, now_s).await;
                }
            } else if let Some(ks) = kot_state {
                db.prepare(
                    "UPDATE orders SET kot_state = ?1, confirm_started = CASE WHEN ?1 IN ('preparing','ready','served') THEN 1 ELSE confirm_started END, version = version + 1, updated_at = ?2 \
                     WHERE id = ?3 AND outlet_id = ?4 AND version = ?5",
                )
                .bind(&[
                    ks.into(),
                    (now_ms as f64).into(),
                    rec_id.clone().into(),
                    m.outlet_id.clone().into(),
                    (m.expected_version.unwrap_or(1) as f64).into(),
                ])
                .map_err(|_| ApiError::Internal("ORD_KOT_BIND"))?
                .run()
                .await
                .map_err(|_| ApiError::Internal("ORD_KOT_FAIL"))?;
            }
        } else if col == Collection::AuditLog && m.op == SyncOp::Create {
            let aid = new_uuid_v7(now_ms as u64).map_err(ApiError::Internal)?;
            db.prepare(
                "INSERT INTO audit_log (id, outlet_id, actor_uid, actor_role, action, entity_type, entity_id, reason, version, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9)",
            )
            .bind(&[
                aid.into(),
                m.outlet_id.clone().into(),
                id.uid.clone().into(),
                role.as_str().into(),
                data_obj.get("action").and_then(Value::as_str).unwrap_or("sync").into(),
                data_obj.get("entity_type").and_then(Value::as_str).unwrap_or("unknown").into(),
                data_obj.get("entity_id").and_then(Value::as_str).unwrap_or("").into(),
                data_obj.get("reason").and_then(Value::as_str).unwrap_or("").into(),
                (now_ms as f64).into(),
            ])
            .map_err(|_| ApiError::Internal("AUD_BIND"))?
            .run()
            .await
            .map_err(|_| ApiError::Internal("AUD_FAIL"))?;
        } else if m.op == SyncOp::Delete {
            // Soft delete on mutable collections (never hard delete).
            let sql = format!(
                "UPDATE {} SET deleted_at = ?1, version = version + 1, updated_at = ?1 WHERE id = ?2 AND outlet_id = ?3 AND version = ?4",
                col.table_name()
            );
            db.prepare(&sql)
                .bind(&[
                    (now_ms as f64).into(),
                    rec_id.clone().into(),
                    m.outlet_id.clone().into(),
                    (m.expected_version.unwrap_or(1) as f64).into(),
                ])
                .map_err(|_| ApiError::Internal("DEL_BIND"))?
                .run()
                .await
                .map_err(|_| ApiError::Internal("DEL_FAIL"))?;
        }

        // Record changelog + append-only audit entry + idempotency key
        let op_str = match m.op {
            SyncOp::Create => "create",
            SyncOp::Update => "update",
            SyncOp::Delete => "delete",
        };
        #[derive(Deserialize)]
        struct SeqOut {
            seq: i64,
        }
        if let Ok(Some(sr)) = db
            .prepare(
                "INSERT INTO sync_changelog (outlet_id, collection, record_id, op, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5) RETURNING seq",
            )
            .bind(&[
                m.outlet_id.clone().into(),
                col.table_name().into(),
                rec_id.clone().into(),
                op_str.into(),
                (now_ms as f64).into(),
            ])
            .map_err(|_| ApiError::Internal("CHG_BIND"))?
            .first::<SeqOut>(None)
            .await
        {
            latest_cursor = latest_cursor.max(sr.seq);
        }

        let item_res = json!({
            "idempotency_key": m.idempotency_key,
            "outcome": "applied",
            "record_id": rec_id,
            "order_no": assigned_order_no,
            "invoice_no": assigned_invoice_no,
            "version": new_ver,
            "current": null,
            "error_code": null,
            "message": null
        });
        let req_hash = sha256_hex(m.data.to_string().as_bytes());
        let _ = db
            .prepare(
                "INSERT OR IGNORE INTO idempotency_keys (scope, idem_key, request_hash, response_json, created_at, expires_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .bind(&[
                scope.into(),
                m.idempotency_key.clone().into(),
                req_hash.into(),
                item_res.to_string().into(),
                (now_s as f64).into(),
                ((now_s + 86_400 * 7) as f64).into(),
            ])
            .map_err(|_| ApiError::Internal("IDEM_SAVE_BIND"))?
            .run()
            .await;

        touched.push((m.outlet_id.clone(), col.table_name().to_owned()));
        results.push(item_res);
    }

    // Group notifications per outlet_id and fan out via SyncHubDO (hibernation-safe)
    let mut by_outlet: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for (oid, col) in touched {
        let entry = by_outlet.entry(oid).or_default();
        if !entry.contains(&col) {
            entry.push(col);
        }
    }
    for (oid, cols) in by_outlet {
        notify_hub(env, &oid, &cols, latest_cursor).await;
    }

    json_ok(json!({ "results": results, "next_cursor": latest_cursor }), 200, cors)
        .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

/// Issues GST Rule 46 `invoice_no` and `bills` row strictly once `SUM(payments) >= total_paise`.
async fn maybe_issue_bill_when_paid(
    db: &D1Database,
    outlet_id: &str,
    order_id: &str,
    paid_method: &str,
    actor_uid: &str,
    fy_code: &str,
    now_ms: i64,
    now_s: i64,
) -> Result<Option<String>, ApiError> {
    #[derive(Deserialize)]
    struct OrdSnap {
        order_no: String,
        invoice_no: Option<String>,
        total_paise: i64,
        customer_uid: Option<String>,
        delivery_state: String,
    }
    let Some(ord) = db
        .prepare("SELECT order_no, invoice_no, total_paise, customer_uid, delivery_state FROM orders WHERE id = ?1 AND outlet_id = ?2")
        .bind(&[order_id.into(), outlet_id.into()])
        .map_err(|_| ApiError::Internal("BILL_ORD_BIND"))?
        .first::<OrdSnap>(None)
        .await
        .map_err(|_| ApiError::Internal("BILL_ORD_QUERY"))?
    else {
        return Ok(None);
    };
    if ord.invoice_no.is_some() {
        return Ok(ord.invoice_no);
    }

    #[derive(Deserialize)]
    struct PaidSum {
        paid: Option<i64>,
    }
    let paid_total = db
        .prepare("SELECT COALESCE(SUM(amount_paise), 0) AS paid FROM payments WHERE order_id = ?1 AND kind = 'payment'")
        .bind(&[order_id.into()])
        .map_err(|_| ApiError::Internal("PAY_SUM_BIND"))?
        .first::<PaidSum>(None)
        .await
        .map_err(|_| ApiError::Internal("PAY_SUM_QUERY"))?
        .and_then(|r| r.paid)
        .unwrap_or(0);

    if paid_total < ord.total_paise || ord.total_paise <= 0 {
        return Ok(None);
    }

    #[derive(Deserialize)]
    struct OutCode {
        code: String,
    }
    let code = db
        .prepare("SELECT code FROM outlets WHERE id = ?1")
        .bind(&[outlet_id.into()])
        .map_err(|_| ApiError::Internal("OUT_CODE_BIND"))?
        .first::<OutCode>(None)
        .await
        .map_err(|_| ApiError::Internal("OUT_CODE_QUERY"))?
        .map(|r| r.code)
        .unwrap_or_else(|| "OUT".to_owned());

    let serial = next_sequence(db, "invoice_sequences", outlet_id, fy_code).await?;
    let invoice_no = format_gst_invoice_no(&code, fy_code, serial);
    let bill_id = new_uuid_v7(now_ms as u64).map_err(ApiError::Internal)?;
    let snap_json = json!({
        "order_id": order_id,
        "order_no": ord.order_no,
        "invoice_no": invoice_no,
        "paid_method": paid_method,
        "total_paise": ord.total_paise,
        "issued_at": now_s
    })
    .to_string();

    db.prepare(
        "INSERT OR IGNORE INTO bills (id, order_id, outlet_id, customer_uid, order_no, invoice_no, status, paid_method, total_paise, bill_snapshot_json, issued_by_uid, issued_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'paid', ?7, ?8, ?9, ?10, ?11)",
    )
    .bind(&[
        bill_id.clone().into(),
        order_id.into(),
        outlet_id.into(),
        ord.customer_uid.unwrap_or_default().into(),
        ord.order_no.into(),
        invoice_no.clone().into(),
        paid_method.into(),
        (ord.total_paise as f64).into(),
        snap_json.into(),
        actor_uid.into(),
        (now_s as f64).into(),
    ])
    .map_err(|_| ApiError::Internal("BILL_INS_BIND"))?
    .run()
    .await
    .map_err(|_| ApiError::Internal("BILL_INS_FAIL"))?;

    db.prepare(
        "UPDATE orders SET invoice_no = ?1, billing_state = 'paid', paid_paise = ?2, paid_method = ?3, paid_at = ?4, paid_by_uid = ?5, bill_id = ?6, bill_issued_at = ?4, version = version + 1, updated_at = ?7 WHERE id = ?8",
    )
    .bind(&[
        invoice_no.clone().into(),
        (paid_total as f64).into(),
        paid_method.into(),
        (now_s as f64).into(),
        actor_uid.into(),
        bill_id.into(),
        (now_ms as f64).into(),
        order_id.into(),
    ])
    .map_err(|_| ApiError::Internal("ORD_PAID_BIND"))?
    .run()
    .await
    .map_err(|_| ApiError::Internal("ORD_PAID_FAIL"))?;

    if ord.delivery_state == "delivered" {
        maybe_enqueue_paid_delivered_email(db, outlet_id, order_id, now_s).await;
    }
    Ok(Some(invoice_no))
}

/// Atomic single automatic thank-you PDF bill email per order cycle (CWC `6099207`).
async fn maybe_enqueue_paid_delivered_email(
    db: &D1Database,
    outlet_id: &str,
    order_id: &str,
    now_s: i64,
) {
    #[derive(Deserialize)]
    struct Row {
        order_no: String,
        invoice_no: Option<String>,
        bill_id: Option<String>,
        customer_uid: Option<String>,
        customer_name: String,
        customer_email: Option<String>,
        billing_state: String,
        delivery_state: String,
        payment_cycle: i64,
        paid_method: Option<String>,
        total_paise: i64,
    }
    let Ok(stmt) = db
        .prepare(
            "SELECT order_no, invoice_no, bill_id, customer_uid, customer_name, customer_email, billing_state, delivery_state, payment_cycle, paid_method, total_paise \
             FROM orders WHERE id = ?1 AND outlet_id = ?2",
        )
        .bind(&[order_id.into(), outlet_id.into()])
    else {
        return;
    };
    let Ok(Some(r)) = stmt.first::<Row>(None).await else {
        return;
    };
    if !should_enqueue_auto_bill_email(&r.billing_state, &r.delivery_state, r.customer_email.as_deref()) {
        return;
    }
    let Some(inv) = r.invoice_no else { return };
    let Some(email) = r.customer_email else { return };
    let outlet_name = "BHOJANTRA Outlet";
    let params = build_brevo_params(
        &r.order_no,
        &inv,
        &r.customer_name,
        outlet_name,
        r.total_paise,
        r.paid_method.as_deref().unwrap_or("Paid"),
    );
    let html = render_fallback_html(&params);
    let params_json = serde_json::to_string(&params).unwrap_or_else(|_| "{}".to_owned());
    let idem_key = auto_thank_you_idempotency_key(order_id, r.payment_cycle);
    let Ok(job_id) = new_uuid_v7((now_s * 1000) as u64) else { return };

    // Exact CWC 6099207 atomic deduplication: at most ONE automatic order_paid email per cycle!
    if let Ok(stmt) = db
        .prepare(
            "INSERT OR IGNORE INTO email_jobs \
             (id, idempotency_key, outlet_id, order_id, bill_id, customer_uid, to_email, email_kind, payment_cycle, subject, html_body, template_params_json, attach_pdf_bill, status, next_attempt_at, created_at) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, 'order_paid', ?8, ?9, ?10, ?11, 1, 'queued', ?12, ?12 \
             WHERE NOT EXISTS ( \
               SELECT 1 FROM email_jobs \
               WHERE order_id = ?4 AND email_kind = 'order_paid' \
                 AND payment_cycle = ?8 AND idempotency_key NOT LIKE 'resend:%' \
             )",
        )
        .bind(&[
            job_id.into(),
            idem_key.into(),
            outlet_id.into(),
            order_id.into(),
            r.bill_id.unwrap_or_default().into(),
            r.customer_uid.unwrap_or_default().into(),
            email.into(),
            (r.payment_cycle as f64).into(),
            format!("Your Paid Bill {inv}").into(),
            html.into(),
            params_json.into(),
            (now_s as f64).into(),
        ])
    {
        let _ = stmt.run().await;
    }
}

// ── WebSocket Tickets & Hibernation Upgrade ──────────────────────────────────

async fn handle_ws_ticket(
    req: &mut Request,
    env: &Env,
    db: &D1Database,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let id = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
    let role = id.role.ok_or(ApiError::Forbidden("NO_ROLE"))?;
    let body: Value = serde_json::from_slice(&read_bounded_bytes(req, 4096).await?)
        .map_err(|_| ApiError::BadRequest("INVALID_JSON"))?;
    let outlet_id = body
        .get("outlet_id")
        .and_then(Value::as_str)
        .ok_or(ApiError::BadRequest("OUTLET_REQUIRED"))?;
    if !can_access_outlet(&id, outlet_id) {
        return Err(ApiError::Forbidden("OUTLET_ACCESS_DENIED"));
    }
    let raw = random_bytes_32().map_err(ApiError::Internal)?;
    let ticket = encode_opaque_token(&raw);
    let ticket_hash = sha256_hex(ticket.as_bytes());
    let now_s = now_unix_secs();
    let outlets_json = serde_json::to_string(&id.outlets).unwrap_or_else(|_| "[]".to_owned());

    db.prepare(
        "INSERT INTO ws_tickets (ticket_sha256, uid, role, outlets_json, outlet_id, issued_iat, expires_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )
    .bind(&[
        ticket_hash.into(),
        id.uid.into(),
        role.as_str().into(),
        outlets_json.into(),
        outlet_id.into(),
        (id.iat as f64).into(),
        ((now_s + WS_TICKET_TTL_SECS) as f64).into(),
    ])
    .map_err(|_| ApiError::Internal("WS_TKT_BIND"))?
    .run()
    .await
    .map_err(|_| ApiError::Internal("WS_TKT_SAVE"))?;

    json_ok(
        json!({
            "ticket": ticket,
            "expires_in_secs": WS_TICKET_TTL_SECS,
            "ws_url": format!("/v1/ws?outlet_id={outlet_id}&ticket={ticket}")
        }),
        200,
        cors,
    )
    .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

async fn handle_ws_upgrade(req: &Request, env: &Env, db: &D1Database) -> Result<Response, ApiError> {
    let ticket = query_param(req, "ticket").ok_or(ApiError::Unauthorized("MISSING_WS_TICKET"))?;
    let outlet_id = query_param(req, "outlet_id").ok_or(ApiError::BadRequest("MISSING_OUTLET_ID"))?;
    if !is_valid_opaque_token(&ticket) {
        return Err(ApiError::Unauthorized("INVALID_WS_TICKET"));
    }
    let hash = sha256_hex(ticket.as_bytes());
    let now_s = now_unix_secs();
    #[derive(Deserialize)]
    struct TktRow {
        uid: String,
        role: String,
        outlets_json: String,
        outlet_id: String,
        expires_at: i64,
        consumed_at: Option<i64>,
    }
    let row = db
        .prepare(
            "SELECT uid, role, outlets_json, outlet_id, expires_at, consumed_at \
             FROM ws_tickets WHERE ticket_sha256 = ?1",
        )
        .bind(&[hash.clone().into()])
        .map_err(|_| ApiError::Internal("WS_LOOKUP_BIND"))?
        .first::<TktRow>(None)
        .await
        .map_err(|_| ApiError::Internal("WS_LOOKUP_FAIL"))?
        .ok_or(ApiError::Unauthorized("WS_TICKET_INVALID"))?;
    if row.consumed_at.is_some() || now_s > row.expires_at || row.outlet_id != outlet_id {
        return Err(ApiError::Unauthorized("WS_TICKET_EXPIRED_OR_USED"));
    }
    db.prepare("UPDATE ws_tickets SET consumed_at = ?1 WHERE ticket_sha256 = ?2 AND consumed_at IS NULL")
        .bind(&[(now_s as f64).into(), hash.into()])
        .map_err(|_| ApiError::Internal("WS_CONSUME_BIND"))?
        .run()
        .await
        .map_err(|_| ApiError::Internal("WS_CONSUME_FAIL"))?;

    let ns = env.durable_object("SYNC_HUB").map_err(|_| ApiError::Internal("DO_MISSING"))?;
    let stub = ns.get_by_name(&outlet_id).map_err(|_| ApiError::Internal("DO_STUB"))?;
    let headers = Headers::new();
    let _ = headers.set("Upgrade", "websocket");
    let _ = headers.set("x-sync-uid", &row.uid);
    let _ = headers.set("x-sync-role", &row.role);
    let _ = headers.set("x-sync-outlets", &row.outlets_json);
    let _ = headers.set("x-sync-outlet", &row.outlet_id);
    let mut init = RequestInit::new();
    init.with_method(Method::Get).with_headers(headers);
    let do_req = Request::new_with_init("https://do/ws", &init)
        .map_err(|_| ApiError::Internal("DO_REQ"))?;
    stub.fetch_with_request(do_req)
        .await
        .map_err(|_| ApiError::Internal("DO_UPGRADE_FAIL"))
}

// ── Hash-Only 256-bit Outlet & Table QR Tokens ───────────────────────────────

async fn handle_create_qr_token(
    req: &mut Request,
    env: &Env,
    db: &D1Database,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let id = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
    let role = id.role.ok_or(ApiError::Forbidden("NO_ROLE"))?;
    if !matches!(role, Role::Founder | Role::Owner | Role::Admin | Role::Manager) {
        return Err(ApiError::Forbidden("QR_MANAGE_DENIED"));
    }
    let body: Value = serde_json::from_slice(&read_bounded_bytes(req, 4096).await?)
        .map_err(|_| ApiError::BadRequest("INVALID_JSON"))?;
    let outlet_id = body
        .get("outlet_id")
        .and_then(Value::as_str)
        .ok_or(ApiError::BadRequest("OUTLET_REQUIRED"))?;
    if !can_access_outlet(&id, outlet_id) {
        return Err(ApiError::Forbidden("OUTLET_ACCESS_DENIED"));
    }
    let table_id = body.get("table_id").and_then(Value::as_str).filter(|s| !s.is_empty());
    let scope = if table_id.is_some() { "table" } else { "outlet" };
    let raw = random_bytes_32().map_err(ApiError::Internal)?;
    let token = encode_opaque_token(&raw);
    let hash = sha256_hex(token.as_bytes());
    let prefix = token_prefix(&token);
    let now_s = now_unix_secs();
    let rec_id = new_uuid_v7(now_unix_millis() as u64).map_err(ApiError::Internal)?;

    if scope == "outlet" {
        let _ = db
            .prepare("UPDATE outlet_qr_tokens SET status = 'revoked', revoked_by_uid = ?1, revoked_at = ?2 WHERE outlet_id = ?3 AND scope = 'outlet' AND status = 'active'")
            .bind(&[id.uid.clone().into(), (now_s as f64).into(), outlet_id.into()])
            .map_err(|_| ApiError::Internal("QR_ROTATE_BIND"))?
            .run()
            .await;
    }

    db.prepare(
        "INSERT INTO outlet_qr_tokens (id, outlet_id, table_id, scope, token_prefix, token_sha256, status, created_by_uid, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'active', ?7, ?8)",
    )
    .bind(&[
        rec_id.clone().into(),
        outlet_id.into(),
        table_id.unwrap_or("").into(),
        scope.into(),
        prefix.clone().into(),
        hash.into(),
        id.uid.into(),
        (now_s as f64).into(),
    ])
    .map_err(|_| ApiError::Internal("QR_INS_BIND"))?
    .run()
    .await
    .map_err(|_| ApiError::Internal("QR_INS_FAIL"))?;

    // Raw 256-bit token is returned ONCE here and NEVER stored in plaintext in D1.
    json_ok(
        json!({ "id": rec_id, "scope": scope, "token_prefix": prefix, "token": token }),
        201,
        cors,
    )
    .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

async fn handle_revoke_qr_token(
    req: &Request,
    env: &Env,
    db: &D1Database,
    token_id: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let id = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
    let role = id.role.ok_or(ApiError::Forbidden("NO_ROLE"))?;
    if !matches!(role, Role::Founder | Role::Owner | Role::Admin | Role::Manager) {
        return Err(ApiError::Forbidden("QR_MANAGE_DENIED"));
    }
    let now_s = now_unix_secs();
    db.prepare("UPDATE outlet_qr_tokens SET status = 'revoked', revoked_by_uid = ?1, revoked_at = ?2 WHERE id = ?3")
        .bind(&[id.uid.into(), (now_s as f64).into(), token_id.into()])
        .map_err(|_| ApiError::Internal("QR_REV_BIND"))?
        .run()
        .await
        .map_err(|_| ApiError::Internal("QR_REV_FAIL"))?;
    json_ok(json!({ "ok": true, "id": token_id, "status": "revoked" }), 200, cors)
        .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

// ── Public Menu, Strict Authenticated Website Orders & Status-Only Tracking ──

async fn handle_public_outlet_menu(
    db: &D1Database,
    outlet_id: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let items: Vec<Value> = db
        .prepare(
            "SELECT id, sku, name, category, description, price_paise, tax_bps, tax_inclusive, is_veg, is_bar_type, offer_label, modifiers_json \
             FROM menu WHERE outlet_id = ?1 AND available = 1 AND deleted_at IS NULL ORDER BY sort_order ASC, name ASC",
        )
        .bind(&[outlet_id.into()])
        .map_err(|_| ApiError::Internal("MENU_BIND"))?
        .all()
        .await
        .map_err(|_| ApiError::Internal("MENU_QUERY"))?
        .results()
        .map_err(|_| ApiError::Internal("MENU_DECODE"))?;
    json_ok(json!({ "outlet_id": outlet_id, "items": items }), 200, cors)
        .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

async fn resolve_qr_token(db: &D1Database, raw_token: &str) -> Result<(String, Option<String>), ApiError> {
    if !is_valid_opaque_token(raw_token) {
        return Err(ApiError::NotFound("QR_INVALID"));
    }
    let hash = sha256_hex(raw_token.as_bytes());
    #[derive(Deserialize)]
    struct QrRow {
        outlet_id: String,
        table_id: Option<String>,
        status: String,
        expires_at: Option<i64>,
    }
    let row = db
        .prepare("SELECT outlet_id, table_id, status, expires_at FROM outlet_qr_tokens WHERE token_sha256 = ?1")
        .bind(&[hash.into()])
        .map_err(|_| ApiError::Internal("QR_BIND"))?
        .first::<QrRow>(None)
        .await
        .map_err(|_| ApiError::Internal("QR_QUERY"))?
        .ok_or(ApiError::NotFound("QR_NOT_FOUND"))?;
    if row.status != "active" {
        return Err(ApiError::Gone("QR_TOKEN_REVOKED"));
    }
    if let Some(exp) = row.expires_at {
        if now_unix_secs() > exp {
            return Err(ApiError::Gone("QR_TOKEN_EXPIRED"));
        }
    }
    let tbl = row.table_id.filter(|s| !s.is_empty());
    Ok((row.outlet_id, tbl))
}

async fn handle_public_qr_menu(
    db: &D1Database,
    raw_token: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let (outlet_id, _table_id) = resolve_qr_token(db, raw_token).await?;
    handle_public_outlet_menu(db, &outlet_id, cors).await
}

#[derive(Deserialize)]
struct PublicOrderItemIn {
    menu_id: String,
    qty: i64,
}

#[derive(Deserialize)]
struct PublicOrderIn {
    items: Vec<PublicOrderItemIn>,
    mobile: String,
    #[serde(default)]
    customer_name: String,
    #[serde(default)]
    order_type: Option<String>,
    #[serde(default)]
    delivery_address: Option<String>,
    #[serde(default)]
    note: String,
    turnstile_token: String,
    #[serde(default)]
    lat: Option<f64>,
    #[serde(default)]
    lng: Option<f64>,
    #[serde(default)]
    accuracy_m: Option<f64>,
}

async fn handle_public_order(
    req: &mut Request,
    env: &Env,
    db: &D1Database,
    outlet_opt: Option<&str>,
    qr_token_opt: Option<&str>,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    // 1. NO anonymous orders: require verified Google Sign-In Firebase ID token!
    let customer = authenticate_request(env, db, auth_hdr(req).as_deref(), true).await?;

    // 2. Rate limiting + required Idempotency-Key
    let ip = client_ip(req);
    check_rate_limit(
        env,
        "PUBLIC_ORDER_LIMITER",
        &format!("{}:{}", customer.uid, ip.as_deref().unwrap_or("noip")),
    )
    .await?;
    let idem_key = req
        .headers()
        .get("idempotency-key")
        .ok()
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .ok_or(ApiError::BadRequest("IDEMPOTENCY_KEY_REQUIRED"))?;

    // 3. Resolve outlet (either direct or hash-only QR token)
    let (outlet_id, table_id) = match qr_token_opt {
        Some(t) => resolve_qr_token(db, t).await?,
        None => (outlet_opt.ok_or(ApiError::BadRequest("OUTLET_REQUIRED"))?.to_owned(), None),
    };

    let scope = format!("pub_order:{}", customer.uid);
    #[derive(Deserialize)]
    struct IdemHit {
        response_json: String,
    }
    if let Ok(Some(hit)) = db
        .prepare("SELECT response_json FROM idempotency_keys WHERE scope = ?1 AND idem_key = ?2")
        .bind(&[scope.clone().into(), idem_key.clone().into()])
        .map_err(|_| ApiError::Internal("IDEM_BIND"))?
        .first::<IdemHit>(None)
        .await
    {
        if let Ok(v) = serde_json::from_str::<Value>(&hit.response_json) {
            return json_ok(v, 200, cors).map_err(|_| ApiError::Internal("RESP_ERROR"));
        }
    }

    // 4. Parse body (client prices/taxes/totals are NOT even accepted in DTO!)
    let raw = read_bounded_bytes(req, MAX_PUBLIC_ORDER_BODY_BYTES).await?;
    let body: PublicOrderIn =
        serde_json::from_slice(&raw).map_err(|_| ApiError::BadRequest("INVALID_ORDER_JSON"))?;

    // 5. Require 10-digit Indian mobile
    let mobile = normalize_indian_mobile_10(&body.mobile).map_err(ApiError::BadRequest)?;

    // 6. Fail-closed Cloudflare Turnstile siteverify
    verify_turnstile(env, &body.turnstile_token, "order", ip.as_deref()).await?;

    // 7. Load outlet config & enforce server-side circle or polygon geofence
    #[derive(Deserialize)]
    struct OutletRow {
        code: String,
        gst_enabled: i64,
        inter_state_igst: i64,
        geofence_configured: i64,
        geofence_mode: String,
        geo_lat: Option<f64>,
        geo_lng: Option<f64>,
        geofence_radius_m: f64,
        geofence_polygon_json: Option<String>,
        max_gps_accuracy_m: f64,
        day_cutoff_minutes: i64,
    }
    let outlet = db
        .prepare(
            "SELECT code, gst_enabled, inter_state_igst, geofence_configured, geofence_mode, geo_lat, geo_lng, geofence_radius_m, geofence_polygon_json, max_gps_accuracy_m, day_cutoff_minutes \
             FROM outlets WHERE id = ?1 AND is_active = 1 AND deleted_at IS NULL",
        )
        .bind(&[outlet_id.clone().into()])
        .map_err(|_| ApiError::Internal("OUTLET_BIND"))?
        .first::<OutletRow>(None)
        .await
        .map_err(|_| ApiError::Internal("OUTLET_QUERY"))?
        .ok_or(ApiError::NotFound("OUTLET_NOT_FOUND"))?;

    let gf = OutletGeofence {
        configured: outlet.geofence_configured != 0,
        mode: outlet.geofence_mode,
        lat: outlet.geo_lat,
        lng: outlet.geo_lng,
        radius_m: outlet.geofence_radius_m,
        polygon_json: outlet.geofence_polygon_json,
        max_accuracy_m: outlet.max_gps_accuracy_m,
    };
    verify_order_geofence(&gf, body.lat, body.lng, body.accuracy_m)
        .map_err(ApiError::Forbidden)?;

    // 8. Authoritative price & availability lookup from D1 `menu`
    #[derive(Deserialize)]
    struct MenuRow {
        id: String,
        sku: String,
        name: String,
        price_paise: i64,
        tax_bps: i64,
        tax_inclusive: i64,
        available: i64,
    }
    let mut pricing_inputs = Vec::with_capacity(body.items.len());
    for req_item in &body.items {
        let mr = db
            .prepare(
                "SELECT id, sku, name, price_paise, tax_bps, tax_inclusive, available \
                 FROM menu WHERE id = ?1 AND outlet_id = ?2 AND deleted_at IS NULL",
            )
            .bind(&[req_item.menu_id.clone().into(), outlet_id.clone().into()])
            .map_err(|_| ApiError::Internal("MENU_ITEM_BIND"))?
            .first::<MenuRow>(None)
            .await
            .map_err(|_| ApiError::Internal("MENU_ITEM_QUERY"))?
            .ok_or(ApiError::BadRequest("MENU_ITEM_NOT_FOUND"))?;
        if mr.available == 0 {
            return Err(ApiError::Conflict("MENU_ITEM_UNAVAILABLE"));
        }
        pricing_inputs.push((
            mr.id,
            mr.sku,
            mr.name,
            req_item.qty,
            mr.price_paise,
            mr.tax_bps,
            mr.tax_inclusive != 0,
        ));
    }

    let quote = quote_lines_paise(&pricing_inputs, outlet.gst_enabled != 0, outlet.inter_state_igst != 0)
        .map_err(ApiError::BadRequest)?;

    // 9. Assign `order_no` immediately; leave `invoice_no` NULL until paid!
    let now_ms = now_unix_millis();
    let now_s = now_unix_secs();
    let (biz_date, fy) = ist_business_date_and_fy(now_s, outlet.day_cutoff_minutes);
    let serial = next_sequence(db, "order_sequences", &outlet_id, &fy).await?;
    let order_no = format_order_no(&outlet.code, &fy, serial);
    let order_id = new_uuid_v7(now_ms as u64).map_err(ApiError::Internal)?;
    let items_json = serde_json::to_string(&quote.lines).unwrap_or_else(|_| "[]".to_owned());
    let source = if qr_token_opt.is_some() { "qr" } else { "website" };
    let order_type = body.order_type.as_deref().unwrap_or("takeaway");

    db.prepare(
        "INSERT INTO orders \
         (id, outlet_id, order_no, invoice_no, table_id, source, order_type, customer_uid, customer_name, customer_email, customer_phone, delivery_address, items_json, subtotal_paise, discount_paise, taxable_paise, cgst_paise, sgst_paise, igst_paise, tax_paise, total_paise, acceptance_state, kot_state, billing_state, delivery_state, note_for_chef, business_date, version, updated_at) \
         VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 0, ?14, ?15, ?16, ?17, ?18, ?19, 'pending', 'not_sent', 'unpaid', 'pending', ?20, ?21, 1, ?22)",
    )
    .bind(&[
        order_id.clone().into(),
        outlet_id.clone().into(),
        order_no.clone().into(),
        table_id.unwrap_or_default().into(),
        source.into(),
        order_type.into(),
        customer.uid.clone().into(),
        body.customer_name.trim().into(),
        customer.email.clone().unwrap_or_default().into(),
        mobile.into(),
        body.delivery_address.clone().unwrap_or_default().into(),
        items_json.into(),
        (quote.subtotal_paise as f64).into(),
        (quote.taxable_paise as f64).into(),
        (quote.cgst_paise as f64).into(),
        (quote.sgst_paise as f64).into(),
        (quote.igst_paise as f64).into(),
        (quote.tax_paise as f64).into(),
        (quote.total_paise as f64).into(),
        body.note.trim().into(),
        biz_date.into(),
        (now_ms as f64).into(),
    ])
    .map_err(|_| ApiError::Internal("PUB_ORD_BIND"))?
    .run()
    .await
    .map_err(|_| ApiError::Internal("PUB_ORD_INSERT"))?;

    // Store SHA-256 hash of 256-bit unguessable status token
    let raw_tok = random_bytes_32().map_err(ApiError::Internal)?;
    let order_token = encode_opaque_token(&raw_tok);
    let token_hash = sha256_hex(order_token.as_bytes());
    db.prepare(
        "INSERT INTO public_order_tokens (token_sha256, order_id, outlet_id, expires_at, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(&[
        token_hash.into(),
        order_id.clone().into(),
        outlet_id.clone().into(),
        ((now_s + 86_400 * 7) as f64).into(),
        (now_s as f64).into(),
    ])
    .map_err(|_| ApiError::Internal("TOK_BIND"))?
    .run()
    .await
    .map_err(|_| ApiError::Internal("TOK_INSERT"))?;

    #[derive(Deserialize)]
    struct SeqOut {
        seq: i64,
    }
    let cursor = db
        .prepare("INSERT INTO sync_changelog (outlet_id, collection, record_id, op, updated_at) VALUES (?1, 'orders', ?2, 'create', ?3) RETURNING seq")
        .bind(&[outlet_id.clone().into(), order_id.clone().into(), (now_ms as f64).into()])
        .map_err(|_| ApiError::Internal("CHG_BIND"))?
        .first::<SeqOut>(None)
        .await
        .ok()
        .flatten()
        .map(|s| s.seq)
        .unwrap_or(0);

    notify_hub(env, &outlet_id, &["orders".to_owned()], cursor).await;

    let resp = json!({
        "order_id": order_id,
        "order_no": order_no,
        "status": "pending",
        "billing_state": "unpaid",
        "subtotal_paise": quote.subtotal_paise,
        "tax_paise": quote.tax_paise,
        "total_paise": quote.total_paise,
        "order_token": order_token
    });
    let _ = db
        .prepare(
            "INSERT OR IGNORE INTO idempotency_keys (scope, idem_key, request_hash, response_json, created_at, expires_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .bind(&[
            scope.into(),
            idem_key.into(),
            sha256_hex(&raw).into(),
            resp.to_string().into(),
            (now_s as f64).into(),
            ((now_s + 86_400 * 7) as f64).into(),
        ])
        .map_err(|_| ApiError::Internal("IDEM_SAVE_BIND"))?
        .run()
        .await;

    json_ok(resp, 201, cors).map_err(|_| ApiError::Internal("RESP_ERROR"))
}

async fn handle_public_order_status(
    req: &Request,
    env: &Env,
    db: &D1Database,
    raw_token: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    check_rate_limit(
        env,
        "PUBLIC_STATUS_LIMITER",
        client_ip(req).as_deref().unwrap_or("anon"),
    )
    .await?;
    if !is_valid_opaque_token(raw_token) {
        return Err(ApiError::NotFound("ORDER_TOKEN_NOT_FOUND"));
    }
    let hash = sha256_hex(raw_token.as_bytes());
    #[derive(Deserialize)]
    struct StatusRow {
        order_no: String,
        acceptance_state: String,
        kot_state: String,
        billing_state: String,
        delivery_state: String,
        updated_at: i64,
        expires_at: i64,
    }
    let row = db
        .prepare(
            "SELECT o.order_no, o.acceptance_state, o.kot_state, o.billing_state, o.delivery_state, o.updated_at, t.expires_at \
             FROM public_order_tokens t JOIN orders o ON o.id = t.order_id WHERE t.token_sha256 = ?1",
        )
        .bind(&[hash.into()])
        .map_err(|_| ApiError::Internal("STAT_BIND"))?
        .first::<StatusRow>(None)
        .await
        .map_err(|_| ApiError::Internal("STAT_QUERY"))?
        .ok_or(ApiError::NotFound("ORDER_TOKEN_NOT_FOUND"))?;
    if now_unix_secs() > row.expires_at {
        return Err(ApiError::Gone("ORDER_TOKEN_EXPIRED"));
    }
    // Strictly STATUS ONLY (zero name, phone, email, address, or items).
    json_ok(
        json!({
            "order_no": row.order_no,
            "acceptance_state": row.acceptance_state,
            "kot_state": row.kot_state,
            "billing_state": row.billing_state,
            "delivery_state": row.delivery_state,
            "updated_at": row.updated_at
        }),
        200,
        cors,
    )
    .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

// ── Customer Self-Only History & Paid Bills ──────────────────────────────────

async fn handle_customer_orders(
    req: &Request,
    env: &Env,
    db: &D1Database,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let customer = authenticate_request(env, db, auth_hdr(req).as_deref(), true).await?;
    let rows: Vec<Value> = db
        .prepare(
            "SELECT id, outlet_id, order_no, invoice_no, order_type, items_json, total_paise, acceptance_state, kot_state, billing_state, delivery_state, bill_issued_at, updated_at \
             FROM orders WHERE customer_uid = ?1 AND deleted_at IS NULL ORDER BY updated_at DESC LIMIT 100",
        )
        .bind(&[customer.uid.into()])
        .map_err(|_| ApiError::Internal("CUST_ORD_BIND"))?
        .all()
        .await
        .map_err(|_| ApiError::Internal("CUST_ORD_QUERY"))?
        .results()
        .map_err(|_| ApiError::Internal("CUST_ORD_DECODE"))?;
    json_ok(json!({ "orders": rows }), 200, cors)
        .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

async fn handle_customer_order_detail(
    req: &Request,
    env: &Env,
    db: &D1Database,
    order_id: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let customer = authenticate_request(env, db, auth_hdr(req).as_deref(), true).await?;
    // Strictly returns 404 for another customer's order (zero existence oracle).
    let row: Option<Value> = db
        .prepare(
            "SELECT id, outlet_id, order_no, invoice_no, order_type, items_json, subtotal_paise, tax_paise, total_paise, acceptance_state, kot_state, billing_state, delivery_state, bill_issued_at, updated_at \
             FROM orders WHERE id = ?1 AND customer_uid = ?2 AND deleted_at IS NULL",
        )
        .bind(&[order_id.into(), customer.uid.into()])
        .map_err(|_| ApiError::Internal("CUST_DET_BIND"))?
        .first(None)
        .await
        .map_err(|_| ApiError::Internal("CUST_DET_QUERY"))?;
    let val = row.ok_or(ApiError::NotFound("ORDER_NOT_FOUND"))?;
    json_ok(val, 200, cors).map_err(|_| ApiError::Internal("RESP_ERROR"))
}

async fn handle_customer_bill(
    req: &Request,
    env: &Env,
    db: &D1Database,
    order_id: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let customer = authenticate_request(env, db, auth_hdr(req).as_deref(), true).await?;
    let row: Option<Value> = db
        .prepare(
            "SELECT id, order_id, order_no, invoice_no, status, paid_method, total_paise, bill_snapshot_json, issued_at \
             FROM bills WHERE order_id = ?1 AND customer_uid = ?2 AND status = 'paid'",
        )
        .bind(&[order_id.into(), customer.uid.into()])
        .map_err(|_| ApiError::Internal("CUST_BILL_BIND"))?
        .first(None)
        .await
        .map_err(|_| ApiError::Internal("CUST_BILL_QUERY"))?;
    let val = row.ok_or(ApiError::NotFound("BILL_NOT_AVAILABLE"))?;
    json_ok(val, 200, cors).map_err(|_| ApiError::Internal("RESP_ERROR"))
}

// ── Private R2 Proxy & Signed Downloads ──────────────────────────────────────

fn split_outlet_and_key(rest: &str) -> Result<(String, String), ApiError> {
    let (oid, key_raw) = rest.split_once('/').ok_or(ApiError::BadRequest("INVALID_FILE_PATH"))?;
    let clean_key = validate_r2_key(key_raw).map_err(ApiError::BadRequest)?;
    Ok((oid.to_owned(), format!("{oid}/{clean_key}")))
}

async fn handle_put_file(
    req: &mut Request,
    env: &Env,
    db: &D1Database,
    rest: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let id = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
    let (outlet_id, full_key) = split_outlet_and_key(rest)?;
    if !can_access_outlet(&id, &outlet_id) {
        return Err(ApiError::Forbidden("OUTLET_ACCESS_DENIED"));
    }
    let content_type = req
        .headers()
        .get("content-type")
        .ok()
        .flatten()
        .unwrap_or_default();
    if !is_allowed_upload_mime(&content_type) {
        return Err(ApiError::BadRequest("UNSUPPORTED_FILE_MIME"));
    }
    let bytes = read_bounded_bytes(req, MAX_UPLOAD_BYTES).await?;
    let bucket = env.bucket("FILES").map_err(|_| ApiError::Internal("R2_MISSING"))?;
    bucket
        .put(&full_key, bytes)
        .execute()
        .await
        .map_err(|_| ApiError::Internal("R2_PUT_FAIL"))?;
    json_ok(json!({ "ok": true, "key": full_key }), 201, cors)
        .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

async fn handle_sign_file(
    req: &Request,
    env: &Env,
    db: &D1Database,
    rest: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let id = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
    let (outlet_id, full_key) = split_outlet_and_key(rest)?;
    if !can_access_outlet(&id, &outlet_id) {
        return Err(ApiError::Forbidden("OUTLET_ACCESS_DENIED"));
    }
    let key = secret(env, "R2_SIGNING_KEY")?;
    let exp = now_unix_secs() + R2_SIGNED_URL_TTL_SECS;
    let sig = sign_r2_download(&key, &full_key, exp).map_err(ApiError::Internal)?;
    json_ok(
        json!({ "url": format!("/v1/files/{full_key}?exp={exp}&sig={sig}"), "expires_at": exp }),
        200,
        cors,
    )
    .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

async fn handle_get_file(
    req: &Request,
    env: &Env,
    db: &D1Database,
    rest: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let (outlet_id, full_key) = split_outlet_and_key(rest)?;
    let sig_ok = match (query_param(req, "exp"), query_param(req, "sig")) {
        (Some(exp_s), Some(sig)) => {
            let exp = exp_s.parse::<i64>().unwrap_or(0);
            let key = secret(env, "R2_SIGNING_KEY")?;
            verify_r2_download(&key, &full_key, exp, now_unix_secs(), &sig)
        }
        _ => {
            let id = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
            can_access_outlet(&id, &outlet_id)
        }
    };
    if !sig_ok {
        return Err(ApiError::Forbidden("FILE_ACCESS_DENIED"));
    }
    let bucket = env.bucket("FILES").map_err(|_| ApiError::Internal("R2_MISSING"))?;
    let obj = bucket
        .get(&full_key)
        .execute()
        .await
        .map_err(|_| ApiError::Internal("R2_GET_FAIL"))?
        .ok_or(ApiError::NotFound("FILE_NOT_FOUND"))?;
    let body = obj
        .body()
        .ok_or(ApiError::NotFound("FILE_EMPTY"))?
        .bytes()
        .await
        .map_err(|_| ApiError::Internal("R2_READ_FAIL"))?;
    let mut resp = Response::from_bytes(body).map_err(|_| ApiError::Internal("RESP_ERROR"))?;
    apply_cors(&mut resp, cors);
    Ok(resp)
}

// ── Admin Security Endpoints (Firebase Auth FIRST -> Cache -> DO Kick) ──────

async fn handle_admin_set_role(
    req: &mut Request,
    env: &Env,
    db: &D1Database,
    uid: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let actor = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
    let actor_role = actor.role.ok_or(ApiError::Forbidden("NO_ROLE"))?;
    if !matches!(actor_role, Role::Founder | Role::Owner | Role::Admin) {
        return Err(ApiError::Forbidden("ADMIN_REQUIRED"));
    }
    let body: Value = serde_json::from_slice(&read_bounded_bytes(req, 4096).await?)
        .map_err(|_| ApiError::BadRequest("INVALID_JSON"))?;
    let target_role = body
        .get("role")
        .and_then(Value::as_str)
        .and_then(Role::parse_claim)
        .ok_or(ApiError::BadRequest("INVALID_ROLE"))?;
    // Admin cannot grant Founder, Owner, or Admin.
    if actor_role == Role::Admin && matches!(target_role, Role::Founder | Role::Owner | Role::Admin) {
        return Err(ApiError::Forbidden("PRIVILEGE_ESCALATION_BLOCKED"));
    }
    let outlets: Vec<String> = body
        .get("outlets")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let snap = firebase_update_user_security(
        env,
        db,
        uid,
        None,
        Some(target_role),
        Some(&outlets),
        true,
    )
    .await?;
    for oid in &outlets {
        kick_hub_uid(env, oid, uid).await;
    }
    json_ok(json!({ "ok": true, "user": snap }), 200, cors)
        .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

async fn handle_admin_revoke_user(
    req: &mut Request,
    env: &Env,
    db: &D1Database,
    uid: &str,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let actor = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
    let actor_role = actor.role.ok_or(ApiError::Forbidden("NO_ROLE"))?;
    if !matches!(actor_role, Role::Founder | Role::Owner | Role::Admin) {
        return Err(ApiError::Forbidden("ADMIN_REQUIRED"));
    }
    let body: Value = serde_json::from_slice(&read_bounded_bytes(req, 4096).await?)
        .unwrap_or_else(|_| json!({}));
    let disable = body.get("disable").and_then(Value::as_bool).unwrap_or(true);
    let snap = firebase_update_user_security(env, db, uid, Some(disable), None, None, true).await?;
    for oid in &snap.outlets {
        kick_hub_uid(env, oid, uid).await;
    }
    json_ok(json!({ "ok": true, "user": snap }), 200, cors)
        .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

// ── Unified Cross-Subdomain Staff Sign-In Handoff (CWC 0042) ─────────────────

async fn handle_create_handoff(
    req: &mut Request,
    env: &Env,
    db: &D1Database,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let id = authenticate_request(env, db, auth_hdr(req).as_deref(), false).await?;
    let role = id.role.ok_or(ApiError::Forbidden("NO_ROLE"))?;
    let body: Value = serde_json::from_slice(&read_bounded_bytes(req, 4096).await?)
        .map_err(|_| ApiError::BadRequest("INVALID_JSON"))?;
    let target_host = body.get("target_host").and_then(Value::as_str).ok_or(ApiError::BadRequest("MISSING_TARGET_HOST"))?;
    let bind_nonce = body.get("browser_bind_nonce").and_then(Value::as_str).ok_or(ApiError::BadRequest("MISSING_BIND_NONCE"))?;
    let group_id = body.get("session_group_id").and_then(Value::as_str).unwrap_or("default");

    let raw = random_bytes_32().map_err(ApiError::Internal)?;
    let code = encode_opaque_token(&raw);
    let now_s = now_unix_secs();
    db.prepare(
        "INSERT INTO auth_handoff_codes (code_sha256, user_uid, session_group_id, target_host, selected_role, browser_bind_sha256, mfa_verified, expires_at, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8)",
    )
    .bind(&[
        sha256_hex(code.as_bytes()).into(),
        id.uid.into(),
        group_id.into(),
        target_host.into(),
        role.as_str().into(),
        sha256_hex(bind_nonce.as_bytes()).into(),
        ((now_s + HANDOFF_CODE_TTL_SECS) as f64).into(),
        (now_s as f64).into(),
    ])
    .map_err(|_| ApiError::Internal("HO_BIND"))?
    .run()
    .await
    .map_err(|_| ApiError::Internal("HO_SAVE"))?;

    json_ok(json!({ "code": code, "expires_in_secs": HANDOFF_CODE_TTL_SECS }), 200, cors)
        .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

async fn handle_exchange_handoff(
    req: &mut Request,
    db: &D1Database,
    cors: Option<&str>,
) -> Result<Response, ApiError> {
    let body: Value = serde_json::from_slice(&read_bounded_bytes(req, 4096).await?)
        .map_err(|_| ApiError::BadRequest("INVALID_JSON"))?;
    let code = body.get("code").and_then(Value::as_str).ok_or(ApiError::BadRequest("MISSING_CODE"))?;
    let bind_nonce = body.get("browser_bind_nonce").and_then(Value::as_str).ok_or(ApiError::BadRequest("MISSING_BIND_NONCE"))?;
    let code_hash = sha256_hex(code.as_bytes());
    let bind_hash = sha256_hex(bind_nonce.as_bytes());
    let now_s = now_unix_secs();

    #[derive(Deserialize)]
    struct HoRow {
        user_uid: String,
        session_group_id: String,
        target_host: String,
        selected_role: String,
        browser_bind_sha256: String,
        expires_at: i64,
        consumed_at: Option<i64>,
    }
    let row = db
        .prepare("SELECT user_uid, session_group_id, target_host, selected_role, browser_bind_sha256, expires_at, consumed_at FROM auth_handoff_codes WHERE code_sha256 = ?1")
        .bind(&[code_hash.clone().into()])
        .map_err(|_| ApiError::Internal("HO_Q_BIND"))?
        .first::<HoRow>(None)
        .await
        .map_err(|_| ApiError::Internal("HO_Q"))?
        .ok_or(ApiError::Unauthorized("HANDOFF_INVALID"))?;

    if row.consumed_at.is_some() || now_s > row.expires_at {
        return Err(ApiError::Unauthorized("HANDOFF_EXPIRED_OR_USED"));
    }
    if !crate::crypto::ct_eq_str(&row.browser_bind_sha256, &bind_hash) {
        return Err(ApiError::Forbidden("HANDOFF_BROWSER_MISMATCH"));
    }
    db.prepare("UPDATE auth_handoff_codes SET consumed_at = ?1 WHERE code_sha256 = ?2")
        .bind(&[(now_s as f64).into(), code_hash.into()])
        .map_err(|_| ApiError::Internal("HO_UPD_BIND"))?
        .run()
        .await
        .map_err(|_| ApiError::Internal("HO_UPD"))?;

    json_ok(
        json!({
            "user_uid": row.user_uid,
            "session_group_id": row.session_group_id,
            "target_host": row.target_host,
            "selected_role": row.selected_role
        }),
        200,
        cors,
    )
    .map_err(|_| ApiError::Internal("RESP_ERROR"))
}

// ── Cron: Brevo Retry Sweep & Nightly Backup Metadata ────────────────────────

#[event(scheduled)]
pub async fn scheduled(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    let Ok(db) = env.d1("DB") else { return };
    let now_s = now_unix_secs();
    let Ok(api_key) = env.secret("BREVO_API_KEY") else { return };
    let sender_email = var(&env, "BREVO_SENDER_EMAIL");
    let sender_name = var(&env, "BREVO_SENDER_NAME");
    if sender_email.is_empty() {
        return;
    }

    #[derive(Deserialize)]
    struct JobRow {
        id: String,
        to_email: String,
        subject: String,
        html_body: String,
        attempt_count: i64,
    }
    let Ok(stmt) = db
        .prepare("SELECT id, to_email, subject, html_body, attempt_count FROM email_jobs WHERE status = 'queued' AND next_attempt_at <= ?1 LIMIT 10")
        .bind(&[(now_s as f64).into()])
    else {
        return;
    };
    let Ok(res) = stmt.all().await else { return };
    let Ok(jobs) = res.results::<JobRow>() else { return };

    for job in jobs {
        let headers = Headers::new();
        let _ = headers.set("api-key", &api_key.to_string());
        let _ = headers.set("Content-Type", "application/json");
        let payload = json!({
            "sender": { "email": sender_email, "name": sender_name },
            "to": [{ "email": job.to_email }],
            "subject": job.subject,
            "htmlContent": job.html_body
        })
        .to_string();
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(payload.into()));
        let Ok(req) = Request::new_with_init("https://api.brevo.com/v3/smtp/email", &init) else {
            continue;
        };
        match Fetch::Request(req).send().await {
            Ok(resp) if (200..300).contains(&resp.status_code()) => {
                let _ = db
                    .prepare("UPDATE email_jobs SET status = 'sent', attempt_count = ?1, last_event_at = ?2 WHERE id = ?3")
                    .bind(&[((job.attempt_count + 1) as f64).into(), (now_s as f64).into(), job.id.into()])
                    .unwrap()
                    .run()
                    .await;
            }
            _ => {
                let next = now_s + 60 * (job.attempt_count + 1).max(1);
                let next_status = if job.attempt_count + 1 >= 5 { "failed" } else { "queued" };
                let _ = db
                    .prepare("UPDATE email_jobs SET status = ?1, attempt_count = ?2, next_attempt_at = ?3 WHERE id = ?4")
                    .bind(&[next_status.into(), ((job.attempt_count + 1) as f64).into(), (next as f64).into(), job.id.into()])
                    .unwrap()
                    .run()
                    .await;
            }
        }
    }
}
