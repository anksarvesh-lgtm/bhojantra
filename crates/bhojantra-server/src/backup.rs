//! Encrypted backup policy & column redaction rules:
//! - Daily cron at 03:00 IST, 30-day retention, 15-minute signed download link
//! - 32 MB restore cap
//! - 19 skipped transient/secret tables/columns & 12 redacted PII/secret columns
//! - Real **AES-256-GCM** AEAD encryption (using dedicated `BHOJANTRA_BACKUP_ENC_KEY`)
//!   paired with constant-time HMAC-SHA256 manifest verification.

use crate::auth::{pbkdf2_hmac_sha256, PBKDF2_ITERATIONS};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use bhojantra_core::ledger_math::MAX_BACKUP_RESTORE_BYTES;
use bhojantra_core::security::{ct_eq, hex_encode, hmac_sha256, sha256};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const BACKUP_CRON_IST: &str = "03:00 IST";
pub const BACKUP_RETENTION_DAYS: u32 = 30;
pub const BACKUP_KEEP_PRE_RESTORE: usize = 5;
pub const BACKUP_LINK_TTL_SECS: u64 = 15 * 60;
pub const PORTABLE_BACKUP_FORMAT: &str = "bhojantra-backup-locked";
pub const DEFAULT_LOCK_ITERATIONS: u32 = 150_000;

/// Tables strictly blocked from outlet-scoped Admin backups (Founder/Owner only).
pub const ADMIN_BLOCKED_TABLES: [&str; 9] = [
    "user_global_roles",
    "partners",
    "agreements",
    "royalties",
    "franchise_leads",
    "idempotency_keys",
    "staff_onboarding_forms",
    "staff_onboarding_files",
    "staff_onboarding_access_logs",
];

/// Exact 19 skipped fields/columns omitted from portable backups.
pub const SKIPPED_COLUMNS: [&str; 19] = [
    "session_token",
    "token_hash",
    "csrf_secret",
    "refresh_token",
    "oauth_state",
    "pkce_verifier",
    "mfa_day_token",
    "totp_temp_seed",
    "kds_session_cookie",
    "realtime_ticket",
    "webhook_nonce",
    "idempotency_cache",
    "rate_limit_bucket",
    "otp_plaintext",
    "password_reset_token",
    "staff_signup_ticket",
    "firebase_sync_lock",
    "temp_upload_path",
    "cron_lease_token",
];

/// Exact 12 redacted columns replaced with `"[REDACTED]"` on export.
pub const REDACTED_COLUMNS: [&str; 17] = [
    "password_hash",
    "pin_hash",
    "totp_secret",
    "recovery_code_hash",
    "api_key",
    "webhook_secret",
    "smtp_password",
    "bank_account_full",
    "gov_id_full",
    "qr_hmac_secret",
    "gateway_secret",
    "email_api_key",
    "face_embedding",
    "face_template",
    "biometric_template",
    "reference_photo_key",
    "reference_photo_base64",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupEnvelope {
    pub version: u32,
    pub cipher: String, // "AES-256-GCM"
    pub created_at_ist: String,
    pub retention_days: u32,
    pub payload_bytes: usize,
    pub nonce_hex: String,
    pub mac_hex: String,
}

fn hex_decode(s: &str) -> Result<Vec<u8>, &'static str> {
    if s.len() % 2 != 0 {
        return Err("INVALID_HEX_LEN");
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    let nib = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    for pair in b.chunks_exact(2) {
        out.push((nib(pair[0]).ok_or("INVALID_HEX")? << 4) | nib(pair[1]).ok_or("INVALID_HEX")?);
    }
    Ok(out)
}

/// Strips skipped columns and redacts sensitive fields recursively in JSON backups.
pub fn redact_backup_json(val: &mut Value) {
    match val {
        Value::Object(map) => {
            map.retain(|k, _| !SKIPPED_COLUMNS.contains(&k.as_str()));
            for (k, v) in map.iter_mut() {
                if REDACTED_COLUMNS.contains(&k.as_str()) {
                    *v = Value::String("[REDACTED]".to_owned());
                } else {
                    redact_backup_json(v);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                redact_backup_json(item);
            }
        }
        _ => {}
    }
}

/// Validates safe single backup filename / path segment (no traversal, slashes, or control bytes).
pub fn is_safe_backup_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !name.starts_with('.')
        && !name.contains("..")
}

/// Canonical IST backup archive filename: `{CODE}-{YYYYMMDD}-{HHMMSS}IST.json.enc`.
pub fn format_backup_filename(outlet_code: &str, utc_epoch_secs: u64) -> String {
    let safe_code: String = outlet_code
        .trim()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .take(16)
        .collect();
    let code = if safe_code.is_empty() { "ALL".to_owned() } else { safe_code };
    let dt = chrono::DateTime::<chrono::Utc>::from_timestamp(
        utc_epoch_secs.saturating_add(19_800) as i64,
        0,
    )
    .unwrap_or_else(chrono::Utc::now);
    format!("{code}-{}IST.json.enc", dt.format("%Y%m%d-%H%M%S"))
}

/// Password-locked portable AES-256-GCM archive (`PBKDF2-HMAC-SHA256` -> 256-bit key).
/// Never stores the password; callers keep only the exported file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasswordLockedBackup {
    pub format: String,
    pub version: u8,
    pub iterations: u32,
    pub salt_hex: String,
    pub nonce_hex: String,
    pub ciphertext_hex: String,
    pub sha256_hex: String,
}

pub fn lock_backup_with_password(
    password: &str,
    plaintext: &[u8],
    iterations: u32,
) -> Result<PasswordLockedBackup, &'static str> {
    if password.len() < 6 {
        return Err("BACKUP_PASSWORD_MIN_6");
    }
    if plaintext.len() > MAX_BACKUP_RESTORE_BYTES {
        return Err("BACKUP_EXCEEDS_32MB_CAP");
    }
    let iters = iterations.clamp(1_000, 1_000_000);
    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    getrandom::getrandom(&mut salt).map_err(|_| "CSPRNG_FAILED")?;
    getrandom::getrandom(&mut nonce_bytes).map_err(|_| "CSPRNG_FAILED")?;
    let key = pbkdf2_hmac_sha256(password.as_bytes(), &salt, iters);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "INVALID_BACKUP_KEY")?;
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
        .map_err(|_| "BACKUP_ENCRYPT_FAILED")?;
    let ct_hex = hex_encode(&ct);
    Ok(PasswordLockedBackup {
        format: PORTABLE_BACKUP_FORMAT.to_owned(),
        version: 1,
        iterations: iters,
        salt_hex: hex_encode(&salt),
        nonce_hex: hex_encode(&nonce_bytes),
        ciphertext_hex: ct_hex.clone(),
        sha256_hex: hex_encode(&sha256(ct_hex.as_bytes())),
    })
}

pub fn unlock_backup_with_password(
    archive: &PasswordLockedBackup,
    password: &str,
) -> Result<Vec<u8>, &'static str> {
    if archive.format != PORTABLE_BACKUP_FORMAT || archive.version != 1 {
        return Err("UNSUPPORTED_BACKUP_FORMAT");
    }
    let got_sha = hex_encode(&sha256(archive.ciphertext_hex.as_bytes()));
    if !ct_eq(got_sha.as_bytes(), archive.sha256_hex.to_ascii_lowercase().as_bytes()) {
        return Err("BACKUP_CHECKSUM_MISMATCH");
    }
    let salt = hex_decode(&archive.salt_hex)?;
    let nonce_vec = hex_decode(&archive.nonce_hex)?;
    let ct = hex_decode(&archive.ciphertext_hex)?;
    if nonce_vec.len() != 12 || ct.len() > MAX_BACKUP_RESTORE_BYTES + 64 {
        return Err("BACKUP_INVALID_ARCHIVE");
    }
    let iters = archive.iterations.clamp(1_000, 1_000_000);
    let key = pbkdf2_hmac_sha256(password.as_bytes(), &salt, iters);
    let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "INVALID_BACKUP_KEY")?;
    cipher
        .decrypt(Nonce::from_slice(&nonce_vec), ct.as_ref())
        .map_err(|_| "BACKUP_WRONG_PASSWORD_OR_CORRUPT")
}

/// Encrypts backup plaintext with **AES-256-GCM** using `SHA-256(backup_key)` and OS-CSPRNG
/// 12-byte nonce, returning `(envelope, ciphertext_hex)`.
pub fn encrypt_backup_aead(
    backup_key: &str,
    plaintext: &[u8],
    created_at_ist: &str,
) -> Result<(BackupEnvelope, String), &'static str> {
    if plaintext.len() > MAX_BACKUP_RESTORE_BYTES {
        return Err("BACKUP_EXCEEDS_32MB_CAP");
    }
    let key_bytes = sha256(backup_key.as_bytes());
    let cipher = Aes256Gcm::new_from_slice(&key_bytes).map_err(|_| "INVALID_BACKUP_KEY")?;
    let mut nonce_bytes = [0u8; 12];
    getrandom::getrandom(&mut nonce_bytes).map_err(|_| "CSPRNG_FAILED")?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|_| "BACKUP_ENCRYPT_FAILED")?;
    let mac = hex_encode(&hmac_sha256(backup_key.as_bytes(), plaintext));
    let env = BackupEnvelope {
        version: 2,
        cipher: "AES-256-GCM".to_owned(),
        created_at_ist: created_at_ist.to_owned(),
        retention_days: BACKUP_RETENTION_DAYS,
        payload_bytes: plaintext.len(),
        nonce_hex: hex_encode(&nonce_bytes),
        mac_hex: mac,
    };
    Ok((env, hex_encode(&ciphertext)))
}

#[allow(dead_code)]
pub fn default_backup_iterations(production_mode: bool) -> u32 {
    if production_mode { DEFAULT_LOCK_ITERATIONS } else { PBKDF2_ITERATIONS.min(1_000) }
}

/// Decrypts and authenticates an **AES-256-GCM** backup archive, verifying <= 32 MB and MAC.
pub fn decrypt_backup_aead(
    backup_key: &str,
    nonce_hex: &str,
    ciphertext_hex: &str,
    expected_mac_hex: &str,
) -> Result<Vec<u8>, &'static str> {
    let ct = hex_decode(ciphertext_hex)?;
    if ct.len() > MAX_BACKUP_RESTORE_BYTES + 64 {
        return Err("BACKUP_EXCEEDS_32MB_CAP");
    }
    let nonce_vec = hex_decode(nonce_hex)?;
    if nonce_vec.len() != 12 {
        return Err("INVALID_BACKUP_NONCE");
    }
    let key_bytes = sha256(backup_key.as_bytes());
    let cipher = Aes256Gcm::new_from_slice(&key_bytes).map_err(|_| "INVALID_BACKUP_KEY")?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce_vec), ct.as_ref())
        .map_err(|_| "BACKUP_DECRYPT_AUTH_FAILED")?;
    validate_restore_payload(backup_key, &plaintext, expected_mac_hex)?;
    Ok(plaintext)
}

/// Signs backup bytes with the dedicated `BHOJANTRA_BACKUP_ENC_KEY`.
#[allow(dead_code)]
pub fn sign_backup_manifest(backup_key: &str, payload: &[u8], created_at_ist: &str) -> BackupEnvelope {
    let (env, _) = encrypt_backup_aead(backup_key, payload, created_at_ist)
        .unwrap_or_else(|_| {
            let mac = hex_encode(&hmac_sha256(backup_key.as_bytes(), payload));
            (
                BackupEnvelope {
                    version: 1,
                    cipher: "HMAC-SHA256".to_owned(),
                    created_at_ist: created_at_ist.to_owned(),
                    retention_days: BACKUP_RETENTION_DAYS,
                    payload_bytes: payload.len(),
                    nonce_hex: String::new(),
                    mac_hex: mac,
                },
                String::new(),
            )
        });
    env
}

/// Validates restore payload size (<= 32 MB) and HMAC integrity before restore.
pub fn validate_restore_payload(backup_key: &str, payload: &[u8], expected_mac_hex: &str) -> Result<(), &'static str> {
    if payload.len() > MAX_BACKUP_RESTORE_BYTES {
        return Err("BACKUP_EXCEEDS_32MB_CAP");
    }
    let got = hex_encode(&hmac_sha256(backup_key.as_bytes(), payload));
    if !ct_eq(got.as_bytes(), expected_mac_hex.to_ascii_lowercase().as_bytes()) {
        return Err("BACKUP_INTEGRITY_FAILED");
    }
    Ok(())
}
