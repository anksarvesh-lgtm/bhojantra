//! Desktop-only embedded OpenWA Engine panel (Loading / Port-in-Use / Error /
//! Ready states, Restart button, auto-signed-in native dashboard trigger,
//! direct API actions that need no dashboard, and verified webhook feed).

#![cfg(not(target_os = "android"))]

use crate::openwa_bridge::{self, OpenWaQrSnapshot};
use crate::theme::{Palette, R_MD};
use crate::widgets::{btn_danger, btn_primary, btn_secondary, glass_card, pill, PillTone};
use bhojantra_core::{AppState, ToastKind};
use bhojantra_messaging::supervisor::SupervisorPhase;
use egui::{Color32, ColorImage, CornerRadius, Frame, Margin, RichText, ScrollArea, Stroke, TextureHandle, TextureOptions, Ui};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Default)]
struct PanelDraft {
    session_name: String,
    phone: String,
    text: String,
    media_kind: usize, // 0=image, 1=video, 2=audio
    media_url: String,
    last_output: String,
    busy: bool,
    show_logs: bool,
    qr_polling: bool,
    qr_status: String,
    qr_session_id: String,
    qr_connected_label: String,
    qr_png_bytes: Option<Vec<u8>>,
    qr_texture_dirty: bool,
    qr_last_poll: Option<Instant>,
    auto_dashboard_opened: bool,
}

fn qr_tex_cell() -> &'static Mutex<Option<TextureHandle>> {
    static TEX: OnceLock<Mutex<Option<TextureHandle>>> = OnceLock::new();
    TEX.get_or_init(|| Mutex::new(None))
}

fn decode_base64_std(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a') + 26),
            b'0'..=b'9' => Some(u32::from(b - b'0') + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        .collect();
    if clean.is_empty() || clean.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.chunks_exact(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let p2 = chunk[2] == b'=';
        let p3 = chunk[3] == b'=';
        let c = if p2 { 0 } else { val(chunk[2])? };
        let d = if p3 { 0 } else { val(chunk[3])? };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xFF) as u8);
        if !p2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if !p3 {
            out.push((n & 0xFF) as u8);
        }
    }
    Some(out)
}

fn decode_qr_data_url(data_url: &str) -> Option<Vec<u8>> {
    let b64 = data_url
        .split_once("base64,")
        .map(|(_, rest)| rest)
        .unwrap_or(data_url);
    decode_base64_std(b64)
}

fn spawn_qr_poll(ctx: &egui::Context, session_name: String) {
    let ctx_cb = ctx.clone();
    {
        let mut d = draft_cell().lock().unwrap_or_else(|e| e.into_inner());
        d.busy = true;
        d.qr_last_poll = Some(Instant::now());
        if d.qr_status.is_empty() {
            d.qr_status = "initializing".to_owned();
        }
    }
    std::thread::spawn(move || {
        let res: Result<OpenWaQrSnapshot, String> = openwa_bridge::ensure_and_poll_qr(&session_name);
        let mut d = draft_cell().lock().unwrap_or_else(|e| e.into_inner());
        match res {
            Ok(snap) => {
                d.qr_session_id = snap.session_id;
                d.qr_status = snap.status.clone();
                if snap.status == "ready" {
                    d.qr_polling = false;
                    d.qr_png_bytes = None;
                    d.qr_texture_dirty = true;
                    let who = snap
                        .push_name
                        .or(snap.phone)
                        .unwrap_or_else(|| "WhatsApp Linked".to_owned());
                    d.qr_connected_label = who.clone();
                    d.last_output = format!("WhatsApp connected: {who}");
                } else if let Some(url) = snap.qr_data_url {
                    if let Some(png) = decode_qr_data_url(&url) {
                        d.qr_png_bytes = Some(png);
                        d.qr_texture_dirty = true;
                        d.last_output = "Scan the QR code with WhatsApp -> Linked Devices -> Link a Device.".to_owned();
                    }
                } else {
                    d.last_output = format!("Session status: {} — generating QR code…", snap.status);
                }
            }
            Err(e) => {
                d.last_output = format!("QR fetch status: {e}");
            }
        }
        d.busy = false;
        ctx_cb.request_repaint();
    });
}

fn draft_cell() -> &'static Mutex<PanelDraft> {
    static CELL: OnceLock<Mutex<PanelDraft>> = OnceLock::new();
    CELL.get_or_init(|| {
        Mutex::new(PanelDraft {
            session_name: "cwc-main".to_owned(),
            phone: "+91".to_owned(),
            text: "Hello from Campus wali coffee!".to_owned(),
            media_kind: 0,
            media_url: String::new(),
            last_output: String::new(),
            busy: false,
            show_logs: false,
            qr_polling: false,
            qr_status: String::new(),
            qr_session_id: String::new(),
            qr_connected_label: String::new(),
            qr_png_bytes: None,
            qr_texture_dirty: false,
            qr_last_poll: None,
            auto_dashboard_opened: false,
        })
    })
}

fn now_key(prefix: &str) -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{prefix}-{ms}")
}

fn spawn_action<F>(ctx: &egui::Context, f: F)
where
    F: FnOnce() -> Result<String, String> + Send + 'static,
{
    let ctx_cb = ctx.clone();
    {
        let mut d = draft_cell().lock().unwrap_or_else(|e| e.into_inner());
        d.busy = true;
    }
    std::thread::spawn(move || {
        let out = match f() {
            Ok(s) => s,
            Err(e) => format!("ERROR: {e}"),
        };
        let mut d = draft_cell().lock().unwrap_or_else(|e| e.into_inner());
        d.last_output = out;
        d.busy = false;
        ctx_cb.request_repaint();
    });
}

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let snap = openwa_bridge::snapshot();
    openwa_bridge::sync_tray_label(&snap.phase);

    if matches!(snap.phase, SupervisorPhase::Starting { .. }) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }

    glass_card(ui, p, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("WhatsApp (OpenWA)")
                    .size(17.0)
                    .strong()
                    .color(p.ink),
            );
            let (label, tone) = match &snap.phase {
                SupervisorPhase::Ready { port, .. } => (format!("READY · 127.0.0.1:{port}"), PillTone::Ok),
                SupervisorPhase::Starting { elapsed_secs, .. } => (format!("STARTING ({elapsed_secs}s)…"), PillTone::Warn),
                SupervisorPhase::PortInUse { requested_port, .. } => (format!("PORT {requested_port} IN USE"), PillTone::Bad),
                SupervisorPhase::Crashed { .. } => ("CRASHED".to_owned(), PillTone::Bad),
                SupervisorPhase::MissingBundle { .. } => ("BUNDLE MISSING".to_owned(), PillTone::Warn),
                SupervisorPhase::Error { .. } => ("ERROR".to_owned(), PillTone::Bad),
                SupervisorPhase::Stopped => ("STOPPED".to_owned(), PillTone::Neutral),
            };
            pill(ui, &label, tone, p);
        });
        ui.add_space(6.0);

        match &snap.phase {
            SupervisorPhase::Starting { port, elapsed_secs } => {
                Frame::new()
                    .fill(p.surface_elev)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(R_MD))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(format!("Starting bundled OpenWA on http://127.0.0.1:{port}… ({elapsed_secs}s)"))
                                        .size(13.5)
                                        .strong()
                                        .color(p.ink),
                                );
                                ui.label(
                                    RichText::new("No Docker, Node, or terminal needed. First launch creates local SQLite DB & CSPRNG keys.")
                                        .size(12.2)
                                        .color(p.muted),
                                );
                            });
                        });
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if btn_secondary(ui, "Restart", p, 30.0).clicked() {
                                openwa_bridge::restart_openwa(false);
                                state.push_toast(ToastKind::Info, "Restarting OpenWA engine…");
                            }
                            if btn_danger(ui, "Stop", p, 30.0).clicked() {
                                openwa_bridge::stop_openwa_sync();
                            }
                        });
                    });
            }
            SupervisorPhase::PortInUse {
                requested_port,
                suggested_port,
                detail,
            } => {
                Frame::new()
                    .fill(p.bad_bg)
                    .stroke(Stroke::new(1.0, p.bad))
                    .corner_radius(CornerRadius::same(R_MD))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.label(RichText::new(format!("Port {requested_port} is already in use")).size(14.0).strong().color(p.bad));
                        ui.label(RichText::new(detail).size(12.5).color(p.ink));
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if btn_primary(ui, &format!("Use Free Port {suggested_port}"), p, 32.0).clicked() {
                                openwa_bridge::restart_openwa(true);
                                state.push_toast(ToastKind::Info, format!("Starting OpenWA on free port {suggested_port}…"));
                            }
                            if btn_secondary(ui, &format!("Retry Port {requested_port}"), p, 32.0).clicked() {
                                openwa_bridge::restart_openwa(false);
                            }
                        });
                    });
            }
            SupervisorPhase::Crashed { exit_code, detail, .. } => {
                Frame::new()
                    .fill(p.bad_bg)
                    .stroke(Stroke::new(1.0, p.bad))
                    .corner_radius(CornerRadius::same(R_MD))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        let code_txt = exit_code.map(|c| c.to_string()).unwrap_or_else(|| "signal".to_owned());
                        ui.label(RichText::new(format!("OpenWA exited ({code_txt})")).size(14.0).strong().color(p.bad));
                        ui.label(RichText::new(detail).size(12.5).color(p.ink));
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if btn_primary(ui, "Restart OpenWA", p, 32.0).clicked() {
                                openwa_bridge::restart_openwa(false);
                                state.push_toast(ToastKind::Info, "Restarting OpenWA…");
                            }
                            if btn_secondary(ui, "Restart on Free Port", p, 32.0).clicked() {
                                openwa_bridge::restart_openwa(true);
                            }
                        });
                    });
            }
            SupervisorPhase::Error { detail } | SupervisorPhase::MissingBundle { detail } => {
                Frame::new()
                    .fill(p.warn_bg)
                    .stroke(Stroke::new(1.0, p.warn))
                    .corner_radius(CornerRadius::same(R_MD))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.label(RichText::new(detail).size(12.8).color(p.ink));
                        ui.add_space(8.0);
                        if btn_primary(ui, "Retry Start", p, 32.0).clicked() {
                            openwa_bridge::restart_openwa(false);
                        }
                    });
            }
            SupervisorPhase::Stopped => {
                ui.label(
                    RichText::new("Engine is stopped. Click Start to launch the bundled local WhatsApp gateway (127.0.0.1 only).")
                        .size(12.5)
                        .color(p.muted),
                );
                ui.add_space(6.0);
                if btn_primary(ui, "Start OpenWA", p, 32.0).clicked() {
                    openwa_bridge::start_openwa(false);
                }
            }
            SupervisorPhase::Ready {
                port,
                webhook_port,
                pid,
                ..
            } => {
                // Upload newly decoded QR PNG bytes into GPU texture on UI thread
                let mut should_poll_qr: Option<String> = None;
                let (qr_status, qr_connected_label, qr_polling, qr_session_id, auto_open) = {
                    let mut d = draft_cell().lock().unwrap_or_else(|e| e.into_inner());
                    if d.qr_texture_dirty {
                        d.qr_texture_dirty = false;
                        let mut tex_guard = qr_tex_cell().lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(bytes) = d.qr_png_bytes.as_deref() {
                            if let Ok(img) = image::load_from_memory(bytes) {
                                let rgba = img.to_rgba8();
                                let size = [rgba.width() as usize, rgba.height() as usize];
                                let ci = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                                *tex_guard = Some(ui.ctx().load_texture("openwa_qr_png", ci, TextureOptions::NEAREST));
                            }
                        } else {
                            *tex_guard = None;
                        }
                    }
                    if d.qr_polling && !d.busy {
                        let due = d
                            .qr_last_poll
                            .map(|t| t.elapsed() >= std::time::Duration::from_secs(2))
                            .unwrap_or(true);
                        if due {
                            should_poll_qr = Some(d.session_name.clone());
                        }
                    }
                    let want_auto = !d.auto_dashboard_opened
                        && std::env::var("BHOJANTRA_OPEN_OPENWA_UI").as_deref() == Ok("1");
                    if want_auto {
                        d.auto_dashboard_opened = true;
                    }
                    (
                        d.qr_status.clone(),
                        d.qr_connected_label.clone(),
                        d.qr_polling,
                        d.qr_session_id.clone(),
                        want_auto,
                    )
                };
                if auto_open {
                    let _ = openwa_bridge::open_embedded_dashboard();
                }
                if qr_polling {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(750));
                }
                if let Some(sname) = should_poll_qr {
                    spawn_qr_poll(ui.ctx(), sname);
                }

                ui.label(
                    RichText::new(format!(
                        "Loopback: http://127.0.0.1:{port} · PID {pid} · Webhook listener: {} · Data: {}",
                        webhook_port.map(|w| format!("127.0.0.1:{w}")).unwrap_or_else(|| "off".to_owned()),
                        snap.data_dir.display()
                    ))
                    .size(12.0)
                    .color(p.muted),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if btn_primary(ui, "Open Full OpenWA UI (Auto Sign-In)", p, 34.0).clicked() {
                        match openwa_bridge::open_embedded_dashboard() {
                            Ok(msg) => state.push_toast(ToastKind::Success, msg),
                            Err(e) => state.push_toast(ToastKind::Error, e),
                        }
                    }
                    if btn_secondary(ui, if qr_polling { "Refreshing QR…" } else { "Login with QR Code" }, p, 34.0).clicked() {
                        let sname = {
                            let mut d = draft_cell().lock().unwrap_or_else(|e| e.into_inner());
                            d.qr_polling = true;
                            d.qr_last_poll = None;
                            d.session_name.clone()
                        };
                        spawn_qr_poll(ui.ctx(), sname);
                    }
                    if btn_secondary(ui, "Restart", p, 34.0).clicked() {
                        openwa_bridge::restart_openwa(false);
                        state.push_toast(ToastKind::Info, "Restarting OpenWA engine…");
                    }
                    if btn_danger(ui, "Stop", p, 34.0).clicked() {
                        openwa_bridge::stop_openwa_sync();
                        state.push_toast(ToastKind::Info, "OpenWA stopped.");
                    }
                });

                // Live scannable QR card inside the native app
                let has_tex = qr_tex_cell().lock().unwrap_or_else(|e| e.into_inner()).is_some();
                if has_tex || qr_polling || !qr_connected_label.is_empty() {
                    ui.add_space(8.0);
                    Frame::new()
                        .fill(p.surface_elev)
                        .stroke(Stroke::new(1.0, p.line))
                        .corner_radius(CornerRadius::same(R_MD))
                        .inner_margin(Margin::same(14))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                if let Some(tex) = qr_tex_cell().lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                                    Frame::new()
                                        .fill(Color32::WHITE)
                                        .corner_radius(CornerRadius::same(10))
                                        .inner_margin(Margin::same(10))
                                        .show(ui, |ui| {
                                            ui.image((tex.id(), egui::vec2(220.0, 220.0)));
                                        });
                                } else if qr_polling {
                                    ui.add_sized([220.0, 220.0], egui::Spinner::new().size(44.0));
                                }
                                ui.add_space(12.0);
                                ui.vertical(|ui| {
                                    if !qr_connected_label.is_empty() && qr_status == "ready" {
                                        pill(ui, "WHATSAPP CONNECTED", PillTone::Ok, p);
                                        ui.add_space(4.0);
                                        ui.label(RichText::new(format!("Account: {qr_connected_label}")).size(14.5).strong().color(p.ink));
                                    } else {
                                        pill(ui, &format!("QR STATUS: {}", qr_status.to_uppercase()), PillTone::Warn, p);
                                        ui.add_space(6.0);
                                        ui.label(RichText::new("Scan with WhatsApp on your spare phone").size(14.5).strong().color(p.ink));
                                        ui.label(RichText::new("1. Open WhatsApp -> Settings / 3-dot Menu\n2. Tap Linked Devices -> Link a Device\n3. Point camera at this QR code").size(12.6).color(p.muted));
                                    }
                                    if !qr_session_id.is_empty() {
                                        ui.add_space(4.0);
                                        ui.label(RichText::new(format!("Session UUID: {qr_session_id}")).monospace().size(11.0).color(p.muted));
                                    }
                                    if qr_polling {
                                        ui.add_space(6.0);
                                        if ui.small_button("Stop QR Auto-Refresh").clicked() {
                                            let mut d = draft_cell().lock().unwrap_or_else(|e| e.into_inner());
                                            d.qr_polling = false;
                                        }
                                    }
                                });
                            });
                        });
                }

                ui.add_space(4.0);
                ui.label(
                    RichText::new("Closing the window keeps OpenWA running from the system tray. Use tray -> Quit to stop cleanly. Use a dedicated spare WhatsApp number (Baileys carries ban risk).")
                        .size(11.6)
                        .color(p.muted),
                );
                ui.separator();

                // Direct Rust API actions (no dashboard required)
                let ctx = ui.ctx().clone();
                enum DirectAction {
                    Status,
                    Qr(String),
                    RegisterWebhook,
                    SendText { phone: String, text: String },
                    SendMedia { kind: &'static str, phone: String, url: String, caption: String },
                }
                let mut pending: Option<DirectAction> = None;
                let last_output: String;
                {
                    let mut d = draft_cell().lock().unwrap_or_else(|e| e.into_inner());
                    ui.label(RichText::new("Direct API Actions (No Dashboard Needed)").size(13.5).strong().color(p.ink));
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Session:").size(12.0).color(p.muted));
                        ui.add(egui::TextEdit::singleline(&mut d.session_name).desired_width(110.0));
                        if ui.add_enabled(!d.busy, egui::Button::new("Session Status")).clicked() {
                            pending = Some(DirectAction::Status);
                        }
                        if ui.add_enabled(!d.busy, egui::Button::new("Get QR JSON")).clicked() {
                            pending = Some(DirectAction::Qr(d.session_name.clone()));
                        }
                        if ui.add_enabled(!d.busy, egui::Button::new("Register Webhook")).clicked() {
                            pending = Some(DirectAction::RegisterWebhook);
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Phone:").size(12.0).color(p.muted));
                        ui.add(egui::TextEdit::singleline(&mut d.phone).desired_width(135.0));
                        ui.label(RichText::new("Text:").size(12.0).color(p.muted));
                        ui.add(egui::TextEdit::singleline(&mut d.text).desired_width(210.0));
                        if ui.add_enabled(!d.busy, egui::Button::new("Send Text")).clicked() {
                            pending = Some(DirectAction::SendText {
                                phone: d.phone.clone(),
                                text: d.text.clone(),
                            });
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        for (idx, lbl) in [(0usize, "image"), (1, "video"), (2, "audio")] {
                            if ui.selectable_label(d.media_kind == idx, lbl).clicked() {
                                d.media_kind = idx;
                            }
                        }
                        ui.add(egui::TextEdit::singleline(&mut d.media_url).hint_text("https://... media URL").desired_width(230.0));
                        if ui.add_enabled(!d.busy, egui::Button::new("Send Media")).clicked() {
                            let kind = match d.media_kind {
                                1 => "video",
                                2 => "audio",
                                _ => "image",
                            };
                            pending = Some(DirectAction::SendMedia {
                                kind,
                                phone: d.phone.clone(),
                                url: d.media_url.clone(),
                                caption: d.text.clone(),
                            });
                        }
                    });
                    last_output = d.last_output.clone();
                }
                if let Some(act) = pending {
                    match act {
                        DirectAction::Status => spawn_action(&ctx, openwa_bridge::fetch_session_status_json),
                        DirectAction::Qr(sname) => {
                            spawn_action(&ctx, move || openwa_bridge::ensure_and_fetch_qr_json(&sname))
                        }
                        DirectAction::RegisterWebhook => {
                            spawn_action(&ctx, openwa_bridge::register_local_webhook_direct)
                        }
                        DirectAction::SendText { phone, text } => spawn_action(&ctx, move || {
                            openwa_bridge::send_text_direct(&phone, &text, &now_key("ui-txt"))
                                .map(|id| format!("Sent text! messageId={id}"))
                        }),
                        DirectAction::SendMedia { kind, phone, url, caption } => {
                            spawn_action(&ctx, move || {
                                openwa_bridge::send_media_url_direct(kind, &phone, &url, &caption, &now_key("ui-med"))
                                    .map(|id| format!("Sent {kind}! messageId={id}"))
                            })
                        }
                    }
                }
                if !last_output.is_empty() {
                    ui.add_space(6.0);
                    ScrollArea::vertical().id_salt("owa_direct_out").max_height(90.0).show(ui, |ui| {
                        ui.label(RichText::new(&last_output).monospace().size(11.2).color(p.ink));
                    });
                }
                if !snap.recent_webhooks.is_empty() {
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("Verified Incoming Webhooks ({})", snap.recent_webhooks.len())).size(12.5).strong().color(p.ink));
                    for ev in snap.recent_webhooks.iter().rev().take(4) {
                        ui.label(
                            RichText::new(format!(
                                "• {} | from={} | text={}",
                                ev.event,
                                ev.sender.as_deref().unwrap_or("-"),
                                ev.text.as_deref().unwrap_or("-")
                            ))
                            .size(11.5)
                            .color(p.muted),
                        );
                    }
                }
            }
        }

        // Toggleable tail logs for troubleshooting
        if !snap.logs_tail.is_empty() {
            ui.add_space(6.0);
            let mut d = draft_cell().lock().unwrap_or_else(|e| e.into_inner());
            if ui.small_button(if d.show_logs { "Hide Engine Logs" } else { "Show Engine Logs" }).clicked() {
                d.show_logs = !d.show_logs;
            }
            if d.show_logs {
                Frame::new()
                    .fill(p.surface_elev)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ScrollArea::vertical().id_salt("owa_logs_tail").max_height(130.0).show(ui, |ui| {
                            for line in &snap.logs_tail {
                                ui.label(RichText::new(line).monospace().size(10.8).color(p.muted));
                            }
                        });
                    });
            }
        }
    });
}
