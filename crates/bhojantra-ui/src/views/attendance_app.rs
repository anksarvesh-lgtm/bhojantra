//! Dedicated Attendance App (Mobile App 3):
//! - Live rotating 60s Outlet Attendance QR display (with liquid scan beam & CWC badge)
//! - Full Staff Enrollment Details (Name, Employee ID, Email, Mobile, Role, Shift) + DPDP consent
//! - Clean-room Face Recognition flow matching 1:N Identify, 1:1 Verify, live REAL/SPOOF gate,
//!   configurable Settings (camera lens, liveness level/threshold, identify threshold, head pose),
//!   Result Card (Name, ID, Email, Mobile, Similarity, Liveness, Yaw/Roll/Pitch),
//!   encrypted dual-store persistence, cross-device auto-sync, and DPDP revocation.

use crate::face_bridge::{is_live_camera_supported, launch_live_face_capture, FaceCaptureRequest};
use crate::theme::{Palette, BREAKPOINT_KDS_STACK, R_LG, R_MD};
use crate::widgets::{
    btn_danger, btn_primary, btn_secondary, chip_tab, glass_card, paint_ambient_backdrop, pill,
    qr_matrix_preview, PillTone,
};
use bhojantra_core::{AppState, ToastKind};
use egui::{CornerRadius, Frame, Margin, RichText, ScrollArea, Slider, Stroke};

fn labeled_input(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str, p: &Palette) {
    ui.label(RichText::new(label).size(12.0).color(p.muted));
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(10, 8)),
    );
    ui.add_space(6.0);
}

pub fn render(ui: &mut egui::Ui, state: &mut AppState, p: &Palette) {
    if !state.can_capture_attendance() {
        glass_card(ui, p, |ui| {
            ui.label(RichText::new("Attendance Capture Restricted").size(17.0).strong().color(p.ink));
            ui.label(
                RichText::new(format!(
                    "Role '{}' cannot capture staff attendance or enroll faces. Only Founder, Owner, Admin, and Manager (HR) have access.",
                    state.active_role.label()
                ))
                .size(12.8)
                .color(p.muted),
            );
        });
        return;
    }
    let live_qr = state.live_attendance_qr();
    let avail = ui.available_width();
    let wide = avail >= BREAKPOINT_KDS_STACK;
    let live_cam = is_live_camera_supported();

    let base_pad: i8 = if wide { 24 } else { 14 };
    let top_pad: i8 = if cfg!(target_os = "android") { 44 } else { base_pad };
    egui::CentralPanel::default()
        .frame(
            Frame::new().fill(p.paper).inner_margin(Margin {
                left: base_pad,
                right: base_pad,
                top: top_pad,
                bottom: base_pad,
            }),
        )
        .show(ui, |ui| {
            paint_ambient_backdrop(ui.painter(), ui.max_rect(), p);

            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if btn_secondary(ui, "< Back", p, 34.0).clicked() {
                        state.navigate_back(false);
                    }
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(bhojantra_core::brand::OUTLET_APP_NAME)
                                .font(crate::theme::bold_font(22.0))
                                .color(p.ink),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} · Face ID & QR Attendance",
                                bhojantra_core::brand::APP_DISPLAY_BRAND
                            ))
                            .size(12.5)
                            .color(p.muted),
                        );
                    });
                });
                ui.add_space(14.0);

                let render_qr_panel = |ui: &mut egui::Ui, state: &mut AppState| {
                    glass_card(ui, p, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new("Outlet Attendance QR").size(16.0).strong().color(p.ink));
                            ui.add_space(2.0);
                            ui.label(RichText::new("Rotates every 60s · HMAC signed").size(12.5).color(p.info_ink));
                            ui.add_space(12.0);
                            let qr_rect = qr_matrix_preview(ui, &live_qr, 184.0);
                            crate::motion::paint_liquid_qr_scan(
                                ui.ctx(),
                                ui.painter(),
                                qr_rect,
                                p.coral,
                                crate::motion::is_reduced_motion(ui.ctx()),
                            );
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(&live_qr)
                                    .font(egui::FontId::monospace(11.0))
                                    .color(p.muted),
                            );
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                pill(
                                    ui,
                                    if live_cam { "Camera Ready" } else { "Desktop Mode" },
                                    if live_cam { PillTone::Ok } else { PillTone::Warn },
                                    p,
                                );
                                pill(
                                    ui,
                                    &format!("{} Enrolled", state.face_server_store.len()),
                                    PillTone::Info,
                                    p,
                                );
                                pill(
                                    ui,
                                    if state.face_vault_path.is_some() { "Persisted" } else { "In-Memory" },
                                    PillTone::Neutral,
                                    p,
                                );
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(format!(
                                    "Device: {} · Lens: {} · Live≥{} · Match≥{}",
                                    state.face_local_vault.device_id,
                                    state.face_cfg.camera_lens,
                                    state.face_cfg.liveness_threshold_x1000,
                                    state.face_cfg.identify_threshold_x1000,
                                ))
                                .size(11.5)
                                .color(p.muted),
                            );
                        });
                    });

                    // Rich Result Card (shown after successful 1:N Identify or 1:1 Verify)
                    if let Some(auth) = state.face_last_auth.clone() {
                        ui.add_space(12.0);
                        glass_card(ui, p, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("Verified Identity").size(15.5).strong().color(p.ink));
                                pill(ui, &format!("{} {}", auth.mode.to_ascii_uppercase(), auth.similarity_x1000), PillTone::Ok, p);
                                if auth.qr_verified {
                                    pill(ui, "QR OK", PillTone::Info, p);
                                }
                            });
                            ui.add_space(6.0);
                            ui.label(RichText::new(&auth.full_name).size(17.0).strong().color(p.ink));
                            ui.label(
                                RichText::new(format!("ID: {} · {} · {}", auth.emp_code, auth.role, auth.shift))
                                    .size(12.5)
                                    .color(p.coral),
                            );
                            if !auth.email.is_empty() || !auth.mobile.is_empty() {
                                ui.label(
                                    RichText::new(format!("{}  ·  {}", auth.email, auth.mobile))
                                        .size(12.0)
                                        .color(p.muted),
                                );
                            }
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                pill(ui, &format!("Sim {}/1000", auth.similarity_x1000), PillTone::Ok, p);
                                pill(ui, &format!("Live {}/1000", auth.liveness_x1000), PillTone::Ok, p);
                                pill(ui, &format!("Qual {}/1000", auth.quality_x1000), PillTone::Info, p);
                                if auth.dims == bhojantra_core::face_vault::NEURAL_EMBEDDING_DIMS {
                                    pill(ui, &format!("MobileFaceNet {}ms", auth.inference_ms), PillTone::Ok, p);
                                }
                                if auth.duplicate_skipped {
                                    pill(ui, "Already Marked", PillTone::Warn, p);
                                }
                                pill(
                                    ui,
                                    &format!("Y{:.0}° R{:.0}° P{:.0}°", auth.yaw_deg, auth.roll_deg, auth.pitch_deg),
                                    PillTone::Neutral,
                                    p,
                                );
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(format!("Outlet: {} · Source: {}", auth.outlet_id, auth.sync_origin))
                                    .size(11.5)
                                    .color(p.muted),
                            );
                        });
                    }

                    // Configurable Face Recognition Settings (Lens, Liveness, Thresholds, Pose)
                    ui.add_space(12.0);
                    glass_card(ui, p, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Face Recognition Settings").size(15.0).strong().color(p.ink));
                            if btn_secondary(
                                ui,
                                if state.face_show_settings { "Hide" } else { "Configure" },
                                p,
                                28.0,
                            )
                            .clicked()
                            {
                                state.face_show_settings = !state.face_show_settings;
                            }
                        });
                        if state.face_show_settings {
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("Camera Lens:").size(12.0).color(p.muted));
                                if chip_tab(ui, "Front", state.face_cfg.camera_lens != "back", p).clicked() {
                                    state.face_cfg.camera_lens = "front".into();
                                }
                                if chip_tab(ui, "Back", state.face_cfg.camera_lens == "back", p).clicked() {
                                    state.face_cfg.camera_lens = "back".into();
                                }
                            });
                            ui.add_space(4.0);
                            ui.checkbox(&mut state.face_cfg.check_liveness, "Require Liveness Anti-Spoof Gate");
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("Liveness Level:").size(12.0).color(p.muted));
                                if chip_tab(ui, "High Accuracy (0)", state.face_cfg.check_liveness_level == 0, p).clicked() {
                                    state.face_cfg.check_liveness_level = 0;
                                }
                                if chip_tab(ui, "Lightweight (1)", state.face_cfg.check_liveness_level == 1, p).clicked() {
                                    state.face_cfg.check_liveness_level = 1;
                                }
                            });
                            ui.add_space(6.0);
                            let mut live_thr = state.face_cfg.liveness_threshold_x1000 as f32 / 1000.0;
                            if ui.add(Slider::new(&mut live_thr, 0.50..=0.95).text("Liveness threshold")).changed() {
                                state.face_cfg.liveness_threshold_x1000 = (live_thr * 1000.0).round() as i64;
                            }
                            let mut id_thr = state.face_cfg.identify_threshold_x1000 as f32 / 1000.0;
                            if ui.add(Slider::new(&mut id_thr, 0.60..=0.95).text("Identify threshold")).changed() {
                                state.face_cfg.identify_threshold_x1000 = (id_thr * 1000.0).round() as i64;
                            }
                            ui.add(Slider::new(&mut state.face_cfg.max_pose_deg, 15.0..=45.0).text("Max pose (deg)"));
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                if btn_secondary(ui, "Restore Defaults", p, 32.0).clicked() {
                                    state.restore_default_face_settings();
                                }
                                if btn_danger(ui, "Clear All Faces (DPDP)", p, 32.0).clicked() {
                                    state.clear_all_face_templates();
                                }
                            });
                        }
                    });
                };

                let render_face_panel = |ui: &mut egui::Ui, state: &mut AppState| {
                    glass_card(ui, p, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Enroll Details & Face Auth").size(16.0).strong().color(p.ink));
                            pill(
                                ui,
                                if live_cam { "1:N & 1:1 LIVE" } else { "NO CAMERA BRIDGE" },
                                if live_cam { PillTone::Ok } else { PillTone::Warn },
                                p,
                            );
                        });
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                "Hands-free iOS Face ID–style live scan: enter details, open camera, and gently rotate your head across all 5 angles (Center / Left / Right / Up / Down) — ZERO button clicks needed. Averages 5 MobileFaceNet-192 embeddings and saves encrypted with zero raw photos.",
                            )
                            .size(12.0)
                            .color(p.muted),
                        );
                        ui.add_space(10.0);

                        labeled_input(ui, "Full Name *", &mut state.face_name_input, "e.g. Aarav Sharma", p);
                        labeled_input(ui, "Employee ID Number *", &mut state.face_emp_input, "e.g. EMP-104", p);
                        labeled_input(ui, "Email Address *", &mut state.face_email_input, "e.g. aarav@campuswalicoffee.in", p);
                        labeled_input(ui, "Mobile Number *", &mut state.face_mobile_input, "e.g. +91 98765 43210", p);
                        labeled_input(ui, "Role / Designation", &mut state.face_role_input, "Barista / Manager / Cashier", p);
                        labeled_input(ui, "Shift", &mut state.face_shift_input, "Morning / Afternoon / Evening", p);
                        labeled_input(ui, "QR Token (auto-filled from live outlet QR)", &mut state.staff_qr_input, "ATT|out-main|...", p);

                        ui.checkbox(
                            &mut state.face_consent,
                            "Staff consents to encrypted biometric template + profile storage (DPDP; zero raw photos saved).",
                        );
                        ui.add_space(8.0);

                        // Live biometric telemetry box
                        Frame::new()
                            .fill(p.surface_elev)
                            .stroke(Stroke::new(1.0, p.line))
                            .corner_radius(CornerRadius::same(R_LG))
                            .inner_margin(Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal_wrapped(|ui| {
                                    pill(
                                        ui,
                                        if state.staff_checked_in { "AUTHENTICATED" } else { "READY" },
                                        if state.staff_checked_in { PillTone::Ok } else { PillTone::Neutral },
                                        p,
                                    );
                                    if let Some(sim) = state.face_last_similarity_x1000 {
                                        let ok = sim >= state.face_cfg.identify_threshold_x1000;
                                        pill(
                                            ui,
                                            &format!("Match {sim}/1000"),
                                            if ok { PillTone::Ok } else { PillTone::Bad },
                                            p,
                                        );
                                    }
                                    if let Some(live) = state.face_last_liveness_x1000 {
                                        pill(
                                            ui,
                                            &format!("Live {live}/1000"),
                                            if live >= state.face_cfg.liveness_threshold_x1000 {
                                                PillTone::Ok
                                            } else {
                                                PillTone::Warn
                                            },
                                            p,
                                        );
                                    }
                                    if let Some(qual) = state.face_last_quality_x1000 {
                                        pill(ui, &format!("Qual {qual}/1000"), PillTone::Info, p);
                                    }
                                    if state.face_last_samples > 0 {
                                        pill(ui, &format!("{} sample(s)", state.face_last_samples), PillTone::Neutral, p);
                                    }
                                });
                                ui.add_space(5.0);
                                ui.label(RichText::new(&state.face_status_label).size(12.2).color(p.ink));
                                ui.label(
                                    RichText::new(format!("Active Source: {}", state.face_last_source))
                                        .size(11.5)
                                        .color(p.muted),
                                );
                            });

                        ui.add_space(12.0);
                        ui.horizontal_wrapped(|ui| {
                            if btn_primary(ui, "Enroll Face (Auto 5-Angle)", p, 42.0).clicked() {
                                match state.prepare_face_enroll_draft() {
                                    Ok(draft) => {
                                        let req = FaceCaptureRequest::from_cfg(
                                            "enroll",
                                            &draft.emp_code,
                                            &state.face_cfg,
                                        );
                                        if let Err(err) = launch_live_face_capture(&req) {
                                            state.face_status_label = err.clone();
                                            state.push_toast(ToastKind::Info, err);
                                        }
                                    }
                                    Err(msg) => {
                                        state.face_status_label = msg.to_owned();
                                        state.push_toast(ToastKind::Warning, msg);
                                    }
                                }
                            }
                            if btn_primary(ui, "Identify & Check In (1:N)", p, 42.0).clicked() {
                                let req = FaceCaptureRequest::from_cfg("identify", "", &state.face_cfg);
                                if let Err(err) = launch_live_face_capture(&req) {
                                    state.face_status_label = err.clone();
                                    state.push_toast(ToastKind::Info, err);
                                }
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if btn_secondary(ui, "Verify Selected ID (1:1)", p, 36.0).clicked() {
                                let emp = state.face_emp_input.trim().to_ascii_uppercase();
                                if emp.is_empty() {
                                    state.push_toast(ToastKind::Error, "Enter Employee ID number first");
                                } else {
                                    let req = FaceCaptureRequest::from_cfg("verify", &emp, &state.face_cfg);
                                    if let Err(err) = launch_live_face_capture(&req) {
                                        state.face_status_label = err.clone();
                                        state.push_toast(ToastKind::Info, err);
                                    }
                                }
                            }
                            if btn_secondary(ui, "Switch Device & Auto-Sync", p, 36.0).clicked() {
                                state.simulate_device_switch_and_sync();
                            }
                            if btn_secondary(ui, "Fill Live QR", p, 36.0).clicked() {
                                state.staff_qr_input = live_qr.clone();
                            }
                            if !live_cam && btn_secondary(ui, "Stage Demo Seed (Dev)", p, 36.0).clicked() {
                                state.enrol_face_template_for_emp();
                            }
                        });
                    });

                    ui.add_space(12.0);
                    // Enrolled Staff Encrypted Vault Directory
                    glass_card(ui, p, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Enrolled Encrypted Staff").size(15.5).strong().color(p.ink));
                            pill(ui, &format!("{} record(s)", state.face_server_store.len()), PillTone::Info, p);
                        });
                        ui.add_space(6.0);
                        let mut edit_emp: Option<String> = None;
                        let mut verify_emp: Option<String> = None;
                        let mut delete_emp: Option<String> = None;
                        let entries: Vec<_> = state.face_server_store.values().cloned().collect();
                        if entries.is_empty() {
                            ui.label(RichText::new("No faces enrolled yet.").size(12.5).color(p.muted));
                        } else {
                            for env in &entries {
                                let meta = state.face_local_vault.get_meta(&env.emp_code);
                                let name = meta
                                    .map(|m| m.full_name.as_str())
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(&env.emp_code);
                                let role = meta.map(|m| m.role.as_str()).filter(|s| !s.is_empty()).unwrap_or("Staff");
                                let email = meta.map(|m| m.email.as_str()).unwrap_or("");
                                let mobile = meta.map(|m| m.mobile.as_str()).unwrap_or("");
                                let src = meta.map(|m| m.source.as_str()).unwrap_or("Encrypted Envelope");
                                let qual_note = meta
                                    .map(|m| format!("Q {} · L {} · {} samp", m.quality_x1000, m.liveness_x1000, m.samples))
                                    .unwrap_or_default();
                                Frame::new()
                                    .fill(p.surface_elev)
                                    .stroke(Stroke::new(1.0, p.line))
                                    .corner_radius(CornerRadius::same(R_MD))
                                    .inner_margin(Margin::symmetric(12, 9))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.vertical(|ui| {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.label(RichText::new(name).size(14.0).strong().color(p.ink));
                                                ui.label(
                                                    RichText::new(&env.emp_code)
                                                        .font(egui::FontId::monospace(12.0))
                                                        .color(p.coral),
                                                );
                                                pill(ui, role, PillTone::Neutral, p);
                                                pill(ui, &format!("Rev {}", env.revision), PillTone::Ok, p);
                                                pill(
                                                    ui,
                                                    if src.contains("MobileFaceNet") {
                                                        "NEURAL-192"
                                                    } else if src.contains("Camera") {
                                                        "CAMERA"
                                                    } else {
                                                        "SEED"
                                                    },
                                                    if src.contains("MobileFaceNet") || src.contains("Camera") {
                                                        PillTone::Ok
                                                    } else {
                                                        PillTone::Warn
                                                    },
                                                    p,
                                                );
                                            });
                                            if !email.is_empty() || !mobile.is_empty() {
                                                ui.label(
                                                    RichText::new(format!("{email}  ·  {mobile}"))
                                                        .size(11.8)
                                                        .color(p.ink),
                                                );
                                            }
                                            ui.label(
                                                RichText::new(format!("{src} · {qual_note} · {}", env.device_id))
                                                    .size(11.2)
                                                    .color(p.muted),
                                            );
                                            ui.add_space(4.0);
                                            ui.horizontal_wrapped(|ui| {
                                                if btn_secondary(ui, "Edit", p, 28.0).clicked() {
                                                    edit_emp = Some(env.emp_code.clone());
                                                }
                                                if btn_secondary(ui, "Verify 1:1", p, 28.0).clicked() {
                                                    verify_emp = Some(env.emp_code.clone());
                                                }
                                                if btn_danger(ui, "Revoke", p, 28.0).clicked() {
                                                    delete_emp = Some(env.emp_code.clone());
                                                }
                                            });
                                        });
                                    });
                                ui.add_space(5.0);
                            }
                        }
                        if let Some(code) = edit_emp {
                            state.load_face_profile_into_form(&code);
                        }
                        if let Some(code) = verify_emp {
                            state.face_emp_input = code.clone();
                            let req = FaceCaptureRequest::from_cfg("verify", &code, &state.face_cfg);
                            if let Err(err) = launch_live_face_capture(&req) {
                                state.push_toast(ToastKind::Info, err);
                            }
                        }
                        if let Some(code) = delete_emp {
                            state.revoke_face_template_for_emp(&code);
                        }
                    });

                    ui.add_space(12.0);
                    // Attendance Session Register + CSV Export (Smart-Attendance parity)
                    glass_card(ui, p, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Attendance Register (Once / Shift)").size(15.5).strong().color(p.ink));
                            pill(ui, &format!("{} entry(s)", state.face_local_vault.attendance_log.len()), PillTone::Info, p);
                            if btn_secondary(ui, "Copy CSV", p, 28.0).clicked() {
                                let csv = state.face_local_vault.attendance_csv();
                                ui.ctx().copy_text(csv);
                                state.push_toast(ToastKind::Success, "Attendance Register CSV copied");
                            }
                        });
                        ui.add_space(6.0);
                        if state.face_local_vault.attendance_log.is_empty() {
                            ui.label(
                                RichText::new("No attendance marks yet — scan a face via 1:N Identify or 1:1 Verify.")
                                    .size(12.0)
                                    .color(p.muted),
                            );
                        } else {
                            for rec in state.face_local_vault.attendance_log.iter().rev().take(12) {
                                Frame::new()
                                    .fill(p.surface_elev)
                                    .stroke(Stroke::new(1.0, p.line))
                                    .corner_radius(CornerRadius::same(R_MD))
                                    .inner_margin(Margin::symmetric(12, 7))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(RichText::new(&rec.full_name).size(13.0).strong().color(p.ink));
                                            ui.label(RichText::new(&rec.emp_code).font(egui::FontId::monospace(11.5)).color(p.coral));
                                            pill(ui, &rec.shift, PillTone::Neutral, p);
                                            pill(ui, &format!("{} ({}ms)", rec.engine, rec.inference_ms), PillTone::Ok, p);
                                            pill(ui, &format!("Sim {}", rec.similarity_x1000), PillTone::Info, p);
                                        });
                                    });
                                ui.add_space(4.0);
                            }
                        }
                    });
                };

                if wide {
                    let gap = 16.0;
                    let col_w = ((avail - 48.0 - gap) * 0.5).max(300.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        ui.vertical(|ui| {
                            ui.set_width(col_w);
                            render_qr_panel(ui, state);
                        });
                        ui.vertical(|ui| {
                            ui.set_width(col_w);
                            render_face_panel(ui, state);
                        });
                    });
                } else {
                    render_qr_panel(ui, state);
                    ui.add_space(12.0);
                    render_face_panel(ui, state);
                }
            });
        });
}
