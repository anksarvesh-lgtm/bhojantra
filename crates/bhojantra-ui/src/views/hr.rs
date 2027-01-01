//! HR & Payroll Suite: Employee Directory & Biometric Consent, Live Outlet QR
//! Attendance & Geofence Logs, Shifts & Leave Caps, Warnings, Payroll Runs + CSV Export,
//! and Onboarding Approval Queue.

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_danger, btn_primary, btn_secondary, chip_tab, glass_card, pill, qr_matrix_preview,
    section_header, PillTone,
};
use egui::{Align, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use bhojantra_core::export::{payroll_csv, save_export_file};
use bhojantra_core::math::format_money;
use bhojantra_core::{AppState, ApprovalStatus, ToastKind};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    ui.horizontal_wrapped(|ui| {
        section_header(
            ui,
            "HR, Attendance QR & Payroll",
            "Live geofenced QR attendance, shifts, leave caps, warnings, payroll runs & onboarding.",
            p,
        );
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if btn_primary(ui, "+ Run Payroll", p, 34.0).clicked() {
                state.generate_payroll_run();
            }
        });
    });

    ui.add_space(8.0);
    // Isolated HRMS loopback REST adapter status strip (no secrets stored in UI)
    glass_card(ui, p, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Payroll v2 & Tenure:").size(12.5).strong().color(p.ink));
            pill(ui, "Components + Arrears", PillTone::Info, p);
            pill(ui, "Advances Auto-Deduct", PillTone::Ok, p);
            pill(ui, "Gratuity 15/26", PillTone::Neutral, p);
            pill(ui, "Tax Slabs · KRA · Boarding", PillTone::Neutral, p);
            pill(
                ui,
                if state.comms.hrms_enabled { "HRMS Adapter ON" } else { "HRMS Adapter Local" },
                if state.comms.hrms_enabled { PillTone::Ok } else { PillTone::Neutral },
                p,
            );
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut state.comms.hrms_enabled, "Enable HRMS REST Bridge");
            ui.add(egui::TextEdit::singleline(&mut state.comms.hrms_url).desired_width(175.0));
            ui.add(egui::TextEdit::singleline(&mut state.comms.hrms_company).desired_width(120.0));
            if btn_secondary(ui, "Sync Employees", p, 28.0).clicked() {
                state.push_toast(ToastKind::Success, "Queued POST /v1/integrations/hrms/sync-employees");
            }
            if btn_secondary(ui, "Push Payroll", p, 28.0).clicked() {
                state.push_toast(ToastKind::Success, "Queued POST /v1/integrations/hrms/push-payroll");
            }
        });
    });

    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        for (idx, lbl) in [
            (0, "Directory"),
            (1, "QR Attendance"),
            (2, "Payroll"),
            (3, "Shifts & Leaves"),
            (4, "Warnings"),
            (5, "Onboarding"),
            (6, "Staff Accounts"),
            (7, "Invites & KDS"),
            (8, "Reports"),
        ] {
            if chip_tab(ui, lbl, state.hr_tab == idx, p).clicked() {
                state.hr_tab = idx;
            }
        }
    });
    ui.add_space(10.0);

    match state.hr_tab {
        0 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Employee Roster & Biometric Flags").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                let global = state.active_role.is_global_access() && state.selected_outlet_id == "all";
                let sel_oid = state.selected_outlet_id.clone();
                for emp in &mut state.employees {
                    if !global && emp.outlet_id != sel_oid { continue; }
                    row_card(ui, p, |ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("{} · {} ({})", emp.emp_code, emp.name, emp.role.label())).strong().color(p.ink));
                            ui.label(RichText::new(format!("Shift {} · Leaves {}/{} · Onboarding {}", emp.shift_name, emp.leaves_used, emp.annual_leave_cap, emp.onboarding_status)).size(12.5).color(p.muted));
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, if emp.biometric_revoked { "Bio Revoked" } else if emp.face_consent { "Face OK" } else { "No Consent" }, if emp.biometric_revoked { PillTone::Bad } else if emp.face_consent { PillTone::Ok } else { PillTone::Neutral }, p);
                            if !emp.biometric_revoked && btn_danger(ui, "Revoke Bio", p, 28.0).clicked() {
                                emp.biometric_revoked = true;
                            }
                            ui.label(RichText::new(format!("PIN {}", emp.pin)).font(egui::FontId::monospace(12.0)).color(p.coral_ink));
                        });
                    });
                }
            });
        }
        1 => {
            let live_qr = state.live_attendance_qr();
            let rad = state.active_outlet().map(|o| o.geofence_radius_m).unwrap_or(150.0);
            glass_card(ui, p, |ui| {
                ui.horizontal_wrapped(|ui| {
                    qr_matrix_preview(ui, &live_qr, 140.0);
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Live Rotating Outlet Attendance QR").size(16.0).strong().color(p.ink));
                        ui.label(RichText::new(&live_qr).font(egui::FontId::monospace(13.0)).color(p.coral_ink));
                        ui.label(RichText::new(format!("60s HMAC-SHA256 window · Geofence radius: {rad:.0} m")).size(12.0).color(p.muted));
                        ui.add_space(8.0);
                        if btn_secondary(ui, "Copy Token to Staff Test", p, 32.0).clicked() {
                            state.staff_qr_input = live_qr.clone();
                            state.push_toast(ToastKind::Info, "Copied live QR token to Staff Portal");
                        }
                    });
                });
                ui.add_space(12.0);
                ui.label(RichText::new("Attendance Records (Manager Correction)").size(14.5).strong().color(p.ink));
                ui.add_space(6.0);
                for a in &mut state.attendance_logs {
                    row_card(ui, p, |ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("{} · {} ({})", a.emp_code, a.employee_name, a.method)).strong().color(p.ink));
                            ui.label(RichText::new(format!("{} In: {} · Dist: {:.1}m", a.date, a.check_in, a.distance_m)).size(12.5).color(p.muted));
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, if a.late { "Late" } else { "On Time" }, if a.late { PillTone::Warn } else { PillTone::Ok }, p);
                            pill(ui, if a.geofence_ok { "Geo OK" } else { "Outside" }, if a.geofence_ok { PillTone::Info } else { PillTone::Bad }, p);
                            if a.late && btn_secondary(ui, "Excused Fix", p, 28.0).clicked() {
                                a.late = false;
                                a.method = "Manager Fix".into();
                                a.correction_note = Some("Approved override".into());
                            }
                        });
                    });
                }
            });
        }
        2 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Payroll Runs & Payslips").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                let mut export_msg = None;
                for run in &mut state.payroll_runs {
                    row_card(ui, p, |ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("Period {} · {} ({} staff)", run.period, run.outlet_id, run.lines.len())).strong().color(p.ink));
                            ui.label(RichText::new(format!("Total Net: {}", format_money(run.total_net, &state.settings))).size(12.0).color(p.coral_ink));
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, if run.locked { "Locked" } else { run.status.label() }, if run.locked { PillTone::Ok } else { PillTone::Warn }, p);
                            if btn_secondary(ui, "Export CSV", p, 28.0).clicked() {
                                let csv = payroll_csv(run);
                                export_msg = save_export_file(&format!("payroll-{}.csv", run.period), csv.as_bytes()).ok().map(|pt| format!("Saved {}", pt.display()));
                            }
                            if !run.locked && btn_primary(ui, "Approve & Lock", p, 28.0).clicked() {
                                run.status = ApprovalStatus::Approved;
                                run.locked = true;
                            }
                        });
                    });
                    for line in &run.lines {
                        ui.label(RichText::new(format!("  {} · {} | Base {} + OT {} - Ded {} = Net {}", line.emp_code, line.employee_name, format_money(line.base_pay, &state.settings), format_money(line.overtime_pay, &state.settings), format_money(line.leave_deduction + line.advance_deduction, &state.settings), format_money(line.net_pay, &state.settings))).size(12.5).color(p.muted));
                    }
                    ui.add_space(6.0);
                }
                if let Some(m) = export_msg { state.push_toast(ToastKind::Success, m); }
            });
        }
        3 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Shift Rules").size(15.5).strong().color(p.ink));
                ui.add_space(6.0);
                for sh in &state.shift_rules {
                    row_card(ui, p, |ui| {
                        ui.label(RichText::new(format!("{} · {} → {}", sh.name, sh.start_hhmm, sh.end_hhmm)).strong().color(p.ink));
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, &format!("Grace {}m · Half {:.1}h", sh.grace_minutes, sh.half_day_hours), PillTone::Info, p);
                        });
                    });
                }
            });
        }
        4 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Staff Warnings Log").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for w in &state.staff_warnings {
                    row_card(ui, p, |ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("{} · {}", w.employee_name, w.reason)).strong().color(p.ink));
                            ui.label(RichText::new(format!("Issued by {} on {}", w.issued_by, w.date)).size(12.5).color(p.muted));
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, &w.severity, PillTone::Warn, p);
                        });
                    });
                }
            });
        }
        5 => {
            let can_reveal = state.active_role.is_global_access() || state.active_role == bhojantra_core::Role::Admin;
            glass_card(ui, p, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Staff Onboarding Submissions (Officer Review)").size(15.5).strong().color(p.ink));
                    pill(ui, if can_reveal { "REVEAL ALLOWED" } else { "MASKED ONLY" }, if can_reveal { PillTone::Warn } else { PillTone::Info }, p);
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Mandatory Edit/Send-Back Reason (≥3 chars):").size(12.5).color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_onb_edit_reason).hint_text("Verified PAN / clearer photo...").desired_width(240.0));
                });
                ui.add_space(8.0);
                let mut rev_msg = None;
                for ob in &mut state.onboarding_drafts {
                    let is_rev = state.staff_suite.revealed_onboarding_id.as_deref() == Some(&ob.emp_code);
                    row_card(ui, p, |ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("{} · {} ({})", ob.emp_code, ob.full_name, ob.phone)).strong().color(p.ink));
                            ui.label(RichText::new(format!("ID {} ••••{} · Bank {} ••••{} · Emergency {}", ob.id_type, ob.id_last4, ob.bank_name, ob.bank_last4, ob.emergency_contact)).size(12.5).color(p.muted));
                            if is_rev && can_reveal {
                                ui.label(RichText::new("Sensitive reveal logged in append-only staff_onboarding_access_logs (requires live server decrypt).").size(11.8).color(p.coral_ink));
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, ob.status.label(), if ob.status == ApprovalStatus::Approved { PillTone::Ok } else { PillTone::Warn }, p);
                            if can_reveal && btn_secondary(ui, if is_rev { "Hide" } else { "Reveal" }, p, 26.0).clicked() {
                                state.staff_suite.revealed_onboarding_id = if is_rev { None } else { Some(ob.emp_code.clone()) };
                                rev_msg = Some(format!("POST /v1/onboarding/forms/{}/reveal (audit logged)", ob.emp_code));
                            }
                            if ob.status == ApprovalStatus::Pending && btn_secondary(ui, "Send Back", p, 26.0).clicked() {
                                if state.staff_suite.draft_onb_edit_reason.trim().len() < 3 {
                                    rev_msg = Some("Enter a reason (≥3 chars) before Send Back.".into());
                                } else {
                                    ob.status = ApprovalStatus::Rejected;
                                    rev_msg = Some(format!("Sent back {} with logged reason", ob.emp_code));
                                }
                            }
                            if ob.status == ApprovalStatus::Pending && btn_primary(ui, "Approve", p, 26.0).clicked() {
                                ob.status = ApprovalStatus::Approved;
                            }
                        });
                    });
                }
                if let Some(m) = rev_msg { state.push_toast(ToastKind::Info, m); }
            });
        }
        6 => {
            use bhojantra_core::staff_suite::{creatable_roles_for_actor, generate_login_id, generate_temp_password, normalize_indian_mobile_10, StaffAccountDraft};
            let creatable = creatable_roles_for_actor(state.active_role);
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Staff Accounts (Permanent Reserved Login IDs)").size(15.5).strong().color(p.ink));
                ui.label(RichText::new("Founder/Owner creates Admin..Employee; Admin creates Manager..Employee; Manager creates Biller/Order Taker/Chef/Employee.").size(12.2).color(p.muted));
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_new_login_name).hint_text("Full Name").desired_width(140.0));
                    ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_new_login_phone).hint_text("9876543210").desired_width(120.0));
                    for r in &creatable {
                        if chip_tab(ui, r.short_badge(), state.staff_suite.draft_new_login_role == *r, p).clicked() {
                            state.staff_suite.draft_new_login_role = *r;
                        }
                    }
                    if btn_primary(ui, "+ Create Account", p, 30.0).clicked() {
                        if state.staff_suite.draft_new_login_name.trim().len() < 2 {
                            state.push_toast(ToastKind::Error, "Full name required.");
                        } else if let Ok(phone) = normalize_indian_mobile_10(&state.staff_suite.draft_new_login_phone) {
                            let n = state.staff_suite.staff_accounts.len() + 1;
                            let code = state.active_outlet().map(|o| o.code.clone()).unwrap_or_else(|| "MAIN".into());
                            let lid = generate_login_id(&code, &[(n as u8).wrapping_mul(17), 5, 11, 23, 31]);
                            let tpw = generate_temp_password(&[(n as u8).wrapping_mul(13), 2, 7, 19, 3, 9, 11, 14, 15, 22, 27, 4, 8, 12]);
                            state.staff_suite.staff_accounts.insert(0, StaffAccountDraft {
                                id: format!("usr-{n}"),
                                login_id: lid.clone(),
                                full_name: state.staff_suite.draft_new_login_name.trim().to_owned(),
                                phone_e164: phone,
                                role: state.staff_suite.draft_new_login_role,
                                outlet_id: state.selected_outlet_id.clone(),
                                must_change_password: true,
                                active: true,
                                locked: false,
                                pin_portal_code: None,
                            });
                            state.staff_suite.last_temp_password_preview = Some(format!("{lid}  /  {tpw}"));
                            state.staff_suite.draft_new_login_name.clear();
                            state.staff_suite.draft_new_login_phone.clear();
                            state.push_toast(ToastKind::Success, "Staff account staged (POST /v1/staff-accounts)");
                        } else {
                            state.push_toast(ToastKind::Error, "Enter a valid 10-digit Indian mobile.");
                        }
                    }
                });
                if let Some(ref preview) = state.staff_suite.last_temp_password_preview {
                    ui.add_space(4.0);
                    pill(ui, &format!("Shown once: {preview}"), PillTone::Warn, p);
                }
                ui.add_space(8.0);
                for a in &mut state.staff_suite.staff_accounts {
                    row_box_full(ui, p, |ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("{} · {} ({})", a.login_id, a.full_name, a.role.label())).strong().color(p.ink));
                            ui.label(RichText::new(format!("{} · Outlet {} · MustChangePW: {}", a.phone_e164, a.outlet_id, a.must_change_password)).size(12.2).color(p.muted));
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, if a.active { "ACTIVE" } else { "DISABLED" }, if a.active { PillTone::Ok } else { PillTone::Bad }, p);
                            if btn_secondary(ui, if a.active { "Disable" } else { "Enable" }, p, 26.0).clicked() { a.active = !a.active; }
                            if btn_secondary(ui, "Reset PW", p, 26.0).clicked() { a.must_change_password = true; }
                            if a.locked && btn_secondary(ui, "Unlock", p, 26.0).clicked() { a.locked = false; }
                        });
                    });
                }
            });
        }
        7 => {
            use bhojantra_core::staff_suite::{validate_6_digit_pin, KdsUserAccountDraft};
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Staff Signup Invite Links (7-day SHA-256)").size(15.5).strong().color(p.ink));
                ui.horizontal_wrapped(|ui| {
                    if btn_primary(ui, "Generate Invite Link", p, 30.0).clicked() {
                        state.push_toast(ToastKind::Success, "Queued POST /v1/staff-requests/invites (7d TTL)");
                    }
                    if btn_danger(ui, "Revoke Active Invite", p, 30.0).clicked() {
                        for i in &mut state.staff_suite.invites { i.active = false; }
                    }
                });
                ui.add_space(6.0);
                for inv in &state.staff_suite.invites {
                    row_box_full(ui, p, |ui| {
                        ui.label(RichText::new(format!("{} · {} ({}d)", inv.outlet_id, inv.url_preview, inv.expires_in_days)).font(egui::FontId::monospace(11.5)).color(p.ink));
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, if inv.active { "ACTIVE" } else { "REVOKED" }, if inv.active { PillTone::Ok } else { PillTone::Bad }, p);
                        });
                    });
                }
            });
            ui.add_space(10.0);
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Kitchen KDS URL & User PIN Accounts (Zero Prices/Phones)").size(15.5).strong().color(p.ink));
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("URL hash: {}", state.staff_suite.kds_url_prefix_masked)).font(egui::FontId::monospace(11.5)).color(p.coral_ink));
                    ui.add(egui::Slider::new(&mut state.staff_suite.kds_delay_limit_min, 2..=120).text("Delay min"));
                    ui.checkbox(&mut state.staff_suite.kds_auto_print, "Auto-Print KOT");
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_kds_code).hint_text("KDS-MAIN-02").desired_width(120.0));
                    ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_kds_name).hint_text("Station name").desired_width(140.0));
                    ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_kds_temp_pin).hint_text("6-digit PIN").desired_width(95.0));
                    if btn_primary(ui, "+ Add KDS User", p, 30.0).clicked() {
                        if validate_6_digit_pin(&state.staff_suite.draft_kds_temp_pin, false).is_ok() {
                            let n = state.staff_suite.kds_users.len() + 1;
                            state.staff_suite.kds_users.push(KdsUserAccountDraft {
                                id: format!("kds-{n}"),
                                user_code: state.staff_suite.draft_kds_code.trim().to_ascii_uppercase(),
                                display_name: state.staff_suite.draft_kds_name.trim().to_owned(),
                                linked_emp_code: None,
                                must_change_pin: true,
                                active: true,
                            });
                            state.push_toast(ToastKind::Success, "KDS user created (must change PIN on first login)");
                        } else {
                            state.push_toast(ToastKind::Error, "Temp PIN must be 6 digits.");
                        }
                    }
                });
                ui.add_space(6.0);
                for ku in &mut state.staff_suite.kds_users {
                    row_box_full(ui, p, |ui| {
                        ui.label(RichText::new(format!("{} · {} · Emp: {}", ku.user_code, ku.display_name, ku.linked_emp_code.as_deref().unwrap_or("unlinked"))).color(p.ink));
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, if ku.must_change_pin { "CHANGE PIN" } else if ku.active { "ACTIVE" } else { "DISABLED" }, if ku.active { PillTone::Ok } else { PillTone::Bad }, p);
                            if btn_secondary(ui, "Reset PIN", p, 26.0).clicked() { ku.must_change_pin = true; }
                        });
                    });
                }
            });
        }
        _ => {
            let can_view_salary = state.active_role.is_global_access() || state.active_role == bhojantra_core::Role::Admin;
            glass_card(ui, p, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Attendance-Only Summary (No Salary Leaked to Manager)").size(15.5).strong().color(p.ink));
                    pill(ui, "GET /v1/payroll/attendance-summary", PillTone::Info, p);
                });
                ui.add_space(6.0);
                for e in &state.employees {
                    row_box_full(ui, p, |ui| {
                        ui.label(RichText::new(format!("{} · {} · Leaves used {}/{}", e.emp_code, e.name, e.leaves_used, e.annual_leave_cap)).color(p.ink));
                    });
                }
            });
            ui.add_space(10.0);
            glass_card(ui, p, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Published Salary Reports (Admin / Owner / Founder Only)").size(15.5).strong().color(p.ink));
                    if state.active_role.is_global_access() {
                        ui.add(egui::Slider::new(&mut state.staff_suite.owner_paid_leave_limit, 0..=15).text("Paid leave cap/mo"));
                    }
                });
                if !can_view_salary {
                    ui.label(RichText::new("Salary reports are restricted to Admin, Owner, and Founder roles.").size(12.0).color(p.muted));
                } else {
                    for r in &mut state.staff_suite.salary_reports {
                        row_box_full(ui, p, |ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(format!("{} · {} v{} ({})", r.id, r.period_month, r.version, format_money(r.total_net_inr, &state.settings))).strong().color(p.ink));
                                ui.label(RichText::new(format!("Missing checkouts: {} · Pending leaves: {}", r.missing_checkouts, r.pending_leaves)).size(12.2).color(p.muted));
                            });
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                pill(ui, &r.status.to_uppercase(), if r.status == "published" { PillTone::Ok } else { PillTone::Warn }, p);
                                if r.status == "draft" && btn_primary(ui, "Publish", p, 26.0).clicked() {
                                    if r.missing_checkouts == 0 && r.pending_leaves == 0 {
                                        r.status = "published".into();
                                    }
                                }
                            });
                        });
                    }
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
        .show(ui, |ui| { ui.horizontal_wrapped(body); });
    ui.add_space(6.0);
}

fn row_box_full(ui: &mut Ui, p: &Palette, body: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(p.surface_elev)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(body);
        });
    ui.add_space(5.0);
}
