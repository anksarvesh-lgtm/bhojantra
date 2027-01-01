//! Franchise Management: Partners, Agreements (with expiry alerts), Leads & Royalties.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_primary, chip_tab, glass_card, kpi_card, pill, responsive_row, section_header, PillTone,
};
use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use bhojantra_core::math::format_money;
use bhojantra_core::{AppState, ToastKind};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let avail = ui.available_width();
    responsive_row(
        ui,
        620.0,
        210.0,
        |ui| {
            section_header(
                ui,
                "Franchise & Royalties",
                "Partner directory, agreements with expiry warnings, leads pipeline & royalty runs.",
                p,
            );
        },
        |ui| {
            if btn_primary(ui, "+ Generate Royalty Run", p, 34.0).clicked() {
                state.generate_royalty_run();
            }
        },
    );

    ui.add_space(10.0);
    let cols = if avail >= 980.0 { 4 } else if avail >= 520.0 { 2 } else { 1 };
    let gap = 12.0;
    let cw = ((avail - gap * (cols - 1) as f32) / cols as f32).max(170.0);
    let exp = state.franchise_agreements.iter().filter(|a| a.days_until_expiry <= 60).count();
    let due: f64 = state.royalty_runs.iter().filter(|r| !r.settled).map(|r| r.royalty_due).sum();
    for row in [
        ("Partners", state.franchise_partners.len().to_string(), "Active franchisees", PillTone::Info),
        ("Expiring Agreements", exp.to_string(), "< 60 days", if exp > 0 { PillTone::Warn } else { PillTone::Ok }),
        ("Open Leads", state.franchise_leads.len().to_string(), "Pipeline", PillTone::Neutral),
        ("Royalties Due", format_money(due, &state.settings), "Unsettled runs", PillTone::Bad),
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
    ui.horizontal_wrapped(|ui| {
        for (idx, lbl) in [(0, "Royalties"), (1, "Agreements"), (2, "Partners"), (3, "Leads")] {
            if chip_tab(ui, lbl, state.franchise_tab == idx, p).clicked() {
                state.franchise_tab = idx;
            }
        }
    });
    ui.add_space(10.0);

    glass_card(ui, p, |ui| match state.franchise_tab {
        0 => {
            ui.label(RichText::new("Royalty Settlement Runs").size(15.5).strong().color(p.ink));
            ui.add_space(8.0);
            let mut msg = None;
            for r in &mut state.royalty_runs {
                row_card(ui, p, |ui| {
                    responsive_row(
                        ui,
                        540.0,
                        250.0,
                        |ui| {
                            ui.vertical(|ui| {
                                ui.add(egui::Label::new(RichText::new(format!("{} · {} ({})", r.period, r.partner_name, r.outlet_code)).strong().color(p.ink)).wrap());
                                ui.add(egui::Label::new(RichText::new(format!("Gross {} × {:.1}%", format_money(r.gross_sales, &state.settings), r.royalty_pct)).size(12.5).color(p.muted)).wrap());
                            });
                        },
                        |ui| {
                            pill(ui, if r.settled { "Settled" } else { "Due" }, if r.settled { PillTone::Ok } else { PillTone::Warn }, p);
                            ui.label(RichText::new(format_money(r.royalty_due, &state.settings)).strong().color(p.coral_ink));
                            if !r.settled && btn_primary(ui, "Mark Paid", p, 28.0).clicked() {
                                r.settled = true;
                                msg = Some(format!("Royalty {} settled", r.outlet_code));
                            }
                        },
                    );
                });
            }
            if let Some(m) = msg { state.push_toast(ToastKind::Success, m); }
        }
        1 => {
            ui.label(RichText::new("Franchise Agreements").size(15.5).strong().color(p.ink));
            ui.add_space(8.0);
            for a in &state.franchise_agreements {
                let soon = a.days_until_expiry <= 60;
                row_card(ui, p, |ui| {
                    responsive_row(
                        ui,
                        420.0,
                        110.0,
                        |ui| {
                            ui.vertical(|ui| {
                                ui.add(egui::Label::new(RichText::new(format!("{} ({})", a.partner_name, a.outlet_code)).strong().color(p.ink)).wrap());
                                ui.add(egui::Label::new(RichText::new(format!("{} → {} · Royalty {:.1}%", a.start_date, a.end_date, a.royalty_pct)).size(12.5).color(p.muted)).wrap());
                            });
                        },
                        |ui| {
                            pill(ui, &format!("{}d left", a.days_until_expiry), if soon { PillTone::Warn } else { PillTone::Ok }, p);
                        },
                    );
                });
            }
        }
        2 => {
            ui.label(RichText::new("Franchise Partners").size(15.5).strong().color(p.ink));
            ui.add_space(8.0);
            for fp in &state.franchise_partners {
                row_card(ui, p, |ui| {
                    responsive_row(
                        ui,
                        420.0,
                        110.0,
                        |ui| {
                            ui.vertical(|ui| {
                                ui.add(egui::Label::new(RichText::new(format!("{} · {}", fp.company, fp.name)).strong().color(p.ink)).wrap());
                                ui.add(egui::Label::new(RichText::new(format!("{} · {} · {}", fp.city, fp.phone, fp.email)).size(12.5).color(p.muted)).wrap());
                            });
                        },
                        |ui| {
                            pill(ui, &format!("{} outlet(s)", fp.outlets_count), PillTone::Info, p);
                        },
                    );
                });
            }
        }
        _ => {
            ui.label(RichText::new("Expansion Leads").size(15.5).strong().color(p.ink));
            ui.add_space(8.0);
            for ld in &state.franchise_leads {
                row_card(ui, p, |ui| {
                    responsive_row(
                        ui,
                        420.0,
                        110.0,
                        |ui| {
                            ui.vertical(|ui| {
                                ui.add(egui::Label::new(RichText::new(format!("{} · {}", ld.applicant, ld.city)).strong().color(p.ink)).wrap());
                                ui.add(egui::Label::new(RichText::new(format!("Budget {} · {}", ld.budget, ld.phone)).size(12.5).color(p.muted)).wrap());
                            });
                        },
                        |ui| {
                            pill(ui, &ld.stage, PillTone::Info, p);
                        },
                    );
                });
            }
        }
    });
}

fn row_card(ui: &mut Ui, p: &Palette, body: impl FnOnce(&mut Ui)) {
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
