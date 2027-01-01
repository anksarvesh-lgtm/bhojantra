//! Pure-Rust security, cryptography, TOTP 2FA, Razorpay HMAC verification,
//! rotating QR attendance tokens, Haversine geofencing, IST schedule engine,
//! and exact integer-paise CGST/SGST tax breakup.
//! Zero extra external crate dependencies — compiles identically across Android,
//! Windows, and macOS.

use chrono::{DateTime, FixedOffset, Timelike, Utc};
use serde::{Deserialize, Serialize};

// ── SHA-256 (FIPS 180-4) ─────────────────────────────────────────────────────

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hk = sha256(key);
        k_block[..32].copy_from_slice(&hk);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5Cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(msg);
    let inner_hash = sha256(&inner);

    let mut outer = [0u8; 96];
    outer[..64].copy_from_slice(&opad);
    outer[64..].copy_from_slice(&inner_hash);
    sha256(&outer)
}

/// Constant-time byte comparison to prevent timing attacks.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}

/// Constant-time verification of Razorpay's `X-Razorpay-Signature` header.
/// Requires a secret of at least 8 bytes.
pub fn verify_razorpay_signature(secret: &str, body: &[u8], signature_hex: &str) -> bool {
    if secret.len() < 8 {
        return false;
    }
    let expected = hex_encode(&hmac_sha256(secret.as_bytes(), body));
    ct_eq(expected.as_bytes(), signature_hex.trim().to_ascii_lowercase().as_bytes())
}

// ── TOTP 2FA (RFC 6238, legacy SHA-256 + standard Authenticator HMAC-SHA1/Base32) ──

/// Pure-Rust FIPS 180-4 SHA-1 (used strictly for RFC 6238 HMAC-SHA1 TOTP compatibility
/// with Google Authenticator, Apple Passwords, Microsoft Authenticator, and Authy).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in padded.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in [h0, h1, h2, h3, h4].into_iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    let mut k_pad = [0u8; 64];
    if key.len() > 64 {
        let kh = sha1(key);
        k_pad[..20].copy_from_slice(&kh);
    } else {
        k_pad[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_pad[i];
        opad[i] ^= k_pad[i];
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(msg);
    let inner_hash = sha1(&inner);
    let mut outer = Vec::with_capacity(64 + 20);
    outer.extend_from_slice(&opad);
    outer.extend_from_slice(&inner_hash);
    sha1(&outer)
}

const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() * 8).div_ceil(5));
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &b in bytes {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32_ALPHABET[((acc >> bits) & 0x1F) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32_ALPHABET[((acc << (5 - bits)) & 0x1F) as usize] as char);
    }
    out
}

pub fn base32_decode(input: &str) -> Option<Vec<u8>> {
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut out = Vec::with_capacity(input.len() * 5 / 8);
    for raw in input.bytes() {
        if matches!(raw, b' ' | b'-' | b'=' | b'\t' | b'\r' | b'\n') {
            continue;
        }
        let u = raw.to_ascii_uppercase();
        let val = match u {
            b'A'..=b'Z' => u - b'A',
            b'2'..=b'7' => u - b'2' + 26,
            _ => return None,
        };
        acc = (acc << 5) | u32::from(val);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

/// Groups a Base32 key into 4-character blocks for easy manual entry.
pub fn format_base32_grouped(secret: &str) -> String {
    let clean: String = secret
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let mut out = String::with_capacity(clean.len() + clean.len() / 4);
    for (i, ch) in clean.chars().enumerate() {
        if i > 0 && i % 4 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

fn fill_os_random(buf: &mut [u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut f = std::fs::File::open("/dev/urandom")
            .map_err(|e| format!("CSPRNG unavailable: {e}"))?;
        f.read_exact(buf)
            .map_err(|e| format!("CSPRNG read failed: {e}"))?;
        Ok(())
    }
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut std::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, 0x0000_0002) };
        if status == 0 {
            Ok(())
        } else {
            Err(format!("BCryptGenRandom failed (NTSTATUS 0x{status:08x})"))
        }
    }
}

/// Generates a fresh 160-bit (20-byte / 32-char) Base32 TOTP secret using the OS CSPRNG.
pub fn generate_totp_base32_secret() -> String {
    let mut raw = [0u8; 20];
    fill_os_random(&mut raw).expect("OS CSPRNG must succeed for 2FA secret generation");
    base32_encode(&raw)
}

/// Standard RFC 6238 HMAC-SHA1 TOTP code (matches Google/Apple/Microsoft Authenticator).
pub fn totp_sha1_code_at(secret: &[u8], unix_secs: u64, step_secs: u64) -> String {
    let counter = unix_secs / step_secs.max(1);
    let mac = hmac_sha1(secret, &counter.to_be_bytes());
    let offset = (mac[19] & 0x0F) as usize;
    let bin = ((u32::from(mac[offset]) & 0x7F) << 24)
        | (u32::from(mac[offset + 1]) << 16)
        | (u32::from(mac[offset + 2]) << 8)
        | u32::from(mac[offset + 3]);
    format!("{:06}", bin % 1_000_000)
}

pub fn verify_totp_sha1(secret: &[u8], code: &str, unix_secs: u64) -> bool {
    let trimmed = code.trim();
    if trimmed.len() != 6 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let step = 30u64;
    for delta in [-1i64, 0, 1] {
        let ts = if delta < 0 {
            unix_secs.saturating_sub(step)
        } else {
            unix_secs.saturating_add((delta as u64) * step)
        };
        let expected = totp_sha1_code_at(secret, ts, step);
        if ct_eq(expected.as_bytes(), trimmed.as_bytes()) {
            return true;
        }
    }
    false
}

/// Verifies a 6-digit TOTP code against either a Base32 HMAC-SHA1 authenticator secret
/// (Google/Apple/Microsoft Authenticator) or a legacy raw SHA-256 secret.
pub fn verify_totp_any(secret_str: &str, code: &str, unix_secs: u64) -> bool {
    let s = secret_str.trim();
    if s.is_empty() {
        return false;
    }
    if let Some(decoded) = base32_decode(s) {
        if decoded.len() >= 10 && verify_totp_sha1(&decoded, code, unix_secs) {
            return true;
        }
    }
    verify_totp_code(s.as_bytes(), code, unix_secs)
}

/// Builds a full RFC Key-URI (`otpauth://totp/...`) with explicit `algorithm=SHA1`,
/// `digits=6`, and `period=30` so Google Authenticator, Microsoft Authenticator, Apple
/// Passwords, Authy, 1Password, Bitwarden, Proton Pass, KeePassXC, and Duo Mobile all
/// configure identically. Sized under Version 13-H QR's 177-byte capacity.
pub fn build_otpauth_uri(issuer: &str, account: &str, base32_secret: &str) -> String {
    let clean_issuer: String = issuer
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(16)
        .collect();
    let iss = if clean_issuer.is_empty() { "BHOJANTRA" } else { clean_issuer.as_str() };
    let clean_acct: String = account
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-'))
        .take(40)
        .collect();
    let acct = if clean_acct.is_empty() { "user" } else { clean_acct.as_str() };
    let secret: String = base32_secret
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    format!("otpauth://totp/{iss}:{acct}?secret={secret}&issuer={iss}&algorithm=SHA1&digits=6&period=30")
}

pub fn totp_code_at(secret: &[u8], unix_secs: u64, step_secs: u64) -> String {
    let counter = unix_secs / step_secs.max(1);
    let mac = hmac_sha256(secret, &counter.to_be_bytes());
    let offset = (mac[31] & 0x0F) as usize;
    let bin = ((u32::from(mac[offset]) & 0x7F) << 24)
        | (u32::from(mac[offset + 1]) << 16)
        | (u32::from(mac[offset + 2]) << 8)
        | u32::from(mac[offset + 3]);
    format!("{:06}", bin % 1_000_000)
}

/// Verifies a 6-digit TOTP code allowing ±1 time window drift.
pub fn verify_totp_code(secret: &[u8], code: &str, unix_secs: u64) -> bool {
    let trimmed = code.trim();
    if trimmed.len() != 6 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let step = 30u64;
    for delta in [-1i64, 0, 1] {
        let ts = if delta < 0 { unix_secs.saturating_sub(step) } else { unix_secs.saturating_add((delta as u64) * step) };
        let expected = totp_code_at(secret, ts, step);
        if ct_eq(expected.as_bytes(), trimmed.as_bytes()) {
            return true;
        }
    }
    false
}

// ── Rotating Attendance QR Tokens ────────────────────────────────────────────

/// Issues a short-lived rotating outlet attendance QR payload (`OUTLET|WINDOW|SIG`).
pub fn issue_attendance_qr(outlet_id: &str, secret: &str, unix_secs: u64, window_secs: u64) -> String {
    let win = unix_secs / window_secs.max(15);
    let body = format!("{outlet_id}|{win}");
    let sig = &hex_encode(&hmac_sha256(secret.as_bytes(), body.as_bytes()))[..16];
    format!("ATT|{body}|{sig}")
}

/// Verifies a rotating outlet attendance QR payload (current or previous window).
pub fn verify_attendance_qr(token: &str, expected_outlet_id: &str, secret: &str, unix_secs: u64, window_secs: u64) -> bool {
    let mut parts = token.trim().split('|');
    if parts.next() != Some("ATT") {
        return false;
    }
    let (Some(oid), Some(win_s), Some(sig)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if oid != expected_outlet_id || parts.next().is_some() {
        return false;
    }
    let Ok(win) = win_s.parse::<u64>() else {
        return false;
    };
    let current = unix_secs / window_secs.max(15);
    if win != current && win + 1 != current {
        return false;
    }
    let body = format!("{oid}|{win}");
    let expected = &hex_encode(&hmac_sha256(secret.as_bytes(), body.as_bytes()))[..16];
    ct_eq(expected.as_bytes(), sig.to_ascii_lowercase().as_bytes())
}

// ── Haversine Geofence Verification ──────────────────────────────────────────

pub fn haversine_meters(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    const EARTH_R_M: f64 = 6_371_000.0;
    let d_lat = (lat2 - lat1).to_radians();
    let d_lng = (lng2 - lng1).to_radians();
    let a = (d_lat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (d_lng / 2.0).sin().powi(2);
    let c = 2.0 * a.sqrt().atan2((1.0 - a).max(0.0).sqrt());
    EARTH_R_M * c
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeofenceCheck {
    pub inside: bool,
    pub distance_m: f64,
    pub radius_m: f64,
}

pub fn verify_geofence(user_lat: f64, user_lng: f64, outlet_lat: f64, outlet_lng: f64, radius_m: f64) -> GeofenceCheck {
    let d = haversine_meters(user_lat, user_lng, outlet_lat, outlet_lng);
    let r = radius_m.clamp(
        crate::ledger_math::MIN_GEOFENCE_RADIUS_M,
        crate::ledger_math::MAX_GEOFENCE_RADIUS_M,
    );
    GeofenceCheck {
        inside: d <= r,
        distance_m: d,
        radius_m: r,
    }
}

/// Ray-casting polygon geofence supporting up to 50 vertices + GPS accuracy <= 150m.
pub fn verify_polygon_geofence(
    user_lat: f64,
    user_lng: f64,
    gps_accuracy_m: f64,
    vertices: &[(f64, f64)],
) -> Result<bool, &'static str> {
    if gps_accuracy_m < 0.0 || gps_accuracy_m > crate::ledger_math::MAX_GPS_ACCURACY_M {
        return Err("GPS accuracy exceeds 150m limit");
    }
    if vertices.len() < 3 || vertices.len() > crate::ledger_math::MAX_GEOFENCE_POLYGON_VERTICES {
        return Err("Polygon geofence must have 3..=50 vertices");
    }
    let mut inside = false;
    let n = vertices.len();
    let mut j = n - 1;
    for i in 0..n {
        let (yi, xi) = vertices[i];
        let (yj, xj) = vertices[j];
        let intersects = ((yi > user_lat) != (yj > user_lat))
            && (user_lng < (xj - xi) * (user_lat - yi) / ((yj - yi).abs().max(1e-12) * (yj - yi).signum()) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    Ok(inside)
}

// ── IST Open / Closed Engine (UTC+05:30, midnight-safe) ──────────────────────

pub fn parse_hhmm(raw: &str) -> Option<u32> {
    let (h, m) = raw.trim().split_once(':')?;
    let hh: u32 = h.parse().ok()?;
    let mm: u32 = m.parse().ok()?;
    if hh < 24 && mm < 60 {
        Some(hh * 60 + mm)
    } else {
        None
    }
}

pub fn ist_clock_now(now_utc: DateTime<Utc>) -> (u32, String) {
    let offset = FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
    let ist = now_utc.with_timezone(&offset);
    (ist.hour() * 60 + ist.minute(), ist.format("%H:%M IST").to_string())
}

/// Midnight-safe open check supporting overnight hours like `18:00` → `02:00`.
pub fn is_outlet_open_ist(open_hhmm: &str, close_hhmm: &str, current_ist_minutes: u32) -> bool {
    let (Some(open), Some(close)) = (parse_hhmm(open_hhmm), parse_hhmm(close_hhmm)) else {
        return false;
    };
    let cur = current_ist_minutes % 1440;
    if open == close {
        true // 24-hour operation
    } else if open < close {
        cur >= open && cur < close
    } else {
        cur >= open || cur < close
    }
}

// ── Exact Integer-Paise CGST / SGST Tax Breakup ──────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GstBreakupPaise {
    pub taxable_paise: i64,
    pub cgst_paise: i64,
    pub sgst_paise: i64,
    pub total_tax_paise: i64,
    pub grand_total_paise: i64,
}

/// Computes exact integer-paise CGST + SGST split (zero floating-point penny drift).
/// When `tax_inclusive` is true, extracts GST from `amount_paise`; otherwise adds on top.
pub fn compute_gst_paise(amount_paise: i64, rate_bps: i64, tax_inclusive: bool) -> GstBreakupPaise {
    let amt = amount_paise.max(0);
    let bps = rate_bps.max(0); // e.g., 500 = 5.00%
    if bps == 0 {
        return GstBreakupPaise {
            taxable_paise: amt,
            cgst_paise: 0,
            sgst_paise: 0,
            total_tax_paise: 0,
            grand_total_paise: amt,
        };
    }
    let (taxable, total_tax, grand) = if tax_inclusive {
        let taxable = ((amt as i128 * 10_000) + (10_000 + bps) as i128 / 2) / (10_000 + bps) as i128;
        let taxable = taxable as i64;
        let tax = amt - taxable;
        (taxable, tax, amt)
    } else {
        let tax = ((amt as i128 * bps as i128) + 5_000) / 10_000;
        let tax = tax as i64;
        (amt, tax, amt + tax)
    };
    let cgst = total_tax / 2;
    let sgst = total_tax - cgst;
    GstBreakupPaise {
        taxable_paise: taxable,
        cgst_paise: cgst,
        sgst_paise: sgst,
        total_tax_paise: total_tax,
        grand_total_paise: grand,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_and_razorpay_hmac() {
        let digest = hex_encode(&sha256(b"abc"));
        assert_eq!(digest, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

        let secret = "rzp_test_secret_123";
        let body = br#"{"event":"payment.captured"}"#;
        let sig = hex_encode(&hmac_sha256(secret.as_bytes(), body));
        assert!(verify_razorpay_signature(secret, body, &sig));
        assert!(!verify_razorpay_signature(secret, br#"{"event":"tampered"}"#, &sig));
        assert!(!verify_razorpay_signature("short", body, &sig));
    }

    #[test]
    fn totp_and_attendance_qr() {
        let secret = b"demo-totp-secret-key";
        let code = totp_code_at(secret, 1_798_600_000, 30);
        assert_eq!(code.len(), 6);
        assert!(verify_totp_code(secret, &code, 1_798_600_000));
        assert!(verify_totp_code(secret, &code, 1_798_600_029));
        assert!(!verify_totp_code(secret, "000000", 1_798_600_000));

        // RFC 6238 SHA-1 vector (key "12345678901234567890", t=59 -> last 6 digits of 94287082)
        let rfc_key = b"12345678901234567890";
        assert_eq!(totp_sha1_code_at(rfc_key, 59, 30), "287082");
        assert!(verify_totp_sha1(rfc_key, "287082", 59));
        let b32 = base32_encode(rfc_key);
        assert_eq!(base32_decode(&b32).as_deref(), Some(rfc_key.as_slice()));
        assert!(verify_totp_any(&b32, "287082", 59));
        let gen1 = generate_totp_base32_secret();
        let gen2 = generate_totp_base32_secret();
        assert_eq!(gen1.len(), 32);
        assert_ne!(gen1, gen2);
        let uri = build_otpauth_uri("BHOJANTRA", "founder@agrigence.in", &gen1);
        assert!(uri.starts_with("otpauth://totp/BHOJANTRA:"));
        assert!(uri.contains("&algorithm=SHA1&digits=6&period=30"));
        assert!(uri.len() <= 177, "URI too long for QR Version 13-H: {} bytes", uri.len());
        let qr = crate::qr::encode_qr_h(uri.as_bytes()).expect("otpauth URI encodes to QR");
        assert!(qr.version >= 10 && qr.version <= 13);

        let tok = issue_attendance_qr("out-main", "qr_hmac_secret_2026", 1_798_600_000, 60);
        assert!(verify_attendance_qr(&tok, "out-main", "qr_hmac_secret_2026", 1_798_600_050, 60));
        assert!(!verify_attendance_qr(&tok, "out-north", "qr_hmac_secret_2026", 1_798_600_050, 60));
        assert!(!verify_attendance_qr(&tok, "out-main", "qr_hmac_secret_2026", 1_798_600_300, 60));
    }

    #[test]
    fn geofence_and_ist_hours() {
        let same = verify_geofence(26.7606, 83.3732, 26.7606, 83.3732, 100.0);
        assert!(same.inside && same.distance_m < 0.1);
        let far = verify_geofence(26.7706, 83.3732, 26.7606, 83.3732, 150.0);
        assert!(!far.inside && far.distance_m > 1000.0);

        // Polygon geofence (concave L-shape, <=50 vertices, <=150m GPS accuracy)
        let l_poly = vec![
            (0.0, 0.0),
            (0.0, 2.0),
            (1.0, 2.0),
            (1.0, 1.0),
            (2.0, 1.0),
            (2.0, 0.0),
        ];
        assert_eq!(verify_polygon_geofence(0.5, 0.5, 20.0, &l_poly), Ok(true));
        assert_eq!(verify_polygon_geofence(1.5, 1.5, 20.0, &l_poly), Ok(false));
        assert!(verify_polygon_geofence(0.5, 0.5, 151.0, &l_poly).is_err());
        assert!(verify_polygon_geofence(0.5, 0.5, 10.0, &[(0.0, 0.0), (1.0, 1.0)]).is_err());
        let too_many: Vec<(f64, f64)> = (0..51).map(|i| (i as f64, 0.0)).collect();
        assert!(verify_polygon_geofence(0.0, 0.0, 10.0, &too_many).is_err());

        assert!(is_outlet_open_ist("09:00", "22:00", 10 * 60));
        assert!(!is_outlet_open_ist("09:00", "22:00", 23 * 60));
        assert!(is_outlet_open_ist("18:00", "02:00", 1 * 60));
        assert!(!is_outlet_open_ist("18:00", "02:00", 12 * 60));
        assert!(is_outlet_open_ist("00:00", "00:00", 4 * 60));
    }

    #[test]
    fn gst_paise_exact_split() {
        let ex = compute_gst_paise(10_000, 500, false); // Rs 100 + 5% GST
        assert_eq!(ex.taxable_paise, 10_000);
        assert_eq!(ex.cgst_paise, 250);
        assert_eq!(ex.sgst_paise, 250);
        assert_eq!(ex.grand_total_paise, 10_500);

        let inc = compute_gst_paise(10_500, 500, true); // Rs 105 incl 5% GST
        assert_eq!(inc.taxable_paise, 10_000);
        assert_eq!(inc.total_tax_paise, 500);
        assert_eq!(inc.cgst_paise + inc.sgst_paise, inc.total_tax_paise);

        // Odd paise split stays exact
        let odd = compute_gst_paise(333, 500, false);
        assert_eq!(odd.cgst_paise + odd.sgst_paise, odd.total_tax_paise);
        assert_eq!(odd.taxable_paise + odd.total_tax_paise, odd.grand_total_paise);
    }

    #[test]
    fn master_key_and_code_verify_exact_and_reject_wrong() {
        // Without env overrides, master bypass is disabled (no hardcoded secrets).
        std::env::remove_var("BHOJANTRA_MASTER_KEY");
        std::env::remove_var("BHOJANTRA_MASTER_LOGIN_CODE");
        assert!(!is_master_key("any-key"));
        assert!(!is_master_key(""));
        assert!(!is_master_login_code("123456"));
        assert!(!is_master_login_code(""));

        // With env overrides, verification is exact and case-sensitive.
        std::env::set_var("BHOJANTRA_MASTER_KEY", "TestOverrideKey!1");
        std::env::set_var("BHOJANTRA_MASTER_LOGIN_CODE", "654321");
        assert!(is_master_key("TestOverrideKey!1"));
        assert!(!is_master_key("testoverridekey!1"));
        assert!(!is_master_key("wrong-key"));
        assert!(is_master_login_code("654321"));
        assert!(!is_master_login_code("654322"));
        std::env::remove_var("BHOJANTRA_MASTER_KEY");
        std::env::remove_var("BHOJANTRA_MASTER_LOGIN_CODE");
    }
}

// ── Owner Master Access (env-configured, constant-time verify) ────────────────

/// Verifies the owner master key in constant time against `BHOJANTRA_MASTER_KEY`.
/// Returns `false` when unset (no hardcoded master credentials are shipped in source).
pub fn is_master_key(input: &str) -> bool {
    let candidate = input.trim();
    if candidate.is_empty() {
        return false;
    }
    match std::env::var("BHOJANTRA_MASTER_KEY") {
        Ok(expected) if !expected.is_empty() => ct_eq(candidate.as_bytes(), expected.as_bytes()),
        _ => false,
    }
}

/// Verifies the owner 6-digit master login code in constant time against
/// `BHOJANTRA_MASTER_LOGIN_CODE`. Returns `false` when unset.
pub fn is_master_login_code(input: &str) -> bool {
    let candidate = input.trim();
    if candidate.is_empty() {
        return false;
    }
    match std::env::var("BHOJANTRA_MASTER_LOGIN_CODE") {
        Ok(expected) if !expected.is_empty() => ct_eq(candidate.as_bytes(), expected.as_bytes()),
        _ => false,
    }
}
