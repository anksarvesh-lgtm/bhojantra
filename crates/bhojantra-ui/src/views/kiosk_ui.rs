//! Settings → Kiosk Lockdown panel implementing all 14 `SafeExamBrowser.Lockdown`
//! policies, backup/auto-restore recovery, display & forbidden-process monitoring,
//! Supervisor Exit PIN protection, and live native OS hook bindings (Win32 / macOS / Android).

use crate::kiosk_bridge::{
    apply_kiosk_lockdown, probe_kiosk_status, release_viewport_lockdown, restore_kiosk_lockdown,
};
use crate::theme::{Palette, R_MD};
use crate::widgets::{btn_danger, btn_primary, btn_secondary, glass_card, pill, PillTone};
use bhojantra_core::kiosk_lockdown::KioskFeatureKind;
use bhojantra_core::{AppState, ToastKind};
use egui::{CornerRadius, Frame, Margin, RichText, Stroke, Ui};

fn sync_forbidden_csv(state: &mut AppState) {
    state.kiosk_cfg.forbidden_processes = state
        .kiosk_forbidden_csv
        .split(',')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
}

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let locked = state.kiosk_cfg.active;

    glass_card(ui, p, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Kiosk Lockdown (SEB-Exact 14-Policy Engine)")
                    .size(16.5)
                    .strong()
                    .color(p.ink),
            );
            pill(
                ui,
                if locked { "LOCKED DOWN" } else { "UNLOCKED" },
                if locked { PillTone::Bad } else { PillTone::Ok },
                p,
            );
            pill(
                ui,
                if state.kiosk_status.hook_bound { "OS Hook Bound" } else { "Window Guard" },
                if state.kiosk_status.hook_bound { PillTone::Ok } else { PillTone::Warn },
                p,
            );
            pill(
                ui,
                &format!("Displays: {}", state.kiosk_status.display_count.max(1)),
                if state.kiosk_cfg.require_single_display && state.kiosk_status.display_count > 1 {
                    PillTone::Bad
                } else {
                    PillTone::Info
                },
                p,
            );
            if state.kiosk_status.backup_present {
                pill(ui, "Backup Saved", PillTone::Ok, p);
            }
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "Mirrors SafeExamBrowser.Lockdown (MPL-2.0 reference in native/adapters/seb-lockdown/): atomic backup before applying OS policies, automatic restore on unlock/exit/crash recovery, display & forbidden-app monitoring, and Supervisor Exit PIN gate. Default Exit PIN: 2580.",
            )
            .size(12.0)
            .color(p.muted),
        );
        ui.add_space(10.0);

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Supervisor Exit PIN:").size(12.2).color(p.muted));
            ui.add(
                egui::TextEdit::singleline(&mut state.kiosk_pin_input)
                    .password(true)
                    .hint_text("2580")
                    .desired_width(110.0),
            );
            if !locked {
                if btn_primary(ui, "Enable Kiosk Lockdown", p, 36.0).clicked() {
                    sync_forbidden_csv(state);
                    match apply_kiosk_lockdown(&state.kiosk_cfg) {
                        Ok(st) => {
                            state.kiosk_cfg.active = true;
                            state.kiosk_status = st;
                            state.kiosk_pin_input.clear();
                            state.log_event("KIOSK_LOCK_ON", "Desktop", &format!("applied={}", state.kiosk_status.applied_items));
                            state.push_toast(ToastKind::Warning, "Kiosk Lockdown ENABLED — Exit PIN required to unlock");
                        }
                        Err(e) => {
                            state.kiosk_status.last_message = e.clone();
                            state.push_toast(ToastKind::Error, format!("Lockdown failed: {e}"));
                        }
                    }
                }
            } else if btn_danger(ui, "Unlock & Restore OS", p, 36.0).clicked() {
                if state.kiosk_cfg.verify_exit_pin(&state.kiosk_pin_input) {
                    match restore_kiosk_lockdown(&state.kiosk_cfg) {
                        Ok(st) => {
                            state.kiosk_cfg.active = false;
                            state.kiosk_status = st;
                            state.kiosk_pin_input.clear();
                            release_viewport_lockdown(ui.ctx());
                            state.log_event("KIOSK_LOCK_OFF", "Desktop", "Supervisor PIN verified & OS restored");
                            state.push_toast(ToastKind::Success, "Kiosk unlocked & OS policies restored");
                        }
                        Err(e) => {
                            state.push_toast(ToastKind::Error, format!("Restore failed: {e}"));
                        }
                    }
                } else {
                    state.log_event("KIOSK_PIN_FAIL", "Desktop", "Invalid exit PIN attempt");
                    state.push_toast(ToastKind::Error, "Invalid Supervisor Exit PIN");
                }
            }
            if btn_secondary(ui, "Refresh Audit", p, 34.0).clicked() {
                sync_forbidden_csv(state);
                state.kiosk_status = probe_kiosk_status(&state.kiosk_cfg);
                state.push_toast(ToastKind::Info, "Refreshed display & process audit");
            }
            if btn_secondary(ui, "Force Auto-Restore Backup", p, 34.0).clicked() {
                if locked && !state.kiosk_cfg.verify_exit_pin(&state.kiosk_pin_input) {
                    state.push_toast(ToastKind::Error, "Enter Supervisor Exit PIN first");
                } else if let Ok(st) = restore_kiosk_lockdown(&state.kiosk_cfg) {
                    state.kiosk_cfg.active = false;
                    state.kiosk_status = st;
                    release_viewport_lockdown(ui.ctx());
                    state.push_toast(ToastKind::Success, "Backup auto-restore executed");
                }
            }
        });

        ui.add_space(6.0);
        if !state.kiosk_status.last_message.is_empty() {
            ui.label(
                RichText::new(format!(
                    "Status ({}): {} · Applied: {} · Skipped/Admin-only: {}",
                    state.kiosk_status.platform,
                    state.kiosk_status.last_message,
                    state.kiosk_status.applied_items,
                    state.kiosk_status.failed_items
                ))
                .size(12.0)
                .color(p.ink),
            );
        }

        if !state.kiosk_status.running_forbidden.is_empty() {
            ui.add_space(6.0);
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.bad))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        pill(ui, "FORBIDDEN RUNNING", PillTone::Bad, p);
                        ui.label(
                            RichText::new(state.kiosk_status.running_forbidden.join(", "))
                                .size(12.2)
                                .color(p.ink),
                        );
                    });
                });
        }
    });

    ui.add_space(10.0);
    glass_card(ui, p, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new("Window, Display & Forbidden Process Guards").size(15.0).strong().color(p.ink));
        ui.add_space(6.0);
        ui.checkbox(&mut state.kiosk_cfg.fullscreen_always_on_top, "Fullscreen + Always-on-Top + block close/Alt+F4/Cmd+Q");
        ui.checkbox(&mut state.kiosk_cfg.block_screen_capture, "Block screenshots / screen sharing (DisplayAffinity / NSWindow.sharingType / FLAG_SECURE)");
        ui.checkbox(&mut state.kiosk_cfg.require_single_display, "Flag multiple monitors (SEB DisplayMonitor check)");
        ui.checkbox(&mut state.kiosk_cfg.auto_restore_on_exit, "Auto-Restore backup snapshot on clean exit or crash restart");
        ui.add_space(6.0);
        ui.label(RichText::new("Forbidden Processes (comma-separated, read-only audit):").size(12.0).color(p.muted));
        ui.add(egui::TextEdit::singleline(&mut state.kiosk_forbidden_csv).desired_width(f32::INFINITY));
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Change Exit PIN (4–12 digits):").size(12.0).color(p.muted));
            ui.add(
                egui::TextEdit::singleline(&mut state.kiosk_new_pin_input)
                    .password(true)
                    .desired_width(110.0),
            );
            if btn_secondary(ui, "Update PIN", p, 30.0).clicked() {
                if locked && !state.kiosk_cfg.verify_exit_pin(&state.kiosk_pin_input) {
                    state.push_toast(ToastKind::Error, "Enter current Exit PIN above first");
                } else {
                    let np = state.kiosk_new_pin_input.clone();
                    match state.kiosk_cfg.set_exit_pin(&np) {
                        Ok(()) => {
                            state.kiosk_new_pin_input.clear();
                            state.push_toast(ToastKind::Success, "Supervisor Exit PIN updated (SHA-256 stored)");
                        }
                        Err(e) => state.push_toast(ToastKind::Error, e),
                    }
                }
            }
        });
    });

    ui.add_space(10.0);
    glass_card(ui, p, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("SEB 14 Lockdown Policies (HKCU / HKLM / Service)").size(15.0).strong().color(p.ink));
            pill(
                ui,
                &format!("{} / 14 Enabled", state.kiosk_cfg.disabled_features.len()),
                PillTone::Info,
                p,
            );
        });
        ui.add_space(6.0);
        for feat in KioskFeatureKind::ALL {
            let mut on = state.kiosk_cfg.is_feature_disabled(feat);
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        if ui.checkbox(&mut on, RichText::new(feat.label()).strong().size(12.6)).changed() {
                            state.kiosk_cfg.set_feature_disabled(feat, on);
                        }
                        pill(ui, feat.scope_label(), PillTone::Neutral, p);
                        ui.label(
                            RichText::new(feat.spec_hint())
                                .font(egui::FontId::monospace(10.5))
                                .color(p.muted),
                        );
                    });
                });
            ui.add_space(4.0);
        }
    });
}
