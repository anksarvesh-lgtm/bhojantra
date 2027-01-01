//! Phase 6 desktop-only Messaging Gateway REST routes (excluded on Android).

#![cfg(not(target_os = "android"))]

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use bhojantra_core::brand;
use bhojantra_messaging::{
    format_nightly_pnl_summary, send_pdf_bill, verify_gateway_webhook, BookingFsm, DryRunProvider,
    HandoffInbox, SendPacer, WEBHOOK_SIGNATURE_HEADER,
};
use bhojantra_print::pdf::{render_invoice_pdf, InvoiceStamp, PdfInvoice};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct Phase6State {
    pub webhook_secret: String,
    pub fsm: BookingFsm,
    pub handoff: HandoffInbox,
    pub pacer: SendPacer,
    pub provider: DryRunProvider,
}

impl Phase6State {
    pub fn seeded(production_mode: bool) -> Self {
        let webhook_secret = std::env::var("BHOJANTRA_MESSAGING_WEBHOOK_SECRET")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| {
                if production_mode {
                    String::new()
                } else {
                    "dev-messaging-hmac-secret-0123456789abcdef".to_owned()
                }
            });
        Self {
            webhook_secret,
            fsm: BookingFsm::seeded(),
            handoff: HandoffInbox::default(),
            pacer: SendPacer::new(2, 1),
            provider: DryRunProvider::default(),
        }
    }
}

impl ServerState {
    pub(crate) fn dispatch_phase6(&mut self, req: &HttpRequest, now: u64) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/v1/messaging/webhook") => self.p6_webhook(req, now),
            ("POST", "/v1/messaging/send-bill") => self.p6_send_bill(req, now),
            ("GET", "/v1/messaging/handoff") => self.p6_handoff_list(req, now),
            ("POST", "/v1/messaging/nightly-pnl") => self.p6_nightly_pnl(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn p6_webhook(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let sig = req.header(WEBHOOK_SIGNATURE_HEADER).unwrap_or("");
        if !verify_gateway_webhook(&self.phase6.webhook_secret, &req.body, sig) {
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_GATEWAY_HMAC" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let sender = v.get("from").and_then(Value::as_str).unwrap_or("unknown");
        let text = v.get("text").and_then(Value::as_str).unwrap_or("");
        let (reply, open_handoff) = self.phase6.fsm.handle_message(sender, text);
        if open_handoff {
            self.phase6.handoff.open_ticket(sender, text, now);
        }
        HttpResponse::json(
            "200 OK",
            json!({ "reply": reply, "handoff_opened": open_handoff }),
        )
    }

    fn p6_send_bill(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let recipient = v.get("recipient").and_then(Value::as_str).unwrap_or("").trim();
        let inv_no = v.get("invoice_no").and_then(Value::as_str).unwrap_or("DRAFT");
        let total = v.get("grand_total").and_then(Value::as_str).unwrap_or("INR 0.00");
        if recipient.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "RECIPIENT_REQUIRED" }));
        }
        if let Err(code) = self.phase6.pacer.check_and_record(recipient, now) {
            return HttpResponse::json("429 Too Many Requests", json!({ "error": code }));
        }
        let pdf = render_invoice_pdf(&PdfInvoice {
            title: "TAX INVOICE".to_owned(),
            outlet_name: "BHOJANTRA".to_owned(),
            gstin: None,
            tracking: inv_no.to_owned(),
            issued_at: format!("{now}"),
            customer: recipient.to_owned(),
            lines: vec![],
            summary_rows: vec![],
            grand_total: total.to_owned(),
            payment_summary: "Paid at Outlet".to_owned(),
            stamp: InvoiceStamp::Paid,
            watermark_text: Some(brand::APP_NAME.to_owned()),
        });
        match send_pdf_bill(&mut self.phase6.provider, recipient, inv_no, &pdf) {
            Ok(msg_id) => {
                self.log_audit(&sess.user_id, "messaging.send_bill", inv_no, "*", now, recipient);
                HttpResponse::json("200 OK", json!({ "message_id": msg_id, "invoice_no": inv_no }))
            }
            Err(e) => HttpResponse::json("502 Bad Gateway", json!({ "error": e })),
        }
    }

    fn p6_handoff_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "open_count": self.phase6.handoff.open_count(),
                "tickets": self.phase6.handoff.tickets,
            }),
        )
    }

    fn p6_nightly_pnl(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FOUNDER_OR_OWNER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let recipient = v.get("recipient").and_then(Value::as_str).unwrap_or("");
        let summary = format_nightly_pnl_summary(
            v.get("business_date").and_then(Value::as_str).unwrap_or("today"),
            v.get("outlet_name").and_then(Value::as_str).unwrap_or("All Outlets"),
            v.get("gross_sales_paise").and_then(Value::as_i64).unwrap_or(0),
            v.get("expenses_paise").and_then(Value::as_i64).unwrap_or(0),
            v.get("voids_count").and_then(Value::as_u64).unwrap_or(0) as u32,
        );
        HttpResponse::json("200 OK", json!({ "recipient": recipient, "summary": summary }))
    }
}
