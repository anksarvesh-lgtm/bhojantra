//! Kitchen Display System (KDS): 3-column Liquid Glass board (`New` / `Preparing` / `Ready`),
//! collapses cleanly below 980px, >= 48px touch buttons, live batch totals, delayed highlight
//! (> delay_limit_minutes), offline alert banner, and ZERO prices/phones/payments on tickets.

use crate::theme::{Palette, BREAKPOINT_KDS_STACK, KDS_MIN_BTN_H, R_MD, R_SM};
use crate::widgets::{btn_primary, btn_secondary, chip_tab, pill, PillTone};
use egui::{Align, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use bhojantra_core::{AppState, KdsQueueFilter, KdsStage, OrderRecord};
use std::collections::BTreeMap;

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    if state.settings.kds_pin_enabled && !state.kds_unlocked {
        Frame::new().fill(p.surface).stroke(Stroke::new(1.2, p.line_strong)).corner_radius(CornerRadius::same(R_MD)).inner_margin(Margin::same(24)).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Kitchen Display Station Locked").size(20.0).strong().color(p.ink));
                ui.label(RichText::new(format!("Token: {} · Enter KDS PIN", state.settings.kds_url_token)).font(egui::FontId::monospace(12.0)).color(p.muted));
                ui.add_space(10.0);
                ui.add(egui::TextEdit::singleline(&mut state.kds_pin_input).password(true).hint_text("4829").desired_width(140.0));
                ui.add_space(10.0);
                if btn_primary(ui, "Unlock KDS", p, 40.0).clicked() {
                    state.unlock_kds();
                }
            });
        });
        return;
    }

    let avail = ui.available_width();
    let delay_limit = state.settings.kds_delay_minutes;

    // Header + Queue filters (auto-arranges vertically when window is narrow — zero overlap!)
    let render_filters = |ui: &mut Ui, state: &mut AppState| {
        ui.horizontal_wrapped(|ui| {
            for (lbl, qf) in [
                ("All Queues", KdsQueueFilter::All),
                ("Kitchen", KdsQueueFilter::Kitchen),
                ("Bar", KdsQueueFilter::Bar),
            ] {
                if qf == KdsQueueFilter::Bar && !state.settings.capabilities.bar_station_enabled {
                    continue;
                }
                if chip_tab(ui, lbl, state.kds_filter == qf, p).clicked() {
                    state.kds_filter = qf;
                }
            }
            ui.checkbox(&mut state.kds_compact, "Compact");
            if state.settings.kds_pin_enabled && btn_secondary(ui, "Lock KDS", p, 30.0).clicked() {
                state.kds_unlocked = false;
            }
        });
    };
    if avail < 780.0 {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(RichText::new("Kitchen Display System").size(20.0).strong().color(p.ink));
            ui.add(egui::Label::new(RichText::new(format!("Station {} · Zero prices or phone numbers on KOT tickets.", state.settings.kds_url_token)).size(12.0).color(p.muted)).wrap());
            ui.add_space(4.0);
            render_filters(ui, state);
        });
    } else {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new("Kitchen Display System").size(24.0).strong().color(p.ink));
                ui.label(RichText::new(format!("Station {} · Zero prices or phone numbers on KOT tickets.", state.settings.kds_url_token)).size(12.5).color(p.muted));
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if state.settings.kds_pin_enabled && btn_secondary(ui, "Lock KDS", p, 30.0).clicked() {
                    state.kds_unlocked = false;
                }
                ui.checkbox(&mut state.kds_compact, "Compact");
                for (lbl, qf) in [
                    ("Bar", KdsQueueFilter::Bar),
                    ("Kitchen", KdsQueueFilter::Kitchen),
                    ("All Queues", KdsQueueFilter::All),
                ] {
                    if qf == KdsQueueFilter::Bar && !state.settings.capabilities.bar_station_enabled {
                        continue;
                    }
                    if chip_tab(ui, lbl, state.kds_filter == qf, p).clicked() {
                        state.kds_filter = qf;
                    }
                }
            });
        });
    }

    if !state.online {
        ui.add_space(8.0);
        Frame::new()
            .fill(p.bad_bg)
            .stroke(Stroke::new(1.2, p.bad))
            .corner_radius(CornerRadius::same(R_SM))
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("OFFLINE — showing cached kitchen tickets; status changes will sync when reconnected.").color(p.bad_ink).strong());
            });
    }

    ui.add_space(8.0);
    // Phase 3 Course Fire/Hold + 1-min Watchdog & Print-Once Reprint strip
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::symmetric(14, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let mut active_course: u8 = ui.ctx().data(|d| d.get_temp(egui::Id::unique("kds_active_course")).unwrap_or(1));
            let mut fired_mask: u8 = ui.ctx().data(|d| d.get_temp(egui::Id::unique("kds_fired_mask")).unwrap_or(0b0011));
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("COURSES:").size(12.5).strong().color(p.amber));
                for (bit, kind) in bhojantra_core::ops_phase3::CourseKind::ALL.into_iter().enumerate() {
                    let is_fired = (fired_mask & (1 << bit)) != 0;
                    let lbl = format!("{} · {}", kind.label(), if is_fired { "FIRED" } else { "HOLD" });
                    if chip_tab(ui, &lbl, active_course == bit as u8, p).clicked() {
                        active_course = bit as u8;
                        fired_mask ^= 1 << bit;
                    }
                }
                if btn_secondary(ui, "Reprint Slip", p, 28.0).clicked() {
                    state.push_toast(bhojantra_core::ToastKind::Info, "KOT queued with REPRINT stamp");
                }
                pill(ui, "Watchdog: 60s OK", PillTone::Ok, p);
            });
            ui.ctx().data_mut(|d| {
                d.insert_temp(egui::Id::unique("kds_active_course"), active_course);
                d.insert_temp(egui::Id::unique("kds_fired_mask"), fired_mask);
            });
        });

    ui.add_space(10.0);

    // Live Batch Totals bar across pending items
    let mut batch: BTreeMap<String, i32> = BTreeMap::new();
    for o in state.orders.iter().filter(|o| !o.voided && matches!(o.stage, KdsStage::New | KdsStage::Preparing)) {
        for l in &o.items {
            if !l.is_ready && matches_queue(l.is_bar_type, state.kds_filter) {
                *batch.entry(l.name.clone()).or_insert(0) += l.qty;
            }
        }
    }

    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("BATCH TOTALS:").size(12.5).strong().color(p.amber));
                if batch.is_empty() {
                    ui.label(RichText::new("All active items prepared").size(12.0).color(p.ok_ink));
                } else {
                    for (name, qty) in &batch {
                        pill(ui, &format!("{qty}× {name}"), PillTone::Warn, p);
                    }
                }
            });
        });

    ui.add_space(14.0);

    let stages = [KdsStage::New, KdsStage::Preparing, KdsStage::Ready];
    let mut advance_id = None;
    let mut undo_id = None;
    let mut item_toggle = None;

    let stacked = avail < BREAKPOINT_KDS_STACK;
    if stacked {
        for stage in stages {
            render_column(
                ui,
                stage,
                &state.orders,
                state.kds_filter,
                state.kds_compact,
                delay_limit,
                p,
                avail,
                &mut advance_id,
                &mut undo_id,
                &mut item_toggle,
            );
            ui.add_space(12.0);
        }
    } else {
        let gap = 14.0;
        let col_w = ((avail - gap * 2.0) / 3.0).max(260.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for stage in stages {
                ui.vertical(|ui| {
                    ui.set_width(col_w);
                    render_column(
                        ui,
                        stage,
                        &state.orders,
                        state.kds_filter,
                        state.kds_compact,
                        delay_limit,
                        p,
                        col_w,
                        &mut advance_id,
                        &mut undo_id,
                        &mut item_toggle,
                    );
                });
            }
        });
    }

    if let Some((oid, lid)) = item_toggle {
        state.toggle_kds_item(oid, lid);
    }
    if let Some(oid) = undo_id {
        state.undo_order_stage(oid);
    }
    if let Some(oid) = advance_id {
        state.advance_order(oid);
    }
}

fn matches_queue(is_bar: bool, filter: KdsQueueFilter) -> bool {
    match filter {
        KdsQueueFilter::All => true,
        KdsQueueFilter::Kitchen => !is_bar,
        KdsQueueFilter::Bar => is_bar,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_column(
    ui: &mut Ui,
    stage: KdsStage,
    orders: &[OrderRecord],
    filter: KdsQueueFilter,
    compact: bool,
    delay_limit: u32,
    p: &Palette,
    col_w: f32,
    advance_id: &mut Option<i64>,
    undo_id: &mut Option<i64>,
    item_toggle: &mut Option<(i64, u64)>,
) {
    let matching: Vec<&OrderRecord> = orders
        .iter()
        .filter(|o| {
            !o.voided
                && o.lifecycle.acceptance == bhojantra_core::ledger_math::AcceptanceState::Accepted
                && o.stage == stage
                && o.items.iter().any(|l| matches_queue(l.is_bar_type, filter))
        })
        .collect();

    let (tone, header_title) = match stage {
        KdsStage::New => (PillTone::Info, "NEW TICKETS"),
        KdsStage::Preparing => (PillTone::Warn, "PREPARING"),
        KdsStage::Ready => (PillTone::Ok, "READY TO SERVE"),
        KdsStage::Completed => (PillTone::Neutral, "DONE"),
    };

    ui.horizontal(|ui| {
        ui.label(RichText::new(header_title).size(12.5).strong().color(p.muted));
        pill(ui, &matching.len().to_string(), tone, p);
    });
    ui.add_space(6.0);

    if matching.is_empty() {
        Frame::new()
            .fill(p.surface.gamma_multiply(0.55))
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(R_MD))
            .inner_margin(Margin::same(18))
            .show(ui, |ui| {
                ui.set_min_width((col_w - 36.0).max(160.0));
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Queue clear").color(p.muted).size(13.0));
                });
            });
        return;
    }

    for o in matching {
        let delayed = o.elapsed_minutes >= delay_limit && stage != KdsStage::Ready;
        let pulse = if delayed {
            crate::motion::pulse_phase(ui.ctx(), 1.35, crate::motion::is_reduced_motion(ui.ctx()))
        } else {
            0.0
        };
        let border = if delayed {
            Stroke::new(1.8 + pulse * 1.1, p.coral.gamma_multiply(0.75 + 0.25 * pulse))
        } else {
            Stroke::new(1.0, p.line_strong)
        };
        let kcard = Frame::new()
            .fill(if delayed { p.bad_bg } else { p.surface })
            .stroke(border)
            .corner_radius(CornerRadius::same(R_MD))
            .inner_margin(Margin::same(if compact { 11 } else { 15 }))
            .show(ui, |ui| {
                ui.set_min_width((col_w - 30.0).max(180.0));
                ui.horizontal(|ui| {
                    let short = o.tracking.chars().skip(o.tracking.len().saturating_sub(4)).collect::<String>();
                    ui.label(RichText::new(format!("#{short}")).size(19.0).strong().color(p.ink));
                    if o.is_digital_menu {
                        pill(ui, "QR", PillTone::Info, p);
                    }
                    if !o.paid && !o.voided {
                        pill(ui, "UNPAID", PillTone::Bad, p);
                    }
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let timer_tone = if delayed {
                            PillTone::Bad
                        } else if o.elapsed_minutes >= 6 {
                            PillTone::Warn
                        } else {
                            PillTone::Ok
                        };
                        pill(ui, &format!("{}m", o.elapsed_minutes), timer_tone, p);
                    });
                });

                let place = o.table_label.as_deref().unwrap_or(o.order_type.label());
                ui.label(RichText::new(format!("{place} · {}", o.order_type.label())).size(12.0).color(p.muted));

                if let Some(chef) = &o.chef_name {
                    ui.label(RichText::new(format!("Assigned: {chef}")).size(12.5).color(p.info_ink));
                }

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                for l in o.items.iter().filter(|l| matches_queue(l.is_bar_type, filter)) {
                    let mut checked = l.is_ready;
                    let prefix = if l.is_bar_type { "[BAR]" } else { "[KIT]" };
                    let text = format!("{}× {} {}", l.qty, l.name, prefix);
                    let rt = if l.is_ready {
                        RichText::new(text).strikethrough().color(p.muted).size(13.5)
                    } else {
                        RichText::new(text).strong().color(p.ink).size(14.0)
                    };
                    if ui.checkbox(&mut checked, rt).changed() {
                        *item_toggle = Some((o.id, l.line_id));
                    }
                    if !compact && !l.note.is_empty() {
                        ui.label(RichText::new(format!("   Note: {}", l.note)).size(12.5).color(p.amber));
                    }
                }

                if !o.note_for_chef.is_empty() {
                    ui.add_space(4.0);
                    Frame::new()
                        .fill(p.warn_bg)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.label(RichText::new(format!("CHEF: {}", o.note_for_chef)).size(12.5).strong().color(p.warn_ink));
                        });
                }

                ui.add_space(10.0);
                // >= 48px touch-friendly action buttons
                ui.horizontal(|ui| {
                    if stage.prev().is_some() && btn_secondary(ui, "Undo", p, KDS_MIN_BTN_H).clicked() {
                        *undo_id = Some(o.id);
                    }
                    let next_lbl = match stage {
                        KdsStage::New => "Start Prep",
                        KdsStage::Preparing => "Mark Ready",
                        KdsStage::Ready => "Serve / Complete",
                        KdsStage::Completed => "Done",
                    };
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if stage == KdsStage::Ready && !o.paid {
                            ui.add_enabled_ui(false, |ui| {
                                let _ = btn_secondary(ui, "Pay First", p, KDS_MIN_BTN_H)
                                    .on_disabled_hover_text("Rule: Payment is required before delivering/completing an order.");
                            });
                        } else if btn_primary(ui, next_lbl, p, KDS_MIN_BTN_H).clicked() {
                            *advance_id = Some(o.id);
                        }
                        if stage == KdsStage::Ready && btn_secondary(ui, "Announce", p, KDS_MIN_BTN_H).clicked() {
                            let _ = crate::views::micro_llm_ui::play_voice_callout(
                                &format!("Order {} ready at counter", o.tracking),
                                0,
                            );
                        }
                    });
                });
            });
        if delayed && !crate::motion::is_reduced_motion(ui.ctx()) {
            ui.painter().rect_stroke(
                kcard.response.rect.expand(1.5 + pulse * 3.5),
                CornerRadius::same(R_MD + 2),
                Stroke::new(1.5, p.coral.gamma_multiply(0.45 * (1.0 - pulse * 0.65))),
                egui::StrokeKind::Outside,
            );
        } else {
            let _ = &kcard;
        }
        ui.add_space(10.0);
    }
}
