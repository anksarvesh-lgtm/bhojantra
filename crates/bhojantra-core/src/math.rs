//! Exact BHOJANTRA cart, tax, discount, tip, and cash register calculations.

use crate::models::{AppSettings, CartLine, CashBookState, ApprovalStatus, CashEntryKind, TaxRule};

/// Half-to-nearest rounding to 2 decimals without floating-point drift.
pub fn round2(v: f64) -> f64 {
    ((v + f64::EPSILON * v.signum()) * 100.0).round() / 100.0
}

/// Tax amount for a base price using VAT / fixed / percentage rules.
pub fn tax_for(base: f64, rule: &TaxRule) -> f64 {
    if !base.is_finite() || rule.rate <= 0.0 {
        return 0.0;
    }
    let raw = if rule.is_vat {
        if rule.is_included {
            base - base / (1.0 + rule.rate / 100.0)
        } else {
            base * (rule.rate / 100.0)
        }
    } else if rule.is_fixed {
        rule.rate
    } else {
        base * (rule.rate / 100.0)
    };
    round2(raw)
}

/// Recompute modifier totals, subtotal, and optional item-level tax for a single line.
pub fn recalc_line(line: &mut CartLine, item_based_tax: bool) {
    let mod_price: f64 = line
        .modifiers
        .iter()
        .filter(|m| m.checked)
        .map(|m| f64::from(m.qty.max(1)) * m.price)
        .sum();
    let base = f64::from(line.qty.max(0)) * line.unit_price + mod_price;
    if item_based_tax {
        let tax = tax_for(base, &line.tax_rule);
        line.tax_amount = tax;
        if line.tax_rule.is_included {
            line.sub_total_before_tax = round2(base - tax);
            line.sub_total = round2(base);
        } else {
            line.sub_total_before_tax = round2(base);
            line.sub_total = round2(base + tax);
        }
    } else {
        line.sub_total_before_tax = round2(base);
        line.sub_total = round2(base);
        line.tax_amount = 0.0;
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OrderTotals {
    pub item_count: i32,
    pub subtotal: f64,
    pub cost_total: f64,
    pub net_amount: f64,
    pub discount_amount: f64,
    pub after_discount: f64,
    pub tax_amount: f64,
    pub payable: f64,
    pub tip_amount: f64,
    pub total_with_tip: f64,
    pub profit: f64,
    pub progress_pct: u8,
}

pub fn order_totals(
    lines: &[CartLine],
    item_based_tax: bool,
    order_tax: &TaxRule,
    discount_rate: f64,
    discount_is_percent: bool,
    tip_amount: f64,
) -> OrderTotals {
    let item_count: i32 = lines.iter().map(|l| l.qty.max(0)).sum();
    let subtotal = round2(lines.iter().map(|l| l.sub_total).sum());
    let cost_total = round2(
        lines
            .iter()
            .map(|l| {
                let mod_cost: f64 = l
                    .modifiers
                    .iter()
                    .filter(|m| m.checked)
                    .map(|m| f64::from(m.qty.max(1)) * m.cost)
                    .sum();
                f64::from(l.qty.max(0)) * l.unit_cost + mod_cost
            })
            .sum(),
    );

    let clamped_rate = discount_rate.max(0.0);
    let discount_amount = if discount_is_percent {
        round2(subtotal * (clamped_rate.min(100.0) / 100.0))
    } else {
        round2(clamped_rate.min(subtotal))
    };
    let after_discount = round2((subtotal - discount_amount).max(0.0));

    let tax_amount = if item_based_tax {
        round2(lines.iter().map(|l| l.tax_amount).sum())
    } else {
        tax_for(after_discount, order_tax)
    };

    let net_amount = if item_based_tax {
        round2(lines.iter().map(|l| l.sub_total_before_tax).sum())
    } else if order_tax.is_included {
        round2(subtotal - tax_amount)
    } else {
        subtotal
    };

    let payable = if item_based_tax || order_tax.is_included {
        after_discount
    } else {
        round2(after_discount + tax_amount)
    };

    let tip = round2(tip_amount.max(0.0));
    let total_with_tip = round2(payable + tip);
    let profit = round2(after_discount - cost_total);

    let ready_count = lines.iter().filter(|l| l.is_ready).count();
    let progress_pct = if lines.is_empty() {
        0
    } else {
        ((ready_count as f32 / lines.len() as f32) * 100.0).round() as u8
    };

    OrderTotals {
        item_count,
        subtotal,
        cost_total,
        net_amount,
        discount_amount,
        after_discount,
        tax_amount,
        payable,
        tip_amount: tip,
        total_with_tip,
        profit,
        progress_pct,
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CashSummary {
    pub opening_cash: f64,
    pub other_cash_in: f64,
    pub approved_expenses: f64,
    pub approved_refunds: f64,
    pub bank_deposits: f64,
    pub pending_count: usize,
    pub cash_sales: f64,
    pub expected_cash: f64,
}

/// Cash counter formula:
/// `expected_cash = opening_cash + cash_sales + other_cash_in - approved_expenses - approved_refunds - bank_deposits`
/// Immutable `Reversal` entries invert the target entry without deleting history.
pub fn cash_summary(cb: &CashBookState) -> CashSummary {
    let mut opening = cb.opening_float;
    let mut other_in = 0.0;
    let mut expenses = 0.0;
    let mut refunds = 0.0;
    let mut deposits = 0.0;
    let mut pending = 0usize;

    for e in &cb.entries {
        if e.status == ApprovalStatus::Pending {
            pending += 1;
        }
        if e.status != ApprovalStatus::Approved {
            continue;
        }
        match e.kind {
            CashEntryKind::OpeningFloat => opening += e.amount,
            CashEntryKind::OtherCashIn => other_in += e.amount,
            CashEntryKind::Expense => expenses += e.amount,
            CashEntryKind::Refund => refunds += e.amount,
            CashEntryKind::BankDeposit => deposits += e.amount,
            CashEntryKind::Reversal => {
                if let Some(target_id) = e.reverses_entry_id {
                    if let Some(orig) = cb.entries.iter().find(|x| x.id == target_id) {
                        match orig.kind {
                            CashEntryKind::OpeningFloat => opening -= e.amount,
                            CashEntryKind::OtherCashIn => other_in -= e.amount,
                            CashEntryKind::Expense => expenses -= e.amount,
                            CashEntryKind::Refund => refunds -= e.amount,
                            CashEntryKind::BankDeposit => deposits -= e.amount,
                            CashEntryKind::Reversal => {}
                        }
                    }
                }
            }
        }
    }

    let expected = round2(opening + cb.cash_sales + other_in - expenses - refunds - deposits);
    CashSummary {
        opening_cash: round2(opening),
        other_cash_in: round2(other_in),
        approved_expenses: round2(expenses),
        approved_refunds: round2(refunds),
        bank_deposits: round2(deposits),
        pending_count: pending,
        cash_sales: round2(cb.cash_sales),
        expected_cash: expected,
    }
}

/// Format currency according to `AppSettings` (`currency_symbol` & placement).
/// Uses Indian lakh/crore grouping (`12,34,567.89`) for INR (`₹`, `INR`, `Rs.`).
pub fn format_money(amount: f64, settings: &AppSettings) -> String {
    let abs = round2(amount.abs());
    let raw = format!("{abs:.2}");
    let (int_part, frac_part) = raw.split_once('.').unwrap_or((&raw, "00"));
    let sym = settings.currency_symbol.trim();
    let use_indian = sym == "₹"
        || sym.eq_ignore_ascii_case("INR")
        || sym.eq_ignore_ascii_case("Rs")
        || sym.eq_ignore_ascii_case("Rs.");
    let grouped = if use_indian && int_part.len() > 3 {
        let split = int_part.len() - 3;
        let head = &int_part[..split];
        let tail = &int_part[split..];
        let mut out = String::with_capacity(int_part.len() + int_part.len() / 2);
        for (i, ch) in head.chars().enumerate() {
            if i > 0 && (head.len() - i) % 2 == 0 {
                out.push(',');
            }
            out.push(ch);
        }
        out.push(',');
        out.push_str(tail);
        out
    } else {
        let mut out = String::with_capacity(int_part.len() + int_part.len() / 3);
        for (i, ch) in int_part.chars().enumerate() {
            if i > 0 && (int_part.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(ch);
        }
        out
    };
    let text = format!("{grouped}.{frac_part}");
    let formatted = if settings.currency_on_left {
        format!("{}{text}", settings.currency_symbol)
    } else {
        format!("{text} {}", settings.currency_symbol)
    };
    if amount < -0.004 {
        format!("-{formatted}")
    } else {
        formatted
    }
}

/// Check for weak 6-digit seating PINs (sequential, repeating, or wrong length).
pub fn is_weak_pin(pin: &str) -> bool {
    if pin.len() != 6 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let b = pin.as_bytes();
    pin == "123456" || pin == "654321" || b.iter().all(|c| *c == b[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ModifierOption, TaxRule};

    fn line(qty: i32, price: f64, cost: f64, ready: bool) -> CartLine {
        let mut l = CartLine {
            line_id: 1,
            product_id: 1,
            variant_name: None,
            name: "Item".into(),
            sku: "SKU1".into(),
            unit_price: price,
            unit_cost: cost,
            qty,
            modifiers: vec![],
            note: String::new(),
            is_ready: ready,
            is_bar_type: false,
            tax_rule: TaxRule {
                id: 1,
                title: "VAT 10%".into(),
                rate: 10.0,
                is_vat: true,
                is_fixed: false,
                is_included: false,
            },
            sub_total: 0.0,
            sub_total_before_tax: 0.0,
            tax_amount: 0.0,
        };
        recalc_line(&mut l, false);
        l
    }

    #[test]
    fn tax_rules_match_server() {
        let pct = TaxRule {
            id: 1,
            title: "Pct".into(),
            rate: 15.0,
            is_vat: false,
            is_fixed: false,
            is_included: false,
        };
        assert_eq!(tax_for(100.0, &pct), 15.0);

        let fixed = TaxRule {
            is_fixed: true,
            rate: 5.0,
            ..pct.clone()
        };
        assert_eq!(tax_for(100.0, &fixed), 5.0);

        let vat_inc = TaxRule {
            is_vat: true,
            is_included: true,
            rate: 20.0,
            ..pct
        };
        assert_eq!(tax_for(120.0, &vat_inc), 20.0);
    }

    #[test]
    fn order_totals_with_discount_and_modifiers() {
        let mut l1 = line(2, 10.0, 4.0, true);
        l1.modifiers.push(ModifierOption {
            id: 1,
            title: "Extra shot".into(),
            price: 1.5,
            cost: 0.5,
            qty: 1,
            checked: true,
        });
        recalc_line(&mut l1, false);
        let l2 = line(1, 8.5, 3.0, false);

        let tax = TaxRule {
            id: 1,
            title: "Tax 10%".into(),
            rate: 10.0,
            is_vat: false,
            is_fixed: false,
            is_included: false,
        };
        let t = order_totals(&[l1, l2], false, &tax, 10.0, true, 2.0);
        assert_eq!(t.item_count, 3);
        assert_eq!(t.subtotal, 30.0);
        assert_eq!(t.discount_amount, 3.0);
        assert_eq!(t.after_discount, 27.0);
        assert_eq!(t.tax_amount, 2.7);
        assert_eq!(t.payable, 29.7);
        assert_eq!(t.total_with_tip, 31.7);
        assert_eq!(t.progress_pct, 50);
    }

    #[test]
    fn cash_summary_formula() {
        let cb = CashBookState {
            is_open: true,
            day_locked: false,
            register_code: "REG-01".into(),
            opened_at: "09:00".into(),
            opening_float: 200.0,
            cash_sales: 450.0,
            card_sales: 300.0,
            upi_sales: 210.0,
            swiggy_sales: 120.0,
            zomato_sales: 85.0,
            wallet_sales: 40.0,
            counted_cash_input: String::new(),
            variance_note: String::new(),
            entries: vec![
                crate::models::CashEntry {
                    id: 1,
                    time: "10:15".into(),
                    kind: CashEntryKind::Expense,
                    category: "Supplies".into(),
                    amount: 40.0,
                    paid_to: "Vendor".into(),
                    reason: "Milk delivery".into(),
                    entered_by: "Alex".into(),
                    status: ApprovalStatus::Approved,
                    reverses_entry_id: None,
                },
                crate::models::CashEntry {
                    id: 2,
                    time: "11:00".into(),
                    kind: CashEntryKind::Refund,
                    category: "Order".into(),
                    amount: 10.0,
                    paid_to: "Guest".into(),
                    reason: "Returned drink".into(),
                    entered_by: "Sam".into(),
                    status: ApprovalStatus::Pending,
                    reverses_entry_id: None,
                },
            ],
        };
        let s = cash_summary(&cb);
        assert_eq!(s.expected_cash, 610.0);
        assert_eq!(s.pending_count, 1);

        // Immutable reversal restores deducted expense
        let mut cb2 = cb.clone();
        cb2.entries.push(crate::models::CashEntry {
            id: 3,
            time: "11:30".into(),
            kind: CashEntryKind::Reversal,
            category: "Reversal".into(),
            amount: 40.0,
            paid_to: "System".into(),
            reason: "Duplicate entry".into(),
            entered_by: "Owner".into(),
            status: ApprovalStatus::Approved,
            reverses_entry_id: Some(1),
        });
        assert_eq!(cash_summary(&cb2).expected_cash, 650.0);
    }

    #[test]
    fn weak_pin_check() {
        assert!(is_weak_pin("123456"));
        assert!(is_weak_pin("111111"));
        assert!(is_weak_pin("12345"));
        assert!(!is_weak_pin("482915"));
    }

    #[test]
    fn inr_indian_grouping_and_default_symbol() {
        let s = crate::sample::settings();
        assert_eq!(s.currency_symbol, "₹");
        assert_eq!(format_money(2418.4, &s), "₹2,418.40");
        assert_eq!(format_money(1234567.89, &s), "₹12,34,567.89");
        assert_eq!(format_money(-50000.0, &s), "-₹50,000.00");
    }
}
