//! Shared Campus Wali Coffee bill template matching the CWC Brevo email template
//! (`platform/infra/email/campus-wali-coffee-order-email.html`) across WhatsApp text,
//! HTML email/share, and PDF invoices — plus mandatory `+91`-default customer mobile
//! validation enforced on every bill.

use crate::models::OrderRecord;
use crate::staff_suite::normalize_indian_mobile_10;
use serde::{Deserialize, Serialize};

pub const DEFAULT_BILL_COUNTRY_CODE: &str = "+91";

/// Normalizes a customer mobile number for billing & WhatsApp auto-share.
/// Country code always defaults to `+91` (requiring a valid 10-digit Indian mobile
/// starting with 6–9). Non-`+91` explicit country codes allow 8–15 total digits.
pub fn normalize_bill_mobile(country_code: &str, raw_mobile: &str) -> Result<String, &'static str> {
    let raw = raw_mobile.trim();
    if raw.is_empty() {
        return Err("MOBILE_NUMBER_REQUIRED");
    }
    let cc_clean: String = country_code.chars().filter(|c| c.is_ascii_digit()).collect();
    let cc = if cc_clean.is_empty() { "91" } else { cc_clean.as_str() };

    // If user pasted a full "+91..." number into the mobile box while cc is +91:
    if cc == "91" {
        return normalize_indian_mobile_10(raw).map_err(|_| "INVALID_INDIAN_MOBILE_10_DIGIT");
    }

    let num_digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    let total = if raw.starts_with('+') && num_digits.starts_with(cc) {
        num_digits
    } else {
        format!("{cc}{num_digits}")
    };
    if !(8..=15).contains(&total.len()) {
        return Err("INVALID_MOBILE_NUMBER");
    }
    Ok(format!("+{total}"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CwcBillItem {
    pub name: String,
    pub qty: i32,
    pub amount_paise: i64,
}

/// Structured parameters matching `campus-wali-coffee-order-email.html` (`params.*`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CwcBillTemplateData {
    pub order_number: String,
    pub paid: bool,
    pub payment_method: String,
    pub customer_name: String,
    pub customer_phone: String,
    pub outlet_name: String,
    pub outlet_address: String,
    pub outlet_phone: String,
    pub gstin: Option<String>,
    pub order_time: String,
    pub order_type: String,
    pub items: Vec<CwcBillItem>,
    pub subtotal_paise: i64,
    pub discount_paise: i64,
    pub cgst_paise: i64,
    pub sgst_paise: i64,
    pub tax_paise: i64,
    pub tip_paise: i64,
    pub total_paise: i64,
    pub notes: String,
}

fn fmt_inr(paise: i64) -> String {
    let sign = if paise < 0 { "-" } else { "" };
    let abs = paise.abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

fn html_esc(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

impl CwcBillTemplateData {
    pub fn from_order_record(
        order: &OrderRecord,
        outlet_name: &str,
        outlet_address: &str,
        outlet_phone: &str,
        gstin: Option<&str>,
        order_time: &str,
    ) -> Self {
        let items: Vec<CwcBillItem> = order
            .items
            .iter()
            .map(|l| CwcBillItem {
                name: l.name.clone(),
                qty: l.qty,
                amount_paise: (l.sub_total * 100.0).round() as i64,
            })
            .collect();
        let subtotal_paise: i64 = items.iter().map(|i| i.amount_paise).sum();
        let tax_paise = (order.tax_amount * 100.0).round() as i64;
        let cgst_paise = tax_paise / 2;
        let sgst_paise = tax_paise - cgst_paise;
        let tip_paise = (order.tip_amount * 100.0).round() as i64;
        let total_paise = (order.total_amount * 100.0).round() as i64;
        let discount_paise = (subtotal_paise + tax_paise + tip_paise - total_paise).max(0);
        let payment_method = order
            .payment_method
            .map(|m| m.label().to_owned())
            .unwrap_or_else(|| "Pay at outlet".to_owned());

        Self {
            order_number: order.tracking.clone(),
            paid: order.paid,
            payment_method,
            customer_name: if order.customer_name.trim().is_empty() {
                "there".to_owned()
            } else {
                order.customer_name.trim().to_owned()
            },
            customer_phone: order.customer_phone.clone(),
            outlet_name: outlet_name.to_owned(),
            outlet_address: outlet_address.to_owned(),
            outlet_phone: outlet_phone.to_owned(),
            gstin: gstin.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
            order_time: order_time.to_owned(),
            order_type: order.order_type.label().to_owned(),
            items,
            subtotal_paise,
            discount_paise,
            cgst_paise,
            sgst_paise,
            tax_paise,
            tip_paise,
            total_paise,
            notes: order.note_for_chef.trim().to_owned(),
        }
    }
}

/// Formats the WhatsApp message mirroring every section of CWC's email bill template.
pub fn format_cwc_whatsapp_bill(d: &CwcBillTemplateData) -> String {
    let mut out = String::with_capacity(640);
    out.push_str("*Campus Wali Coffee*\n");
    out.push_str("_Bhojanantra app by Agrigence_\n\n");

    let greet_name = if d.customer_name.trim().is_empty() {
        "there"
    } else {
        d.customer_name.trim()
    };
    out.push_str(&format!("Hi *{greet_name}*,\n"));
    if d.paid {
        out.push_str("We've received your payment. Your bill is ready.\n\n");
    } else {
        out.push_str("Your order is placed. Please pay at the outlet.\n\n");
    }

    out.push_str(&format!("Order number: *{}*\n", d.order_number));
    if d.paid {
        out.push_str(&format!("Status: *Paid by {}*\n", d.payment_method));
    } else {
        out.push_str("Status: *Payment pending*\n");
    }
    out.push_str(&format!("Mobile: {}\n\n", d.customer_phone));

    out.push_str(&format!("*{}*\n", d.outlet_name));
    if !d.outlet_address.trim().is_empty() {
        out.push_str(&format!("{}\n", d.outlet_address));
    }
    out.push_str(&format!("{}\n{}\n\n", d.order_time, d.order_type));

    out.push_str("*Order Items*\n");
    for it in &d.items {
        out.push_str(&format!("• {} × {} — ₹{}\n", it.qty, it.name, fmt_inr(it.amount_paise)));
    }
    out.push('\n');
    out.push_str(&format!("Subtotal: ₹{}\n", fmt_inr(d.subtotal_paise)));
    if d.discount_paise > 0 {
        out.push_str(&format!("Discount: −₹{}\n", fmt_inr(d.discount_paise)));
    }
    if d.tax_paise > 0 {
        if d.cgst_paise > 0 || d.sgst_paise > 0 {
            out.push_str(&format!("CGST: ₹{}\n", fmt_inr(d.cgst_paise)));
            out.push_str(&format!("SGST: ₹{}\n", fmt_inr(d.sgst_paise)));
        } else {
            out.push_str(&format!("Tax: ₹{}\n", fmt_inr(d.tax_paise)));
        }
    }
    if d.tip_paise > 0 {
        out.push_str(&format!("Tip: ₹{}\n", fmt_inr(d.tip_paise)));
    }
    out.push_str(&format!("*Total: ₹{}*\n", fmt_inr(d.total_paise)));

    if !d.notes.trim().is_empty() {
        out.push_str(&format!("\nYour note: {}\n", d.notes.trim()));
    }

    out.push_str("\n---\n");
    out.push_str(&format!("{} · {}\n", d.outlet_name, d.outlet_phone));
    if d.tax_paise > 0 {
        if let Some(gst) = &d.gstin {
            out.push_str(&format!("GSTIN: {gst}\n"));
        }
    }
    out.push_str("campuswalicoffee.com · Support: info@agrigence.in");
    out
}

/// Renders the exact CWC email HTML bill template (`#2b0f09` header, `#fff3e6` dashed
/// `#e9a04b` order badge, `#f08a5d` accent, `#eadbd0` dividers, `#2b0f09` footer).
pub fn render_cwc_html_bill(d: &CwcBillTemplateData) -> String {
    let status_color = if d.paid { "#1f7a44" } else { "#a84a1c" };
    let status_text = if d.paid {
        format!("Paid by {}", html_esc(&d.payment_method))
    } else {
        "Payment pending".to_owned()
    };
    let intro = if d.paid {
        "We've received your payment. Your bill is ready."
    } else {
        "Your order is placed. Please pay at the outlet."
    };
    let mut rows = String::new();
    for it in &d.items {
        rows.push_str(&format!(
            "<tr><td style=\"padding:10px 0;border-bottom:1px solid #eadbd0;\">{}</td>\
             <td align=\"center\" style=\"padding:10px 8px;border-bottom:1px solid #eadbd0;\">{}</td>\
             <td align=\"right\" style=\"padding:10px 0;border-bottom:1px solid #eadbd0;\">₹{}</td></tr>",
            html_esc(&it.name),
            it.qty,
            fmt_inr(it.amount_paise)
        ));
    }
    let disc_row = if d.discount_paise > 0 {
        format!("<tr><td colspan=\"2\" style=\"padding:2px 0;\">Discount</td><td align=\"right\">−₹{}</td></tr>", fmt_inr(d.discount_paise))
    } else {
        String::new()
    };
    let tax_row = if d.tax_paise > 0 {
        format!(
            "<tr><td colspan=\"2\" style=\"padding:2px 0;\">Tax (CGST ₹{} + SGST ₹{})</td><td align=\"right\">₹{}</td></tr>",
            fmt_inr(d.cgst_paise),
            fmt_inr(d.sgst_paise),
            fmt_inr(d.tax_paise),
        )
    } else {
        String::new()
    };
    let gst_row = if d.tax_paise > 0 {
        d.gstin
            .as_deref()
            .map(|g| format!("GSTIN: {}<br>", html_esc(g)))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let note_block = if !d.notes.trim().is_empty() {
        format!("<p style=\"font-size:14px;margin:8px 0 0;\"><b>Your note:</b> {}</p>", html_esc(&d.notes))
    } else {
        String::new()
    };

    format!(
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>Your Campus Wali Coffee order</title></head>\
         <body style=\"margin:0;padding:0;background:#efe6df;font-family:Arial,Helvetica,sans-serif;color:#2a140e;\">\
         <table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\"><tr><td align=\"center\" style=\"padding:24px 8px;\">\
         <table role=\"presentation\" width=\"600\" cellpadding=\"0\" cellspacing=\"0\" style=\"width:600px;background:#ffffff;border-radius:18px;overflow:hidden;\">\
         <tr><td style=\"background:#2b0f09;padding:24px 36px;color:#fff6ee;font-family:Georgia,serif;font-style:italic;font-size:23px;\">\
         Campus <span style=\"color:#f08a5d;\">Wali Coffee</span>\
         <div style=\"font-family:Arial,sans-serif;font-style:normal;font-size:11px;color:#e7cfc0;\">Bhojanantra app by Agrigence</div></td></tr>\
         <tr><td style=\"padding:32px 36px 8px;\"><h1 style=\"margin:0 0 10px;font-size:24px;\">Hi {},</h1>\
         <p style=\"margin:0;font-size:15px;line-height:24px;\">{intro}</p></td></tr>\
         <tr><td style=\"padding:20px 36px;\"><table width=\"100%\" style=\"background:#fff3e6;border:2px dashed #e9a04b;border-radius:12px;\"><tr><td align=\"center\" style=\"padding:18px;\">\
         <div style=\"font-size:13px;color:#7a5545;\">Order number</div>\
         <div style=\"font-size:30px;font-weight:bold;letter-spacing:1px;padding:4px 0;\">{}</div>\
         <div style=\"font-size:14px;font-weight:bold;color:{status_color};\">{status_text}</div>\
         <div style=\"font-size:12px;color:#7a5545;padding-top:4px;\">Mobile: {}</div></td></tr></table></td></tr>\
         <tr><td style=\"padding:0 36px;font-size:14px;line-height:23px;\"><b>{}</b><br>{}<br>{}<br>{}</td></tr>\
         <tr><td style=\"padding:20px 36px;\"><table width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"font-size:14px;border-collapse:collapse;\">\
         <tr><th align=\"left\" style=\"padding:8px 0;border-bottom:2px solid #2b0f09;\">Item</th>\
         <th align=\"center\" style=\"padding:8px;border-bottom:2px solid #2b0f09;\">Qty</th>\
         <th align=\"right\" style=\"padding:8px 0;border-bottom:2px solid #2b0f09;\">Amount</th></tr>{rows}\
         <tr><td colspan=\"2\" style=\"padding:10px 0 2px;\">Subtotal</td><td align=\"right\">₹{}</td></tr>{disc_row}{tax_row}\
         <tr><td colspan=\"2\" style=\"padding:10px 0;font-size:18px;font-weight:bold;\">Total</td>\
         <td align=\"right\" style=\"padding:10px 0;font-size:18px;font-weight:bold;\">₹{}</td></tr></table>{note_block}</td></tr>\
         <tr><td align=\"center\" style=\"background:#2b0f09;color:#e7cfc0;padding:22px 36px;font-size:12px;line-height:20px;\">\
         {} · {}<br>{gst_row}<a href=\"https://campuswalicoffee.com\" style=\"color:#f08a5d;\">campuswalicoffee.com</a> · info@agrigence.in</td></tr>\
         </table></td></tr></table></body></html>",
        html_esc(&d.customer_name),
        html_esc(&d.order_number),
        html_esc(&d.customer_phone),
        html_esc(&d.outlet_name),
        html_esc(&d.outlet_address),
        html_esc(&d.order_time),
        html_esc(&d.order_type),
        fmt_inr(d.subtotal_paise),
        fmt_inr(d.total_paise),
        html_esc(&d.outlet_name),
        html_esc(&d.outlet_phone),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_default_india_and_cwc_templates() {
        assert_eq!(normalize_bill_mobile("", "9876543210").unwrap(), "+919876543210");
        assert_eq!(normalize_bill_mobile("+91", "+91 98765-43210").unwrap(), "+919876543210");
        assert_eq!(normalize_bill_mobile("+91", "09876543210").unwrap(), "+919876543210");
        assert_eq!(normalize_bill_mobile("+1", "4155551234").unwrap(), "+14155551234");
        assert!(normalize_bill_mobile("+91", "").is_err());
        assert!(normalize_bill_mobile("+91", "12345").is_err());
        assert!(normalize_bill_mobile("+91", "5123456789").is_err());

        let d = CwcBillTemplateData {
            order_number: "ORD-105".into(),
            paid: true,
            payment_method: "UPI".into(),
            customer_name: "Aarav".into(),
            customer_phone: "+919876543210".into(),
            outlet_name: "Campus wali coffee · Main".into(),
            outlet_address: "Gorakhpur Campus".into(),
            outlet_phone: "+91 90000 00000".into(),
            gstin: Some("09ABCDE1234F1Z5".into()),
            order_time: "31 Dec 2026, 05:55 PM IST".into(),
            order_type: "Delivery".into(),
            items: vec![CwcBillItem { name: "Cold Coffee".into(), qty: 2, amount_paise: 24_000 }],
            subtotal_paise: 24_000,
            discount_paise: 0,
            cgst_paise: 600,
            sgst_paise: 600,
            tax_paise: 1_200,
            tip_paise: 0,
            total_paise: 25_200,
            notes: "Extra ice".into(),
        };
        let wa = format_cwc_whatsapp_bill(&d);
        assert!(wa.contains("*Campus Wali Coffee*"));
        assert!(wa.contains("Hi *Aarav*,"));
        assert!(wa.contains("Paid by UPI"));
        assert!(wa.contains("+919876543210"));
        assert!(wa.contains("₹252.00"));
        assert!(wa.contains("info@agrigence.in"));

        let html = render_cwc_html_bill(&d);
        assert!(html.contains("#2b0f09"));
        assert!(html.contains("#e9a04b"));
        assert!(html.contains("campuswalicoffee.com"));
        assert!(html.contains("+919876543210"));
    }
}
