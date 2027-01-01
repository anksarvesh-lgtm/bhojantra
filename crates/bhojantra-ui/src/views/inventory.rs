//! Inventory, Expiry Alerts, Suppliers, Purchase Orders & Inter-Outlet Stock Transfers.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_primary, btn_secondary, chip_tab, glass_card, kpi_card, pill, responsive_row,
    section_header, PillTone,
};
use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use bhojantra_core::export::{inventory_csv, save_export_file};
use bhojantra_core::math::format_money;
use bhojantra_core::{AppState, ToastKind, TransferStatus};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let avail = ui.available_width();
    responsive_row(
        ui,
        620.0,
        150.0,
        |ui| {
            section_header(
                ui,
                "Inventory & Stock Transfers",
                "Ingredients, expiry alerts, suppliers, purchase orders & inter-outlet transfers.",
                p,
            );
        },
        |ui| {
            if btn_secondary(ui, "Export CSV", p, 34.0).clicked() {
                let csv = inventory_csv(&state.ingredients);
                match save_export_file("inventory-sheet.csv", csv.as_bytes()) {
                    Ok(path) => state.push_toast(ToastKind::Success, format!("Exported → {}", path.display())),
                    Err(e) => state.push_toast(ToastKind::Error, e),
                }
            }
        },
    );

    ui.add_space(10.0);
    let cols = if avail >= 980.0 { 4 } else if avail >= 520.0 { 2 } else { 1 };
    let gap = 12.0;
    let cw = ((avail - gap * (cols - 1) as f32) / cols as f32).max(170.0);
    let low_count = state.ingredients.iter().filter(|i| i.stock_qty <= i.alert_qty).count();
    let pending_trf = state.stock_transfers.iter().filter(|t| t.status != TransferStatus::Received && t.status != TransferStatus::Cancelled).count();
    let po_open = state.purchase_orders.iter().filter(|po| !po.received).count();
    let payables: f64 = state.suppliers.iter().map(|s| s.payable_balance).sum();
    for row in [
        ("Tracked Ingredients", state.ingredients.len().to_string(), "Across outlets", PillTone::Info),
        ("Low / Alert Items", low_count.to_string(), "Reorder recommended", if low_count > 0 { PillTone::Warn } else { PillTone::Ok }),
        ("Active Transfers", pending_trf.to_string(), "Inter-outlet", PillTone::Neutral),
        ("Supplier Payables", format_money(payables, &state.settings), &format!("{po_open} open PO(s)"), PillTone::Bad),
    ]
    .chunks(cols)
    {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (lbl, val, delta, tone) in row {
                kpi_card(ui, p, state.settings.reduced_motion, lbl, val, delta, *tone, cw);
            }
        });
        ui.add_space(4.0);
    }

    ui.add_space(10.0);
    // Phase 4 clean-room ERP controls strip
    glass_card(ui, p, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("ERP Controls:").size(12.5).strong().color(p.ink));
            pill(ui, "FIFO + Weighted-Avg GRN", PillTone::Info, p);
            pill(ui, "QC Gate Active", PillTone::Ok, p);
            pill(ui, "Landed Cost Ready", PillTone::Neutral, p);
            pill(ui, "Asset Depreciation & Utility Meters", PillTone::Neutral, p);
        });
    });

    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        for (idx, lbl) in [(0, "Stock & Expiry"), (1, "Transfers"), (2, "Suppliers"), (3, "Purchase Orders"), (4, "Movements")] {
            if chip_tab(ui, lbl, state.inventory_tab == idx, p).clicked() {
                state.inventory_tab = idx;
            }
        }
    });
    ui.add_space(10.0);

    match state.inventory_tab {
        0 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Daily Inventory Sheet").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for ing in &state.ingredients {
                    if !state.outlet_matches(&ing.outlet_id) {
                        continue;
                    }
                    let low = ing.stock_qty <= ing.alert_qty;
                    row_box(ui, p, |ui| {
                        responsive_row(
                            ui,
                            500.0,
                            200.0,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(format!("{} · Batch {}", ing.name, ing.batch_no)).strong().color(p.ink)).wrap());
                                    ui.add(egui::Label::new(RichText::new(format!("Outlet {} · Expiry {} · Cost {}/{}", ing.outlet_id, ing.expiry_date, format_money(ing.unit_cost, &state.settings), ing.unit)).size(12.5).color(p.muted)).wrap());
                                });
                            },
                            |ui| {
                                pill(ui, if low { "LOW STOCK" } else { "OK" }, if low { PillTone::Warn } else { PillTone::Ok }, p);
                                ui.label(RichText::new(format!("{:.1} {}", ing.stock_qty, ing.unit)).size(15.0).strong().color(p.coral_ink));
                            },
                        );
                    });
                }
            });
        }
        1 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("New Inter-Outlet Transfer").size(15.5).strong().color(p.ink));
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut state.draft_transfer_from).desired_width(120.0));
                    ui.label(RichText::new("→").color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut state.draft_transfer_to).desired_width(120.0));
                    ui.add(egui::TextEdit::singleline(&mut state.draft_transfer_item).desired_width(180.0));
                    ui.add(egui::TextEdit::singleline(&mut state.draft_transfer_qty).desired_width(70.0));
                    if btn_primary(ui, "Request Transfer", p, 34.0).clicked() {
                        state.create_stock_transfer();
                    }
                });
                ui.add_space(12.0);
                let mut advance_id = None;
                for tr in &state.stock_transfers {
                    row_box(ui, p, |ui| {
                        responsive_row(
                            ui,
                            560.0,
                            230.0,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {} ({:.1} {})", tr.code, tr.ingredient, tr.qty, tr.unit)).strong().color(p.ink)).wrap());
                                    ui.add(egui::Label::new(RichText::new(format!("{} → {} · By {} ({})", tr.from_outlet, tr.to_outlet, tr.requested_by, tr.updated_at)).size(12.5).color(p.muted)).wrap());
                                });
                            },
                            |ui| {
                                let tone = match tr.status {
                                    TransferStatus::Received => PillTone::Ok,
                                    TransferStatus::Dispatched => PillTone::Info,
                                    TransferStatus::Pending => PillTone::Warn,
                                    TransferStatus::Cancelled => PillTone::Bad,
                                };
                                pill(ui, tr.status.label(), tone, p);
                                if tr.status == TransferStatus::Pending && btn_primary(ui, "Dispatch", p, 28.0).clicked() {
                                    advance_id = Some(tr.id);
                                } else if tr.status == TransferStatus::Dispatched && btn_secondary(ui, "Mark Received", p, 28.0).clicked() {
                                    advance_id = Some(tr.id);
                                }
                            },
                        );
                    });
                }
                if let Some(id) = advance_id {
                    state.advance_transfer(id);
                }
            });
        }
        2 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Approved Suppliers").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for sup in &state.suppliers {
                    row_box(ui, p, |ui| {
                        responsive_row(
                            ui,
                            480.0,
                            160.0,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {}", sup.name, sup.payment_terms)).strong().color(p.ink)).wrap());
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {} · GSTIN {}", sup.contact, sup.phone, sup.gstin)).size(12.5).color(p.muted)).wrap());
                                });
                            },
                            |ui| {
                                pill(ui, &format!("Due {}", format_money(sup.payable_balance, &state.settings)), if sup.payable_balance > 0.0 { PillTone::Warn } else { PillTone::Ok }, p);
                            },
                        );
                    });
                }
            });
        }
        3 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Purchase Orders").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                let mut msg = None;
                for po in &mut state.purchase_orders {
                    row_box(ui, p, |ui| {
                        responsive_row(
                            ui,
                            560.0,
                            240.0,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {}", po.po_number, po.supplier_name)).strong().color(p.ink)).wrap());
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {} · {}", po.item_summary, po.outlet_id, po.date)).size(12.5).color(p.muted)).wrap());
                                });
                            },
                            |ui| {
                                pill(ui, if po.received { "Received" } else { "Open" }, if po.received { PillTone::Ok } else { PillTone::Warn }, p);
                                ui.label(RichText::new(format_money(po.total_amount, &state.settings)).strong().color(p.coral_ink));
                                if !po.received && btn_primary(ui, "Receive", p, 28.0).clicked() {
                                    po.received = true;
                                    msg = Some(format!("{} marked received", po.po_number));
                                }
                            },
                        );
                    });
                }
                if let Some(m) = msg {
                    state.push_toast(ToastKind::Success, m);
                }
            });
        }
        _ => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Stock Movement Ledger").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for mv in &state.stock_movements {
                    row_box(ui, p, |ui| {
                        responsive_row(
                            ui,
                            460.0,
                            130.0,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {}", mv.ingredient, mv.kind.label())).strong().color(p.ink)).wrap());
                                    ui.add(egui::Label::new(RichText::new(format!("{} · By {} at {}", mv.reason, mv.actor, mv.time)).size(12.5).color(p.muted)).wrap());
                                });
                            },
                            |ui| {
                                let tone = if mv.qty_delta >= 0.0 { PillTone::Ok } else { PillTone::Bad };
                                pill(ui, &format!("{:+.1} {}", mv.qty_delta, mv.unit), tone, p);
                            },
                        );
                    });
                }
            });
        }
    }
}

fn row_box(ui: &mut Ui, p: &Palette, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(p.surface_elev)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        });
    ui.add_space(6.0);
}
