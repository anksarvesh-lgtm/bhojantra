//! Section J — Printing & QR Suite completing Features #66–#70:
//! - #66 `GET /v1/print/jobs` & `POST /v1/print/jobs/{id}/retry` (durable job queue)
//! - #67 `POST /v1/print/kot` & `POST /v1/print/receipt` (ESC/POS via `bhojantra-print`)
//! - #68 `GET/POST /v1/printers`, `DELETE /v1/printers/{id}`, `POST /v1/printers/validate`
//!       (LAN TCP, USB/Serial cable & OS spooler validation via `bhojantra_print::transport`)
//! - #69 `GET /v1/orders/{id}/invoice.pdf` (PDF-1.4 w/ Hindi/`₹` Unicode TTF when present,
//!       `PAID`/`VOID`/`DUPLICATE` stamp, dual binary `?download=1` or JSON base64)
//! - #70 `POST /v1/qr/generate` (branded QR-H SVG + `QrRateLimiter` abuse guard `429`)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::brand;
use bhojantra_core::ledger_math::{new_uuid_v7, BillingState};
use bhojantra_core::qr::{render_branded_qr_svg, QrAccessStatus, QrRateLimiter};
use bhojantra_core::security::{hex_encode, sha256};
use bhojantra_core::xlsx_io::{encode_base64_std, format_paise_inr_exact, safe_export_filename};
use bhojantra_print::escpos::{encode_kot_ticket_stamped, encode_receipt_ticket, ReceiptLine, ReceiptPayload};
use bhojantra_print::pdf::{load_runtime_unicode_ttf, render_invoice_pdf, render_invoice_pdf_unicode, InvoiceStamp, PdfInvoice};
use bhojantra_print::transport::{parse_safe_lan_printer_addr, validate_os_printer_name, validate_serial_or_usb_target};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrinterProfileRow {
    pub id: String,
    pub outlet_id: String,
    pub name: String,
    pub transport: String, // lan | serial | usb | os_spooler
    pub target: String,
    pub station: String,
    pub paper_chars: usize,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrintJobRecord {
    pub id: String,
    pub outlet_id: String,
    pub printer_id: Option<String>,
    pub kind: String, // kot | receipt | pdf
    pub reference: String,
    pub byte_len: usize,
    pub duplicate: bool,
    pub status: String, // queued | printed | failed
    pub attempts: u32,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrintQrState {
    pub printers: BTreeMap<String, PrinterProfileRow>,
    pub jobs: Vec<PrintJobRecord>,
    #[serde(skip)]
    pub qr_gen_limiter: QrRateLimiter,
}

impl PrintQrState {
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

fn validate_transport_target(transport: &str, target: &str) -> Result<String, String> {
    match transport.trim().to_ascii_lowercase().as_str() {
        "lan" | "network" | "tcp" => parse_safe_lan_printer_addr(target, true).map(|a| a.to_string()),
        "serial" | "usb" | "cable" => validate_serial_or_usb_target(target),
        "os" | "os_spooler" | "system" => validate_os_printer_name(target),
        _ => Err("Unsupported printer transport (use lan, serial, usb, or os_spooler)".to_owned()),
    }
}

impl ServerState {
    pub(crate) fn dispatch_print_qr(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/print/jobs") => self.pq_list_jobs(req, now),
            ("POST", "/v1/print/kot") => self.pq_print_kot(req, now),
            ("POST", "/v1/print/receipt") => self.pq_print_receipt(req, now),
            ("GET", "/v1/printers") => self.pq_list_printers(req, now),
            ("POST", "/v1/printers") => self.pq_create_printer(req, now),
            ("POST", "/v1/printers/validate") => self.pq_validate_printer(req, now),
            ("POST", "/v1/qr/generate") => self.pq_generate_qr(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/print/jobs/") {
                    if let Some(id) = rest.strip_suffix("/retry") {
                        if m == "POST" && !id.is_empty() { return Some(self.pq_retry_job(req, id, now)); }
                    }
                } else if let Some(id) = p.strip_prefix("/v1/printers/") {
                    if m == "DELETE" && !id.is_empty() && !id.contains('/') {
                        return Some(self.pq_delete_printer(req, id, now));
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/orders/") {
                    if let Some(order_id) = rest.strip_suffix("/invoice.pdf") {
                        if m == "GET" && !order_id.is_empty() {
                            return Some(self.pq_invoice_pdf(req, order_id, now));
                        }
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    // ── #66 Print Job Queue ──────────────────────────────────────────────────

    fn pq_list_jobs(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self.print_qr.jobs.iter()
            .filter(|j| oid.map_or(true, |x| j.outlet_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "jobs": list }))
    }

    fn pq_retry_job(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(job) = self.print_qr.jobs.iter_mut().find(|j| j.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PRINT_JOB_NOT_FOUND" }));
        };
        job.attempts = job.attempts.saturating_add(1);
        job.status = "queued".to_owned();
        let snap = job.clone();
        self.log_audit(&sess.user_id, "print.retry", id, &snap.outlet_id, now, &snap.reference);
        HttpResponse::json("200 OK", json!({ "job": snap }))
    }

    // ── #67 ESC/POS KOT & Receipt Ticket Generation ──────────────────────────

    fn pq_print_kot(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let kot_no = v.get("kot_no").and_then(Value::as_str).unwrap_or("KOT-1");
        let station = v.get("station").and_then(Value::as_str).unwrap_or("Kitchen");
        let order_type = v.get("order_type").and_then(Value::as_str).unwrap_or("DINE_IN");
        let table = v.get("table_or_slot").and_then(Value::as_str);
        let note = v.get("chef_note").and_then(Value::as_str).unwrap_or("");
        let paper_chars = v.get("paper_chars").and_then(Value::as_u64).unwrap_or(42) as usize;
        let duplicate = v.get("duplicate").and_then(Value::as_bool).unwrap_or(false);
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        let lines: Vec<ReceiptLine> = v.get("lines").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();

        let bytes = encode_kot_ticket_stamped(kot_no, station, order_type, table, note, &lines, paper_chars, duplicate);
        let job = PrintJobRecord {
            id: format!("PJ-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            printer_id: v.get("printer_id").and_then(Value::as_str).map(str::to_owned),
            kind: "kot".to_owned(),
            reference: kot_no.to_owned(),
            byte_len: bytes.len(),
            duplicate,
            status: "queued".to_owned(),
            attempts: 1,
            created_unix: now,
        };
        self.print_qr.jobs.push(job.clone());
        self.log_audit(&sess.user_id, "print.kot", &job.id, &outlet_id, now, kot_no);
        HttpResponse::json("201 Created", json!({ "job": job, "escpos_base64": encode_base64_std(&bytes) }))
    }

    fn pq_print_receipt(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let order_id = v.get("order_id").and_then(Value::as_str).unwrap_or("");
        let duplicate = v.get("duplicate").and_then(Value::as_bool).unwrap_or(false);
        let paper_chars = v.get("paper_chars").and_then(Value::as_u64).unwrap_or(42) as usize;
        let open_drawer = v.get("open_drawer").and_then(Value::as_bool).unwrap_or(false);
        let Some(o) = self.orders.get(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        let lines: Vec<ReceiptLine> = o.items.iter().map(|it| ReceiptLine {
            name: it.item_name.clone(),
            qty: it.qty as i32,
            amount: format!("Rs {}", format_paise_inr_exact(it.unit_price_paise * it.qty)),
            note: if it.notes.is_empty() { None } else { Some(it.notes.clone()) },
        }).collect();
        let tracking = o.invoice_no.clone().unwrap_or_else(|| o.id.clone());
        let outlet_id = o.outlet_id.clone();
        let payload = ReceiptPayload {
            store_name: self.tools.settings.business_name.clone(),
            outlet_name: self.outlets.get(&outlet_id).map(|x| x.name.clone()).unwrap_or_else(|| outlet_id.clone()),
            address: "Outlet Counter".to_owned(),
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
            footer: format!("Thank you — {}", brand::APP_NAME),
            duplicate,
        };
        let bytes = encode_receipt_ticket(&payload);
        let job = PrintJobRecord {
            id: format!("PJ-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            printer_id: v.get("printer_id").and_then(Value::as_str).map(str::to_owned),
            kind: "receipt".to_owned(),
            reference: tracking.clone(),
            byte_len: bytes.len(),
            duplicate,
            status: "queued".to_owned(),
            attempts: 1,
            created_unix: now,
        };
        self.print_qr.jobs.push(job.clone());
        self.log_audit(&sess.user_id, "print.receipt", &job.id, &outlet_id, now, &tracking);
        HttpResponse::json("201 Created", json!({ "job": job, "escpos_base64": encode_base64_std(&bytes) }))
    }

    // ── #68 Network / Cable / System Printer Profiles ────────────────────────

    fn pq_list_printers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let list: Vec<_> = self.print_qr.printers.values().collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "printers": list }))
    }

    fn pq_validate_printer(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let transport = v.get("transport").and_then(Value::as_str).unwrap_or("");
        let target = v.get("target").and_then(Value::as_str).unwrap_or("");
        match validate_transport_target(transport, target) {
            Ok(normalized) => HttpResponse::json("200 OK", json!({ "valid": true, "transport": transport, "target": normalized })),
            Err(e) => HttpResponse::json("422 Unprocessable Entity", json!({ "valid": false, "error": e })),
        }
    }

    fn pq_create_printer(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let transport = v.get("transport").and_then(Value::as_str).unwrap_or("lan").to_ascii_lowercase();
        let raw_target = v.get("target").and_then(Value::as_str).unwrap_or("");
        let normalized_target = match validate_transport_target(&transport, raw_target) {
            Ok(t) => t,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let id = format!("PRN-{}", new_uuid_v7().to_ascii_uppercase());
        let row = PrinterProfileRow {
            id: id.clone(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            name: v.get("name").and_then(Value::as_str).unwrap_or("Printer").to_owned(),
            transport,
            target: normalized_target,
            station: v.get("station").and_then(Value::as_str).unwrap_or("receipt").to_owned(),
            paper_chars: v.get("paper_chars").and_then(Value::as_u64).unwrap_or(42).clamp(32, 48) as usize,
            active: true,
        };
        self.print_qr.printers.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "printer.create", &id, &row.outlet_id, now, &row.name);
        HttpResponse::json("201 Created", json!({ "printer": row }))
    }

    fn pq_delete_printer(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(p) = self.print_qr.printers.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PRINTER_NOT_FOUND" }));
        };
        self.log_audit(&sess.user_id, "printer.delete", id, &p.outlet_id, now, &p.name);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    // ── #69 PDF Invoice with Hindi & ₹ Support ───────────────────────────────

    fn pq_invoice_pdf(&self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(o) = self.orders.get(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        let stamp = match o.lifecycle.billing {
            BillingState::Paid => if query_param(req, "duplicate") == Some("1") { InvoiceStamp::Duplicate } else { InvoiceStamp::Paid },
            BillingState::Voided => InvoiceStamp::Void,
            _ => InvoiceStamp::None,
        };
        let tracking = o.invoice_no.clone().unwrap_or_else(|| o.id.clone());
        let inv = PdfInvoice {
            title: format!("{} TAX INVOICE", self.tools.settings.business_name),
            outlet_name: self.outlets.get(&o.outlet_id).map(|x| x.name.clone()).unwrap_or_else(|| o.outlet_id.clone()),
            gstin: Some(self.tools.settings.gstin.clone()),
            tracking: tracking.clone(),
            issued_at: o.business_date.clone(),
            customer: o.customer_phone.clone().unwrap_or_else(|| "Walk-in".to_owned()),
            lines: o.items.iter().map(|it| (it.item_name.clone(), format!("{}x", it.qty), format!("₹{}", format_paise_inr_exact(it.unit_price_paise * it.qty)))).collect(),
            summary_rows: vec![
                ("Taxable".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.taxable_paise))),
                ("GST".to_owned(), format!("₹{}", format_paise_inr_exact(o.pricing.total_tax_paise))),
            ],
            grand_total: format!("₹{}", format_paise_inr_exact(o.pricing.grand_total_paise)),
            payment_summary: o.payment_method.to_ascii_uppercase(),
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
                ],
            }
        } else {
            HttpResponse::json(
                "200 OK",
                json!({
                    "filename": filename,
                    "content_type": "application/pdf",
                    "unicode_font": unicode_font,
                    "size_bytes": pdf_bytes.len(),
                    "sha256": sha,
                    "data_base64": encode_base64_std(&pdf_bytes),
                }),
            )
        }
    }

    // ── #70 Branded QR-H SVG Generation with Rate Limit ──────────────────────

    fn pq_generate_qr(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let ip = req.header("x-forwarded-for").unwrap_or("local").to_owned();
        if matches!(self.print_qr.qr_gen_limiter.check(&ip, now), QrAccessStatus::LockedOutRedirect) {
            return HttpResponse::json("429 Too Many Requests", json!({ "error": "QR_RATE_LIMITED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            let _ = self.print_qr.qr_gen_limiter.record_invalid(&ip, now);
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let payload = v.get("payload").and_then(Value::as_str).unwrap_or("").trim();
        if payload.is_empty() || payload.len() > 240 {
            if matches!(self.print_qr.qr_gen_limiter.record_invalid(&ip, now), QrAccessStatus::LockedOutRedirect) {
                return HttpResponse::json("429 Too Many Requests", json!({ "error": "QR_RATE_LIMITED" }));
            }
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_QR_PAYLOAD" }));
        }
        match render_branded_qr_svg(payload) {
            Ok(svg) => HttpResponse::json("200 OK", json!({ "ec_level": "H", "payload_sha256": hex_encode(&sha256(payload.as_bytes())), "svg": svg })),
            Err(e) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        }
    }
}
