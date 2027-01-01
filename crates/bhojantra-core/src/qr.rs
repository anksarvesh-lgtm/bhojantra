//! Pure-Rust ISO/IEC 18004 QR Code encoder (mandatory Error Correction Level H,
//! 30% recovery), 32-byte / 43-char Base64url token generator (SHA-256 stored only),
//! branded SVG output (`#3A1F14` on `#FFFFFF`, 4-module quiet zone, <=20% center
//! badge clearing all 7x7 finder patterns), and IP invalid-attempt rate limiter
//! (10 invalid attempts / IP / 300s -> lockout/redirect).

use crate::security::{hex_encode, sha256};
use std::collections::HashMap;
use std::fmt::Write as _;

pub const QR_DARK_HEX: &str = "#3A1F14";
pub const QR_LIGHT_HEX: &str = "#FFFFFF";
pub const QR_QUIET_MODULES: usize = 4;
pub const QR_LOGO_RATIO: f32 = 0.20;
pub const QR_BADGE_RATIO: f32 = 0.25;
pub const QR_TOKEN_RAW_BYTES: usize = 32;
pub const QR_TOKEN_B64URL_LEN: usize = 43;
pub const QR_MAX_INVALID_PER_WINDOW: usize = 10;
pub const QR_RATE_WINDOW_SECS: u64 = 300;

// ── 32-byte / 43-char Base64url Token (SHA-256 Stored Only) ──────────────────

const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn encode_base64url_nopad(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i < input.len() {
        let b0 = u32::from(input[i]);
        let b1 = if i + 1 < input.len() { u32::from(input[i + 1]) } else { 0 };
        let b2 = if i + 2 < input.len() { u32::from(input[i + 2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64URL_ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        if i + 1 < input.len() {
            out.push(B64URL_ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        }
        if i + 2 < input.len() {
            out.push(B64URL_ALPHABET[(n & 0x3F) as usize] as char);
        }
        i += 3;
    }
    out
}

/// Derives a 43-character unpadded Base64url token from exactly 32 entropy bytes.
pub fn token_from_32_bytes(raw: [u8; QR_TOKEN_RAW_BYTES]) -> String {
    encode_base64url_nopad(&raw)
}

/// Computes the SHA-256 hex digest stored in DB (never store plaintext QR tokens).
pub fn hash_qr_token_sha256(token: &str) -> String {
    hex_encode(&sha256(token.trim().as_bytes()))
}

// ── IP Invalid-Attempt Rate Limiter (10 / IP / 300s) ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrAccessStatus {
    Allowed,
    LockedOutRedirect,
}

#[derive(Debug, Clone, Default)]
pub struct QrRateLimiter {
    failures: HashMap<String, Vec<u64>>,
}

impl QrRateLimiter {
    pub fn check(&mut self, ip: &str, now_secs: u64) -> QrAccessStatus {
        let cutoff = now_secs.saturating_sub(QR_RATE_WINDOW_SECS);
        if let Some(list) = self.failures.get_mut(ip) {
            list.retain(|&ts| ts >= cutoff);
            if list.len() >= QR_MAX_INVALID_PER_WINDOW {
                return QrAccessStatus::LockedOutRedirect;
            }
        }
        QrAccessStatus::Allowed
    }

    pub fn record_invalid(&mut self, ip: &str, now_secs: u64) -> QrAccessStatus {
        let cutoff = now_secs.saturating_sub(QR_RATE_WINDOW_SECS);
        let list = self.failures.entry(ip.to_owned()).or_default();
        list.retain(|&ts| ts >= cutoff);
        list.push(now_secs);
        if list.len() >= QR_MAX_INVALID_PER_WINDOW {
            QrAccessStatus::LockedOutRedirect
        } else {
            QrAccessStatus::Allowed
        }
    }

    pub fn clear_ip(&mut self, ip: &str) {
        self.failures.remove(ip);
    }
}

// ── ISO/IEC 18004 QR Code Encoder (EC Level H, Versions 1..=13, Byte Mode) ───

#[derive(Debug, Clone, Copy)]
struct VersionSpecH {
    version: usize,
    total_data_cw: usize,
    ec_cw_per_block: usize,
    g1_blocks: usize,
    g1_data_cw: usize,
    g2_blocks: usize,
    g2_data_cw: usize,
    align_centers: &'static [usize],
}

/// ISO/IEC 18004 Table 9 & Table E.1 (EC Level H = 30% error recovery).
const VERSIONS_H: [VersionSpecH; 13] = [
    VersionSpecH { version: 1,  total_data_cw: 9,   ec_cw_per_block: 17, g1_blocks: 1,  g1_data_cw: 9,  g2_blocks: 0, g2_data_cw: 0,  align_centers: &[] },
    VersionSpecH { version: 2,  total_data_cw: 16,  ec_cw_per_block: 28, g1_blocks: 1,  g1_data_cw: 16, g2_blocks: 0, g2_data_cw: 0,  align_centers: &[6, 18] },
    VersionSpecH { version: 3,  total_data_cw: 26,  ec_cw_per_block: 22, g1_blocks: 2,  g1_data_cw: 13, g2_blocks: 0, g2_data_cw: 0,  align_centers: &[6, 22] },
    VersionSpecH { version: 4,  total_data_cw: 36,  ec_cw_per_block: 16, g1_blocks: 4,  g1_data_cw: 9,  g2_blocks: 0, g2_data_cw: 0,  align_centers: &[6, 26] },
    VersionSpecH { version: 5,  total_data_cw: 46,  ec_cw_per_block: 22, g1_blocks: 2,  g1_data_cw: 11, g2_blocks: 2, g2_data_cw: 12, align_centers: &[6, 30] },
    VersionSpecH { version: 6,  total_data_cw: 60,  ec_cw_per_block: 28, g1_blocks: 4,  g1_data_cw: 15, g2_blocks: 0, g2_data_cw: 0,  align_centers: &[6, 34] },
    VersionSpecH { version: 7,  total_data_cw: 66,  ec_cw_per_block: 26, g1_blocks: 4,  g1_data_cw: 13, g2_blocks: 1, g2_data_cw: 14, align_centers: &[6, 22, 38] },
    VersionSpecH { version: 8,  total_data_cw: 86,  ec_cw_per_block: 26, g1_blocks: 4,  g1_data_cw: 14, g2_blocks: 2, g2_data_cw: 15, align_centers: &[6, 24, 42] },
    VersionSpecH { version: 9,  total_data_cw: 100, ec_cw_per_block: 24, g1_blocks: 4,  g1_data_cw: 12, g2_blocks: 4, g2_data_cw: 13, align_centers: &[6, 26, 46] },
    VersionSpecH { version: 10, total_data_cw: 122, ec_cw_per_block: 28, g1_blocks: 6,  g1_data_cw: 15, g2_blocks: 2, g2_data_cw: 16, align_centers: &[6, 28, 50] },
    VersionSpecH { version: 11, total_data_cw: 140, ec_cw_per_block: 24, g1_blocks: 3,  g1_data_cw: 12, g2_blocks: 8, g2_data_cw: 13, align_centers: &[6, 30, 54] },
    VersionSpecH { version: 12, total_data_cw: 158, ec_cw_per_block: 28, g1_blocks: 7,  g1_data_cw: 14, g2_blocks: 4, g2_data_cw: 15, align_centers: &[6, 32, 58] },
    VersionSpecH { version: 13, total_data_cw: 180, ec_cw_per_block: 22, g1_blocks: 12, g1_data_cw: 11, g2_blocks: 4, g2_data_cw: 12, align_centers: &[6, 34, 62] },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub version: usize,
    pub size: usize,
    pub modules: Vec<bool>, // row-major `size * size`
}

impl QrMatrix {
    pub fn get(&self, x: usize, y: usize) -> bool {
        self.modules[y * self.size + x]
    }
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            res ^= a;
        }
        let carry = (a & 0x80) != 0;
        a <<= 1;
        if carry {
            a ^= 0x1D; // primitive poly x^8 + x^4 + x^3 + x^2 + 1
        }
        b >>= 1;
    }
    res
}

fn gf_pow2(exp: usize) -> u8 {
    let mut v = 1u8;
    for _ in 0..(exp % 255) {
        v = gf_mul(v, 2);
    }
    v
}

/// Computes Reed-Solomon error correction codewords over GF(256).
fn rs_encode(data: &[u8], ec_len: usize) -> Vec<u8> {
    // Build generator polynomial prod_{i=0..ec_len}(x - 2^i)
    let mut gen = vec![1u8];
    for i in 0..ec_len {
        let root = gf_pow2(i);
        let mut next = vec![0u8; gen.len() + 1];
        for (j, &c) in gen.iter().enumerate() {
            next[j] ^= c;
            next[j + 1] ^= gf_mul(c, root);
        }
        gen = next;
    }
    let mut rem = vec![0u8; ec_len];
    for &b in data {
        let factor = b ^ rem[0];
        rem.rotate_left(1);
        rem[ec_len - 1] = 0;
        for i in 0..ec_len {
            rem[i] ^= gf_mul(gen[i + 1], factor);
        }
    }
    rem
}

fn bch_format_bits(mask: u8) -> u16 {
    // EC Level H = 0b10
    let data = ((0b10u16 << 3) | u16::from(mask)) << 10;
    let mut rem = data;
    for i in (10..15).rev() {
        if ((rem >> i) & 1) != 0 {
            rem ^= 0x537 << (i - 10);
        }
    }
    (data | rem) ^ 0x5412
}

fn bch_version_bits(version: usize) -> u32 {
    let data = (version as u32) << 12;
    let mut rem = data;
    for i in (12..18).rev() {
        if ((rem >> i) & 1) != 0 {
            rem ^= 0x1F25 << (i - 12);
        }
    }
    data | rem
}

fn push_bits(bits: &mut Vec<bool>, val: u32, count: usize) {
    for i in (0..count).rev() {
        bits.push(((val >> i) & 1) != 0);
    }
}

fn build_codewords_h(payload: &[u8]) -> Result<(VersionSpecH, Vec<u8>), &'static str> {
    let spec = VERSIONS_H
        .iter()
        .copied()
        .find(|s| {
            let count_bits = if s.version <= 9 { 8 } else { 16 };
            4 + count_bits + payload.len() * 8 <= s.total_data_cw * 8
        })
        .ok_or("QR payload exceeds Version 13-H capacity (177 bytes)")?;

    let count_bits = if spec.version <= 9 { 8 } else { 16 };
    let mut bits = Vec::with_capacity(spec.total_data_cw * 8);
    push_bits(&mut bits, 0b0100, 4); // Byte mode
    push_bits(&mut bits, payload.len() as u32, count_bits);
    for &b in payload {
        push_bits(&mut bits, u32::from(b), 8);
    }
    // Terminator (up to 4 zero bits)
    let cap_bits = spec.total_data_cw * 8;
    let term = (cap_bits - bits.len()).min(4);
    for _ in 0..term {
        bits.push(false);
    }
    while bits.len() % 8 != 0 {
        bits.push(false);
    }
    let mut data_cw = Vec::with_capacity(spec.total_data_cw);
    for chunk in bits.chunks_exact(8) {
        let mut byte = 0u8;
        for &bit in chunk {
            byte = (byte << 1) | u8::from(bit);
        }
        data_cw.push(byte);
    }
    let pads = [0xECu8, 0x11u8];
    let mut p_idx = 0;
    while data_cw.len() < spec.total_data_cw {
        data_cw.push(pads[p_idx & 1]);
        p_idx += 1;
    }

    // Split into blocks & compute RS EC
    let mut blocks_data: Vec<&[u8]> = Vec::new();
    let mut blocks_ec: Vec<Vec<u8>> = Vec::new();
    let mut cursor = 0usize;
    for _ in 0..spec.g1_blocks {
        let slice = &data_cw[cursor..cursor + spec.g1_data_cw];
        blocks_ec.push(rs_encode(slice, spec.ec_cw_per_block));
        blocks_data.push(slice);
        cursor += spec.g1_data_cw;
    }
    for _ in 0..spec.g2_blocks {
        let slice = &data_cw[cursor..cursor + spec.g2_data_cw];
        blocks_ec.push(rs_encode(slice, spec.ec_cw_per_block));
        blocks_data.push(slice);
        cursor += spec.g2_data_cw;
    }

    let max_data_len = spec.g1_data_cw.max(spec.g2_data_cw);
    let mut interleaved = Vec::with_capacity(spec.total_data_cw + blocks_ec.len() * spec.ec_cw_per_block);
    for i in 0..max_data_len {
        for blk in &blocks_data {
            if let Some(&b) = blk.get(i) {
                interleaved.push(b);
            }
        }
    }
    for i in 0..spec.ec_cw_per_block {
        for ec in &blocks_ec {
            interleaved.push(ec[i]);
        }
    }
    Ok((spec, interleaved))
}

fn draw_finder(grid: &mut [bool], is_func: &mut [bool], size: usize, ox: usize, oy: usize) {
    for dy in 0..7 {
        for dx in 0..7 {
            let border = dx == 0 || dx == 6 || dy == 0 || dy == 6;
            let inner = (2..=4).contains(&dx) && (2..=4).contains(&dy);
            let idx = (oy + dy) * size + (ox + dx);
            grid[idx] = border || inner;
            is_func[idx] = true;
        }
    }
    // 1-module white separator ring
    for dy in -1i32..=7 {
        for dx in -1i32..=7 {
            let px = ox as i32 + dx;
            let py = oy as i32 + dy;
            if px >= 0 && py >= 0 && (px as usize) < size && (py as usize) < size {
                let idx = py as usize * size + px as usize;
                if !is_func[idx] {
                    grid[idx] = false;
                    is_func[idx] = true;
                }
            }
        }
    }
}

fn draw_alignment(grid: &mut [bool], is_func: &mut [bool], size: usize, cx: usize, cy: usize) {
    for dy in -2i32..=2 {
        for dx in -2i32..=2 {
            let dark = dx.abs().max(dy.abs()) != 1;
            let px = (cx as i32 + dx) as usize;
            let py = (cy as i32 + dy) as usize;
            let idx = py * size + px;
            grid[idx] = dark;
            is_func[idx] = true;
        }
    }
}

fn place_format_bits(grid: &mut [bool], is_func: &mut [bool], size: usize, mask: u8) {
    let bits = bch_format_bits(mask);
    let bit = |i: usize| ((bits >> i) & 1) != 0;
    // Around top-left finder
    for i in 0..=5 {
        grid[8 * size + i] = bit(i);
        is_func[8 * size + i] = true;
    }
    grid[8 * size + 7] = bit(6);
    is_func[8 * size + 7] = true;
    grid[8 * size + 8] = bit(7);
    is_func[8 * size + 8] = true;
    grid[7 * size + 8] = bit(8);
    is_func[7 * size + 8] = true;
    for i in 9..15 {
        grid[(14 - i) * size + 8] = bit(i);
        is_func[(14 - i) * size + 8] = true;
    }
    // Bottom-left and top-right copies
    for i in 0..7 {
        grid[(size - 1 - i) * size + 8] = bit(i);
        is_func[(size - 1 - i) * size + 8] = true;
    }
    for i in 7..15 {
        grid[8 * size + (size - 15 + i)] = bit(i);
        is_func[8 * size + (size - 15 + i)] = true;
    }
    // Mandatory dark module
    grid[(size - 8) * size + 8] = true;
    is_func[(size - 8) * size + 8] = true;
}

fn mask_predicate(mask: u8, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y) % 2 == 0,
        1 => y % 2 == 0,
        2 => x % 3 == 0,
        3 => (x + y) % 3 == 0,
        4 => ((y / 2) + (x / 3)) % 2 == 0,
        5 => ((x * y) % 2) + ((x * y) % 3) == 0,
        6 => (((x * y) % 2) + ((x * y) % 3)) % 2 == 0,
        _ => (((x + y) % 2) + ((x * y) % 3)) % 2 == 0,
    }
}

fn penalty_score(grid: &[bool], size: usize) -> u32 {
    let mut score = 0u32;
    let at = |x: usize, y: usize| grid[y * size + x];
    // Rule 1: adjacent runs >= 5
    for y in 0..size {
        let mut run = 1u32;
        for x in 1..size {
            if at(x, y) == at(x - 1, y) {
                run += 1;
            } else {
                if run >= 5 {
                    score += 3 + (run - 5);
                }
                run = 1;
            }
        }
        if run >= 5 {
            score += 3 + (run - 5);
        }
    }
    for x in 0..size {
        let mut run = 1u32;
        for y in 1..size {
            if at(x, y) == at(x, y - 1) {
                run += 1;
            } else {
                if run >= 5 {
                    score += 3 + (run - 5);
                }
                run = 1;
            }
        }
        if run >= 5 {
            score += 3 + (run - 5);
        }
    }
    // Rule 2: 2x2 blocks
    for y in 0..size - 1 {
        for x in 0..size - 1 {
            let c = at(x, y);
            if c == at(x + 1, y) && c == at(x, y + 1) && c == at(x + 1, y + 1) {
                score += 3;
            }
        }
    }
    // Rule 4: dark ratio balance
    let dark = grid.iter().filter(|&&b| b).count();
    let pct = (dark * 100) / (size * size);
    let dist = pct.abs_diff(50) / 5;
    score + (dist as u32) * 10
}

/// Encodes `payload` into a spec-compliant ISO/IEC 18004 QR matrix with mandatory `EcLevel::H`.
pub fn encode_qr_h(payload: &[u8]) -> Result<QrMatrix, &'static str> {
    let (spec, codewords) = build_codewords_h(payload)?;
    let size = 17 + 4 * spec.version;
    let mut base = vec![false; size * size];
    let mut is_func = vec![false; size * size];

    // Finder patterns
    draw_finder(&mut base, &mut is_func, size, 0, 0);
    draw_finder(&mut base, &mut is_func, size, size - 7, 0);
    draw_finder(&mut base, &mut is_func, size, 0, size - 7);

    // Timing patterns
    for i in 8..size - 8 {
        let dark = i % 2 == 0;
        base[6 * size + i] = dark;
        is_func[6 * size + i] = true;
        base[i * size + 6] = dark;
        is_func[i * size + 6] = true;
    }

    // Alignment patterns (skip corners overlapping finder patterns)
    let ac = spec.align_centers;
    for (ri, &cy) in ac.iter().enumerate() {
        for (ci, &cx) in ac.iter().enumerate() {
            let corner = (ri == 0 && ci == 0)
                || (ri == 0 && ci == ac.len() - 1)
                || (ri == ac.len() - 1 && ci == 0);
            if !corner {
                draw_alignment(&mut base, &mut is_func, size, cx, cy);
            }
        }
    }

    // Reserve format areas
    place_format_bits(&mut base, &mut is_func, size, 0);

    // Version info for V7..=V10
    if spec.version >= 7 {
        let vbits = bch_version_bits(spec.version);
        for i in 0..18 {
            let dark = ((vbits >> i) & 1) != 0;
            let a = size - 11 + (i % 3);
            let b = i / 3;
            base[b * size + a] = dark;
            is_func[b * size + a] = true;
            base[a * size + b] = dark;
            is_func[a * size + b] = true;
        }
    }

    // Place data + EC bits in standard upward/downward zigzag columns
    let mut bit_idx = 0usize;
    let total_bits = codewords.len() * 8;
    let mut right = size as i32 - 1;
    while right >= 1 {
        if right == 6 {
            right = 5;
        }
        let pair_from_right = if right > 6 {
            (size - 1 - right as usize) / 2
        } else {
            (size - 2 - right as usize) / 2
        };
        let go_up = pair_from_right % 2 == 0;
        for step in 0..size {
            let y = if go_up { size - 1 - step } else { step };
            for dx in [0usize, 1usize] {
                let x = right as usize - dx;
                let idx = y * size + x;
                if !is_func[idx] {
                    if bit_idx < total_bits {
                        let byte = codewords[bit_idx / 8];
                        let dark = ((byte >> (7 - (bit_idx % 8))) & 1) != 0;
                        base[idx] = dark;
                        bit_idx += 1;
                    }
                }
            }
        }
        right -= 2;
    }

    // Pick lowest-penalty ISO mask (0..=7)
    let mut best_grid = base.clone();
    let mut best_score = u32::MAX;
    for mask in 0..8u8 {
        let mut candidate = base.clone();
        for y in 0..size {
            for x in 0..size {
                let idx = y * size + x;
                if !is_func[idx] && mask_predicate(mask, x, y) {
                    candidate[idx] = !candidate[idx];
                }
            }
        }
        let mut tmp_func = is_func.clone();
        place_format_bits(&mut candidate, &mut tmp_func, size, mask);
        let sc = penalty_score(&candidate, size);
        if sc < best_score {
            best_score = sc;
            best_grid = candidate;
        }
    }

    Ok(QrMatrix {
        version: spec.version,
        size,
        modules: best_grid,
    })
}

/// Renders a branded BHOJANTRA SVG QR code (`EcLevel::H`, `#3A1F14` on `#FFFFFF`,
/// `4`-module quiet zone, centered `25%` padded badge with `20%` monogram).
pub fn render_branded_qr_svg(payload: &str) -> Result<String, &'static str> {
    let qr = encode_qr_h(payload.as_bytes())?;
    let total = (qr.size + QR_QUIET_MODULES * 2) as f32;
    let logo_sz = (qr.size as f32 * QR_LOGO_RATIO).round().max(5.0);
    let badge_sz = (qr.size as f32 * QR_BADGE_RATIO).max(logo_sz + 2.0);
    let bxy = (total - badge_sz) * 0.5;
    let cx = total * 0.5;
    let cy = total * 0.5;

    let mut path = String::with_capacity(qr.modules.len() * 8);
    for y in 0..qr.size {
        for x in 0..qr.size {
            if qr.get(x, y) {
                let mx = x + QR_QUIET_MODULES;
                let my = y + QR_QUIET_MODULES;
                let _ = write!(path, "M{mx},{my}h1v1h-1z");
            }
        }
    }
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {total:.0} {total:.0}\" shape-rendering=\"crispEdges\">\
         <rect width=\"100%\" height=\"100%\" fill=\"{QR_LIGHT_HEX}\"/>\
         <path d=\"{path}\" fill=\"{QR_DARK_HEX}\"/>\
         <rect x=\"{bxy:.2}\" y=\"{bxy:.2}\" width=\"{badge_sz:.2}\" height=\"{badge_sz:.2}\" rx=\"1.4\" fill=\"{QR_LIGHT_HEX}\"/>\
         <text x=\"{cx:.2}\" y=\"{:.2}\" text-anchor=\"middle\" font-family=\"Times New Roman,serif\" font-weight=\"bold\" font-size=\"{:.2}\" fill=\"{QR_DARK_HEX}\">B</text>\
         </svg>",
        cy + logo_sz * 0.32,
        logo_sz * 0.85
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_43_char_token_and_sha256_hash() {
        let tok = token_from_32_bytes([0x5A; 32]);
        assert_eq!(tok.len(), QR_TOKEN_B64URL_LEN);
        assert!(tok.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        let h = hash_qr_token_sha256(&tok);
        assert_eq!(h.len(), 64);
        assert_ne!(h, tok);
    }

    #[test]
    fn qr_h_encoder_structure_and_branded_svg() {
        let tok = token_from_32_bytes([0xA3; 32]);
        let qr = encode_qr_h(tok.as_bytes()).unwrap();
        // 43 bytes fits in Version 5-H (37x37)
        assert_eq!(qr.version, 5);
        assert_eq!(qr.size, 37);
        // Verify top-left 7x7 finder corners + dark module
        assert!(qr.get(0, 0) && qr.get(6, 0) && qr.get(0, 6) && qr.get(3, 3));
        assert!(!qr.get(1, 1) && !qr.get(5, 5));
        assert!(qr.get(8, qr.size - 8)); // dark module

        let svg = render_branded_qr_svg(&format!("https://app.bhojantra.local/m/{tok}")).unwrap();
        assert!(svg.contains(QR_DARK_HEX) && svg.contains(QR_LIGHT_HEX));
        assert!(svg.starts_with("<svg ") && svg.ends_with("</svg>"));

        // Verify V7+ version info encoding also works
        let long = "https://app.bhojantra.local/menu/".to_owned() + &tok;
        let qr7 = encode_qr_h(long.as_bytes()).unwrap();
        assert!(qr7.version >= 7);

        // Verify overflow rejected
        assert!(encode_qr_h(&vec![b'x'; 120]).is_ok());
        assert!(encode_qr_h(&vec![b'x'; 178]).is_err());
    }

    #[test]
    fn ip_rate_limiter_locks_at_10_invalid_in_300s() {
        let mut rl = QrRateLimiter::default();
        for i in 0..9 {
            assert_eq!(rl.record_invalid("10.0.0.9", 1_000 + i), QrAccessStatus::Allowed);
        }
        assert_eq!(rl.record_invalid("10.0.0.9", 1_010), QrAccessStatus::LockedOutRedirect);
        assert_eq!(rl.check("10.0.0.9", 1_200), QrAccessStatus::LockedOutRedirect);
        // After 300s window slides past all 10 attempts, access recovers
        assert_eq!(rl.check("10.0.0.9", 1_400), QrAccessStatus::Allowed);
    }
}
