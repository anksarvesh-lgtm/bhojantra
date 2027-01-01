//! Management Dashboard: period selector, 4 hover-lift KPI cards, monthly sales
//! bar chart, revenue breakdown donut, recent sold items, and pending actions.

use crate::theme::{Palette, BREAKPOINT_CHARTS_STACK, R_MD};
use crate::widgets::{
    btn_primary, btn_secondary, chip_tab, donut_breakdown, glass_card, kpi_card, pill,
    sales_bar_chart, section_header, PillTone,
};
use egui::{vec2, Align, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use bhojantra_core::math::{cash_summary, format_money};
use bhojantra_core::{AppState, NavSection, PeriodFilter};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let avail = ui.available_width();
    if avail < 640.0 {
        section_header(
            ui,
            "Management Dashboard",
            "Live overview of orders, kitchen load, cash drawer, and approvals.",
            p,
        );
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for period in PeriodFilter::ALL {
                if chip_tab(ui, period.label(), state.period == period, p).clicked() {
                    state.period = period;
                }
            }
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            section_header(
                ui,
                "Management Dashboard",
                "Live overview of orders, kitchen load, cash drawer, and approvals.",
                p,
            );
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                for period in PeriodFilter::ALL.into_iter().rev() {
                    if chip_tab(ui, period.label(), state.period == period, p).clicked() {
                        state.period = period;
                    }
                }
            });
        });
    }

    ui.add_space(14.0);

    // Period multiplier so toggling Today / This Month / This Year gives instant feedback.
    let (mult, delta_sales, delta_profit, delta_exp) = match state.period {
        PeriodFilter::Today => (1.0, "+12.4% vs yesterday", "+9.1% margin", "-3.2% vs avg"),
        PeriodFilter::ThisMonth => (26.0, "+18.6% vs last mo", "+14.2% margin", "+2.1% vs budget"),
        PeriodFilter::ThisYear => (312.0, "+24.8% YoY", "+19.5% margin", "-1.4% YoY"),
    };

    let cb = cash_summary(&state.cashbook);
    let total_sales = (state.cashbook.cash_sales
        + state.cashbook.card_sales
        + state.cashbook.upi_sales
        + state.cashbook.swiggy_sales
        + state.cashbook.zomato_sales
        + state.cashbook.wallet_sales) * mult;
    let total_profit = total_sales * 0.42;
    let total_expenses = cb.approved_expenses * mult;
    let orders_count = ((state.orders.len() as f64) * 14.0 * mult) as u64;

    let cols = if avail >= 1060.0 {
        4
    } else if avail >= 560.0 {
        2
    } else {
        1
    };
    let gap = 12.0;
    let card_w = ((avail - gap * (cols - 1) as f32) / cols as f32).max(200.0);

    let kpis = [
        ("Net Sales", format_money(total_sales, &state.settings), delta_sales, PillTone::Ok),
        ("Gross Profit", format_money(total_profit, &state.settings), delta_profit, PillTone::Info),
        ("Approved Expenses", format_money(total_expenses, &state.settings), delta_exp, PillTone::Warn),
        ("Orders Processed", orders_count.to_string(), &format!("{} active in KDS", state.active_kds_count()), PillTone::Neutral),
    ];

    for row in kpis.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (lbl, val, delta, tone) in row {
                kpi_card(ui, p, state.settings.reduced_motion, lbl, val, delta, *tone, card_w);
            }
        });
        ui.add_space(4.0);
    }

    ui.add_space(10.0);

    // Charts row (collapses cleanly below 1020px)
    let cur_series: &[f32] = match state.period {
        PeriodFilter::Today => &[180.0, 260.0, 410.0, 520.0, 470.0, 610.0, 740.0, 690.0],
        PeriodFilter::ThisMonth => &[12.0, 15.0, 14.0, 19.0, 21.0, 24.0, 22.0, 28.0],
        PeriodFilter::ThisYear => &[42.0, 48.0, 55.0, 60.0, 58.0, 66.0, 74.0, 82.0],
    };
    let prev_series: &[f32] = match state.period {
        PeriodFilter::Today => &[150.0, 230.0, 360.0, 430.0, 450.0, 520.0, 610.0, 580.0],
        PeriodFilter::ThisMonth => &[10.0, 13.0, 13.5, 16.0, 18.0, 19.5, 20.0, 23.0],
        PeriodFilter::ThisYear => &[35.0, 40.0, 44.0, 49.0, 51.0, 54.0, 61.0, 66.0],
    };
    let labels: &[&str] = match state.period {
        PeriodFilter::Today => &["09h", "10h", "11h", "12h", "13h", "14h", "15h", "16h"],
        PeriodFilter::ThisMonth => &["W1", "W2", "W3", "W4", "W5", "W6", "W7", "W8"],
        PeriodFilter::ThisYear => &["May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
    };

    if avail >= BREAKPOINT_CHARTS_STACK {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            ui.vertical(|ui| {
                ui.set_width((avail - 14.0) * 0.62);
                glass_card(ui, p, |ui| {
                    ui.set_min_height(248.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Revenue Trend").size(15.5).strong().color(p.ink));
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, "Current vs Prior", PillTone::Info, p);
                        });
                    });
                    ui.add_space(6.0);
                    sales_bar_chart(ui, cur_series, prev_series, labels, p, 205.0);
                });
            });
            ui.vertical(|ui| {
                ui.set_width((avail - 14.0) * 0.38);
                render_breakdown_card(ui, state, p);
            });
        });
    } else {
        glass_card(ui, p, |ui| {
            ui.label(RichText::new("Revenue Trend").size(15.5).strong().color(p.ink));
            ui.add_space(6.0);
            sales_bar_chart(ui, cur_series, prev_series, labels, p, 190.0);
        });
        ui.add_space(12.0);
        render_breakdown_card(ui, state, p);
    }

    ui.add_space(14.0);

    // Bottom split: Recent Active Orders + Action Queue
    let render_recent = |ui: &mut Ui, state: &mut AppState| {
        glass_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Live Orders Queue").size(15.5).strong().color(p.ink));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if btn_secondary(ui, "Open POS", p, 30.0).clicked() {
                        state.active_section = NavSection::Pos;
                    }
                });
            });
            ui.add_space(8.0);
            for o in state.orders.iter().take(4) {
                Frame::new()
                    .fill(p.surface_elev)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(R_MD))
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                ui.label(RichText::new(format!("#{} · {}", o.tracking, o.customer_name)).size(13.0).strong().color(p.ink));
                                let place = o.table_label.as_deref().unwrap_or(o.order_type.label());
                                ui.label(RichText::new(format!("{place} · {} items · {}m", o.items.len(), o.elapsed_minutes)).size(12.5).color(p.muted));
                            });
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                let tone = match o.stage {
                                    bhojantra_core::KdsStage::Ready => PillTone::Ok,
                                    bhojantra_core::KdsStage::Preparing => PillTone::Warn,
                                    _ => PillTone::Info,
                                };
                                pill(ui, o.stage.label(), tone, p);
                                ui.label(RichText::new(format_money(o.total_amount, &state.settings)).size(13.0).strong().color(p.ink));
                            });
                        });
                    });
                ui.add_space(6.0);
            }
        });
    };

    let render_actions = |ui: &mut Ui, state: &mut AppState| {
        glass_card(ui, p, |ui| {
            ui.label(RichText::new("Operational Alerts").size(15.5).strong().color(p.ink));
            ui.add_space(8.0);

            let pending = state.pending_approvals_count();
            let locked_tables = state.tables.iter().filter(|t| t.locked).count();
            let low_stock = state.stock_alerts.len();

            alert_row(ui, p, "Pending Approvals", &format!("{pending} cash / leave items awaiting review"), PillTone::Warn);
            alert_row(ui, p, "Locked Seating PINs", &format!("{locked_tables} table(s) locked after 5 wrong tries"), if locked_tables > 0 { PillTone::Bad } else { PillTone::Ok });
            alert_row(ui, p, "Low / Expiring Stock", &format!("{low_stock} ingredients need attention"), PillTone::Info);

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if btn_primary(ui, "New Order", p, 36.0).clicked() {
                    state.active_section = NavSection::Pos;
                }
                if btn_secondary(ui, "Kitchen Board", p, 36.0).clicked() {
                    state.active_section = NavSection::KitchenKds;
                }
                if btn_secondary(ui, "Tables & PINs", p, 36.0).clicked() {
                    state.active_section = NavSection::TablesRooms;
                }
            });
        });
    };

    if avail >= BREAKPOINT_CHARTS_STACK {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            ui.vertical(|ui| {
                ui.set_width((avail - 14.0) * 0.58);
                render_recent(ui, state);
            });
            ui.vertical(|ui| {
                ui.set_width((avail - 14.0) * 0.42);
                render_actions(ui, state);
            });
        });
    } else {
        render_recent(ui, state);
        ui.add_space(12.0);
        render_actions(ui, state);
    }
}

fn render_breakdown_card(ui: &mut Ui, state: &AppState, p: &Palette) {
    let cb = &state.cashbook;
    let aggregators = cb.swiggy_sales + cb.zomato_sales + cb.wallet_sales;
    let total = cb.cash_sales + cb.card_sales + cb.upi_sales + aggregators;
    glass_card(ui, p, |ui| {
        ui.set_min_height(248.0);
        ui.label(RichText::new("Payment Mix").size(15.5).strong().color(p.ink));
        ui.add_space(20.0);
        donut_breakdown(
            ui,
            &[
                ("Card", cb.card_sales as f32, p.coral),
                ("Cash", cb.cash_sales as f32, p.amber),
                ("UPI", cb.upi_sales as f32, p.info),
                ("Online", aggregators as f32, p.ok),
            ],
            "Total",
            &format_money(total, &state.settings),
            p,
        );
        ui.add_space(22.0);
        ui.horizontal(|ui| {
            pill(ui, "Server-side Tax", PillTone::Ok, p);
            pill(ui, "Drawer Open", PillTone::Info, p);
        });
    });
}

fn alert_row(ui: &mut Ui, p: &Palette, title: &str, subtitle: &str, tone: PillTone) {
    Frame::new()
        .fill(p.surface_elev)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                let (_, _, dot) = tone.colors(p);
                let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, dot);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new(title).size(13.0).strong().color(p.ink));
                    ui.label(RichText::new(subtitle).size(12.5).color(p.muted));
                });
            });
        });
    ui.add_space(6.0);
}
