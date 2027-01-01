//! Suite Profiles, Manager/Admin Kitchen URL Generator/Validator,
//! and Encrypted Face Template Server Vault + Auto-Sync + Face+QR Check-In.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use bhojantra_core::app_suite::{
    format_kitchen_launch_url, validate_kitchen_url_against_hashes, AppProfile,
};
use bhojantra_core::face_vault::{
    decrypt_face_template, decrypt_raw_face_template, validate_face_box_for_attendance,
    verify_external_face_qr_attendance, EncryptedFaceEnvelope, EncryptedRawFaceEnvelope,
    FaceBoxMeta, FaceRecognitionConfig, FaceTemplate, FACE_MATCH_THRESHOLD_X1000,
};
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::models::Role;
use bhojantra_core::security::{hex_encode, sha256, verify_attendance_qr};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaceConsentRecord {
    pub emp_code: String,
    pub outlet_id: String,
    pub device_id: String,
    pub consent_at_unix: u64,
    pub recorded_by_user_id: String,
    pub revoked_at_unix: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BiometricRevocationRow {
    pub id: String,
    pub outlet_id: String,
    pub emp_code: String,
    pub revoked_by: String,
    pub reason: String,
    pub revoked_at_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FaceVaultDiskSnapshot {
    pub server_face_envelopes: BTreeMap<String, EncryptedFaceEnvelope>,
    pub raw_face_envelopes: BTreeMap<String, EncryptedRawFaceEnvelope>,
    pub face_consents: BTreeMap<String, FaceConsentRecord>,
    pub revocations: Vec<BiometricRevocationRow>,
}

#[derive(Debug, Clone)]
pub struct SuiteAndFaceState {
    pub face_master_key: String,
    pub face_cfg: FaceRecognitionConfig,
    pub server_face_envelopes: BTreeMap<String, EncryptedFaceEnvelope>,
    pub raw_face_envelopes: BTreeMap<String, EncryptedRawFaceEnvelope>,
    pub face_consents: BTreeMap<String, FaceConsentRecord>,
    pub revocations: Vec<BiometricRevocationRow>,
}

impl SuiteAndFaceState {
    pub fn seeded(production_mode: bool) -> Self {
        let face_master_key = std::env::var("BHOJANTRA_FACE_ENC_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| {
                if production_mode {
                    String::new()
                } else {
                    "dev-face-master-key-0123456789abcdef-bhojantra".to_owned()
                }
            });
        Self {
            face_master_key,
            face_cfg: FaceRecognitionConfig::default(),
            server_face_envelopes: BTreeMap::new(),
            raw_face_envelopes: BTreeMap::new(),
            face_consents: BTreeMap::new(),
            revocations: Vec::new(),
        }
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let snap = FaceVaultDiskSnapshot {
            server_face_envelopes: self.server_face_envelopes.clone(),
            raw_face_envelopes: self.raw_face_envelopes.clone(),
            face_consents: self.face_consents.clone(),
            revocations: self.revocations.clone(),
        };
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(&snap).map_err(|e| e.to_string())?;
        let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_into(&mut self, path: &Path) -> Result<(), String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        let snap: FaceVaultDiskSnapshot = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        self.server_face_envelopes = snap.server_face_envelopes;
        self.raw_face_envelopes = snap.raw_face_envelopes;
        self.face_consents = snap.face_consents;
        self.revocations = snap.revocations;
        Ok(())
    }

    pub fn has_active_consent(&self, emp_code: &str) -> bool {
        self.face_consents
            .get(&emp_code.trim().to_ascii_uppercase())
            .is_some_and(|c| c.revoked_at_unix.is_none())
    }
}

impl ServerState {
    pub(crate) fn dispatch_suite_and_face(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/suite/profiles") => self.sf_list_profiles(),
            ("POST", "/v1/kds/url/generate") => self.sf_kds_url_generate(req, now),
            ("POST", "/v1/kds/url/validate") => self.sf_kds_url_validate(req),
            ("POST", "/v1/attendance/face/consent") => self.sf_face_consent(req, now),
            ("POST", "/v1/attendance/face/revoke") => self.sf_face_revoke(req, now),
            ("GET", "/v1/attendance/face/revocations") => self.sf_face_revocations(req, now),
            ("POST", "/v1/attendance/face/sync") => self.sf_face_sync(req, now),
            ("POST", "/v1/attendance/face/enrol") => self.sf_face_enrol(req, now),
            ("GET", "/v1/attendance/face/template") => self.sf_face_fetch(req, now),
            ("POST", "/v1/attendance/face-qr/checkin") => self.sf_face_qr_checkin(req, now),
            ("GET", "/v1/attendance/face/config") => self.sf_face_config(req, now),
            ("POST", "/v1/attendance/face/raw/enrol") => self.sf_face_raw_enrol(req, now),
            ("GET", "/v1/attendance/face/raw/template") => self.sf_face_raw_fetch(req, now),
            ("POST", "/v1/attendance/face-qr/external-checkin") => {
                self.sf_face_external_qr_checkin(req, now)
            }
            _ => return None,
        };
        Some(resp)
    }

    fn sf_list_profiles(&self) -> HttpResponse {
        let profiles: Vec<Value> = AppProfile::SUITE
            .iter()
            .map(|p| {
                json!({
                    "slug": p.slug(),
                    "name": p.display_name(),
                    "android_app_id": p.android_app_id(),
                    "allowed_roles": p.allowed_roles(),
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "profiles": profiles, "count": profiles.len() }))
    }

    fn sf_kds_url_generate(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !matches!(
            sess.role,
            Role::Founder | Role::Owner | Role::Admin | Role::Manager
        ) {
            return HttpResponse::json(
                "403 Forbidden",
                json!({ "error": "MANAGER_OR_ADMIN_REQUIRED" }),
            );
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = v
            .get("outlet_id")
            .and_then(Value::as_str)
            .unwrap_or("out-main")
            .to_owned();
        let raw_token = format!("kds-{}", &new_uuid_v7().replace('-', "")[..20]);
        let hash = hex_encode(&sha256(raw_token.as_bytes()));
        self.auth.kds_url_token_hashes.insert(hash, outlet_id.clone());
        let launch_url = format_kitchen_launch_url(&self.cfg.app_url, &raw_token);
        self.log_audit(&sess.user_id, "kds.url_generate", &outlet_id, &outlet_id, now, "hashed");
        HttpResponse::json(
            "201 Created",
            json!({
                "outlet_id": outlet_id,
                "launch_url": launch_url,
                "token": raw_token,
            }),
        )
    }

    fn sf_kds_url_validate(&self, req: &HttpRequest) -> HttpResponse {
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let raw_url = v.get("url").and_then(Value::as_str).unwrap_or("");
        let hashes: Vec<String> = self.auth.kds_url_token_hashes.keys().cloned().collect();
        match validate_kitchen_url_against_hashes(raw_url, &hashes) {
            Ok(tok) => {
                let outlet_id = self.auth.verify_kds_url_token(&tok).unwrap_or_default();
                HttpResponse::json("200 OK", json!({ "valid": true, "outlet_id": outlet_id }))
            }
            Err(msg) => HttpResponse::json("401 Unauthorized", json!({ "valid": false, "error": msg })),
        }
    }

    fn sf_face_consent(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !matches!(sess.role, Role::Founder | Role::Owner | Role::Admin) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ADMIN_OR_FOUNDER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_code = v.get("emp_code").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        let device_id = v.get("device_id").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        if emp_code.is_empty() || device_id.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "EMP_CODE_AND_DEVICE_ID_REQUIRED" }));
        }
        let rec = FaceConsentRecord {
            emp_code: emp_code.clone(),
            outlet_id: outlet_id.clone(),
            device_id,
            consent_at_unix: now,
            recorded_by_user_id: sess.user_id.clone(),
            revoked_at_unix: None,
        };
        self.suite_face.face_consents.insert(emp_code.clone(), rec.clone());
        for e in self.tools.employees.values_mut().filter(|e| e.emp_code == emp_code) {
            e.face_consent = true;
            e.biometric_revoked = false;
        }
        self.log_audit(&sess.user_id, "record_face_consent", &emp_code, &outlet_id, now, "dpdp_consent");
        HttpResponse::json("201 Created", json!({ "ok": true, "consent": rec }))
    }

    fn sf_face_revoke(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !matches!(sess.role, Role::Founder | Role::Owner | Role::Admin) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ADMIN_OR_FOUNDER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_code = v.get("emp_code").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("").trim();
        if emp_code.is_empty() || reason.len() < 5 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "EMP_CODE_AND_REASON_MIN_5_REQUIRED" }));
        }
        let removed_v1 = self.suite_face.server_face_envelopes.remove(&emp_code).is_some();
        let removed_v2 = self.suite_face.raw_face_envelopes.remove(&emp_code).is_some();
        if let Some(c) = self.suite_face.face_consents.get_mut(&emp_code) {
            c.revoked_at_unix = Some(now);
        }
        for e in self.tools.employees.values_mut().filter(|e| e.emp_code == emp_code) {
            e.face_consent = false;
            e.biometric_revoked = true;
        }
        let rev = BiometricRevocationRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            emp_code: emp_code.clone(),
            revoked_by: sess.user_id.clone(),
            reason: reason.to_owned(),
            revoked_at_unix: now,
        };
        self.suite_face.revocations.push(rev.clone());
        self.log_audit(
            &sess.user_id,
            "wipe_biometric_and_queue_devices",
            &emp_code,
            &outlet_id,
            now,
            reason,
        );
        HttpResponse::json(
            "200 OK",
            json!({
                "ok": true,
                "revocation": rev,
                "removed_vector": removed_v1,
                "removed_raw": removed_v2,
                "biometric_wipe_queued": true,
            }),
        )
    }

    fn sf_face_revocations(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let since: u64 = req
            .query
            .split('&')
            .find_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                (k == "since_unix").then(|| v.parse::<u64>().ok()).flatten()
            })
            .unwrap_or(0);
        let outlet = req.query.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            (k == "outlet_id" && !v.is_empty()).then_some(v)
        });
        let list: Vec<_> = self
            .suite_face
            .revocations
            .iter()
            .filter(|r| r.revoked_at_unix >= since && outlet.map_or(true, |o| r.outlet_id == o))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "revocations": list }))
    }

    fn sf_face_sync(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_code = v.get("emp_code").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let client_rev = v.get("client_revision").and_then(Value::as_u64).unwrap_or(0);
        let prefer_raw = v.get("version").and_then(Value::as_u64).unwrap_or(1) == 2;
        if let Some(rev) = self.suite_face.revocations.iter().rev().find(|r| r.emp_code == emp_code) {
            let consent_renewed = self
                .suite_face
                .face_consents
                .get(&emp_code)
                .is_some_and(|c| c.revoked_at_unix.is_none() && c.consent_at_unix > rev.revoked_at_unix);
            if !consent_renewed {
                return HttpResponse::json(
                    "200 OK",
                    json!({ "status": "wipe_local_cache", "wiped": true, "revocation": rev }),
                );
            }
        }
        if prefer_raw {
            let Some(env) = self.suite_face.raw_face_envelopes.get(&emp_code) else {
                return HttpResponse::json("404 Not Found", json!({ "error": "RAW_FACE_NOT_ENROLLED" }));
            };
            if env.revision <= client_rev {
                return HttpResponse::json("200 OK", json!({ "status": "up_to_date", "revision": env.revision }));
            }
            return HttpResponse::json("200 OK", json!({ "status": "download", "version": 2, "envelope": env }));
        }
        let Some(env) = self.suite_face.server_face_envelopes.get(&emp_code) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "FACE_NOT_ENROLLED" }));
        };
        if env.revision <= client_rev {
            return HttpResponse::json("200 OK", json!({ "status": "up_to_date", "revision": env.revision }));
        }
        HttpResponse::json("200 OK", json!({ "status": "download", "version": 1, "envelope": env }))
    }

    fn sf_face_enrol(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(env) = serde_json::from_slice::<EncryptedFaceEnvelope>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_FACE_ENVELOPE" }));
        };
        let emp_key = env.emp_code.trim().to_ascii_uppercase();
        if !self.suite_face.has_active_consent(&emp_key) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FACE_CONSENT_REQUIRED" }));
        }
        if let Err(code) = decrypt_face_template(&self.suite_face.face_master_key, &env) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
        }
        self.suite_face
            .server_face_envelopes
            .insert(emp_key.clone(), env.clone());
        self.log_audit(
            &sess.user_id,
            "face.enrol",
            &emp_key,
            "*",
            now,
            &format!("rev={} device={}", env.revision, env.device_id),
        );
        HttpResponse::json(
            "201 Created",
            json!({
                "stored": true,
                "emp_code": emp_key,
                "revision": env.revision,
                "template_sha256": env.template_sha256,
            }),
        )
    }

    fn sf_face_fetch(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let emp = req
            .query
            .split('&')
            .find_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                (k == "emp_code" && !v.is_empty()).then_some(v)
            })
            .unwrap_or("")
            .to_ascii_uppercase();
        let Some(env) = self.suite_face.server_face_envelopes.get(&emp) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "FACE_NOT_ENROLLED" }));
        };
        HttpResponse::json("200 OK", json!({ "envelope": env }))
    }

    fn sf_face_qr_checkin(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp = v
            .get("emp_code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let qr_token = v.get("qr_token").and_then(Value::as_str).unwrap_or("");
        let Some(outlet) = self.outlets.get(outlet_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        if !verify_attendance_qr(qr_token, outlet_id, &outlet.qr_secret, now, 60) {
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_OR_EXPIRED_QR" }));
        }
        let Some(env) = self.suite_face.server_face_envelopes.get(&emp) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "FACE_NOT_ENROLLED" }));
        };
        let stored = match decrypt_face_template(&self.suite_face.face_master_key, env) {
            Ok(t) => t,
            Err(e) => return HttpResponse::json("500 Internal Server Error", json!({ "error": e })),
        };
        let probe: FaceTemplate = match v
            .get("probe")
            .cloned()
            .ok_or(())
            .and_then(|x| serde_json::from_value(x).map_err(|_| ()))
        {
            Ok(p) => p,
            Err(_) => return HttpResponse::json("400 Bad Request", json!({ "error": "FACE_PROBE_REQUIRED" })),
        };
        let sim = stored.cosine_similarity_x1000(&probe);
        if sim < FACE_MATCH_THRESHOLD_X1000 {
            return HttpResponse::json(
                "401 Unauthorized",
                json!({ "error": "FACE_MISMATCH", "similarity_x1000": sim }),
            );
        }
        self.tools.attendance_logs.push(crate::tools::AttendanceLogRow {
            id: new_uuid_v7(),
            emp_code: emp.clone(),
            outlet_id: outlet_id.to_owned(),
            mode: "face_qr".to_owned(),
            similarity_x1000: sim,
            timestamp_unix: now,
        });
        self.log_audit(&sess.user_id, "attendance.face_qr", &emp, outlet_id, now, "verified");
        HttpResponse::json(
            "200 OK",
            json!({
                "checked_in": true,
                "emp_code": emp,
                "outlet_id": outlet_id,
                "similarity_x1000": sim,
                "qr_verified": true,
                "face_verified": true,
            }),
        )
    }

    fn sf_face_config(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "scope": "attendance_qr_only",
                "config": self.suite_face.face_cfg,
                "raw_templates_count": self.suite_face.raw_face_envelopes.len(),
                "vector_templates_count": self.suite_face.server_face_envelopes.len(),
            }),
        )
    }

    fn sf_face_raw_enrol(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let face_count = v.get("face_count").and_then(Value::as_u64).unwrap_or(1) as usize;
        if face_count != 1 {
            let err = if face_count == 0 { "NO_FACE_DETECTED" } else { "MULTIPLE_FACES_DETECTED" };
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": err }));
        }
        if let Some(box_val) = v.get("face_box") {
            let Ok(box_meta) = serde_json::from_value::<FaceBoxMeta>(box_val.clone()) else {
                return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_FACE_BOX" }));
            };
            if let Err(code) = validate_face_box_for_attendance(&box_meta, &self.suite_face.face_cfg) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
            }
        }
        let env_val = v.get("envelope").cloned().unwrap_or(v);
        let Ok(env) = serde_json::from_value::<EncryptedRawFaceEnvelope>(env_val) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_RAW_FACE_ENVELOPE" }));
        };
        let emp_key = env.emp_code.trim().to_ascii_uppercase();
        if !self.suite_face.has_active_consent(&emp_key) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FACE_CONSENT_REQUIRED" }));
        }
        if let Err(code) = decrypt_raw_face_template(&self.suite_face.face_master_key, &env) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
        }
        self.suite_face
            .raw_face_envelopes
            .insert(emp_key.clone(), env.clone());
        self.log_audit(
            &sess.user_id,
            "face.raw_enrol",
            &emp_key,
            "*",
            now,
            &format!("rev={} len={} device={}", env.revision, env.template_len, env.device_id),
        );
        HttpResponse::json(
            "201 Created",
            json!({
                "stored": true,
                "emp_code": emp_key,
                "version": env.version,
                "revision": env.revision,
                "template_len": env.template_len,
                "template_sha256": env.template_sha256,
            }),
        )
    }

    fn sf_face_raw_fetch(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let emp = req
            .query
            .split('&')
            .find_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                (k == "emp_code" && !v.is_empty()).then_some(v)
            })
            .unwrap_or("")
            .to_ascii_uppercase();
        let Some(env) = self.suite_face.raw_face_envelopes.get(&emp) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "RAW_FACE_NOT_ENROLLED" }));
        };
        HttpResponse::json("200 OK", json!({ "envelope": env }))
    }

    fn sf_face_external_qr_checkin(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp = v
            .get("emp_code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let qr_token = v.get("qr_token").and_then(Value::as_str).unwrap_or("");
        let face_count = v.get("face_count").and_then(Value::as_u64).unwrap_or(1) as usize;
        let similarity_x1000 = v.get("similarity_x1000").and_then(Value::as_i64).unwrap_or(-1);
        let Ok(face_box) = v
            .get("face_box")
            .cloned()
            .ok_or(())
            .and_then(|x| serde_json::from_value::<FaceBoxMeta>(x).map_err(|_| ()))
        else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "FACE_BOX_REQUIRED" }));
        };
        let Some(outlet) = self.outlets.get(outlet_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        let Some(stored_env) = self.suite_face.raw_face_envelopes.get(&emp) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "RAW_FACE_NOT_ENROLLED" }));
        };
        match verify_external_face_qr_attendance(
            &self.suite_face.face_master_key,
            &self.suite_face.face_cfg,
            stored_env,
            face_count,
            &face_box,
            similarity_x1000,
            qr_token,
            outlet_id,
            &outlet.qr_secret,
            now,
        ) {
            Ok(res) => {
                self.tools.attendance_logs.push(crate::tools::AttendanceLogRow {
                    id: new_uuid_v7(),
                    emp_code: res.emp_code.clone(),
                    outlet_id: outlet_id.to_owned(),
                    mode: "face_liveness_qr".to_owned(),
                    similarity_x1000: res.similarity_x1000,
                    timestamp_unix: now,
                });
                self.log_audit(
                    &sess.user_id,
                    "attendance.face_liveness_qr",
                    &res.emp_code,
                    outlet_id,
                    now,
                    &format!("live={} sim={}", res.liveness_x1000, res.similarity_x1000),
                );
                HttpResponse::json(
                    "200 OK",
                    json!({
                        "checked_in": true,
                        "result": res,
                    }),
                )
            }
            Err("INVALID_OR_EXPIRED_ATTENDANCE_QR") | Err("FACE_MISMATCH") => {
                HttpResponse::json("401 Unauthorized", json!({ "error": "FACE_QR_VERIFICATION_FAILED" }))
            }
            Err(code) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
        }
    }
}
