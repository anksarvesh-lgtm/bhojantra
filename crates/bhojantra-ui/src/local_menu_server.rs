//! Desktop-only pure-Rust loopback QR Menu & Ordering test server (`127.0.0.1:8788`).
//! Serves the live `AppState` catalog in Campus Wali Coffee styling (`#2b0f09`,
//! `#f08a5d`, `#fff3e6`, `₹` INR), enforces required `+91` customer mobile, honors
//! optional GST rules, offers one-tap "Order on WhatsApp", and auto-shares every
//! placed order bill (CWC template + PDF) via the bundled OpenWA gateway.

#![cfg(not(target_os = "android"))]

use crate::openwa_bridge;
use bhojantra_core::bill_template::{
    format_cwc_whatsapp_bill, normalize_bill_mobile, CwcBillItem, CwcBillTemplateData,
};
use bhojantra_core::export::order_to_pdf_bytes;
use bhojantra_core::models::{CartLine, OrderRecord, OrderType, PaymentMethod, Product, TaxRule};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

pub const DEFAULT_MENU_PORT: u16 = 8788;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalMenuItem {
    pub id: i64,
    pub sku: String,
    pub name: String,
    pub price_paise: i64,
    pub available: bool,
    pub is_veg: bool,
    pub category: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalCatalogSnapshot {
    pub outlet_name: String,
    pub outlet_code: String,
    pub outlet_address: String,
    pub outlet_phone: String,
    pub gstin: Option<String>,
    pub gst_enabled: bool,
    pub gst_rate: f64,
    pub gst_split: bool,
    pub gst_included: bool,
    pub whatsapp_phone_digits: String,
    pub items: Vec<LocalMenuItem>,
}

impl Default for LocalCatalogSnapshot {
    fn default() -> Self {
        Self {
            outlet_name: "Campus Wali Coffee · DDU University".to_owned(),
            outlet_code: "BJ-01".to_owned(),
            outlet_address: "Outside DDU University Gate, Gorakhpur, UP".to_owned(),
            outlet_phone: "+917084311204".to_owned(),
            gstin: None,
            gst_enabled: true,
            gst_rate: 5.0,
            gst_split: true,
            gst_included: false,
            whatsapp_phone_digits: String::new(),
            items: vec![
                LocalMenuItem { id: 1, sku: "CWC-101".into(), name: "Hot Beaten Coffee".into(), price_paise: 4_000, available: true, is_veg: true, category: "Coffee".into() },
                LocalMenuItem { id: 2, sku: "CWC-102".into(), name: "Campus Wali Special Coffee".into(), price_paise: 6_000, available: true, is_veg: true, category: "Coffee".into() },
                LocalMenuItem { id: 3, sku: "CWC-201".into(), name: "Cold Coffee".into(), price_paise: 8_000, available: true, is_veg: true, category: "Cold".into() },
                LocalMenuItem { id: 4, sku: "CWC-301".into(), name: "French Fries".into(), price_paise: 7_000, available: true, is_veg: true, category: "Bites".into() },
                LocalMenuItem { id: 5, sku: "CWC-302".into(), name: "Sandwich".into(), price_paise: 6_000, available: true, is_veg: true, category: "Bites".into() },
                LocalMenuItem { id: 6, sku: "CWC-401".into(), name: "Cookies & Biscuits".into(), price_paise: 3_000, available: true, is_veg: true, category: "Bites".into() },
            ],
        }
    }
}

struct ServerState {
    port: u16,
    running: bool,
    stop: Option<Arc<AtomicBool>>,
    catalog: Arc<Mutex<LocalCatalogSnapshot>>,
    next_order: AtomicU64,
}

fn incoming_orders_queue() -> &'static Mutex<Vec<OrderRecord>> {
    static Q: OnceLock<Mutex<Vec<OrderRecord>>> = OnceLock::new();
    Q.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn push_incoming_order(order: OrderRecord) {
    incoming_orders_queue()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(order);
}

pub fn drain_incoming_orders() -> Vec<OrderRecord> {
    let mut g = incoming_orders_queue()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::mem::take(&mut *g)
}

fn state_cell() -> &'static Mutex<ServerState> {
    static CELL: OnceLock<Mutex<ServerState>> = OnceLock::new();
    CELL.get_or_init(|| {
        Mutex::new(ServerState {
            port: DEFAULT_MENU_PORT,
            running: false,
            stop: None,
            catalog: Arc::new(Mutex::new(LocalCatalogSnapshot::default())),
            next_order: AtomicU64::new(5001),
        })
    })
}

pub fn sync_from_products(
    outlet_name: &str,
    outlet_code: &str,
    outlet_address: &str,
    outlet_phone: &str,
    gstin: Option<&str>,
    gst_enabled: bool,
    gst_rate: f64,
    gst_split: bool,
    gst_included: bool,
    whatsapp_phone_digits: &str,
    products: &[Product],
) {
    let items: Vec<LocalMenuItem> = products
        .iter()
        .map(|pr| LocalMenuItem {
            id: pr.id,
            sku: pr.sku.clone(),
            name: pr.name.clone(),
            price_paise: (pr.price * 100.0).round() as i64,
            available: pr.available,
            is_veg: pr.is_veg,
            category: if pr.is_bar_type { "Bar".into() } else { "Kitchen".into() },
        })
        .collect();
    let wa_digits: String = whatsapp_phone_digits
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    let st = state_cell().lock().unwrap_or_else(|e| e.into_inner());
    let mut cat = st.catalog.lock().unwrap_or_else(|e| e.into_inner());
    cat.outlet_name = outlet_name.to_owned();
    cat.outlet_code = outlet_code.to_owned();
    cat.outlet_address = outlet_address.to_owned();
    cat.outlet_phone = outlet_phone.to_owned();
    cat.gstin = gstin.map(str::to_owned);
    cat.gst_enabled = gst_enabled;
    cat.gst_rate = gst_rate;
    cat.gst_split = gst_split;
    cat.gst_included = gst_included;
    if wa_digits.len() >= 10 {
        cat.whatsapp_phone_digits = wa_digits;
    }
    if !items.is_empty() {
        cat.items = items;
    }
}

pub fn active_url(outlet_code: &str, table_id: Option<i64>) -> String {
    let port = ensure_started().unwrap_or(DEFAULT_MENU_PORT);
    match table_id {
        Some(tid) => format!("http://127.0.0.1:{port}/order?o={outlet_code}&t={tid}"),
        None => format!("http://127.0.0.1:{port}/order?o={outlet_code}"),
    }
}

pub fn ensure_started() -> Result<u16, String> {
    let mut st = state_cell().lock().unwrap_or_else(|e| e.into_inner());
    if st.running {
        return Ok(st.port);
    }
    let listener = TcpListener::bind(("127.0.0.1", DEFAULT_MENU_PORT))
        .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
        .map_err(|e| format!("Local menu server bind failed: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .port();
    let _ = listener.set_nonblocking(true);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thr = stop.clone();
    let catalog = st.catalog.clone();

    thread::spawn(move || {
        while !stop_thr.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    handle_conn(&mut stream, &catalog);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(60));
                }
                Err(_) => thread::sleep(Duration::from_millis(120)),
            }
        }
    });

    st.port = port;
    st.running = true;
    st.stop = Some(stop);
    Ok(port)
}

pub fn is_running() -> bool {
    state_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .running
}

pub fn running_port() -> u16 {
    state_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .port
}

pub fn stop() {
    let mut st = state_cell().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(flag) = st.stop.take() {
        flag.store(true, Ordering::Relaxed);
    }
    st.running = false;
}

fn read_request(stream: &mut TcpStream) -> Option<(String, String, Vec<u8>)> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut hdr_end = None;
    let mut content_len = 0usize;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if hdr_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        hdr_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        for l in head.lines().skip(1) {
                            if let Some((k, v)) = l.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse::<usize>().unwrap_or(0).min(262_144);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = hdr_end {
                    if buf.len() >= end + content_len {
                        break;
                    }
                }
                if buf.len() > 300_000 {
                    return None;
                }
            }
            Err(_) => break,
        }
    }
    let end = hdr_end?;
    let head = String::from_utf8_lossy(&buf[..end - 4]);
    let mut parts = head.lines().next()?.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let body_end = (end + content_len).min(buf.len());
    Some((method, path, buf[end..body_end].to_vec()))
}

fn respond(stream: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body);
}

fn handle_conn(stream: &mut TcpStream, catalog: &Arc<Mutex<LocalCatalogSnapshot>>) {
    let Some((method, full_path, body)) = read_request(stream) else {
        return;
    };
    let (path, query) = full_path
        .split_once('?')
        .map(|(p, q)| (p, q))
        .unwrap_or((full_path.as_str(), ""));

    match (method.as_str(), path) {
        ("GET", "/") | ("GET", "/order") | ("GET", "/menu") => {
            let cat = catalog.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let table_hint = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("t="))
                .unwrap_or("");
            let html = render_menu_html(&cat, table_hint);
            respond(stream, "200 OK", "text/html; charset=utf-8", html.as_bytes());
        }
        ("GET", "/api/menu") => {
            let cat = catalog.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let wa_link = format!("https://wa.me/{}?text=MENU", cat.whatsapp_phone_digits);
            let out = json!({
                "catalog": cat,
                "whatsapp_order_url": wa_link,
            })
            .to_string();
            respond(stream, "200 OK", "application/json", out.as_bytes());
        }
        ("POST", "/api/order") => {
            let res = handle_place_order(catalog, &body);
            match res {
                Ok(v) => {
                    let s = v.to_string();
                    respond(stream, "201 Created", "application/json", s.as_bytes());
                }
                Err((status, msg)) => {
                    let s = json!({ "ok": false, "error": msg }).to_string();
                    respond(stream, status, "application/json", s.as_bytes());
                }
            }
        }
        _ => respond(stream, "404 Not Found", "application/json", br#"{"error":"not found"}"#),
    }
}

fn handle_place_order(
    catalog: &Arc<Mutex<LocalCatalogSnapshot>>,
    raw_body: &[u8],
) -> Result<Value, (&'static str, String)> {
    let payload: Value =
        serde_json::from_slice(raw_body).map_err(|_| ("400 Bad Request", "Invalid JSON body".to_owned()))?;
    let cc = payload.get("country_code").and_then(Value::as_str).unwrap_or("+91");
    let raw_phone = payload.get("mobile").and_then(Value::as_str).unwrap_or("");
    let phone = normalize_bill_mobile(cc, raw_phone)
        .map_err(|_| ("400 Bad Request", "Valid 10-digit +91 mobile number is required".to_owned()))?;
    let cust_name = payload
        .get("customer_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Guest")
        .chars()
        .take(60)
        .collect::<String>();
    let order_type = match payload.get("order_type").and_then(Value::as_str).unwrap_or("Takeaway") {
        "Dining" | "Dine-In" => OrderType::Dining,
        "Delivery" => OrderType::Delivery,
        _ => OrderType::Takeaway,
    };
    let notes = payload
        .get("notes")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(200)
        .collect::<String>();

    let cat = catalog.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let req_items = payload
        .get("items")
        .and_then(Value::as_array)
        .ok_or(("400 Bad Request", "Select at least one menu item".to_owned()))?;

    let mut cart_lines = Vec::new();
    let mut cwc_items = Vec::new();
    let mut subtotal_p = 0i64;
    for (idx, it) in req_items.iter().enumerate() {
        let id = it.get("id").and_then(Value::as_i64).unwrap_or(0);
        let qty = it.get("qty").and_then(Value::as_i64).unwrap_or(0).clamp(0, 50) as i32;
        if qty <= 0 {
            continue;
        }
        let Some(menu_item) = cat.items.iter().find(|m| m.id == id && m.available) else {
            continue;
        };
        let line_p = menu_item.price_paise * i64::from(qty);
        subtotal_p += line_p;
        cwc_items.push(CwcBillItem {
            name: menu_item.name.clone(),
            qty,
            amount_paise: line_p,
        });
        cart_lines.push(CartLine {
            line_id: (idx + 1) as u64,
            product_id: menu_item.id,
            sku: menu_item.sku.clone(),
            name: menu_item.name.clone(),
            variant_name: None,
            qty,
            unit_price: menu_item.price_paise as f64 / 100.0,
            unit_cost: 0.0,
            is_bar_type: false,
            tax_rule: TaxRule::default(),
            modifiers: Vec::new(),
            sub_total_before_tax: line_p as f64 / 100.0,
            tax_amount: 0.0,
            sub_total: line_p as f64 / 100.0,
            is_ready: false,
            note: String::new(),
        });
    }
    if cwc_items.is_empty() {
        return Err(("400 Bad Request", "Cart is empty — add at least one item".to_owned()));
    }

    let (tax_p, total_p, cgst_p, sgst_p) = if cat.gst_enabled && cat.gst_rate > 0.0 {
        let bps = (cat.gst_rate * 100.0).round() as i64;
        let gst = bhojantra_core::security::compute_gst_paise(subtotal_p, bps, cat.gst_included);
        let (cg, sg) = if cat.gst_split {
            (gst.cgst_paise, gst.sgst_paise)
        } else {
            (0, 0)
        };
        (gst.total_tax_paise, gst.grand_total_paise, cg, sg)
    } else {
        (0, subtotal_p, 0, 0)
    };

    let seq = state_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .next_order
        .fetch_add(1, Ordering::Relaxed);
    let tracking = format!("QR-{seq}");
    let now_ist = chrono::Local::now().format("%d %b %Y, %I:%M %p IST").to_string();

    let tpl = CwcBillTemplateData {
        order_number: tracking.clone(),
        paid: false,
        payment_method: "Pay at outlet".to_owned(),
        customer_name: cust_name.clone(),
        customer_phone: phone.clone(),
        outlet_name: cat.outlet_name.clone(),
        outlet_address: cat.outlet_address.clone(),
        outlet_phone: cat.outlet_phone.clone(),
        gstin: cat.gst_enabled.then(|| cat.gstin.clone()).flatten(),
        order_time: now_ist,
        order_type: order_type.label().to_owned(),
        items: cwc_items,
        subtotal_paise: subtotal_p,
        discount_paise: 0,
        cgst_paise: cgst_p,
        sgst_paise: sgst_p,
        tax_paise: tax_p,
        tip_paise: 0,
        total_paise: total_p,
        notes: notes.clone(),
    };
    let wa_text = format_cwc_whatsapp_bill(&tpl);

    let tax_rule = if cat.gst_enabled && cat.gst_rate > 0.0 {
        TaxRule {
            id: 1,
            title: format!("GST {:.0}%", cat.gst_rate),
            rate: cat.gst_rate,
            is_vat: true,
            is_fixed: false,
            is_included: cat.gst_included,
        }
    } else {
        TaxRule { id: 0, title: "Non-GST".into(), rate: 0.0, is_vat: false, is_fixed: false, is_included: false }
    };
    let order = OrderRecord {
        id: seq as i64,
        uuid: bhojantra_core::ledger_math::new_uuid_v7(),
        outlet_id: cat.outlet_code.clone(),
        tracking: tracking.clone(),
        kot_no: format!("K-{}", seq % 100),
        order_type,
        table_id: None,
        table_label: None,
        pickup_point: Some("QR Menu".into()),
        delivery_address: None,
        delivery_rider: None,
        delivery_fee: 0.0,
        coupon_code: None,
        customer_name: cust_name,
        customer_phone: phone.clone(),
        chef_name: None,
        items: cart_lines,
        discount_rate: 0.0,
        discount_is_percent: true,
        tip_amount: 0.0,
        tax_rule,
        total_amount: total_p as f64 / 100.0,
        tax_amount: tax_p as f64 / 100.0,
        refunded_amount: 0.0,
        note_for_chef: notes,
        stage: bhojantra_core::models::KdsStage::New,
        paid: false,
        voided: false,
        payment_method: Some(PaymentMethod::Upi),
        split_payments: Vec::new(),
        razorpay_verified: false,
        elapsed_minutes: 0,
        is_digital_menu: true,
        online_source: bhojantra_core::models::OnlineOrderSource::QrMenu,
        lifecycle: bhojantra_core::ledger_math::OrderLifecycle {
            version: 1,
            acceptance: bhojantra_core::ledger_math::AcceptanceState::Pending,
            kot: bhojantra_core::ledger_math::KotState::NotSent,
            billing: bhojantra_core::ledger_math::BillingState::Unpaid,
            confirm_started: false,
        },
        temp_offline_id: None,
    };
    push_incoming_order(order.clone());
    let pdf_bytes = order_to_pdf_bytes(
        &order,
        &cat.outlet_name,
        cat.gstin.as_deref(),
        cat.gst_split && cat.gst_enabled,
        "₹",
    );
    openwa_bridge::auto_share_bill_whatsapp(phone.clone(), tracking.clone(), wa_text, pdf_bytes);
    crate::shell::notifications::push_order_notification(
        "QR Menu",
        "menu_qr",
        format!("New QR Order · #{tracking}"),
        format!("{phone} · ₹{:.2}", order.total_amount),
        "kitchen",
    );

    Ok(json!({
        "ok": true,
        "tracking": tracking,
        "mobile": phone,
        "subtotal_inr": format!("{:.2}", subtotal_p as f64 / 100.0),
        "tax_inr": format!("{:.2}", tax_p as f64 / 100.0),
        "total_inr": format!("{:.2}", total_p as f64 / 100.0),
        "whatsapp_auto_share": true,
    }))
}

fn html_esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_menu_html(cat: &LocalCatalogSnapshot, table_hint: &str) -> String {
    let wa_url = format!("https://wa.me/{}?text=MENU", cat.whatsapp_phone_digits);
    let menu_json = serde_json::to_string(&cat.items).unwrap_or_else(|_| "[]".into());
    let gst_label = if cat.gst_enabled && cat.gst_rate > 0.0 {
        format!("GST {:.1}%{}", cat.gst_rate, if cat.gst_included { " (Incl)" } else { "" })
    } else {
        "Non-GST (Bill of Supply)".to_owned()
    };
    let table_banner = if !table_hint.is_empty() {
        format!(" · Table {}", html_esc(table_hint))
    } else {
        String::new()
    };

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{outlet} — QR Order</title>
<style>
body{{margin:0;background:#1b0b07;color:#fff6ee;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Arial,sans-serif}}
.wrap{{max-width:520px;margin:0 auto;padding-bottom:110px}}
.hero{{background:#2b0f09;border-bottom:3px solid #f08a5d;padding:20px 18px}}
.hero h1{{margin:0;font-size:22px;font-family:Georgia,serif;font-style:italic;color:#fff6ee}}
.hero h1 span{{color:#f08a5d}}
.sub{{font-size:12px;color:#e7cfc0;margin-top:4px}}
.wa-cta{{display:block;margin:14px 16px;padding:13px;border-radius:12px;background:#1f7a44;color:#fff;text-align:center;text-decoration:none;font-weight:700;font-size:14px}}
.card{{background:#2a120d;border:1px solid rgba(255,240,228,.12);border-radius:14px;margin:10px 16px;padding:13px 14px;display:flex;justify-content:space-between;align-items:center;gap:10px}}
.name{{font-weight:700;font-size:15px}}.meta{{font-size:12px;color:#e2cec6;margin-top:2px}}
.qty{{display:flex;align-items:center;gap:8px}}
button.q{{width:30px;height:30px;border-radius:8px;border:1px solid #f08a5d;background:#3a1912;color:#fff;font-size:17px;cursor:pointer}}
.form{{background:#fff3e6;color:#2a140e;border:2px dashed #e9a04b;border-radius:14px;margin:16px;padding:16px}}
.form label{{display:block;font-size:12px;font-weight:700;margin:8px 0 4px}}
.form input,.form select{{width:100%;box-sizing:border-box;padding:10px;border-radius:9px;border:1px solid #cbb3a2;font-size:14px}}
.row{{display:flex;gap:8px}}.row select{{width:90px}}
.tot{{margin-top:12px;padding-top:10px;border-top:1px solid #e0c7b4;font-size:14px}}
.tot b{{font-size:18px}}
.submit{{width:100%;margin-top:12px;padding:14px;border:0;border-radius:12px;background:#f08a5d;color:#2b0f09;font-weight:800;font-size:15px;cursor:pointer}}
.ok{{background:#e8f7ee;color:#145a32;border:1px solid #1f7a44;padding:12px;border-radius:10px;margin:14px 16px;font-size:13px}}
.err{{background:#fdecea;color:#8e1c10;border:1px solid #b02617;padding:10px;border-radius:9px;margin-top:10px;font-size:13px}}
</style>
</head>
<body><div class="wrap">
<div class="hero"><h1>Campus <span>Wali Coffee</span></h1>
<div class="sub">{outlet}{table_banner} · Bhojanantra app by Agrigence · {gst_label}</div></div>
<a class="wa-cta" href="{wa_url}" target="_blank">Order Directly on WhatsApp (Send MENU)</a>
<div id="menu"></div>
<div class="form">
  <div style="font-weight:800;font-size:15px">Place QR Order & Get Bill on WhatsApp</div>
  <label>Customer Name (optional)</label>
  <input id="cname" placeholder="Your name">
  <label>WhatsApp Mobile * (Default +91)</label>
  <div class="row">
    <select id="cc"><option value="+91" selected>+91</option><option value="+971">+971</option><option value="+1">+1</option></select>
    <input id="mob" type="tel" placeholder="10-digit mobile (e.g. 9876543210)">
  </div>
  <label>Order Type</label>
  <select id="otype"><option>Takeaway</option><option>Dining</option><option>Delivery</option></select>
  <label>Note (optional)</label>
  <input id="note" placeholder="Less sugar / extra ice">
  <div class="tot" id="tot">Subtotal: ₹0.00<br><b>Total: ₹0.00</b></div>
  <button class="submit" onclick="placeOrder()">Place Order & Send Bill on WhatsApp</button>
  <div id="msg"></div>
</div>
<div id="done"></div>
</div>
<script>
const ITEMS={menu_json};
const GST_ON={gst_on};
const GST_RATE={gst_rate};
const GST_INC={gst_inc};
const cart={{}};
function fmt(p){{return '₹'+(p/100).toFixed(2);}}
function render(){{
  const el=document.getElementById('menu');
  el.innerHTML=ITEMS.filter(i=>i.available).map(i=>`
    <div class="card"><div><div class="name">${{i.name}}</div>
    <div class="meta">${{fmt(i.price_paise)}} · ${{i.is_veg?'VEG':'GRILL'}}</div></div>
    <div class="qty"><button class="q" onclick="chg(${{i.id}},-1)">−</button>
    <span>${{cart[i.id]||0}}</span>
    <button class="q" onclick="chg(${{i.id}},1)">+</button></div></div>`).join('');
  let sub=0; for(const i of ITEMS){{sub+=(cart[i.id]||0)*i.price_paise;}}
  let tax=0,tot=sub;
  if(GST_ON&&GST_RATE>0){{
    if(GST_INC){{tax=Math.round(sub-sub/(1+GST_RATE/100));tot=sub;}}
    else{{tax=Math.round(sub*GST_RATE/100);tot=sub+tax;}}
  }}
  document.getElementById('tot').innerHTML=`Subtotal: ${{fmt(sub)}}${{GST_ON&&GST_RATE>0?'<br>GST ('+GST_RATE+'%): '+fmt(tax):'<br>GST: Off (Non-GST Bill)'}}<br><b>Total: ${{fmt(tot)}}</b>`;
}}
function chg(id,d){{cart[id]=Math.max(0,(cart[id]||0)+d);render();}}
async function placeOrder(){{
  const m=document.getElementById('msg'); m.innerHTML='';
  const items=Object.entries(cart).filter(([,q])=>q>0).map(([id,qty])=>({{id:Number(id),qty}}));
  if(!items.length){{m.innerHTML='<div class="err">Add at least one item first.</div>';return;}}
  const res=await fetch('/api/order',{{method:'POST',headers:{{'Content-Type':'application/json'}},
    body:JSON.stringify({{customer_name:document.getElementById('cname').value,country_code:document.getElementById('cc').value,mobile:document.getElementById('mob').value,order_type:document.getElementById('otype').value,notes:document.getElementById('note').value,items}})}});
  const data=await res.json();
  if(!res.ok||!data.ok){{m.innerHTML='<div class="err">'+(data.error||'Order failed')+'</div>';return;}}
  document.getElementById('done').innerHTML=`<div class="ok"><b>Order #${{data.tracking}} Confirmed!</b><br>Total: ₹${{data.total_inr}}<br>Bill sent automatically on WhatsApp to ${{data.mobile}}.</div>`;
  for(const k in cart)delete cart[k]; render();
}}
render();
</script></body></html>"#,
        outlet = html_esc(&cat.outlet_name),
        gst_on = if cat.gst_enabled { "true" } else { "false" },
        gst_rate = cat.gst_rate,
        gst_inc = if cat.gst_included { "true" } else { "false" },
    )
}
