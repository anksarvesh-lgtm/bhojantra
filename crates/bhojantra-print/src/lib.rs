//! Native thermal printing (`ESC/POS`), loopback print-agent daemon,
//! transport safety validation, print job queue, and pure-Rust PDF-1.4
//! tax-invoice generator (with optional `harfrust` Unicode Devanagari/`₹` TTF
//! embedding, `0.055` watermark, and `PAID`/`VOID`/`DUPLICATE` stamps).

pub mod agent;
pub mod escpos;
pub mod pdf;
pub mod queue;
pub mod transport;

pub use escpos::{
    encode_escpos_raster_gs_v0, encode_kot_ticket, encode_kot_ticket_stamped,
    encode_receipt_ticket, ReceiptLine, ReceiptPayload,
};
pub use pdf::{
    load_runtime_unicode_ttf, render_invoice_pdf, render_invoice_pdf_unicode, InvoiceStamp,
    PdfInvoice, WATERMARK_OPACITY,
};
pub use queue::{PrintJob, PrintJobKind, PrintJobStatus, PrintQueue};
pub use transport::{
    dispatch_tcp_escpos, parse_safe_lan_printer_addr, validate_os_printer_name,
    validate_serial_or_usb_target, PrinterTransportKind,
};
