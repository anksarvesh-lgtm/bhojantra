//! Cash Counter & Register Drawer: exact expected-cash formula bar,
//! OtherCashIn / BankDeposit / Expense / Refund / OpeningFloat, immutable
//! Reversal entries (never delete), Day Lock, and CSV / Template exports.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_danger, btn_primary, btn_secondary, btn_success, chip_tab, glass_card, kpi_card,
    modal_backdrop, pill, responsive_row, section_header, PillTone,
};
use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use bhojantra_core::export::{cashbook_csv, cashbook_template_csv, save_export_file};
use bhojantra_core::math::{cash_summary, format_money};
use bhojantra_core::{AppState, ApprovalStatus, CashEntryKind, ToastKind};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let avail = ui.available_width();
    let summary = cash_summary(&state.cashbook);

    let header_sub = format!("{} · Opened {}", state.cashbook.register_code, state.cashbook.opened_at);
    responsive_row(
        ui,
        740.0,
        390.0,
        |ui| {
            section_header(
                ui,
                "Cash Counter & Register",
                &header_sub,
                p,
            );
        },
        |ui| {
            if btn_primary(ui, "+ Add Entry", p, 34.0).clicked() {
                state.show_add_cash_entry = true;
            }
            if btn_secondary(ui, "Export CSV", p, 34.0).clicked() {
                let csv = cashbook_csv(&state.cashbook);
                match save_export_file("cashbook-export.csv", csv.as_bytes()) {
                    Ok(pt) => state.push_toast(ToastKind::Success, format!("Saved → {}", pt.display())),
                    Err(e) => state.push_toast(ToastKind::Error, e),
                }
            }
            if btn_secondary(ui, "Template", p, 34.0).clicked() {
                let tpl = cashbook_template_csv();
                match save_export_file("cashbook-template.csv", tpl.as_bytes()) {
                    Ok(pt) => state.push_toast(ToastKind::Info, format!("Template → {}", pt.display())),
                    Err(e) => state.push_toast(ToastKind::Error, e),
                }
            }
            pill(
                ui,
                if state.cashbook.day_locked { "DAY LOCKED" } else if state.cashbook.is_open { "Drawer Open" } else { "Closed" },
                if state.cashbook.day_locked { PillTone::Bad } else if state.cashbook.is_open { PillTone::Ok } else { PillTone::Neutral },
                p,
            );
        },
    );

    ui.add_space(10.0);
    let cols = if avail >= 980.0 { 4 } else if avail >= 520.0 { 2 } else { 1 };
    let gap = 12.0;
    let cw = ((avail - gap * (cols - 1) as f32) / cols as f32).max(170.0);
    let cards = [
        ("Opening + Cash In", format_money(summary.opening_cash + summary.other_cash_in, &state.settings), format!("Other in {}", format_money(summary.other_cash_in, &state.settings)), PillTone::Neutral),
        ("Cash Sales", format_money(summary.cash_sales, &state.settings), format!("UPI {} · Agg. A {} · Agg. B {}", format_money(state.cashbook.upi_sales, &state.settings), format_money(state.cashbook.swiggy_sales, &state.settings), format_money(state.cashbook.zomato_sales, &state.settings)), PillTone::Info),
        ("Exp / Ref / Deposit", format_money(summary.approved_expenses + summary.approved_refunds + summary.bank_deposits, &state.settings), format!("{} pending approval", summary.pending_count), PillTone::Warn),
        ("Expected Drawer Cash", format_money(summary.expected_cash, &state.settings), "Immutable ledger".to_owned(), PillTone::Ok),
    ];
    for row in cards.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (lbl, val, delta, tone) in row {
                kpi_card(ui, p, state.settings.reduced_motion, lbl, val, delta, *tone, cw);
            }
        });
        ui.add_space(4.0);
    }

    ui.add_space(10.0);
    glass_card(ui, p, |ui| {
        ui.label(RichText::new("End-of-Day Cash Reconciliation & Lock").size(15.5).strong().color(p.ink));
        ui.label(RichText::new("Expected = Opening + Cash Sales + Other Cash In - Expenses - Refunds - Bank Deposits").size(12.0).color(p.muted));
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Counted Cash:").color(p.ink));
            ui.add(egui::TextEdit::singleline(&mut state.cashbook.counted_cash_input).hint_text(format!("{:.2}", summary.expected_cash)).desired_width(130.0));
            if let Ok(c) = state.cashbook.counted_cash_input.trim().parse::<f64>() {
                let var = c - summary.expected_cash;
                pill(ui, &format!("Variance: {}", format_money(var, &state.settings)), if var.abs() < 0.01 { PillTone::Ok } else { PillTone::Bad }, p);
            }
            ui.add(egui::TextEdit::singleline(&mut state.cashbook.variance_note).hint_text("Variance reason...").desired_width(200.0));
            if !state.cashbook.day_locked && btn_primary(ui, "Close & Lock Day", p, 34.0).clicked() {
                state.lock_cash_day();
            } else if state.cashbook.day_locked && state.active_role.is_global_access() && btn_secondary(ui, "Unlock Day", p, 34.0).clicked() {
                state.cashbook.day_locked = false;
            }
        });
    });

    ui.add_space(10.0);
    let mut decide_action = None;
    let mut reverse_id = None;
    glass_card(ui, p, |ui| {
        ui.label(RichText::new("Immutable Cash Counter Ledger (Reversals Never Delete)").size(15.5).strong().color(p.ink));
        ui.add_space(8.0);
        for e in &state.cashbook.entries {
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    responsive_row(
                        ui,
                        560.0,
                        250.0,
                        |ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(format!("#{} {} · {}", e.id, e.kind.label(), e.category)).strong().color(p.ink));
                                    let tone = match e.status {
                                        ApprovalStatus::Approved => PillTone::Ok,
                                        ApprovalStatus::Pending => PillTone::Warn,
                                        ApprovalStatus::Rejected | ApprovalStatus::Reversed => PillTone::Bad,
                                    };
                                    pill(ui, e.status.label(), tone, p);
                                });
                                ui.add(egui::Label::new(RichText::new(format!("{} · To: {} · By {} at {}", e.reason, e.paid_to, e.entered_by, e.time)).size(12.5).color(p.muted)).wrap());
                            });
                        },
                        |ui| {
                            if state.active_role.can_approve_cash() && e.status == ApprovalStatus::Pending {
                                if btn_danger(ui, "Reject", p, 28.0).clicked() { decide_action = Some((e.id, ApprovalStatus::Rejected)); }
                                if btn_success(ui, "Approve", p, 28.0).clicked() { decide_action = Some((e.id, ApprovalStatus::Approved)); }
                            } else if state.active_role.can_reverse_payment() && e.status == ApprovalStatus::Approved && e.kind != CashEntryKind::Reversal {
                                if btn_secondary(ui, "Reverse", p, 28.0).clicked() { reverse_id = Some(e.id); }
                            }
                            ui.label(RichText::new(format_money(e.amount, &state.settings)).size(14.5).strong().color(p.coral_ink));
                        },
                    );
                });
            ui.add_space(6.0);
        }
    });

    if let Some((eid, status)) = decide_action { state.decide_cash_entry(eid, status); }
    if let Some(eid) = reverse_id { state.reverse_cash_entry(eid); }

    if state.show_add_cash_entry {
        modal_backdrop(ui.ctx(), "add_cash_entry_modal", 460.0, p, |ui| {
            ui.label(RichText::new("New Cash Counter Entry").size(18.0).strong().color(p.ink));
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                for k in [CashEntryKind::Expense, CashEntryKind::Refund, CashEntryKind::OpeningFloat, CashEntryKind::OtherCashIn, CashEntryKind::BankDeposit] {
                    if chip_tab(ui, k.label(), state.draft_cash_kind == k, p).clicked() {
                        state.draft_cash_kind = k;
                    }
                }
            });
            ui.add_space(10.0);
            ui.label(RichText::new("Category").size(12.0).color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.draft_cash_category).desired_width(f32::INFINITY));
            ui.label(RichText::new("Amount").size(12.0).color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.draft_cash_amount).hint_text("0.00").desired_width(f32::INFINITY));
            ui.label(RichText::new("Paid To / Source").size(12.0).color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.draft_cash_paid_to).desired_width(f32::INFINITY));
            ui.label(RichText::new("Reason (min 3 chars)").size(12.0).color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.draft_cash_reason).desired_width(f32::INFINITY));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if btn_primary(ui, "Record Entry", p, 38.0).clicked() { state.submit_cash_entry(); }
                if btn_secondary(ui, "Cancel", p, 38.0).clicked() { state.show_add_cash_entry = false; }
            });
        });
    }
}
