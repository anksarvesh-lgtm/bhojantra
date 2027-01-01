//! Rotating Outlet-Displayed Attendance QR (30s) & Location Verification backend routes:
//! - `POST /v1/attendance/outlet-qr/issue` (256-bit opaque `BJ-ATT:` token, SHA-256 stored only, branded SVG)
//! - `GET  /v1/attendance/outlet-qr/live` (live duty board + pending phone-change requests)
//! - `GET  /v1/attendance/outlet-qr/status` (shift state, midnight rollover, device status, 30-row history)
//! - `POST /v1/attendance/outlet-qr/verify-location` (pre-camera check, radius/accuracy/polygon/mock/teleport)
//! - `POST /v1/attendance/outlet-qr/scan` (full server-verified check-in/out + 1-phone binding + append-only log)
//! - `GET/PUT /v1/attendance/settings` (attendance radius 25-500m, accuracy 10-150m, geofence audit + admin alert)
//! - `GET  /v1/attendance/device-requests` & `POST /v1/attendance/device-requests/{id}/decide` (strict hierarchy + NoSelf)
//! - `POST /v1/attendance/events` (offline clock-in/out sync with idempotency key, <=+120s future, <=14d age, <=24h shift)
//! - `PATCH /v1/attendance/records/{id}` (audited correction with reason, overlap guard & locked-period guard)
//! - `POST /v1/attendance/kitchen-link` (unique kitchen-user-to-employee binding)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param, AttendanceLogRow};
use bhojantra_core::attendance_qr::{
    authorize_device_decision, authorize_manual_attendance_entry, format_outlet_qr_payload,
    parse_outlet_qr_payload, resolve_attendance_shift_date, validate_attendance_settings,
    validate_offline_event_timestamp, verify_attendance_location, ATT_DEVICE_COOKIE_MAX_AGE_SECS,
    ATT_DEVICE_COOKIE_NAME, ATT_DEVICE_HEADER_NAME, DEFAULT_ATTENDANCE_MAX_ACCURACY_M,
    DEFAULT_ATTENDANCE_RADIUS_M, MAX_SHIFT_DURATION_SECS, OUTLET_ATT_QR_TTL_SECS,
};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7};
use bhojantra_core::models::Role;
use bhojantra_core::qr::{render_branded_qr_svg, token_from_32_bytes};
use bhojantra_core::security::{hex_encode, sha256};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutletAttendanceSettings {
    pub attendance_radius_m: f64,
    pub attendance_max_accuracy_m: f64,
    pub shift_start_hhmm: String,
    pub shift_end_hhmm: String,
    pub old_method_enabled: bool,
    pub updated_by: Option<String>,
    pub updated_unix: u64,
}

impl Default for OutletAttendanceSettings {
    fn default() -> Self {
        Self {
            attendance_radius_m: DEFAULT_ATTENDANCE_RADIUS_M,
            attendance_max_accuracy_m: DEFAULT_ATTENDANCE_MAX_ACCURACY_M,
            shift_start_hhmm: "10:00".to_owned(),
            shift_end_hhmm: "18:00".to_owned(),
            old_method_enabled: true,
            updated_by: None,
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutletQrTokenRow {
    pub id: String,
    pub outlet_id: String,
    pub token_sha256: String,
    pub shown_by_user_id: String,
    pub expires_at_unix: u64,
    pub revoked_at_unix: Option<u64>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutletQrScanRow {
    pub id: String,
    pub token_id: String,
    pub outlet_id: String,
    pub emp_code: String,
    pub action: String, // check_in | check_out
    pub distance_m: f64,
    pub accuracy_m: f64,
    pub lat: f64,
    pub lng: f64,
    pub device_id: String,
    pub mock_flag: bool,
    pub scanned_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisteredDeviceRow {
    pub id: String,
    pub emp_code: String,
    pub user_id: Option<String>,
    pub outlet_id: String,
    pub device_token_sha256: String,
    pub device_label: String,
    pub status: String, // active | pending_approval | rejected | revoked
    pub requested_unix: u64,
    pub decided_by: Option<String>,
    pub decided_unix: Option<u64>,
    pub decision_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttendanceShiftRow {
    pub id: String,
    pub outlet_id: String,
    pub emp_code: String,
    pub business_date: String,
    pub check_in_unix: u64,
    pub check_out_unix: Option<u64>,
    pub break_minutes: u32,
    pub method: String,
    pub check_in_key: Option<String>,
    pub check_out_key: Option<String>,
    pub check_in_distance_m: Option<f64>,
    pub check_in_accuracy_m: Option<f64>,
    pub check_in_qr_shown_by: Option<String>,
    pub check_in_device_id: Option<String>,
    pub check_out_distance_m: Option<f64>,
    pub check_out_accuracy_m: Option<f64>,
    pub check_out_qr_shown_by: Option<String>,
    pub check_out_device_id: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeofenceChangeLogRow {
    pub id: String,
    pub outlet_id: String,
    pub changed_by_user_id: String,
    pub changed_by_role: String,
    pub old_value_json: Value,
    pub new_value_json: Value,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminNotificationRow {
    pub id: String,
    pub outlet_id: String,
    pub target_role: String,
    pub category: String,
    pub title: String,
    pub body: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AttendanceQrState {
    pub settings: BTreeMap<String, OutletAttendanceSettings>,
    /// Keyed by `token_sha256` (plaintext tokens are NEVER stored).
    pub tokens: BTreeMap<String, OutletQrTokenRow>,
    /// Append-only scan audit log.
    pub scans: Vec<OutletQrScanRow>,
    pub devices: BTreeMap<String, RegisteredDeviceRow>,
    pub shifts: BTreeMap<String, AttendanceShiftRow>,
    pub geofence_logs: Vec<GeofenceChangeLogRow>,
    pub admin_notifications: Vec<AdminNotificationRow>,
    /// `kitchen_user_id -> (outlet_id, emp_code)`.
    pub kitchen_links: BTreeMap<String, (String, String)>,
}

impl AttendanceQrState {
    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_from(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }

    fn settings_for(&self, outlet_id: &str) -> OutletAttendanceSettings {
        self.settings.get(outlet_id).cloned().unwrap_or_default()
    }

    fn last_scan_for(&self, emp_code: &str) -> Option<(f64, f64, u64)> {
        self.scans
            .iter()
            .rev()
            .find(|s| s.emp_code == emp_code)
            .map(|s| (s.lat, s.lng, s.scanned_unix))
    }

    fn active_device_for(&self, emp_code: &str) -> Option<&RegisteredDeviceRow> {
        self.devices
            .values()
            .find(|d| d.emp_code == emp_code && d.status == "active")
    }

    fn find_open_shift(&self, outlet_id: &str, emp_code: &str, biz_date: &str) -> Option<&AttendanceShiftRow> {
        self.shifts.values().find(|s| {
            s.outlet_id == outlet_id
                && s.emp_code == emp_code
                && s.business_date == biz_date
                && s.check_out_unix.is_none()
        })
    }

    fn find_shift_for_date(&self, outlet_id: &str, emp_code: &str, biz_date: &str) -> Option<&AttendanceShiftRow> {
        self.shifts
            .values()
            .find(|s| s.outlet_id == outlet_id && s.emp_code == emp_code && s.business_date == biz_date)
    }
}

fn mint_256bit_token() -> Result<(String, String), &'static str> {
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw).map_err(|_| "CSPRNG_FAILED")?;
    let tok = token_from_32_bytes(raw);
    let hash = hex_encode(&sha256(tok.as_bytes()));
    Ok((tok, hash))
}

fn read_device_token(req: &HttpRequest, body_tok: Option<&str>) -> Option<String> {
    body_tok
        .map(str::trim)
        .filter(|s| s.len() >= 16 && s.len() <= 160)
        .map(str::to_owned)
        .or_else(|| {
            req.header(ATT_DEVICE_HEADER_NAME)
                .map(str::trim)
                .filter(|s| s.len() >= 16 && s.len() <= 160)
                .map(str::to_owned)
        })
}

fn prev_ist_date(now_unix: u64) -> String {
    let dt = DateTime::<Utc>::from_timestamp(now_unix.saturating_sub(86_400) as i64, 0)
        .unwrap_or_else(Utc::now);
    business_date_ist(dt, 0).to_string()
}

fn suggest_action(row: Option<&AttendanceShiftRow>) -> &'static str {
    match row {
        None => "check_in",
        Some(r) if r.check_out_unix.is_none() => "check_out",
        Some(_) => "completed",
    }
}

impl ServerState {
    pub(crate) fn dispatch_outlet_attendance_qr(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("POST", "/v1/attendance/outlet-qr/issue") => self.aqr_issue(req, now),
            ("GET", "/v1/attendance/outlet-qr/live") => self.aqr_live(req, now),
            ("GET", "/v1/attendance/outlet-qr/status") => self.aqr_status(req, now),
            ("POST", "/v1/attendance/outlet-qr/verify-location") => {
                self.aqr_verify_location(req, now)
            }
            ("POST", "/v1/attendance/outlet-qr/scan") => self.aqr_scan(req, now),
            ("GET", "/v1/attendance/settings") => self.aqr_get_settings(req, now),
            ("PUT", "/v1/attendance/settings") => self.aqr_put_settings(req, now),
            ("GET", "/v1/attendance/device-requests") => self.aqr_list_devices(req, now),
            ("POST", "/v1/attendance/events") => self.aqr_offline_event(req, now),
            ("POST", "/v1/attendance/kitchen-link") => self.aqr_kitchen_link(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/attendance/device-requests/") {
                    if let Some(id) = rest.strip_suffix("/decide") {
                        if m == "POST" {
                            return Some(self.aqr_decide_device(req, id, now));
                        }
                    }
                } else if let Some(id) = p.strip_prefix("/v1/attendance/records/") {
                    if m == "PATCH" {
                        return Some(self.aqr_correct_record(req, id, now));
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn aqr_issue(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
                json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }),
            );
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let Some(outlet) = self.outlets.get(outlet_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        let (raw_tok, hash) = match mint_256bit_token() {
            Ok(t) => t,
            Err(e) => return HttpResponse::json("500 Internal Server Error", json!({ "error": e })),
        };
        let id = new_uuid_v7();
        let exp = now.saturating_add(OUTLET_ATT_QR_TTL_SECS);
        self.att_qr.tokens.insert(
            hash.clone(),
            OutletQrTokenRow {
                id: id.clone(),
                outlet_id: outlet_id.to_owned(),
                token_sha256: hash,
                shown_by_user_id: sess.user_id.clone(),
                expires_at_unix: exp,
                revoked_at_unix: None,
                created_unix: now,
            },
        );
        let payload = format_outlet_qr_payload(&raw_tok);
        let svg = render_branded_qr_svg(&payload).unwrap_or_default();
        self.log_audit(
            &sess.user_id,
            "issue_outlet_attendance_qr",
            &id,
            outlet_id,
            now,
            &format!("ttl={OUTLET_ATT_QR_TTL_SECS}s"),
        );
        HttpResponse::json(
            "201 Created",
            json!({
                "ok": true,
                "token_id": id,
                "outlet_name": outlet.name,
                "payload": payload,
                "svg": svg,
                "expires_at_unix": exp,
                "ttl_secs": OUTLET_ATT_QR_TTL_SECS,
            }),
        )
    }

    fn aqr_live(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !matches!(
            sess.role,
            Role::Founder | Role::Owner | Role::Admin | Role::Manager
        ) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, 0).to_string();
        let prev = prev_ist_date(now);
        let roster: Vec<Value> = self
            .tools
            .employees
            .values()
            .filter(|e| e.active && e.outlet_id == oid)
            .map(|e| {
                let row = self
                    .att_qr
                    .find_shift_for_date(oid, &e.emp_code, &today)
                    .or_else(|| self.att_qr.find_open_shift(oid, &e.emp_code, &prev));
                let duty_status = match row {
                    Some(r) if r.check_out_unix.is_none() => "on_duty",
                    Some(_) => "checked_out",
                    None => "not_checked_in",
                };
                json!({
                    "emp_code": e.emp_code,
                    "full_name": e.full_name,
                    "duty_status": duty_status,
                    "shift": row,
                })
            })
            .collect();
        let pending_devices: Vec<_> = self
            .att_qr
            .devices
            .values()
            .filter(|d| d.outlet_id == oid && d.status == "pending_approval")
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": oid,
                "business_date": today,
                "attendance": roster,
                "pending_device_requests": pending_devices,
            }),
        )
    }

    fn aqr_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        let emp_code = query_param(req, "emp_code")
            .unwrap_or(&sess.user_id)
            .trim()
            .to_ascii_uppercase();
        let Some(outlet) = self.outlets.get(oid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        let cfg = self.att_qr.settings_for(oid);
        let prev = prev_ist_date(now);
        let open_prev = self.att_qr.find_open_shift(oid, &emp_code, &prev);
        let (shift_date, attached_prev) = resolve_attendance_shift_date(
            now,
            &cfg.shift_start_hhmm,
            &cfg.shift_end_hhmm,
            open_prev.map(|r| r.business_date.as_str()),
        );
        let cur = if attached_prev {
            open_prev
        } else {
            self.att_qr.find_shift_for_date(oid, &emp_code, &shift_date)
        };
        let dev_tok = read_device_token(req, None);
        let device_status = match (self.att_qr.active_device_for(&emp_code), dev_tok.as_deref()) {
            (None, _) => "unregistered",
            (Some(d), Some(raw)) if hex_encode(&sha256(raw.as_bytes())) == d.device_token_sha256 => "registered",
            (Some(_), _) => "mismatch",
        };
        let history: Vec<_> = self
            .att_qr
            .shifts
            .values()
            .filter(|s| s.outlet_id == oid && s.emp_code == emp_code)
            .rev()
            .take(30)
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "ok": true,
                "outlet_id": oid,
                "outlet_name": outlet.name,
                "emp_code": emp_code,
                "business_date": shift_date,
                "attached_prev_shift": attached_prev,
                "suggested_action": suggest_action(cur),
                "attendance_radius_m": cfg.attendance_radius_m,
                "attendance_max_accuracy_m": cfg.attendance_max_accuracy_m,
                "device_status": device_status,
                "history": history,
            }),
        )
    }

    fn aqr_verify_location(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let emp_code = v
            .get("emp_code")
            .and_then(Value::as_str)
            .unwrap_or(&sess.user_id)
            .trim()
            .to_ascii_uppercase();
        let Some(outlet) = self.outlets.get(oid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        let cfg = self.att_qr.settings_for(oid);
        let lat = v.get("lat").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let lng = v.get("lng").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let acc = v.get("accuracy_m").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let loc_ok = match verify_attendance_location(
            Some(outlet.lat),
            Some(outlet.lng),
            cfg.attendance_radius_m,
            cfg.attendance_max_accuracy_m,
            &outlet.polygon_vertices,
            lat,
            lng,
            acc,
            self.att_qr.last_scan_for(&emp_code),
            now,
        ) {
            Ok(ok) => ok,
            Err(e) => {
                return HttpResponse::json(
                    "400 Bad Request",
                    json!({ "error": e.code(), "message": e.user_message() }),
                );
            }
        };
        let prev = prev_ist_date(now);
        let open_prev = self.att_qr.find_open_shift(oid, &emp_code, &prev);
        let (shift_date, attached_prev) = resolve_attendance_shift_date(
            now,
            &cfg.shift_start_hhmm,
            &cfg.shift_end_hhmm,
            open_prev.map(|r| r.business_date.as_str()),
        );
        let cur = if attached_prev {
            open_prev
        } else {
            self.att_qr.find_shift_for_date(oid, &emp_code, &shift_date)
        };
        HttpResponse::json(
            "200 OK",
            json!({
                "ok": true,
                "outlet_name": outlet.name,
                "distance_m": loc_ok.distance_m,
                "accuracy_m": loc_ok.accuracy_m,
                "mode": loc_ok.mode,
                "mock_flag": loc_ok.mock_flag,
                "business_date": shift_date,
                "attached_prev_shift": attached_prev,
                "suggested_action": suggest_action(cur),
            }),
        )
    }

    fn aqr_scan(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let emp_code = v
            .get("emp_code")
            .and_then(Value::as_str)
            .unwrap_or(&sess.user_id)
            .trim()
            .to_ascii_uppercase();
        let action = v.get("action").and_then(Value::as_str).unwrap_or("check_in");
        if !matches!(action, "check_in" | "check_out") {
            return HttpResponse::json("400 Bad Request", json!({ "error": "ATT_INVALID_ACTION" }));
        }
        let raw_payload = v.get("raw_token").and_then(Value::as_str).unwrap_or("");
        let raw_tok = match parse_outlet_qr_payload(raw_payload) {
            Ok(t) => t,
            Err(code) => return HttpResponse::json("400 Bad Request", json!({ "error": code })),
        };
        let tok_hash = hex_encode(&sha256(raw_tok.as_bytes()));
        let Some(qr) = self.att_qr.tokens.get(&tok_hash).cloned() else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "ATT_QR_INVALID" }));
        };
        if qr.outlet_id != oid {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ATT_QR_WRONG_OUTLET" }));
        }
        if qr.revoked_at_unix.is_some() || now > qr.expires_at_unix {
            return HttpResponse::json("400 Bad Request", json!({ "error": "ATT_QR_EXPIRED" }));
        }
        let Some(outlet) = self.outlets.get(oid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };

        // One registered phone per employee (second phone opens pending_approval request)
        let presented_dev = read_device_token(req, v.get("device_token").and_then(Value::as_str));
        let dev_label = v
            .get("device_label")
            .and_then(Value::as_str)
            .unwrap_or("Staff Device")
            .to_owned();
        let mut device_enrolled_now = false;
        let mut emit_dev_cookie: Option<String> = None;
        let device_id = if let Some(active) = self.att_qr.active_device_for(&emp_code).cloned() {
            let ok_match = presented_dev
                .as_deref()
                .is_some_and(|raw| hex_encode(&sha256(raw.as_bytes())) == active.device_token_sha256);
            if !ok_match {
                let (cand_raw, cand_hash) = match presented_dev {
                    Some(existing) => {
                        let h = hex_encode(&sha256(existing.as_bytes()));
                        (existing, h)
                    }
                    None => match mint_256bit_token() {
                        Ok(pair) => pair,
                        Err(e) => {
                            return HttpResponse::json("500 Internal Server Error", json!({ "error": e }));
                        }
                    },
                };
                if !self
                    .att_qr
                    .devices
                    .values()
                    .any(|d| d.device_token_sha256 == cand_hash)
                {
                    let req_id = new_uuid_v7();
                    self.att_qr.devices.insert(
                        req_id.clone(),
                        RegisteredDeviceRow {
                            id: req_id,
                            emp_code: emp_code.clone(),
                            user_id: Some(sess.user_id.clone()),
                            outlet_id: oid.to_owned(),
                            device_token_sha256: cand_hash,
                            device_label: dev_label,
                            status: "pending_approval".to_owned(),
                            requested_unix: now,
                            decided_by: None,
                            decided_unix: None,
                            decision_note: None,
                        },
                    );
                }
                return HttpResponse::json(
                    "403 Forbidden",
                    json!({ "error": "ATT_DEVICE_NOT_APPROVED", "device_token": cand_raw }),
                );
            }
            active.id
        } else {
            let (new_raw, new_hash) = match presented_dev {
                Some(r) => {
                    let h = hex_encode(&sha256(r.as_bytes()));
                    (r, h)
                }
                None => match mint_256bit_token() {
                    Ok(pair) => pair,
                    Err(e) => {
                        return HttpResponse::json("500 Internal Server Error", json!({ "error": e }));
                    }
                },
            };
            let id = new_uuid_v7();
            self.att_qr.devices.insert(
                id.clone(),
                RegisteredDeviceRow {
                    id: id.clone(),
                    emp_code: emp_code.clone(),
                    user_id: Some(sess.user_id.clone()),
                    outlet_id: oid.to_owned(),
                    device_token_sha256: new_hash,
                    device_label: dev_label,
                    status: "active".to_owned(),
                    requested_unix: now,
                    decided_by: None,
                    decided_unix: Some(now),
                    decision_note: Some("First-time auto-enrollment".to_owned()),
                },
            );
            emit_dev_cookie = Some(new_raw);
            device_enrolled_now = true;
            id
        };

        // Re-verify GPS + accuracy + polygon + mock + impossible travel server-side
        let cfg = self.att_qr.settings_for(oid);
        let lat = v.get("lat").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let lng = v.get("lng").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let acc = v.get("accuracy_m").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let loc_ok = match verify_attendance_location(
            Some(outlet.lat),
            Some(outlet.lng),
            cfg.attendance_radius_m,
            cfg.attendance_max_accuracy_m,
            &outlet.polygon_vertices,
            lat,
            lng,
            acc,
            self.att_qr.last_scan_for(&emp_code),
            now,
        ) {
            Ok(ok) => ok,
            Err(e) => {
                return HttpResponse::json(
                    "400 Bad Request",
                    json!({ "error": e.code(), "message": e.user_message() }),
                );
            }
        };

        // Once per employee per QR token
        if self
            .att_qr
            .scans
            .iter()
            .any(|s| s.token_id == qr.id && s.emp_code == emp_code)
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "ATT_QR_ALREADY_SCANNED" }));
        }

        // Midnight-crossing shift date resolution
        let prev = prev_ist_date(now);
        let open_prev_id = self
            .att_qr
            .find_open_shift(oid, &emp_code, &prev)
            .map(|r| (r.id.clone(), r.business_date.clone()));
        let (shift_date, attached_prev) = resolve_attendance_shift_date(
            now,
            &cfg.shift_start_hhmm,
            &cfg.shift_end_hhmm,
            open_prev_id.as_ref().map(|(_, d)| d.as_str()),
        );

        let existing_id = if attached_prev {
            open_prev_id.map(|(id, _)| id)
        } else {
            self.att_qr
                .find_shift_for_date(oid, &emp_code, &shift_date)
                .map(|r| r.id.clone())
        };

        if action == "check_in" {
            if existing_id.is_some() {
                return HttpResponse::json("409 Conflict", json!({ "error": "ATT_DUPLICATE_CHECK_IN" }));
            }
            let sid = new_uuid_v7();
            self.att_qr.shifts.insert(
                sid.clone(),
                AttendanceShiftRow {
                    id: sid,
                    outlet_id: oid.to_owned(),
                    emp_code: emp_code.clone(),
                    business_date: shift_date.clone(),
                    check_in_unix: now,
                    check_out_unix: None,
                    break_minutes: 0,
                    method: "outlet_qr".to_owned(),
                    check_in_key: None,
                    check_out_key: None,
                    check_in_distance_m: Some(loc_ok.distance_m),
                    check_in_accuracy_m: Some(loc_ok.accuracy_m),
                    check_in_qr_shown_by: Some(qr.shown_by_user_id.clone()),
                    check_in_device_id: Some(device_id.clone()),
                    check_out_distance_m: None,
                    check_out_accuracy_m: None,
                    check_out_qr_shown_by: None,
                    check_out_device_id: None,
                    note: String::new(),
                },
            );
        } else {
            let Some(sid) = existing_id else {
                return HttpResponse::json("409 Conflict", json!({ "error": "ATT_NO_OPEN_SHIFT" }));
            };
            let shift = self.att_qr.shifts.get_mut(&sid).expect("checked");
            if shift.check_out_unix.is_some() {
                return HttpResponse::json("409 Conflict", json!({ "error": "ATT_DUPLICATE_CHECK_OUT" }));
            }
            shift.check_out_unix = Some(now);
            shift.check_out_distance_m = Some(loc_ok.distance_m);
            shift.check_out_accuracy_m = Some(loc_ok.accuracy_m);
            shift.check_out_qr_shown_by = Some(qr.shown_by_user_id.clone());
            shift.check_out_device_id = Some(device_id.clone());
        }

        // Append-only scan audit row + unified HR attendance log
        self.att_qr.scans.push(OutletQrScanRow {
            id: new_uuid_v7(),
            token_id: qr.id,
            outlet_id: oid.to_owned(),
            emp_code: emp_code.clone(),
            action: action.to_owned(),
            distance_m: loc_ok.distance_m,
            accuracy_m: loc_ok.accuracy_m,
            lat,
            lng,
            device_id: device_id.clone(),
            mock_flag: loc_ok.mock_flag,
            scanned_unix: now,
        });
        self.tools.attendance_logs.push(AttendanceLogRow {
            id: new_uuid_v7(),
            emp_code: emp_code.clone(),
            outlet_id: oid.to_owned(),
            mode: "outlet_qr_30s".to_owned(),
            similarity_x1000: 0,
            timestamp_unix: now,
        });
        let mut resp = HttpResponse::json(
            "200 OK",
            json!({
                "ok": true,
                "event": action,
                "outlet_name": outlet.name,
                "emp_code": emp_code,
                "business_date": shift_date,
                "attached_prev_shift": attached_prev,
                "distance_m": loc_ok.distance_m,
                "accuracy_m": loc_ok.accuracy_m,
                "mode": loc_ok.mode,
                "mock_flag": loc_ok.mock_flag,
                "device_enrolled_now": device_enrolled_now,
                "method": "outlet_qr",
            }),
        );
        if let Some(tok) = emit_dev_cookie {
            resp = resp.with_header(
                "Set-Cookie",
                format!("{ATT_DEVICE_COOKIE_NAME}={tok}; HttpOnly; Secure; SameSite=Lax; Max-Age={ATT_DEVICE_COOKIE_MAX_AGE_SECS}; Path=/"),
            );
        }
        resp
    }

    fn aqr_get_settings(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        let cfg = self.att_qr.settings_for(oid);
        let outlet = self.outlets.get(oid);
        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": oid,
                "settings": cfg,
                "polygon_vertices": outlet.map(|o| &o.polygon_vertices),
                "geofence_logs_count": self.att_qr.geofence_logs.iter().filter(|l| l.outlet_id == oid).count(),
            }),
        )
    }

    fn aqr_put_settings(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !matches!(
            sess.role,
            Role::Founder | Role::Owner | Role::Admin | Role::Manager
        ) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let old = self.att_qr.settings_for(oid);
        let radius = v
            .get("attendance_radius_m")
            .and_then(Value::as_f64)
            .unwrap_or(old.attendance_radius_m);
        let max_acc = v
            .get("attendance_max_accuracy_m")
            .and_then(Value::as_f64)
            .unwrap_or(old.attendance_max_accuracy_m);
        if let Err(msg) = validate_attendance_settings(radius, max_acc) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": msg }));
        }
        let keep_old = match v.get("old_method_enabled").and_then(Value::as_bool) {
            Some(flag) if sess.role.is_super() => flag,
            _ => old.old_method_enabled,
        };
        let updated = OutletAttendanceSettings {
            attendance_radius_m: radius,
            attendance_max_accuracy_m: max_acc,
            shift_start_hhmm: v
                .get("shift_start_hhmm")
                .and_then(Value::as_str)
                .unwrap_or(&old.shift_start_hhmm)
                .to_owned(),
            shift_end_hhmm: v
                .get("shift_end_hhmm")
                .and_then(Value::as_str)
                .unwrap_or(&old.shift_end_hhmm)
                .to_owned(),
            old_method_enabled: keep_old,
            updated_by: Some(sess.user_id.clone()),
            updated_unix: now,
        };
        self.att_qr.geofence_logs.push(GeofenceChangeLogRow {
            id: new_uuid_v7(),
            outlet_id: oid.to_owned(),
            changed_by_user_id: sess.user_id.clone(),
            changed_by_role: format!("{:?}", sess.role),
            old_value_json: serde_json::to_value(&old).unwrap_or(Value::Null),
            new_value_json: serde_json::to_value(&updated).unwrap_or(Value::Null),
            created_unix: now,
        });
        for target in ["admin", "founder"] {
            self.att_qr.admin_notifications.push(AdminNotificationRow {
                id: new_uuid_v7(),
                outlet_id: oid.to_owned(),
                target_role: target.to_owned(),
                category: "geofence_update".to_owned(),
                title: "Attendance geofence updated".to_owned(),
                body: format!("Outlet {oid} updated to radius {radius:.0} m, max accuracy {max_acc:.0} m"),
                created_unix: now,
            });
        }
        self.att_qr.settings.insert(oid.to_owned(), updated.clone());
        HttpResponse::json("200 OK", json!({ "ok": true, "settings": updated }))
    }

    fn aqr_list_devices(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id").unwrap_or("");
        if oid.is_empty() || oid.eq_ignore_ascii_case("ALL") {
            if !sess.role.is_global_access() {
                return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
            }
            let list: Vec<_> = self
                .att_qr
                .devices
                .values()
                .filter(|d| d.status == "pending_approval")
                .collect();
            return HttpResponse::json("200 OK", json!({ "requests": list }));
        }
        let list: Vec<_> = self
            .att_qr
            .devices
            .values()
            .filter(|d| d.outlet_id == oid && d.status == "pending_approval")
            .collect();
        HttpResponse::json("200 OK", json!({ "requests": list }))
    }

    fn aqr_decide_device(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let decision = v.get("decision").and_then(Value::as_str).unwrap_or("");
        if !matches!(decision, "approve" | "reject") {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_DECISION" }));
        }
        let note = v.get("note").and_then(Value::as_str).map(str::to_owned);
        let Some(dev) = self.att_qr.devices.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "DEVICE_REQUEST_NOT_FOUND" }));
        };
        if dev.status != "pending_approval" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_DECIDED" }));
        }
        let target_role = dev
            .user_id
            .as_deref()
            .and_then(|uid| self.auth.accounts.get(uid))
            .map(|a| a.role);
        if let Err(code) =
            authorize_device_decision(sess.role, &sess.user_id, dev.user_id.as_deref(), target_role)
        {
            return HttpResponse::json("403 Forbidden", json!({ "error": code }));
        }
        if decision == "approve" {
            for row in self.att_qr.devices.values_mut() {
                if row.emp_code == dev.emp_code && row.status == "active" {
                    row.status = "revoked".to_owned();
                    row.decided_by = Some(sess.user_id.clone());
                    row.decided_unix = Some(now);
                    row.decision_note = Some("Replaced by approved phone".to_owned());
                }
            }
            if let Some(target) = self.att_qr.devices.get_mut(id) {
                target.status = "active".to_owned();
                target.decided_by = Some(sess.user_id.clone());
                target.decided_unix = Some(now);
                target.decision_note = note;
            }
        } else if let Some(target) = self.att_qr.devices.get_mut(id) {
            target.status = "rejected".to_owned();
            target.decided_by = Some(sess.user_id.clone());
            target.decided_unix = Some(now);
            target.decision_note = note;
        }
        self.log_audit(&sess.user_id, "attendance.device_decide", id, &dev.outlet_id, now, decision);
        HttpResponse::json("200 OK", json!({ "ok": true, "decision": decision }))
    }

    fn aqr_offline_event(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        let oid = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let emp_code = v
            .get("emp_code")
            .and_then(Value::as_str)
            .unwrap_or(&sess.user_id)
            .trim()
            .to_ascii_uppercase();
        let at_unix = v.get("at_unix").and_then(Value::as_u64).unwrap_or(0);
        let idem_key = v.get("idempotency_key").and_then(Value::as_str).unwrap_or("").trim();
        if idem_key.len() < 8 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "IDEMPOTENCY_KEY_MIN_8" }));
        }
        if let Err(code) = validate_offline_event_timestamp(at_unix, now) {
            return HttpResponse::json("400 Bad Request", json!({ "error": code }));
        }
        let dt = DateTime::<Utc>::from_timestamp(at_unix as i64, 0).unwrap_or_else(Utc::now);
        let bdate = business_date_ist(dt, 0).to_string();
        if self.tools.is_period_locked(oid, &month_key_from_date(&bdate)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        if let Some(dup) = self.att_qr.shifts.values().find(|s| {
            s.emp_code == emp_code
                && ((kind == "IN" && s.check_in_key.as_deref() == Some(idem_key))
                    || (kind == "OUT" && s.check_out_key.as_deref() == Some(idem_key)))
        }) {
            return HttpResponse::json("200 OK", json!({ "idempotent_replay": true, "shift": dup }));
        }
        match kind {
            "IN" => {
                if self.att_qr.shifts.values().any(|s| s.emp_code == emp_code && s.check_out_unix.is_none()) {
                    return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_CLOCKED_IN" }));
                }
                if self.att_qr.shifts.values().any(|s| {
                    s.emp_code == emp_code
                        && s.check_in_unix <= at_unix
                        && s.check_out_unix.is_some_and(|out| out > at_unix)
                }) {
                    return HttpResponse::json("409 Conflict", json!({ "error": "SHIFT_OVERLAP" }));
                }
                let sid = new_uuid_v7();
                let row = AttendanceShiftRow {
                    id: sid.clone(),
                    outlet_id: oid.to_owned(),
                    emp_code,
                    business_date: bdate,
                    check_in_unix: at_unix,
                    check_out_unix: None,
                    break_minutes: 0,
                    method: "offline_sync".to_owned(),
                    check_in_key: Some(idem_key.to_owned()),
                    check_out_key: None,
                    check_in_distance_m: None,
                    check_in_accuracy_m: None,
                    check_in_qr_shown_by: None,
                    check_in_device_id: None,
                    check_out_distance_m: None,
                    check_out_accuracy_m: None,
                    check_out_qr_shown_by: None,
                    check_out_device_id: None,
                    note: v.get("note").and_then(Value::as_str).unwrap_or("").to_owned(),
                };
                self.att_qr.shifts.insert(sid, row.clone());
                HttpResponse::json("201 Created", json!({ "shift": row }))
            }
            "OUT" => {
                let open_id = self
                    .att_qr
                    .shifts
                    .iter()
                    .find(|(_, s)| s.emp_code == emp_code && s.check_out_unix.is_none())
                    .map(|(k, _)| k.clone());
                let Some(sid) = open_id else {
                    return HttpResponse::json("409 Conflict", json!({ "error": "NOT_CLOCKED_IN" }));
                };
                let shift = self.att_qr.shifts.get_mut(&sid).expect("checked");
                if at_unix <= shift.check_in_unix {
                    return HttpResponse::json("400 Bad Request", json!({ "error": "CLOCK_OUT_BEFORE_IN" }));
                }
                if at_unix - shift.check_in_unix > MAX_SHIFT_DURATION_SECS {
                    return HttpResponse::json("400 Bad Request", json!({ "error": "SHIFT_EXCEEDS_24H" }));
                }
                shift.check_out_unix = Some(at_unix);
                shift.check_out_key = Some(idem_key.to_owned());
                if let Some(bm) = v.get("break_minutes").and_then(Value::as_u64) {
                    shift.break_minutes = bm.min(480) as u32;
                }
                HttpResponse::json("200 OK", json!({ "shift": shift }))
            }
            _ => HttpResponse::json("400 Bad Request", json!({ "error": "TYPE_MUST_BE_IN_OR_OUT" })),
        }
    }

    fn aqr_correct_record(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("").trim();
        if reason.len() < 3 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "CORRECTION_REASON_REQUIRED" }));
        }
        let Some(rec) = self.att_qr.shifts.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ATTENDANCE_RECORD_NOT_FOUND" }));
        };
        if let Err(code) = authorize_manual_attendance_entry(sess.role, &sess.user_id, None, false) {
            return HttpResponse::json("403 Forbidden", json!({ "error": code }));
        }
        if self
            .tools
            .is_period_locked(&rec.outlet_id, &month_key_from_date(&rec.business_date))
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        let next_in = v.get("check_in_unix").and_then(Value::as_u64).unwrap_or(rec.check_in_unix);
        let next_out = match v.get("check_out_unix") {
            Some(Value::Null) => None,
            Some(x) => x.as_u64(),
            None => rec.check_out_unix,
        };
        if next_in > now + 60 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "CLOCK_IN_IN_FUTURE" }));
        }
        if let Some(co) = next_out {
            if co > now + 60 || co <= next_in || co - next_in > MAX_SHIFT_DURATION_SECS {
                return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_CLOCK_OUT" }));
            }
        }
        let shift = self.att_qr.shifts.get_mut(id).expect("checked");
        shift.check_in_unix = next_in;
        shift.check_out_unix = next_out;
        if let Some(bm) = v.get("break_minutes").and_then(Value::as_u64) {
            shift.break_minutes = bm.min(480) as u32;
        }
        if let Some(n) = v.get("note").and_then(Value::as_str) {
            shift.note = n.to_owned();
        }
        let snap = shift.clone();
        self.log_audit(
            &sess.user_id,
            "attendance.corrected",
            id,
            &snap.outlet_id,
            now,
            &format!("reason={reason} in:{}->{next_in}", rec.check_in_unix),
        );
        HttpResponse::json("200 OK", json!({ "shift": snap }))
    }

    fn aqr_kitchen_link(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !matches!(
            sess.role,
            Role::Founder | Role::Owner | Role::Admin | Role::Manager
        ) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let kuid = v.get("kitchen_user_id").and_then(Value::as_str).unwrap_or("").trim();
        let oid = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let emp_code = v.get("emp_code").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        if kuid.is_empty() || emp_code.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "KITCHEN_USER_AND_EMP_REQUIRED" }));
        }
        if self
            .att_qr
            .kitchen_links
            .iter()
            .any(|(k, (_, ec))| k != kuid && ec == &emp_code)
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "EMP_ALREADY_LINKED" }));
        }
        self.att_qr
            .kitchen_links
            .insert(kuid.to_owned(), (oid.to_owned(), emp_code.clone()));
        self.log_audit(&sess.user_id, "kitchen.link_employee", kuid, oid, now, &emp_code);
        HttpResponse::json("200 OK", json!({ "ok": true, "kitchen_user_id": kuid, "emp_code": emp_code }))
    }
}
