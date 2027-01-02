//! Fail-closed Cloudflare Turnstile `siteverify` client (`wasm32` only).
//! Verifies `success === true`, expected `action`, and approved frontend `hostname`.

#![cfg(target_arch = "wasm32")]

use crate::types::ApiError;
use serde::Deserialize;
use worker::{Env, Fetch, Headers, Method, Request, RequestInit};

const SITEVERIFY_URL: &str = "https://challenges.cloudflare.com/turnstile/v0/siteverify";

#[derive(Deserialize)]
struct SiteverifyResponse {
    success: bool,
    #[serde(default)]
    action: String,
    #[serde(default)]
    hostname: String,
}

pub async fn verify_turnstile(
    env: &Env,
    token: &str,
    expected_action: &str,
    remote_ip: Option<&str>,
) -> Result<(), ApiError> {
    let clean = token.trim();
    if clean.is_empty() || clean.len() > 2_048 {
        return Err(ApiError::Forbidden("TURNSTILE_TOKEN_INVALID"));
    }
    let secret = env
        .secret("TURNSTILE_SECRET")
        .map(|s| s.to_string())
        .map_err(|_| ApiError::Internal("TURNSTILE_NOT_CONFIGURED"))?;
    if secret.trim().is_empty() {
        return Err(ApiError::Internal("TURNSTILE_NOT_CONFIGURED"));
    }
    let allowed_hosts_raw = env
        .var("TURNSTILE_HOSTNAMES")
        .map(|v| v.to_string())
        .unwrap_or_default();
    let allowed_hosts: Vec<String> = allowed_hosts_raw
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if allowed_hosts.is_empty() {
        return Err(ApiError::Internal("TURNSTILE_HOSTNAMES_EMPTY"));
    }

    let mut form = format!(
        "secret={}&response={}",
        encode_form(&secret),
        encode_form(clean)
    );
    if let Some(ip) = remote_ip.map(str::trim).filter(|s| !s.is_empty()) {
        form.push_str("&remoteip=");
        form.push_str(&encode_form(ip));
    }

    let headers = Headers::new();
    let _ = headers.set("Content-Type", "application/x-www-form-urlencoded");
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(form.into()));
    let req = Request::new_with_init(SITEVERIFY_URL, &init)
        .map_err(|_| ApiError::Forbidden("TURNSTILE_FAILED"))?;
    let mut resp = Fetch::Request(req)
        .send()
        .await
        .map_err(|_| ApiError::Forbidden("TURNSTILE_FAILED"))?;
    if resp.status_code() != 200 {
        return Err(ApiError::Forbidden("TURNSTILE_FAILED"));
    }
    let parsed: SiteverifyResponse = resp
        .json()
        .await
        .map_err(|_| ApiError::Forbidden("TURNSTILE_FAILED"))?;
    if !parsed.success {
        return Err(ApiError::Forbidden("TURNSTILE_REJECTED"));
    }
    if parsed.action != expected_action {
        return Err(ApiError::Forbidden("TURNSTILE_ACTION_MISMATCH"));
    }
    let host_ok = allowed_hosts
        .iter()
        .any(|h| h == &parsed.hostname.to_ascii_lowercase());
    if !host_ok {
        return Err(ApiError::Forbidden("TURNSTILE_HOSTNAME_MISMATCH"));
    }
    Ok(())
}

fn encode_form(raw: &str) -> String {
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
