//! Encrypted Biometric Face Template Vault & Cross-Device Auto-Sync
//!
//! Security model (zero plaintext embeddings on server OR device):
//! - Stores quantized 128-dim `i16` biometric embeddings (never raw face photos).
//! - Encrypts with pure-Rust **Encrypt-then-MAC** (`HMAC-SHA256-CTR` stream cipher
//!   + `HMAC-SHA256` authentication tag verified in constant time `ct_eq`), using
//!   domain-separated encryption and MAC subkeys derived from a dedicated
//!   `>= 32-byte` secret (`BHOJANTRA_FACE_ENC_KEY`).
//! - Note: swap in hardware-accelerated `AES-256-GCM` when compiling online with
//!   AEAD crates; this envelope format (`version: 1`) preserves identical API semantics.
//! - Dual-stored on BOTH server and local device cache; when a staff member switches
//!   to a new device, `sync_face_template_for_device()` automatically fetches the
//!   encrypted envelope from the server, verifies MAC integrity, caches it locally,
//!   and allows immediate Face ID + QR attendance without re-enrolment.

use crate::security::{ct_eq, hex_encode, hmac_sha256, sha256, verify_attendance_qr};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const FACE_EMBEDDING_DIMS: usize = 64;
pub const NEURAL_EMBEDDING_DIMS: usize = 192; // MobileFaceNet TFLite (112x112 RGB -> 192-dim L2-norm)
pub const FACE_MATCH_THRESHOLD_X1000: i64 = 850; // cosine similarity >= 0.850 (neural/seed)
pub const LIVE_CAMERA_MATCH_THRESHOLD_X1000: i64 = 760; // cosine similarity >= 0.760 (on-device camera)
pub const MIN_FACE_QUALITY_X1000: i64 = 400;
pub const MIN_CAMERA_LIVENESS_X1000: i64 = 550;
pub const MIN_FACE_KEY_LEN: usize = 32;
pub const DEFAULT_LIVENESS_THRESHOLD_X1000: i64 = 700; // 0.700
pub const DEFAULT_IDENTIFY_THRESHOLD_X1000: i64 = 800; // 0.800
pub const MAX_EXTERNAL_TEMPLATE_BYTES: usize = 16_384;
pub const MAX_FACE_POSE_DEG: f32 = 30.0;
pub const NV21_MODE_FRONT: u8 = 7;
pub const NV21_MODE_BACK: u8 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FaceBackendKind {
    InternalVector,
    ExternalLivenessTemplate,
}

/// Attendance face recognition & ISO/IEC 30107-1 liveness parameters.
/// Scoped exclusively to Face ID + rotating QR attendance verification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceRecognitionConfig {
    pub backend: FaceBackendKind,
    pub check_liveness: bool,
    /// `0` = high-accuracy liveness model, `1` = lightweight model.
    pub check_liveness_level: u8,
    pub liveness_threshold_x1000: i64,
    pub identify_threshold_x1000: i64,
    pub max_pose_deg: f32,
    pub camera_lens: String,
    pub nv21_mode_front: u8,
    pub nv21_mode_back: u8,
}

impl Default for FaceRecognitionConfig {
    fn default() -> Self {
        Self {
            backend: FaceBackendKind::ExternalLivenessTemplate,
            check_liveness: true,
            check_liveness_level: 0,
            liveness_threshold_x1000: DEFAULT_LIVENESS_THRESHOLD_X1000,
            identify_threshold_x1000: DEFAULT_IDENTIFY_THRESHOLD_X1000,
            max_pose_deg: MAX_FACE_POSE_DEG,
            camera_lens: "front".to_owned(),
            nv21_mode_front: NV21_MODE_FRONT,
            nv21_mode_back: NV21_MODE_BACK,
        }
    }
}

/// Detected face bounding box, liveness score, and head pose angles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceBoxMeta {
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
    /// Liveness confidence scaled `×1000` (`0..=1000`).
    pub liveness_x1000: i64,
    pub yaw_deg: f32,
    pub roll_deg: f32,
    pub pitch_deg: f32,
}

/// Rejects invalid geometry, spoofing attempts (low liveness), and extreme head pose.
pub fn validate_face_box_for_attendance(
    box_meta: &FaceBoxMeta,
    cfg: &FaceRecognitionConfig,
) -> Result<(), &'static str> {
    if box_meta.x2 <= box_meta.x1 || box_meta.y2 <= box_meta.y1 {
        return Err("INVALID_FACE_BOX");
    }
    if cfg.check_liveness && box_meta.liveness_x1000 < cfg.liveness_threshold_x1000 {
        return Err("FACE_LIVENESS_FAILED");
    }
    if !box_meta.yaw_deg.is_finite()
        || !box_meta.roll_deg.is_finite()
        || !box_meta.pitch_deg.is_finite()
        || box_meta.yaw_deg.abs() > cfg.max_pose_deg
        || box_meta.roll_deg.abs() > cfg.max_pose_deg
        || box_meta.pitch_deg.abs() > cfg.max_pose_deg
    {
        return Err("FACE_POSE_OUT_OF_RANGE");
    }
    Ok(())
}

/// Compact biometric embedding (`i16` quantized vector, no raw photo).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaceTemplate {
    pub dims: Vec<i16>,
}

impl FaceTemplate {
    /// Deterministic test/demo embedding generator from a seed string.
    /// Production hardware replaces this with on-device ML face extractor output.
    pub fn from_seed(seed: &str) -> Self {
        let mut dims = Vec::with_capacity(FACE_EMBEDDING_DIMS);
        let h1 = sha256(format!("face:a:{seed}").as_bytes());
        let h2 = sha256(format!("face:b:{seed}").as_bytes());
        for i in 0..FACE_EMBEDDING_DIMS {
            let b = if i < 32 { h1[i] } else { h2[i - 32] };
            let centered = (i16::from(b) - 128) * 16;
            dims.push(if centered == 0 { 16 } else { centered });
        }
        Self { dims }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.dims.len() * 2);
        for &v in &self.dims {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    pub fn from_bytes(raw: &[u8]) -> Result<Self, &'static str> {
        if raw.len() != FACE_EMBEDDING_DIMS * 2 && raw.len() != NEURAL_EMBEDDING_DIMS * 2 {
            return Err("INVALID_FACE_TEMPLATE_SIZE");
        }
        let mut dims = Vec::with_capacity(raw.len() / 2);
        for chunk in raw.chunks_exact(2) {
            dims.push(i16::from_le_bytes([chunk[0], chunk[1]]));
        }
        Ok(Self { dims })
    }

    /// Integer cosine similarity scaled `×1000` (`1000` = identical, `< 850` = reject).
    pub fn cosine_similarity_x1000(&self, other: &Self) -> i64 {
        if self.dims.len() != other.dims.len() || self.dims.is_empty() {
            return 0;
        }
        let mut dot: i128 = 0;
        let mut norm_a: f64 = 0.0;
        let mut norm_b: f64 = 0.0;
        for (&a, &b) in self.dims.iter().zip(other.dims.iter()) {
            let ai = i128::from(a);
            let bi = i128::from(b);
            dot += ai * bi;
            norm_a += (ai * ai) as f64;
            norm_b += (bi * bi) as f64;
        }
        let denom = (norm_a.sqrt() * norm_b.sqrt()).max(1e-9);
        ((dot as f64 / denom) * 1000.0).round() as i64
    }
}

/// Encrypted biometric envelope stored identically on server AND local device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedFaceEnvelope {
    pub version: u8,
    pub emp_code: String,
    pub key_id: String,
    pub nonce_hex: String,
    pub ciphertext_hex: String,
    pub mac_hex: String,
    pub template_sha256: String,
    pub enrolled_unix: u64,
    pub device_id: String,
    pub revision: u64,
}

fn hex_decode(s: &str) -> Result<Vec<u8>, &'static str> {
    if s.len() % 2 != 0 {
        return Err("INVALID_HEX_LENGTH");
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    for pair in bytes.chunks_exact(2) {
        let hi = val(pair[0]).ok_or("INVALID_HEX_CHAR")?;
        let lo = val(pair[1]).ok_or("INVALID_HEX_CHAR")?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn derive_subkeys(master_key: &str) -> Result<([u8; 32], [u8; 32]), &'static str> {
    if master_key.len() < MIN_FACE_KEY_LEN {
        return Err("FACE_ENC_KEY_MIN_32_BYTES");
    }
    let enc_key = hmac_sha256(master_key.as_bytes(), b"bhojantra:face:enc:v1");
    let mac_key = hmac_sha256(master_key.as_bytes(), b"bhojantra:face:mac:v1");
    Ok((enc_key, mac_key))
}

fn xor_keystream(enc_key: &[u8; 32], nonce: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter: u32 = 0;
    let mut offset = 0usize;
    while offset < data.len() {
        let mut blk_in = Vec::with_capacity(nonce.len() + 4);
        blk_in.extend_from_slice(nonce);
        blk_in.extend_from_slice(&counter.to_be_bytes());
        let ks = hmac_sha256(enc_key, &blk_in);
        let take = (data.len() - offset).min(32);
        for i in 0..take {
            out.push(data[offset + i] ^ ks[i]);
        }
        offset += take;
        counter += 1;
    }
    out
}

fn mac_input(version: u8, emp_code: &str, key_id: &str, nonce: &[u8], ct: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(1 + emp_code.len() + key_id.len() + nonce.len() + ct.len() + 4);
    m.push(version);
    m.extend_from_slice(emp_code.as_bytes());
    m.push(b'|');
    m.extend_from_slice(key_id.as_bytes());
    m.push(b'|');
    m.extend_from_slice(nonce);
    m.push(b'|');
    m.extend_from_slice(ct);
    m
}

pub fn encrypt_face_template(
    master_key: &str,
    key_id: &str,
    emp_code: &str,
    device_id: &str,
    revision: u64,
    enrolled_unix: u64,
    template: &FaceTemplate,
) -> Result<EncryptedFaceEnvelope, &'static str> {
    let (enc_key, mac_key) = derive_subkeys(master_key)?;
    let plain = template.to_bytes();
    if plain.len() != FACE_EMBEDDING_DIMS * 2 && plain.len() != NEURAL_EMBEDDING_DIMS * 2 {
        return Err("INVALID_FACE_TEMPLATE_SIZE");
    }
    let norm_emp = emp_code.trim().to_ascii_uppercase();
    // Deterministic unique nonce per (emp, revision, enrolled_unix, device, template hash)
    let nonce_full = sha256(
        format!("{norm_emp}:{revision}:{enrolled_unix}:{device_id}:{}", hex_encode(&sha256(&plain))).as_bytes(),
    );
    let nonce = &nonce_full[..16];
    let ct = xor_keystream(&enc_key, nonce, &plain);
    let tag = hmac_sha256(&mac_key, &mac_input(1, &norm_emp, key_id, nonce, &ct));
    Ok(EncryptedFaceEnvelope {
        version: 1,
        emp_code: norm_emp,
        key_id: key_id.to_owned(),
        nonce_hex: hex_encode(nonce),
        ciphertext_hex: hex_encode(&ct),
        mac_hex: hex_encode(&tag),
        template_sha256: hex_encode(&sha256(&plain)),
        enrolled_unix,
        device_id: device_id.to_owned(),
        revision,
    })
}

pub fn decrypt_face_template(
    master_key: &str,
    env: &EncryptedFaceEnvelope,
) -> Result<FaceTemplate, &'static str> {
    if env.version != 1 {
        return Err("UNSUPPORTED_FACE_ENVELOPE_VERSION");
    }
    let (enc_key, mac_key) = derive_subkeys(master_key)?;
    let nonce = hex_decode(&env.nonce_hex)?;
    let ct = hex_decode(&env.ciphertext_hex)?;
    let expected = hex_encode(&hmac_sha256(
        &mac_key,
        &mac_input(env.version, &env.emp_code, &env.key_id, &nonce, &ct),
    ));
    if !ct_eq(expected.as_bytes(), env.mac_hex.to_ascii_lowercase().as_bytes()) {
        return Err("FACE_ENVELOPE_TAMPERED");
    }
    let plain = xor_keystream(&enc_key, &nonce, &ct);
    let digest = hex_encode(&sha256(&plain));
    if !ct_eq(digest.as_bytes(), env.template_sha256.to_ascii_lowercase().as_bytes()) {
        return Err("FACE_DIGEST_MISMATCH");
    }
    FaceTemplate::from_bytes(&plain)
}

/// Capture payload returned by native Android camera capture (or external SDK).
/// `mode` is `"enroll"`, `"identify"` (1:N auto-auth across all enrolled staff), or `"verify"` (1:1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceCaptureEvent {
    #[serde(default)]
    pub mode: String,
    pub is_verify: bool,
    pub emp_code: String,
    pub dims: Vec<i16>,
    pub liveness_x1000: i64,
    pub quality_x1000: i64,
    pub samples: u8,
    pub eye_dist_px: i32,
    #[serde(default)]
    pub yaw_deg: f32,
    #[serde(default)]
    pub roll_deg: f32,
    #[serde(default)]
    pub pitch_deg: f32,
    #[serde(default)]
    pub inference_ms: i32,
    pub source: String,
    pub error: Option<String>,
}

/// Result card payload matching 1:N Identify / 1:1 Verify authentication output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FaceAuthResult {
    pub mode: String,
    pub emp_code: String,
    pub full_name: String,
    pub email: String,
    pub mobile: String,
    pub role: String,
    pub outlet_id: String,
    pub shift: String,
    pub similarity_x1000: i64,
    pub liveness_x1000: i64,
    pub quality_x1000: i64,
    pub yaw_deg: f32,
    pub roll_deg: f32,
    pub pitch_deg: f32,
    #[serde(default)]
    pub inference_ms: i32,
    #[serde(default)]
    pub dims: usize,
    #[serde(default)]
    pub duplicate_skipped: bool,
    pub qr_verified: bool,
    pub sync_origin: String,
    pub verified_unix: u64,
}

/// Once-per-shift attendance log entry persisted in local vault & exportable to CSV.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttendanceLogRecord {
    pub emp_code: String,
    pub full_name: String,
    pub email: String,
    pub mobile: String,
    pub role: String,
    pub shift: String,
    pub outlet_id: String,
    pub day_bucket: u64,
    pub timestamp_unix: u64,
    pub similarity_x1000: i64,
    pub liveness_x1000: i64,
    pub inference_ms: i32,
    pub mode: String,
    pub engine: String,
}

/// Validates a live camera descriptor (size, non-zero norm, liveness & quality floors).
pub fn validate_face_capture_descriptor(
    dims: &[i16],
    liveness_x1000: i64,
    quality_x1000: i64,
) -> Result<FaceTemplate, &'static str> {
    validate_face_capture_with_cfg(dims, liveness_x1000, quality_x1000, 0.0, 0.0, 0.0, true, MIN_CAMERA_LIVENESS_X1000, MAX_FACE_POSE_DEG)
}

/// Validates live camera descriptor against configurable liveness & head-pose settings.
#[allow(clippy::too_many_arguments)]
pub fn validate_face_capture_with_cfg(
    dims: &[i16],
    liveness_x1000: i64,
    quality_x1000: i64,
    yaw_deg: f32,
    roll_deg: f32,
    pitch_deg: f32,
    check_liveness: bool,
    liveness_threshold_x1000: i64,
    max_pose_deg: f32,
) -> Result<FaceTemplate, &'static str> {
    if dims.len() != FACE_EMBEDDING_DIMS && dims.len() != NEURAL_EMBEDDING_DIMS {
        return Err("INVALID_FACE_TEMPLATE_SIZE");
    }
    if check_liveness && liveness_x1000 < liveness_threshold_x1000 {
        return Err("FACE_LIVENESS_FAILED");
    }
    if quality_x1000 < MIN_FACE_QUALITY_X1000 {
        return Err("FACE_QUALITY_TOO_LOW");
    }
    if !yaw_deg.is_finite()
        || !roll_deg.is_finite()
        || !pitch_deg.is_finite()
        || yaw_deg.abs() > max_pose_deg
        || roll_deg.abs() > max_pose_deg
        || pitch_deg.abs() > max_pose_deg
    {
        return Err("FACE_POSE_OUT_OF_RANGE");
    }
    let energy: i128 = dims.iter().map(|&v| (v as i128) * (v as i128)).sum();
    if energy < 1_000 {
        return Err("FACE_DESCRIPTOR_EMPTY");
    }
    Ok(FaceTemplate { dims: dims.to_vec() })
}

/// Encrypted enrollment metadata (no raw photos or plaintext embeddings) persisted alongside envelopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FaceEnrollmentMeta {
    #[serde(default)]
    pub emp_code: String,
    #[serde(default)]
    pub full_name: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub mobile: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub outlet_id: String,
    #[serde(default)]
    pub shift: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub samples: u8,
    #[serde(default)]
    pub quality_x1000: i64,
    #[serde(default)]
    pub liveness_x1000: i64,
    #[serde(default)]
    pub enrolled_unix: u64,
}

/// Validates required staff enrollment details (name, ID number, email, mobile).
pub fn validate_enrollment_profile(meta: &FaceEnrollmentMeta) -> Result<(), &'static str> {
    if meta.full_name.trim().len() < 2 {
        return Err("Enter full name (at least 2 characters)");
    }
    if meta.emp_code.trim().len() < 2 {
        return Err("Enter Employee ID number (e.g. EMP-104)");
    }
    let email = meta.email.trim();
    if email.is_empty() {
        return Err("Enter email address");
    }
    let Some((local, domain)) = email.split_once('@') else {
        return Err("Enter a valid email address (missing @)");
    };
    if local.is_empty() || !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') || email.contains(' ') {
        return Err("Enter a valid email address");
    }
    let digits: String = meta.mobile.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 10 || digits.len() > 15 {
        return Err("Enter a valid mobile number (10–15 digits)");
    }
    Ok(())
}

/// 1:N Face Identification across all enrolled encrypted envelopes (matching
/// `CameraActivity` search loop: pick max cosine similarity above threshold).
pub fn identify_best_match(
    master_key: &str,
    probe: &FaceTemplate,
    identify_threshold_x1000: i64,
    store: &BTreeMap<String, EncryptedFaceEnvelope>,
) -> Result<(EncryptedFaceEnvelope, i64), &'static str> {
    if store.is_empty() {
        return Err("NO_ENROLLED_FACES");
    }
    let mut best_env: Option<&EncryptedFaceEnvelope> = None;
    let mut best_sim: i64 = -1000;
    let mut compared_any = false;
    for env in store.values() {
        if let Ok(enrolled) = decrypt_face_template(master_key, env) {
            if enrolled.dims.len() != probe.dims.len() {
                continue;
            }
            compared_any = true;
            let sim = enrolled.cosine_similarity_x1000(probe);
            if sim > best_sim {
                best_sim = sim;
                best_env = Some(env);
            }
        }
    }
    if !compared_any {
        return Err("NO_MATCHING_MODEL_ENROLLMENTS");
    }
    let Some(env) = best_env else {
        return Err("NO_VALID_FACE_TEMPLATES");
    };
    if best_sim < identify_threshold_x1000 {
        return Err("FACE_NOT_RECOGNIZED");
    }
    Ok((env.clone(), best_sim))
}

/// Device-local encrypted face vault (persists encrypted envelopes + attendance register ONLY).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LocalFaceVault {
    pub device_id: String,
    pub envelopes: BTreeMap<String, EncryptedFaceEnvelope>,
    #[serde(default)]
    pub metadata: BTreeMap<String, FaceEnrollmentMeta>,
    #[serde(default)]
    pub attendance_log: Vec<AttendanceLogRecord>,
}

impl LocalFaceVault {
    pub fn new(device_id: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            envelopes: BTreeMap::new(),
            metadata: BTreeMap::new(),
            attendance_log: Vec::new(),
        }
    }

    /// Marks attendance once per `(emp_code, shift, UTC/IST day_bucket)`.
    /// Returns `true` if recorded as new, `false` if duplicate for that shift/day.
    pub fn mark_attendance_once(&mut self, rec: AttendanceLogRecord) -> bool {
        let already = self.attendance_log.iter().any(|r| {
            r.emp_code.eq_ignore_ascii_case(&rec.emp_code)
                && r.shift.eq_ignore_ascii_case(&rec.shift)
                && r.day_bucket == rec.day_bucket
        });
        if already {
            return false;
        }
        self.attendance_log.push(rec);
        true
    }

    /// Exports attendance session register as RFC-4180 CSV.
    pub fn attendance_csv(&self) -> String {
        let mut out = String::from("EmpID,FullName,Email,Mobile,Role,Shift,Outlet,DayBucket,UnixTime,Similarity,Liveness,InferenceMs,Mode,Engine\n");
        let esc = |s: &str| {
            if s.contains([',', '"', '\n']) {
                format!("\"{}\"", s.replace('"', "\"\""))
            } else {
                s.to_owned()
            }
        };
        for r in &self.attendance_log {
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
                esc(&r.emp_code),
                esc(&r.full_name),
                esc(&r.email),
                esc(&r.mobile),
                esc(&r.role),
                esc(&r.shift),
                esc(&r.outlet_id),
                r.day_bucket,
                r.timestamp_unix,
                r.similarity_x1000,
                r.liveness_x1000,
                r.inference_ms,
                esc(&r.mode),
                esc(&r.engine),
            ));
        }
        out
    }

    pub fn put(&mut self, env: EncryptedFaceEnvelope) {
        self.envelopes.insert(env.emp_code.to_ascii_uppercase(), env);
    }

    pub fn put_with_meta(&mut self, env: EncryptedFaceEnvelope, meta: FaceEnrollmentMeta) {
        let key = env.emp_code.to_ascii_uppercase();
        self.envelopes.insert(key.clone(), env);
        self.metadata.insert(key, meta);
    }

    pub fn remove(&mut self, emp_code: &str) -> bool {
        let key = emp_code.trim().to_ascii_uppercase();
        let existed = self.envelopes.remove(&key).is_some();
        self.metadata.remove(&key);
        existed
    }

    pub fn get(&self, emp_code: &str) -> Option<&EncryptedFaceEnvelope> {
        self.envelopes.get(&emp_code.trim().to_ascii_uppercase())
    }

    pub fn get_meta(&self, emp_code: &str) -> Option<&FaceEnrollmentMeta> {
        self.metadata.get(&emp_code.trim().to_ascii_uppercase())
    }

    pub fn clear_device(&mut self) {
        self.envelopes.clear();
        self.metadata.clear();
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("face.tmp");
        if let Some(p) = path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read(path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&raw).map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaceSyncOrigin {
    LocalDeviceCache,
    AutoDownloadedFromServer,
}

/// On device switch (empty local cache), automatically fetches the encrypted
/// envelope from the server, verifies integrity, and stores it locally — ZERO re-enrolment!
pub fn sync_face_for_device(
    master_key: &str,
    emp_code: &str,
    local: &mut LocalFaceVault,
    server_store: &BTreeMap<String, EncryptedFaceEnvelope>,
) -> Result<(EncryptedFaceEnvelope, FaceSyncOrigin), &'static str> {
    let key = emp_code.trim().to_ascii_uppercase();
    let server_env = server_store.get(&key);
    let local_env = local.get(&key);

    match (local_env, server_env) {
        (Some(loc), Some(srv)) if srv.revision > loc.revision => {
            let _ = decrypt_face_template(master_key, srv)?;
            local.put(srv.clone());
            Ok((srv.clone(), FaceSyncOrigin::AutoDownloadedFromServer))
        }
        (Some(loc), _) => {
            let _ = decrypt_face_template(master_key, loc)?;
            Ok((loc.clone(), FaceSyncOrigin::LocalDeviceCache))
        }
        (None, Some(srv)) => {
            let _ = decrypt_face_template(master_key, srv)?;
            local.put(srv.clone());
            Ok((srv.clone(), FaceSyncOrigin::AutoDownloadedFromServer))
        }
        (None, None) => Err("FACE_NOT_ENROLLED"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FaceQrCheckinResult {
    pub emp_code: String,
    pub similarity_x1000: i64,
    pub qr_verified: bool,
    pub face_verified: bool,
    pub auto_synced_from_server: bool,
}

/// Enforces BOTH Face ID match (`cosine >= 850/1000`) AND rotating 60s outlet QR code!
#[allow(clippy::too_many_arguments)]
pub fn verify_face_and_qr_attendance(
    master_key: &str,
    emp_code: &str,
    live_probe: &FaceTemplate,
    qr_token: &str,
    outlet_id: &str,
    qr_secret: &str,
    now_unix: u64,
    local: &mut LocalFaceVault,
    server_store: &BTreeMap<String, EncryptedFaceEnvelope>,
) -> Result<FaceQrCheckinResult, &'static str> {
    if !verify_attendance_qr(qr_token, outlet_id, qr_secret, now_unix, 60) {
        return Err("INVALID_OR_EXPIRED_ATTENDANCE_QR");
    }
    let (env, origin) = sync_face_for_device(master_key, emp_code, local, server_store)?;
    let stored = decrypt_face_template(master_key, &env)?;
    let sim = stored.cosine_similarity_x1000(live_probe);
    if sim < FACE_MATCH_THRESHOLD_X1000 {
        return Err("FACE_MISMATCH");
    }
    Ok(FaceQrCheckinResult {
        emp_code: env.emp_code,
        similarity_x1000: sim,
        qr_verified: true,
        face_verified: true,
        auto_synced_from_server: origin == FaceSyncOrigin::AutoDownloadedFromServer,
    })
}

/// Encrypted envelope (`version: 2`) for variable-length binary templates produced
/// by an on-device liveness/recognition SDK (never raw photos, never plaintext bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedRawFaceEnvelope {
    pub version: u8,
    pub emp_code: String,
    pub key_id: String,
    pub backend_kind: FaceBackendKind,
    pub liveness_level: u8,
    pub nonce_hex: String,
    pub ciphertext_hex: String,
    pub mac_hex: String,
    pub template_sha256: String,
    pub template_len: usize,
    pub enrolled_unix: u64,
    pub device_id: String,
    pub revision: u64,
}

fn derive_raw_subkeys(master_key: &str) -> Result<([u8; 32], [u8; 32]), &'static str> {
    if master_key.len() < MIN_FACE_KEY_LEN {
        return Err("FACE_ENC_KEY_MIN_32_BYTES");
    }
    let enc_key = hmac_sha256(master_key.as_bytes(), b"bhojantra:face:raw-enc:v2");
    let mac_key = hmac_sha256(master_key.as_bytes(), b"bhojantra:face:raw-mac:v2");
    Ok((enc_key, mac_key))
}

pub fn encrypt_raw_face_template(
    master_key: &str,
    key_id: &str,
    emp_code: &str,
    device_id: &str,
    revision: u64,
    enrolled_unix: u64,
    liveness_level: u8,
    raw_template: &[u8],
) -> Result<EncryptedRawFaceEnvelope, &'static str> {
    if raw_template.is_empty() || raw_template.len() > MAX_EXTERNAL_TEMPLATE_BYTES {
        return Err("INVALID_RAW_TEMPLATE_SIZE");
    }
    let (enc_key, mac_key) = derive_raw_subkeys(master_key)?;
    let norm_emp = emp_code.trim().to_ascii_uppercase();
    let digest_hex = hex_encode(&sha256(raw_template));
    let nonce_full = sha256(
        format!("{norm_emp}:{revision}:{enrolled_unix}:{device_id}:{digest_hex}").as_bytes(),
    );
    let nonce = &nonce_full[..16];
    let ct = xor_keystream(&enc_key, nonce, raw_template);
    let tag = hmac_sha256(&mac_key, &mac_input(2, &norm_emp, key_id, nonce, &ct));
    Ok(EncryptedRawFaceEnvelope {
        version: 2,
        emp_code: norm_emp,
        key_id: key_id.to_owned(),
        backend_kind: FaceBackendKind::ExternalLivenessTemplate,
        liveness_level: liveness_level.min(1),
        nonce_hex: hex_encode(nonce),
        ciphertext_hex: hex_encode(&ct),
        mac_hex: hex_encode(&tag),
        template_sha256: digest_hex,
        template_len: raw_template.len(),
        enrolled_unix,
        device_id: device_id.to_owned(),
        revision,
    })
}

pub fn decrypt_raw_face_template(
    master_key: &str,
    env: &EncryptedRawFaceEnvelope,
) -> Result<Vec<u8>, &'static str> {
    if env.version != 2 {
        return Err("UNSUPPORTED_RAW_FACE_VERSION");
    }
    if env.template_len == 0 || env.template_len > MAX_EXTERNAL_TEMPLATE_BYTES {
        return Err("INVALID_RAW_TEMPLATE_SIZE");
    }
    let (enc_key, mac_key) = derive_raw_subkeys(master_key)?;
    let nonce = hex_decode(&env.nonce_hex)?;
    let ct = hex_decode(&env.ciphertext_hex)?;
    let expected = hex_encode(&hmac_sha256(
        &mac_key,
        &mac_input(env.version, &env.emp_code, &env.key_id, &nonce, &ct),
    ));
    if !ct_eq(expected.as_bytes(), env.mac_hex.to_ascii_lowercase().as_bytes()) {
        return Err("FACE_ENVELOPE_TAMPERED");
    }
    let plain = xor_keystream(&enc_key, &nonce, &ct);
    if plain.len() != env.template_len {
        return Err("RAW_TEMPLATE_LEN_MISMATCH");
    }
    let digest = hex_encode(&sha256(&plain));
    if !ct_eq(digest.as_bytes(), env.template_sha256.to_ascii_lowercase().as_bytes()) {
        return Err("FACE_DIGEST_MISMATCH");
    }
    Ok(plain)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalFaceQrCheckinResult {
    pub emp_code: String,
    pub liveness_x1000: i64,
    pub similarity_x1000: i64,
    pub qr_verified: bool,
    pub face_verified: bool,
    pub liveness_verified: bool,
    pub template_sha256: String,
}

/// Validates a Face + QR attendance check-in from an on-device liveness/recognition SDK:
/// enforces rotating 60s outlet QR, liveness threshold, head pose bounds, encrypted template
/// integrity on server, and SDK similarity score threshold.
#[allow(clippy::too_many_arguments)]
pub fn verify_external_face_qr_attendance(
    master_key: &str,
    cfg: &FaceRecognitionConfig,
    stored_env: &EncryptedRawFaceEnvelope,
    face_count: usize,
    face_box: &FaceBoxMeta,
    similarity_x1000: i64,
    qr_token: &str,
    outlet_id: &str,
    qr_secret: &str,
    now_unix: u64,
) -> Result<ExternalFaceQrCheckinResult, &'static str> {
    if !verify_attendance_qr(qr_token, outlet_id, qr_secret, now_unix, 60) {
        return Err("INVALID_OR_EXPIRED_ATTENDANCE_QR");
    }
    if face_count == 0 {
        return Err("NO_FACE_DETECTED");
    }
    if face_count > 1 {
        return Err("MULTIPLE_FACES_DETECTED");
    }
    validate_face_box_for_attendance(face_box, cfg)?;
    let _ = decrypt_raw_face_template(master_key, stored_env)?;
    if similarity_x1000 < cfg.identify_threshold_x1000 {
        return Err("FACE_MISMATCH");
    }
    Ok(ExternalFaceQrCheckinResult {
        emp_code: stored_env.emp_code.clone(),
        liveness_x1000: face_box.liveness_x1000,
        similarity_x1000,
        qr_verified: true,
        face_verified: true,
        liveness_verified: cfg.check_liveness,
        template_sha256: stored_env.template_sha256.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::issue_attendance_qr;

    const KEY: &str = "dev-face-master-key-0123456789abcdef-bhojantra";

    #[test]
    fn encrypt_decrypt_tamper_detection_and_new_device_auto_sync() {
        let tpl = FaceTemplate::from_seed("EMP-104");
        let env = encrypt_face_template(KEY, "k1", "EMP-104", "device-A", 1, 1_798_600_000, &tpl).unwrap();
        assert_eq!(env.ciphertext_hex.len(), FACE_EMBEDDING_DIMS * 4);
        let dec = decrypt_face_template(KEY, &env).unwrap();
        assert_eq!(dec, tpl);

        // Tampering 1 char in ciphertext MUST fail MAC verification
        let mut bad = env.clone();
        bad.ciphertext_hex.replace_range(0..2, if &bad.ciphertext_hex[0..2] == "ff" { "00" } else { "ff" });
        assert_eq!(decrypt_face_template(KEY, &bad), Err("FACE_ENVELOPE_TAMPERED"));

        // Simulate switching to a brand-new empty device B
        let mut server_store = BTreeMap::new();
        server_store.insert("EMP-104".to_owned(), env);
        let mut device_b = LocalFaceVault::new("device-B");
        assert!(device_b.get("EMP-104").is_none());

        let qr = issue_attendance_qr("out-main", "qr-secret-2026", 1_798_600_000, 60);
        let res = verify_face_and_qr_attendance(
            KEY,
            "EMP-104",
            &tpl,
            &qr,
            "out-main",
            "qr-secret-2026",
            1_798_600_010,
            &mut device_b,
            &server_store,
        )
        .unwrap();
        assert!(res.auto_synced_from_server);
        assert!(res.face_verified && res.qr_verified);
        assert_eq!(res.similarity_x1000, 1000);
        // Device B now holds the encrypted envelope locally — next check-in uses LocalDeviceCache!
        let (_, origin2) = sync_face_for_device(KEY, "EMP-104", &mut device_b, &server_store).unwrap();
        assert_eq!(origin2, FaceSyncOrigin::LocalDeviceCache);

        // Wrong face MUST fail
        let wrong = FaceTemplate::from_seed("EMP-999");
        assert_eq!(
            verify_face_and_qr_attendance(KEY, "EMP-104", &wrong, &qr, "out-main", "qr-secret-2026", 1_798_600_015, &mut device_b, &server_store),
            Err("FACE_MISMATCH")
        );

        // Expired/wrong QR MUST fail
        assert_eq!(
            verify_face_and_qr_attendance(KEY, "EMP-104", &tpl, "ATT|bad|0|0", "out-main", "qr-secret-2026", 1_798_600_015, &mut device_b, &server_store),
            Err("INVALID_OR_EXPIRED_ATTENDANCE_QR")
        );
    }

    #[test]
    fn external_liveness_template_encrypt_qr_and_spoof_guards() {
        let cfg = FaceRecognitionConfig::default();
        let raw_sdk_tpl = vec![0x42u8; 2048];
        let env = encrypt_raw_face_template(
            KEY,
            "k2",
            "EMP-104",
            "android-kiosk-1",
            1,
            1_798_600_000,
            cfg.check_liveness_level,
            &raw_sdk_tpl,
        )
        .unwrap();
        assert_eq!(env.version, 2);
        assert_eq!(decrypt_raw_face_template(KEY, &env).unwrap(), raw_sdk_tpl);

        let qr = issue_attendance_qr("out-main", "qr-secret-2026", 1_798_600_000, 60);
        let good_box = FaceBoxMeta {
            x1: 120,
            y1: 160,
            x2: 420,
            y2: 520,
            liveness_x1000: 910,
            yaw_deg: 5.0,
            roll_deg: -2.0,
            pitch_deg: 3.0,
        };
        let ok = verify_external_face_qr_attendance(
            KEY,
            &cfg,
            &env,
            1,
            &good_box,
            880,
            &qr,
            "out-main",
            "qr-secret-2026",
            1_798_600_010,
        )
        .unwrap();
        assert!(ok.qr_verified && ok.face_verified && ok.liveness_verified);

        // Spoof attempt (liveness below 0.700) MUST fail
        let mut spoof_box = good_box.clone();
        spoof_box.liveness_x1000 = 420;
        assert_eq!(
            verify_external_face_qr_attendance(KEY, &cfg, &env, 1, &spoof_box, 950, &qr, "out-main", "qr-secret-2026", 1_798_600_010),
            Err("FACE_LIVENESS_FAILED")
        );

        // Multiple faces MUST fail
        assert_eq!(
            verify_external_face_qr_attendance(KEY, &cfg, &env, 2, &good_box, 950, &qr, "out-main", "qr-secret-2026", 1_798_600_010),
            Err("MULTIPLE_FACES_DETECTED")
        );

        // Extreme head pose MUST fail
        let mut pose_box = good_box.clone();
        pose_box.yaw_deg = 45.0;
        assert_eq!(
            verify_external_face_qr_attendance(KEY, &cfg, &env, 1, &pose_box, 950, &qr, "out-main", "qr-secret-2026", 1_798_600_010),
            Err("FACE_POSE_OUT_OF_RANGE")
        );

        // Tampered raw template MUST fail
        let mut bad_env = env;
        bad_env.ciphertext_hex.replace_range(0..2, if &bad_env.ciphertext_hex[0..2] == "aa" { "bb" } else { "aa" });
        assert_eq!(decrypt_raw_face_template(KEY, &bad_env), Err("FACE_ENVELOPE_TAMPERED"));
    }

    #[test]
    fn live_camera_descriptor_validation_and_vault_revoke() {
        let mut dims = vec![100i16; FACE_EMBEDDING_DIMS];
        assert!(validate_face_capture_descriptor(&dims, 800, 750).is_ok());
        assert_eq!(validate_face_capture_descriptor(&dims, 300, 750), Err("FACE_LIVENESS_FAILED"));
        assert_eq!(validate_face_capture_descriptor(&dims, 800, 200), Err("FACE_QUALITY_TOO_LOW"));
        assert_eq!(validate_face_capture_descriptor(&dims[..32], 800, 750), Err("INVALID_FACE_TEMPLATE_SIZE"));
        dims.fill(0);
        assert_eq!(validate_face_capture_descriptor(&dims, 800, 750), Err("FACE_DESCRIPTOR_EMPTY"));

        let mut vault = LocalFaceVault::new("phone-1");
        let tpl = FaceTemplate::from_seed("LIVE-USER");
        let env = encrypt_face_template(KEY, "k1", "EMP-900", "phone-1", 1, 1_798_600_000, &tpl).unwrap();
        let meta = FaceEnrollmentMeta {
            emp_code: "EMP-900".into(),
            full_name: "Aarav Sharma".into(),
            email: "aarav@campuswalicoffee.in".into(),
            mobile: "+91 9876543210".into(),
            role: "Barista".into(),
            outlet_id: "out-main".into(),
            shift: "Morning".into(),
            source: "On-Device Camera (FaceDetector · 3 sample)".into(),
            samples: 3,
            quality_x1000: 840,
            liveness_x1000: 780,
            enrolled_unix: 1_798_600_000,
        };
        assert!(validate_enrollment_profile(&meta).is_ok());
        let mut bad_email = meta.clone();
        bad_email.email = "not-an-email".into();
        assert!(validate_enrollment_profile(&bad_email).is_err());
        let mut bad_mobile = meta.clone();
        bad_mobile.mobile = "12345".into();
        assert!(validate_enrollment_profile(&bad_mobile).is_err());

        vault.put_with_meta(env, meta);
        assert!(vault.get("EMP-900").is_some());
        assert_eq!(vault.get_meta("EMP-900").unwrap().samples, 3);
        assert_eq!(vault.get_meta("EMP-900").unwrap().full_name, "Aarav Sharma");
        assert!(vault.remove("emp-900"));
        assert!(vault.get("EMP-900").is_none());
        assert!(vault.get_meta("EMP-900").is_none());
    }

    #[test]
    fn identify_one_to_n_and_pose_gate() {
        let mut store = BTreeMap::new();
        let t1 = FaceTemplate::from_seed("EMP-101");
        let t2 = FaceTemplate::from_seed("EMP-202");
        store.insert("EMP-101".into(), encrypt_face_template(KEY, "k1", "EMP-101", "d1", 1, 100, &t1).unwrap());
        store.insert("EMP-202".into(), encrypt_face_template(KEY, "k1", "EMP-202", "d1", 1, 100, &t2).unwrap());

        let (matched, sim) = identify_best_match(KEY, &t2, 760, &store).unwrap();
        assert_eq!(matched.emp_code, "EMP-202");
        assert_eq!(sim, 1000);

        let stranger = FaceTemplate::from_seed("STRANGER-999");
        assert_eq!(identify_best_match(KEY, &stranger, 760, &store), Err("FACE_NOT_RECOGNIZED"));

        assert_eq!(
            validate_face_capture_with_cfg(&t1.dims, 800, 800, 42.0, 0.0, 0.0, true, 700, 30.0),
            Err("FACE_POSE_OUT_OF_RANGE")
        );
        assert!(validate_face_capture_with_cfg(&t1.dims, 500, 800, 0.0, 0.0, 0.0, false, 700, 30.0).is_ok());

        // 192-dim MobileFaceNet neural embedding + once-per-shift duplicate guard + CSV export
        let neural_dims = vec![420i16; NEURAL_EMBEDDING_DIMS];
        let ntpl = validate_face_capture_with_cfg(&neural_dims, 860, 900, 2.0, -1.0, 1.0, true, 700, 30.0).unwrap();
        let nenv = encrypt_face_template(KEY, "k1", "EMP-777", "phone-1", 1, 200, &ntpl).unwrap();
        let dec = decrypt_face_template(KEY, &nenv).unwrap();
        assert_eq!(dec.dims.len(), NEURAL_EMBEDDING_DIMS);

        let mut vault = LocalFaceVault::new("phone-1");
        let rec = AttendanceLogRecord {
            emp_code: "EMP-777".into(),
            full_name: "Priya Verma".into(),
            email: "priya@campuswalicoffee.in".into(),
            mobile: "9876543210".into(),
            role: "Manager".into(),
            shift: "Morning".into(),
            outlet_id: "out-main".into(),
            day_bucket: 20818,
            timestamp_unix: 1_798_700_000,
            similarity_x1000: 932,
            liveness_x1000: 880,
            inference_ms: 34,
            mode: "identify".into(),
            engine: "MobileFaceNet-192".into(),
        };
        assert!(vault.mark_attendance_once(rec.clone()));
        assert!(!vault.mark_attendance_once(rec));
        assert!(vault.attendance_csv().contains("Priya Verma"));
    }
}
