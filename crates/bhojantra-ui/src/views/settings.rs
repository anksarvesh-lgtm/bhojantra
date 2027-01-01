//! BHOJANTRA Settings & System Configuration tabs:
//! General + IST hours, Appearance, Tax/GST, Thermal Printing (`bhojantra-print`
//! + Queue), Digital Menu/KDS Token, Security/Roles/TOTP, Languages/RTL/`DEMO_MODE`,
//! and Backups/JSON Snapshot Restore.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_primary, btn_secondary, chip_tab, glass_card, pill, section_header, PillTone,
};
use egui::{Align, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use bhojantra_core::state::SettingsTab;
use bhojantra_core::{AppState, Role, ThemeMode, ToastKind};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(
        ui,
        "Settings & System",
        "Unified configuration and full opt-in / opt-out controls synced across Android, Windows, and macOS.",
        p,
    );
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        if btn_secondary(ui, "Launch Onboarding Wizard", p, 32.0).clicked() {
            state.open_onboarding_wizard();
        }
        let (on, total) = state.settings.capabilities.enabled_count();
        pill(ui, state.settings.capabilities.service_mode_label(), PillTone::Info, p);
        pill(ui, &format!("{on} / {total} Options ON"), PillTone::Ok, p);
    });
    ui.add_space(10.0);

    ui.horizontal_wrapped(|ui| {
        for tab in SettingsTab::ALL {
            if chip_tab(ui, tab.label(), state.settings_tab == tab, p).clicked() {
                state.settings_tab = tab;
            }
        }
    });

    ui.add_space(12.0);
    match state.settings_tab {
        SettingsTab::Modules => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Service Model & Quick Presets").size(16.0).strong().color(p.ink));
                ui.label(RichText::new("Select Dine-In, Takeaway, Both, or any preset, then pick the exact tools & features below.").size(12.0).color(p.muted));
                ui.add_space(8.0);
                crate::views::modules_ui::render_service_mode_presets(ui, state, p);
            });
            ui.add_space(10.0);
            crate::views::modules_ui::render_all_tools_selector(ui, state, p);
            ui.add_space(10.0);
            crate::views::modules_ui::render_full_matrix(ui, state, p);
        }
        SettingsTab::General => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new(format!("{} — Outlet Profile & Compliance", bhojantra_core::brand::OUTLET_APP_NAME)).size(16.0).strong().color(p.ink));
                ui.label(RichText::new(bhojantra_core::brand::APP_DISPLAY_BRAND).size(12.0).color(p.muted));
                ui.add_space(8.0);
                field_row(ui, "App / Brand Name", &mut state.settings.app_name);
                field_row(ui, "Street Address", &mut state.settings.address);
                field_row(ui, "Contact Phone", &mut state.settings.phone);
                field_row(ui, "GSTIN / Tax Registration", &mut state.settings.tax_id);
                field_row(ui, "FSSAI / Food Safety License", &mut state.settings.fssai_no);
                ui.add_space(6.0);
                let mut cap_changed = false;
                cap_changed |= ui.checkbox(&mut state.settings.capabilities.cashbooks_enabled, "Enable Cash Books / Shift Registers").changed();
                cap_changed |= ui.checkbox(&mut state.settings.capabilities.room_service_enabled, "Enable Guest Rooms & Room Service").changed();
                cap_changed |= ui.checkbox(&mut state.settings.capabilities.tips_enabled, "Enable Customer Tip Collection").changed();
                if cap_changed {
                    state.settings.capabilities.guest_rooms_enabled = state.settings.capabilities.room_service_enabled;
                    state.sync_capabilities_state();
                }
                ui.checkbox(&mut state.settings.demo_mode, "DEMO_MODE banner & sandbox sign-in");
                ui.add_space(8.0);
                if btn_primary(ui, "Save General Settings", p, 36.0).clicked() {
                    state.push_toast(ToastKind::Success, "General settings saved");
                }
            });
        }
        SettingsTab::Appearance => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Liquid Glass 3D Appearance").size(16.0).strong().color(p.ink));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if chip_tab(ui, "Dark Espresso", state.theme == ThemeMode::Dark, p).clicked() { state.theme = ThemeMode::Dark; }
                    if chip_tab(ui, "Light Warm Cream", state.theme == ThemeMode::Light, p).clicked() { state.theme = ThemeMode::Light; }
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Glass Surface Density").color(p.ink));
                    ui.add(egui::Slider::new(&mut state.settings.glass_intensity, 0.35..=1.0));
                });
                ui.checkbox(&mut state.settings.reduced_motion, "Reduce motion & disable hover lift");
                #[cfg(not(target_os = "android"))]
                {
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(8.0);
                    if btn_primary(ui, "Switch to Desktop Shell (Phase 1)", p, 36.0).clicked() {
                        crate::shell::set_shell_enabled(true);
                    }
                }
            });
        }
        SettingsTab::TaxCurrency => {
            let w = (ui.available_width() - 28.0).max(240.0);
            crate::views::onboarding::render_gst_rule_card(ui, state, p, w);
            ui.add_space(10.0);
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Currency & Advanced Tax").size(15.5).strong().color(p.ink));
                ui.add_space(6.0);
                field_row(ui, "Currency Symbol", &mut state.settings.currency_symbol);
                ui.checkbox(&mut state.settings.currency_on_left, "Currency symbol on the left");
                ui.checkbox(&mut state.settings.item_based_tax, "Item-based taxation (uses per-item HSN/tax rule)");
            });
        }
        SettingsTab::Printing => {
            glass_card(ui, p, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Thermal ESC/POS Print Agent").size(16.0).strong().color(p.ink));
                    pill(ui, if state.settings.printer.online { "Agent Ready" } else { "Offline" }, if state.settings.printer.online { PillTone::Ok } else { PillTone::Bad }, p);
                });
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    for tr in ["LAN TCP (9100)", "USB Serial", "Bluetooth Serial", "OS Spooler"] {
                        if chip_tab(ui, tr, state.settings.printer.transport == tr, p).clicked() {
                            state.settings.printer.transport = tr.into();
                        }
                    }
                });
                ui.add_space(6.0);
                field_row(ui, "Printer Name", &mut state.settings.printer.name);
                field_row(ui, "Target (192.168.1.50:9100 / COM3 / /dev/usb/lp0)", &mut state.draft_printer_target);
                field_row(ui, "Paper Size", &mut state.settings.printer.paper_size);
                ui.checkbox(&mut state.settings.printer.auto_print, "Auto-print ESC/POS bill on checkout");
                ui.checkbox(&mut state.settings.printer.open_drawer_on_cash, "Send cash-drawer kick pulse on Cash sales");
                ui.add_space(6.0);
                if btn_primary(ui, "Validate & Send Test Print", p, 34.0).clicked() {
                    state.test_print_connection();
                }
                ui.add_space(12.0);
                ui.label(RichText::new(format!("Print Job Queue ({})", state.print_queue.jobs.len())).size(14.0).strong().color(p.ink));
                for j in state.print_queue.jobs.iter().take(6) {
                    ui.label(RichText::new(format!("  #{} · {} · {} · {} B · {}", j.id, j.kind.label(), j.reference, j.payload_bytes, j.status.label())).font(egui::FontId::monospace(11.5)).color(p.muted));
                }
            });
        }
        SettingsTab::DigitalMenu => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Digital Menu, Table PIN & KDS Station").size(16.0).strong().color(p.ink));
                ui.add_space(8.0);
                let mut dm_cap_changed = false;
                dm_cap_changed |= ui.checkbox(&mut state.settings.capabilities.qr_digital_menu_enabled, "Enable public QR digital menu").changed();
                dm_cap_changed |= ui.checkbox(&mut state.settings.capabilities.table_seating_pin_enabled, "Require 6-digit table seating PIN").changed();
                dm_cap_changed |= ui.checkbox(&mut state.settings.capabilities.qr_email_otp_enabled, "Require email OTP verification").changed();
                if dm_cap_changed { state.sync_capabilities_state(); }
                ui.checkbox(&mut state.settings.kds_pin_enabled, "Lock KDS station behind PIN");
                ui.checkbox(&mut state.settings.kds_sound_enabled, "Chime alert on incoming KOT");
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Seating PIN TTL (h):").color(p.ink));
                    ui.add(egui::Slider::new(&mut state.settings.seating_pin_max_hours, 1..=72));
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("KDS delay alert (min):").color(p.ink));
                    ui.add(egui::Slider::new(&mut state.settings.kds_delay_minutes, 2..=60));
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("KDS Token: {}", state.settings.kds_url_token)).font(egui::FontId::monospace(12.0)).color(p.coral_ink));
                    if btn_secondary(ui, "Rotate / Revoke KDS URL", p, 30.0).clicked() {
                        state.regenerate_kds_token();
                    }
                });
            });
        }
        SettingsTab::Security => {
            crate::views::totp_qr_ui::render_totp_qr_panel(
                ui,
                state,
                p,
                "2FA Authenticator QR (Setup or Change Anytime)",
            );
            ui.add_space(10.0);
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Unified 10-Role Governance, 2FA & Custom Permissions").size(16.0).strong().color(p.ink));
                if ui.checkbox(&mut state.settings.capabilities.totp_2fa_enabled, "Enforce RFC 6238 TOTP 2FA for all roles except Waiter & Kitchen").changed() {
                    state.sync_capabilities_state();
                }
                ui.add_space(8.0);
                for role in Role::ALL {
                    Frame::new().fill(p.surface_elev).stroke(Stroke::new(1.0, p.line)).corner_radius(CornerRadius::same(R_MD)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(role.label()).strong().color(p.ink));
                            pill(ui, role.short_badge(), PillTone::Info, p);
                            if role.is_global_access() { pill(ui, "ALL OUTLETS", PillTone::Ok, p); }
                            if role.requires_2fa() { pill(ui, "2FA", PillTone::Warn, p); } else { pill(ui, "NO 2FA", PillTone::Neutral, p); }
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                if btn_secondary(ui, "Preview", p, 26.0).clicked() {
                                    state.switch_role(role);
                                }
                            });
                        });
                    });
                    ui.add_space(4.0);
                }
            });
        }
        SettingsTab::Languages => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Languages, Translation Keys & RTL Mode").size(16.0).strong().color(p.ink));
                ui.checkbox(&mut state.settings.rtl_enabled, "Enable RTL layout preview (Arabic / Hebrew)");
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    for lp in &state.languages {
                        if chip_tab(ui, &lp.name, state.settings.active_lang == lp.code, p).clicked() {
                            state.settings.active_lang = lp.code.clone();
                            state.settings.rtl_enabled = lp.rtl;
                        }
                    }
                });
                ui.add_space(10.0);
                if let Some(lp) = state.languages.iter_mut().find(|l| l.code == state.settings.active_lang) {
                    for (k, v) in &mut lp.entries {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(k.as_str()).font(egui::FontId::monospace(12.0)).color(p.muted));
                            ui.add(egui::TextEdit::singleline(v).desired_width(240.0));
                        });
                    }
                }
            });
        }
        SettingsTab::MicroLlm => {
            crate::views::micro_llm_ui::render_tab(ui, state, p);
        }
        SettingsTab::Kiosk => {
            crate::views::kiosk_ui::render(ui, state, p);
        }
        SettingsTab::ServiceHub => {
            crate::views::service_hub_ui::render(ui, state, p);
        }
        SettingsTab::Backups => {
            glass_card(ui, p, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Edge Snapshots & MariaDB Backups").size(16.0).strong().color(p.ink));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if btn_primary(ui, "Export Snapshot JSON", p, 34.0).clicked() {
                            state.create_backup_snapshot();
                        }
                    });
                });
                ui.add_space(8.0);
                for b in &state.backups {
                    Frame::new().fill(p.surface_elev).stroke(Stroke::new(1.0, p.line)).corner_radius(CornerRadius::same(R_MD)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&b.name).font(egui::FontId::monospace(12.0)).strong().color(p.ink));
                                ui.label(RichText::new(format!("{} · {}", b.size, b.created_at)).size(12.2).color(p.muted));
                            });
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                pill(ui, &b.kind, PillTone::Info, p);
                            });
                        });
                    });
                    ui.add_space(4.0);
                }
                if !state.draft_snapshot_json.is_empty() {
                    ui.add_space(8.0);
                    if btn_secondary(ui, "Restore Latest Exported Snapshot", p, 32.0).clicked() {
                        let raw = state.draft_snapshot_json.clone();
                        if let Err(e) = state.restore_snapshot_json(&raw) {
                            state.push_toast(ToastKind::Error, e);
                        }
                    }
                }
            });
        }
        SettingsTab::HelpSupport => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Help & Report an Issue").size(16.0).strong().color(p.ink));
                ui.label(RichText::new(bhojantra_core::brand::OUTLET_APP_NAME).size(14.0).strong().color(p.brand_primary));
                ui.label(RichText::new(bhojantra_core::brand::APP_DISPLAY_BRAND).size(12.0).color(p.muted));
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Support & Report Email:").size(12.5).color(p.muted));
                    ui.label(RichText::new(bhojantra_core::brand::SUPPORT_EMAIL).font(egui::FontId::monospace(13.0)).strong().color(p.coral_ink));
                    if btn_secondary(ui, "Copy Email", p, 28.0).clicked() {
                        ui.ctx().copy_text(bhojantra_core::brand::SUPPORT_EMAIL.to_owned());
                        state.push_toast(ToastKind::Success, "Copied info@agrigence.in");
                    }
                });
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.label(RichText::new("Submit Issue / Feedback Report").size(13.5).strong().color(p.ink));
                field_row(ui, "Subject", &mut state.draft_comms_subject);
                if btn_primary(ui, "Queue Report to info@agrigence.in", p, 34.0).clicked() {
                    let prev_rec = state.draft_comms_recipient.clone();
                    state.draft_comms_recipient = bhojantra_core::brand::SUPPORT_EMAIL.to_owned();
                    state.dispatch_test_comms("Support Report");
                    state.draft_comms_recipient = prev_rec;
                }
                ui.add_space(6.0);
                ui.label(RichText::new(bhojantra_core::brand::COPYRIGHT_NOTICE).size(12.2).color(p.muted));
            });
        }
    }
}

fn field_row(ui: &mut Ui, label: &str, value: &mut String) {
    ui.label(RichText::new(label).size(12.0));
    ui.add(egui::TextEdit::singleline(value).desired_width(360.0).margin(Margin::symmetric(10, 7)));
    ui.add_space(4.0);
}
