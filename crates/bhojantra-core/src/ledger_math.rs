//! Phase 0 Foundations:
//! - Exact `i64` paise money & `i128` half-up CGST/SGST/IGST split
//! - Hard business caps (INR 10 Cr order, INR 1 Cr cash, 50/50/10, 28% GST)
//! - Pure-Rust RFC 9562 UUIDv7 time-sortable primary keys
//! - 10-step deterministic pricing pipeline
//! - Cross-midnight `day_cutoff_minutes` IST business date & FY invoice sequence
//! - Temporary offline order IDs (`TMP-{CODE}-*`)
//! - Independent 3-state order lifecycle with optimistic CAS conflict (`409`)

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

// ── Exact Business Hard Limits ───────────────────────────────────────────────

pub const MAX_ORDER_AMOUNT_PAISE: i64 = 10_000_000_000; // INR 10 Cr
pub const MAX_CASH_AMOUNT_PAISE: i64 = 1_000_000_000; // INR 1 Cr
pub const MAX_LINES_PER_ORDER: usize = 50;
pub const MAX_QTY_PER_LINE: i64 = 50;
pub const MAX_MODIFIERS_PER_LINE: usize = 10;
pub const MAX_TAX_BPS: i64 = 2_800; // 28.00% GST ceiling
pub const DEFAULT_DAY_CUTOFF_MINUTES: u16 = 180; // 03:00 IST rollover
pub const TEMP_OFFLINE_PREFIX: &str = "TMP-";
pub const MAX_GEOFENCE_RADIUS_M: f64 = 2_000.0;
pub const MIN_GEOFENCE_RADIUS_M: f64 = 50.0;
pub const MAX_GEOFENCE_POLYGON_VERTICES: usize = 50;
pub const MAX_GPS_ACCURACY_M: f64 = 150.0;
pub const MAX_EXCEL_BYTES: usize = 5 * 1024 * 1024; // 5 MB
pub const MAX_EXCEL_ROWS: usize = 2_000;
pub const MAX_BACKUP_RESTORE_BYTES: usize = 32 * 1024 * 1024; // 32 MB

// ── Pure-Rust RFC 9562 UUIDv7 ────────────────────────────────────────────────

static UUID_SEQ: AtomicU64 = AtomicU64::new(1);

/// Generates a deterministic-format RFC 9562 UUIDv7 string from unix ms + 10 bytes.
pub fn format_uuid_v7(unix_millis: u64, rand10: [u8; 10]) -> String {
    let mut b = [0u8; 16];
    let ts48 = unix_millis & 0x0000_FFFF_FFFF_FFFF;
    b[0] = (ts48 >> 40) as u8;
    b[1] = (ts48 >> 32) as u8;
    b[2] = (ts48 >> 24) as u8;
    b[3] = (ts48 >> 16) as u8;
    b[4] = (ts48 >> 8) as u8;
    b[5] = ts48 as u8;
    b[6] = 0x70 | (rand10[0] & 0x0F); // version 7
    b[7] = rand10[1];
    b[8] = 0x80 | (rand10[2] & 0x3F); // RFC 4122/9562 variant 10xx
    b[9..16].copy_from_slice(&rand10[3..10]);
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Generates a time-sortable UUIDv7 using monotonic counter + timestamp entropy.
pub fn new_uuid_v7() -> String {
    let ms = Utc::now().timestamp_millis().max(0) as u64;
    let seq = UUID_SEQ.fetch_add(1, Ordering::Relaxed);
    let mix = crate::security::sha256(&format!("{ms}:{seq}:{:p}", &UUID_SEQ).into_bytes());
    let mut rand10 = [0u8; 10];
    rand10[0] = (seq >> 8) as u8;
    rand10[1] = seq as u8;
    rand10[2..10].copy_from_slice(&mix[..8]);
    format_uuid_v7(ms, rand10)
}

// ── Cross-Midnight IST Business Date & Invoice Sequencing ────────────────────

/// Returns the outlet's accounting business date in IST (`UTC+05:30`), rolling
/// back one day when local time is earlier than `cutoff_minutes` (e.g. `180` = 03:00 IST).
pub fn business_date_ist(now_utc: DateTime<Utc>, cutoff_minutes: u16) -> NaiveDate {
    let ist_offset = FixedOffset::east_opt(5 * 3600 + 30 * 60).expect("valid IST offset");
    let shifted = now_utc.with_timezone(&ist_offset) - Duration::minutes(i64::from(cutoff_minutes.min(720)));
    shifted.date_naive()
}

/// Formats an Indian financial-year code (`April -> March`), e.g. `2026-12-30` -> `"2627"`.
pub fn india_fy_code(date: NaiveDate) -> String {
    let y = date.year();
    let start = if date.month() >= 4 { y } else { y - 1 };
    let end = start + 1;
    format!("{:02}{:02}", start.rem_euclid(100), end.rem_euclid(100))
}

/// Formats a sequential GST Rule 46 invoice number (`{CODE}-{FY}-{SERIAL}`).
pub fn format_fy_invoice_no(outlet_code: &str, biz_date: NaiveDate, serial: u64) -> String {
    let clean: String = outlet_code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    format!("{clean}-{}-{serial:06}", india_fy_code(biz_date))
}

/// Validates a terminal/device ID used in offline temporary order references (`[A-Z0-9]{2,16}`).
pub fn normalize_device_id(raw: &str) -> Result<String, &'static str> {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    if !(2..=16).contains(&clean.len()) {
        return Err("INVALID_DEVICE_ID");
    }
    Ok(clean)
}

/// Formats a temporary offline order ID scoped by terminal device ID so two offline
/// terminals never collide: `TMP-{OUTLET_CODE}-{DEVICE_ID}-{SEQ:06}`.
pub fn format_temp_offline_id_with_device(
    outlet_code: &str,
    device_id: &str,
    device_seq: u64,
) -> Result<String, &'static str> {
    let outlet: String = outlet_code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    if outlet.is_empty() || outlet.len() > 12 {
        return Err("INVALID_OUTLET_CODE");
    }
    let dev = normalize_device_id(device_id)?;
    if device_seq == 0 {
        return Err("INVALID_DEVICE_SEQ");
    }
    Ok(format!("{TEMP_OFFLINE_PREFIX}{outlet}-{dev}-{device_seq:06}"))
}

/// Formats a temporary offline order ID reconciled atomically upon sync.
pub fn format_temp_offline_id(outlet_code: &str, device_seq: u64) -> String {
    let clean: String = outlet_code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    format!("{TEMP_OFFLINE_PREFIX}{clean}-{device_seq:06}")
}

// ── 10-Step Deterministic Pricing Pipeline (`i64` paise / `i128` math) ───────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricingLineInput {
    pub unit_price_paise: i64,
    pub modifiers_paise: Vec<i64>,
    pub qty: i64,
    pub discount_bps: i64,
    pub discount_flat_paise: i64,
    pub tax_bps: i64,
    pub tax_inclusive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricingInput {
    pub lines: Vec<PricingLineInput>,
    pub order_discount_bps: i64,
    pub order_discount_flat_paise: i64,
    pub delivery_fee_paise: i64,
    pub packaging_fee_paise: i64,
    pub voluntary_service_charge_paise: i64,
    pub inter_state_igst: bool,
    pub round_to_rupee: bool,
    pub payment_legs_paise: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricingBreakdownPaise {
    pub gross_subtotal_paise: i64,
    pub discount_paise: i64,
    pub taxable_paise: i64,
    pub cgst_paise: i64,
    pub sgst_paise: i64,
    pub igst_paise: i64,
    pub total_tax_paise: i64,
    pub charges_paise: i64,
    pub rounding_paise: i64,
    pub grand_total_paise: i64,
    pub payment_balanced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PricingError {
    EmptyOrder,
    TooManyLines(usize),
    InvalidQty(i64),
    TooManyModifiers(usize),
    NegativeMoney(&'static str),
    TaxRateExceeded(i64),
    OrderCeilingExceeded(i64),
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

/// Executes the 10-step pricing pipeline:
/// 1. Validate caps -> 2. Base -> 3. Modifiers -> 4. Qty -> 5. Discount ->
/// 6. Taxable -> 7. Tax (CGST+SGST or IGST, half-up i128) -> 8. Charges ->
/// 9. Optional rupee rounding -> 10. Total & payment reconciliation.
pub fn compute_order_pricing_paise(input: &PricingInput) -> Result<PricingBreakdownPaise, PricingError> {
    if input.lines.is_empty() {
        return Err(PricingError::EmptyOrder);
    }
    if input.lines.len() > MAX_LINES_PER_ORDER {
        return Err(PricingError::TooManyLines(input.lines.len()));
    }
    if input.delivery_fee_paise < 0
        || input.packaging_fee_paise < 0
        || input.voluntary_service_charge_paise < 0
        || input.order_discount_flat_paise < 0
    {
        return Err(PricingError::NegativeMoney("charge_or_discount"));
    }

    let mut gross_sub: i128 = 0;
    let mut line_disc_sum: i128 = 0;
    let mut tax_acc: i128 = 0;
    let mut taxable_acc: i128 = 0;

    for line in &input.lines {
        if line.qty <= 0 || line.qty > MAX_QTY_PER_LINE {
            return Err(PricingError::InvalidQty(line.qty));
        }
        if line.unit_price_paise < 0 {
            return Err(PricingError::NegativeMoney("unit_price"));
        }
        if line.modifiers_paise.len() > MAX_MODIFIERS_PER_LINE {
            return Err(PricingError::TooManyModifiers(line.modifiers_paise.len()));
        }
        if line.modifiers_paise.iter().any(|&m| m < 0) {
            return Err(PricingError::NegativeMoney("modifier_price"));
        }
        if line.tax_bps < 0 || line.tax_bps > MAX_TAX_BPS {
            return Err(PricingError::TaxRateExceeded(line.tax_bps));
        }
        if line.discount_flat_paise < 0 || line.discount_bps < 0 {
            return Err(PricingError::NegativeMoney("line_discount"));
        }

        let mod_sum: i128 = line.modifiers_paise.iter().map(|&m| i128::from(m)).sum();
        let unit_with_mods = i128::from(line.unit_price_paise) + mod_sum;
        let line_gross = unit_with_mods * i128::from(line.qty);
        gross_sub += line_gross;

        let pct_disc = half_up_div(line_gross * i128::from(line.discount_bps.min(10_000)), 10_000);
        let ld = (pct_disc + i128::from(line.discount_flat_paise)).min(line_gross);
        line_disc_sum += ld;
        let after_ld = line_gross - ld;

        // Allocate proportional order-level discount later only if tax-exclusive? Keep simple & exact:
        let line_tax = if line.tax_bps == 0 {
            taxable_acc += after_ld;
            0
        } else if line.tax_inclusive {
            let base = half_up_div(after_ld * 10_000, 10_000 + i128::from(line.tax_bps));
            taxable_acc += base;
            after_ld - base
        } else {
            taxable_acc += after_ld;
            half_up_div(after_ld * i128::from(line.tax_bps), 10_000)
        };
        tax_acc += line_tax;
    }

    let after_line_disc = gross_sub - line_disc_sum;
    let ord_pct_disc = half_up_div(
        after_line_disc * i128::from(input.order_discount_bps.clamp(0, 10_000)),
        10_000,
    );
    let ord_disc = (ord_pct_disc + i128::from(input.order_discount_flat_paise)).min(after_line_disc);
    let total_disc = line_disc_sum + ord_disc;

    // Scale taxable base & tax proportionally if order-level discount is applied
    let (taxable_final, tax_final) = if ord_disc > 0 && after_line_disc > 0 {
        let keep = after_line_disc - ord_disc;
        (
            half_up_div(taxable_acc * keep, after_line_disc),
            half_up_div(tax_acc * keep, after_line_disc),
        )
    } else {
        (taxable_acc, tax_acc)
    };

    let (cgst, sgst, igst) = if input.inter_state_igst {
        (0, 0, tax_final)
    } else {
        let c = tax_final / 2;
        (c, tax_final - c, 0)
    };

    let charges = i128::from(input.delivery_fee_paise)
        + i128::from(input.packaging_fee_paise)
        + i128::from(input.voluntary_service_charge_paise);

    let pre_round = taxable_final + tax_final + charges;
    let grand = if input.round_to_rupee {
        half_up_div(pre_round, 100) * 100
    } else {
        pre_round
    };
    let rounding = grand - pre_round;

    if grand > i128::from(MAX_ORDER_AMOUNT_PAISE) {
        return Err(PricingError::OrderCeilingExceeded(grand as i64));
    }

    let pay_sum: i128 = input.payment_legs_paise.iter().map(|&p| i128::from(p)).sum();
    let payment_balanced = input.payment_legs_paise.is_empty() || pay_sum == grand;

    Ok(PricingBreakdownPaise {
        gross_subtotal_paise: gross_sub as i64,
        discount_paise: total_disc as i64,
        taxable_paise: taxable_final as i64,
        cgst_paise: cgst as i64,
        sgst_paise: sgst as i64,
        igst_paise: igst as i64,
        total_tax_paise: tax_final as i64,
        charges_paise: charges as i64,
        rounding_paise: rounding as i64,
        grand_total_paise: grand as i64,
        payment_balanced,
    })
}

// ── Independent 3-State Order Lifecycle with CAS (`409 Conflict`) ────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum AcceptanceState {
    #[default]
    Pending,
    Accepted,
    Rejected,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum KotState {
    #[default]
    NotSent,
    Sent,
    Preparing,
    Ready,
    Served,
    ReprintRequested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum BillingState {
    #[default]
    Unpaid,
    BillIssued,
    Paid,
    Voided,
    PartiallyRefunded,
    Refunded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLifecycle {
    pub version: u64,
    pub acceptance: AcceptanceState,
    pub kot: KotState,
    pub billing: BillingState,
    /// When true and KOT has started, cancellation requires manager override.
    pub confirm_started: bool,
}

impl Default for OrderLifecycle {
    fn default() -> Self {
        Self {
            version: 1,
            acceptance: AcceptanceState::Accepted,
            kot: KotState::NotSent,
            billing: BillingState::Unpaid,
            confirm_started: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleError {
    VersionConflict { expected: u64, actual: u64 },
    CancelBlockedAfterStart,
    BillRequiresPaidOrIssued,
}

impl OrderLifecycle {
    pub fn transition_acceptance(
        &mut self,
        expected_version: u64,
        next: AcceptanceState,
        manager_override: bool,
    ) -> Result<(), LifecycleError> {
        if self.version != expected_version {
            return Err(LifecycleError::VersionConflict {
                expected: expected_version,
                actual: self.version,
            });
        }
        if next == AcceptanceState::Cancelled
            && self.confirm_started
            && self.kot != KotState::NotSent
            && !manager_override
        {
            return Err(LifecycleError::CancelBlockedAfterStart);
        }
        self.acceptance = next;
        self.version += 1;
        Ok(())
    }

    pub fn transition_kot(&mut self, expected_version: u64, next: KotState) -> Result<(), LifecycleError> {
        if self.version != expected_version {
            return Err(LifecycleError::VersionConflict {
                expected: expected_version,
                actual: self.version,
            });
        }
        if matches!(next, KotState::Preparing | KotState::Ready | KotState::Served) {
            self.confirm_started = true;
        }
        self.kot = next;
        self.version += 1;
        Ok(())
    }

    pub fn transition_billing(
        &mut self,
        expected_version: u64,
        next: BillingState,
    ) -> Result<(), LifecycleError> {
        if self.version != expected_version {
            return Err(LifecycleError::VersionConflict {
                expected: expected_version,
                actual: self.version,
            });
        }
        if matches!(next, BillingState::Refunded | BillingState::PartiallyRefunded)
            && !matches!(
                self.billing,
                BillingState::Paid | BillingState::PartiallyRefunded
            )
        {
            return Err(LifecycleError::BillRequiresPaidOrIssued);
        }
        self.billing = next;
        self.version += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn uuid_v7_format_and_ordering() {
        let a = format_uuid_v7(1_735_579_000_000, [0x01; 10]);
        let b = format_uuid_v7(1_735_579_000_005, [0x01; 10]);
        assert_eq!(a.len(), 36);
        assert_eq!(&a[14..15], "7");
        assert!(b > a);
        let c = new_uuid_v7();
        assert_eq!(&c[14..15], "7");
    }

    #[test]
    fn cross_midnight_business_date_and_fy_invoice() {
        // 2026-12-30 01:30 IST = 2026-12-29 20:00 UTC
        let utc = Utc.with_ymd_and_hms(2026, 12, 29, 20, 0, 0).unwrap();
        let bd = business_date_ist(utc, 180);
        assert_eq!(bd, NaiveDate::from_ymd_opt(2026, 12, 29).unwrap());
        assert_eq!(format_fy_invoice_no("BJ-03", bd, 42), "BJ03-2627-000042");
        assert_eq!(format_temp_offline_id("BJ-01", 7), "TMP-BJ01-000007");
        assert_eq!(
            format_temp_offline_id_with_device("BJ-01", "pos-02", 7).unwrap(),
            "TMP-BJ01-POS02-000007"
        );
        assert_eq!(
            format_temp_offline_id_with_device("BJ-01", "a", 1),
            Err("INVALID_DEVICE_ID")
        );
        assert_ne!(
            format_temp_offline_id_with_device("BJ-01", "POS01", 1).unwrap(),
            format_temp_offline_id_with_device("BJ-01", "POS02", 1).unwrap()
        );
    }

    #[test]
    fn ten_step_pricing_caps_and_gst_modes() {
        let p = compute_order_pricing_paise(&PricingInput {
            lines: vec![PricingLineInput {
                unit_price_paise: 10_000, // INR 100
                modifiers_paise: vec![2_000],
                qty: 2,
                discount_bps: 1_000, // 10%
                discount_flat_paise: 0,
                tax_bps: 500, // 5%
                tax_inclusive: false,
            }],
            order_discount_bps: 0,
            order_discount_flat_paise: 0,
            delivery_fee_paise: 0,
            packaging_fee_paise: 0,
            voluntary_service_charge_paise: 0,
            inter_state_igst: false,
            round_to_rupee: false,
            payment_legs_paise: vec![22_680],
        })
        .unwrap();
        assert_eq!(p.gross_subtotal_paise, 24_000);
        assert_eq!(p.discount_paise, 2_400);
        assert_eq!(p.taxable_paise, 21_600);
        assert_eq!(p.cgst_paise, 540);
        assert_eq!(p.sgst_paise, 540);
        assert_eq!(p.igst_paise, 0);
        assert_eq!(p.grand_total_paise, 22_680);
        assert!(p.payment_balanced);

        // Inter-state IGST mode
        let ig = compute_order_pricing_paise(&PricingInput {
            lines: vec![PricingLineInput {
                unit_price_paise: 10_000,
                modifiers_paise: vec![],
                qty: 1,
                discount_bps: 0,
                discount_flat_paise: 0,
                tax_bps: 1_800,
                tax_inclusive: false,
            }],
            order_discount_bps: 0,
            order_discount_flat_paise: 0,
            delivery_fee_paise: 0,
            packaging_fee_paise: 0,
            voluntary_service_charge_paise: 0,
            inter_state_igst: true,
            round_to_rupee: false,
            payment_legs_paise: vec![],
        })
        .unwrap();
        assert_eq!(ig.igst_paise, 1_800);
        assert_eq!(ig.cgst_paise, 0);

        // Cap enforcement: tax > 28%
        let err = compute_order_pricing_paise(&PricingInput {
            lines: vec![PricingLineInput {
                unit_price_paise: 100,
                modifiers_paise: vec![],
                qty: 1,
                discount_bps: 0,
                discount_flat_paise: 0,
                tax_bps: 3_000,
                tax_inclusive: false,
            }],
            order_discount_bps: 0,
            order_discount_flat_paise: 0,
            delivery_fee_paise: 0,
            packaging_fee_paise: 0,
            voluntary_service_charge_paise: 0,
            inter_state_igst: false,
            round_to_rupee: false,
            payment_legs_paise: vec![],
        });
        assert_eq!(err, Err(PricingError::TaxRateExceeded(3_000)));
    }

    #[test]
    fn lifecycle_cas_and_cancel_guard() {
        let mut lc = OrderLifecycle::default();
        assert_eq!(
            lc.transition_kot(99, KotState::Preparing),
            Err(LifecycleError::VersionConflict { expected: 99, actual: 1 })
        );
        lc.transition_kot(1, KotState::Preparing).unwrap();
        assert_eq!(
            lc.transition_acceptance(2, AcceptanceState::Cancelled, false),
            Err(LifecycleError::CancelBlockedAfterStart)
        );
        lc.transition_acceptance(2, AcceptanceState::Cancelled, true).unwrap();
        assert_eq!(lc.version, 3);
        assert_eq!(
            lc.transition_billing(3, BillingState::Refunded),
            Err(LifecycleError::BillRequiresPaidOrIssued)
        );
        lc.transition_billing(3, BillingState::Paid).unwrap();
        lc.transition_billing(4, BillingState::Refunded).unwrap();
    }
}
