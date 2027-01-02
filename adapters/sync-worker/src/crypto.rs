//! Pure-Rust crypto helpers (SHA-256, HMAC-SHA256, constant-time equality,
//! RFC 9562 UUIDv7, hash-only QR/order token helpers, R2 key traversal guard).
//! Zero `unsafe` code and zero `rsa` crate (`RUSTSEC-2023-0071` avoided).

use data_encoding::BASE64URL_NOPAD;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

pub const OPAQUE_TOKEN_BYTES: usize = 32; // 256-bit
pub const OPAQUE_TOKEN_B64_LEN: usize = 43;

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

pub fn hmac_sha256_hex(secret: &[u8], data: &[u8]) -> String {
    let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
        return String::new();
    };
    mac.update(data);
    hex::encode(mac.finalize().into_bytes())
}

pub fn ct_eq_str(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

pub fn encode_opaque_token(raw32: &[u8; OPAQUE_TOKEN_BYTES]) -> String {
    BASE64URL_NOPAD.encode(raw32)
}

pub fn is_valid_opaque_token(token: &str) -> bool {
    token.len() == OPAQUE_TOKEN_B64_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn token_prefix(token: &str) -> String {
    token.chars().take(6).collect()
}

/// Formats an RFC 9562 UUIDv7 from unix milliseconds and 10 random bytes.
pub fn format_uuid_v7(unix_millis: u64, rand10: [u8; 10]) -> String {
    let mut b = [0u8; 16];
    let ts48 = unix_millis & 0x0000_FFFF_FFFF_FFFF;
    b[0] = (ts48 >> 40) as u8;
    b[1] = (ts48 >> 32) as u8;
    b[2] = (ts48 >> 24) as u8;
    b[3] = (ts48 >> 16) as u8;
    b[4] = (ts48 >> 8) as u8;
    b[5] = ts48 as u8;
    b[6] = 0x70 | (rand10[0] & 0x0F);
    b[7] = rand10[1];
    b[8] = 0x80 | (rand10[2] & 0x3F);
    b[9..16].copy_from_slice(&rand10[3..10]);
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

#[cfg(target_arch = "wasm32")]
pub fn random_bytes_32() -> Result<[u8; 32], &'static str> {
    let mut out = [0u8; 32];
    getrandom::fill(&mut out).map_err(|_| "CSPRNG_FAILED")?;
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
pub fn new_uuid_v7(unix_millis: u64) -> Result<String, &'static str> {
    let r = random_bytes_32()?;
    let mut rand10 = [0u8; 10];
    rand10.copy_from_slice(&r[..10]);
    Ok(format_uuid_v7(unix_millis, rand10))
}

/// Validates private R2 object keys strictly against path traversal and unsafe chars.
pub fn validate_r2_key(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim().trim_start_matches('/');
    if trimmed.is_empty() || trimmed.len() > 240 {
        return Err("INVALID_R2_KEY");
    }
    if trimmed.contains("..") || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err("R2_PATH_TRAVERSAL_BLOCKED");
    }
    if !trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.')
    }) {
        return Err("INVALID_R2_KEY_CHARS");
    }
    Ok(trimmed.to_owned())
}

/// Builds HMAC-SHA256 signature for short-lived private R2 download URLs.
pub fn sign_r2_download(secret: &str, key: &str, expires_unix: i64) -> Result<String, &'static str> {
    if secret.len() < 32 {
        return Err("R2_SIGNING_KEY_TOO_SHORT");
    }
    Ok(hmac_sha256_hex(secret.as_bytes(), format!("{key}:{expires_unix}").as_bytes()))
}

pub fn verify_r2_download(
    secret: &str,
    key: &str,
    expires_unix: i64,
    now_unix: i64,
    sig_hex: &str,
) -> bool {
    if now_unix > expires_unix || secret.len() < 32 {
        return false;
    }
    let Ok(expected) = sign_r2_download(secret, key, expires_unix) else {
        return false;
    };
    ct_eq_str(&expected, &sig_hex.trim().to_ascii_lowercase())
}

/// Allowed upload MIME types for private R2 bucket proxy.
pub fn is_allowed_upload_mime(mime: &str) -> bool {
    matches!(
        mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str(),
        "image/jpeg" | "image/png" | "image/webp" | "application/pdf" | "model/gltf-binary"
    )
}
