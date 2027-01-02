//! Pure-Rust Firebase ID token parser, claim validator & single-source-of-truth
//! revocation verifier (mirrors CWC `firebase_auth.rs`).
//!
//! RS256 cryptographic signature verification runs via Workers native Web Crypto
//! (`crypto.subtle`) inside `firebase_wasm.rs` so zero `rsa` crate vulnerabilities
//! (`RUSTSEC-2023-0071`) or `unsafe` blocks are introduced.

use crate::types::{ApiError, Role, VerifiedIdentity};
use data_encoding::BASE64URL_NOPAD;
use serde::Deserialize;

pub const MAX_TOKEN_LEN: usize = 8_192;
pub const FIREBASE_JWKS_URL: &str =
    "https://www.googleapis.com/service_accounts/v1/jwk/securetoken@system.gserviceaccount.com";
pub const MAX_CLOCK_SKEW_SECS: i64 = 300;

#[derive(Debug, Clone, Deserialize)]
pub struct JwtHeader {
    pub alg: String,
    #[serde(default)]
    pub kid: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct FirebaseMeta {
    #[serde(default)]
    sign_in_provider: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawClaims {
    iss: String,
    aud: String,
    exp: i64,
    iat: i64,
    sub: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    email_verified: bool,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    outlets: Vec<String>,
    #[serde(default)]
    outlet_id: Option<String>,
    #[serde(default)]
    firebase: Option<FirebaseMeta>,
}

#[derive(Debug, Clone)]
pub struct ParsedJwt {
    pub header: JwtHeader,
    pub signing_input: String,
    pub signature: Vec<u8>,
    pub identity: VerifiedIdentity,
}

/// Parses & validates structure + claims (`alg == "RS256"`, `iss`, `aud`, `exp`, `iat`, `sub`).
/// Caller MUST also verify RS256 signature via Web Crypto (`firebase_wasm.rs`) before trusting!
pub fn parse_and_validate_claims(
    token: &str,
    expected_project_id: &str,
    now_unix: i64,
) -> Result<ParsedJwt, ApiError> {
    let trimmed = token.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_TOKEN_LEN {
        return Err(ApiError::Unauthorized("TOKEN_INVALID_LENGTH"));
    }
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() != 3 {
        return Err(ApiError::Unauthorized("TOKEN_MALFORMED"));
    }
    let header_bytes = BASE64URL_NOPAD
        .decode(parts[0].as_bytes())
        .map_err(|_| ApiError::Unauthorized("TOKEN_HEADER_INVALID"))?;
    let header: JwtHeader = serde_json::from_slice(&header_bytes)
        .map_err(|_| ApiError::Unauthorized("TOKEN_HEADER_JSON_INVALID"))?;
    if header.alg != "RS256" {
        return Err(ApiError::Unauthorized("TOKEN_UNSUPPORTED_ALG"));
    }
    if header.kid.as_deref().is_none_or(|k| k.trim().is_empty()) {
        return Err(ApiError::Unauthorized("TOKEN_MISSING_KID"));
    }
    let sig = BASE64URL_NOPAD
        .decode(parts[2].as_bytes())
        .map_err(|_| ApiError::Unauthorized("TOKEN_SIG_INVALID"))?;
    let payload_bytes = BASE64URL_NOPAD
        .decode(parts[1].as_bytes())
        .map_err(|_| ApiError::Unauthorized("TOKEN_PAYLOAD_INVALID"))?;
    let raw: RawClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|_| ApiError::Unauthorized("TOKEN_CLAIMS_INVALID"))?;

    let expected_iss = format!("https://securetoken.google.com/{expected_project_id}");
    if raw.iss != expected_iss {
        return Err(ApiError::Unauthorized("TOKEN_ISSUER_MISMATCH"));
    }
    if raw.aud != expected_project_id {
        return Err(ApiError::Unauthorized("TOKEN_AUDIENCE_MISMATCH"));
    }
    if raw.sub.trim().is_empty() || raw.sub.len() > 128 {
        return Err(ApiError::Unauthorized("TOKEN_SUBJECT_INVALID"));
    }
    if now_unix >= raw.exp {
        return Err(ApiError::Unauthorized("TOKEN_EXPIRED"));
    }
    if raw.iat > now_unix + MAX_CLOCK_SKEW_SECS {
        return Err(ApiError::Unauthorized("TOKEN_IAT_FUTURE"));
    }

    let role = raw.role.as_deref().and_then(Role::parse_claim);
    let mut outlets = raw.outlets;
    if let Some(single) = raw.outlet_id {
        let s = single.trim().to_owned();
        if !s.is_empty() && !outlets.contains(&s) {
            outlets.push(s);
        }
    }
    // Single-outlet roles keep at most their first assigned outlet.
    if let Some(r) = role {
        if !r.can_have_multiple_outlets() && outlets.len() > 1 {
            outlets.truncate(1);
        }
    }
    let sign_in_provider = raw
        .firebase
        .and_then(|f| f.sign_in_provider)
        .unwrap_or_default();

    Ok(ParsedJwt {
        header,
        signing_input: format!("{}.{}", parts[0], parts[1]),
        signature: sig,
        identity: VerifiedIdentity {
            uid: raw.sub,
            email: raw.email,
            email_verified: raw.email_verified,
            sign_in_provider,
            role,
            outlets,
            iat: raw.iat,
            exp: raw.exp,
        },
    })
}

/// Checks a verified JWT against the read-only Firebase Auth security cache (`user_security_cache`).
/// Rejects disabled users, revoked sessions (`iat < tokens_valid_after_unix`), or stale role/outlet claims.
pub fn enforce_security_cache(
    id: &VerifiedIdentity,
    disabled: bool,
    tokens_valid_after_unix: i64,
    cached_role: &str,
    cached_outlets: &[String],
) -> Result<(), ApiError> {
    if disabled {
        return Err(ApiError::Unauthorized("USER_DISABLED"));
    }
    if id.iat < tokens_valid_after_unix {
        return Err(ApiError::Unauthorized("TOKEN_REVOKED"));
    }
    let jwt_role = id.role.map(Role::as_str).unwrap_or("");
    if jwt_role != cached_role.trim() {
        return Err(ApiError::Unauthorized("TOKEN_STALE_CLAIMS_REFRESH_REQUIRED"));
    }
    let mut a = id.outlets.clone();
    let mut b = cached_outlets.to_vec();
    a.sort();
    b.sort();
    if a != b {
        return Err(ApiError::Unauthorized("TOKEN_STALE_CLAIMS_REFRESH_REQUIRED"));
    }
    Ok(())
}

/// Staging safety guard (ported from CWC `unified_auth.rs`): rejects non-allowlisted staff emails in staging.
pub fn check_staging_allowlist(environment: &str, allowlist_csv: &str, email: Option<&str>) -> Result<(), ApiError> {
    if !environment.eq_ignore_ascii_case("staging") {
        return Ok(());
    }
    let allowed: Vec<String> = allowlist_csv
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if allowed.is_empty() {
        return Ok(());
    }
    let Some(em) = email.map(|s| s.trim().to_ascii_lowercase()) else {
        return Err(ApiError::Forbidden("STAGING_ACCOUNT_NOT_ALLOWLISTED"));
    };
    if allowed.contains(&em) {
        Ok(())
    } else {
        Err(ApiError::Forbidden("STAGING_ACCOUNT_NOT_ALLOWLISTED"))
    }
}
