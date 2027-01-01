//! External HR & Accounting REST Bridge (`hrms` & `erpnext` isolated adapters over loopback HTTP).
//! - Core stays 100% pure Rust (`std::net::TcpStream`, zero extra crates).
//! - Strict loopback SSRF guard (`127.0.0.1` / `localhost` only).
//! - Credentials are read strictly from environment variable names (`Authorization: token key:secret`)
//!   and NEVER written to disk or echoed in API responses.
//! - Desktop-only messaging bridges (`notify-leave-decision`, `notify-alert`) compile out cleanly
//!   on Android (`#[cfg(not(target_os = "android"))]`), while HR & Accounting sync APIs work
//!   identically across Android, Windows, and macOS.
//! - Atomic persistence: `BHOJANTRA_DATA_DIR/bhojantra_integrations_ext.json` (DDL mirror: 068).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, BillingState, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::xlsx_io::format_paise_inr_exact;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

const MAX_SYNC_LOGS: usize = 500;

fn default_hrms_url() -> String { "http://127.0.0.1:8001".to_owned() }
fn default_erpnext_url() -> String { "http://127.0.0.1:8002".to_owned() }
fn default_company() -> String { "BHOJANTRA".to_owned() }
fn default_hrms_key_env() -> String { "BHOJANTRA_HRMS_API_KEY".to_owned() }
fn default_hrms_secret_env() -> String { "BHOJANTRA_HRMS_API_SECRET".to_owned() }
fn default_erp_key_env() -> String { "BHOJANTRA_ERPNEXT_API_KEY".to_owned() }
fn default_erp_secret_env() -> String { "BHOJANTRA_ERPNEXT_API_SECRET".to_owned() }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalServiceConfig {
    pub enabled: bool,
    pub base_url: String,
    pub company: String,
    pub api_key_env: String,
    pub api_secret_env: String,
    pub cost_center: String,
    pub last_sync_unix: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationSyncRecord {
    pub id: String,
    pub system: String,    // hrms | erpnext | openwa
    pub direction: String, // push | pull | notify | dry_run
    pub doctype: String,
    pub local_id: String,
    pub remote_name: Option<String>,
    pub status: String, // synced | skipped | failed | preview
    pub idempotency_key: String,
    pub error: Option<String>,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationsExtState {
    pub hrms: ExternalServiceConfig,
    pub erpnext: ExternalServiceConfig,
    pub idempotency_map: BTreeMap<String, String>,
    pub sync_log: Vec<IntegrationSyncRecord>,
}

impl Default for IntegrationsExtState {
    fn default() -> Self {
        Self {
            hrms: ExternalServiceConfig {
                enabled: false,
                base_url: default_hrms_url(),
                company: default_company(),
                api_key_env: default_hrms_key_env(),
                api_secret_env: default_hrms_secret_env(),
                cost_center: "Main - BJ".to_owned(),
                last_sync_unix: None,
            },
            erpnext: ExternalServiceConfig {
                enabled: false,
                base_url: default_erpnext_url(),
                company: default_company(),
                api_key_env: default_erp_key_env(),
                api_secret_env: default_erp_secret_env(),
                cost_center: "Main - BJ".to_owned(),
                last_sync_unix: None,
            },
            idempotency_map: BTreeMap::new(),
            sync_log: Vec::new(),
        }
    }
}

impl IntegrationsExtState {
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

    fn push_log(&mut self, rec: IntegrationSyncRecord) {
        self.sync_log.push(rec);
        if self.sync_log.len() > MAX_SYNC_LOGS {
            let drop_n = self.sync_log.len() - MAX_SYNC_LOGS;
            self.sync_log.drain(0..drop_n);
        }
    }
}

fn validate_loopback_base_url(raw: &str) -> Result<String, &'static str> {
    let t = raw.trim().trim_end_matches('/');
    if t.starts_with("http://127.0.0.1:")
        || t.starts_with("http://localhost:")
        || t.starts_with("https://127.0.0.1:")
        || t.starts_with("https://localhost:")
    {
        Ok(t.to_owned())
    } else {
        Err("ADAPTER_URL_MUST_BE_LOOPBACK_ONLY")
    }
}

fn valid_env_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn pct_encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn paise_to_rupees_f64(paise: i64) -> f64 {
    (paise as f64) / 100.0
}

fn unix_to_ist_date(ts: u64) -> String {
    let dt = DateTime::<Utc>::from_timestamp(ts as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES)
        .format("%Y-%m-%d")
        .to_string()
}

/// Minimal pure-Rust Frappe/REST loopback client (`Authorization: token <key>:<secret>`).
struct FrappeRestClient {
    base_url: String,
    api_key: String,
    api_secret: String,
    timeout_ms: u64,
}

impl FrappeRestClient {
    fn from_config(cfg: &ExternalServiceConfig) -> Result<Self, &'static str> {
        let valid_url = validate_loopback_base_url(&cfg.base_url)?;
        let api_key = std::env::var(&cfg.api_key_env)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .ok_or("ADAPTER_API_KEY_NOT_SET")?;
        let api_secret = std::env::var(&cfg.api_secret_env)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .ok_or("ADAPTER_API_SECRET_NOT_SET")?;
        Ok(Self {
            base_url: valid_url,
            api_key,
            api_secret,
            timeout_ms: 4_000,
        })
    }

    fn request(&self, method: &str, path: &str, body_val: Option<Value>) -> Result<Value, String> {
        let stripped = self
            .base_url
            .strip_prefix("http://")
            .ok_or_else(|| "Plain loopback HTTP required for local adapter".to_owned())?;
        let host_port = if let Some(rest) = stripped.strip_prefix("localhost:") {
            format!("127.0.0.1:{rest}")
        } else {
            stripped.to_owned()
        };
        let addr: SocketAddr = host_port
            .parse()
            .map_err(|_| format!("Invalid loopback address: {host_port}"))?;
        let payload = body_val.map(|v| v.to_string()).unwrap_or_default();
        let timeout = Duration::from_millis(self.timeout_ms);

        let mut stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| format!("Adapter connect failed ({addr}): {e}"))?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host_port}\r\nAuthorization: token {}:{}\r\nAccept: application/json\r\nConnection: close\r\n",
            self.api_key, self.api_secret
        );
        if !payload.is_empty() {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            ));
        } else {
            req.push_str("\r\n");
        }
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("Adapter write failed: {e}"))?;
        stream
            .flush()
            .map_err(|e| format!("Adapter flush failed: {e}"))?;

        let mut buf = Vec::with_capacity(4096);
        let _ = stream.read_to_end(&mut buf);
        let raw = String::from_utf8_lossy(&buf);
        let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
        let status_line = head.lines().next().unwrap_or("");
        let code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        let parsed: Value = serde_json::from_str(body).unwrap_or_else(|_| json!({ "raw": body }));
        if (200..300).contains(&code) {
            Ok(parsed)
        } else {
            Err(format!("Adapter HTTP {code} ({status_line}): {body}"))
        }
    }

    fn create_resource(&self, doctype: &str, doc: Value) -> Result<String, String> {
        let path = format!("/api/resource/{}", pct_encode_path(doctype));
        let resp = self.request("POST", &path, Some(doc))?;
        let name = resp
            .get("data")
            .and_then(|d| d.get("name"))
            .or_else(|| resp.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("created-ok")
            .to_owned();
        Ok(name)
    }

    fn list_resource(&self, doctype: &str, fields_json: &str, limit: usize) -> Result<Vec<Value>, String> {
        let path = format!(
            "/api/resource/{}?fields={}&limit_page_length={limit}",
            pct_encode_path(doctype),
            pct_encode_path(fields_json),
        );
        let resp = self.request("GET", &path, None)?;
        Ok(resp
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }
}

fn redacted_cfg_json(cfg: &ExternalServiceConfig) -> Value {
    json!({
        "enabled": cfg.enabled,
        "base_url": cfg.base_url,
        "company": cfg.company,
        "cost_center": cfg.cost_center,
        "api_key_env": cfg.api_key_env,
        "api_secret_env": cfg.api_secret_env,
        "api_key_present": std::env::var(&cfg.api_key_env).is_ok_and(|k| !k.trim().is_empty()),
        "api_secret_present": std::env::var(&cfg.api_secret_env).is_ok_and(|s| !s.trim().is_empty()),
        "last_sync_unix": cfg.last_sync_unix,
    })
}

fn apply_cfg_patch(cfg: &mut ExternalServiceConfig, v: &Value) -> Result<(), &'static str> {
    if let Some(b) = v.get("enabled").and_then(Value::as_bool) {
        cfg.enabled = b;
    }
    if let Some(u) = v.get("base_url").and_then(Value::as_str) {
        cfg.base_url = validate_loopback_base_url(u)?;
    }
    if let Some(c) = v.get("company").and_then(Value::as_str) {
        let t = c.trim();
        if t.is_empty() || t.len() > 80 {
            return Err("INVALID_COMPANY");
        }
        cfg.company = t.to_owned();
    }
    if let Some(cc) = v.get("cost_center").and_then(Value::as_str) {
        let t = cc.trim();
        if !t.is_empty() && t.len() <= 80 {
            cfg.cost_center = t.to_owned();
        }
    }
    if let Some(k) = v.get("api_key_env").and_then(Value::as_str) {
        let t = k.trim();
        if !valid_env_name(t) {
            return Err("INVALID_ENV_VAR_NAME");
        }
        cfg.api_key_env = t.to_owned();
    }
    if let Some(s) = v.get("api_secret_env").and_then(Value::as_str) {
        let t = s.trim();
        if !valid_env_name(t) {
            return Err("INVALID_ENV_VAR_NAME");
        }
        cfg.api_secret_env = t.to_owned();
    }
    Ok(())
}

impl ServerState {
    pub(crate) fn dispatch_integrations_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/integrations/status") => self.intx_status(req, now),
            ("GET", "/v1/integrations/logs") => self.intx_logs(req, now),
            // HR adapter routes
            ("GET", "/v1/integrations/hrms/status") => self.intx_hrms_status(req, now),
            ("PATCH", "/v1/integrations/hrms/config") => self.intx_hrms_patch(req, now),
            ("POST", "/v1/integrations/hrms/sync-employees") => self.intx_hrms_sync_employees(req, now),
            ("POST", "/v1/integrations/hrms/sync-leaves") => self.intx_hrms_sync_leaves(req, now),
            ("POST", "/v1/integrations/hrms/sync-attendance") => self.intx_hrms_sync_attendance(req, now),
            ("POST", "/v1/integrations/hrms/push-payroll") => self.intx_hrms_push_payroll(req, now),
            ("POST", "/v1/integrations/hrms/notify-leave-decision") => self.intx_hrms_notify_leave(req, now),
            // Accounting adapter routes
            ("GET", "/v1/integrations/erpnext/status") => self.intx_erp_status(req, now),
            ("PATCH", "/v1/integrations/erpnext/config") => self.intx_erp_patch(req, now),
            ("POST", "/v1/integrations/erpnext/push-journals") => self.intx_erp_push_journals(req, now),
            ("POST", "/v1/integrations/erpnext/push-sales-invoices") => self.intx_erp_push_invoices(req, now),
            ("POST", "/v1/integrations/erpnext/pull-coa") => self.intx_erp_pull_coa(req, now),
            ("POST", "/v1/integrations/erpnext/reconcile") => self.intx_erp_reconcile(req, now),
            ("POST", "/v1/integrations/erpnext/notify-alert") => self.intx_erp_notify_alert(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn intx_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        #[cfg(not(target_os = "android"))]
        let messaging = json!({
            "desktop_only": true,
            "android_enabled": false,
            "provider_mode": self.messaging_ops.config.provider_mode,
            "session_id": self.messaging_ops.config.openwa_session_id,
            "sidecar_url": self.messaging_ops.config.sidecar_url,
            "api_key_present": std::env::var(&self.messaging_ops.config.openwa_api_key_env).is_ok_and(|k| !k.trim().is_empty()),
        });
        #[cfg(target_os = "android")]
        let messaging = json!({ "desktop_only": true, "android_enabled": false });
        HttpResponse::json(
            "200 OK",
            json!({
                "messaging_gateway": messaging,
                "hrms": redacted_cfg_json(&self.integrations_ext.hrms),
                "erpnext": redacted_cfg_json(&self.integrations_ext.erpnext),
                "synced_keys_count": self.integrations_ext.idempotency_map.len(),
                "sync_log_count": self.integrations_ext.sync_log.len(),
            }),
        )
    }

    fn intx_logs(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let sys_f = query_param(req, "system");
        let limit = query_param(req, "limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, 500);
        let mut rows: Vec<_> = self
            .integrations_ext
            .sync_log
            .iter()
            .filter(|r| sys_f.map_or(true, |s| r.system.eq_ignore_ascii_case(s)))
            .collect();
        if rows.len() > limit {
            rows = rows.split_off(rows.len() - limit);
        }
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "logs": rows }))
    }

    // ── HR Adapter (`hrms`) ──────────────────────────────────────────────────

    fn intx_hrms_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "config": redacted_cfg_json(&self.integrations_ext.hrms),
                "local_counts": {
                    "employees": self.tools.employees.len(),
                    "leaves": self.tools.leaves.len(),
                    "attendance_logs": self.tools.attendance_logs.len(),
                    "payroll_runs": self.tools.payroll_runs.len(),
                }
            }),
        )
    }

    fn intx_hrms_patch(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        if let Err(e) = apply_cfg_patch(&mut self.integrations_ext.hrms, &v) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        self.log_audit(&sess.user_id, "integration.hrms_config", "hrms", "*", now, "updated");
        HttpResponse::json("200 OK", json!({ "config": redacted_cfg_json(&self.integrations_ext.hrms) }))
    }

    fn intx_hrms_sync_employees(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("dry_run").to_ascii_lowercase();
        let company = self.integrations_ext.hrms.company.clone();

        if mode == "pull" {
            let client = match FrappeRestClient::from_config(&self.integrations_ext.hrms) {
                Ok(c) => c,
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            };
            match client.list_resource("Employee", r#"["name","employee_name","employee_number","designation","status"]"#, 100) {
                Ok(remote) => {
                    self.integrations_ext.hrms.last_sync_unix = Some(now);
                    self.integrations_ext.push_log(IntegrationSyncRecord {
                        id: new_uuid_v7(),
                        system: "hrms".to_owned(),
                        direction: "pull".to_owned(),
                        doctype: "Employee".to_owned(),
                        local_id: "*".to_owned(),
                        remote_name: Some(format!("{} rows", remote.len())),
                        status: "synced".to_owned(),
                        idempotency_key: format!("hrms:emp:pull:{now}"),
                        error: None,
                        ts_unix: now,
                    });
                    return HttpResponse::json("200 OK", json!({ "mode": "pull", "remote_count": remote.len(), "employees": remote }));
                }
                Err(e) => return HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
            }
        }

        let client_opt = if mode == "push" {
            match FrappeRestClient::from_config(&self.integrations_ext.hrms) {
                Ok(c) => Some(c),
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            }
        } else {
            None
        };

        let emps: Vec<_> = self.tools.employees.values().cloned().collect();
        let (mut synced, mut skipped, mut failed) = (0usize, 0usize, 0usize);
        let mut previews = Vec::new();
        for e in emps {
            let idem = format!("hrms:Employee:{}", e.emp_code);
            let doc = json!({
                "employee_number": e.emp_code,
                "first_name": e.full_name,
                "employee_name": e.full_name,
                "designation": e.designation,
                "company": company,
                "status": if e.active { "Active" } else { "Left" },
            });
            if let Some(ref client) = client_opt {
                if self.integrations_ext.idempotency_map.contains_key(&idem) {
                    skipped += 1;
                    continue;
                }
                match client.create_resource("Employee", doc) {
                    Ok(remote) => {
                        synced += 1;
                        self.integrations_ext.idempotency_map.insert(idem.clone(), remote.clone());
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "hrms".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Employee".to_owned(),
                            local_id: e.id,
                            remote_name: Some(remote),
                            status: "synced".to_owned(),
                            idempotency_key: idem,
                            error: None,
                            ts_unix: now,
                        });
                    }
                    Err(err) => {
                        failed += 1;
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "hrms".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Employee".to_owned(),
                            local_id: e.id,
                            remote_name: None,
                            status: "failed".to_owned(),
                            idempotency_key: idem,
                            error: Some(err),
                            ts_unix: now,
                        });
                    }
                }
            } else {
                previews.push(doc);
            }
        }
        if client_opt.is_some() {
            self.integrations_ext.hrms.last_sync_unix = Some(now);
            self.log_audit(&sess.user_id, "integration.hrms_sync_employees", "hrms", "*", now, &format!("synced={synced},skipped={skipped},failed={failed}"));
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "mode": mode,
                "synced": synced,
                "skipped": skipped,
                "failed": failed,
                "preview_count": previews.len(),
                "previews": previews,
            }),
        )
    }

    fn intx_hrms_sync_leaves(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("dry_run").to_ascii_lowercase();
        let company = self.integrations_ext.hrms.company.clone();
        let client_opt = if mode == "push" {
            match FrappeRestClient::from_config(&self.integrations_ext.hrms) {
                Ok(c) => Some(c),
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            }
        } else {
            None
        };
        let leaves: Vec<_> = self.tools.leaves.values().cloned().collect();
        let (mut synced, mut skipped, mut failed) = (0usize, 0usize, 0usize);
        let mut previews = Vec::new();
        for lv in leaves {
            let emp_code = self.tools.employees.get(&lv.employee_id).map(|e| e.emp_code.clone()).unwrap_or_else(|| lv.employee_id.clone());
            let idem = format!("hrms:LeaveApplication:{}:{}", lv.id, lv.status);
            let st_label = match lv.status.as_str() {
                "approved" => "Approved",
                "rejected" => "Rejected",
                _ => "Open",
            };
            let doc = json!({
                "employee": emp_code,
                "leave_type": lv.leave_type,
                "from_date": lv.start_date,
                "to_date": lv.end_date,
                "total_leave_days": lv.days,
                "description": lv.reason,
                "company": company,
                "status": st_label,
            });
            if let Some(ref client) = client_opt {
                if self.integrations_ext.idempotency_map.contains_key(&idem) {
                    skipped += 1;
                    continue;
                }
                match client.create_resource("Leave Application", doc) {
                    Ok(remote) => {
                        synced += 1;
                        self.integrations_ext.idempotency_map.insert(idem.clone(), remote.clone());
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "hrms".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Leave Application".to_owned(),
                            local_id: lv.id,
                            remote_name: Some(remote),
                            status: "synced".to_owned(),
                            idempotency_key: idem,
                            error: None,
                            ts_unix: now,
                        });
                    }
                    Err(err) => {
                        failed += 1;
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "hrms".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Leave Application".to_owned(),
                            local_id: lv.id,
                            remote_name: None,
                            status: "failed".to_owned(),
                            idempotency_key: idem,
                            error: Some(err),
                            ts_unix: now,
                        });
                    }
                }
            } else {
                previews.push(doc);
            }
        }
        if client_opt.is_some() {
            self.integrations_ext.hrms.last_sync_unix = Some(now);
        }
        HttpResponse::json("200 OK", json!({ "mode": mode, "synced": synced, "skipped": skipped, "failed": failed, "previews": previews }))
    }

    fn intx_hrms_sync_attendance(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("dry_run").to_ascii_lowercase();
        let company = self.integrations_ext.hrms.company.clone();
        let client_opt = if mode == "push" {
            match FrappeRestClient::from_config(&self.integrations_ext.hrms) {
                Ok(c) => Some(c),
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            }
        } else {
            None
        };
        let logs = self.tools.attendance_logs.clone();
        let (mut synced, mut skipped, mut failed) = (0usize, 0usize, 0usize);
        let mut previews = Vec::new();
        for a in logs {
            let adate = unix_to_ist_date(a.timestamp_unix);
            let idem = format!("hrms:Attendance:{}:{adate}", a.emp_code);
            let doc = json!({
                "employee": a.emp_code,
                "attendance_date": adate,
                "status": "Present",
                "company": company,
            });
            if let Some(ref client) = client_opt {
                if self.integrations_ext.idempotency_map.contains_key(&idem) {
                    skipped += 1;
                    continue;
                }
                match client.create_resource("Attendance", doc) {
                    Ok(remote) => {
                        synced += 1;
                        self.integrations_ext.idempotency_map.insert(idem.clone(), remote.clone());
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "hrms".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Attendance".to_owned(),
                            local_id: a.id,
                            remote_name: Some(remote),
                            status: "synced".to_owned(),
                            idempotency_key: idem,
                            error: None,
                            ts_unix: now,
                        });
                    }
                    Err(err) => {
                        failed += 1;
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "hrms".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Attendance".to_owned(),
                            local_id: a.id,
                            remote_name: None,
                            status: "failed".to_owned(),
                            idempotency_key: idem,
                            error: Some(err),
                            ts_unix: now,
                        });
                    }
                }
            } else {
                previews.push(doc);
            }
        }
        if client_opt.is_some() {
            self.integrations_ext.hrms.last_sync_unix = Some(now);
        }
        HttpResponse::json("200 OK", json!({ "mode": mode, "synced": synced, "skipped": skipped, "failed": failed, "previews": previews }))
    }

    fn intx_hrms_push_payroll(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("dry_run").to_ascii_lowercase();
        let company = self.integrations_ext.hrms.company.clone();
        let client_opt = if mode == "push" {
            match FrappeRestClient::from_config(&self.integrations_ext.hrms) {
                Ok(c) => Some(c),
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            }
        } else {
            None
        };
        let runs = self.tools.payroll_runs.clone();
        let (mut synced, mut skipped, mut failed) = (0usize, 0usize, 0usize);
        let mut previews = Vec::new();
        for pr in runs {
            let idem = format!("hrms:PayrollRun:{}", pr.id);
            let doc = json!({
                "company": company,
                "posting_date": unix_to_ist_date(pr.created_unix),
                "payroll_period": pr.month_key,
                "number_of_employees": pr.employee_count,
                "gross_pay": paise_to_rupees_f64(pr.gross_paise),
                "total_deduction": paise_to_rupees_f64(pr.deductions_paise + pr.tds_paise),
                "net_pay": paise_to_rupees_f64(pr.net_paise),
                "reference": pr.id,
            });
            if let Some(ref client) = client_opt {
                if self.integrations_ext.idempotency_map.contains_key(&idem) {
                    skipped += 1;
                    continue;
                }
                match client.create_resource("Salary Slip", doc) {
                    Ok(remote) => {
                        synced += 1;
                        self.integrations_ext.idempotency_map.insert(idem.clone(), remote.clone());
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "hrms".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Salary Slip".to_owned(),
                            local_id: pr.id,
                            remote_name: Some(remote),
                            status: "synced".to_owned(),
                            idempotency_key: idem,
                            error: None,
                            ts_unix: now,
                        });
                    }
                    Err(err) => {
                        failed += 1;
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "hrms".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Salary Slip".to_owned(),
                            local_id: pr.id,
                            remote_name: None,
                            status: "failed".to_owned(),
                            idempotency_key: idem,
                            error: Some(err),
                            ts_unix: now,
                        });
                    }
                }
            } else {
                previews.push(doc);
            }
        }
        HttpResponse::json("200 OK", json!({ "mode": mode, "synced": synced, "skipped": skipped, "failed": failed, "previews": previews }))
    }

    fn intx_hrms_notify_leave(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        #[cfg(target_os = "android")]
        {
            let _ = (req, now);
            return HttpResponse::json("403 Forbidden", json!({ "error": "DESKTOP_MESSAGING_ONLY" }));
        }
        #[cfg(not(target_os = "android"))]
        {
            let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
            if !sess.role.can_approve_cash() {
                return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
            }
            let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
                return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
            };
            let leave_id = v.get("leave_id").and_then(Value::as_str).unwrap_or("").trim();
            let recipient = v.get("recipient").and_then(Value::as_str).unwrap_or("").trim();
            if recipient.is_empty() {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "RECIPIENT_REQUIRED" }));
            }
            let Some(lv) = self.tools.leaves.get(leave_id).cloned() else {
                return HttpResponse::json("404 Not Found", json!({ "error": "LEAVE_NOT_FOUND" }));
            };
            let msg = format!(
                "BHOJANTRA HR Update: Leave ({}, {} to {}, {} day(s)) status is {}.",
                lv.leave_type, lv.start_date, lv.end_date, lv.days, lv.status.to_ascii_uppercase()
            );
            let idem = format!("hrms-notify:leave:{}:{}", lv.id, lv.status);
            match self.send_text_via_gateway(recipient, &msg, &idem) {
                Ok(mid) => {
                    self.integrations_ext.push_log(IntegrationSyncRecord {
                        id: new_uuid_v7(),
                        system: "openwa".to_owned(),
                        direction: "notify".to_owned(),
                        doctype: "Leave Application".to_owned(),
                        local_id: lv.id,
                        remote_name: Some(mid.clone()),
                        status: "synced".to_owned(),
                        idempotency_key: idem,
                        error: None,
                        ts_unix: now,
                    });
                    HttpResponse::json("200 OK", json!({ "message_id": mid, "text": msg }))
                }
                Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
            }
        }
    }

    // ── Accounting Adapter (`erpnext`) ───────────────────────────────────────

    fn intx_erp_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "config": redacted_cfg_json(&self.integrations_ext.erpnext),
                "local_counts": {
                    "journal_entries": self.tools.journal.len(),
                    "paid_orders": self.orders.values().filter(|o| matches!(o.lifecycle.billing, BillingState::Paid | BillingState::PartiallyRefunded | BillingState::Refunded)).count(),
                    "coa_accounts": self.double_entry_ext.accounts.len(),
                }
            }),
        )
    }

    fn intx_erp_patch(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        if let Err(e) = apply_cfg_patch(&mut self.integrations_ext.erpnext, &v) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        self.log_audit(&sess.user_id, "integration.erpnext_config", "erpnext", "*", now, "updated");
        HttpResponse::json("200 OK", json!({ "config": redacted_cfg_json(&self.integrations_ext.erpnext) }))
    }

    fn intx_erp_push_journals(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("dry_run").to_ascii_lowercase();
        let month_f = body.get("month_key").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let outlet_f = body.get("outlet_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let company = self.integrations_ext.erpnext.company.clone();
        let cost_center = self.integrations_ext.erpnext.cost_center.clone();
        let client_opt = if mode == "push" {
            match FrappeRestClient::from_config(&self.integrations_ext.erpnext) {
                Ok(c) => Some(c),
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            }
        } else {
            None
        };
        let jes: Vec<_> = self
            .tools
            .journal
            .iter()
            .filter(|j| month_f.map_or(true, |m| j.month_key == m))
            .filter(|j| outlet_f.map_or(true, |o| j.outlet_id == o))
            .cloned()
            .collect();
        let (mut synced, mut skipped, mut failed, mut unbalanced) = (0usize, 0usize, 0usize, 0usize);
        let mut previews = Vec::new();
        for je in jes {
            let dr: i128 = je.lines.iter().map(|l| i128::from(l.debit_paise)).sum();
            let cr: i128 = je.lines.iter().map(|l| i128::from(l.credit_paise)).sum();
            if dr <= 0 || dr != cr {
                unbalanced += 1;
                continue;
            }
            let idem = format!("erpnext:JournalEntry:{}", je.id);
            let accounts: Vec<Value> = je
                .lines
                .iter()
                .map(|l| {
                    json!({
                        "account": l.account_head,
                        "cost_center": cost_center,
                        "debit_in_account_currency": paise_to_rupees_f64(l.debit_paise),
                        "credit_in_account_currency": paise_to_rupees_f64(l.credit_paise),
                    })
                })
                .collect();
            let doc = json!({
                "voucher_type": "Journal Entry",
                "posting_date": je.entry_date,
                "company": company,
                "user_remark": je.memo,
                "cheque_no": je.reference,
                "cheque_date": je.entry_date,
                "accounts": accounts,
            });
            if let Some(ref client) = client_opt {
                if self.integrations_ext.idempotency_map.contains_key(&idem) {
                    skipped += 1;
                    continue;
                }
                match client.create_resource("Journal Entry", doc) {
                    Ok(remote) => {
                        synced += 1;
                        self.integrations_ext.idempotency_map.insert(idem.clone(), remote.clone());
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "erpnext".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Journal Entry".to_owned(),
                            local_id: je.id,
                            remote_name: Some(remote),
                            status: "synced".to_owned(),
                            idempotency_key: idem,
                            error: None,
                            ts_unix: now,
                        });
                    }
                    Err(err) => {
                        failed += 1;
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "erpnext".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Journal Entry".to_owned(),
                            local_id: je.id,
                            remote_name: None,
                            status: "failed".to_owned(),
                            idempotency_key: idem,
                            error: Some(err),
                            ts_unix: now,
                        });
                    }
                }
            } else {
                previews.push(doc);
            }
        }
        if client_opt.is_some() {
            self.integrations_ext.erpnext.last_sync_unix = Some(now);
            self.log_audit(&sess.user_id, "integration.erpnext_push_journals", "erpnext", outlet_f.unwrap_or("*"), now, &format!("synced={synced},skipped={skipped},failed={failed}"));
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "mode": mode,
                "synced": synced,
                "skipped": skipped,
                "failed": failed,
                "unbalanced_skipped": unbalanced,
                "preview_count": previews.len(),
                "previews": previews,
            }),
        )
    }

    fn intx_erp_push_invoices(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("dry_run").to_ascii_lowercase();
        let bdate_f = body.get("business_date").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let company = self.integrations_ext.erpnext.company.clone();
        let client_opt = if mode == "push" {
            match FrappeRestClient::from_config(&self.integrations_ext.erpnext) {
                Ok(c) => Some(c),
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            }
        } else {
            None
        };
        let paid: Vec<_> = self
            .orders
            .values()
            .filter(|o| matches!(o.lifecycle.billing, BillingState::Paid | BillingState::PartiallyRefunded | BillingState::Refunded))
            .filter(|o| bdate_f.map_or(true, |d| o.business_date == d))
            .cloned()
            .collect();
        let (mut synced, mut skipped, mut failed) = (0usize, 0usize, 0usize);
        let mut previews = Vec::new();
        for o in paid {
            let inv_ref = o.invoice_no.clone().unwrap_or_else(|| o.id.clone());
            let idem = format!("erpnext:SalesInvoice:{inv_ref}");
            let items: Vec<Value> = o
                .items
                .iter()
                .map(|it| {
                    json!({
                        "item_name": it.item_name,
                        "qty": it.qty,
                        "rate": paise_to_rupees_f64(it.unit_price_paise),
                    })
                })
                .collect();
            let doc = json!({
                "company": company,
                "posting_date": o.business_date,
                "customer": "Walk-in Customer",
                "remarks": format!("BHOJANTRA {inv_ref} | GST INR {} | Total INR {}", format_paise_inr_exact(o.pricing.total_tax_paise), format_paise_inr_exact(o.pricing.grand_total_paise)),
                "items": items,
            });
            if let Some(ref client) = client_opt {
                if self.integrations_ext.idempotency_map.contains_key(&idem) {
                    skipped += 1;
                    continue;
                }
                match client.create_resource("Sales Invoice", doc) {
                    Ok(remote) => {
                        synced += 1;
                        self.integrations_ext.idempotency_map.insert(idem.clone(), remote.clone());
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "erpnext".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Sales Invoice".to_owned(),
                            local_id: o.id,
                            remote_name: Some(remote),
                            status: "synced".to_owned(),
                            idempotency_key: idem,
                            error: None,
                            ts_unix: now,
                        });
                    }
                    Err(err) => {
                        failed += 1;
                        self.integrations_ext.push_log(IntegrationSyncRecord {
                            id: new_uuid_v7(),
                            system: "erpnext".to_owned(),
                            direction: "push".to_owned(),
                            doctype: "Sales Invoice".to_owned(),
                            local_id: o.id,
                            remote_name: None,
                            status: "failed".to_owned(),
                            idempotency_key: idem,
                            error: Some(err),
                            ts_unix: now,
                        });
                    }
                }
            } else {
                previews.push(doc);
            }
        }
        HttpResponse::json("200 OK", json!({ "mode": mode, "synced": synced, "skipped": skipped, "failed": failed, "previews": previews }))
    }

    fn intx_erp_pull_coa(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body = serde_json::from_slice::<Value>(&req.body).ok().unwrap_or(Value::Null);
        let mode = body.get("mode").and_then(Value::as_str).unwrap_or("dry_run").to_ascii_lowercase();
        if mode != "pull" {
            let local: Vec<String> = self.double_entry_ext.accounts.keys().cloned().collect();
            return HttpResponse::json("200 OK", json!({ "mode": "dry_run", "local_coa_count": local.len(), "local_codes": local }));
        }
        let client = match FrappeRestClient::from_config(&self.integrations_ext.erpnext) {
            Ok(c) => c,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        match client.list_resource("Account", r#"["name","account_number","account_name","root_type","is_group"]"#, 200) {
            Ok(remote) => {
                let mut missing_locally = Vec::new();
                for acc in &remote {
                    let num = acc.get("account_number").and_then(Value::as_str).unwrap_or("");
                    if !num.is_empty() && !self.double_entry_ext.accounts.contains_key(num) {
                        missing_locally.push(acc.clone());
                    }
                }
                self.integrations_ext.erpnext.last_sync_unix = Some(now);
                HttpResponse::json(
                    "200 OK",
                    json!({
                        "mode": "pull",
                        "remote_count": remote.len(),
                        "missing_locally_count": missing_locally.len(),
                        "missing_locally": missing_locally,
                    }),
                )
            }
            Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
        }
    }

    fn intx_erp_reconcile(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let (mut synced_count, mut pending_count) = (0usize, 0usize);
        let (mut synced_dr_paise, mut pending_dr_paise) = (0i64, 0i64);
        let mut pending_ids = Vec::new();
        for je in &self.tools.journal {
            let dr: i64 = je.lines.iter().map(|l| l.debit_paise).sum();
            let idem = format!("erpnext:JournalEntry:{}", je.id);
            if self.integrations_ext.idempotency_map.contains_key(&idem) {
                synced_count += 1;
                synced_dr_paise += dr;
            } else {
                pending_count += 1;
                pending_dr_paise += dr;
                pending_ids.push(je.id.clone());
            }
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "total_journals": self.tools.journal.len(),
                "synced_count": synced_count,
                "pending_count": pending_count,
                "synced_debit_paise": synced_dr_paise,
                "pending_debit_paise": pending_dr_paise,
                "reconciled": pending_count == 0,
                "pending_journal_ids": pending_ids,
            }),
        )
    }

    fn intx_erp_notify_alert(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        #[cfg(target_os = "android")]
        {
            let _ = (req, now);
            return HttpResponse::json("403 Forbidden", json!({ "error": "DESKTOP_MESSAGING_ONLY" }));
        }
        #[cfg(not(target_os = "android"))]
        {
            let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
            if !sess.role.can_approve_cash() {
                return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
            }
            let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
                return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
            };
            let default_chat = self.messaging_ops.config.manager_alert_chat_id.clone().unwrap_or_default();
            let recipient = v.get("recipient").and_then(Value::as_str).unwrap_or(&default_chat).trim().to_owned();
            let message = v.get("message").and_then(Value::as_str).unwrap_or("").trim();
            if recipient.is_empty() || message.is_empty() {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "RECIPIENT_AND_MESSAGE_REQUIRED" }));
            }
            let full = format!("[BHOJANTRA ACCOUNTING] {message}");
            let idem = format!("erp-alert:{now}");
            match self.send_text_via_gateway(&recipient, &full, &idem) {
                Ok(mid) => {
                    self.integrations_ext.push_log(IntegrationSyncRecord {
                        id: new_uuid_v7(),
                        system: "openwa".to_owned(),
                        direction: "notify".to_owned(),
                        doctype: "Accounting Alert".to_owned(),
                        local_id: "manual".to_owned(),
                        remote_name: Some(mid.clone()),
                        status: "synced".to_owned(),
                        idempotency_key: idem,
                        error: None,
                        ts_unix: now,
                    });
                    HttpResponse::json("200 OK", json!({ "message_id": mid, "recipient": recipient }))
                }
                Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
            }
        }
    }
}
