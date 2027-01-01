//! Features #65, #66 & #67 Hardened Business Settings, Local Print Service & Ticket/Receipt Printing
//! (dispatched ahead of `dispatch_ops_outlets_ext`, `dispatch_print_qr`, `dispatch_hr_ops_ext`, and `dispatch_hr_ops`):
//! - #65 Business settings:
//!   - Strict validation on `PATCH /v1/settings` & `PUT /v1/settings` (`gstin` 15-char,
//!     `fssai` 14-digit, `currency_code` 3-letter ISO, non-empty `business_name`, `upi_vpa` check).
//!   - Extended profile metadata (`legal_name`, `address`, `phone`, `email`, `receipt_footer`,
//!     `upi_vpa`, `sac_code`, `timezone`) + `GET /v1/settings/history` change log.
//! - #66 Local print service:
//!   - `GET /v1/print/health` (agent status, queued/printed/failed counts, active printers).
//!   - Filtered RBAC `GET /v1/print/jobs`, `GET /v1/print/jobs/{id}` (returns stored `escpos_base64`),
//!     `POST /v1/print/jobs/{id}/status` (`printed|failed` + `error` from local print daemon),
//!     `POST /v1/print/jobs/{id}/retry` (max-5 retry guard `429`), `GET /v1/print/jobs/summary`.
//! - #67 KOT & receipt printing:
//!   - Clamps `paper_chars` (`32..=48`), validates `lines` non-empty, resolves `printer_id` by
//!     station when omitted (checks `404` when explicit), stores `escpos_base64` for daemon drain,
//!     tracks receipt reprint count and auto-stamps `duplicate: true` on subsequent prints!
//! Persists atomically to `bhojantra_settings_print_ext.json` (DDL mirror: migration 061).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::print_qr_routes::PrintJobRecord;
use crate::tools::query_param;
use bhojantra_core::brand;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::rbac;
use bhojantra_core::xlsx_io::{encode_base64_std, format_paise_inr_exact};
use bhojantra_print::escpos::{encode_kot_ticket_stamped, encode_receipt_ticket, ReceiptLine, ReceiptPayload};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_PRINT_ATTEMPTS: u32 = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusinessProfileExt {
    pub legal_name: String,
    pub address: String,
    pub phone: String,
    pub email: String,
    pub upi_vpa: String,
    pub sac_code: String,
    pub receipt_footer: String,
    pub timezone: String,
    pub version: u64,
    pub updated_by: String,
    pub updated_unix: u64,
}

impl Default for BusinessProfileExt {
    fn default() -> Self {
        Self {
            legal_name: brand::APP_NAME.to_owned(),
            address: String::new(),
            phone: String::new(),
            email: String::new(),
            upi_vpa: "pay@bhojantra".to_owned(),
            sac_code: "996331".to_owned(),
            receipt_footer: format!("Thank you — {}", brand::APP_NAME),
            timezone: "Asia/Kolkata".to_owned(),
            version: 1,
            updated_by: String::new(),
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsChangeLog {
    pub version: u64,
    pub actor_id: String,
    pub summary: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrintJobPayloadMeta {
    pub job_id: String,
    pub escpos_base64: String,
    pub last_error: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SettingsPrintExtState {
    pub profile: BusinessProfileExt,
    pub settings_history: Vec<SettingsChangeLog>,
    pub job_meta: BTreeMap<String, PrintJobPayloadMeta>,
    pub receipt_print_counts: BTreeMap<String, u32>, // order_id -> count
}

impl SettingsPrintExtState {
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
}

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn is_valid_gstin(raw: &str) -> bool {
    raw.is_empty() || (raw.len() == 15 && raw.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
}

fn is_valid_fssai(raw: &str) -> bool {
    raw.is_empty() || (raw.len() == 14 && raw.bytes().all(|b| b.is_ascii_digit()))
}

fn is_valid_currency(raw: &str) -> bool {
    raw.len() == 3 && raw.bytes().all(|b| b.is_ascii_uppercase())
}

fn is_valid_vpa(raw: &str) -> bool {
    if raw.is_empty() { return true; }
    let Some((u, h)) = raw.split_once('@') else { return false; };
    !u.is_empty() && !h.is_empty() && !h.contains('@') && !raw.contains(' ')
}

impl ServerState {
    pub(crate) fn dispatch_settings_print_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            // #65 Business settings
            ("GET", "/v1/settings") => return Some(self.sp_get_settings(req, now)),
            ("PATCH", "/v1/settings") => return Some(self.sp_patch_settings(req, now)),
            ("PUT", "/v1/settings") => return Some(self.sp_put_settings(req, now)),
            ("GET", "/v1/settings/history") => return Some(self.sp_settings_history(req, now)),
            // #66 Local print service
            ("GET", "/v1/print/health") => return Some(self.sp_print_health(req, now)),
            ("GET", "/v1/print/jobs") => return Some(self.sp_list_jobs(req, now)),
            ("GET", "/v1/print/jobs/summary") => return Some(self.sp_jobs_summary(req, now)),
            // #67 Ticket & receipt printing
            ("POST", "/v1/print/kot") => return Some(self.sp_print_kot(req, now)),
            ("POST", "/v1/print/receipt") => return Some(self.sp_print_receipt(req, now)),
            _ => {}
        }
        if let Some(rest) = p.strip_prefix("/v1/print/jobs/") {
            if rest == "summary" {
                return None;
            }
            if let Some((id, action)) = rest.split_once('/') {
                if m == "POST" && !id.is_empty() {
                    return match action {
                        "retry" => Some(self.sp_retry_job(req, id, now)),
                        "status" => Some(self.sp_update_job_status(req, id, now)),
                        _ => None,
                    };
                }
            } else if m == "GET" && !rest.is_empty() {
                return Some(self.sp_get_job(req, rest, now));
            }
        }
        None
    }

    // ── #65 Business Settings ────────────────────────────────────────────────

    fn sp_get_settings(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({
            "settings": self.tools.settings,
            "profile": self.settings_print_ext.profile,
        }))
    }

    fn sp_patch_settings(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        if let Some(n) = v.get("business_name").and_then(Value::as_str) {
            let trimmed = clean(n, 120);
            if trimmed.is_empty() { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "BUSINESS_NAME_REQUIRED" })); }
            self.tools.settings.business_name = trimmed;
        }
        if let Some(g) = v.get("gstin").and_then(Value::as_str) {
            let gu = clean(g, 16).to_ascii_uppercase();
            if !is_valid_gstin(&gu) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GSTIN" })); }
            self.tools.settings.gstin = gu;
        }
        if let Some(f) = v.get("fssai").and_then(Value::as_str) {
            let fc = clean(f, 20);
            if !is_valid_fssai(&fc) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_FSSAI" })); }
            self.tools.settings.fssai = fc;
        }
        if let Some(c) = v.get("currency_code").and_then(Value::as_str) {
            let cc = clean(c, 8).to_ascii_uppercase();
            if !is_valid_currency(&cc) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_CURRENCY_CODE" })); }
            self.tools.settings.currency_code = cc;
        }
        if let Some(t) = v.get("default_tax_bps").and_then(Value::as_i64) { self.tools.settings.default_tax_bps = t.clamp(0, 2_800); }
        if let Some(ig) = v.get("inter_state_igst").and_then(Value::as_bool) { self.tools.settings.inter_state_igst = ig; }
        if let Some(dc) = v.get("default_day_cutoff_minutes").and_then(Value::as_u64) { self.tools.settings.default_day_cutoff_minutes = dc.min(360) as u16; }

        let p = &mut self.settings_print_ext.profile;
        if let Some(ln) = v.get("legal_name").and_then(Value::as_str) { p.legal_name = clean(ln, 120); }
        if let Some(ad) = v.get("address").and_then(Value::as_str) { p.address = clean(ad, 240); }
        if let Some(ph) = v.get("phone").and_then(Value::as_str) { p.phone = clean(ph, 24); }
        if let Some(em) = v.get("email").and_then(Value::as_str) { p.email = clean(em, 120); }
        if let Some(vpa) = v.get("upi_vpa").and_then(Value::as_str) {
            let vc = clean(vpa, 80);
            if !is_valid_vpa(&vc) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_UPI_VPA" })); }
            p.upi_vpa = vc;
        }
        if let Some(sac) = v.get("sac_code").and_then(Value::as_str) { p.sac_code = clean(sac, 12); }
        if let Some(ft) = v.get("receipt_footer").and_then(Value::as_str) { p.receipt_footer = clean(ft, 160); }
        if let Some(tz) = v.get("timezone").and_then(Value::as_str) { p.timezone = clean(tz, 48); }
        p.version = p.version.saturating_add(1);
        p.updated_by = sess.user_id.clone();
        p.updated_unix = now;
        let ver = p.version;
        let bname = self.tools.settings.business_name.clone();
        self.settings_print_ext.settings_history.push(SettingsChangeLog {
            version: ver, actor_id: sess.user_id.clone(), summary: format!("patched ({bname})"), ts_unix: now,
        });
        self.log_audit(&sess.user_id, "settings.patch", "workspace", "*", now, &format!("v{ver}:{bname}"));
        HttpResponse::json("200 OK", json!({ "settings": self.tools.settings, "profile": self.settings_print_ext.profile }))
    }

    fn sp_put_settings(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Ok(mut new_set) = serde_json::from_slice::<crate::tools::WorkspaceSettingsRow>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_SETTINGS" }));
        };
        new_set.business_name = clean(&new_set.business_name, 120);
        new_set.gstin = clean(&new_set.gstin, 16).to_ascii_uppercase();
        new_set.fssai = clean(&new_set.fssai, 20);
        new_set.currency_code = clean(&new_set.currency_code, 8).to_ascii_uppercase();
        if new_set.business_name.is_empty() || !is_valid_gstin(&new_set.gstin) || !is_valid_fssai(&new_set.fssai) || !is_valid_currency(&new_set.currency_code) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SETTINGS_FIELDS" }));
        }
        self.rbac_policy = new_set.rbac_policy.clone();
        self.tools.settings = new_set;
        self.settings_print_ext.profile.version = self.settings_print_ext.profile.version.saturating_add(1);
        let ver = self.settings_print_ext.profile.version;
        self.settings_print_ext.settings_history.push(SettingsChangeLog {
            version: ver, actor_id: sess.user_id.clone(), summary: "replaced".to_owned(), ts_unix: now,
        });
        self.log_audit(&sess.user_id, "settings.update", "workspace", "*", now, &format!("v{ver}"));
        HttpResponse::json("200 OK", json!({ "settings": self.tools.settings, "version": ver }))
    }

    fn sp_settings_history(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "count": self.settings_print_ext.settings_history.len(), "history": self.settings_print_ext.settings_history }))
    }

    // ── #66 Local Print Service ──────────────────────────────────────────────

    fn sp_print_health(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let queued = self.print_qr.jobs.iter().filter(|j| j.status == "queued").count();
        let printed = self.print_qr.jobs.iter().filter(|j| j.status == "printed").count();
        let failed = self.print_qr.jobs.iter().filter(|j| j.status == "failed").count();
        let active_printers = self.print_qr.printers.values().filter(|p| p.active).count();
        HttpResponse::json("200 OK", json!({
            "service": "local_escpos_spooler",
            "status": "ok",
            "active_printers": active_printers,
            "queued_jobs": queued,
            "printed_jobs": printed,
            "failed_jobs": failed,
        }))
    }

    fn sp_list_jobs(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let st_f = query_param(req, "status");
        let kind_f = query_param(req, "kind");
        let list: Vec<Value> = self.print_qr.jobs.iter()
            .filter(|j| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &j.outlet_id, &self.rbac_policy))
            .filter(|j| oid.map_or(true, |x| j.outlet_id == x))
            .filter(|j| st_f.map_or(true, |s| j.status.eq_ignore_ascii_case(s)))
            .filter(|j| kind_f.map_or(true, |k| j.kind.eq_ignore_ascii_case(k)))
            .map(|j| {
                let mut val = serde_json::to_value(j).unwrap_or(Value::Null);
                if let (Some(obj), Some(m)) = (val.as_object_mut(), self.settings_print_ext.job_meta.get(&j.id)) {
                    obj.insert("last_error".into(), json!(m.last_error));
                }
                val
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "jobs": list }))
    }

    fn sp_get_job(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(job) = self.print_qr.jobs.iter().find(|j| j.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PRINT_JOB_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &job.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let meta = self.settings_print_ext.job_meta.get(id);
        HttpResponse::json("200 OK", json!({
            "job": job,
            "escpos_base64": meta.map(|m| m.escpos_base64.as_str()).unwrap_or(""),
            "last_error": meta.map(|m| m.last_error.as_str()).unwrap_or(""),
        }))
    }

    fn sp_update_job_status(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let status = clean(v.get("status").and_then(Value::as_str).unwrap_or(""), 16).to_ascii_lowercase();
        if status != "printed" && status != "failed" {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_JOB_STATUS" }));
        }
        let err_msg = clean(v.get("error").and_then(Value::as_str).unwrap_or(""), 240);
        let Some(job) = self.print_qr.jobs.iter_mut().find(|j| j.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PRINT_JOB_NOT_FOUND" }));
        };
        job.status = status.clone();
        let snap = job.clone();
        let meta = self.settings_print_ext.job_meta.entry(id.to_owned()).or_insert_with(|| PrintJobPayloadMeta {
            job_id: id.to_owned(), ..PrintJobPayloadMeta::default()
        });
        meta.last_error = if status == "failed" { err_msg } else { String::new() };
        meta.updated_unix = now;
        self.log_audit(&sess.user_id, "print.status", id, &snap.outlet_id, now, &status);
        HttpResponse::json("200 OK", json!({ "job": snap }))
    }

    fn sp_retry_job(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(job) = self.print_qr.jobs.iter_mut().find(|j| j.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PRINT_JOB_NOT_FOUND" }));
        };
        if job.attempts >= MAX_PRINT_ATTEMPTS {
            return HttpResponse::json("429 Too Many Requests", json!({ "error": "MAX_PRINT_RETRIES_EXCEEDED", "attempts": job.attempts }));
        }
        job.attempts = job.attempts.saturating_add(1);
        job.status = "queued".to_owned();
        let snap = job.clone();
        self.log_audit(&sess.user_id, "print.retry", id, &snap.outlet_id, now, &snap.reference);
        HttpResponse::json("200 OK", json!({ "job": snap }))
    }

    fn sp_jobs_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let (mut queued, mut printed, mut failed, mut kot, mut receipt) = (0usize, 0usize, 0usize, 0usize, 0usize);
        for j in &self.print_qr.jobs {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &j.outlet_id, &self.rbac_policy) { continue; }
            match j.status.as_str() { "queued" => queued += 1, "printed" => printed += 1, "failed" => failed += 1, _ => {} }
            match j.kind.as_str() { "kot" => kot += 1, "receipt" => receipt += 1, _ => {} }
        }
        HttpResponse::json("200 OK", json!({ "queued": queued, "printed": printed, "failed": failed, "kot_jobs": kot, "receipt_jobs": receipt }))
    }

    // ── #67 KOT & Receipt Printing ───────────────────────────────────────────

    fn resolve_printer(&self, explicit_id: Option<&str>, outlet_id: &str, station: &str) -> Result<Option<String>, HttpResponse> {
        if let Some(pid) = explicit_id.filter(|s| !s.is_empty()) {
            if !self.print_qr.printers.contains_key(pid) {
                return Err(HttpResponse::json("404 Not Found", json!({ "error": "PRINTER_NOT_FOUND" })));
            }
            return Ok(Some(pid.to_owned()));
        }
        let auto = self.print_qr.printers.values()
            .find(|p| p.active && p.outlet_id == outlet_id && p.station.eq_ignore_ascii_case(station))
            .map(|p| p.id.clone());
        Ok(auto)
    }

    fn sp_print_kot(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let lines: Vec<ReceiptLine> = v.get("lines").cloned().and_then(|x| serde_json::from_value::<Vec<ReceiptLine>>(x).ok()).unwrap_or_default();
        if lines.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "KOT_LINES_REQUIRED" }));
        }
        let station = clean(v.get("station").and_then(Value::as_str).unwrap_or("Kitchen"), 40);
        let printer_id = match self.resolve_printer(v.get("printer_id").and_then(Value::as_str), &outlet_id, &station) {
            Ok(p) => p,
            Err(r) => return r,
        };
        let kot_no = clean(v.get("kot_no").and_then(Value::as_str).unwrap_or("KOT-1"), 40);
        let order_type = clean(v.get("order_type").and_then(Value::as_str).unwrap_or("DINE_IN"), 24);
        let table = v.get("table_or_slot").and_then(Value::as_str);
        let note = clean(v.get("chef_note").and_then(Value::as_str).unwrap_or(""), 200);
        let paper_chars = v.get("paper_chars").and_then(Value::as_u64).unwrap_or(42).clamp(32, 48) as usize;
        let duplicate = v.get("duplicate").and_then(Value::as_bool).unwrap_or(false);

        let bytes = encode_kot_ticket_stamped(&kot_no, &station, &order_type, table, &note, &lines, paper_chars, duplicate);
        let b64 = encode_base64_std(&bytes);
        let job = PrintJobRecord {
            id: format!("PJ-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            printer_id,
            kind: "kot".to_owned(),
            reference: kot_no.clone(),
            byte_len: bytes.len(),
            duplicate,
            status: "queued".to_owned(),
            attempts: 1,
            created_unix: now,
        };
        self.settings_print_ext.job_meta.insert(job.id.clone(), PrintJobPayloadMeta {
            job_id: job.id.clone(), escpos_base64: b64.clone(), last_error: String::new(), updated_unix: now,
        });
        self.print_qr.jobs.push(job.clone());
        self.log_audit(&sess.user_id, "print.kot", &job.id, &outlet_id, now, &kot_no);
        HttpResponse::json("201 Created", json!({ "job": job, "escpos_base64": b64 }))
    }

    fn sp_print_receipt(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let order_id = clean(v.get("order_id").and_then(Value::as_str).unwrap_or(""), 64);
        let Some(o) = self.orders.get(&order_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let printer_id = match self.resolve_printer(v.get("printer_id").and_then(Value::as_str), &o.outlet_id, "receipt") {
            Ok(p) => p,
            Err(r) => return r,
        };
        let prev_prints = self.settings_print_ext.receipt_print_counts.get(&order_id).copied().unwrap_or(0);
        let duplicate = v.get("duplicate").and_then(Value::as_bool).unwrap_or(false) || prev_prints > 0;
        let paper_chars = v.get("paper_chars").and_then(Value::as_u64).unwrap_or(42).clamp(32, 48) as usize;
        let open_drawer = v.get("open_drawer").and_then(Value::as_bool).unwrap_or(false);
        let lines: Vec<ReceiptLine> = o.items.iter().map(|it| ReceiptLine {
            name: it.item_name.clone(),
            qty: it.qty as i32,
            amount: format!("Rs {}", format_paise_inr_exact(it.unit_price_paise * it.qty)),
            note: if it.notes.is_empty() { None } else { Some(it.notes.clone()) },
        }).collect();
        let tracking = o.invoice_no.clone().unwrap_or_else(|| o.id.clone());
        let footer = if self.settings_print_ext.profile.receipt_footer.is_empty() {
            format!("Thank you — {}", brand::APP_NAME)
        } else {
            self.settings_print_ext.profile.receipt_footer.clone()
        };
        let payload = ReceiptPayload {
            store_name: self.tools.settings.business_name.clone(),
            outlet_name: self.outlets.get(&o.outlet_id).map(|x| x.name.clone()).unwrap_or_else(|| o.outlet_id.clone()),
            address: self.settings_print_ext.profile.address.clone(),
            gstin: Some(self.tools.settings.gstin.clone()),
            tracking: tracking.clone(),
            order_type: "POS".to_owned(),
            table_or_slot: None,
            date_time: o.business_date.clone(),
            lines,
            subtotal: format!("Rs {}", format_paise_inr_exact(o.pricing.taxable_paise)),
            discount: (o.pricing.discount_paise > 0).then(|| format!("Rs {}", format_paise_inr_exact(o.pricing.discount_paise))),
            cgst: (o.pricing.cgst_paise > 0).then(|| format!("Rs {}", format_paise_inr_exact(o.pricing.cgst_paise))),
            sgst: (o.pricing.sgst_paise > 0).then(|| format!("Rs {}", format_paise_inr_exact(o.pricing.sgst_paise))),
            tax_label: Some("GST".to_owned()),
            tax_amount: format!("Rs {}", format_paise_inr_exact(o.pricing.total_tax_paise)),
            tip: None,
            total: format!("Rs {}", format_paise_inr_exact(o.pricing.grand_total_paise)),
            payment_summary: o.payment_method.to_ascii_uppercase(),
            paper_chars,
            open_drawer,
            footer,
            duplicate,
        };
        let bytes = encode_receipt_ticket(&payload);
        let b64 = encode_base64_std(&bytes);
        let print_count = prev_prints + 1;
        self.settings_print_ext.receipt_print_counts.insert(order_id, print_count);
        let job = PrintJobRecord {
            id: format!("PJ-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: o.outlet_id.clone(),
            printer_id,
            kind: "receipt".to_owned(),
            reference: tracking.clone(),
            byte_len: bytes.len(),
            duplicate,
            status: "queued".to_owned(),
            attempts: 1,
            created_unix: now,
        };
        self.settings_print_ext.job_meta.insert(job.id.clone(), PrintJobPayloadMeta {
            job_id: job.id.clone(), escpos_base64: b64.clone(), last_error: String::new(), updated_unix: now,
        });
        self.print_qr.jobs.push(job.clone());
        self.log_audit(&sess.user_id, "print.receipt", &job.id, &o.outlet_id, now, &format!("{tracking};dup={duplicate}"));
        HttpResponse::json("201 Created", json!({ "job": job, "print_count": print_count, "escpos_base64": b64 }))
    }
}
