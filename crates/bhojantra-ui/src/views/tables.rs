//! Service Tables (with 6-digit Seating PIN + Branded QR + Active Toggle),
//! Guest Rooms & Reservations (slots, booking sources, statuses, create booking),
//! Pickup Points, and QR Security Events log.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_danger, btn_primary, btn_secondary, chip_tab, glass_card, modal_backdrop, pill,
    qr_matrix_preview, responsive_row, section_header, PillTone,
};
use egui::{Align, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use bhojantra_core::math::format_money;
use bhojantra_core::{AppState, ToastKind};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let avail = ui.available_width();
    responsive_row(
        ui,
        780.0,
        420.0,
        |ui| {
            section_header(
                ui,
                "Tables, Rooms & Pickup",
                "Seating PINs, branded QR tokens, guest rooms/slots/sources, pickup points & security log.",
                p,
            );
        },
        |ui| {
            for (idx, lbl) in [(3, "QR Log"), (2, "Pickup Points"), (1, "Guest Rooms"), (0, "Dining Tables")] {
                if idx == 0 && !state.settings.capabilities.tables_floor_plan_enabled { continue; }
                if idx == 1 && !state.settings.capabilities.guest_rooms_enabled { continue; }
                if idx == 2 && !state.settings.capabilities.pickup_points_enabled { continue; }
                if chip_tab(ui, lbl, state.tables_tab == idx, p).clicked() {
                    state.tables_tab = idx;
                }
            }
        },
    );

    ui.add_space(12.0);
    match state.tables_tab {
        0 => {
            let cols = if avail >= 1060.0 { 4 } else if avail >= 680.0 { 2 } else { 1 };
            let gap = 12.0;
            let cw = ((avail - gap * (cols - 1) as f32) / cols as f32).max(200.0);
            let mut open_action = None;
            let mut close_action = None;
            let visible: Vec<_> = state.tables.iter().filter(|t| state.outlet_matches(&t.outlet_id)).cloned().collect();
            for row in visible.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for tbl in row {
                        let pulse = if tbl.locked || tbl.seating_pin.is_some() {
                            crate::motion::pulse_phase(ui.ctx(), if tbl.locked { 1.3 } else { 2.6 }, crate::motion::is_reduced_motion(ui.ctx()))
                        } else {
                            0.0
                        };
                        let border = if tbl.locked {
                            Stroke::new(1.5 + pulse * 0.9, p.bad.gamma_multiply(0.72 + 0.28 * pulse))
                        } else if tbl.seating_pin.is_some() {
                            Stroke::new(1.2 + pulse * 0.5, p.ok.gamma_multiply(0.55 + 0.35 * pulse))
                        } else {
                            Stroke::new(1.0, p.line)
                        };
                        Frame::new().fill(p.surface).stroke(border).corner_radius(CornerRadius::same(R_MD)).inner_margin(Margin::same(14)).show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(cw - 28.0);
                                ui.set_min_height(176.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&tbl.title).size(15.5).strong().color(p.ink));
                                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                        if tbl.locked { pill(ui, "LOCKED", PillTone::Bad, p); }
                                        else if tbl.seating_pin.is_some() { pill(ui, "OPEN", PillTone::Ok, p); }
                                        else { pill(ui, "Closed", PillTone::Neutral, p); }
                                    });
                                });
                                ui.label(RichText::new(format!("{} seats · {}", tbl.seats, tbl.qr_token)).size(12.2).color(p.muted));
                                ui.add_space(10.0);
                                if let Some(pin) = &tbl.seating_pin {
                                    ui.label(RichText::new(pin).font(egui::FontId::monospace(24.0)).strong().color(p.coral_ink));
                                    ui.label(RichText::new("Active seating PIN").size(12.2).color(p.muted));
                                } else {
                                    ui.label(RichText::new("No active PIN").size(15.0).color(p.muted));
                                    ui.label(RichText::new("Open table to issue code").size(12.2).color(p.muted));
                                }
                                ui.add_space(10.0);
                                ui.with_layout(egui::Layout::bottom_up(Align::Min), |ui| {
                                    ui.horizontal(|ui| {
                                        let label = if tbl.seating_pin.is_some() { "Table Code" } else { "Open Table" };
                                        if btn_primary(ui, label, p, 32.0).clicked() { open_action = Some((tbl.id, false)); }
                                        if tbl.seating_pin.is_some() && btn_secondary(ui, "Close", p, 32.0).clicked() { close_action = Some(tbl.id); }
                                    });
                                });
                            });
                        });
                    }
                });
                ui.add_space(10.0);
            }
            if let Some((tid, regen)) = open_action { state.open_or_regenerate_table(tid, regen); }
            if let Some(tid) = close_action { state.close_table(tid); }

            ui.add_space(6.0);
            // Phase 3 Floor Cluster Merge & Pre-Billing Checklist strip
            glass_card(ui, p, |ui| {
                let mut merged: bool = ui.ctx().data(|d| d.get_temp(egui::Id::unique("floor_cluster_merged")).unwrap_or(false));
                let mut cl: bhojantra_core::ops_phase3::PreBillingChecklist =
                    ui.ctx().data(|d| d.get_temp(egui::Id::unique("floor_prebill_cl")).unwrap_or_default());
                responsive_row(
                    ui,
                    580.0,
                    160.0,
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Floor Clusters & Pre-Billing Gate").size(14.0).strong().color(p.ink));
                            if merged {
                                pill(ui, "Cluster C1 Merged (T1+T2)", PillTone::Info, p);
                                if btn_secondary(ui, "Unmerge C1", p, 28.0).clicked() {
                                    merged = false;
                                    state.push_toast(ToastKind::Info, "Cluster C1 unmerged");
                                }
                            } else if btn_secondary(ui, "Merge T1+T2", p, 28.0).clicked() {
                                merged = true;
                                state.push_toast(ToastKind::Success, "Cluster C1 merged for combined seating");
                            }
                        });
                    },
                    |ui| {
                        let tone = if cl.is_ready() { PillTone::Ok } else { PillTone::Warn };
                        let txt = if cl.is_ready() { "Bill Gate: READY".to_owned() } else { format!("{} checks left", cl.missing().len()) };
                        pill(ui, &txt, tone, p);
                    },
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut cl.items_confirmed, "KOT served");
                    ui.checkbox(&mut cl.discounts_approved, "Discounts approved");
                    ui.checkbox(&mut cl.complimentary_logged, "Comp logged");
                    ui.checkbox(&mut cl.tax_mode_checked, "GST mode verified");
                    ui.checkbox(&mut cl.table_cleared, "Table reviewed");
                });
                ui.ctx().data_mut(|d| {
                    d.insert_temp(egui::Id::unique("floor_cluster_merged"), merged);
                    d.insert_temp(egui::Id::unique("floor_prebill_cl"), cl);
                });
            });
        }
        1 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("New Guest Room Reservation").size(15.5).strong().color(p.ink));
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut state.draft_res_guest).hint_text("Guest name...").desired_width(150.0));
                    ui.add(egui::TextEdit::singleline(&mut state.draft_res_phone).hint_text("Phone...").desired_width(130.0));
                    egui::ComboBox::from_id_salt("res_room_pick")
                        .selected_text(state.guest_rooms.get(state.draft_res_room_idx).map(|r| r.name.as_str()).unwrap_or("Room"))
                        .show_ui(ui, |ui| {
                            for (i, rm) in state.guest_rooms.iter().enumerate() {
                                ui.selectable_value(&mut state.draft_res_room_idx, i, &rm.name);
                            }
                        });
                    egui::ComboBox::from_id_salt("res_src_pick")
                        .selected_text(state.booking_sources.get(state.draft_res_source_idx).map(|s| s.title.as_str()).unwrap_or("Source"))
                        .show_ui(ui, |ui| {
                            for (i, src) in state.booking_sources.iter().enumerate() {
                                ui.selectable_value(&mut state.draft_res_source_idx, i, &src.title);
                            }
                        });
                    if btn_primary(ui, "+ Book Room", p, 32.0).clicked() {
                        state.add_room_reservation();
                    }
                });
            });
            ui.add_space(10.0);
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Reservations").size(15.5).strong().color(p.ink));
                ui.add_space(6.0);
                for r in &mut state.reservations {
                    Frame::new().fill(p.surface_elev).stroke(Stroke::new(1.0, p.line)).corner_radius(CornerRadius::same(R_MD)).inner_margin(Margin::same(12)).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        responsive_row(
                            ui,
                            560.0,
                            270.0,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {} ({})", r.room_name, r.guest_name, r.source)).strong().color(p.ink)).wrap());
                                    ui.add(egui::Label::new(RichText::new(format!("{} · Slot {} · {} · Deposit {}", r.tracking, r.slot_label, r.guest_phone, format_money(r.deposit, &state.settings))).size(12.5).color(p.muted)).wrap());
                                });
                            },
                            |ui| {
                                pill(ui, if r.checked_in { "Checked In" } else { &r.status }, if r.checked_in { PillTone::Ok } else { PillTone::Info }, p);
                                ui.label(RichText::new(format!("Bal {}", format_money(r.balance, &state.settings))).strong().color(p.coral_ink));
                                if !r.checked_in && btn_primary(ui, "Check In", p, 28.0).clicked() {
                                    r.checked_in = true;
                                    r.status = "Checked In".into();
                                }
                            },
                        );
                    });
                    ui.add_space(6.0);
                }
            });
            ui.add_space(10.0);
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Rooms, Slots & Booking Sources").size(14.5).strong().color(p.ink));
                ui.add_space(6.0);
                for rm in &state.guest_rooms {
                    ui.label(RichText::new(format!("• {} ({}, {} guests, {}/slot) — Slots: {}", rm.name, rm.room_type, rm.capacity, format_money(rm.rate_per_slot, &state.settings), rm.slots.join(", "))).size(12.0).color(p.muted));
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for s in &state.booking_sources {
                        pill(ui, &format!("{} ({:.0}%)", s.title, s.commission_pct), PillTone::Neutral, p);
                    }
                });
            });
        }
        2 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Pickup Points").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for pp in &mut state.pickup_points {
                    Frame::new().fill(p.surface_elev).stroke(Stroke::new(1.0, p.line)).corner_radius(CornerRadius::same(R_MD)).inner_margin(Margin::same(12)).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        responsive_row(
                            ui,
                            420.0,
                            100.0,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(format!("{} ({})", pp.name, pp.outlet_id)).strong().color(p.ink)).wrap());
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {}", pp.address, pp.phone)).size(12.5).color(p.muted)).wrap());
                                });
                            },
                            |ui| {
                                ui.checkbox(&mut pp.active, "Active");
                            },
                        );
                    });
                    ui.add_space(6.0);
                }
            });
        }
        _ => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("QR & Seating PIN Security Events").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for ev in &state.qr_events {
                    Frame::new().fill(p.surface_elev).stroke(Stroke::new(1.0, p.line)).corner_radius(CornerRadius::same(R_MD)).inner_margin(Margin::same(10)).show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        responsive_row(
                            ui,
                            460.0,
                            160.0,
                            |ui| {
                                ui.add(egui::Label::new(RichText::new(format!("{} — {}", ev.target, ev.event)).strong().color(p.ink)).wrap());
                            },
                            |ui| {
                                pill(ui, &format!("{} · {}", ev.actor, ev.time), PillTone::Info, p);
                            },
                        );
                    });
                    ui.add_space(6.0);
                }
            });
        }
    }

    if state.show_table_pin_modal {
        if let Some(tid) = state.selected_table_id {
            if let Some(tbl) = state.tables.iter().find(|t| t.id == tid).cloned() {
                let mut regen = false;
                let mut close_tbl = false;
                modal_backdrop(ui.ctx(), "table_pin_modal", 420.0, p, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(format!("{} · Digital Menu QR & PIN", tbl.title)).size(18.0).strong().color(p.ink));
                        ui.label(RichText::new(format!("Token: {}", tbl.qr_token)).font(egui::FontId::monospace(12.0)).color(p.muted));
                        ui.add_space(10.0);
                        qr_matrix_preview(ui, &format!("{}-{}", tbl.qr_token, tbl.seating_pin.as_deref().unwrap_or("closed")), 164.0);
                        ui.add_space(10.0);
                        if let Some(pin) = &tbl.seating_pin {
                            ui.label(RichText::new(pin).font(egui::FontId::monospace(34.0)).strong().color(p.coral_ink));
                            ui.label(RichText::new(format!("TTL: {}h · Email OTP: {}", state.settings.seating_pin_max_hours, if state.settings.digital_menu_verify_email { "Required" } else { "Off" })).size(12.2).color(p.muted));
                        }
                    });
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if btn_primary(ui, "Regenerate", p, 36.0).clicked() { regen = true; }
                        if btn_danger(ui, "Close Table", p, 36.0).clicked() { close_tbl = true; }
                        if btn_secondary(ui, "Print Slip", p, 36.0).clicked() {
                            state.push_toast(ToastKind::Success, format!("{} QR slip queued", tbl.title));
                        }
                        if btn_secondary(ui, "Done", p, 36.0).clicked() { state.show_table_pin_modal = false; }
                    });
                });
                if regen { state.open_or_regenerate_table(tid, true); }
                if close_tbl { state.close_table(tid); }
            }
        }
    }
}
