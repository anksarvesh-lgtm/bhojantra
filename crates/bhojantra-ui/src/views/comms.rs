//! Communications, Integrations & Notifications: Brevo/SMTP/Mailgun Email,
//! Twilio/Vonage SMS, BHOJANTRA Messaging Gateway (desktop-only),
//! payment webhook HMAC, Google Sheets Sync, Templates, Outbox & Alerts.

use crate::theme::{Palette, R_MD};
#[cfg(not(target_os = "android"))]
use crate::widgets::btn_danger;
use crate::widgets::{
    btn_primary, btn_secondary, chip_tab, glass_card, pill, section_header, PillTone,
};
use egui::{Align, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
#[cfg(not(target_os = "android"))]
use bhojantra_core::WhatsAppAccount;
use bhojantra_core::{AppState, ToastKind};

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(
        ui,
        "Communications & Integrations",
        "Email, SMS, Desktop Messaging Gateway, online webhooks, Sheets sync & alerts.",
        p,
    );
    ui.add_space(10.0);

    ui.horizontal_wrapped(|ui| {
        for (idx, lbl) in [(0, "Channels"), (1, "Templates"), (2, "Outbox"), (3, "Alerts")] {
            if chip_tab(ui, lbl, state.comms_tab == idx, p).clicked() {
                state.comms_tab = idx;
            }
        }
    });
    ui.add_space(10.0);

    match state.comms_tab {
        0 => {
            #[cfg(not(target_os = "android"))]
            {
                render_runtime_banner(ui, state, p);
                ui.add_space(10.0);
            }
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Email & SMS Providers").size(15.5).strong().color(p.ink));
                ui.add_space(6.0);
                ui.checkbox(&mut state.comms.email_enabled, format!("Email ({}) — {}", state.comms.email_provider, state.comms.email_from));
                ui.horizontal(|ui| {
                    for prov in ["Brevo", "SMTP", "Mailgun"] {
                        if chip_tab(ui, prov, state.comms.email_provider == prov, p).clicked() {
                            state.comms.email_provider = prov.into();
                        }
                    }
                });
                ui.add_space(6.0);
                ui.checkbox(&mut state.comms.sms_enabled, format!("SMS ({})", state.comms.sms_provider));
                ui.horizontal(|ui| {
                    for prov in ["Twilio", "Vonage"] {
                        if chip_tab(ui, prov, state.comms.sms_provider == prov, p).clicked() {
                            state.comms.sms_provider = prov.into();
                        }
                    }
                });
                #[cfg(not(target_os = "android"))]
                {
                    ui.checkbox(
                        &mut state.comms.whatsapp_enabled,
                        format!("{} ({})", bhojantra_core::brand::MESSAGING_GATEWAY_LABEL, state.comms.whatsapp_sender),
                    );
                }
                #[cfg(target_os = "android")]
                ui.label(RichText::new("Desktop Messaging Gateway is disabled on Android.").size(12.5).color(p.muted));
                ui.separator();
                ui.checkbox(&mut state.comms.razorpay_enabled, "Razorpay UPI / Webhook HMAC-SHA256 verification");
                ui.checkbox(&mut state.comms.firebase_auth_enabled, "Firebase Google Auth federation");
                ui.checkbox(&mut state.comms.sheets_sync_enabled, format!("Google Sheets Sync ({})", state.comms.sheets_target_name));
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut state.draft_comms_recipient).desired_width(200.0));
                    ui.add(egui::TextEdit::singleline(&mut state.draft_comms_subject).desired_width(200.0));
                    if btn_primary(ui, "Test Email", p, 32.0).clicked() {
                        let ch = format!("Email ({})", state.comms.email_provider);
                        state.dispatch_test_comms(&ch);
                    }
                    #[cfg(not(target_os = "android"))]
                    if btn_secondary(ui, "Test Gateway", p, 32.0).clicked() {
                        state.dispatch_test_comms(bhojantra_core::brand::MESSAGING_GATEWAY_LABEL);
                    }
                    #[cfg(not(target_os = "android"))]
                    if btn_secondary(ui, "Sync Bot Menu", p, 32.0).clicked() {
                        state.push_toast(ToastKind::Success, "Queued POST /v1/messaging/bot/sync-menu");
                    }
                    if btn_secondary(ui, "Sync Sheets", p, 32.0).clicked() {
                        state.comms.sheets_last_sync = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
                        state.push_toast(ToastKind::Success, "Google Sheets sync queued");
                    }
                });
            });
        }
        1 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Message Templates").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for t in &mut state.message_templates {
                    row_card(ui, p, |ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&t.key).font(egui::FontId::monospace(12.5)).strong().color(p.ink));
                                pill(ui, &t.channel, PillTone::Info, p);
                            });
                            ui.add(egui::TextEdit::singleline(&mut t.subject).desired_width(360.0));
                            ui.add(egui::TextEdit::singleline(&mut t.body).desired_width(480.0));
                        });
                    });
                }
            });
        }
        2 => {
            glass_card(ui, p, |ui| {
                ui.label(RichText::new("Dispatch Outbox").size(15.5).strong().color(p.ink));
                ui.add_space(8.0);
                for m in &state.outbox {
                    row_card(ui, p, |ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!("{} · {}", m.channel, m.subject)).strong().color(p.ink));
                            ui.label(RichText::new(format!("To {} · {}", m.recipient, m.time)).size(12.5).color(p.muted));
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, &m.status, if m.status == "Sent" { PillTone::Ok } else { PillTone::Info }, p);
                        });
                    });
                }
            });
        }
        _ => {
            glass_card(ui, p, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("In-App Notifications").size(15.5).strong().color(p.ink));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if btn_secondary(ui, "Mark All Read", p, 28.0).clicked() {
                            for n in &mut state.notifications { n.unread = false; }
                        }
                    });
                });
                ui.add_space(8.0);
                for n in &mut state.notifications {
                    row_card(ui, p, |ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&n.title).strong().color(p.ink));
                            ui.label(RichText::new(format!("{} · {}", n.body, n.time)).size(12.5).color(p.muted));
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            pill(ui, if n.unread { "Unread" } else { "Read" }, if n.unread { PillTone::Warn } else { PillTone::Neutral }, p);
                        });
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
            ui.horizontal_wrapped(body);
        });
    ui.add_space(6.0);
}

#[cfg(not(target_os = "android"))]
pub fn render_openwa_accounts_card(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("WhatsApp Accounts (OpenWA)")
                    .size(15.5)
                    .strong()
                    .color(p.ink),
            );
            pill(
                ui,
                if state.comms.openwa_mode == "openwa" {
                    "OPENWA LIVE"
                } else {
                    "DRY RUN"
                },
                if state.comms.openwa_mode == "openwa" {
                    PillTone::Ok
                } else {
                    PillTone::Warn
                },
                p,
            );
            pill(
                ui,
                &format!("{} Linked/Staged", state.comms.openwa_accounts.len()),
                PillTone::Info,
                p,
            );
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "Add a WhatsApp session for each outlet number. Connect bhojantra-server + OpenWA (127.0.0.1:2785) to scan live QR codes or request 8-char pairing codes.",
            )
            .size(12.5)
            .color(p.muted),
        );
        ui.add_space(8.0);

        // Add WhatsApp Account form
        Frame::new()
            .fill(p.surface_elev)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(R_MD))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("ADD WHATSAPP ACCOUNT").size(11.5).strong().color(p.coral_ink));
                ui.add_space(5.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Label:").size(12.5).color(p.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.comms.draft_wa_label)
                            .hint_text("e.g. CWC Counter")
                            .desired_width(150.0),
                    );
                    ui.label(RichText::new("Session ID:").size(12.5).color(p.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.comms.draft_wa_session)
                            .hint_text("e.g. cwc-main")
                            .desired_width(130.0),
                    );
                    ui.label(RichText::new("Phone:").size(12.5).color(p.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.comms.draft_wa_phone)
                            .hint_text("+91 98765 43210")
                            .desired_width(135.0),
                    );
                    if btn_primary(ui, "+ Add WhatsApp Account", p, 30.0).clicked() {
                        let sname = state.comms.draft_wa_session.trim().to_owned();
                        let valid_name = (3..=50).contains(&sname.len())
                            && sname.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
                        let digits: String = state
                            .comms
                            .draft_wa_phone
                            .chars()
                            .filter(|c| c.is_ascii_digit())
                            .collect();
                        let valid_phone = digits.is_empty() || (6..=15).contains(&digits.len());
                        let dup = state
                            .comms
                            .openwa_accounts
                            .iter()
                            .any(|a| a.session_name.eq_ignore_ascii_case(&sname));
                        if !valid_name {
                            state.push_toast(
                                ToastKind::Error,
                                "Session ID must be 3-50 letters, digits, or hyphens (e.g. cwc-main).",
                            );
                        } else if !valid_phone {
                            state.push_toast(
                                ToastKind::Error,
                                "Enter 6-15 digits with country code (e.g. +91 98765 43210).",
                            );
                        } else if dup {
                            state.push_toast(ToastKind::Error, format!("Session '{sname}' already exists."));
                        } else {
                            let label = if state.comms.draft_wa_label.trim().is_empty() {
                                sname.clone()
                            } else {
                                state.comms.draft_wa_label.trim().to_owned()
                            };
                            let phone = if state.comms.draft_wa_phone.trim().is_empty() {
                                String::new()
                            } else {
                                state.comms.draft_wa_phone.trim().to_owned()
                            };
                            let is_first = state.comms.openwa_accounts.is_empty();
                            if is_first {
                                state.comms.openwa_session_id = sname.clone();
                            }
                            state.comms.openwa_accounts.push(WhatsAppAccount {
                                id: sname.clone(),
                                session_name: sname.clone(),
                                display_label: label,
                                phone_number: phone,
                                outlet_id: state.selected_outlet_id.clone(),
                                status: "pending_pair".into(),
                                pairing_code: None,
                                is_default: is_first,
                            });
                            state.comms.draft_wa_label.clear();
                            state.comms.draft_wa_session.clear();
                            state.comms.draft_wa_phone.clear();
                            state.push_toast(
                                ToastKind::Success,
                                format!("Added '{sname}' — queued POST /v1/messaging/openwa/sessions"),
                            );
                        }
                    }
                });
            });

        ui.add_space(8.0);
        if state.comms.openwa_accounts.is_empty() {
            ui.label(RichText::new("No WhatsApp accounts configured yet. Add one above.").size(12.0).color(p.muted));
            return;
        }

        let mut set_default_id: Option<String> = None;
        let mut remove_id: Option<String> = None;
        let mut queued_toast: Option<(ToastKind, String)> = None;

        for acct in &mut state.comms.openwa_accounts {
            row_card(ui, p, |ui| {
                ui.vertical(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&acct.display_label).strong().color(p.ink));
                        ui.label(
                            RichText::new(format!("({})", acct.session_name))
                                .font(egui::FontId::monospace(11.5))
                                .color(p.muted),
                        );
                        if acct.is_default {
                            pill(ui, "DEFAULT", PillTone::Ok, p);
                        }
                        let tone = match acct.status.as_str() {
                            "connected" => PillTone::Ok,
                            "qr_ready" | "pairing_code" => PillTone::Info,
                            "stopped" | "logged_out" => PillTone::Bad,
                            _ => PillTone::Warn,
                        };
                        pill(ui, &acct.status.replace('_', " ").to_uppercase(), tone, p);
                    });
                    let phone_txt = if acct.phone_number.is_empty() { "No phone set" } else { acct.phone_number.as_str() };
                    ui.label(
                        RichText::new(format!("{} · Outlet {}", phone_txt, acct.outlet_id))
                            .size(12.5)
                            .color(p.muted),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if acct.status == "stopped" || acct.status == "pending_pair" || acct.status == "logged_out" {
                            if btn_primary(ui, "Start", p, 26.0).clicked() {
                                acct.status = "qr_ready".into();
                                queued_toast = Some((
                                    ToastKind::Success,
                                    format!("Queued POST /v1/messaging/openwa/sessions/{}/start", acct.session_name),
                                ));
                            }
                        } else if btn_secondary(ui, "Stop", p, 26.0).clicked() {
                            acct.status = "stopped".into();
                            queued_toast = Some((
                                ToastKind::Info,
                                format!("Queued POST /v1/messaging/openwa/sessions/{}/stop", acct.session_name),
                            ));
                        }
                        if btn_secondary(ui, "Get QR", p, 26.0).clicked() {
                            acct.status = "qr_ready".into();
                            queued_toast = Some((
                                ToastKind::Info,
                                format!(
                                    "Queued GET /v1/messaging/openwa/sessions/{}/qr (requires live OpenWA)",
                                    acct.session_name
                                ),
                            ));
                        }
                        if btn_secondary(ui, "Pair Code", p, 26.0).clicked() {
                            acct.status = "pairing_code".into();
                            queued_toast = Some((
                                ToastKind::Info,
                                format!(
                                    "Queued POST /v1/messaging/openwa/sessions/{}/pairing-code (requires live OpenWA)",
                                    acct.session_name
                                ),
                            ));
                        }
                        if !acct.is_default && btn_secondary(ui, "Default", p, 26.0).clicked() {
                            set_default_id = Some(acct.id.clone());
                        }
                        if btn_secondary(ui, "Logout", p, 26.0).clicked() {
                            acct.status = "logged_out".into();
                            queued_toast = Some((
                                ToastKind::Info,
                                format!("Queued POST /v1/messaging/openwa/sessions/{}/logout", acct.session_name),
                            ));
                        }
                        if btn_danger(ui, "Remove", p, 26.0).clicked() {
                            remove_id = Some(acct.id.clone());
                        }
                    });
                });
            });
        }

        if let Some(def_id) = set_default_id {
            for a in &mut state.comms.openwa_accounts {
                a.is_default = a.id == def_id;
                if a.is_default {
                    state.comms.openwa_session_id = a.session_name.clone();
                }
            }
            queued_toast = Some((
                ToastKind::Success,
                format!("Default session set to {def_id} (POST /v1/messaging/openwa/sessions/{def_id}/default)"),
            ));
        }
        if let Some(rem_id) = remove_id {
            state.comms.openwa_accounts.retain(|a| a.id != rem_id);
            if !state.comms.openwa_accounts.iter().any(|a| a.is_default) {
                if let Some(first) = state.comms.openwa_accounts.first_mut() {
                    first.is_default = true;
                    state.comms.openwa_session_id = first.session_name.clone();
                }
            }
            queued_toast = Some((
                ToastKind::Warning,
                format!("Removed {rem_id} (DELETE /v1/messaging/openwa/sessions/{rem_id})"),
            ));
        }
        if let Some((kind, msg)) = queued_toast {
            state.push_toast(kind, msg);
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new("API key stays server-side in BHOJANTRA_OPENWA_API_KEY. Local UI stages sessions until connected to bhojantra-server + OpenWA container.")
                .size(12.0)
                .color(p.muted),
        );
    });
    ui.add_space(10.0);
    render_openwa_setup_panel(ui, state, p);
}

#[cfg(not(target_os = "android"))]
type PendingProbeResult = (
    Result<bhojantra_messaging::setup::EnvironmentProbe, String>,
    Option<bhojantra_messaging::setup::SetupPlan>,
);

#[cfg(not(target_os = "android"))]
struct OpenWaSetupUiState {
    mode: bhojantra_messaging::setup::SetupMode,
    probe: Option<bhojantra_messaging::setup::EnvironmentProbe>,
    plan: Option<bhojantra_messaging::setup::SetupPlan>,
    last_error: String,
    consent_checked: bool,
    auto_probed: bool,
    probing: bool,
    show_inline_setup: bool,
    pending_probe: std::sync::Arc<std::sync::Mutex<Option<PendingProbeResult>>>,
    runner: bhojantra_messaging::setup::OpenWaSetupRunner,
}

#[cfg(not(target_os = "android"))]
fn openwa_setup_ui() -> &'static std::sync::Mutex<OpenWaSetupUiState> {
    static STATE: std::sync::OnceLock<std::sync::Mutex<OpenWaSetupUiState>> =
        std::sync::OnceLock::new();
    STATE.get_or_init(|| {
        std::sync::Mutex::new(OpenWaSetupUiState {
            mode: bhojantra_messaging::setup::SetupMode::Node,
            probe: None,
            plan: None,
            last_error: String::new(),
            consent_checked: false,
            auto_probed: false,
            probing: false,
            show_inline_setup: false,
            pending_probe: std::sync::Arc::new(std::sync::Mutex::new(None)),
            runner: bhojantra_messaging::setup::OpenWaSetupRunner::new(),
        })
    })
}

#[cfg(not(target_os = "android"))]
fn poll_and_maybe_auto_probe(ctx: &egui::Context, force: bool, mode: bhojantra_messaging::setup::SetupMode) {
    use bhojantra_messaging::setup::{build_whatsapp_setup_plan, probe_whatsapp_environment};

    let spawn_slot = {
        let mut g = openwa_setup_ui().lock().expect("openwa ui mutex");
        // Drain completed background probe result if ready.
        let completed = g
            .pending_probe
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((res_probe, res_plan)) = completed {
            g.probing = false;
            match res_probe {
                Ok(pr) => {
                    g.probe = Some(pr);
                    g.last_error.clear();
                }
                Err(err) => g.last_error = err,
            }
            if res_plan.is_some() {
                g.plan = res_plan;
            }
        }
        if g.probing {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
            None
        } else if force || !g.auto_probed {
            g.auto_probed = true;
            g.probing = true;
            Some(g.pending_probe.clone())
        } else {
            None
        }
    };

    if let Some(slot) = spawn_slot {
        let ctx_cb = ctx.clone();
        std::thread::spawn(move || {
            let rp = probe_whatsapp_environment();
            let pl = build_whatsapp_setup_plan(mode).ok();
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some((rp, pl));
            ctx_cb.request_repaint();
        });
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
    }
}

/// Auto-configured runtime banner shown at the top of `Communications & Integrations`
/// so Node.js, Python, and OpenWA status appear immediately without manual checks.
#[cfg(not(target_os = "android"))]
fn render_runtime_banner(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let cur_mode = openwa_setup_ui().lock().expect("openwa ui mutex").mode;
    poll_and_maybe_auto_probe(ui.ctx(), false, cur_mode);
    let quick = bhojantra_messaging::setup::quick_runtime_status();
    let (probe, probing, mut show_inline) = {
        let g = openwa_setup_ui().lock().expect("openwa ui mutex");
        (g.probe.clone(), g.probing, g.show_inline_setup)
    };

    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Auto-Configured Runtime (Node.js · Python · OpenWA)")
                    .size(14.5)
                    .strong()
                    .color(p.ink),
            );
            if probing {
                pill(ui, "Auto-Checking...", PillTone::Info, p);
            }
            if let Some(ref pr) = probe {
                let node_lbl = if pr.node_meets_openwa && pr.bundled_node_used {
                    format!("Node {} (Bundled)", pr.node.version)
                } else if pr.node_meets_openwa {
                    format!("Node {} OK", pr.node.version)
                } else if pr.node.found {
                    format!("Node {} (<22.19)", pr.node.version)
                } else {
                    "Node Missing".to_owned()
                };
                pill(
                    ui,
                    &node_lbl,
                    if pr.node_meets_openwa {
                        PillTone::Ok
                    } else if pr.node.found {
                        PillTone::Warn
                    } else {
                        PillTone::Bad
                    },
                    p,
                );
                let py_lbl = if pr.python.found && pr.bundled_python_used {
                    format!("Python {} (Bundled)", pr.python.version)
                } else if pr.python.found {
                    format!("Python {} OK", pr.python.version)
                } else {
                    "Python Missing".to_owned()
                };
                pill(
                    ui,
                    &py_lbl,
                    if pr.python.found { PillTone::Ok } else { PillTone::Bad },
                    p,
                );
                pill(
                    ui,
                    if pr.bundle_ready || quick.bundle_found { "OpenWA Bundle Ready" } else { "Bundle Missing" },
                    if pr.bundle_ready || quick.bundle_found { PillTone::Ok } else { PillTone::Warn },
                    p,
                );
                pill(
                    ui,
                    if pr.openwa_healthy { "OpenWA :2785 Live" } else { "OpenWA Standby" },
                    if pr.openwa_healthy { PillTone::Ok } else { PillTone::Warn },
                    p,
                );
            } else {
                pill(
                    ui,
                    if quick.node_found { "Node Bundled" } else { "Node Detecting..." },
                    if quick.node_found { PillTone::Ok } else { PillTone::Info },
                    p,
                );
                pill(
                    ui,
                    if quick.python_found { "Python Bundled" } else { "Python Detecting..." },
                    if quick.python_found { PillTone::Ok } else { PillTone::Info },
                    p,
                );
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Bundled Node.js and Python auto-load automatically with zero manual setup (OpenWA loopback 127.0.0.1:2785, updates disabled).")
                    .size(12.2)
                    .color(p.muted),
            );
            if btn_secondary(
                ui,
                if show_inline { "Hide Setup Details" } else { "Show Setup Details" },
                p,
                26.0,
            )
            .clicked()
            {
                show_inline = !show_inline;
                openwa_setup_ui().lock().expect("openwa ui mutex").show_inline_setup = show_inline;
            }
        });
    });

    if show_inline {
        ui.add_space(8.0);
        render_openwa_setup_panel(ui, state, p);
    }
}

/// Desktop-only pre-planned Python + Node.js / Docker auto-setup panel for OpenWA
/// (WhatsApp). Auto-probes bundled/system Node.js and Python on first open with zero
/// manual clicks; strictly excluded from Android builds.
#[cfg(not(target_os = "android"))]
pub fn render_openwa_setup_panel(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    use bhojantra_messaging::setup::{find_openwa_adapter_dir, SetupMode};

    let cur_mode = openwa_setup_ui().lock().expect("openwa ui mutex").mode;
    poll_and_maybe_auto_probe(ui.ctx(), false, cur_mode);

    let (mode, probe, plan, last_error, mut consent_checked, probing, snap) = {
        let g = openwa_setup_ui().lock().expect("openwa ui mutex");
        (
            g.mode,
            g.probe.clone(),
            g.plan.clone(),
            g.last_error.clone(),
            g.consent_checked,
            g.probing,
            g.runner.snapshot(),
        )
    };
    if snap.running {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
    }

    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("WhatsApp Auto-Setup (Node.js · Python · OpenWA Desktop)")
                    .size(15.5)
                    .strong()
                    .color(p.ink),
            );
            if probing {
                pill(ui, "Auto-Checking...", PillTone::Info, p);
            }
            if let Some(ref pr) = probe {
                pill(
                    ui,
                    if pr.os == "darwin" { "macOS" } else if pr.os == "win32" { "Windows" } else { &pr.os },
                    PillTone::Info,
                    p,
                );
                pill(
                    ui,
                    if pr.python.found && pr.bundled_python_used {
                        "Python OK (Bundled)"
                    } else if pr.python.found {
                        "Python OK"
                    } else {
                        "Python Missing"
                    },
                    if pr.python.found { PillTone::Ok } else { PillTone::Bad },
                    p,
                );
                pill(
                    ui,
                    if pr.node_meets_openwa && pr.bundled_node_used {
                        "Node OK (>=22.19 · Bundled)"
                    } else if pr.node_meets_openwa {
                        "Node OK (>=22.19)"
                    } else if pr.node.found {
                        "Node Outdated (<22.19)"
                    } else {
                        "Node Missing"
                    },
                    if pr.node_meets_openwa {
                        PillTone::Ok
                    } else if pr.node.found {
                        PillTone::Warn
                    } else {
                        PillTone::Bad
                    },
                    p,
                );
                pill(
                    ui,
                    if pr.bundle_ready { "Bundle Ready" } else if pr.docker.found { "Docker OK" } else { "Docker Optional" },
                    if pr.bundle_ready || pr.docker.found { PillTone::Ok } else { PillTone::Warn },
                    p,
                );
                pill(
                    ui,
                    if pr.openwa_healthy { "OpenWA :2785 Live" } else { "OpenWA Offline" },
                    if pr.openwa_healthy { PillTone::Ok } else { PillTone::Warn },
                    p,
                );
            } else {
                pill(ui, "Auto-Probing...", PillTone::Info, p);
            }
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "Auto-loads bundled Node.js & Python immediately on open. If missing or outdated (<22.19), pre-selects latest Node.js LTS via Homebrew (macOS) or winget (Windows), bound strictly to 127.0.0.1:2785.",
            )
            .size(12.2)
            .color(p.muted),
        );
        ui.add_space(8.0);

        // Mode selector + Environment Check
        let mut new_mode = mode;
        let mut do_probe = false;
        let mut do_copy_path = false;
        ui.horizontal_wrapped(|ui| {
            if chip_tab(ui, "Node.js Latest (Default)", mode == SetupMode::Node, p).clicked() {
                new_mode = SetupMode::Node;
            }
            if chip_tab(ui, "Docker", mode == SetupMode::Docker, p).clicked() {
                new_mode = SetupMode::Docker;
            }
            if btn_secondary(ui, "Re-check Environment", p, 30.0).clicked() {
                do_probe = true;
            }
            if btn_secondary(ui, "Copy Adapter Folder", p, 30.0).clicked() {
                do_copy_path = true;
            }
        });
        if new_mode != mode {
            {
                let mut g = openwa_setup_ui().lock().expect("openwa ui mutex");
                g.mode = new_mode;
            }
            poll_and_maybe_auto_probe(ui.ctx(), true, new_mode);
        }
        if do_probe {
            poll_and_maybe_auto_probe(ui.ctx(), true, new_mode);
            state.push_toast(ToastKind::Info, "Re-checking Node.js, Python & OpenWA in background...");
        }
        if do_copy_path {
            if let Some(dir) = find_openwa_adapter_dir() {
                ui.ctx().copy_text(dir.display().to_string());
                state.push_toast(ToastKind::Success, "Copied native/adapters/openwa path");
            } else {
                state.push_toast(ToastKind::Error, "Adapter folder not found");
            }
        }

        if !last_error.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(&last_error).size(12.2).color(p.bad_ink));
        }

        // Pre-planned steps list
        if let Some(ref pl) = plan {
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!(
                    "PRE-PLANNED STEPS ({} · {})",
                    pl.mode.to_uppercase(),
                    pl.steps.len()
                ))
                .size(11.5)
                .strong()
                .color(p.coral_ink),
            );
            ui.add_space(4.0);
            for (idx, step) in pl.steps.iter().enumerate() {
                Frame::new()
                    .fill(p.surface_elev)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(R_MD))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!("{}. {}", idx + 1, step.title))
                                    .size(12.8)
                                    .strong()
                                    .color(p.ink),
                            );
                            if step.status == "skip_ready" {
                                pill(ui, "READY", PillTone::Ok, p);
                            } else if step.manual_only {
                                pill(ui, "MANUAL", PillTone::Bad, p);
                            } else if step.requires_elevation {
                                pill(ui, "OS PASSWORD / UAC", PillTone::Warn, p);
                            } else {
                                pill(ui, "AUTO", PillTone::Info, p);
                            }
                        });
                        ui.label(
                            RichText::new(&step.command_display)
                                .font(egui::FontId::monospace(11.5))
                                .color(p.muted),
                        );
                        if !step.note.is_empty() {
                            ui.label(RichText::new(&step.note).size(11.8).color(p.muted));
                        }
                    });
                ui.add_space(4.0);
            }
        }

        // Explicit consent & runner buttons
        ui.add_space(6.0);
        if ui
            .checkbox(
                &mut consent_checked,
                "I approve running the listed install/upgrade commands above (Node.js LTS via macOS brew / Windows winget, or Docker).",
            )
            .changed()
        {
            openwa_setup_ui().lock().expect("openwa ui mutex").consent_checked = consent_checked;
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if snap.running {
                if btn_danger(ui, "Cancel Running Setup", p, 32.0).clicked() {
                    let _ = openwa_setup_ui().lock().unwrap_or_else(|e| e.into_inner()).runner.cancel();
                }
                let (sp_rect, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                crate::motion::draw_spinner(
                    ui.ctx(),
                    ui.painter(),
                    sp_rect.center(),
                    7.5,
                    p.coral,
                    crate::motion::is_reduced_motion(ui.ctx()),
                );
                pill(ui, "Running...", PillTone::Info, p);
            } else {
                if btn_secondary(ui, "Preview Plan (Dry Run)", p, 32.0).clicked() {
                    let res = openwa_setup_ui()
                        .lock()
                        .expect("openwa ui mutex")
                        .runner
                        .start(new_mode, true, false);
                    if let Err(e) = res {
                        state.push_toast(ToastKind::Error, e);
                    }
                }
                if consent_checked {
                    if btn_primary(ui, "Run Auto-Setup (Install & Start)", p, 32.0).clicked() {
                        let res = openwa_setup_ui()
                            .lock()
                            .expect("openwa ui mutex")
                            .runner
                            .start(new_mode, false, true);
                        match res {
                            Ok(()) => state.push_toast(
                                ToastKind::Success,
                                "Started pre-planned OpenWA Python setup",
                            ),
                            Err(e) => state.push_toast(ToastKind::Error, e),
                        }
                    }
                } else {
                    pill(ui, "Tick approval above to install", PillTone::Warn, p);
                }
            }
        });

        // Live streaming log console
        if !snap.summary.is_empty() || !snap.logs.is_empty() {
            ui.add_space(8.0);
            if !snap.summary.is_empty() {
                ui.label(
                    RichText::new(&snap.summary)
                        .size(12.5)
                        .strong()
                        .color(if snap.exit_code == Some(0) {
                            p.ok_ink
                        } else if snap.running {
                            p.ink
                        } else {
                            p.warn_ink
                        }),
                );
                ui.add_space(4.0);
            }
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt("openwa_setup_logs")
                        .max_height(180.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in &snap.logs {
                                ui.label(
                                    RichText::new(line)
                                        .font(egui::FontId::monospace(11.5))
                                        .color(p.ink),
                                );
                            }
                        });
                });
        }
    });
}
