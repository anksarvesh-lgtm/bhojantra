//! Pure-Rust CSV, SpreadsheetML, JSON snapshot backup/restore, and ESC/POS /
//! PDF helpers for exporting sales, cash counter, payroll, and inventory.

use crate::models::{CashBookState, OrderRecord};
use crate::ops_models::{Ingredient, PayrollRun};
use bhojantra_print::escpos::{encode_kot_ticket, encode_receipt_ticket, ReceiptLine, ReceiptPayload};
use bhojantra_print::pdf::{render_invoice_pdf, PdfInvoice};

fn csv_cell(raw: &str) -> String {
    // Mitigate spreadsheet formula injection (CWE-1236) on untrusted text.
    let safe = if matches!(raw.chars().next(), Some('=' | '+' | '-' | '@')) {
        format!("'{raw}")
    } else {
        raw.to_owned()
    };
    if safe.contains(',') || safe.contains('"') || safe.contains('\n') {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

pub fn cashbook_csv(cb: &CashBookState) -> String {
    let mut out = String::from("Time,Type,Category,Amount,PaidTo,Reason,EnteredBy,Status,ReversesID\n");
    for e in &cb.entries {
        out.push_str(&format!(
            "{},{},{},{:.2},{},{},{},{},{}\n",
            csv_cell(&e.time),
            csv_cell(e.kind.label()),
            csv_cell(&e.category),
            e.amount,
            csv_cell(&e.paid_to),
            csv_cell(&e.reason),
            csv_cell(&e.entered_by),
            csv_cell(e.status.label()),
            e.reverses_entry_id.map(|v| v.to_string()).unwrap_or_default()
        ));
    }
    out
}

pub fn cashbook_template_csv() -> String {
    "Time,Type,Category,Amount,PaidTo,Reason\n09:00,Opening Float,Register,5000.00,Drawer,Morning float\n13:15,Expense,Supplies,350.00,Local Dairy,Fresh milk\n".to_owned()
}

pub fn sales_report_csv(orders: &[OrderRecord]) -> String {
    let mut out = String::from("Tracking,Outlet,OrderType,Customer,Payment,Tax,Total,Paid,Voided\n");
    for o in orders {
        let pm = o
            .payment_method
            .map(|m| m.label())
            .unwrap_or("Unpaid");
        out.push_str(&format!(
            "{},{},{},{},{},{:.2},{:.2},{},{}\n",
            csv_cell(&o.tracking),
            csv_cell(&o.outlet_id),
            csv_cell(o.order_type.label()),
            csv_cell(&o.customer_name),
            csv_cell(pm),
            o.tax_amount,
            o.total_amount,
            o.paid,
            o.voided
        ));
    }
    out
}

pub fn payroll_csv(run: &PayrollRun) -> String {
    let mut out = format!("Period,Outlet,EmpCode,Name,Days,Base,OTHours,OTPay,LeaveDed,Advance,NetPay\n");
    for l in &run.lines {
        out.push_str(&format!(
            "{},{},{},{},{},{:.2},{:.1},{:.2},{:.2},{:.2},{:.2}\n",
            csv_cell(&run.period),
            csv_cell(&run.outlet_id),
            csv_cell(&l.emp_code),
            csv_cell(&l.employee_name),
            l.days_present,
            l.base_pay,
            l.overtime_hours,
            l.overtime_pay,
            l.leave_deduction,
            l.advance_deduction,
            l.net_pay
        ));
    }
    out
}

pub fn inventory_csv(items: &[Ingredient]) -> String {
    let mut out = String::from("Outlet,Ingredient,Stock,AlertQty,Unit,UnitCost,Batch,Expiry\n");
    for i in items {
        out.push_str(&format!(
            "{},{},{:.2},{:.2},{},{:.2},{},{}\n",
            csv_cell(&i.outlet_id),
            csv_cell(&i.name),
            i.stock_qty,
            i.alert_qty,
            csv_cell(&i.unit),
            i.unit_cost,
            csv_cell(&i.batch_no),
            csv_cell(&i.expiry_date)
        ));
    }
    out
}

/// Builds ESC/POS receipt bytes for an order with optional CGST/SGST split.
pub fn order_to_escpos_receipt(
    order: &OrderRecord,
    store_name: &str,
    outlet_name: &str,
    address: &str,
    gstin: Option<&str>,
    gst_split: bool,
    currency: &str,
    paper_chars: usize,
) -> Vec<u8> {
    let lines: Vec<ReceiptLine> = order
        .items
        .iter()
        .map(|l| ReceiptLine {
            name: l.name.clone(),
            qty: l.qty,
            amount: format!("{currency}{:.2}", l.sub_total),
            note: if l.note.trim().is_empty() { None } else { Some(l.note.clone()) },
        })
        .collect();
    let sub: f64 = order.items.iter().map(|l| l.sub_total).sum();
    let cgst = if gst_split { Some(format!("{currency}{:.2}", order.tax_amount / 2.0)) } else { None };
    let sgst = if gst_split { Some(format!("{currency}{:.2}", order.tax_amount - order.tax_amount / 2.0)) } else { None };
    let pay_sum = if !order.split_payments.is_empty() {
        order
            .split_payments
            .iter()
            .map(|p| format!("{} {currency}{:.2}", p.method.label(), p.amount))
            .collect::<Vec<_>>()
            .join(" + ")
    } else {
        order
            .payment_method
            .map(|m| format!("{} {currency}{:.2}", m.label(), order.total_amount + order.tip_amount))
            .unwrap_or_else(|| "UNPAID".to_owned())
    };
    encode_receipt_ticket(&ReceiptPayload {
        store_name: store_name.to_owned(),
        outlet_name: outlet_name.to_owned(),
        address: address.to_owned(),
        gstin: gstin.map(str::to_owned),
        tracking: order.tracking.clone(),
        order_type: order.order_type.label().to_owned(),
        table_or_slot: order.table_label.clone(),
        date_time: format!("{} min ago", order.elapsed_minutes),
        lines,
        subtotal: format!("{currency}{sub:.2}"),
        discount: (order.discount_rate > 0.0).then(|| format!("-{:.2}", order.discount_rate)),
        cgst,
        sgst,
        tax_label: (!gst_split).then(|| order.tax_rule.title.clone()),
        tax_amount: format!("{currency}{:.2}", order.tax_amount),
        tip: (order.tip_amount > 0.0).then(|| format!("{currency}{:.2}", order.tip_amount)),
        total: format!("{currency}{:.2}", order.total_amount + order.tip_amount),
        payment_summary: pay_sum,
        paper_chars,
        open_drawer: order.payment_method == Some(crate::models::PaymentMethod::Cash),
        footer: crate::brand::RECEIPT_FOOTER.to_owned(),
        duplicate: false,
    })
}

pub fn order_to_kot_escpos(order: &OrderRecord, station: &str, paper_chars: usize) -> Vec<u8> {
    let lines: Vec<ReceiptLine> = order
        .items
        .iter()
        .map(|l| ReceiptLine {
            name: l.name.clone(),
            qty: l.qty,
            amount: String::new(),
            note: if l.note.trim().is_empty() { None } else { Some(l.note.clone()) },
        })
        .collect();
    encode_kot_ticket(
        &order.kot_no,
        station,
        order.order_type.label(),
        order.table_label.as_deref(),
        &order.note_for_chef,
        &lines,
        paper_chars,
    )
}

pub fn order_to_pdf_bytes(
    order: &OrderRecord,
    outlet_name: &str,
    gstin: Option<&str>,
    gst_split: bool,
    currency: &str,
) -> Vec<u8> {
    let lines: Vec<(String, String, String)> = order
        .items
        .iter()
        .map(|l| (l.name.clone(), format!("{} / {}", l.qty, l.sku), format!("{currency}{:.2}", l.sub_total)))
        .collect();
    let has_gst = order.tax_amount > 0.0 && order.tax_rule.rate > 0.0;
    let mut summary_rows = vec![];
    if has_gst {
        if gst_split {
            let cg = order.tax_amount / 2.0;
            let sg = order.tax_amount - cg;
            let half = order.tax_rule.rate / 2.0;
            summary_rows.push((format!("CGST ({half:.2}%)"), format!("{currency}{cg:.2}")));
            summary_rows.push((format!("SGST ({half:.2}%)"), format!("{currency}{sg:.2}")));
        } else {
            summary_rows.push((order.tax_rule.title.clone(), format!("{currency}{:.2}", order.tax_amount)));
        }
    }
    if order.tip_amount > 0.0 {
        summary_rows.push(("Tip".to_owned(), format!("{currency}{:.2}", order.tip_amount)));
    }
    let pay = order
        .payment_method
        .map(|m| m.label().to_owned())
        .unwrap_or_else(|| "Unpaid".to_owned());
    let stamp = if order.voided {
        bhojantra_print::pdf::InvoiceStamp::Void
    } else if order.paid {
        bhojantra_print::pdf::InvoiceStamp::Paid
    } else {
        bhojantra_print::pdf::InvoiceStamp::None
    };
    let customer_line = if order.customer_phone.trim().is_empty() {
        order.customer_name.clone()
    } else {
        format!("{}  |  Mobile: {}", order.customer_name, order.customer_phone)
    };
    let issued_at = chrono::Local::now().format("%d %b %Y, %I:%M %p IST").to_string();
    let title = if has_gst && order.paid {
        "CAMPUS WALI COFFEE - TAX INVOICE"
    } else if !has_gst {
        "CAMPUS WALI COFFEE - BILL OF SUPPLY"
    } else {
        "CAMPUS WALI COFFEE - ORDER BILL"
    };
    render_invoice_pdf(&PdfInvoice {
        title: title.to_owned(),
        outlet_name: outlet_name.to_owned(),
        gstin: has_gst.then_some(gstin).flatten().map(str::to_owned),
        tracking: order.tracking.clone(),
        issued_at,
        customer: customer_line,
        lines,
        summary_rows,
        grand_total: format!("{currency}{:.2}", order.total_amount),
        payment_summary: pay,
        stamp,
        watermark_text: Some("Campus Wali Coffee".to_owned()),
    })
}

/// Writes an exported file into the local OS app-data export directory (cross-platform).
pub fn save_export_file(filename: &str, bytes: &[u8]) -> Result<std::path::PathBuf, String> {
    let safe_name: String = filename
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if safe_name.is_empty() {
        return Err("Invalid export filename".to_owned());
    }
    let dir = std::env::temp_dir().join(crate::brand::EXPORT_DIR_NAME);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Create export dir failed: {e}"))?;
    let path = dir.join(safe_name);
    std::fs::write(&path, bytes).map_err(|e| format!("Write failed: {e}"))?;
    Ok(path)
}
