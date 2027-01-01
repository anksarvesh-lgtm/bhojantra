//! Unified One-App Service Hub routes (`/v1/services/*`).
//! Live TCP/HTTP probing of all isolated loopback open-source adapter services
//! (`openwa:2785`, `hrms:8001`, `erpnext:8002`, `ury:8003`, `orderrestro:8004`)
//! plus embedded engine inventory (`micro-llm`, `seb-lockdown`, `mobilefacenet-192`).
//! Zero secret leakage; strictly restricted to Founder/Owner/StoreManager roles.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use bhojantra_core::Role;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

#[derive(Clone, Copy)]
struct ServiceSpec {
    id: &'static str,
    name: &'static str,
    license: &'static str,
    port: u16,
    health_path: &'static str,
    compose_rel: &'static str,
    desktop_only: bool,
}

const SERVICES: [ServiceSpec; 5] = [
    ServiceSpec {
        id: "openwa",
        name: "OpenWA WhatsApp Gateway",
        license: "MIT",
        port: 2785,
        health_path: "/api/health/ready",
        compose_rel: "adapters/openwa/docker-compose.yml",
        desktop_only: true,
    },
    ServiceSpec {
        id: "hrms",
        name: "Frappe HRMS",
        license: "GPL-3.0",
        port: 8001,
        health_path: "/api/method/ping",
        compose_rel: "adapters/hrms/docker-compose.yml",
        desktop_only: false,
    },
    ServiceSpec {
        id: "erpnext",
        name: "ERPNext Accounting",
        license: "GPL-3.0",
        port: 8002,
        health_path: "/api/method/ping",
        compose_rel: "adapters/erpnext/docker-compose.yml",
        desktop_only: false,
    },
    ServiceSpec {
        id: "ury",
        name: "URY Restaurant POS",
        license: "AGPL-3.0",
        port: 8003,
        health_path: "/api/method/ping",
        compose_rel: "adapters/ury/docker-compose.yml",
        desktop_only: false,
    },
    ServiceSpec {
        id: "orderrestro",
        name: "OrderRestro POS",
        license: "AGPL-3.0",
        port: 8004,
        health_path: "/api/health",
        compose_rel: "adapters/orderrestro/docker-compose.yml",
        desktop_only: false,
    },
];

fn probe_loopback_http(port: u16, path: &str) -> (bool, bool, String) {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(180)) else {
        return (false, false, "port closed".to_owned());
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(350)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
    let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return (true, false, "write failed".to_owned());
    }
    let mut buf = [0u8; 256];
    let n = stream.read(&mut buf).unwrap_or(0);
    if n == 0 {
        return (true, false, "empty reply".to_owned());
    }
    let head = String::from_utf8_lossy(&buf[..n]);
    let status_line = head.lines().next().unwrap_or("").trim();
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let healthy = (200..400).contains(&code) || code == 401 || code == 403;
    (true, healthy, format!("HTTP {code} ({path})"))
}

fn require_hub_role(state: &ServerState, req: &HttpRequest, now: u64) -> Result<(), HttpResponse> {
    let sess = state.require_auth(req, now)?;
    let allowed = matches!(sess.1.role, Role::Founder | Role::Owner | Role::Admin | Role::Manager);
    if !allowed {
        return Err(HttpResponse::json(
            "403 Forbidden",
            json!({ "ok": false, "error": "MANAGER_OR_FOUNDER_REQUIRED" }),
        ));
    }
    Ok(())
}

fn build_status_payload() -> Value {
    let services: Vec<Value> = SERVICES
        .iter()
        .map(|s| {
            let (tcp_open, healthy, detail) = probe_loopback_http(s.port, s.health_path);
            json!({
                "id": s.id,
                "name": s.name,
                "license": s.license,
                "port": s.port,
                "health_path": s.health_path,
                "desktop_only": s.desktop_only,
                "compose": s.compose_rel,
                "tcp_open": tcp_open,
                "healthy": healthy,
                "detail": detail,
            })
        })
        .collect();
    json!({
        "ok": true,
        "services": services,
        "embedded": [
            { "id": "micro-llm", "name": "Micro-LLM & Voice (Pure Rust)", "license": "MIT", "status": "embedded" },
            { "id": "seb-lockdown", "name": "SEB Kiosk Lockdown (14 policies)", "license": "MPL-2.0", "status": "embedded" },
            { "id": "mobilefacenet-192", "name": "MobileFaceNet-192 TFLite (Android)", "license": "BSD-3-Clause", "status": "embedded" }
        ],
        "orchestrator": "python3 native/adapters/service_hub.py <probe|env-init|start all|stop all>"
    })
}

impl ServerState {
    pub fn dispatch_services_hub(&mut self, req: &HttpRequest, now: u64) -> Option<HttpResponse> {
        if !req.path.starts_with("/v1/services") {
            return None;
        }
        if let Err(resp) = require_hub_role(self, req, now) {
            return Some(resp);
        }
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/services/status") | ("POST", "/v1/services/probe") => {
                Some(HttpResponse::json("200 OK", build_status_payload()))
            }
            ("GET", "/v1/services/plan") => Some(HttpResponse::json(
                "200 OK",
                json!({
                    "ok": true,
                    "steps": [
                        { "step": 1, "action": "Generate CSPRNG .env files", "cmd": "python3 native/adapters/service_hub.py env-init" },
                        { "step": 2, "action": "Probe live ports & health", "cmd": "python3 native/adapters/service_hub.py probe" },
                        { "step": 3, "action": "Start OpenWA / HRMS / ERPNext / URY / OrderRestro", "cmd": "python3 native/adapters/service_hub.py start all" },
                        { "step": 4, "action": "Stop all adapter containers", "cmd": "python3 native/adapters/service_hub.py stop all" }
                    ]
                }),
            )),
            _ => Some(HttpResponse::json(
                "404 Not Found",
                json!({ "ok": false, "error": "UNKNOWN_SERVICE_HUB_ROUTE" }),
            )),
        }
    }
}
