//! Cloudflare Workers (`wasm32`) Web Crypto RS256 Firebase ID token verifier
//! & REQUIRED Firebase Service Account Admin REST client for instant revocation
//! and single-source-of-truth custom claims management.
//!
//! Zero `rsa` crate (`RUSTSEC-2023-0071`), zero `unsafe`, zero Firestore.

#![cfg(target_arch = "wasm32")]

use crate::firebase_claims::{
    check_staging_allowlist, enforce_security_cache, parse_and_validate_claims, FIREBASE_JWKS_URL,
};
use crate::types::{ApiError, Role, VerifiedIdentity, DEFAULT_REVOCATION_CACHE_TTL_SECS};
use data_encoding::{BASE64, BASE64URL_NOPAD};
use serde::{Deserialize, Serialize};
use worker::{
    D1Database, Env, Fetch, Headers, Method, Request, RequestInit,
    js_sys::{self, Array, Function, Object, Promise, Reflect, Uint8Array, futures::JsFuture},
    wasm_bindgen::{JsCast, JsValue},
};

const OAUTH_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const OAUTH_SCOPE: &str = "https://www.googleapis.com/auth/identitytoolkit";

#[derive(Debug, Clone, Deserialize)]
struct RsaJwk {
    kid: String,
    kty: String,
    n: String,
    e: String,
}

#[derive(Debug, Clone, Deserialize)]
struct JwkSet {
    keys: Vec<RsaJwk>,
}

#[derive(Debug, Clone, Deserialize)]
struct ServiceAccount {
    project_id: String,
    client_email: String,
    private_key: String,
}

#[derive(Debug, Deserialize)]
struct SecurityCacheRow {
    disabled: i64,
    tokens_valid_after_unix: i64,
    claims_role: String,
    claims_outlets_json: String,
    synced_at_unix: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FbLookupSnapshot {
    pub uid: String,
    pub disabled: bool,
    pub tokens_valid_after_unix: i64,
    pub role: String,
    pub outlets: Vec<String>,
    pub email: Option<String>,
    pub email_verified: bool,
}

pub fn now_unix_secs() -> i64 {
    (js_sys::Date::now() / 1000.0) as i64
}

pub fn now_unix_millis() -> i64 {
    js_sys::Date::now() as i64
}

fn var_or_empty(env: &Env, key: &str) -> String {
    env.var(key).map(|v| v.to_string()).unwrap_or_default()
}

fn load_service_account(env: &Env) -> Result<ServiceAccount, ApiError> {
    let raw = env
        .secret("FIREBASE_SERVICE_ACCOUNT_JSON")
        .map(|s| s.to_string())
        .map_err(|_| ApiError::Internal("FIREBASE_SERVICE_ACCOUNT_MISSING"))?;
    let sa: ServiceAccount =
        serde_json::from_str(&raw).map_err(|_| ApiError::Internal("FIREBASE_SERVICE_ACCOUNT_INVALID"))?;
    let expected_pid = var_or_empty(env, "FIREBASE_PROJECT_ID");
    if expected_pid.trim().is_empty() || sa.project_id.trim() != expected_pid.trim() {
        return Err(ApiError::Internal("FIREBASE_PROJECT_ID_MISMATCH"));
    }
    Ok(sa)
}

fn set_prop(obj: &Object, key: &str, value: &JsValue) -> Result<(), ApiError> {
    Reflect::set(obj, &JsValue::from_str(key), value)
        .map(|_| ())
        .map_err(|_| ApiError::Internal("WEBCRYPTO_PROP_ERROR"))
}

fn get_fn(obj: &JsValue, name: &str) -> Result<Function, ApiError> {
    let val = Reflect::get(obj, &JsValue::from_str(name))
        .map_err(|_| ApiError::Internal("WEBCRYPTO_FN_MISSING"))?;
    val.dyn_into::<Function>()
        .map_err(|_| ApiError::Internal("WEBCRYPTO_FN_CAST"))
}

fn subtle_crypto() -> Result<JsValue, ApiError> {
    let global = js_sys::global();
    let crypto = Reflect::get(&global, &JsValue::from_str("crypto"))
        .map_err(|_| ApiError::Internal("WEBCRYPTO_UNAVAILABLE"))?;
    Reflect::get(&crypto, &JsValue::from_str("subtle"))
        .map_err(|_| ApiError::Internal("WEBCRYPTO_SUBTLE_UNAVAILABLE"))
}

async fn fetch_jwks() -> Result<JwkSet, ApiError> {
    let mut resp = Fetch::Url(
        FIREBASE_JWKS_URL
            .parse()
            .map_err(|_| ApiError::Internal("JWKS_URL_INVALID"))?,
    )
    .send()
    .await
    .map_err(|_| ApiError::Internal("JWKS_FETCH_FAILED"))?;
    if resp.status_code() != 200 {
        return Err(ApiError::Internal("JWKS_HTTP_ERROR"));
    }
    let body = resp.text().await.map_err(|_| ApiError::Internal("JWKS_BODY_ERROR"))?;
    if body.len() > 64 * 1024 {
        return Err(ApiError::Internal("JWKS_TOO_LARGE"));
    }
    serde_json::from_str(&body).map_err(|_| ApiError::Internal("JWKS_JSON_ERROR"))
}

async fn verify_rs256(jwk: &RsaJwk, signing_input: &str, signature: &[u8]) -> Result<bool, ApiError> {
    if jwk.kty != "RSA" {
        return Err(ApiError::Unauthorized("TOKEN_KEY_TYPE_INVALID"));
    }
    let subtle = subtle_crypto()?;
    let jwk_obj = Object::new();
    set_prop(&jwk_obj, "kty", &JsValue::from_str("RSA"))?;
    set_prop(&jwk_obj, "n", &JsValue::from_str(&jwk.n))?;
    set_prop(&jwk_obj, "e", &JsValue::from_str(&jwk.e))?;
    set_prop(&jwk_obj, "alg", &JsValue::from_str("RS256"))?;
    set_prop(&jwk_obj, "ext", &JsValue::from_bool(false))?;

    let alg = Object::new();
    set_prop(&alg, "name", &JsValue::from_str("RSASSA-PKCS1-v1_5"))?;
    set_prop(&alg, "hash", &JsValue::from_str("SHA-256"))?;

    let usages = Array::new();
    usages.push(&JsValue::from_str("verify"));

    let import_fn = get_fn(&subtle, "importKey")?;
    let args = Array::new();
    args.push(&JsValue::from_str("jwk"));
    args.push(&jwk_obj.into());
    args.push(&alg.clone().into());
    args.push(&JsValue::from_bool(false));
    args.push(&usages.into());

    let key_promise = import_fn
        .apply(&subtle, &args)
        .map_err(|_| ApiError::Unauthorized("TOKEN_KEY_IMPORT_FAILED"))?
        .dyn_into::<Promise>()
        .map_err(|_| ApiError::Internal("WEBCRYPTO_PROMISE_ERROR"))?;
    let crypto_key = JsFuture::from(key_promise)
        .await
        .map_err(|_| ApiError::Unauthorized("TOKEN_KEY_IMPORT_FAILED"))?;

    let sig_arr = Uint8Array::from(signature);
    let data_arr = Uint8Array::from(signing_input.as_bytes());
    let verify_fn = get_fn(&subtle, "verify")?;
    let v_args = Array::new();
    v_args.push(&alg.into());
    v_args.push(&crypto_key);
    v_args.push(&sig_arr.into());
    v_args.push(&data_arr.into());

    let verify_promise = verify_fn
        .apply(&subtle, &v_args)
        .map_err(|_| ApiError::Unauthorized("TOKEN_VERIFY_FAILED"))?
        .dyn_into::<Promise>()
        .map_err(|_| ApiError::Internal("WEBCRYPTO_PROMISE_ERROR"))?;
    let res = JsFuture::from(verify_promise)
        .await
        .map_err(|_| ApiError::Unauthorized("TOKEN_VERIFY_FAILED"))?;
    Ok(res.as_bool().unwrap_or(false))
}

fn pem_pkcs8_to_der(pem: &str) -> Result<Vec<u8>, ApiError> {
    let cleaned: String = pem
        .lines()
        .filter(|l| !l.trim().starts_with("-----"))
        .map(str::trim)
        .collect();
    BASE64
        .decode(cleaned.as_bytes())
        .map_err(|_| ApiError::Internal("FIREBASE_KEY_PEM_INVALID"))
}

async fn mint_google_oauth_token(sa: &ServiceAccount) -> Result<String, ApiError> {
    let now = now_unix_secs();
    let header_b64 = BASE64URL_NOPAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = serde_json::json!({
        "iss": sa.client_email,
        "scope": OAUTH_SCOPE,
        "aud": OAUTH_TOKEN_URL,
        "iat": now,
        "exp": now + 3600
    });
    let claims_b64 = BASE64URL_NOPAD.encode(claims.to_string().as_bytes());
    let signing_input = format!("{header_b64}.{claims_b64}");

    let der = pem_pkcs8_to_der(&sa.private_key)?;
    let subtle = subtle_crypto()?;
    let alg = Object::new();
    set_prop(&alg, "name", &JsValue::from_str("RSASSA-PKCS1-v1_5"))?;
    set_prop(&alg, "hash", &JsValue::from_str("SHA-256"))?;
    let usages = Array::new();
    usages.push(&JsValue::from_str("sign"));

    let import_fn = get_fn(&subtle, "importKey")?;
    let i_args = Array::new();
    i_args.push(&JsValue::from_str("pkcs8"));
    i_args.push(&Uint8Array::from(der.as_slice()).into());
    i_args.push(&alg.clone().into());
    i_args.push(&JsValue::from_bool(false));
    i_args.push(&usages.into());
    let key_promise = import_fn
        .apply(&subtle, &i_args)
        .map_err(|_| ApiError::Internal("FIREBASE_KEY_IMPORT_FAILED"))?
        .dyn_into::<Promise>()
        .map_err(|_| ApiError::Internal("WEBCRYPTO_PROMISE_ERROR"))?;
    let key = JsFuture::from(key_promise)
        .await
        .map_err(|_| ApiError::Internal("FIREBASE_KEY_IMPORT_FAILED"))?;

    let sign_fn = get_fn(&subtle, "sign")?;
    let s_args = Array::new();
    s_args.push(&alg.into());
    s_args.push(&key);
    s_args.push(&Uint8Array::from(signing_input.as_bytes()).into());
    let sig_promise = sign_fn
        .apply(&subtle, &s_args)
        .map_err(|_| ApiError::Internal("FIREBASE_ASSERTION_SIGN_FAILED"))?
        .dyn_into::<Promise>()
        .map_err(|_| ApiError::Internal("WEBCRYPTO_PROMISE_ERROR"))?;
    let sig_buf = JsFuture::from(sig_promise)
        .await
        .map_err(|_| ApiError::Internal("FIREBASE_ASSERTION_SIGN_FAILED"))?;
    let sig_bytes = Uint8Array::new(&sig_buf).to_vec();
    let assertion = format!("{signing_input}.{}", BASE64URL_NOPAD.encode(&sig_bytes));

    let body = format!(
        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={assertion}"
    );
    let headers = Headers::new();
    let _ = headers.set("Content-Type", "application/x-www-form-urlencoded");
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(body.into()));
    let req = Request::new_with_init(OAUTH_TOKEN_URL, &init)
        .map_err(|_| ApiError::Internal("OAUTH_REQ_ERROR"))?;
    let mut resp = Fetch::Request(req)
        .send()
        .await
        .map_err(|_| ApiError::Internal("OAUTH_FETCH_FAILED"))?;
    if resp.status_code() != 200 {
        return Err(ApiError::Internal("OAUTH_TOKEN_REJECTED"));
    }
    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|_| ApiError::Internal("OAUTH_JSON_INVALID"))?;
    val.get("access_token")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or(ApiError::Internal("OAUTH_TOKEN_MISSING"))
}

/// Refreshes a user's authoritative status & custom claims from Firebase Identity Toolkit.
pub async fn firebase_lookup_user(env: &Env, uid: &str) -> Result<FbLookupSnapshot, ApiError> {
    let sa = load_service_account(env)?;
    let token = mint_google_oauth_token(&sa).await?;
    let url = format!(
        "https://identitytoolkit.googleapis.com/v1/projects/{}/accounts:lookup",
        sa.project_id
    );
    let headers = Headers::new();
    let _ = headers.set("Authorization", &format!("Bearer {token}"));
    let _ = headers.set("Content-Type", "application/json");
    let body = serde_json::json!({ "localId": [uid] }).to_string();
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(body.into()));
    let req = Request::new_with_init(&url, &init)
        .map_err(|_| ApiError::Internal("FB_LOOKUP_REQ_ERROR"))?;
    let mut resp = Fetch::Request(req)
        .send()
        .await
        .map_err(|_| ApiError::Internal("FB_LOOKUP_FETCH_FAILED"))?;
    if resp.status_code() != 200 {
        return Err(ApiError::Internal("FB_LOOKUP_HTTP_ERROR"));
    }
    let val: serde_json::Value = resp
        .json()
        .await
        .map_err(|_| ApiError::Internal("FB_LOOKUP_JSON_INVALID"))?;
    let user = val
        .get("users")
        .and_then(|u| u.as_array())
        .and_then(|a| a.first())
        .ok_or(ApiError::Unauthorized("USER_NOT_FOUND"))?;

    let disabled = user.get("disabled").and_then(serde_json::Value::as_bool).unwrap_or(false);
    let valid_since = user
        .get("validSince")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let email = user.get("email").and_then(serde_json::Value::as_str).map(str::to_owned);
    let email_verified = user.get("emailVerified").and_then(serde_json::Value::as_bool).unwrap_or(false);

    let custom_raw = user
        .get("customAttributes")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("{}");
    let custom: serde_json::Value = serde_json::from_str(custom_raw).unwrap_or_default();
    let role = custom
        .get("role")
        .and_then(serde_json::Value::as_str)
        .and_then(Role::parse_claim)
        .map(Role::as_str)
        .unwrap_or("")
        .to_owned();
    let outlets: Vec<String> = custom
        .get("outlets")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    Ok(FbLookupSnapshot {
        uid: uid.to_owned(),
        disabled,
        tokens_valid_after_unix: valid_since,
        role,
        outlets,
        email,
        email_verified,
    })
}

/// Writes role/outlets/disable/validSince directly to Firebase Auth (SINGLE source of truth),
/// then mirrors the confirmed snapshot into D1 `user_security_cache`.
pub async fn firebase_update_user_security(
    env: &Env,
    db: &D1Database,
    uid: &str,
    disabled: Option<bool>,
    role: Option<Role>,
    outlets: Option<&[String]>,
    revoke_now: bool,
) -> Result<FbLookupSnapshot, ApiError> {
    let sa = load_service_account(env)?;
    let token = mint_google_oauth_token(&sa).await?;
    let url = format!(
        "https://identitytoolkit.googleapis.com/v1/projects/{}/accounts:update",
        sa.project_id
    );
    let mut payload = serde_json::Map::new();
    payload.insert("localId".to_owned(), serde_json::Value::String(uid.to_owned()));
    if let Some(d) = disabled {
        payload.insert("disableUser".to_owned(), serde_json::Value::Bool(d));
    }
    if revoke_now {
        payload.insert(
            "validSince".to_owned(),
            serde_json::Value::String(now_unix_secs().to_string()),
        );
    }
    if let Some(r) = role {
        let outs: Vec<String> = outlets.map(<[String]>::to_vec).unwrap_or_default();
        let attrs = serde_json::json!({
            "role": r.as_str(),
            "outlets": outs,
        })
        .to_string();
        payload.insert("customAttributes".to_owned(), serde_json::Value::String(attrs));
    }

    let headers = Headers::new();
    let _ = headers.set("Authorization", &format!("Bearer {token}"));
    let _ = headers.set("Content-Type", "application/json");
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(serde_json::Value::Object(payload).to_string().into()));
    let req = Request::new_with_init(&url, &init)
        .map_err(|_| ApiError::Internal("FB_UPDATE_REQ_ERROR"))?;
    let resp = Fetch::Request(req)
        .send()
        .await
        .map_err(|_| ApiError::Internal("FB_UPDATE_FETCH_FAILED"))?;
    if resp.status_code() != 200 {
        return Err(ApiError::Internal("FB_UPDATE_HTTP_ERROR"));
    }

    let snap = firebase_lookup_user(env, uid).await?;
    upsert_security_cache(db, &snap, now_unix_secs()).await?;
    Ok(snap)
}

async fn upsert_security_cache(db: &D1Database, snap: &FbLookupSnapshot, now: i64) -> Result<(), ApiError> {
    let outlets_json = serde_json::to_string(&snap.outlets).unwrap_or_else(|_| "[]".to_owned());
    db.prepare(
        "INSERT INTO user_security_cache (uid, disabled, tokens_valid_after_unix, claims_role, claims_outlets_json, email, email_verified, synced_at_unix) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(uid) DO UPDATE SET \
           disabled = excluded.disabled, \
           tokens_valid_after_unix = excluded.tokens_valid_after_unix, \
           claims_role = excluded.claims_role, \
           claims_outlets_json = excluded.claims_outlets_json, \
           email = excluded.email, \
           email_verified = excluded.email_verified, \
           synced_at_unix = excluded.synced_at_unix",
    )
    .bind(&[
        snap.uid.clone().into(),
        (if snap.disabled { 1i64 } else { 0i64 }).into(),
        snap.tokens_valid_after_unix.into(),
        snap.role.clone().into(),
        outlets_json.into(),
        snap.email.clone().unwrap_or_default().into(),
        (if snap.email_verified { 1i64 } else { 0i64 }).into(),
        now.into(),
    ])
    .map_err(|_| ApiError::Internal("CACHE_BIND_ERROR"))?
    .run()
    .await
    .map_err(|_| ApiError::Internal("CACHE_WRITE_ERROR"))?;
    Ok(())
}

/// Verifies `Authorization: Bearer <firebase-id-token>`, checks Web Crypto RS256 signature,
/// enforces staging allowlist, and checks read-only `user_security_cache` (refreshing via
/// REQUIRED Firebase Service Account whenever older than `REVOCATION_CACHE_TTL_SECS`).
pub async fn authenticate_request(
    env: &Env,
    db: &D1Database,
    auth_header: Option<&str>,
    require_google_customer: bool,
) -> Result<VerifiedIdentity, ApiError> {
    let raw_hdr = auth_header.ok_or(ApiError::Unauthorized("MISSING_AUTH_HEADER"))?;
    let token = raw_hdr
        .strip_prefix("Bearer ")
        .or_else(|| raw_hdr.strip_prefix("bearer "))
        .map(str::trim)
        .ok_or(ApiError::Unauthorized("INVALID_AUTH_SCHEME"))?;

    let project_id = var_or_empty(env, "FIREBASE_PROJECT_ID");
    if project_id.trim().is_empty() {
        return Err(ApiError::Internal("FIREBASE_PROJECT_ID_MISSING"));
    }
    let now = now_unix_secs();
    let parsed = parse_and_validate_claims(token, &project_id, now)?;
    let kid = parsed.header.kid.as_deref().unwrap_or("");
    let jwks = fetch_jwks().await?;
    let jwk = jwks
        .keys
        .iter()
        .find(|k| k.kid == kid)
        .ok_or(ApiError::Unauthorized("TOKEN_KEY_NOT_FOUND"))?;
    if !verify_rs256(jwk, &parsed.signing_input, &parsed.signature).await? {
        return Err(ApiError::Unauthorized("TOKEN_BAD_SIGNATURE"));
    }

    if require_google_customer {
        if !parsed.identity.is_google_verified() {
            return Err(ApiError::Forbidden("GOOGLE_SIGNIN_REQUIRED"));
        }
        return Ok(parsed.identity);
    }

    let env_name = var_or_empty(env, "ENVIRONMENT");
    let allowlist = var_or_empty(env, "STAGING_TEST_ACCOUNT_ALLOWLIST");
    check_staging_allowlist(&env_name, &allowlist, parsed.identity.email.as_deref())?;

    let ttl = var_or_empty(env, "REVOCATION_CACHE_TTL_SECS")
        .parse::<i64>()
        .unwrap_or(DEFAULT_REVOCATION_CACHE_TTL_SECS)
        .clamp(5, 300);

    let cached: Option<SecurityCacheRow> = db
        .prepare(
            "SELECT disabled, tokens_valid_after_unix, claims_role, claims_outlets_json, synced_at_unix \
             FROM user_security_cache WHERE uid = ?1",
        )
        .bind(&[parsed.identity.uid.clone().into()])
        .map_err(|_| ApiError::Internal("CACHE_QUERY_BIND"))?
        .first(None)
        .await
        .map_err(|_| ApiError::Internal("CACHE_QUERY_FAIL"))?;

    let (disabled, valid_after, cached_role, cached_outlets) = match cached {
        Some(row) if now - row.synced_at_unix <= ttl => {
            let outs: Vec<String> = serde_json::from_str(&row.claims_outlets_json).unwrap_or_default();
            (row.disabled != 0, row.tokens_valid_after_unix, row.claims_role, outs)
        }
        _ => {
            let snap = firebase_lookup_user(env, &parsed.identity.uid).await?;
            upsert_security_cache(db, &snap, now).await?;
            (snap.disabled, snap.tokens_valid_after_unix, snap.role, snap.outlets)
        }
    };

    enforce_security_cache(
        &parsed.identity,
        disabled,
        valid_after,
        &cached_role,
        &cached_outlets,
    )?;
    if parsed.identity.role.is_none() {
        return Err(ApiError::Forbidden("NO_ROLE_ASSIGNED"));
    }
    Ok(parsed.identity)
}
