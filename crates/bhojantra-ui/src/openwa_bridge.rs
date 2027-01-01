//! Shared desktop OpenWA lifecycle bridge (macOS & Windows ONLY; excluded on Android).
//! Owns the single `OpenWaSupervisor` instance for the main Rust app and registers
//! lightweight OS hooks for system tray (`NSStatusBar` / `Shell_NotifyIconW`),
//! hide-on-close, explicit Quit, and embedded dashboard WebView (`WKWebView` / `WebView2`).

#![cfg(not(target_os = "android"))]

use bhojantra_core::models::Product;
use bhojantra_messaging::openwa::{MediaSource, OpenWaWebhookEvent};
use bhojantra_messaging::supervisor::{OpenWaSupervisor, SupervisorPhase, SupervisorSnapshot};
use bhojantra_messaging::{BookingFsm, ChatMenuItem};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub struct OpenWaOsHooks {
    pub show_main_window: fn(),
    pub hide_main_window: fn(),
    pub quit_application: fn(),
    pub open_dashboard: fn(url: &str, cookie_token: Option<&str>) -> Result<(), String>,
    pub close_dashboard: fn(),
    pub update_tray_status: fn(label: &str),
}

static SUPERVISOR: OnceLock<Mutex<OpenWaSupervisor>> = OnceLock::new();
static OS_HOOKS: OnceLock<OpenWaOsHooks> = OnceLock::new();
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
static OPEN_PANEL_REQUESTED: AtomicBool = AtomicBool::new(false);
static AUTO_STARTED: AtomicBool = AtomicBool::new(false);
static SHARE_TOASTS: OnceLock<Mutex<Vec<(bool, String)>>> = OnceLock::new();
static BOT_FSM: OnceLock<Mutex<BookingFsm>> = OnceLock::new();
static BOT_ENABLED: AtomicBool = AtomicBool::new(true);
static PAIRED_PHONE_DIGITS: OnceLock<Mutex<String>> = OnceLock::new();

fn bot_fsm() -> &'static Mutex<BookingFsm> {
    BOT_FSM.get_or_init(|| Mutex::new(BookingFsm::seeded()))
}

pub fn whatsapp_bot_enabled() -> bool {
    BOT_ENABLED.load(Ordering::Relaxed)
}

pub fn cached_paired_phone_digits() -> String {
    let cell = PAIRED_PHONE_DIGITS.get_or_init(|| Mutex::new(String::new()));
    cell.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn whatsapp_order_url() -> String {
    let digits = cached_paired_phone_digits();
    if digits.is_empty() {
        "https://wa.me/?text=MENU".to_owned()
    } else {
        format!("https://wa.me/{digits}?text=MENU")
    }
}

pub fn sync_bot_menu_from_products(products: &[Product], gst_bps: i64) {
    let items: Vec<ChatMenuItem> = products
        .iter()
        .filter(|p| p.available)
        .take(11)
        .enumerate()
        .map(|(i, p)| ChatMenuItem {
            index: i + 1,
            name: p.name.clone(),
            price_paise: (p.price * 100.0).round() as i64,
            gst_bps,
        })
        .collect();
    // Always overwrite (including empty list when all items are marked sold out).
    bot_fsm().lock().unwrap_or_else(|e| e.into_inner()).menu = items;
}

pub fn sync_bot_context(
    outlet_code: &str,
    outlet_name: &str,
    lat: f64,
    lng: f64,
    radius_m: f64,
    enabled_order_types: Vec<String>,
    orders: &[bhojantra_core::models::OrderRecord],
) {
    let mut fsm = bot_fsm().lock().unwrap_or_else(|e| e.into_inner());
    fsm.branch = bhojantra_messaging::BranchGeofence {
        outlet_code: outlet_code.to_owned(),
        outlet_name: outlet_name.to_owned(),
        lat,
        lng,
        radius_m: radius_m.max(25.0),
    };
    fsm.enabled_order_types = enabled_order_types;
    fsm.order_history = orders
        .iter()
        .take(80)
        .map(|o| bhojantra_messaging::BotOrderSummary {
            tracking: o.tracking.clone(),
            phone_digits: o.customer_phone.clone(),
            items_text: o.items.iter().map(|l| format!("{}x {}", l.qty, l.name)).collect::<Vec<_>>().join(", "),
            total_paise: (o.total_amount * 100.0).round() as i64,
            paid: o.paid,
            status_label: if o.voided {
                "Rejected/Void".into()
            } else if o.lifecycle.acceptance == bhojantra_core::ledger_math::AcceptanceState::Pending {
                "Waiting Accept".into()
            } else {
                o.stage.label().to_owned()
            },
        })
        .collect();
}

fn on_verified_webhook(ev: &OpenWaWebhookEvent) {
    if !BOT_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    if (ev.event != "message.received" && ev.event != "poll.vote") || ev.from_me || ev.is_group {
        return;
    }
    let Some(sender) = ev.sender.clone() else {
        return;
    };
    let has_text = ev.text.as_deref().is_some_and(|t| !t.trim().is_empty());
    let has_loc = ev.location.is_some();
    let has_poll = !ev.poll_selected_options.is_empty();
    if !has_text && !has_loc && !has_poll {
        return;
    }
    let handoff_text = ev.text.clone().unwrap_or_else(|| "(interactive)".to_owned());
    let (bot_reply, confirmed) = {
        let mut fsm = bot_fsm().lock().unwrap_or_else(|e| e.into_inner());
        let mut br = fsm.handle_event(&sender, ev.text.as_deref(), ev.location, &ev.poll_selected_options);
        // Optional on-device micro-llm fallback for free-form idle chat messages.
        if br.text.starts_with("Welcome to *") && ev.poll_selected_options.is_empty() && ev.location.is_none() {
            if let Some(txt) = ev.text.as_deref().map(str::trim).filter(|t| t.len() >= 4) {
                let low = txt.to_lowercase();
                let is_greeting = matches!(low.as_str(), "hi" | "hello" | "hey" | "namaste" | "start");
                if !is_greeting {
                    if let Some(pr) = fsm.menu.iter().find(|m| low.contains(&m.name.to_lowercase())) {
                        br.text = format!(
                            "*{}* is available now at *₹{:.2}*.\nTap *MENU* below to order directly in chat!",
                            pr.name,
                            pr.price_paise as f64 / 100.0
                        );
                    } else if low.contains("range") || low.contains("where") || low.contains("location") || low.contains("address") {
                        br.text = format!(
                            "*{}* ({})\nOrdering range: within *{:.0} m* of this branch.\nTap *MENU* to order or *HISTORY* to track.",
                            fsm.branch.outlet_name, fsm.branch.outlet_code, fsm.branch.radius_m
                        );
                    } else if let Ok((gen_txt, _)) = crate::views::micro_llm_ui::try_generate_text(txt, 48, 0.2) {
                        br.text = format!("{gen_txt}\n\n_(Reply MENU to order or HISTORY to track)_");
                    }
                }
            }
        }
        let c = fsm.take_last_confirmed();
        (br, c)
    };
    let reply = bot_reply.text;
    let handoff = bot_reply.handoff;
    let poll_title = bot_reply.poll_title;
    let poll_options = bot_reply.poll_options;
    if let Some(co) = confirmed {
        static WA_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(9000);
        let seq = WA_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tracking = format!("WA-{seq}");
        let order_type = match co.order_type.as_str() {
            "DINEIN" => bhojantra_core::models::OrderType::Dining,
            "DELIVERY" => bhojantra_core::models::OrderType::Delivery,
            _ => bhojantra_core::models::OrderType::Takeaway,
        };
        let total = co.total_paise as f64 / 100.0;
        let gst_rate = co.gst_bps as f64 / 100.0;
        let unit = if co.qty > 0 { total / co.qty as f64 } else { total };
        let phone = bhojantra_core::bill_template::normalize_bill_mobile("+91", &co.sender)
            .unwrap_or_else(|_| co.sender.clone());
        let tax_rule = bhojantra_core::models::TaxRule {
            id: 1,
            title: if gst_rate > 0.0 { format!("GST {:.0}%", gst_rate) } else { "Non-GST".into() },
            rate: gst_rate,
            is_vat: gst_rate > 0.0,
            is_fixed: false,
            is_included: true,
        };
        let line = bhojantra_core::models::CartLine {
            line_id: seq,
            product_id: 0,
            variant_name: None,
            name: co.item_name.clone(),
            sku: "WA".into(),
            unit_price: unit,
            unit_cost: 0.0,
            qty: co.qty as i32,
            modifiers: Vec::new(),
            note: "WhatsApp Bot Order".into(),
            is_ready: false,
            is_bar_type: false,
            tax_rule: tax_rule.clone(),
            sub_total: total,
            sub_total_before_tax: total,
            tax_amount: 0.0,
        };
        let order = bhojantra_core::models::OrderRecord {
            id: seq as i64,
            uuid: bhojantra_core::ledger_math::new_uuid_v7(),
            outlet_id: "out-main".into(),
            tracking: tracking.clone(),
            kot_no: format!("W-{}", seq % 100),
            order_type,
            table_id: None,
            table_label: None,
            pickup_point: Some("WhatsApp Bot".into()),
            delivery_address: None,
            delivery_rider: None,
            delivery_fee: 0.0,
            coupon_code: None,
            customer_name: format!("WhatsApp {phone}"),
            customer_phone: phone.clone(),
            chef_name: None,
            items: vec![line],
            discount_rate: 0.0,
            discount_is_percent: true,
            tip_amount: 0.0,
            tax_rule,
            total_amount: total,
            tax_amount: 0.0,
            refunded_amount: 0.0,
            note_for_chef: format!("Ordered via WhatsApp ({})", co.order_type),
            stage: bhojantra_core::models::KdsStage::New,
            paid: false,
            voided: false,
            payment_method: Some(bhojantra_core::models::PaymentMethod::Upi),
            split_payments: Vec::new(),
            razorpay_verified: false,
            elapsed_minutes: 0,
            is_digital_menu: false,
            online_source: bhojantra_core::models::OnlineOrderSource::WhatsApp,
            lifecycle: bhojantra_core::ledger_math::OrderLifecycle {
                version: 1,
                acceptance: bhojantra_core::ledger_math::AcceptanceState::Pending,
                kot: bhojantra_core::ledger_math::KotState::NotSent,
                billing: bhojantra_core::ledger_math::BillingState::Unpaid,
                confirm_started: false,
            },
            temp_offline_id: None,
        };
        crate::local_menu_server::push_incoming_order(order);
        crate::shell::notifications::push_order_notification(
            "WhatsApp",
            "whatsapp",
            format!("New WhatsApp Order · #{tracking}"),
            format!("{phone} · {}x {} · ₹{total:.2}", co.qty, co.item_name),
            "pos",
        );
    } else {
        let low = reply.to_lowercase();
        if low.contains("confirmed") || low.contains("order #") || low.contains("order id") {
            let first_line = reply.lines().next().unwrap_or("Order confirmed").trim();
            crate::shell::notifications::push_order_notification(
                "WhatsApp",
                "whatsapp",
                "New WhatsApp Order",
                format!("{sender} — {first_line}"),
                "pos",
            );
        }
    }
    let idem = ev
        .idempotency_key
        .clone()
        .unwrap_or_else(|| format!("bot-{}", ev.delivery_id.clone().unwrap_or_default()));
    std::thread::spawn(move || {
        let sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
        let mut client = match sup.client() {
            Ok(c) => c,
            Err(_) => return,
        };
        let desired = sup.snapshot().session_id;
        drop(sup);
        if let Ok(Some(sid)) = client.resolve_session_id_by_name(&desired) {
            client.cfg.session_id = sid;
        }
        let reply_key = format!("bot-reply-{idem}");
        if let Some(title) = poll_title {
            if (2..=12).contains(&poll_options.len()) {
                if client.send_poll(&sender, &title, &poll_options, false, Some(&reply_key)).is_err() {
                    let _ = client.send_text_idempotent(&sender, &reply, Some(&reply_key));
                }
            } else {
                let _ = client.send_text_idempotent(&sender, &reply, Some(&reply_key));
            }
        } else {
            let _ = client.send_text_idempotent(&sender, &reply, Some(&reply_key));
        }
        if handoff {
            push_share_toast(false, format!("WhatsApp handoff requested by {sender}: {handoff_text}"));
        }
    });
}

/// Enables WhatsApp conversational ordering (`MENU -> qty -> order type -> GST -> CONFIRM`)
/// by registering our loopback HMAC webhook on OpenWA (avoiding duplicates) and syncing phone.
pub fn enable_whatsapp_ordering() -> Result<String, String> {
    let sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
    let snap = sup.snapshot();
    if !matches!(snap.phase, SupervisorPhase::Ready { .. }) {
        return Err("OpenWA is not ready yet. Start OpenWA in Communications first.".to_owned());
    }
    let Some(wh_port) = snap.webhook_port else {
        return Err("Local webhook receiver is not active.".to_owned());
    };
    let rt = bhojantra_messaging::openwa::OpenWaRuntimeConfig::load_from_data_dir(&snap.data_dir)?;
    let mut client = sup.client()?;
    let desired = snap.session_id.clone();
    drop(sup);

    let resolved = client
        .resolve_session_id_by_name(&desired)?
        .ok_or_else(|| format!("Session '{desired}' not found — link WhatsApp via QR first."))?;
    client.cfg.session_id = resolved.clone();

    if let Ok(st) = client.get_session_status() {
        if let Some(ph) = st.get("phone").and_then(|v| v.as_str()) {
            let digits: String = ph.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.len() >= 10 {
                let cell = PAIRED_PHONE_DIGITS.get_or_init(|| Mutex::new(String::new()));
                *cell.lock().unwrap_or_else(|e| e.into_inner()) = digits;
            }
        }
    }

    let target_url = format!("http://127.0.0.1:{wh_port}/webhook");
    let already_exists = client
        .list_webhooks()
        .ok()
        .and_then(|v| {
            let arr = v.as_array().or_else(|| v.get("data").and_then(|d| d.as_array()))?;
            Some(arr.iter().any(|w| w.get("url").and_then(|u| u.as_str()) == Some(&target_url)))
        })
        .unwrap_or(false);
    if !already_exists {
        client.register_webhook(&target_url, &["message.received", "poll.vote", "session.status"], &rt.webhook_secret, Some(3))?;
    }
    BOT_ENABLED.store(true, Ordering::SeqCst);
    Ok(format!(
        "WhatsApp ordering LIVE on {} (send MENU to test)",
        whatsapp_order_url()
    ))
}

fn push_share_toast(ok: bool, msg: String) {
    let cell = SHARE_TOASTS.get_or_init(|| Mutex::new(Vec::new()));
    cell.lock().unwrap_or_else(|e| e.into_inner()).push((ok, msg));
}

pub fn poll_share_notifications() -> Vec<(bool, String)> {
    let cell = SHARE_TOASTS.get_or_init(|| Mutex::new(Vec::new()));
    std::mem::take(&mut *cell.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Automatically sends every generated bill (CWC email-template text + styled GST PDF)
/// to the customer's `+91`-default WhatsApp number in the background via bundled OpenWA.
pub fn auto_share_bill_whatsapp(
    phone_e164: String,
    tracking: String,
    bill_text: String,
    pdf_bytes: Vec<u8>,
) {
    std::thread::spawn(move || {
        let sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
        let snap = sup.snapshot();
        if !matches!(snap.phase, SupervisorPhase::Ready { .. }) {
            push_share_toast(
                false,
                format!("Bill {tracking} saved — WhatsApp auto-share skipped (OpenWA not ready yet)"),
            );
            return;
        }
        let mut client = match sup.client() {
            Ok(c) => c,
            Err(e) => {
                push_share_toast(false, format!("Bill {tracking} WhatsApp error: {e}"));
                return;
            }
        };
        let desired_session = snap.session_id.clone();
        drop(sup);

        let resolved_id = match client.resolve_session_id_by_name(&desired_session) {
            Ok(Some(id)) => id,
            Ok(None) => {
                push_share_toast(
                    false,
                    format!("Bill {tracking} saved — link WhatsApp session '{desired_session}' first"),
                );
                return;
            }
            Err(e) => {
                push_share_toast(false, format!("Bill {tracking} session lookup failed: {e}"));
                return;
            }
        };
        client.cfg.session_id = resolved_id;

        let txt_key = format!("bill-txt-{tracking}");
        if let Err(e) = client.send_text_idempotent(&phone_e164, &bill_text, Some(&txt_key)) {
            push_share_toast(false, format!("Bill {tracking} WhatsApp text failed: {e}"));
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1_500));
        let pdf_b64 = bhojantra_messaging::encode_base64(&pdf_bytes);
        let pdf_key = format!("bill-pdf-{tracking}");
        let fname = format!("{tracking}.pdf");
        let caption = format!("Campus Wali Coffee · Bill {tracking} (Bhojanantra app by Agrigence)");
        match client.send_document_idempotent(&phone_e164, &fname, "application/pdf", &pdf_b64, &caption, Some(&pdf_key)) {
            Ok(_) => push_share_toast(
                true,
                format!("Bill {tracking} auto-shared on WhatsApp to {phone_e164}"),
            ),
            Err(e) => push_share_toast(
                false,
                format!("Bill {tracking} text sent; PDF failed ({e})"),
            ),
        }
    });
}

fn supervisor() -> &'static Mutex<OpenWaSupervisor> {
    SUPERVISOR.get_or_init(|| {
        let mut s = OpenWaSupervisor::new();
        s.set_webhook_hook(Arc::new(on_verified_webhook));
        Mutex::new(s)
    })
}

pub fn register_os_hooks(hooks: OpenWaOsHooks) {
    let _ = OS_HOOKS.set(hooks);
}

pub fn tray_is_bound() -> bool {
    OS_HOOKS.get().is_some()
}

pub fn start_once_in_background() {
    if !AUTO_STARTED.swap(true, Ordering::SeqCst) {
        start_openwa(false);
    }
}

pub fn start_openwa(auto_pick_free_port: bool) {
    let _ = crate::local_menu_server::ensure_started();
    std::thread::spawn(move || {
        let mut sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
        sup.start(auto_pick_free_port);
        let snap = sup.snapshot();
        drop(sup);
        sync_tray_label(&snap.phase);
    });
}

pub fn restart_openwa(auto_pick_free_port: bool) {
    start_openwa(auto_pick_free_port);
}

pub fn stop_openwa_sync() {
    crate::local_menu_server::stop();
    if let Some(h) = OS_HOOKS.get() {
        (h.close_dashboard)();
    }
    if let Some(cell) = SUPERVISOR.get() {
        let mut sup = cell.lock().unwrap_or_else(|e| e.into_inner());
        sup.stop();
    }
    sync_tray_label(&SupervisorPhase::Stopped);
}

pub fn snapshot() -> SupervisorSnapshot {
    let sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
    sup.snapshot()
}

pub fn sync_tray_label(phase: &SupervisorPhase) {
    if let Some(h) = OS_HOOKS.get() {
        let lbl = match phase {
            SupervisorPhase::Ready { port, .. } => format!("Campus wali coffee — OpenWA Ready (127.0.0.1:{port})"),
            SupervisorPhase::Starting { port, .. } => format!("Campus wali coffee — Starting OpenWA (:{port})…"),
            SupervisorPhase::PortInUse { requested_port, .. } => format!("Campus wali coffee — OpenWA Port {requested_port} In Use"),
            SupervisorPhase::Crashed { .. } => "Campus wali coffee — OpenWA Crashed (Restart)".to_owned(),
            SupervisorPhase::MissingBundle { .. } => "Campus wali coffee — OpenWA Bundle Missing".to_owned(),
            SupervisorPhase::Error { .. } => "Campus wali coffee — OpenWA Error".to_owned(),
            SupervisorPhase::Stopped => "Campus wali coffee — OpenWA Stopped".to_owned(),
        };
        (h.update_tray_status)(&lbl);
    }
}

/// Closes window to system tray instead of exiting so OpenWA stays active.
pub fn hide_main_window() {
    if let Some(h) = OS_HOOKS.get() {
        (h.hide_main_window)();
    }
}

pub fn request_show_main_window() {
    if let Some(h) = OS_HOOKS.get() {
        (h.show_main_window)();
    }
}

pub fn request_open_whatsapp_panel() {
    OPEN_PANEL_REQUESTED.store(true, Ordering::SeqCst);
    request_show_main_window();
}

pub fn take_pending_open_panel() -> bool {
    OPEN_PANEL_REQUESTED.swap(false, Ordering::SeqCst)
}

/// Called from system tray "Quit" menu item. Stops OpenWA cleanly and lets the app exit.
pub fn request_quit_with_openwa_stop() {
    QUIT_REQUESTED.store(true, Ordering::SeqCst);
    stop_openwa_sync();
    if let Some(h) = OS_HOOKS.get() {
        (h.quit_application)();
    }
}

pub fn is_quit_requested() -> bool {
    QUIT_REQUESTED.load(Ordering::SeqCst)
}

/// Opens the embedded native dashboard (`WKWebView` / `WebView2`) auto-signed-in via
/// OpenWA's `POST /api/auth/session` `HttpOnly` cookie exchange (zero OpenWA changes).
pub fn open_embedded_dashboard() -> Result<String, String> {
    let sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
    let snap = sup.snapshot();
    let Some(url) = snap.dashboard_url else {
        return Err("OpenWA is not ready yet. Wait for startup or click Restart.".to_owned());
    };
    let cookie = sup.exchange_dashboard_cookie().ok();
    drop(sup);
    let Some(h) = OS_HOOKS.get() else {
        return Err("Embedded dashboard view is not bound on this platform.".to_owned());
    };
    (h.open_dashboard)(&url, cookie.as_deref())?;
    Ok(if cookie.is_some() {
        format!("Opened auto-signed-in OpenWA dashboard ({url})")
    } else {
        format!("Opened OpenWA dashboard ({url}) — sign in manually if prompted")
    })
}

pub fn close_embedded_dashboard() {
    if let Some(h) = OS_HOOKS.get() {
        (h.close_dashboard)();
    }
}

// ── Direct API actions (no dashboard required) ──────────────────────────────

pub fn fetch_session_status_json() -> Result<String, String> {
    let sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
    let client = sup.client()?;
    drop(sup);
    let val = client.get_session_status()?;
    serde_json::to_string_pretty(&val).map_err(|e| e.to_string())
}

pub struct OpenWaQrSnapshot {
    pub session_id: String,
    pub status: String,
    pub qr_data_url: Option<String>,
    pub phone: Option<String>,
    pub push_name: Option<String>,
}

/// Ensures the named session exists, starts it if stopped/created, and returns
/// its real UUID status plus `qrCode` PNG data URL when `qr_ready`.
pub fn ensure_and_poll_qr(session_name: &str) -> Result<OpenWaQrSnapshot, String> {
    let sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
    let mut client = sup.client()?;
    let target = session_name.trim().to_owned();
    drop(sup);
    let desired = if target.is_empty() {
        client.cfg.session_id.clone()
    } else {
        target
    };
    let resolved_id = match client.resolve_session_id_by_name(&desired)? {
        Some(id) => id,
        None => {
            let created = client.create_session(&desired)?;
            created
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
                .ok_or_else(|| "OPENWA_CREATE_SESSION_MISSING_ID".to_owned())?
        }
    };
    client.cfg.session_id = resolved_id.clone();

    let mut st = client.get_session_status()?;
    let mut status_str = st
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_owned();
    if matches!(status_str.as_str(), "created" | "disconnected" | "failed") {
        let _ = client.start_session();
        if let Ok(next_st) = client.get_session_status() {
            st = next_st;
            status_str = st
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or(&status_str)
                .to_owned();
        }
    }

    let mut qr_data_url = None;
    if status_str != "ready" {
        if let Ok(qr_val) = client.get_session_qr() {
            if let Some(q) = qr_val.get("qrCode").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                qr_data_url = Some(q.to_owned());
            }
            if let Some(qs) = qr_val.get("status").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                status_str = qs.to_owned();
            }
        }
    }

    Ok(OpenWaQrSnapshot {
        session_id: resolved_id,
        status: status_str,
        qr_data_url,
        phone: st.get("phone").and_then(|v| v.as_str()).map(str::to_owned),
        push_name: st.get("pushName").and_then(|v| v.as_str()).map(str::to_owned),
    })
}

pub fn ensure_and_fetch_qr_json(session_name: &str) -> Result<String, String> {
    let snap = ensure_and_poll_qr(session_name)?;
    Ok(serde_json::json!({
        "sessionId": snap.session_id,
        "status": snap.status,
        "hasQrCode": snap.qr_data_url.is_some(),
        "phone": snap.phone,
        "pushName": snap.push_name,
    })
    .to_string())
}

pub fn send_text_direct(recipient: &str, text: &str, idem_key: &str) -> Result<String, String> {
    let sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
    let client = sup.client()?;
    drop(sup);
    let key = if idem_key.trim().is_empty() {
        None
    } else {
        Some(idem_key.trim())
    };
    client.send_text_idempotent(recipient, text, key)
}

pub fn send_media_url_direct(
    kind: &str,
    recipient: &str,
    media_url: &str,
    caption: &str,
    idem_key: &str,
) -> Result<String, String> {
    let sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
    let client = sup.client()?;
    drop(sup);
    let cap = (!caption.trim().is_empty()).then_some(caption.trim());
    let key = (!idem_key.trim().is_empty()).then_some(idem_key.trim());
    let src = MediaSource::Url(media_url);
    match kind {
        "image" => client.send_image_idempotent(recipient, src, cap, key),
        "video" => client.send_video_idempotent(recipient, src, cap, key),
        "audio" => client.send_audio_idempotent(recipient, src, false, key),
        _ => Err(format!("Unsupported media kind: {kind}")),
    }
}

pub fn register_local_webhook_direct() -> Result<String, String> {
    let sup = supervisor().lock().unwrap_or_else(|e| e.into_inner());
    let snap = sup.snapshot();
    let Some(wh_port) = snap.webhook_port else {
        return Err("Local webhook receiver is not active yet.".to_owned());
    };
    let rt = bhojantra_messaging::openwa::OpenWaRuntimeConfig::load_from_data_dir(&snap.data_dir)?;
    let client = sup.client()?;
    drop(sup);
    let url = format!("http://127.0.0.1:{wh_port}/webhook");
    let res = client.register_webhook(
        &url,
        &["message.received", "session.status"],
        &rt.webhook_secret,
        Some(3),
    )?;
    serde_json::to_string_pretty(&res).map_err(|e| e.to_string())
}
