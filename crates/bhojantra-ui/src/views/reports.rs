//! Reports & Alerts: Sales CSV export, GST CGST/SGST exact paise breakdown,
//! Stock & Expiry alerts, and category summary.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_primary, btn_secondary, chip_tab, glass_card, pill, responsive_row, sales_bar_chart,
    section_header, PillTone,
};
use egui::{Align, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use bhojantra_core::export::{sales_report_csv, save_export_file};
use bhojantra_core::math::format_money;
use bhojantra_core::{AppState, ToastKind};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    responsive_row(
        ui,
        640.0,
        280.0,
        |ui| {
            section_header(
                ui,
                "Reports & Inventory Alerts",
                "Sales CSV/PDF export, exact integer CGST/SGST liability & expiry alerts.",
                p,
            );
        },
        |ui| {
            if btn_primary(ui, "Export Sales CSV", p, 34.0).clicked() {
                let csv = sales_report_csv(&state.orders);
                match save_export_file("sales-report.csv", csv.as_bytes()) {
                    Ok(pt) => state.push_toast(ToastKind::Success, format!("Exported → {}", pt.display())),
                    Err(e) => state.push_toast(ToastKind::Error, e),
                }
            }
            if btn_secondary(ui, "Sample PDF", p, 34.0).clicked() {
                if let Some(first) = state.orders.first().cloned() {
                    state.export_order_pdf(&first);
                }
            }
        },
    );

    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        for (idx, lbl) in ["Sales Summary", "GST (CGST / SGST)", "Stock & Expiry Alerts"].into_iter().enumerate() {
            if chip_tab(ui, lbl, state.report_tab == idx as u8, p).clicked() {
                state.report_tab = idx as u8;
            }
        }
    });

    ui.add_space(12.0);
    match state.report_tab {
        0 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Weekly Sales vs Prior Week").size(15.5).strong().color(p.ink));
                ui.add_space(6.0);
                sales_bar_chart(
                    ui,
                    &[1420.0, 1680.0, 1590.0, 1920.0, 2240.0, 2680.0, 2410.0],
                    &[1280.0, 1490.0, 1510.0, 1740.0, 2010.0, 2340.0, 2190.0],
                    &["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
                    p,
                    220.0,
                );
            });
        }
        1 => {
            let total_orders_val: f64 = state.orders.iter().filter(|o| !o.voided).map(|o| o.total_amount).sum();
            let gst = state.gst_breakup(total_orders_val);
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Exact Integer-Paise GST Liability").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for (lbl, paise) in [
                    ("Taxable Value", gst.taxable_paise),
                    ("CGST (50%)", gst.cgst_paise),
                    ("SGST (50%)", gst.sgst_paise),
                    ("Total GST", gst.total_tax_paise),
                    ("Grand Total", gst.grand_total_paise),
                ] {
                    Frame::new().fill(p.surface_elev).stroke(Stroke::new(1.0, p.line)).corner_radius(CornerRadius::same(R_MD)).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(lbl).strong().color(p.ink));
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(format_money(paise as f64 / 100.0, &state.settings)).strong().color(p.coral_ink));
                            });
                        });
                    });
                    ui.add_space(5.0);
                }
            });
        }
        _ => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Stock & Expiry Alerts").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for alert in &state.stock_alerts {
                    Frame::new().fill(p.surface_elev).stroke(Stroke::new(1.0, p.line)).corner_radius(CornerRadius::same(R_MD)).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&alert.ingredient).strong().color(p.ink));
                                ui.label(RichText::new(format!("{} · Current {} · Threshold {}", alert.outlet_id, alert.current_qty, alert.alert_qty)).size(12.5).color(p.muted));
                            });
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                pill(ui, alert.status, if alert.status == "Critical" { PillTone::Bad } else { PillTone::Warn }, p);
                            });
                        });
                    });
                    ui.add_space(6.0);
                }
            });
        }
    }
    ui.add_space(10.0);
    glass_card(ui, p, |ui| {
        responsive_row(
            ui,
            560.0,
            190.0,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Help & Report Issue:").size(12.0).strong().color(p.ink));
                    ui.label(RichText::new(format!("{} — {}", bhojantra_core::brand::OUTLET_APP_NAME, bhojantra_core::brand::APP_DISPLAY_BRAND)).size(12.5).color(p.muted));
                });
            },
            |ui| {
                ui.label(RichText::new(bhojantra_core::brand::SUPPORT_EMAIL).font(egui::FontId::monospace(12.0)).color(p.coral_ink));
            },
        );
    });
}
