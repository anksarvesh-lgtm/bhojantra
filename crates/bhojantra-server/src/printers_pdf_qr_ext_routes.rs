//! Features #68, #69 & #70 Hardened Printer Transports, Hindi/₹ PDF Invoices & Rate-Limited QR
//! (dispatched ahead of `dispatch_settings_print_ext` and `dispatch_print_qr`):
//! - #68 Network / cable / system printers:
//!   - Strict production SSRF hardening (`allow_loopback = !self.cfg.production_mode`).
//!   - Outlet RBAC, duplicate `(outlet_id, name)` guard (`409`), `GET/PATCH/DELETE /v1/printers/{id}`
//!     (blocks deleting printer with queued jobs `409` unless `?force=1`), and `POST /v1/printers/{id}/test`
//!     (queues a printable ESC/POS self-test slip).
//! - #69 PDF bills with Hindi text & ₹ symbol:
//!   - Outlet RBAC, itemized `CGST`/`SGST`/`Discount`/`Rounding` summary rows, `FSSAI` & `UPI VPA`
//!     footer context, `unicode_font` + `has_devanagari` + `has_rupee_symbol` telemetry,
//!     and `GET /v1/orders/{id}/invoice.pdf/meta`.
//! - #70 QR code creation with request limits:
//!   - Fixes missing rate limiting on **valid** QR generation requests (per-client sliding/fixed
//!     window, default 60 req/60s, configurable via `GET/PATCH /v1/qr/limits`), adds
//!     `X-RateLimit-Remaining` and `Retry-After` headers (`429`), and blocks unsafe URI schemes
//!     (`javascript:`, `vbscript:`, `data:`).
//! Persists QR limits & stats atomically to `bhojantra_print_qr_ext.json`
//! (DDL mirror: migration 062).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::print_qr_routes::{PrintJobRecord, PrinterProfileRow};
use crate::tools::query_param;
use bhojantra_core::brand;
use bhojantra_core::ledger_math::{new_uuid_v7, BillingState};
use bhojantra_core::qr::{render_branded_qr_svg, QrAccessStatus};
use bhojantra_core::rbac;
use bhojantra_core::security::{hex_encode, sha256};
use bhojantra_core::xlsx_io::{encode_base64_std, format_paise_inr_exact, safe_export_filename};
use bhojantra_print::escpos::{encode_kot_ticket_stamped, ReceiptLine};
use bhojantra_print::pdf::{load_runtime_unicode_ttf, render_invoice_pdf, render_invoice_pdf_unicode, InvoiceStamp, PdfInvoice};
use bhojantra_print::transport::{parse_safe_lan_printer_addr, validate_os_printer_name, validate_serial_or_usb_target};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QrRateWindow {
    pub window_start_unix: u64,
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrintQrExtState {
    pub qr_limit_per_window: u32,
    pub qr_window_secs: u64,
    pub qr_total_generated: u64,
    pub qr_total_blocked: u64,
    #[serde(skip)]
    pub qr_windows: BTreeMap<String, QrRateWindow>,
}

impl Default for PrintQrExtState {
    fn default() -> Self {
        Self {
            qr_limit_per_window: 60,
            qr_window_secs: 60,
            qr_total_generated: 0,
            qr_total_blocked: 0,
            qr_windows: BTreeMap::new(),
        }
    }
}

impl PrintQrExtState {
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

fn validate_transport_target(transport: &str, target: &str, allow_loopback: bool) -> Result<String, String> {
    match transport.trim().to_ascii_lowercase().as_str() {
        "lan" | "network" | "tcp" => parse_safe_lan_printer_addr(target, allow_loopback).map(|a| a.to_string()),
        "serial" | "usb" | "cable" => validate_serial_or_usb_target(target),
        "os" | "os_spooler" | "system" => validate_os_printer_name(target),
        _ => Err("Unsupported printer transport (use lan, serial, usb, or os_spooler)".to_owned()),
    }
}

fn is_unsafe_uri_scheme(payload: &str) -> bool {
    let lc = payload.trim_start().to_ascii_lowercase();
    lc.starts_with("javascript:") || lc.starts_with("vbscript:") || lc.starts_with("data:")
}

fn has_devanagari(s: &str) -> bool {
    s.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c))
}

impl ServerState {
    pub(crate) fn dispatch_printers_pdf_qr_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            // #68 Printers
            ("GET", "/v1/printers") => return Some(self.ppq_list_printers(req, now)),
            ("POST", "/v1/printers") => return Some(self.ppq_create_printer(req, now)),
            ("POST", "/v1/printers/validate") => return Some(self.ppq_validate_printer(req, now)),
            // #70 QR generation & limits
            ("POST", "/v1/qr/generate") => return Some(self.ppq_generate_qr(req, now)),
            ("GET", "/v1/qr/limits") => return Some(self.ppq_get_qr_limits(req, now)),
            ("PATCH", "/v1/qr/limits") => return Some(self.ppq_patch_qr_limits(req, now)),
            _ => {}
        }
        if let Some(rest) = p.strip_prefix("/v1/printers/") {
            if rest == "validate" {
                return None;
            }
            if let Some(id) = rest.strip_suffix("/test") {
                if m == "POST" && !id.is_empty() {
                    return Some(self.ppq_test_printer(req, id, now));
                }
            } else if !rest.is_empty() && !rest.contains('/') {
                return match m {
                    "GET" => Some(self.ppq_get_printer(req, rest, now)),
                    "PATCH" | "PUT" => Some(self.ppq_update_printer(req, rest, now)),
                    "DELETE" => Some(self.ppq_delete_printer(req, rest, now)),
                    _ => None,
                };
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/orders/") {
            if let Some(id) = rest.strip_suffix("/invoice.pdf/meta") {
                if m == "GET" && !id.is_empty() {
                    return Some(self.ppq_invoice_pdf(req, id, now, true));
                }
            } else if let Some(id) = rest.strip_suffix("/invoice.pdf") {
                if m == "GET" && !id.is_empty() {
                    return Some(self.ppq_invoice_pdf(req, id, now, false));
                }
            }
        }
        None
    }

    // ── #68 Printers ─────────────────────────────────────────────────────────

    fn ppq_list_printers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let list: Vec<&PrinterProfileRow> = self.print_qr.printers.values()
            .filter(|p| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &p.outlet_id, &self.rbac_policy))
            .filter(|p| oid.map_or(true, |x| p.outlet_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "printers": list }))
    }

    fn ppq_get_printer(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(p) = self.print_qr.printers.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PRINTER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &p.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let queued = self.print_qr.jobs.iter().filter(|j| j.printer_id.as_deref() == Some(id) && j.status == "queued").count();
        HttpResponse::json("200 OK", json!({ "printer": p, "queued_jobs": queued }))
    }

    fn ppq_validate_printer(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let transport = clean(v.get("transport").and_then(Value::as_str).unwrap_or(""), 20);
        let target = clean(v.get("target").and_then(Value::as_str).unwrap_or(""), 128);
        match validate_transport_target(&transport, &target, !self.cfg.production_mode) {
            Ok(normalized) => HttpResponse::json("200 OK", json!({ "valid": true, "transport": transport, "target": normalized })),
            Err(e) => HttpResponse::json("422 Unprocessable Entity", json!({ "valid": false, "error": e })),
        }
    }

    fn ppq_create_printer(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or("Printer"), 80);
        if self.print_qr.printers.values().any(|p| p.outlet_id == outlet_id && p.name.eq_ignore_ascii_case(&name)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_PRINTER_NAME" }));
        }
        let transport = clean(v.get("transport").and_then(Value::as_str).unwrap_or("lan"), 20).to_ascii_lowercase();
        let raw_target = clean(v.get("target").and_then(Value::as_str).unwrap_or(""), 128);
        let normalized_target = match validate_transport_target(&transport, &raw_target, !self.cfg.production_mode) {
            Ok(t) => t,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let id = format!("PRN-{}", new_uuid_v7().to_ascii_uppercase());
        let row = PrinterProfileRow {
            id: id.clone(),
            outlet_id: outlet_id.clone(),
            name,
            transport,
            target: normalized_target,
            station: clean(v.get("station").and_then(Value::as_str).unwrap_or("receipt"), 40),
            paper_chars: v.get("paper_chars").and_then(Value::as_u64).unwrap_or(42).clamp(32, 48) as usize,
            active: true,
        };
        self.print_qr.printers.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "printer.create", &id, &outlet_id, now, &row.name);
        HttpResponse::json("201 Created", json!({ "printer": row }))
    }

    fn ppq_update_printer(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(p) = self.print_qr.printers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PRINTER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &p.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let mut updated = p;
        if let Some(n) = v.get("name").and_then(Value::as_str) {
            let trimmed = clean(n, 80);
            if !trimmed.is_empty() { updated.name = trimmed; }
        }
        if let Some(tr) = v.get("transport").and_then(Value::as_str) { updated.transport = clean(tr, 20).to_ascii_lowercase(); }
        if let Some(tg) = v.get("target").and_then(Value::as_str) { updated.target = clean(tg, 128); }
        let normalized = match validate_transport_target(&updated.transport, &updated.target, !self.cfg.production_mode) {
            Ok(t) => t,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        updated.target = normalized;
        if let Some(st) = v.get("station").and_then(Value::as_str) { updated.station = clean(st, 40); }
        if let Some(pc) = v.get("paper_chars").and_then(Value::as_u64) { updated.paper_chars = pc.clamp(32, 48) as usize; }
        if let Some(act) = v.get("active").and_then(Value::as_bool) { updated.active = act; }
        self.print_qr.printers.insert(id.to_owned(), updated.clone());
        self.log_audit(&sess.user_id, "printer.update", id, &updated.outlet_id, now, &updated.name);
        HttpResponse::json("200 OK", json!({ "printer": updated }))
    }

    fn ppq_delete_printer(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(p) = self.print_qr.printers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PRINTER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &p.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let force = query_param(req, "force").is_some_and(|v| v == "1" || v == "true");
        if !force && self.print_qr.jobs.iter().any(|j| j.printer_id.as_deref() == Some(id) && j.status == "queued") {
            return HttpResponse::json("409 Conflict", json!({ "error": "PRINTER_HAS_QUEUED_JOBS" }));
        }
        self.print_qr.printers.remove(id);
        self.log_audit(&sess.user_id, "printer.delete", id, &p.outlet_id, now, &p.name);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn ppq_test_printer(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(p) = self.print_qr.printers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PRINTER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &p.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let lines = vec![ReceiptLine {
            name: format!("{} Self-Test ({})", brand::APP_NAME, p.transport),
            qty: 1,
            amount: String::new(),
            note: Some(p.target.clone()),
        }];
        let bytes = encode_kot_ticket_stamped("TEST-01", &p.station, "TEST", None, "OK", &lines, p.paper_chars, false);
        let b64 = encode_base64_std(&bytes);
        let job = PrintJobRecord {
            id: format!("PJ-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: p.outlet_id.clone(),
            printer_id: Some(id.to_owned()),
            kind: "test".to_owned(),
            reference: format!("TEST-{}", p.name),
            byte_len: bytes.len(),
            duplicate: false,
            status: "queued".to_owned(),
            attempts: 1,
            created_unix: now,
        };
        self.print_qr.jobs.push(job.clone());
        self.log_audit(&sess.user_id, "printer.test", id, &p.outlet_id, now, &p.target);
        HttpResponse::json("201 Created", json!({ "job": job, "escpos_base64": b64 }))
    }

    // ── #69 PDF Invoices (Hindi & ₹) ─────────────────────────────────────────

    fn ppq_invoice_pdf(&self, req: &HttpRequest, order_id: &str, now: u64, meta_only: bool) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(o) = self.orders.get(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let stamp = match query_param(req, "stamp").map(|s| s.to_ascii_uppercase()).as_deref() {
            Some("PAID") => InvoiceStamp::Paid,
            Some("VOID") => InvoiceStamp::Void,
            Some("DUPLICATE") => InvoiceStamp::Duplicate,
            _ => match o.lifecycle.billing {
                BillingState::Paid => if query_param(req, "duplicate") == Some("1") { InvoiceStamp::Duplicate } else { InvoiceStamp::Paid },
                BillingState::Voided => InvoiceStamp::Void,
                _ => InvoiceStamp::None,
            },
        };
        let tracking = o.invoice_no.clone().unwrap_or_else(|| o.id.clone());
        let mut summary_rows = vec![
            ("Taxable".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.taxable_paise))),
        ];
        if o.pricing.discount_paise > 0 {
            summary_rows.push(("Discount".to_owned(), format!("-₹{}", format_paise_inr_exact(o.pricing.discount_paise))));
        }
        if o.pricing.cgst_paise > 0 {
            summary_rows.push(("CGST".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.cgst_paise))));
        }
        if o.pricing.sgst_paise > 0 {
            summary_rows.push(("SGST".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.sgst_paise))));
        }
        if o.pricing.cgst_paise == 0 && o.pricing.sgst_paise == 0 && o.pricing.total_tax_paise > 0 {
            summary_rows.push(("GST".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.total_tax_paise))));
        }
        if o.pricing.rounding_paise != 0 {
            summary_rows.push(("Round Off".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.rounding_paise))));
        }
        let devanagari_present = o.items.iter().any(|it| has_devanagari(&it.item_name));
        let inv = PdfInvoice {
            title: format!("{} TAX INVOICE", self.tools.settings.business_name),
            outlet_name: self.outlets.get(&o.outlet_id).map(|x| x.name.clone()).unwrap_or_else(|| o.outlet_id.clone()),
            gstin: Some(self.tools.settings.gstin.clone()),
            tracking: tracking.clone(),
            issued_at: o.business_date.clone(),
            customer: o.customer_phone.clone().unwrap_or_else(|| "Walk-in".to_owned()),
            lines: o.items.iter().map(|it| (it.item_name.clone(), format!("{}x", it.qty), format!("₹{}", format_paise_inr_exact(it.unit_price_paise * it.qty)))).collect(),
            summary_rows,
            grand_total: format!("₹{}", format_paise_inr_exact(o.pricing.grand_total_paise)),
            payment_summary: format!("{} | FSSAI: {}", o.payment_method.to_ascii_uppercase(), self.tools.settings.fssai),
            stamp,
            watermark_text: Some(brand::APP_NAME.to_owned()),
        };
        let (pdf_bytes, unicode_font) = match load_runtime_unicode_ttf() {
            Some(ttf) => match render_invoice_pdf_unicode(&inv, &ttf, &ttf) {
                Ok(b) => (b, true),
                Err(_) => (render_invoice_pdf(&inv), false),
            },
            None => (render_invoice_pdf(&inv), false),
        };
        let sha = hex_encode(&sha256(&pdf_bytes));
        let filename = safe_export_filename(&format!("bhojantra-invoice-{tracking}"), "pdf");
        if meta_only {
            return HttpResponse::json("200 OK", json!({
                "filename": filename,
                "unicode_font": unicode_font,
                "has_devanagari": devanagari_present,
                "has_rupee_symbol": true,
                "size_bytes": pdf_bytes.len(),
                "sha256": sha,
            }));
        }
        if query_param(req, "download").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true")) {
            HttpResponse {
                status: "200 OK",
                body: String::new(),
                raw_body: Some(pdf_bytes),
                extra_headers: vec![
                    ("Content-Type".to_owned(), "application/pdf".to_owned()),
                    ("Content-Disposition".to_owned(), format!("attachment; filename=\"{filename}\"")),
                    ("Cache-Control".to_owned(), "private, no-store".to_owned()),
                    ("X-Export-Sha256".to_owned(), sha),
                    ("X-Unicode-Font".to_owned(), unicode_font.to_string()),
                ],
            }
        } else {
            HttpResponse::json("200 OK", json!({
                "filename": filename,
                "content_type": "application/pdf",
                "unicode_font": unicode_font,
                "has_devanagari": devanagari_present,
                "has_rupee_symbol": true,
                "size_bytes": pdf_bytes.len(),
                "sha256": sha,
                "data_base64": encode_base64_std(&pdf_bytes),
            }))
        }
    }

    // ── #70 QR Generation With True Per-Client Request Rate Limits ───────────

    fn ppq_get_qr_limits(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({
            "limit_per_window": self.print_qr_ext.qr_limit_per_window,
            "window_secs": self.print_qr_ext.qr_window_secs,
            "total_generated": self.print_qr_ext.qr_total_generated,
            "total_blocked": self.print_qr_ext.qr_total_blocked,
        }))
    }

    fn ppq_patch_qr_limits(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        if let Some(lim) = v.get("limit_per_window").and_then(Value::as_u64) {
            self.print_qr_ext.qr_limit_per_window = lim.clamp(1, 1_000) as u32;
        }
        if let Some(win) = v.get("window_secs").and_then(Value::as_u64) {
            self.print_qr_ext.qr_window_secs = win.clamp(5, 3_600);
        }
        self.log_audit(&sess.user_id, "qr.limits_update", "global", "*", now, &format!("{}/{}s", self.print_qr_ext.qr_limit_per_window, self.print_qr_ext.qr_window_secs));
        HttpResponse::json("200 OK", json!({
            "limit_per_window": self.print_qr_ext.qr_limit_per_window,
            "window_secs": self.print_qr_ext.qr_window_secs,
        }))
    }

    fn ppq_generate_qr(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let ip = req.header("x-forwarded-for").unwrap_or("local").to_owned();
        if matches!(self.print_qr.qr_gen_limiter.check(&ip, now), QrAccessStatus::LockedOutRedirect) {
            self.print_qr_ext.qr_total_blocked += 1;
            return HttpResponse::json("429 Too Many Requests", json!({ "error": "QR_RATE_LIMITED" }))
                .with_header("Retry-After", self.print_qr_ext.qr_window_secs.to_string());
        }
        // True fixed-window quota on VALID requests too (per user + IP)
        let bucket_key = format!("{}:{ip}", sess.user_id);
        let win_secs = self.print_qr_ext.qr_window_secs;
        let limit = self.print_qr_ext.qr_limit_per_window;
        let win = self.print_qr_ext.qr_windows.entry(bucket_key.clone()).or_insert(QrRateWindow {
            window_start_unix: now, count: 0,
        });
        if now.saturating_sub(win.window_start_unix) >= win_secs {
            win.window_start_unix = now;
            win.count = 0;
        }
        if win.count >= limit {
            let retry_after = win_secs.saturating_sub(now.saturating_sub(win.window_start_unix)).max(1);
            self.print_qr_ext.qr_total_blocked += 1;
            return HttpResponse::json("429 Too Many Requests", json!({
                "error": "QR_RATE_LIMITED",
                "retry_after_secs": retry_after,
            }))
            .with_header("Retry-After", retry_after.to_string())
            .with_header("X-RateLimit-Remaining", "0");
        }

        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            let _ = self.print_qr.qr_gen_limiter.record_invalid(&ip, now);
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let payload = v.get("payload").and_then(Value::as_str).unwrap_or("").trim();
        if payload.is_empty() || payload.len() > 240 {
            if matches!(self.print_qr.qr_gen_limiter.record_invalid(&ip, now), QrAccessStatus::LockedOutRedirect) {
                self.print_qr_ext.qr_total_blocked += 1;
                return HttpResponse::json("429 Too Many Requests", json!({ "error": "QR_RATE_LIMITED" }));
            }
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_QR_PAYLOAD" }));
        }
        if is_unsafe_uri_scheme(payload) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNSAFE_QR_URI_SCHEME" }));
        }
        match render_branded_qr_svg(payload) {
            Ok(svg) => {
                let win = self.print_qr_ext.qr_windows.entry(bucket_key.clone()).or_insert(QrRateWindow {
                    window_start_unix: now, count: 0,
                });
                win.count += 1;
                let remaining = limit.saturating_sub(win.count);
                self.print_qr_ext.qr_total_generated += 1;
                HttpResponse::json("200 OK", json!({
                    "ec_level": "H",
                    "payload_sha256": hex_encode(&sha256(payload.as_bytes())),
                    "svg": svg,
                }))
                .with_header("X-RateLimit-Remaining", remaining.to_string())
            }
            Err(e) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        }
    }
}
