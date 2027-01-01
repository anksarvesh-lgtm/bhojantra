//! Local print job queue with retry semantics and printer routing.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrintJobKind {
    CustomerReceipt,
    KotKitchen,
    KotBar,
    TestPage,
    PayrollSlip,
}

impl PrintJobKind {
    pub fn label(self) -> &'static str {
        match self {
            PrintJobKind::CustomerReceipt => "Customer Bill",
            PrintJobKind::KotKitchen => "KOT Kitchen",
            PrintJobKind::KotBar => "KOT Bar",
            PrintJobKind::TestPage => "Test Page",
            PrintJobKind::PayrollSlip => "Payslip",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrintJobStatus {
    Queued,
    Sending,
    Printed,
    Failed,
}

impl PrintJobStatus {
    pub fn label(self) -> &'static str {
        match self {
            PrintJobStatus::Queued => "Queued",
            PrintJobStatus::Sending => "Sending",
            PrintJobStatus::Printed => "Printed",
            PrintJobStatus::Failed => "Failed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrintJob {
    pub id: u64,
    pub outlet_id: String,
    pub kind: PrintJobKind,
    pub printer_name: String,
    pub reference: String,
    pub payload_bytes: usize,
    pub attempts: u8,
    pub status: PrintJobStatus,
    pub last_error: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrintQueue {
    pub next_id: u64,
    pub jobs: Vec<PrintJob>,
}

impl PrintQueue {
    pub fn new() -> Self {
        Self { next_id: 1, jobs: Vec::new() }
    }

    pub fn enqueue(
        &mut self,
        outlet_id: impl Into<String>,
        kind: PrintJobKind,
        printer_name: impl Into<String>,
        reference: impl Into<String>,
        payload_bytes: usize,
        created_at: impl Into<String>,
    ) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        self.jobs.insert(
            0,
            PrintJob {
                id,
                outlet_id: outlet_id.into(),
                kind,
                printer_name: printer_name.into(),
                reference: reference.into(),
                payload_bytes,
                attempts: 0,
                status: PrintJobStatus::Queued,
                last_error: None,
                created_at: created_at.into(),
            },
        );
        if self.jobs.len() > 200 {
            self.jobs.truncate(200);
        }
        id
    }

    pub fn mark_printed(&mut self, id: u64) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
            j.attempts = j.attempts.saturating_add(1);
            j.status = PrintJobStatus::Printed;
            j.last_error = None;
        }
    }

    pub fn mark_failed(&mut self, id: u64, err: impl Into<String>) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
            j.attempts = j.attempts.saturating_add(1);
            j.status = PrintJobStatus::Failed;
            j.last_error = Some(err.into());
        }
    }

    pub fn retry(&mut self, id: u64) {
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == id) {
            j.status = PrintJobStatus::Queued;
            j.last_error = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::escpos::{encode_escpos_raster_gs_v0, encode_kot_ticket, encode_receipt_ticket, ReceiptLine, ReceiptPayload};
    use crate::pdf::{render_invoice_pdf, PdfInvoice};
    use crate::transport::{parse_safe_lan_printer_addr, validate_os_printer_name, validate_serial_or_usb_target};

    #[test]
    fn lan_validator_enforces_private_ranges() {
        assert!(parse_safe_lan_printer_addr("192.168.1.40:9100", false).is_ok());
        assert!(parse_safe_lan_printer_addr("10.0.0.15:9100", false).is_ok());
        assert!(parse_safe_lan_printer_addr("8.8.8.8:9100", false).is_err());
        assert!(parse_safe_lan_printer_addr("127.0.0.1:9100", false).is_err());
        assert!(parse_safe_lan_printer_addr("127.0.0.1:9100", true).is_ok());
        assert!(parse_safe_lan_printer_addr("192.168.1.40:0", false).is_err());
    }

    #[test]
    fn serial_and_spooler_validators() {
        assert_eq!(validate_serial_or_usb_target("com3").unwrap(), "COM3");
        assert!(validate_serial_or_usb_target("/dev/usb/lp0").is_ok());
        assert!(validate_serial_or_usb_target("/dev/rfcomm0").is_ok());
        assert!(validate_serial_or_usb_target("/dev/../etc/passwd").is_err());
        assert!(validate_serial_or_usb_target("COM999").is_err());
        assert!(validate_os_printer_name("EPSON_TM_T82").is_ok());
        assert!(validate_os_printer_name("bad;name").is_err());
    }

    #[test]
    fn escpos_raster_and_tickets() {
        let bmp = vec![0xAA; 4 * 8];
        let r = encode_escpos_raster_gs_v0(4, 8, &bmp).unwrap();
        assert_eq!(&r[..4], &[0x1D, 0x76, 0x30, 0x00]);
        assert_eq!(r.len(), 8 + 32);
        assert!(encode_escpos_raster_gs_v0(4, 8, &[0; 3]).is_err());

        let bill = encode_receipt_ticket(&ReceiptPayload {
            store_name: "BHOJANTRA".into(),
            outlet_name: "Flagship Branch".into(),
            address: "100 Main Road".into(),
            gstin: Some("09ABCDE1234F1Z5".into()),
            tracking: "ORD-101".into(),
            order_type: "Dining".into(),
            table_or_slot: Some("T-02".into()),
            date_time: "2026-12-30 17:30".into(),
            lines: vec![ReceiptLine { name: "Cold Brew".into(), qty: 2, amount: "360.00".into(), note: Some("Less ice".into()) }],
            subtotal: "360.00".into(),
            discount: None,
            cgst: Some("9.00".into()),
            sgst: Some("9.00".into()),
            tax_label: None,
            tax_amount: "18.00".into(),
            tip: None,
            total: "378.00".into(),
            payment_summary: "UPI 378.00".into(),
            paper_chars: 42,
            open_drawer: true,
            footer: "Thank you!".into(),
            duplicate: false,
        });
        assert!(bill.ends_with(&[0x1D, 0x56, 0x42, 0x00]));
        assert!(String::from_utf8_lossy(&bill).contains("CGST"));
        assert!(!String::from_utf8_lossy(&bill).contains("DUPLICATE"));

        let dup_bill = encode_receipt_ticket(&ReceiptPayload {
            store_name: "BHOJANTRA".into(),
            outlet_name: "Flagship".into(),
            address: "100 Main Road".into(),
            gstin: None,
            tracking: "ORD-101".into(),
            order_type: "Dining".into(),
            table_or_slot: None,
            date_time: "2026-12-30".into(),
            lines: vec![],
            subtotal: "0.00".into(),
            discount: None,
            cgst: None,
            sgst: None,
            tax_label: None,
            tax_amount: "0.00".into(),
            tip: None,
            total: "0.00".into(),
            payment_summary: "Cash".into(),
            paper_chars: 32,
            open_drawer: false,
            footer: "Bye".into(),
            duplicate: true,
        });
        assert!(String::from_utf8_lossy(&dup_bill).contains("*** DUPLICATE ***"));

        let kot = encode_kot_ticket("K-19", "KITCHEN", "Dining", Some("T-02"), "Allergy: nuts", &[], 32);
        assert!(String::from_utf8_lossy(&kot).contains("KOT K-19"));
        let kot_dup = crate::escpos::encode_kot_ticket_stamped("K-19", "KITCHEN", "Dining", Some("T-02"), "", &[], 32, true);
        assert!(String::from_utf8_lossy(&kot_dup).contains("*** DUPLICATE ***"));
    }

    #[test]
    fn pdf_invoice_is_valid_pdf14_with_watermark_and_stamps() {
        let base = PdfInvoice {
            title: "Tax Invoice".into(),
            outlet_name: "Main Branch".into(),
            gstin: Some("09ABCDE1234F1Z5".into()),
            tracking: "INV-2026-01".into(),
            issued_at: "2026-12-30".into(),
            customer: "Walk-in Guest".into(),
            lines: vec![("Espresso Tonic".into(), "2 / 2101".into(), "340.00".into())],
            summary_rows: vec![("CGST 2.5%".into(), "8.50".into()), ("SGST 2.5%".into(), "8.50".into())],
            grand_total: "357.00".into(),
            payment_summary: "UPI 357.00".into(),
            stamp: crate::pdf::InvoiceStamp::Paid,
            watermark_text: Some("BHOJANTRA".into()),
        };
        let bytes = render_invoice_pdf(&base);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("%PDF-1.4\n"));
        assert!(text.contains("/BaseFont /Times-Roman"));
        assert!(text.contains("/ca 0.055 /CA 0.055"));
        assert!(text.contains("(PAID) Tj"));
        assert!(text.contains("xref"));
        assert!(text.ends_with("%%EOF\n"));

        let mut void_inv = base.clone();
        void_inv.stamp = crate::pdf::InvoiceStamp::Void;
        assert!(String::from_utf8_lossy(&render_invoice_pdf(&void_inv)).contains("(VOID) Tj"));

        let mut dup_inv = base.clone();
        dup_inv.stamp = crate::pdf::InvoiceStamp::Duplicate;
        assert!(String::from_utf8_lossy(&render_invoice_pdf(&dup_inv)).contains("(DUPLICATE) Tj"));

        // If an OS standalone Unicode TTF is available (e.g., Arial Unicode.ttf on macOS), verify CIDFontType2 + ToUnicode
        if let Some(ttf) = crate::pdf::load_runtime_unicode_ttf() {
            let mut uni = base;
            uni.lines = vec![("मसाला चाय (Masala Chai)".into(), "2 / 2101".into(), "₹120.00".into())];
            uni.grand_total = "₹126.00".into();
            let ubytes = crate::pdf::render_invoice_pdf_unicode(&uni, &ttf, &ttf).unwrap();
            let utext = String::from_utf8_lossy(&ubytes);
            assert!(utext.starts_with("%PDF-1.4\n"));
            assert!(utext.contains("/Subtype /CIDFontType2"));
            assert!(utext.contains("/Encoding /Identity-H"));
            assert!(utext.contains("/ToUnicode"));
            assert!(utext.contains("/ca 0.055 /CA 0.055"));
            assert!(utext.ends_with("%%EOF\n"));
        }
    }

    #[test]
    fn print_agent_all_7_routes_and_duplicate_stamp() {
        use crate::agent::{handle_agent_request, AgentConfig, AgentRequest, AgentState, AGENT_TOKEN_HEADER};
        use std::collections::HashMap;

        let cfg = AgentConfig {
            auth_token: "agent-secret-token-012345".into(),
            allowed_origins: vec!["http://127.0.0.1:8080".into()],
            dry_run: true,
        };
        let mut st = AgentState::default();
        let auth = |extra: &[(&str, &str)]| {
            let mut h = HashMap::new();
            h.insert(AGENT_TOKEN_HEADER.to_owned(), cfg.auth_token.clone());
            for (k, v) in extra {
                h.insert(k.to_ascii_lowercase(), (*v).to_owned());
            }
            h
        };

        // 1. GET /health (public)
        let h = handle_agent_request(&cfg, &mut st, &AgentRequest { method: "GET".into(), path: "/health".into(), headers: HashMap::new(), body: vec![] });
        assert_eq!(h.status, "200 OK");
        assert!(h.body.contains("127.0.0.1:9199"));

        // OPTIONS CORS preflight
        let mut cors_h = HashMap::new();
        cors_h.insert("origin".into(), "http://127.0.0.1:8080".into());
        let opt = handle_agent_request(&cfg, &mut st, &AgentRequest { method: "OPTIONS".into(), path: "/v1/print".into(), headers: cors_h, body: vec![] });
        assert_eq!(opt.status, "204 No Content");
        assert_eq!(opt.allow_origin.as_deref(), Some("http://127.0.0.1:8080"));

        // Missing token -> 401
        let unauth = handle_agent_request(&cfg, &mut st, &AgentRequest { method: "GET".into(), path: "/v1/printers".into(), headers: HashMap::new(), body: vec![] });
        assert_eq!(unauth.status, "401 Unauthorized");

        // 2 & 3. PUT /v1/printers/default -> GET /v1/printers
        let prn_body = serde_json::json!({ "id": "p1", "name": "POS-80", "transport": "LanTcp", "target": "192.168.1.40:9100", "paper_chars": 42 }).to_string().into_bytes();
        assert_eq!(handle_agent_request(&cfg, &mut st, &AgentRequest { method: "PUT".into(), path: "/v1/printers/default".into(), headers: auth(&[]), body: prn_body }).status, "200 OK");
        let list = handle_agent_request(&cfg, &mut st, &AgentRequest { method: "GET".into(), path: "/v1/printers".into(), headers: auth(&[]), body: vec![] });
        assert!(list.body.contains("POS-80"));

        // 4. POST /v1/print (first = original, second same reference = DUPLICATE)
        let print_body = serde_json::json!({
            "outlet_id": "out-main",
            "reference": "INV-009",
            "job": { "kind": "kot", "kot_no": "K-9", "station": "KITCHEN", "order_type": "Dining", "table_or_slot": "T-1", "chef_note": "", "lines": [], "paper_chars": 32 }
        }).to_string().into_bytes();
        let p1 = handle_agent_request(&cfg, &mut st, &AgentRequest { method: "POST".into(), path: "/v1/print".into(), headers: auth(&[]), body: print_body.clone() });
        assert_eq!(p1.status, "200 OK");
        assert!(p1.body.contains("\"duplicate\":false"));

        let p2 = handle_agent_request(&cfg, &mut st, &AgentRequest { method: "POST".into(), path: "/v1/print".into(), headers: auth(&[]), body: print_body });
        assert_eq!(p2.status, "200 OK");
        assert!(p2.body.contains("\"duplicate\":true"));

        // 5. POST /v1/test-print
        let tp = handle_agent_request(&cfg, &mut st, &AgentRequest { method: "POST".into(), path: "/v1/test-print".into(), headers: auth(&[]), body: vec![] });
        assert_eq!(tp.status, "200 OK");

        // 6. GET /v1/queue
        let q = handle_agent_request(&cfg, &mut st, &AgentRequest { method: "GET".into(), path: "/v1/queue".into(), headers: auth(&[]), body: vec![] });
        assert_eq!(q.status, "200 OK");
        assert!(q.body.contains("INV-009"));

        // 7. POST /v1/queue/retry (already printed -> duplicate=true)
        let r = handle_agent_request(&cfg, &mut st, &AgentRequest { method: "POST".into(), path: "/v1/queue/retry".into(), headers: auth(&[]), body: br#"{"job_id":1}"#.to_vec() });
        assert_eq!(r.status, "200 OK");
        assert!(r.body.contains("\"duplicate\":true"));
    }

    #[test]
    fn print_queue_lifecycle() {
        let mut q = PrintQueue::new();
        let id = q.enqueue("out-main", PrintJobKind::CustomerReceipt, "POS-80", "ORD-1", 512, "17:30");
        q.mark_failed(id, "Timeout");
        assert_eq!(q.jobs[0].status, PrintJobStatus::Failed);
        q.retry(id);
        assert_eq!(q.jobs[0].status, PrintJobStatus::Queued);
        q.mark_printed(id);
        assert_eq!(q.jobs[0].status, PrintJobStatus::Printed);
        assert_eq!(q.jobs[0].attempts, 2);
    }
}
