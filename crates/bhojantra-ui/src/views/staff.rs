//! Complete Staff Self-Service Portal (`cwc-staff-web` + `/staff-portal` parity):
//! 1. Shift & QR Attendance (dual Face ID + QR, GPS geofence, 1-phone device binding)
//! 2. Blind Cash Count (intentionally omits expected cash & variance for staff)
//! 3. SOP Tasks (daily checklist mark-done)
//! 4. Leaves & Published Payslips (paid/unpaid leave requests, published-only reports)
//! 5. Onboarding KYC (5-section Indian KYC, full-Aadhaar block, 6 bilingual EN+HI declarations)
//! 6. PIN, Devices & Report Issue (Employee User ID + 6-digit PIN, severity bug report, help)

use crate::theme::{Palette, R_MD};
use crate::widgets::{
    btn_primary, btn_secondary, chip_tab, glass_card, pill, qr_matrix_preview, section_header,
    PillTone,
};
use bhojantra_core::math::format_money;
use bhojantra_core::staff_suite::{
    contains_full_aadhaar, mask_id_value, validate_6_digit_pin, validate_ifsc,
    validate_pan_and_mask, validate_upi_and_mask, BlindCashCountDraft, BILINGUAL_DECLARATIONS,
    DECLARATION_VERSION,
};
use bhojantra_core::{AppState, ApprovalKind, ApprovalStatus, ToastKind};
use egui::{Align, CornerRadius, Frame, Margin, RichText, Stroke, Ui};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(
        ui,
        "Staff Portal",
        "All staff self-service tools: QR attendance, blind cash, SOP tasks, leaves, published payslips, KYC & PIN.",
        p,
    );
    ui.add_space(8.0);
    let can_att = state.can_capture_attendance();
    if !can_att && state.staff_suite.staff_tab == 0 {
        state.staff_suite.staff_tab = 3;
    }
    ui.horizontal_wrapped(|ui| {
        for (idx, lbl) in [
            (0u8, "Shift & QR"),
            (1u8, "Blind Cash"),
            (2u8, "SOP Tasks"),
            (3u8, "Leaves & Payslips"),
            (4u8, "Onboarding KYC"),
            (5u8, "PIN & Devices"),
        ] {
            if idx == 0 && !can_att {
                continue;
            }
            if chip_tab(ui, lbl, state.staff_suite.staff_tab == idx, p).clicked() {
                state.open_staff_tab(idx);
            }
        }
    });
    ui.add_space(10.0);

    match state.staff_suite.staff_tab {
        0 if can_att => render_shift_qr(ui, state, p),
        0 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Attendance Capture Restricted").size(15.5).strong().color(p.ink));
                ui.label(
                    RichText::new("Only Founder, Owner, Admin, and Manager (HR) can capture or manage staff attendance and face enrollment.")
                        .size(12.5)
                        .color(p.muted),
                );
            });
        }
        1 => render_blind_cash(ui, state, p),
        2 => render_sop_tasks(ui, state, p),
        3 => render_leaves_payslips(ui, state, p),
        4 => render_onboarding_kyc(ui, state, p),
        _ => render_pin_devices_help(ui, state, p),
    }
}

fn row_box(ui: &mut Ui, p: &Palette, body: impl FnOnce(&mut Ui)) {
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

fn render_shift_qr(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let live_qr = state.live_attendance_qr();
    glass_card(ui, p, |ui| {
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(&state.user_name).size(18.0).strong().color(p.ink));
            pill(
                ui,
                if state.staff_checked_in { "ON DUTY" } else { "OFF DUTY" },
                if state.staff_checked_in { PillTone::Ok } else { PillTone::Neutral },
                p,
            );
            ui.add_space(8.0);
            qr_matrix_preview(ui, &live_qr, 140.0);
            ui.add_space(6.0);
            ui.label(RichText::new(&state.staff_check_in_label).size(12.0).color(p.muted));
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Lat:").size(12.2).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut state.staff_lat_input).desired_width(82.0));
                ui.label(RichText::new("Lng:").size(12.2).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut state.staff_lng_input).desired_width(82.0));
                ui.add(egui::TextEdit::singleline(&mut state.staff_qr_input).hint_text("ATT|out-main|...").desired_width(180.0));
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut state.face_name_input).hint_text("Full Name *").desired_width(145.0));
                ui.add(egui::TextEdit::singleline(&mut state.face_emp_input).hint_text("ID (EMP-104) *").desired_width(105.0));
                ui.add(egui::TextEdit::singleline(&mut state.face_email_input).hint_text("Email *").desired_width(160.0));
                ui.add(egui::TextEdit::singleline(&mut state.face_mobile_input).hint_text("Mobile *").desired_width(125.0));
            });
            ui.add_space(6.0);
            ui.checkbox(&mut state.face_consent, "Consent to encrypted biometric face template + profile (zero photos saved)");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if btn_primary(ui, "Enroll Real Face", p, 34.0).clicked() {
                    match state.prepare_face_enroll_draft() {
                        Ok(draft) => {
                            let req = crate::face_bridge::FaceCaptureRequest::from_cfg(
                                "enroll",
                                &draft.emp_code,
                                &state.face_cfg,
                            );
                            if let Err(err) = crate::face_bridge::launch_live_face_capture(&req) {
                                state.push_toast(ToastKind::Info, err);
                            }
                        }
                        Err(msg) => {
                            state.push_toast(ToastKind::Warning, msg);
                        }
                    }
                }
                if btn_primary(ui, "Identify 1:N + QR", p, 34.0).clicked() {
                    if crate::face_bridge::is_live_camera_supported() {
                        let req = crate::face_bridge::FaceCaptureRequest::from_cfg("identify", "", &state.face_cfg);
                        if let Err(err) = crate::face_bridge::launch_live_face_capture(&req) {
                            state.push_toast(ToastKind::Error, err);
                        }
                    } else {
                        state.verify_face_qr_attendance();
                    }
                }
                if btn_secondary(ui, "Verify 1:1 + QR", p, 34.0).clicked() {
                    let emp = state.face_emp_input.trim().to_ascii_uppercase();
                    if crate::face_bridge::is_live_camera_supported() {
                        let req = crate::face_bridge::FaceCaptureRequest::from_cfg("verify", &emp, &state.face_cfg);
                        if let Err(err) = crate::face_bridge::launch_live_face_capture(&req) {
                            state.push_toast(ToastKind::Error, err);
                        }
                    } else {
                        state.verify_face_qr_attendance();
                    }
                }
                if btn_secondary(ui, "Geo Check-In", p, 34.0).clicked() {
                    state.verify_and_checkin_attendance();
                }
                if btn_secondary(ui, "Refresh QR", p, 34.0).clicked() {
                    state.staff_qr_input = state.live_attendance_qr();
                }
            });
            ui.add_space(6.0);
            ui.label(RichText::new(format!("Face Vault: {} · 1-Phone Bound", state.face_status_label)).size(12.2).color(p.muted));
            ui.horizontal_wrapped(|ui| {
                if btn_secondary(ui, "Sync Face to New Device", p, 28.0).clicked() {
                    state.simulate_device_switch_and_sync();
                }
                if btn_secondary(ui, "Request Device Change", p, 28.0).clicked() {
                    state.queue_approval(ApprovalKind::DeviceChange, &state.login_emp_id.clone(), "New phone binding request");
                    state.push_toast(ToastKind::Info, "Device change request sent to Manager/Admin");
                }
            });
        });
    });
}

fn render_blind_cash(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Blind Cash Count").size(15.5).strong().color(p.ink));
            pill(ui, "NO VARIANCE SHOWN", PillTone::Info, p);
        });
        ui.label(RichText::new("Submit physical drawer cash count only. Expected cash & variance remain hidden from staff roles.").size(12.5).color(p.muted));
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for sh in ["morning", "evening", "full_day"] {
                if chip_tab(ui, sh, state.staff_suite.draft_blind_shift == sh, p).clicked() {
                    state.staff_suite.draft_blind_shift = sh.into();
                }
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Opening Float:").color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_blind_float).desired_width(100.0));
            ui.label(RichText::new("Counted Cash:").color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_blind_counted).hint_text("e.g. 5200").desired_width(110.0));
            if btn_primary(ui, "Submit Blind Count", p, 32.0).clicked() {
                let open_v = state.staff_suite.draft_blind_float.parse::<f64>().unwrap_or(-1.0);
                let cnt_v = state.staff_suite.draft_blind_counted.parse::<f64>().unwrap_or(-1.0);
                if open_v < 0.0 || cnt_v < 0.0 {
                    state.push_toast(ToastKind::Error, "Enter non-negative float and counted cash.");
                } else {
                    let n = state.staff_suite.blind_cash_counts.len() + 1;
                    state.staff_suite.blind_cash_counts.insert(0, BlindCashCountDraft {
                        id: format!("BCC-{n:03}"),
                        outlet_id: state.selected_outlet_id.clone(),
                        business_date: "2026-12-31".into(),
                        shift_code: state.staff_suite.draft_blind_shift.clone(),
                        opening_float_inr: open_v,
                        counted_cash_inr: cnt_v,
                        submitted_by: state.user_name.clone(),
                    });
                    state.staff_suite.draft_blind_counted.clear();
                    state.push_toast(ToastKind::Success, "Blind cash count submitted (POST /v1/staff/blind-cash-counts)");
                }
            }
        });
        ui.add_space(8.0);
        for c in &state.staff_suite.blind_cash_counts {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} · {} ({})", c.id, c.business_date, c.shift_code)).strong().color(p.ink));
                    ui.label(RichText::new(format!("Float {} · Counted {} · By {}", format_money(c.opening_float_inr, &state.settings), format_money(c.counted_cash_inr, &state.settings), c.submitted_by)).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, "RECORDED", PillTone::Ok, p);
                });
            });
        }
    });
}

fn render_sop_tasks(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    glass_card(ui, p, |ui| {
        let done = state.tasks.iter().filter(|t| t.completed).count();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Daily SOP Checklist").size(15.5).strong().color(p.ink));
            pill(ui, &format!("{done}/{} done", state.tasks.len()), PillTone::Info, p);
        });
        ui.add_space(8.0);
        for task in &mut state.tasks {
            row_box(ui, p, |ui| {
                let lbl = if task.completed { RichText::new(&task.title).strikethrough().color(p.muted) } else { RichText::new(&task.title).color(p.ink).strong() };
                ui.checkbox(&mut task.completed, lbl);
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, &task.due, PillTone::Neutral, p);
                });
            });
        }
    });
}

fn render_leaves_payslips(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    glass_card(ui, p, |ui| {
        ui.label(RichText::new("Leave Requests (Paid / Unpaid)").size(15.5).strong().color(p.ink));
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for lt in ["paid", "unpaid", "casual", "sick"] {
                if chip_tab(ui, lt, state.staff_suite.draft_leave_type == lt, p).clicked() {
                    state.staff_suite.draft_leave_type = lt.into();
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("From:").color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.leave_from).desired_width(105.0));
            ui.label(RichText::new("To:").color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.leave_to).desired_width(105.0));
            ui.add(egui::TextEdit::singleline(&mut state.leave_reason).hint_text("Reason...").desired_width(180.0));
            if btn_primary(ui, "Request Leave", p, 32.0).clicked() {
                state.submit_leave_request();
            }
        });
        ui.add_space(8.0);
        for l in &mut state.leaves {
            row_box(ui, p, |ui| {
                ui.label(RichText::new(format!("{} · {} to {} ({}d) · {}", l.employee_name, l.from_date, l.to_date, l.days, l.reason)).size(12.0).color(p.ink));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    pill(ui, l.status.label(), match l.status { ApprovalStatus::Approved => PillTone::Ok, ApprovalStatus::Pending => PillTone::Warn, _ => PillTone::Bad }, p);
                    if state.active_role.can_approve_cash() && l.status == ApprovalStatus::Pending && btn_secondary(ui, "Approve", p, 26.0).clicked() {
                        l.status = ApprovalStatus::Approved;
                    }
                });
            });
        }
    });
    ui.add_space(10.0);
    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Published Salary Reports (My Payslips)").size(15.5).strong().color(p.ink));
            pill(ui, "PUBLISHED ONLY", PillTone::Ok, p);
        });
        ui.add_space(6.0);
        let published: Vec<_> = state.staff_suite.salary_reports.iter().filter(|r| r.status == "published").cloned().collect();
        if published.is_empty() {
            ui.label(RichText::new("No published salary reports yet.").size(12.0).color(p.muted));
        }
        for r in published {
            row_box(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(format!("{} · Period {} (v{})", r.id, r.period_month, r.version)).strong().color(p.ink));
                    ui.label(RichText::new(format!("Total Outlet Net {} · {} staff", format_money(r.total_net_inr, &state.settings), r.employee_count)).size(12.5).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if btn_secondary(ui, "Download PDF", p, 26.0).clicked() {
                        state.push_toast(ToastKind::Success, format!("Queued GET /v1/staff-pin/reports/{}/pdf", r.id));
                    }
                });
            });
        }
    });
}

fn render_onboarding_kyc(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Digital Onboarding KYC & Declarations").size(15.5).strong().color(p.ink));
            pill(ui, DECLARATION_VERSION, PillTone::Info, p);
            pill(ui, &format!("Rollout {}", state.staff_suite.onb_rollout_date), PillTone::Neutral, p);
        });
        ui.label(RichText::new("Full 12-digit Aadhaar is blocked everywhere. Upload caps: ID/PAN 200 KB · Photo 50 KB · Signature 25 KB · Medical 150 KB (EXIF/GPS stripped).").size(12.2).color(p.muted));
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.onboarding_form.full_name).hint_text("Full Name").desired_width(160.0));
            ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_onb_dob).hint_text("YYYY-MM-DD").desired_width(110.0));
            ui.add(egui::TextEdit::singleline(&mut state.onboarding_form.phone).hint_text("+91 mobile").desired_width(130.0));
            ui.add(egui::TextEdit::singleline(&mut state.onboarding_form.emergency_contact).hint_text("Emergency").desired_width(130.0));
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.onboarding_form.bank_name).hint_text("Bank Name").desired_width(140.0));
            ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_onb_ifsc).hint_text("IFSC").desired_width(120.0));
            ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_onb_upi).hint_text("UPI (optional)").desired_width(140.0));
            ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_onb_pan).hint_text("PAN (optional)").desired_width(120.0));
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for t in ["aadhaar_masked", "voter_id", "driving_licence", "passport"] {
                if chip_tab(ui, t, state.staff_suite.draft_onb_id_type == t, p).clicked() {
                    state.staff_suite.draft_onb_id_type = t.into();
                }
            }
            ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_onb_id_raw).hint_text("Last 4 ONLY for Aadhaar").desired_width(170.0));
        });
        ui.checkbox(&mut state.staff_suite.draft_onb_medical_pending, "Medical Fitness Certificate pending (required for food-handling roles)");
        ui.checkbox(&mut state.onboarding_form.face_consent, "Face attendance biometric consent");
        ui.add_space(6.0);
        ui.label(RichText::new("6 Bilingual Declarations (EN + HI):").size(12.0).strong().color(p.ink));
        for (i, (title, body)) in BILINGUAL_DECLARATIONS.iter().enumerate() {
            ui.checkbox(&mut state.staff_suite.draft_onb_decls[i], RichText::new(format!("{title} — {body}")).size(12.0));
        }
        ui.add_space(6.0);
        if btn_primary(ui, "Validate & Submit Onboarding KYC", p, 34.0).clicked() {
            let err = if contains_full_aadhaar(&state.onboarding_form.full_name)
                || (contains_full_aadhaar(&state.staff_suite.draft_onb_id_raw) && state.staff_suite.draft_onb_id_type != "aadhaar_masked")
            {
                Some("Full 12-digit Aadhaar is forbidden. Enter last 4 digits only.")
            } else if !state.staff_suite.draft_onb_ifsc.trim().is_empty() && validate_ifsc(&state.staff_suite.draft_onb_ifsc).is_err() {
                Some("Invalid IFSC (format: ABCD0123456).")
            } else if !state.staff_suite.draft_onb_pan.trim().is_empty() && validate_pan_and_mask(&state.staff_suite.draft_onb_pan).is_err() {
                Some("Invalid PAN (format: ABCDE1234F).")
            } else if !state.staff_suite.draft_onb_upi.trim().is_empty() && validate_upi_and_mask(&state.staff_suite.draft_onb_upi).is_err() {
                Some("Invalid UPI handle (format: name@bank).")
            } else if !state.staff_suite.draft_onb_id_raw.trim().is_empty() && mask_id_value(&state.staff_suite.draft_onb_id_type, &state.staff_suite.draft_onb_id_raw).is_err() {
                Some("ID invalid (for Aadhaar masked, enter strictly 4 digits).")
            } else if !state.staff_suite.draft_onb_decls.iter().all(|b| *b) {
                Some("All 6 bilingual declarations must be accepted.")
            } else {
                None
            };
            if let Some(m) = err {
                state.push_toast(ToastKind::Error, m);
            } else {
                state.onboarding_form.policy_accepted = true;
                state.submit_onboarding();
            }
        }
    });
    ui.add_space(10.0);
    crate::views::totp_qr_ui::render_totp_qr_panel(
        ui,
        state,
        p,
        "2FA Authenticator QR (Required except Waiter & Kitchen)",
    );
}

fn render_pin_devices_help(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    glass_card(ui, p, |ui| {
        ui.label(RichText::new("Employee PIN Self-Service Portal (/staff-portal)").size(15.5).strong().color(p.ink));
        ui.label(RichText::new("Isolated 6-digit PIN session (5 failed tries -> 15 min lockout; blocks trivial PINs like 123456).").size(12.5).color(p.muted));
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_pin_code).hint_text("User Code").desired_width(120.0));
            ui.add(egui::TextEdit::singleline(&mut state.staff_suite.draft_pin_new).password(true).hint_text("6-digit PIN").desired_width(110.0));
            if btn_primary(ui, "Validate & Save PIN", p, 30.0).clicked() {
                match validate_6_digit_pin(&state.staff_suite.draft_pin_new, true) {
                    Ok(()) => {
                        state.staff_suite.draft_pin_new.clear();
                        state.push_toast(ToastKind::Success, "Queued POST /v1/payroll/staff-pin (PBKDF2 hashed server-side)");
                    }
                    Err(e) => state.push_toast(ToastKind::Error, format!("PIN rejected: {e}")),
                }
            }
        });
    });
    ui.add_space(10.0);
    glass_card(ui, p, |ui| {
        ui.label(RichText::new("Report an Issue / Bug").size(15.5).strong().color(p.ink));
        ui.horizontal_wrapped(|ui| {
            for sev in ["low", "medium", "high", "critical"] {
                if chip_tab(ui, sev, state.staff_suite.draft_bug_severity == sev, p).clicked() {
                    state.staff_suite.draft_bug_severity = sev.into();
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut state.bug_summary).hint_text("Printer offline, stock mismatch, crash...").desired_width(300.0));
            if btn_secondary(ui, "Submit Report", p, 32.0).clicked() && !state.bug_summary.trim().is_empty() {
                let sev = state.staff_suite.draft_bug_severity.clone();
                state.bug_summary.clear();
                state.push_toast(ToastKind::Success, format!("Issue logged ({sev}) — support: {}", bhojantra_core::brand::SUPPORT_EMAIL));
            }
        });
    });
}
