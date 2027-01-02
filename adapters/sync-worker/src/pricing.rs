//! Integer-paise (`i64` / `i128` half-up) authoritative order recalculation,
//! Indian 10-digit mobile validation, IST FY codes, separate `order_no` vs GST
//! `invoice_no` formatting, and device-scoped offline temp IDs.

use serde::{Deserialize, Serialize};

pub const MAX_ORDER_PAISE: i64 = 10_000_000_000; // INR 10 Cr
pub const MAX_LINES_PER_ORDER: usize = 50;
pub const MAX_QTY_PER_LINE: i64 = 50;
pub const MAX_TAX_BPS: i64 = 2_800; // 28% GST ceiling

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PricedOrderLine {
    pub menu_id: String,
    pub sku: String,
    pub name: String,
    pub qty: i64,
    pub unit_price_paise: i64,
    pub line_subtotal_paise: i64,
    pub tax_bps: i64,
    pub tax_inclusive: bool,
    pub line_tax_paise: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderQuotePaise {
    pub lines: Vec<PricedOrderLine>,
    pub subtotal_paise: i64,
    pub discount_paise: i64,
    pub taxable_paise: i64,
    pub cgst_paise: i64,
    pub sgst_paise: i64,
    pub igst_paise: i64,
    pub tax_paise: i64,
    pub total_paise: i64,
}

fn half_up_div(num: i128, den: i128) -> i128 {
    if den <= 0 {
        return 0;
    }
    if num >= 0 {
        (num + den / 2) / den
    } else {
        -((-num + den / 2) / den)
    }
}

/// Authoritative server-side recalculation strictly from D1 menu prices (never trusts client totals).
pub fn quote_lines_paise(
    items: &[(String, String, String, i64, i64, i64, bool)], // (menu_id, sku, name, qty, unit_price_paise, tax_bps, tax_inclusive)
    gst_enabled: bool,
    inter_state_igst: bool,
) -> Result<OrderQuotePaise, &'static str> {
    if items.is_empty() {
        return Err("EMPTY_ORDER");
    }
    if items.len() > MAX_LINES_PER_ORDER {
        return Err("TOO_MANY_ORDER_LINES");
    }

    let mut priced = Vec::with_capacity(items.len());
    let mut subtotal: i128 = 0;
    let mut total_taxable: i128 = 0;
    let mut total_tax: i128 = 0;

    for (menu_id, sku, name, qty, unit_paise, tax_bps, inclusive) in items {
        if *qty <= 0 || *qty > MAX_QTY_PER_LINE {
            return Err("INVALID_ITEM_QTY");
        }
        if *unit_paise < 0 {
            return Err("INVALID_MENU_PRICE");
        }
        if *tax_bps < 0 || *tax_bps > MAX_TAX_BPS {
            return Err("TAX_RATE_EXCEEDED");
        }
        let line_sub = i128::from(*unit_paise) * i128::from(*qty);
        let (taxable, tax) = if !gst_enabled || *tax_bps == 0 {
            (line_sub, 0i128)
        } else if *inclusive {
            let t = half_up_div(line_sub * i128::from(*tax_bps), 10_000 + i128::from(*tax_bps));
            (line_sub - t, t)
        } else {
            let t = half_up_div(line_sub * i128::from(*tax_bps), 10_000);
            (line_sub, t)
        };
        subtotal += line_sub;
        total_taxable += taxable;
        total_tax += tax;
        priced.push(PricedOrderLine {
            menu_id: menu_id.clone(),
            sku: sku.clone(),
            name: name.clone(),
            qty: *qty,
            unit_price_paise: *unit_paise,
            line_subtotal_paise: i64::try_from(line_sub).map_err(|_| "ORDER_CEILING_EXCEEDED")?,
            tax_bps: *tax_bps,
            tax_inclusive: *inclusive,
            line_tax_paise: i64::try_from(tax).map_err(|_| "ORDER_CEILING_EXCEEDED")?,
        });
    }

    let grand = total_taxable + total_tax;
    let total_paise = i64::try_from(grand).map_err(|_| "ORDER_CEILING_EXCEEDED")?;
    if total_paise > MAX_ORDER_PAISE {
        return Err("ORDER_CEILING_EXCEEDED");
    }

    let (cgst, sgst, igst) = if !gst_enabled || total_tax == 0 {
        (0i64, 0i64, 0i64)
    } else if inter_state_igst {
        (0, 0, total_tax as i64)
    } else {
        let half = (total_tax / 2) as i64;
        (half, total_tax as i64 - half, 0)
    };

    Ok(OrderQuotePaise {
        lines: priced,
        subtotal_paise: subtotal as i64,
        discount_paise: 0,
        taxable_paise: total_taxable as i64,
        cgst_paise: cgst,
        sgst_paise: sgst,
        igst_paise: igst,
        tax_paise: total_tax as i64,
        total_paise,
    })
}

/// Validates a strict 10-digit Indian mobile number (`^[6-9]\d{9}$`), accepting optional `+91`.
pub fn normalize_indian_mobile_10(raw: &str) -> Result<String, &'static str> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let ten = if digits.len() == 12 && digits.starts_with("91") {
        &digits[2..]
    } else if digits.len() == 10 {
        digits.as_str()
    } else {
        return Err("INVALID_INDIAN_MOBILE_10_DIGIT");
    };
    let first = ten.as_bytes()[0];
    if !matches!(first, b'6'..=b'9') {
        return Err("INVALID_INDIAN_MOBILE_10_DIGIT");
    }
    Ok(format!("+91{ten}"))
}

/// Converts UTC unix seconds + `cutoff_minutes` (default 180 = 03:00 IST) to `(YYYY-MM-DD, FY_CODE)`.
pub fn ist_business_date_and_fy(now_unix_secs: i64, cutoff_minutes: i64) -> (String, String) {
    let ist_secs = now_unix_secs + 5 * 3600 + 30 * 60 - cutoff_minutes.clamp(0, 720) * 60;
    let days = ist_secs.div_euclid(86_400);
    // Howard Hinnant civil_from_days algorithm (zero crate bloat)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    let fy_start = if m >= 4 { year } else { year - 1 };
    let fy = format!("{:02}{:02}", fy_start.rem_euclid(100), (fy_start + 1).rem_euclid(100));
    (format!("{year:04}-{m:02}-{d:02}"), fy)
}

pub fn format_order_no(outlet_code: &str, fy_code: &str, serial: i64) -> String {
    let clean: String = outlet_code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_uppercase();
    format!("{clean}-{fy_code}-ORD-{serial:06}")
}

pub fn format_gst_invoice_no(outlet_code: &str, fy_code: &str, serial: i64) -> String {
    let clean: String = outlet_code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_uppercase();
    format!("{clean}-{fy_code}-{serial:06}")
}

/// Validates device-scoped offline temporary ID: `TMP-{OUTLET}-{DEVICE_ID}-{SEQ:06}`.
pub fn is_valid_temp_offline_id(raw: &str) -> bool {
    let parts: Vec<&str> = raw.split('-').collect();
    if parts.len() != 4 || parts[0] != "TMP" {
        return false;
    }
    let outlet_ok = !parts[1].is_empty() && parts[1].len() <= 12 && parts[1].bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    let dev_ok = (2..=16).contains(&parts[2].len()) && parts[2].bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    let seq_ok = parts[3].len() == 6 && parts[3].bytes().all(|b| b.is_ascii_digit()) && parts[3] != "000000";
    outlet_ok && dev_ok && seq_ok
}
