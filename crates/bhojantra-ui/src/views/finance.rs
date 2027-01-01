//! Finance & Accounting view redesigned under strict minimalism & Liquid Glass optics:
//! - Hierarchy: Total spending is the hero (32px bold); all else smaller and muted.
//! - Spacing: Strict 8-point grid (8, 16, 24, 32 only).
//! - Typography: 4 sizes only (32, 20, 14, 12), one font family, 2 weights max.
//! - Cards: Layered Liquid Glass on the hero card only; all other rows stay flat.
//! - Canvas: Near-black (#0A0A0C) with subtle neutral radial glow behind hero card.
//! - Zero emojis, zero pill badges, zero extra icons. Same data & tabs, no new features.

use crate::liquid_glass::hero_glass_card;
use crate::theme::{bold_font, Palette};
use bhojantra_core::math::format_money;
use bhojantra_core::{AppState, ToastKind};
use egui::{vec2, Align, Color32, CornerRadius, FontId, RichText, Stroke, Ui};

// Monochrome neutral hierarchy over near-black #0A0A0C (zero purple, zero saturation).
const INK_HERO: Color32 = Color32::from_rgb(0xF5, 0xF5, 0xF7);
const INK_PRIMARY: Color32 = Color32::from_rgb(0xE0, 0xE0, 0xE4);
const INK_MUTED: Color32 = Color32::from_rgb(0x8E, 0x8E, 0x96);
const INK_SUBTLE: Color32 = Color32::from_rgb(0x63, 0x63, 0x6C);
const DIVIDER: Color32 = Color32::from_rgba_premultiplied(18, 18, 18, 18);
const ACTION_BORDER: Color32 = Color32::from_rgba_premultiplied(38, 38, 38, 38);
const ACTION_HOVER_FILL: Color32 = Color32::from_rgba_premultiplied(14, 14, 14, 14);
const POSITIVE_TEXT: Color32 = Color32::from_rgb(0x9E, 0xC8, 0xAE);
const CAUTION_TEXT: Color32 = Color32::from_rgb(0xD4, 0xB8, 0x92);
const NEGATIVE_TEXT: Color32 = Color32::from_rgb(0xD4, 0x9A, 0x92);

// Strict 4-size type scale (one proportional family, 2 weights max: regular / strong).
const FS_HERO: f32 = 32.0;
const FS_TITLE: f32 = 20.0;
const FS_BODY: f32 = 14.0;
const FS_META: f32 = 12.0;

// Strict 8-point grid tokens.
const S8: f32 = 8.0;
const S16: f32 = 16.0;
const S24: f32 = 24.0;
const S32: f32 = 32.0;

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let dark = p.is_dark;
    let ink_hero = if dark { INK_HERO } else { p.ink };
    let ink_primary = if dark { INK_PRIMARY } else { Color32::from_rgb(0x2E, 0x16, 0x10) };
    let ink_muted = if dark { INK_MUTED } else { p.muted };
    let ink_subtle = if dark { INK_SUBTLE } else { Color32::from_rgb(0x7E, 0x5E, 0x55) };
    let div_col = if dark { DIVIDER } else { p.line };
    let pos_col = if dark { POSITIVE_TEXT } else { p.ok_ink };
    let caut_col = if dark { CAUTION_TEXT } else { p.warn_ink };
    let neg_col = if dark { NEGATIVE_TEXT } else { p.bad_ink };
    let btn_border = if dark { ACTION_BORDER } else { p.line_strong };
    let btn_hover = if dark { ACTION_HOVER_FILL } else { Color32::from_rgba_unmultiplied(0x4B, 0x2E, 0x1E, 18) };

    // Tighten widget spacing strictly to the 8-point grid inside Finance view.
    let prev_spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing = vec2(S16, S8);

    let avail = ui.available_width();

    // Header (plain, muted subtitle)
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = S8;
        ui.label(
            RichText::new("Finance, P&L & Accounting")
                .font(bold_font(FS_TITLE))
                .color(ink_hero),
        );
        ui.label(
            RichText::new("Double-entry ledger, budgets, payables/receivables, cashflow, expense types & period lock.")
                .font(FontId::proportional(FS_META))
                .color(ink_muted),
        );
    });

    ui.add_space(S24);

    // Exact existing ledger & invoice aggregations (no new data or features).
    let revenue: f64 = state
        .ledger
        .iter()
        .filter(|l| state.outlet_matches(&l.outlet_id) && l.account.starts_with('4'))
        .map(|l| l.credit)
        .sum();
    let total_spending: f64 = state
        .ledger
        .iter()
        .filter(|l| state.outlet_matches(&l.outlet_id) && l.account.starts_with('5'))
        .map(|l| l.debit)
        .sum();
    let gst: f64 = state
        .ledger
        .iter()
        .filter(|l| state.outlet_matches(&l.outlet_id) && l.account.starts_with("2100"))
        .map(|l| l.credit)
        .sum();
    let ap_due: f64 = state
        .party_invoices
        .iter()
        .filter(|x| x.is_payable && !x.settled)
        .map(|x| x.amount)
        .sum();
    let ar_due: f64 = state
        .party_invoices
        .iter()
        .filter(|x| !x.is_payable && !x.settled)
        .map(|x| x.amount)
        .sum();

    // ── SINGLE LAYERED LIQUID GLASS HERO CARD ─────────────────────────────
    let hero_inner_w = (avail - S32 * 2.0).max(200.0);
    let _ = hero_glass_card(ui, dark, 24, S32 as i8, |ui| {
        ui.set_width(hero_inner_w);
        ui.spacing_mut().item_spacing = vec2(S24, S8);

        // Hero metric: Total spending (largest and boldest element on screen)
        ui.label(
            RichText::new("Total spending")
                .font(FontId::proportional(FS_META))
                .color(ink_muted),
        );
        ui.label(
            RichText::new(format_money(total_spending, &state.settings))
                .font(bold_font(FS_HERO))
                .color(ink_hero),
        );
        ui.label(
            RichText::new("COGS and recorded ledger expenses")
                .font(FontId::proportional(FS_META))
                .color(ink_subtle),
        );

        ui.add_space(S24);
        hairline(ui, hero_inner_w, div_col);
        ui.add_space(S16);

        // Existing secondary metrics kept inside the single hero card (flat, muted)
        let metrics: [(&str, String, String); 4] = [
            ("Net Sales (P&L)", format_money(revenue, &state.settings), "4000 POS Revenue".to_owned()),
            ("Gross Margin", format_money(revenue - total_spending, &state.settings), format!("COGS {}", format_money(total_spending, &state.settings))),
            ("GST Payable", format_money(gst, &state.settings), "CGST + SGST".to_owned()),
            ("Open AP / AR", format_money(ap_due, &state.settings), format!("AR {}", format_money(ar_due, &state.settings))),
        ];
        let cols = if hero_inner_w >= 680.0 { 4 } else if hero_inner_w >= 360.0 { 2 } else { 1 };
        let col_gap = S24;
        let col_w = ((hero_inner_w - col_gap * (cols - 1) as f32) / cols as f32).max(120.0);

        for chunk in metrics.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = col_gap;
                for (lbl, val, meta) in chunk {
                    ui.vertical(|ui| {
                        ui.set_width(col_w);
                        ui.spacing_mut().item_spacing.y = S8;
                        ui.label(RichText::new(*lbl).font(FontId::proportional(FS_META)).color(ink_muted));
                        ui.label(RichText::new(val).font(bold_font(FS_BODY)).color(ink_primary));
                        ui.label(RichText::new(meta).font(FontId::proportional(FS_META)).color(ink_subtle));
                    });
                }
            });
            if cols < 4 {
                ui.add_space(S16);
            }
        }
    });

    ui.add_space(S32);

    // ── FLAT UNDERLINE TAB BAR (same 5 tabs, zero pill badges) ────────────
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(S24, S8);
        for (idx, lbl) in [
            (0, "Ledger"),
            (1, "Budgets"),
            (2, "Payables / AR"),
            (3, "Period Locks"),
            (4, "Expense Types"),
            (5, "Adapter"),
        ] {
            let active = state.finance_tab == idx;
            let text = RichText::new(lbl)
                .font(if active { bold_font(FS_BODY) } else { FontId::proportional(FS_BODY) })
                .color(if active { ink_hero } else { ink_muted });
            let resp = ui.add(egui::Button::new(text).frame(false));
            if active {
                let r = resp.rect;
                ui.painter().line_segment(
                    [egui::pos2(r.left(), r.bottom() + 4.0), egui::pos2(r.right(), r.bottom() + 4.0)],
                    Stroke::new(1.5, ink_hero),
                );
            }
            if resp.clicked() {
                state.finance_tab = idx;
            }
        }
    });
    ui.add_space(S8);
    hairline(ui, avail, div_col);
    ui.add_space(S24);

    // ── FLAT DATA ROWS (zero glass, zero nested cards, zero badges) ───────
    match state.finance_tab {
        0 => {
            section_heading(ui, "General Ledger Entries", ink_primary);
            ui.add_space(S16);
            for l in &state.ledger {
                if !state.outlet_matches(&l.outlet_id) {
                    continue;
                }
                let is_cr = l.credit > 0.0;
                let amount_text = if is_cr {
                    format!("CR {}", format_money(l.credit, &state.settings))
                } else {
                    format!("DR {}", format_money(l.debit, &state.settings))
                };
                let amount_color = if is_cr { pos_col } else { neg_col };
                let sub = if l.locked {
                    format!("{}  |  {}  |  Locked", l.date, l.outlet_id)
                } else {
                    format!("{}  |  {}", l.date, l.outlet_id)
                };
                flat_row(
                    ui,
                    avail,
                    &format!("{}  |  {}", l.account, l.description),
                    &sub,
                    &amount_text,
                    amount_color,
                    ink_primary,
                    ink_muted,
                    ink_hero,
                    div_col,
                    btn_border,
                    btn_hover,
                    None,
                );
            }
        }
        1 => {
            section_heading(ui, "Monthly Departmental Budgets", ink_primary);
            ui.add_space(S16);
            for b in &state.budgets {
                let over = b.actual_spent > b.monthly_budget;
                let pct = if b.monthly_budget > 0.0 {
                    (b.actual_spent / b.monthly_budget * 100.0) as u32
                } else {
                    0
                };
                let sub = format!(
                    "Budget {}  |  Actual {}",
                    format_money(b.monthly_budget, &state.settings),
                    format_money(b.actual_spent, &state.settings)
                );
                flat_row(
                    ui,
                    avail,
                    &b.category,
                    &sub,
                    &format!("{pct}% used"),
                    if over { neg_col } else { ink_primary },
                    ink_primary,
                    ink_muted,
                    ink_hero,
                    div_col,
                    btn_border,
                    btn_hover,
                    None,
                );
            }
        }
        2 => {
            section_heading(ui, "Accounts Payable (AP) & Receivable (AR)", ink_primary);
            ui.add_space(S16);
            let mut msg = None;
            let mut settle_id: Option<usize> = None;
            for (idx, inv) in state.party_invoices.iter().enumerate() {
                let title = format!("{}  |  {}", inv.invoice_no, inv.party_name);
                let sub = format!(
                    "{}  |  Due {}  |  {}",
                    if inv.is_payable { "Payable (AP)" } else { "Receivable (AR)" },
                    inv.due_date,
                    if inv.settled { "Settled" } else { "Open" }
                );
                let action = (!inv.settled).then_some("Settle");
                let clicked = flat_row(
                    ui,
                    avail,
                    &title,
                    &sub,
                    &format_money(inv.amount, &state.settings),
                    if inv.settled { pos_col } else { caut_col },
                    ink_primary,
                    ink_muted,
                    ink_hero,
                    div_col,
                    btn_border,
                    btn_hover,
                    action,
                );
                if clicked {
                    settle_id = Some(idx);
                }
            }
            if let Some(i) = settle_id {
                state.party_invoices[i].settled = true;
                msg = Some(format!("Settled {}", state.party_invoices[i].invoice_no));
            }
            if let Some(m) = msg {
                state.push_toast(ToastKind::Success, m);
            }
        }
        3 => {
            ui.horizontal(|ui| {
                section_heading(ui, "Accounting Period Locks", ink_primary);
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if quiet_button(ui, "Lock 2026-12", ink_hero, btn_border, btn_hover).clicked() {
                        state.lock_accounting_period("2026-12");
                    }
                });
            });
            ui.add_space(S16);
            for pl in &state.period_locks {
                flat_row(
                    ui,
                    avail,
                    &format!("{}  |  {}", pl.period, pl.outlet_id),
                    &format!("By {} ({})", pl.locked_by, pl.locked_at),
                    "Locked",
                    ink_muted,
                    ink_primary,
                    ink_muted,
                    ink_hero,
                    div_col,
                    btn_border,
                    btn_hover,
                    None,
                );
            }
        }
        4 => {
            section_heading(ui, "Expense Categories & Caps", ink_primary);
            ui.add_space(S16);
            for et in &state.expense_types {
                flat_row(
                    ui,
                    avail,
                    &et.title,
                    "Monthly cap",
                    &format!("{}/mo", format_money(et.budget_monthly, &state.settings)),
                    ink_primary,
                    ink_primary,
                    ink_muted,
                    ink_hero,
                    div_col,
                    btn_border,
                    btn_hover,
                    None,
                );
            }
        }
        _ => {
            section_heading(ui, "External Accounting Adapter", ink_primary);
            ui.add_space(S16);
            let status_txt = if state.comms.erpnext_enabled { "Enabled" } else { "Local Only" };
            let status_col = if state.comms.erpnext_enabled { pos_col } else { ink_muted };
            if flat_row(
                ui,
                avail,
                &format!("Loopback REST Bridge  |  {}", state.comms.erpnext_url),
                &format!("Company {}  |  Cost Center {}  |  Credentials from server env only", state.comms.erpnext_company, state.comms.erpnext_cost_center),
                status_txt,
                status_col,
                ink_primary,
                ink_muted,
                ink_hero,
                div_col,
                btn_border,
                btn_hover,
                Some(if state.comms.erpnext_enabled { "Disable" } else { "Enable" }),
            ) {
                state.comms.erpnext_enabled = !state.comms.erpnext_enabled;
            }
            if flat_row(
                ui,
                avail,
                "Balanced Journal Sync",
                "POST /v1/integrations/erpnext/push-journals  |  Strict DR == CR & idempotency guard",
                "Ready",
                ink_muted,
                ink_primary,
                ink_muted,
                ink_hero,
                div_col,
                btn_border,
                btn_hover,
                Some("Push Journals"),
            ) {
                state.push_toast(ToastKind::Success, "Queued POST /v1/integrations/erpnext/push-journals");
            }
            if flat_row(
                ui,
                avail,
                "Reconcile Synced Ledger",
                "POST /v1/integrations/erpnext/reconcile  |  Compare local journals vs synced keys",
                "Check",
                caut_col,
                ink_primary,
                ink_muted,
                ink_hero,
                div_col,
                btn_border,
                btn_hover,
                Some("Reconcile"),
            ) {
                state.push_toast(ToastKind::Success, "Queued POST /v1/integrations/erpnext/reconcile");
            }
        }
    }

    ui.spacing_mut().item_spacing = prev_spacing;
}

fn section_heading(ui: &mut Ui, title: &str, color: Color32) {
    ui.label(
        RichText::new(title)
            .font(bold_font(FS_BODY))
            .color(color),
    );
}

fn hairline(ui: &mut Ui, width: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(40.0), 1.0), egui::Sense::hover());
    ui.painter().line_segment(
        [rect.left_center(), rect.right_center()],
        Stroke::new(1.0, color),
    );
}

fn quiet_button(
    ui: &mut Ui,
    label: &str,
    ink_hero: Color32,
    border: Color32,
    hover_fill: Color32,
) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(
            RichText::new(label)
                .font(FontId::proportional(FS_META))
                .color(ink_hero),
        )
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .min_size(vec2(72.0, 32.0)),
    );
    if resp.hovered() {
        ui.painter()
            .rect_filled(resp.rect, CornerRadius::same(8), hover_fill);
    }
    resp
}

/// Flat row with zero card box, zero shadow, zero badges — separated by a 1px hairline.
#[allow(clippy::too_many_arguments)]
fn flat_row(
    ui: &mut Ui,
    width: f32,
    primary: &str,
    secondary: &str,
    value: &str,
    value_color: Color32,
    ink_primary: Color32,
    ink_muted: Color32,
    ink_hero: Color32,
    divider: Color32,
    btn_border: Color32,
    btn_hover: Color32,
    action_label: Option<&str>,
) -> bool {
    let mut action_clicked = false;
    ui.add_space(S8);
    ui.horizontal(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing = vec2(S16, S8);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = S8;
            ui.label(
                RichText::new(primary)
                    .font(FontId::proportional(FS_BODY))
                    .color(ink_primary),
            );
            ui.label(
                RichText::new(secondary)
                    .font(FontId::proportional(FS_META))
                    .color(ink_muted),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = S16;
            if let Some(act) = action_label {
                if quiet_button(ui, act, ink_hero, btn_border, btn_hover).clicked() {
                    action_clicked = true;
                }
            }
            ui.label(
                RichText::new(value)
                    .font(bold_font(FS_BODY))
                    .color(value_color),
            );
        });
    });
    ui.add_space(S16);
    hairline(ui, width, divider);
    action_clicked
}
