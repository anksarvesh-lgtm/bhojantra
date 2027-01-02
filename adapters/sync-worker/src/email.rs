//! Brevo transactional email helpers (mirrors CWC `0031`, `0032`, and `6099207`
//! atomic single-automatic-bill-email-per-order-cycle fix).
//!
//! Lifecycle rules strictly enforced:
//! - Bill (`bills` row + `invoice_no`) is created ONLY once `billing_state == 'paid'`.
//! - Automatic thank-you PDF bill email (`email_jobs`) is enqueued ONLY once BOTH
//!   `billing_state == 'paid'` AND `delivery_state == 'delivered'`.
//! - Manual `resend:` bypasses automatic dedupe while staying rate-limited.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrevoBillEmailParams {
    pub order_number: String,
    pub invoice_no: String,
    pub customer_name: String,
    pub outlet_name: String,
    pub total_inr: String,
    pub paid_method: String,
    pub thank_you_en: String,
    pub thank_you_hi: String,
}

pub fn format_inr_paise(paise: i64) -> String {
    let sign = if paise < 0 { "-" } else { "" };
    let abs = paise.abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

pub fn auto_thank_you_idempotency_key(order_id: &str, payment_cycle: i64) -> String {
    format!("thank_you:{order_id}:paid_delivered:{payment_cycle}")
}

pub fn should_enqueue_auto_bill_email(billing_state: &str, delivery_state: &str, email: Option<&str>) -> bool {
    billing_state == "paid"
        && delivery_state == "delivered"
        && email.map(str::trim).is_some_and(|e| e.contains('@') && e.len() <= 254)
}

pub fn build_brevo_params(
    order_no: &str,
    invoice_no: &str,
    customer_name: &str,
    outlet_name: &str,
    total_paise: i64,
    paid_method: &str,
) -> BrevoBillEmailParams {
    BrevoBillEmailParams {
        order_number: order_no.to_owned(),
        invoice_no: invoice_no.to_owned(),
        customer_name: if customer_name.trim().is_empty() {
            "Valued Guest".to_owned()
        } else {
            customer_name.trim().to_owned()
        },
        outlet_name: outlet_name.to_owned(),
        total_inr: format_inr_paise(total_paise),
        paid_method: paid_method.to_owned(),
        thank_you_en: format!("Thank you for ordering from {outlet_name}! Your paid bill {invoice_no} is attached."),
        thank_you_hi: format!("{outlet_name} se order karne ke liye dhanyavaad! Aapka bill {invoice_no} sanglagn hai."),
    }
}

pub fn render_fallback_html(p: &BrevoBillEmailParams) -> String {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    format!(
        "<h2>{}</h2><p>Hi {},</p><p>{}</p><p>{}</p><p><strong>Order:</strong> {} | <strong>Invoice:</strong> {} | <strong>Paid:</strong> INR {} ({})</p>",
        esc(&p.outlet_name),
        esc(&p.customer_name),
        esc(&p.thank_you_en),
        esc(&p.thank_you_hi),
        esc(&p.order_number),
        esc(&p.invoice_no),
        esc(&p.total_inr),
        esc(&p.paid_method),
    )
}
