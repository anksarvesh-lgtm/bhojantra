//! ESC/POS thermal command encoder: text receipts, KOT tickets, cash-drawer
//! kick pulse, full cut, and `GS v 0` monochrome raster bitmap encoding.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiptLine {
    pub name: String,
    pub qty: i32,
    pub amount: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReceiptPayload {
    pub store_name: String,
    pub outlet_name: String,
    pub address: String,
    pub gstin: Option<String>,
    pub tracking: String,
    pub order_type: String,
    pub table_or_slot: Option<String>,
    pub date_time: String,
    pub lines: Vec<ReceiptLine>,
    pub subtotal: String,
    pub discount: Option<String>,
    pub cgst: Option<String>,
    pub sgst: Option<String>,
    pub tax_label: Option<String>,
    pub tax_amount: String,
    pub tip: Option<String>,
    pub total: String,
    pub payment_summary: String,
    pub paper_chars: usize,
    pub open_drawer: bool,
    pub footer: String,
    #[serde(default)]
    pub duplicate: bool,
}

/// Encodes monochrome 1-bit packed bitmap data into ESC/POS `GS v 0` raster format.
pub fn encode_escpos_raster_gs_v0(
    width_bytes: u16,
    height_dots: u16,
    bitmap: &[u8],
) -> Result<Vec<u8>, String> {
    let expected = usize::from(width_bytes) * usize::from(height_dots);
    if width_bytes == 0 || height_dots == 0 {
        return Err("Raster dimensions must be non-zero".to_owned());
    }
    if bitmap.len() != expected {
        return Err(format!("Expected {expected} bitmap bytes, got {}", bitmap.len()));
    }
    let mut out = Vec::with_capacity(8 + expected);
    out.extend_from_slice(&[
        0x1D,
        0x76,
        0x30,
        0x00,
        (width_bytes & 0xFF) as u8,
        (width_bytes >> 8) as u8,
        (height_dots & 0xFF) as u8,
        (height_dots >> 8) as u8,
    ]);
    out.extend_from_slice(bitmap);
    Ok(out)
}

fn push_lr(buf: &mut Vec<u8>, left: &str, right: &str, width: usize) {
    let w = width.max(24);
    let max_left = w.saturating_sub(right.len() + 1);
    let l: String = left.chars().take(max_left).collect();
    let pad = w.saturating_sub(l.chars().count() + right.chars().count()).max(1);
    buf.extend_from_slice(l.as_bytes());
    for _ in 0..pad {
        buf.push(b' ');
    }
    buf.extend_from_slice(right.as_bytes());
    buf.push(b'\n');
}

fn push_rule(buf: &mut Vec<u8>, ch: u8, width: usize) {
    for _ in 0..width.max(24) {
        buf.push(ch);
    }
    buf.push(b'\n');
}

/// Builds a complete ESC/POS customer bill / tax invoice buffer.
pub fn encode_receipt_ticket(p: &ReceiptPayload) -> Vec<u8> {
    let w = p.paper_chars.clamp(32, 48);
    let mut out = Vec::with_capacity(1024);

    // Initialize + Center align + Bold double-height store header
    out.extend_from_slice(&[0x1B, 0x40, 0x1B, 0x61, 0x01, 0x1B, 0x45, 0x01, 0x1D, 0x21, 0x11]);
    out.extend_from_slice(p.store_name.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(&[0x1D, 0x21, 0x00, 0x1B, 0x45, 0x00]);
    if p.duplicate {
        out.extend_from_slice(&[0x1B, 0x45, 0x01]);
        out.extend_from_slice(b"*** DUPLICATE ***\n");
        out.extend_from_slice(&[0x1B, 0x45, 0x00]);
    }
    out.extend_from_slice(p.outlet_name.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(p.address.as_bytes());
    out.push(b'\n');
    if let Some(gst) = &p.gstin {
        if !gst.trim().is_empty() {
            out.extend_from_slice(format!("GSTIN: {gst}\n").as_bytes());
        }
    }

    // Left align body
    out.extend_from_slice(&[0x1B, 0x61, 0x00]);
    push_rule(&mut out, b'-', w);
    push_lr(&mut out, &format!("Bill: {}", p.tracking), &p.order_type, w);
    if let Some(slot) = &p.table_or_slot {
        push_lr(&mut out, &format!("Ref: {slot}"), &p.date_time, w);
    } else {
        out.extend_from_slice(format!("{}\n", p.date_time).as_bytes());
    }
    push_rule(&mut out, b'-', w);

    for line in &p.lines {
        push_lr(&mut out, &format!("{}x {}", line.qty, line.name), &line.amount, w);
        if let Some(n) = &line.note {
            if !n.trim().is_empty() {
                out.extend_from_slice(format!("  * {n}\n").as_bytes());
            }
        }
    }

    push_rule(&mut out, b'-', w);
    push_lr(&mut out, "Subtotal", &p.subtotal, w);
    if let Some(d) = &p.discount {
        push_lr(&mut out, "Discount", d, w);
    }
    if let (Some(cg), Some(sg)) = (&p.cgst, &p.sgst) {
        push_lr(&mut out, "CGST", cg, w);
        push_lr(&mut out, "SGST", sg, w);
    } else if let Some(lbl) = &p.tax_label {
        push_lr(&mut out, lbl, &p.tax_amount, w);
    }
    if let Some(tip) = &p.tip {
        push_lr(&mut out, "Tip", tip, w);
    }

    // Bold total
    out.extend_from_slice(&[0x1B, 0x45, 0x01]);
    push_lr(&mut out, "TOTAL", &p.total, w);
    out.extend_from_slice(&[0x1B, 0x45, 0x00]);
    push_rule(&mut out, b'=', w);
    out.extend_from_slice(format!("Paid: {}\n", p.payment_summary).as_bytes());

    out.extend_from_slice(&[0x1B, 0x61, 0x01]);
    out.extend_from_slice(format!("\n{}\n\n\n", p.footer).as_bytes());

    // Optional cash-drawer pulse (pin 2)
    if p.open_drawer {
        out.extend_from_slice(&[0x1B, 0x70, 0x00, 0x19, 0xFA]);
    }
    // Feed and partial cut
    out.extend_from_slice(&[0x1D, 0x56, 0x42, 0x00]);
    out
}

/// Builds a concise Kitchen Order Ticket (KOT) for kitchen/bar printers.
pub fn encode_kot_ticket(
    kot_no: &str,
    station: &str,
    order_type: &str,
    table_or_slot: Option<&str>,
    chef_note: &str,
    lines: &[ReceiptLine],
    paper_chars: usize,
) -> Vec<u8> {
    encode_kot_ticket_stamped(
        kot_no,
        station,
        order_type,
        table_or_slot,
        chef_note,
        lines,
        paper_chars,
        false,
    )
}

/// Builds a Kitchen Order Ticket (KOT) with an optional `*** DUPLICATE ***` reprint banner.
#[allow(clippy::too_many_arguments)]
pub fn encode_kot_ticket_stamped(
    kot_no: &str,
    station: &str,
    order_type: &str,
    table_or_slot: Option<&str>,
    chef_note: &str,
    lines: &[ReceiptLine],
    paper_chars: usize,
    duplicate: bool,
) -> Vec<u8> {
    let w = paper_chars.clamp(32, 48);
    let mut out = Vec::with_capacity(512);
    out.extend_from_slice(&[0x1B, 0x40, 0x1B, 0x61, 0x01, 0x1B, 0x45, 0x01, 0x1D, 0x21, 0x11]);
    out.extend_from_slice(format!("KOT {kot_no}\n").as_bytes());
    out.extend_from_slice(&[0x1D, 0x21, 0x00]);
    if duplicate {
        out.extend_from_slice(b"*** DUPLICATE ***\n");
    }
    out.extend_from_slice(format!("{station} | {order_type}\n").as_bytes());
    out.extend_from_slice(&[0x1B, 0x45, 0x00, 0x1B, 0x61, 0x00]);
    if let Some(t) = table_or_slot {
        out.extend_from_slice(format!("Table/Slot: {t}\n").as_bytes());
    }
    push_rule(&mut out, b'=', w);
    for l in lines {
        out.extend_from_slice(&[0x1B, 0x45, 0x01]);
        out.extend_from_slice(format!("{} x {}\n", l.qty, l.name).as_bytes());
        out.extend_from_slice(&[0x1B, 0x45, 0x00]);
        if let Some(n) = &l.note {
            if !n.trim().is_empty() {
                out.extend_from_slice(format!("   >> {n}\n").as_bytes());
            }
        }
    }
    if !chef_note.trim().is_empty() {
        push_rule(&mut out, b'-', w);
        out.extend_from_slice(format!("NOTE: {chef_note}\n").as_bytes());
    }
    out.extend_from_slice(&[0x0A, 0x0A, 0x0A, 0x1D, 0x56, 0x42, 0x00]);
    out
}
