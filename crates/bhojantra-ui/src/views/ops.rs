//! Operations Hub: Central Approval Queue, Daily Ops Tasks & Templates,
//! Immutable Audit Log, Trusted Devices & Revoke, and Realtime Sync Feed.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_danger, btn_primary, btn_success, chip_tab, glass_card, pill, responsive_row,
    section_header, PillTone,
};
use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use bhojantra_core::{AppState, ApprovalStatus, StaffTask};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(
        ui,
        "Operations, Approvals & Audit",
        "Central void/expense/leave/onboarding approvals, task templates, audit log & devices.",
        p,
    );
    ui.add_space(10.0);

    // Phase 5 offline sync queue, trace headers & aggregator DLQ summary strip
    glass_card(ui, p, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Sync & Aggregator DLQ:").size(12.5).strong().color(p.ink));
            pill(ui, if state.online { "WAN Online" } else { "Offline Queue Active" }, if state.online { PillTone::Ok } else { PillTone::Warn }, p);
            pill(ui, "TMP-* Reconcile Ready", PillTone::Info, p);
            pill(ui, "X-Idempotency-Key · Trace OK", PillTone::Neutral, p);
            pill(ui, "DLQ: 0 Pending", PillTone::Ok, p);
        });
    });

    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        for (idx, lbl) in [(0, "Approvals"), (1, "Ops Tasks"), (2, "Audit Log"), (3, "Devices"), (4, "Realtime Feed")] {
            if chip_tab(ui, lbl, state.ops_tab == idx, p).clicked() {
                state.ops_tab = idx;
            }
        }
    });
    ui.add_space(10.0);

    match state.ops_tab {
        0 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Unified Approval Queue").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                let mut decide = None;
                for a in &state.approvals {
                    row_card(ui, p, |ui| {
                        responsive_row(
                            ui,
                            560.0,
                            240.0,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {} ({})", a.kind.label(), a.reference, a.requested_by)).strong().color(p.ink)).wrap());
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {} · {}", a.summary, a.outlet_id, a.time)).size(12.5).color(p.muted)).wrap());
                                });
                            },
                            |ui| {
                                pill(ui, a.status.label(), match a.status { ApprovalStatus::Approved => PillTone::Ok, ApprovalStatus::Pending => PillTone::Warn, _ => PillTone::Bad }, p);
                                if a.status == ApprovalStatus::Pending && state.active_role.can_approve_cash() {
                                    if btn_danger(ui, "Reject", p, 28.0).clicked() { decide = Some((a.id, false)); }
                                    if btn_success(ui, "Approve", p, 28.0).clicked() { decide = Some((a.id, true)); }
                                }
                            },
                        );
                    });
                }
                if let Some((id, ok)) = decide { state.decide_approval(id, ok); }
            });
        }
        1 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Daily Ops Tasks & Templates").size(15.5).strong().color(p.ink));
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut state.draft_task_title).hint_text("New task title...").desired_width(240.0));
                    ui.add(egui::TextEdit::singleline(&mut state.draft_task_due).desired_width(70.0));
                    if btn_primary(ui, "+ Add Task", p, 32.0).clicked() && !state.draft_task_title.trim().is_empty() {
                        state.next_id += 1;
                        let oid = state.active_outlet().map(|o| o.id.clone()).unwrap_or_else(|| "out-main".into());
                        state.tasks.insert(0, StaffTask {
                            id: state.next_id as i64,
                            outlet_id: oid,
                            title: state.draft_task_title.trim().to_owned(),
                            due: state.draft_task_due.clone(),
                            category: "Ops".into(),
                            assigned_role: "Manager".into(),
                            completed: false,
                        });
                        state.draft_task_title.clear();
                    }
                });
                ui.add_space(10.0);
                for t in &mut state.tasks {
                    row_card(ui, p, |ui| {
                        responsive_row(
                            ui,
                            460.0,
                            150.0,
                            |ui| {
                                ui.checkbox(&mut t.completed, RichText::new(&t.title).color(p.ink));
                            },
                            |ui| {
                                pill(ui, &format!("{} · {}", t.assigned_role, t.due), PillTone::Info, p);
                            },
                        );
                    });
                }
                ui.add_space(8.0);
                ui.label(RichText::new("Reusable Templates").size(13.5).strong().color(p.muted));
                for tmpl in &state.task_templates {
                    ui.label(RichText::new(format!("• [{}] {} ({} @ {})", tmpl.category, tmpl.title, tmpl.assigned_role, tmpl.due_hhmm)).size(12.0).color(p.muted));
                }
            });
        }
        2 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Immutable Activity & Audit Log").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for log in &state.audit_logs {
                    row_card(ui, p, |ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("{} · {} → {}", log.action, log.target, log.detail)).strong().color(p.ink));
                            ui.label(RichText::new(format!("{} [{}] · {} · {}", log.actor, log.role, log.outlet_id, log.time)).size(12.5).color(p.muted));
                        });
                    });
                }
            });
        }
        3 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Trusted Native Devices").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                let mut revoke_id = None;
                for d in &state.trusted_devices {
                    row_card(ui, p, |ui| {
                        responsive_row(
                            ui,
                            520.0,
                            180.0,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(RichText::new(format!("{} ({})", d.name, d.platform)).strong().color(p.ink)).wrap());
                                    ui.add(egui::Label::new(RichText::new(format!("{} · {} · Last seen {}", d.owner_name, d.outlet_id, d.last_seen)).size(12.5).color(p.muted)).wrap());
                                });
                            },
                            |ui| {
                                pill(ui, if d.revoked { "REVOKED" } else { "Active" }, if d.revoked { PillTone::Bad } else { PillTone::Ok }, p);
                                if !d.revoked && btn_danger(ui, "Revoke", p, 28.0).clicked() {
                                    revoke_id = Some(d.id.clone());
                                }
                            },
                        );
                    });
                }
                if let Some(id) = revoke_id { state.revoke_device(&id); }
            });
        }
        _ => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Realtime WebSocket Event Stream").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for ev in &state.realtime_events {
                    row_card(ui, p, |ui| {
                        responsive_row(
                            ui,
                            460.0,
                            100.0,
                            |ui| {
                                ui.add(egui::Label::new(RichText::new(format!("#{} [{}] {}", ev.seq, ev.topic, ev.payload)).font(egui::FontId::monospace(12.0)).color(p.ink)).wrap());
                            },
                            |ui| {
                                pill(ui, &ev.time, PillTone::Neutral, p);
                            },
                        );
                    });
                }
            });
        }
    }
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
