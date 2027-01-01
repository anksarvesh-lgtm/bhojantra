//! Sign-in screen (Email/Password, Employee PIN, 2FA verification) and
//! Inactivity Screen Lock overlay.

use crate::theme::{Palette, R_LG, R_XL};
use crate::widgets::{
    brand_mark, btn_primary, btn_secondary, chip_tab, modal_backdrop, paint_ambient_backdrop, pill,
    PillTone,
};
use egui::{CornerRadius, Frame, Margin, RichText, Shadow, Stroke};
use bhojantra_core::state::AuthTab;
use bhojantra_core::{AppState, Role};

pub fn render_auth_screen(ui: &mut egui::Ui, state: &mut AppState, p: &Palette) {
    let ctx = ui.ctx().clone();
    egui::CentralPanel::default()
        .frame(Frame::new())
        .show(ui, |ui| {
            paint_ambient_backdrop(ui.painter(), ui.max_rect(), p);

            let avail = ui.max_rect();
            let w = (avail.width() - 32.0).min(436.0).max(280.0);
            let top_pad = ((avail.height() - 520.0) * 0.45).max(24.0);
            let reduced = crate::motion::is_reduced_motion(&ctx);
            let (_prog, auth_y, auth_alpha) = crate::motion::view_transition(&ctx, "auth_card", "auth_mount", 0.34, reduced);
            let pulse = crate::motion::pulse_phase(&ctx, 2.8, reduced);

            ui.vertical_centered(|ui| {
                ui.add_space(top_pad + auth_y);
                ui.multiply_opacity(auth_alpha);
                let card = Frame::new()
                    .fill(p.glass_solid)
                    .stroke(Stroke::new(1.2, p.line_strong))
                    .corner_radius(CornerRadius::same(R_XL))
                    .inner_margin(Margin::same(28))
                    .shadow(Shadow { offset: [0, 20], blur: 48, spread: 0, color: p.shadow_soft })
                    .show(ui, |ui| {
                        ui.set_width(w - 56.0);
                        ui.vertical_centered(|ui| {
                            let logo_r = brand_mark(ui, 58.0, p);
                            if !reduced {
                                ui.painter().circle_stroke(
                                    logo_r.center(),
                                    31.0 + pulse * 4.5,
                                    Stroke::new(1.5, p.coral.gamma_multiply(0.32 * (1.0 - pulse * 0.7))),
                                );
                            }
                            ui.add_space(10.0);
                            ui.label(RichText::new(state.app_profile.display_name()).size(24.0).strong().color(p.brand_primary));
                            ui.label(
                                RichText::new(match state.app_profile {
                                    bhojantra_core::app_suite::AppProfile::ManagementDesktop => "Desktop login: Founder, Owner, Admin & Manager",
                                    bhojantra_core::app_suite::AppProfile::EmployeeDesktop => "Desktop login: Accountant & remaining staff",
                                    bhojantra_core::app_suite::AppProfile::FounderAdminMobile => "Mobile dashboard: Founder, Owner & Admin",
                                    bhojantra_core::app_suite::AppProfile::StaffDashboardMobile => "Mobile dashboard: Staff attendance & details",
                                    _ => bhojantra_core::brand::APP_WORKSPACE_SUBTITLE,
                                })
                                .size(12.5)
                                .color(p.muted),
                            );
                        });

                        ui.add_space(18.0);
                        ui.horizontal_wrapped(|ui| {
                            if chip_tab(ui, "Staff Sign In", state.auth_tab == AuthTab::StaffLogin, p).clicked() {
                                state.auth_tab = AuthTab::StaffLogin;
                                state.lock_error = None;
                            }
                            if chip_tab(ui, "Employee PIN", state.auth_tab == AuthTab::EmployeePin, p).clicked() {
                                state.auth_tab = AuthTab::EmployeePin;
                                state.lock_error = None;
                            }
                            if chip_tab(ui, "2FA Code", state.auth_tab == AuthTab::TwoFactor, p).clicked() {
                                state.auth_tab = AuthTab::TwoFactor;
                                state.lock_error = None;
                            }
                            if chip_tab(ui, "Invite", state.auth_tab == AuthTab::InviteSignup, p).clicked() {
                                state.auth_tab = AuthTab::InviteSignup;
                                state.lock_error = None;
                            }
                        });

                        ui.add_space(16.0);
                        match state.auth_tab {
                            AuthTab::StaffLogin => {
                                ui.label(RichText::new("Email or Login ID").size(12.0).color(p.muted));
                                ui.add(egui::TextEdit::singleline(&mut state.login_email).desired_width(f32::INFINITY).margin(Margin::symmetric(12, 10)));
                                ui.add_space(6.0);
                                ui.label(RichText::new("Password").size(12.0).color(p.muted));
                                ui.add(egui::TextEdit::singleline(&mut state.login_password).password(true).desired_width(f32::INFINITY).margin(Margin::symmetric(12, 10)));
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Preview Role:").size(12.0).color(p.muted));
                                    egui::ComboBox::from_id_salt("auth_role_pick")
                                        .selected_text(state.active_role.label())
                                        .show_ui(ui, |ui| {
                                            for role in Role::ALL {
                                                if ui.selectable_label(state.active_role == role, role.label()).clicked() {
                                                    state.active_role = role;
                                                }
                                            }
                                        });
                                });
                                ui.add_space(6.0);
                                if state.active_role.requires_2fa() {
                                    pill(ui, "Daily TOTP 2FA required for this role", PillTone::Info, p);
                                }
                            }
                            AuthTab::EmployeePin => {
                                ui.label(RichText::new("Employee ID").size(12.0).color(p.muted));
                                ui.add(egui::TextEdit::singleline(&mut state.login_emp_id).desired_width(f32::INFINITY).margin(Margin::symmetric(12, 10)));
                                ui.add_space(6.0);
                                ui.label(RichText::new("6-Digit PIN").size(12.0).color(p.muted));
                                ui.add(egui::TextEdit::singleline(&mut state.login_pin_code).password(true).desired_width(f32::INFINITY).margin(Margin::symmetric(12, 10)));
                                ui.add_space(4.0);
                                pill(ui, "5 wrong attempts lock account for 15 min", PillTone::Warn, p);
                            }
                            AuthTab::TwoFactor => {
                                ui.label(RichText::new("Enter 6-digit TOTP authenticator code (RFC 6238)").size(12.5).color(p.muted));
                                ui.add_space(6.0);
                                ui.add(
                                    egui::TextEdit::singleline(&mut state.totp_code)
                                        .font(egui::FontId::monospace(20.0))
                                        .hint_text("123456")
                                        .desired_width(f32::INFINITY)
                                        .margin(Margin::symmetric(14, 12)),
                                );
                            }
                            AuthTab::InviteSignup => {
                                ui.label(RichText::new("Single-use Staff Invite Code").size(12.0).color(p.muted));
                                ui.add(egui::TextEdit::singleline(&mut state.invite_code).hint_text("INV-2026-...").desired_width(f32::INFINITY).margin(Margin::symmetric(12, 10)));
                                ui.add_space(6.0);
                                ui.label(RichText::new("Full Name").size(12.0).color(p.muted));
                                ui.add(egui::TextEdit::singleline(&mut state.invite_name).desired_width(f32::INFINITY).margin(Margin::symmetric(12, 10)));
                                ui.add_space(4.0);
                                pill(ui, "Approval required from Founder / Owner / Admin", PillTone::Info, p);
                            }
                        }

                        if let Some(err) = &state.lock_error {
                            ui.add_space(8.0);
                            pill(ui, err, PillTone::Bad, p);
                        }

                        ui.add_space(16.0);
                        let cta = if state.auth_tab == AuthTab::TwoFactor { "Verify & Enter" } else { "Sign In" };
                        ui.vertical_centered_justified(|ui| {
                            if btn_primary(ui, cta, p, 44.0).clicked() {
                                state.sign_in_demo();
                            }
                        });
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if btn_secondary(ui, "Toggle Theme", p, 34.0).clicked() {
                                state.toggle_theme();
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new("Bearer Vault + Offline Queue").size(12.2).color(p.muted));
                            });
                        });
                        ui.add_space(10.0);
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(bhojantra_core::brand::COPYRIGHT_NOTICE).size(11.5).color(p.muted));
                            ui.label(RichText::new(format!("Help & Report: {}", bhojantra_core::brand::SUPPORT_EMAIL)).size(11.2).color(p.coral_ink));
                        });
                    });
                crate::motion::paint_glass_shimmer_edge(
                    &ctx,
                    ui.painter(),
                    card.response.rect,
                    R_XL as f32,
                    0.15,
                    p.is_dark,
                    reduced,
                );
            });
        });
    let _ = ctx;
}

/// Inactivity Lock Overlay keeps the session alive until a 6-digit PIN/TOTP unlocks it.
pub fn render_lock_overlay(ctx: &egui::Context, state: &mut AppState, p: &Palette) {
    modal_backdrop(ctx, "session_lock_modal", 380.0, p, |ui| {
        ui.vertical_centered(|ui| {
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.coral.gamma_multiply(0.5)))
                .corner_radius(CornerRadius::same(R_LG))
                .inner_margin(Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    ui.label(RichText::new("SESSION LOCKED").size(12.5).strong().color(p.coral_ink));
                });
            ui.add_space(12.0);
            ui.label(RichText::new(&state.user_name).size(20.0).strong().color(p.ink));
            ui.label(RichText::new("Enter any 6-digit TOTP / PIN code to resume.").size(12.5).color(p.muted));
        });
        ui.add_space(14.0);
        ui.add(
            egui::TextEdit::singleline(&mut state.lock_pin_input)
                .password(true)
                .font(egui::FontId::monospace(20.0))
                .hint_text("••••••")
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(14, 12)),
        );
        if let Some(err) = &state.lock_error {
            ui.add_space(8.0);
            pill(ui, err, PillTone::Bad, p);
        }
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if btn_primary(ui, "Unlock Session", p, 42.0).clicked() {
                state.unlock_screen();
            }
            if btn_secondary(ui, "Sign Out", p, 42.0).clicked() {
                state.screen_locked = false;
                state.authenticated = false;
            }
        });
    });
}
