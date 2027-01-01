//! Local loopback-only thermal print agent daemon (`127.0.0.1:9199`).
//! Exposes all 7 exact routes:
//!   1. GET  /health
//!   2. GET  /v1/printers
//!   3. PUT  /v1/printers/default
//!   4. POST /v1/print          (auto-stamps `*** DUPLICATE ***` on reprints)
//!   5. POST /v1/test-print
//!   6. GET  /v1/queue
//!   7. POST /v1/queue/retry    (auto-stamps `*** DUPLICATE ***` on re-dispatch)

use crate::escpos::{encode_kot_ticket_stamped, encode_receipt_ticket, ReceiptLine, ReceiptPayload};
use crate::queue::{PrintJobKind, PrintQueue};
use crate::transport::{
    dispatch_os_spooler, dispatch_tcp_escpos, parse_safe_lan_printer_addr,
    validate_os_printer_name, validate_serial_or_usb_target, PrinterTransportKind,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const DEFAULT_BIND_HOST: &str = "127.0.0.1";
pub const DEFAULT_AGENT_PORT: u16 = 9199;
pub const AGENT_TOKEN_HEADER: &str = "x-bhojantra-agent-token";
pub const MIN_AGENT_TOKEN_LEN: usize = 16;
const MAX_AGENT_BODY_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrinterProfileConfig {
    pub id: String,
    pub name: String,
    pub transport: PrinterTransportKind,
    pub target: String,
    pub paper_chars: usize,
}

impl PrinterProfileConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() || self.name.trim().is_empty() {
            return Err("Printer id and name are required".to_owned());
        }
        match self.transport {
            PrinterTransportKind::LanTcp => {
                parse_safe_lan_printer_addr(&self.target, false)?;
            }
            PrinterTransportKind::UsbSerial | PrinterTransportKind::BluetoothSerial => {
                validate_serial_or_usb_target(&self.target)?;
            }
            PrinterTransportKind::OsSpooler => {
                validate_os_printer_name(&self.target)?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub auth_token: String,
    pub allowed_origins: Vec<String>,
    pub dry_run: bool,
}

impl AgentConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.auth_token.len() < MIN_AGENT_TOKEN_LEN {
            return Err(format!(
                "BHOJANTRA_PRINT_AGENT_TOKEN must be at least {MIN_AGENT_TOKEN_LEN} bytes"
            ));
        }
        Ok(())
    }

    pub fn from_env() -> Result<Self, String> {
        let dry_run = std::env::var("BHOJANTRA_PRINT_DRY_RUN")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let auth_token = std::env::var("BHOJANTRA_PRINT_AGENT_TOKEN")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| {
                if dry_run {
                    "dev-print-agent-token-0123456789".to_owned()
                } else {
                    String::new()
                }
            });
        let allowed_origins = std::env::var("BHOJANTRA_ALLOWED_ORIGINS")
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_else(|_| vec!["http://127.0.0.1:8080".to_owned(), "http://localhost:8080".to_owned()]);
        let cfg = Self {
            auth_token,
            allowed_origins,
            dry_run,
        };
        cfg.validate()?;
        Ok(cfg)
    }
}

#[derive(Debug, Clone)]
pub struct AgentRequest {
    pub method: String,
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct AgentResponse {
    pub status: &'static str,
    pub body: String,
    pub allow_origin: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AgentState {
    pub default_printer: Option<PrinterProfileConfig>,
    pub saved_printers: BTreeMap<String, PrinterProfileConfig>,
    pub queue: PrintQueue,
    pub printed_refs: HashSet<String>,
    pub cached_payloads: BTreeMap<u64, Vec<u8>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrintJobPayload {
    Receipt {
        payload: ReceiptPayload,
    },
    Kot {
        kot_no: String,
        station: String,
        order_type: String,
        table_or_slot: Option<String>,
        chef_note: String,
        lines: Vec<ReceiptLine>,
        paper_chars: usize,
    },
    RawEscpos {
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct PrintRequestBody {
    pub outlet_id: String,
    pub reference: String,
    #[serde(default)]
    pub printer_id: Option<String>,
    #[serde(default)]
    pub is_reprint: bool,
    pub job: PrintJobPayload,
}

fn dispatch_to_printer(printer: &PrinterProfileConfig, bytes: &[u8]) -> Result<usize, String> {
    match printer.transport {
        PrinterTransportKind::LanTcp => {
            dispatch_tcp_escpos(&printer.target, bytes, Duration::from_secs(3))
        }
        PrinterTransportKind::OsSpooler => dispatch_os_spooler(&printer.target, bytes),
        PrinterTransportKind::UsbSerial | PrinterTransportKind::BluetoothSerial => {
            Err("Direct USB/Bluetooth serial bridge requires native platform driver".to_owned())
        }
    }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        d |= x ^ y;
    }
    d == 0
}

fn json_resp(status: &'static str, val: Value, allow_origin: Option<String>) -> AgentResponse {
    AgentResponse {
        status,
        body: val.to_string(),
        allow_origin,
    }
}

pub fn handle_agent_request(cfg: &AgentConfig, state: &mut AgentState, req: &AgentRequest) -> AgentResponse {
    let allow_origin = req
        .headers
        .get("origin")
        .filter(|o| cfg.allowed_origins.iter().any(|a| a == *o))
        .cloned();

    if req.method == "OPTIONS" {
        return AgentResponse {
            status: "204 No Content",
            body: String::new(),
            allow_origin,
        };
    }

    // Route 1: GET /health
    if req.method == "GET" && req.path == "/health" {
        let queue_depth = state
            .queue
            .jobs
            .iter()
            .filter(|j| matches!(j.status, crate::queue::PrintJobStatus::Queued | crate::queue::PrintJobStatus::Failed))
            .count();
        return json_resp(
            "200 OK",
            json!({
                "ok": true,
                "service": "bhojantra-print-agent",
                "bind": format!("{DEFAULT_BIND_HOST}:{DEFAULT_AGENT_PORT}"),
                "dry_run": cfg.dry_run,
                "queue_depth": queue_depth,
            }),
            allow_origin,
        );
    }

    // Constant-time token verification for all /v1/* routes
    let supplied = req
        .headers
        .get(AGENT_TOKEN_HEADER)
        .map(String::as_str)
        .unwrap_or("");
    if !ct_eq(supplied.as_bytes(), cfg.auth_token.as_bytes()) {
        return json_resp(
            "401 Unauthorized",
            json!({ "ok": false, "error": "INVALID_OR_MISSING_AGENT_TOKEN" }),
            allow_origin,
        );
    }

    match (req.method.as_str(), req.path.as_str()) {
        // Route 2: GET /v1/printers
        ("GET", "/v1/printers") => {
            let saved: Vec<&PrinterProfileConfig> = state.saved_printers.values().collect();
            json_resp(
                "200 OK",
                json!({
                    "ok": true,
                    "default_printer": state.default_printer,
                    "saved_printers": saved,
                }),
                allow_origin,
            )
        }
        // Route 3: PUT /v1/printers/default
        ("PUT", "/v1/printers/default") => {
            let Ok(prn) = serde_json::from_slice::<PrinterProfileConfig>(&req.body) else {
                return json_resp("400 Bad Request", json!({ "ok": false, "error": "INVALID_PRINTER_JSON" }), allow_origin);
            };
            if let Err(err) = prn.validate() {
                return json_resp("400 Bad Request", json!({ "ok": false, "error": err }), allow_origin);
            }
            state.saved_printers.insert(prn.id.clone(), prn.clone());
            state.default_printer = Some(prn.clone());
            json_resp("200 OK", json!({ "ok": true, "printer": prn }), allow_origin)
        }
        // Route 4: POST /v1/print
        ("POST", "/v1/print") => {
            let Ok(pr) = serde_json::from_slice::<PrintRequestBody>(&req.body) else {
                return json_resp("400 Bad Request", json!({ "ok": false, "error": "INVALID_PRINT_JSON" }), allow_origin);
            };
            let printer = pr
                .printer_id
                .as_deref()
                .and_then(|id| state.saved_printers.get(id))
                .or(state.default_printer.as_ref())
                .cloned();
            let Some(printer) = printer else {
                return json_resp("400 Bad Request", json!({ "ok": false, "error": "NO_DEFAULT_PRINTER" }), allow_origin);
            };

            let duplicate = pr.is_reprint || state.printed_refs.contains(&pr.reference);
            let (kind, bytes) = match pr.job {
                PrintJobPayload::Receipt { mut payload } => {
                    payload.duplicate = duplicate;
                    (PrintJobKind::CustomerReceipt, encode_receipt_ticket(&payload))
                }
                PrintJobPayload::Kot {
                    kot_no,
                    station,
                    order_type,
                    table_or_slot,
                    chef_note,
                    lines,
                    paper_chars,
                } => {
                    let k = if station.eq_ignore_ascii_case("BAR") {
                        PrintJobKind::KotBar
                    } else {
                        PrintJobKind::KotKitchen
                    };
                    (
                        k,
                        encode_kot_ticket_stamped(
                            &kot_no,
                            &station,
                            &order_type,
                            table_or_slot.as_deref(),
                            &chef_note,
                            &lines,
                            paper_chars,
                            duplicate,
                        ),
                    )
                }
                PrintJobPayload::RawEscpos { bytes } => (PrintJobKind::CustomerReceipt, bytes),
            };

            let job_id = state.queue.enqueue(
                &pr.outlet_id,
                kind,
                &printer.name,
                &pr.reference,
                bytes.len(),
                "now",
            );
            state.cached_payloads.insert(job_id, bytes.clone());

            let dispatch_res = if cfg.dry_run {
                Ok(bytes.len())
            } else {
                dispatch_to_printer(&printer, &bytes)
            };

            match dispatch_res {
                Ok(written) => {
                    state.queue.mark_printed(job_id);
                    state.printed_refs.insert(pr.reference.clone());
                    json_resp(
                        "200 OK",
                        json!({
                            "ok": true,
                            "job_id": job_id,
                            "duplicate": duplicate,
                            "bytes_written": written,
                            "dry_run": cfg.dry_run,
                        }),
                        allow_origin,
                    )
                }
                Err(err) => {
                    state.queue.mark_failed(job_id, err.clone());
                    json_resp(
                        "502 Bad Gateway",
                        json!({ "ok": false, "job_id": job_id, "duplicate": duplicate, "error": err }),
                        allow_origin,
                    )
                }
            }
        }
        // Route 5: POST /v1/test-print
        ("POST", "/v1/test-print") => {
            let Some(printer) = state.default_printer.clone() else {
                return json_resp("400 Bad Request", json!({ "ok": false, "error": "NO_DEFAULT_PRINTER" }), allow_origin);
            };
            let ticket = encode_kot_ticket_stamped(
                "TEST",
                "SYSTEM",
                "Self-Test",
                None,
                "BHOJANTRA print agent OK",
                &[ReceiptLine {
                    name: "Alignment check".to_owned(),
                    qty: 1,
                    amount: String::new(),
                    note: None,
                }],
                printer.paper_chars.clamp(32, 48),
                false,
            );
            let job_id = state.queue.enqueue(
                "local",
                PrintJobKind::TestPage,
                &printer.name,
                "TEST-PAGE",
                ticket.len(),
                "now",
            );
            state.cached_payloads.insert(job_id, ticket.clone());
            if cfg.dry_run {
                state.queue.mark_printed(job_id);
                return json_resp(
                    "200 OK",
                    json!({ "ok": true, "job_id": job_id, "bytes": ticket.len(), "dry_run": true }),
                    allow_origin,
                );
            }
            match dispatch_to_printer(&printer, &ticket) {
                Ok(n) => {
                    state.queue.mark_printed(job_id);
                    json_resp("200 OK", json!({ "ok": true, "job_id": job_id, "bytes": n }), allow_origin)
                }
                Err(e) => {
                    state.queue.mark_failed(job_id, e.clone());
                    json_resp("502 Bad Gateway", json!({ "ok": false, "job_id": job_id, "error": e }), allow_origin)
                }
            }
        }
        // Route 6: GET /v1/queue
        ("GET", "/v1/queue") => {
            let pending = state
                .queue
                .jobs
                .iter()
                .filter(|j| matches!(j.status, crate::queue::PrintJobStatus::Queued | crate::queue::PrintJobStatus::Failed))
                .count();
            json_resp(
                "200 OK",
                json!({ "ok": true, "pending_count": pending, "jobs": state.queue.jobs }),
                allow_origin,
            )
        }
        // Route 7: POST /v1/queue/retry
        ("POST", "/v1/queue/retry") => {
            let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
                return json_resp("400 Bad Request", json!({ "ok": false, "error": "INVALID_JSON" }), allow_origin);
            };
            let Some(job_id) = v.get("job_id").and_then(Value::as_u64) else {
                return json_resp("400 Bad Request", json!({ "ok": false, "error": "JOB_ID_REQUIRED" }), allow_origin);
            };
            let Some(job_ref) = state.queue.jobs.iter().find(|j| j.id == job_id).map(|j| j.reference.clone()) else {
                return json_resp("404 Not Found", json!({ "ok": false, "error": "JOB_NOT_FOUND" }), allow_origin);
            };
            let duplicate = state.printed_refs.contains(&job_ref);
            state.queue.retry(job_id);
            if cfg.dry_run {
                state.queue.mark_printed(job_id);
                state.printed_refs.insert(job_ref);
                return json_resp(
                    "200 OK",
                    json!({ "ok": true, "job_id": job_id, "duplicate": duplicate, "dry_run": true }),
                    allow_origin,
                );
            }
            let Some(printer) = state.default_printer.clone() else {
                return json_resp("400 Bad Request", json!({ "ok": false, "error": "NO_DEFAULT_PRINTER" }), allow_origin);
            };
            let payload = state.cached_payloads.get(&job_id).cloned().unwrap_or_default();
            match dispatch_to_printer(&printer, &payload) {
                Ok(n) => {
                    state.queue.mark_printed(job_id);
                    state.printed_refs.insert(job_ref);
                    json_resp("200 OK", json!({ "ok": true, "job_id": job_id, "duplicate": duplicate, "bytes": n }), allow_origin)
                }
                Err(e) => {
                    state.queue.mark_failed(job_id, e.clone());
                    json_resp("502 Bad Gateway", json!({ "ok": false, "job_id": job_id, "error": e }), allow_origin)
                }
            }
        }
        _ => json_resp("404 Not Found", json!({ "ok": false, "error": "NOT_FOUND" }), allow_origin),
    }
}

fn handle_tcp_client(mut stream: TcpStream, cfg: Arc<AgentConfig>, state: Arc<Mutex<AgentState>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut raw = Vec::with_capacity(4096);
    let mut buf = [0u8; 4096];
    let header_end;
    loop {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if let Some(p) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = p + 4;
                    break;
                }
                if raw.len() > 16 * 1024 {
                    return;
                }
            }
        }
    }
    let header_str = String::from_utf8_lossy(&raw[..header_end - 4]);
    let mut lines = header_str.lines();
    let mut parts = lines.next().unwrap_or_default().split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let path = parts.next().unwrap_or("/").split('?').next().unwrap_or("/").to_owned();
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_AGENT_BODY_BYTES {
        let _ = stream.write_all(b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let mut body = raw[header_end..].to_vec();
    while body.len() < content_len {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => body.extend_from_slice(&buf[..n]),
        }
    }
    body.truncate(content_len);

    let req = AgentRequest {
        method,
        path,
        headers,
        body,
    };
    let resp = match state.lock() {
        Ok(mut guard) => handle_agent_request(&cfg, &mut guard, &req),
        Err(_) => json_resp("500 Internal Server Error", json!({ "ok": false, "error": "LOCK_FAILED" }), None),
    };
    let mut out = format!(
        "HTTP/1.1 {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\n",
        resp.status,
        resp.body.len()
    );
    if let Some(orig) = resp.allow_origin {
        out.push_str(&format!(
            "Access-Control-Allow-Origin: {orig}\r\nAccess-Control-Allow-Headers: Content-Type, X-BHOJANTRA-Agent-Token\r\nAccess-Control-Allow-Methods: GET, PUT, POST, OPTIONS\r\n"
        ));
    }
    out.push_str("Connection: close\r\n\r\n");
    out.push_str(&resp.body);
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.flush();
}

/// Runs the loopback-only print agent daemon on `127.0.0.1:9199`.
pub fn run_print_agent(cfg: AgentConfig) -> Result<(), Box<dyn std::error::Error>> {
    cfg.validate()?;
    let addr = format!("{DEFAULT_BIND_HOST}:{DEFAULT_AGENT_PORT}");
    let listener = TcpListener::bind(&addr)?;
    let shared_cfg = Arc::new(cfg);
    let shared_state = Arc::new(Mutex::new(AgentState::default()));
    eprintln!("BHOJANTRA print-agent listening on http://{addr}");
    for stream in listener.incoming().flatten() {
        let c = Arc::clone(&shared_cfg);
        let s = Arc::clone(&shared_state);
        thread::spawn(move || handle_tcp_client(stream, c, s));
    }
    Ok(())
}
