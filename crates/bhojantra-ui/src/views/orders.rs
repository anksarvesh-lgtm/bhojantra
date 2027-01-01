//! Orders & Billing: Search + Payment-Mode Filter, Mode-Specific Refunds
//! (non-cash refunds spare drawer cash!), Void / Manager Void Request,
//! ESC/POS Bill/KOT reprint, and pure-Rust PDF Invoice export.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_danger, btn_primary, btn_secondary, btn_success, chip_tab, glass_card, pill,
    responsive_row, section_header, PillTone,
};
use egui::{vec2, CornerRadius, Frame, Margin, RichText, Sense, Stroke, Ui};
use bhojantra_core::math::format_money;
use bhojantra_core::{AppState, PaymentMethod};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    responsive_row(
        ui,
        620.0,
        240.0,
        |ui| {
            section_header(
                ui,
                "Orders & Billing",
                "Dining, Takeaway, Pickup, Delivery, Room Service, Split Payments & Refunds.",
                p,
            );
        },
        |ui| {
            ui.horizontal(|ui| {
                if btn_secondary(ui, "Track History", p, 30.0).clicked() {
                    state.show_order_history_modal = true;
                }
                ui.add(
                    egui::TextEdit::singleline(&mut state.orders_search)
                        .hint_text("Search #tracking, guest...")
                        .desired_width(190.0)
                        .margin(Margin::symmetric(10, 7)),
                );
            });
        },
    );
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        if chip_tab(ui, "All", state.orders_pay_filter.is_none(), p).clicked() {
            state.orders_pay_filter = None;
        }
        for m in PaymentMethod::ALL {
            if chip_tab(ui, m.label(), state.orders_pay_filter == Some(m), p).clicked() {
                state.orders_pay_filter = Some(m);
            }
        }
        // Keep label + input glued together so "5.00" never orphans onto its own line!
        ui.allocate_ui_with_layout(
            vec2(158.0, 28.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(RichText::new("Refund Amt:").size(12.5).color(p.muted));
                ui.add(
                    egui::TextEdit::singleline(&mut state.draft_refund_amount)
                        .hint_text("5.00")
                        .desired_width(64.0)
                        .margin(Margin::symmetric(8, 5)),
                );
            },
        );
    });

    ui.add_space(10.0);
    let q = state.orders_search.trim().to_lowercase();
    let list: Vec<_> = state
        .orders
        .iter()
        .filter(|o| state.outlet_matches(&o.outlet_id))
        .filter(|o| state.orders_pay_filter.is_none() || o.payment_method == state.orders_pay_filter)
        .filter(|o| q.is_empty() || o.tracking.to_lowercase().contains(&q) || o.customer_name.to_lowercase().contains(&q) || o.table_label.as_deref().unwrap_or("").to_lowercase().contains(&q))
        .cloned()
        .collect();

    let mut settle_action = None;
    let mut refund_action = None;
    let mut void_id = None;
    let mut print_action = None;
    let mut pdf_action = None;
    let mut receipt_order = None;
    let mut hist_query = None;

    glass_card(ui, p, |ui| {
        if list.is_empty() {
            ui.label(RichText::new("No matching orders.").color(p.muted));
            return;
        }
        for o in &list {
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::same(13))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    // Top band: order number + status pills (left) | price total (right — never collides!)
                    responsive_row(
                        ui,
                        360.0,
                        110.0,
                        |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                                ui.label(RichText::new(format!("#{} ({})", o.tracking, o.kot_no)).size(14.5).strong().color(p.ink));
                                pill(ui, o.order_type.label(), PillTone::Neutral, p);
                                if o.razorpay_verified { pill(ui, "Razorpay OK", PillTone::Ok, p); }
                                if o.is_digital_menu { pill(ui, "QR Menu", PillTone::Info, p); }
                                if o.voided { pill(ui, "VOID", PillTone::Bad, p); }
                                else if o.paid { pill(ui, &format!("PAID · {}", o.payment_method.map_or("", |m| m.label())), PillTone::Ok, p); }
                                else { pill(ui, "UNPAID", PillTone::Warn, p); }
                                if o.refunded_amount > 0.0 {
                                    pill(ui, &format!("Refunded {}", format_money(o.refunded_amount, &state.settings)), PillTone::Bad, p);
                                }
                            });
                        },
                        |ui| {
                            ui.label(RichText::new(format_money(o.total_amount, &state.settings)).size(16.0).strong().color(p.coral_ink));
                        },
                    );
                    ui.add_space(4.0);
                    // Middle band: guest / table / item count
                    let place = o.table_label.as_deref().or(o.pickup_point.as_deref()).or(o.delivery_address.as_deref()).unwrap_or("Counter");
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{} · {} · {} item(s) · {}m ago", o.customer_name, place, o.items.len(), o.elapsed_minutes))
                                .size(12.5)
                                .color(p.muted),
                        )
                        .wrap(),
                    );
                    ui.add_space(8.0);
                    let (sep_r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().line_segment([sep_r.left_center(), sep_r.right_center()], Stroke::new(1.0, p.line));
                    ui.add_space(8.0);
                    // Bottom band: auto-wrapping action buttons (zero collision at any window width!)
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        if !o.paid && !o.voided {
                            if btn_primary(ui, "Pay Cash", p, 30.0).clicked() { settle_action = Some((o.id, PaymentMethod::Cash)); }
                            if btn_success(ui, "Pay UPI", p, 30.0).clicked() { settle_action = Some((o.id, PaymentMethod::Upi)); }
                        }
                        if btn_secondary(ui, "History", p, 30.0).clicked() {
                            hist_query = Some(if !o.customer_phone.trim().is_empty() { o.customer_phone.clone() } else { o.customer_name.clone() });
                        }
                        if btn_secondary(ui, "Receipt", p, 30.0).clicked() { receipt_order = Some(o.clone()); }
                        if btn_secondary(ui, "ESC/POS", p, 30.0).clicked() { print_action = Some(o.clone()); }
                        if btn_secondary(ui, "PDF", p, 30.0).clicked() { pdf_action = Some(o.clone()); }
                        if o.paid && !o.voided && btn_secondary(ui, "Refund", p, 30.0).clicked() {
                            let amt = state.draft_refund_amount.trim().parse::<f64>().unwrap_or(5.0);
                            refund_action = Some((o.id, amt, o.payment_method.unwrap_or(PaymentMethod::Cash)));
                        }
                        if !o.voided && btn_danger(ui, if state.active_role.can_reverse_payment() { "Void" } else { "Req Void" }, p, 30.0).clicked() {
                            void_id = Some(o.id);
                        }
                    });
                });
            ui.add_space(7.0);
        }
    });

    if let Some((oid, m)) = settle_action { state.mark_order_paid(oid, m); }
    if let Some((oid, amt, m)) = refund_action { state.refund_order(oid, amt, m); }
    if let Some(oid) = void_id { state.void_order(oid); }
    if let Some(o) = print_action { state.enqueue_receipt_print(&o, false); }
    if let Some(o) = pdf_action { state.export_order_pdf(&o); }
    if let Some(r) = receipt_order { state.show_receipt_modal = Some(r); }
    if let Some(hq) = hist_query {
        state.order_history_query = hq;
        state.show_order_history_modal = true;
    }
    crate::views::pos::render_order_history_modal(ui.ctx(), state, p);
}
