//! Phase 4 Clean-Room HR, Payroll v2, Tax Slabs, Gratuity, Boarding & Tenure Engines
//! (strictly clean-room pure Rust, exact `i64` paise / `i128` intermediates).

use serde::{Deserialize, Serialize};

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

// ── 1. Unified Employee Check-in & Compensatory Leave Credits ────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckinSource {
    QrGeofence,
    Manual,
    Correction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmployeeCheckin {
    pub id: String,
    pub emp_id: String,
    pub outlet_id: String,
    pub source: CheckinSource,
    pub punch_in_unix: u64,
    pub punch_out_unix: Option<u64>,
    pub holiday_or_ot_shift: bool,
}

/// Computes compensatory leave credit (0.5 day for 4–7.9h OT, 1.0 day for >= 8h).
pub fn comp_off_credit_half_days(ci: &EmployeeCheckin) -> u8 {
    let (true, Some(out)) = (ci.holiday_or_ot_shift, ci.punch_out_unix) else {
        return 0;
    };
    let worked_secs = out.saturating_sub(ci.punch_in_unix);
    if worked_secs >= 8 * 3_600 {
        2 // 1.0 day
    } else if worked_secs >= 4 * 3_600 {
        1 // 0.5 day
    } else {
        0
    }
}

// ── 2. Payroll v2: Components, Additional Salary, Arrears, Advances & TDS ────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PayBasis {
    Monthly,
    Daily,
    Hourly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComponentKind {
    Earning,
    Deduction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalaryComponent {
    pub code: String,
    pub kind: ComponentKind,
    pub fixed_paise: i64,
    pub percent_of_basic_bps: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollSlipInput {
    pub emp_id: String,
    pub basis: PayBasis,
    pub base_rate_paise: i64,
    pub units_worked: u32, // 1 for monthly, days for daily, hours for hourly
    pub components: Vec<SalaryComponent>,
    pub additional_earnings_paise: i64,
    pub additional_penalties_paise: i64,
    pub arrears_paise: i64,
    pub advance_balance_paise: i64,
    pub max_advance_deduction_paise: i64,
    pub annual_verified_exemptions_paise: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollSlipResult {
    pub gross_paise: i64,
    pub component_deductions_paise: i64,
    pub advance_deducted_paise: i64,
    pub remaining_advance_paise: i64,
    pub monthly_tds_paise: i64,
    pub net_pay_paise: i64,
}

/// India progressive annual tax slab calculator in exact integer paise (simplified New Regime default).
pub fn annual_income_tax_paise(annual_taxable_paise: i64) -> i64 {
    let slabs: [(i64, i64); 6] = [
        (40_000_000, 0),       // up to 4L: 0%
        (80_000_000, 500),     // 4L-8L: 5%
        (120_000_000, 1_000),  // 8L-12L: 10%
        (160_000_000, 1_500),  // 12L-16L: 15%
        (200_000_000, 2_000),  // 16L-20L: 20%
        (i64::MAX, 3_000),     // >20L: 30%
    ];
    let mut prev = 0i64;
    let mut tax = 0i128;
    let rem_cap = annual_taxable_paise.max(0);
    for (upper, bps) in slabs {
        if rem_cap <= prev {
            break;
        }
        let slice = rem_cap.min(upper) - prev;
        tax += half_up_div(i128::from(slice) * i128::from(bps), 10_000);
        prev = upper;
    }
    tax as i64
}

/// Calculates a complete Payroll v2 slip without ever allowing negative net pay.
pub fn compute_payroll_slip(inp: &PayrollSlipInput) -> PayrollSlipResult {
    let base = i128::from(inp.base_rate_paise.max(0)) * i128::from(inp.units_worked.max(1));
    let mut earnings = base + i128::from(inp.additional_earnings_paise.max(0)) + i128::from(inp.arrears_paise.max(0));
    let mut deductions = i128::from(inp.additional_penalties_paise.max(0));

    for c in &inp.components {
        let amt = i128::from(c.fixed_paise.max(0))
            + half_up_div(base * i128::from(c.percent_of_basic_bps.max(0)), 10_000);
        match c.kind {
            ComponentKind::Earning => earnings += amt,
            ComponentKind::Deduction => deductions += amt,
        }
    }

    let annual_taxable = (earnings * 12 - i128::from(inp.annual_verified_exemptions_paise.max(0))).max(0) as i64;
    let monthly_tds = half_up_div(i128::from(annual_income_tax_paise(annual_taxable)), 12) as i64;
    let pre_adv_net = (earnings - deductions - i128::from(monthly_tds)).max(0) as i64;

    let advance_ded = inp
        .advance_balance_paise
        .max(0)
        .min(inp.max_advance_deduction_paise.max(0))
        .min(pre_adv_net);
    let net_pay = pre_adv_net - advance_ded;

    PayrollSlipResult {
        gross_paise: earnings as i64,
        component_deductions_paise: deductions as i64,
        advance_deducted_paise: advance_ded,
        remaining_advance_paise: (inp.advance_balance_paise - advance_ded).max(0),
        monthly_tds_paise: monthly_tds,
        net_pay_paise: net_pay,
    }
}

// ── 3. Gratuity Formula (Payment of Gratuity Act: 15/26 * years) ─────────────

pub const DEFAULT_GRATUITY_CAP_PAISE: i64 = 200_000_000; // INR 20,00,000

pub fn compute_gratuity_paise(
    last_drawn_basic_paise: i64,
    completed_years: u32,
    cap_paise: i64,
) -> i64 {
    if completed_years < 5 || last_drawn_basic_paise <= 0 {
        return 0;
    }
    let raw = half_up_div(
        i128::from(last_drawn_basic_paise) * 15 * i128::from(completed_years),
        26,
    ) as i64;
    raw.min(cap_paise.max(0))
}

// ── 4. Boarding Templates, Promotions, Transfers, KRA, Grievances & Training ─

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardingActivity {
    pub id: String,
    pub title: String,
    pub mandatory: bool,
    pub completed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardingTemplate {
    pub kind: String, // "onboarding" or "separation"
    pub emp_id: String,
    pub activities: Vec<BoardingActivity>,
}

impl BoardingTemplate {
    pub fn progress_pct(&self) -> u8 {
        if self.activities.is_empty() {
            return 100;
        }
        let done = self.activities.iter().filter(|a| a.completed).count();
        ((done * 100) / self.activities.len()) as u8
    }

    pub fn mandatory_complete(&self) -> bool {
        self.activities.iter().filter(|a| a.mandatory).all(|a| a.completed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KraGoal {
    pub title: String,
    pub weight_bps: i64,
    pub rating_x100: i64, // 0..=500 representing 0.00..=5.00
}

pub fn score_kra_appraisal(goals: &[KraGoal]) -> Result<i64, &'static str> {
    if goals.is_empty() {
        return Err("NO_KRA_GOALS");
    }
    let w_sum: i64 = goals.iter().map(|g| g.weight_bps).sum();
    if w_sum != 10_000 {
        return Err("KRA_WEIGHTS_MUST_SUM_TO_10000_BPS");
    }
    let mut acc = 0i128;
    for g in goals {
        let clamped = g.rating_x100.clamp(0, 500);
        acc += half_up_div(i128::from(clamped) * i128::from(g.weight_bps), 10_000);
    }
    Ok(acc as i64)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TenureEvent {
    pub emp_id: String,
    pub kind: String, // "promotion", "transfer", "training", "exit_interview"
    pub effective_date: String,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrievanceStatus {
    Open,
    Investigating,
    Resolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrievanceTicket {
    pub id: String,
    pub emp_id: String,
    pub subject: String,
    pub status: GrievanceStatus,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comp_off_payroll_v2_tax_and_advance_deduction() {
        let ci = EmployeeCheckin {
            id: "C1".into(),
            emp_id: "E1".into(),
            outlet_id: "out-main".into(),
            source: CheckinSource::QrGeofence,
            punch_in_unix: 1_000,
            punch_out_unix: Some(1_000 + 9 * 3_600),
            holiday_or_ot_shift: true,
        };
        assert_eq!(comp_off_credit_half_days(&ci), 2);

        let slip = compute_payroll_slip(&PayrollSlipInput {
            emp_id: "E1".into(),
            basis: PayBasis::Monthly,
            base_rate_paise: 5_000_000, // INR 50,000/mo
            units_worked: 1,
            components: vec![
                SalaryComponent { code: "HRA".into(), kind: ComponentKind::Earning, fixed_paise: 0, percent_of_basic_bps: 4_000 },
                SalaryComponent { code: "PF".into(), kind: ComponentKind::Deduction, fixed_paise: 180_000, percent_of_basic_bps: 0 },
            ],
            additional_earnings_paise: 500_000,
            additional_penalties_paise: 50_000,
            arrears_paise: 200_000,
            advance_balance_paise: 1_000_000,
            max_advance_deduction_paise: 400_000,
            annual_verified_exemptions_paise: 7_500_000,
        });
        assert_eq!(slip.gross_paise, 7_700_000);
        assert_eq!(slip.advance_deducted_paise, 400_000);
        assert_eq!(slip.remaining_advance_paise, 600_000);
        assert!(slip.monthly_tds_paise > 0);
        assert!(slip.net_pay_paise > 0);
    }

    #[test]
    fn gratuity_boarding_and_kra_appraisal() {
        assert_eq!(compute_gratuity_paise(5_000_000, 4, DEFAULT_GRATUITY_CAP_PAISE), 0);
        assert_eq!(compute_gratuity_paise(5_000_000, 10, DEFAULT_GRATUITY_CAP_PAISE), 28_846_154);

        let mut bt = BoardingTemplate {
            kind: "onboarding".into(),
            emp_id: "E2".into(),
            activities: vec![
                BoardingActivity { id: "A1".into(), title: "KYC Upload".into(), mandatory: true, completed: true },
                BoardingActivity { id: "A2".into(), title: "NDA Sign".into(), mandatory: true, completed: false },
            ],
        };
        assert_eq!(bt.progress_pct(), 50);
        assert!(!bt.mandatory_complete());
        bt.activities[1].completed = true;
        assert!(bt.mandatory_complete());

        let score = score_kra_appraisal(&[
            KraGoal { title: "Accuracy".into(), weight_bps: 6_000, rating_x100: 450 },
            KraGoal { title: "Hospitality".into(), weight_bps: 4_000, rating_x100: 400 },
        ])
        .unwrap();
        assert_eq!(score, 430);
    }
}
