//! Immutable, Tamper-Evident, Hash-Chained Activity / Audit Log Backend:
//! - Every row carries `prev_hash` + SHA-256 `entry_hash` forming an unbroken chain
//! - Any `PUT`/`PATCH`/`DELETE` request returns `405 Method Not Allowed` (`AUDIT_LOG_IMMUTABLE`)
//! - Strips NUL bytes and clamps field lengths before append
//! - Safe proxy-hop `client_ip` extraction (`pick_client_ip`)
//! - Outlet-scoped read filtering, pagination (`<= 200`), distinct entity/action chips,
//!   chain-integrity verification (`/verify`), and CWE-1236 safe CSV export (`/export.csv`)
//! - Atomic disk persistence to `BHOJANTRA_DATA_DIR/bhojantra_audit_logs.json`

use crate::backends::{AuditLogEntry, HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::security::{ct_eq, hex_encode, sha256};
use bhojantra_core::xlsx_io::sanitize_spreadsheet_cell;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

pub const GENESIS_AUDIT_HASH: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";
pub const MAX_AUDIT_PAGE_SIZE: usize = 200;
pub const MAX_AUDIT_EXPORT_ROWS: usize = 20_000;
pub const MAX_AUDIT_DETAIL_CHARS: usize = 1_000;
pub const MAX_AUDIT_FIELD_CHARS: usize = 191;

/// Removes NUL bytes (which break SQL drivers / audit writers) and clamps length.
pub fn sanitize_audit_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|&c| c != '\0')
        .take(max_chars)
        .collect()
}

/// Computes SHA-256 chain link digest over every immutable audit field.
pub fn compute_audit_entry_hash(entry: &AuditLogEntry) -> String {
    let canonical = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        entry.id,
        entry.prev_hash,
        entry.actor_id,
        entry.action,
        entry.target,
        entry.outlet_id,
        entry.timestamp_unix,
        entry.detail,
        entry.client_ip,
        entry.user_agent
    );
    hex_encode(&sha256(canonical.as_bytes()))
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditChainVerification {
    pub valid: bool,
    pub count: usize,
    pub head_hash: String,
    pub broken_at_id: Option<u64>,
    pub reason: Option<&'static str>,
}

/// Walks the entire hash chain from genesis to head to detect edits, gaps, or deletions.
pub fn verify_audit_chain(entries: &[AuditLogEntry]) -> AuditChainVerification {
    let mut expected_prev = GENESIS_AUDIT_HASH.to_owned();
    for entry in entries {
        if !ct_eq(entry.prev_hash.as_bytes(), expected_prev.as_bytes()) {
            return AuditChainVerification {
                valid: false,
                count: entries.len(),
                head_hash: expected_prev,
                broken_at_id: Some(entry.id),
                reason: Some("PREV_HASH_MISMATCH"),
            };
        }
        let recomputed = compute_audit_entry_hash(entry);
        if !ct_eq(entry.entry_hash.as_bytes(), recomputed.as_bytes()) {
            return AuditChainVerification {
                valid: false,
                count: entries.len(),
                head_hash: expected_prev,
                broken_at_id: Some(entry.id),
                reason: Some("ENTRY_HASH_TAMPERED"),
            };
        }
        expected_prev = entry.entry_hash.clone();
    }
    AuditChainVerification {
        valid: true,
        count: entries.len(),
        head_hash: expected_prev,
        broken_at_id: None,
        reason: None,
    }
}

fn parse_ip(raw: &str) -> Option<IpAddr> {
    let s = raw.trim();
    s.parse::<IpAddr>()
        .ok()
        .or_else(|| s.parse::<SocketAddr>().ok().map(|sa| sa.ip()))
}

/// Resolves client IP safely behind `trusted_hops` reverse proxies (`X-Forwarded-For` from right).
#[allow(dead_code)]
pub fn pick_client_ip(
    xff: Option<&str>,
    real_ip: Option<&str>,
    peer: Option<IpAddr>,
    trusted_hops: usize,
    trust_real_ip: bool,
) -> Option<IpAddr> {
    if trusted_hops == 0 {
        return peer;
    }
    let parts: Vec<&str> = xff
        .map(|s| s.split(',').map(str::trim).filter(|e| !e.is_empty()).collect())
        .unwrap_or_default();
    if parts.is_empty() {
        return match real_ip {
            Some(ip) if trust_real_ip => parse_ip(ip).or(peer),
            _ => peer,
        };
    }
    let candidate = parts[parts.len().saturating_sub(trusted_hops)];
    parse_ip(candidate).or(peer)
}

pub fn save_audit_logs_atomic(entries: &[AuditLogEntry], path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec(entries).map_err(|e| e.to_string())?;
    let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
    f.write_all(&bytes).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn load_audit_logs_from(path: &Path) -> Result<Vec<AuditLogEntry>, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

impl ServerState {
    pub(crate) fn dispatch_audit_logs(
        &self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        if p == "/v1/ops/audit-logs" || p.starts_with("/v1/ops/audit-logs/") {
            if matches!(m, "PUT" | "PATCH" | "DELETE") {
                return Some(HttpResponse::json(
                    "405 Method Not Allowed",
                    json!({ "error": "AUDIT_LOG_IMMUTABLE", "message": "Audit logs are append-only and cannot be edited or deleted." }),
                ));
            }
        }
        let resp = match (m, p) {
            ("GET", "/v1/ops/audit-logs") => self.aud_list(req, now),
            ("GET", "/v1/ops/audit-logs/entities") => self.aud_entities(req, now),
            ("GET", "/v1/ops/audit-logs/verify") => self.aud_verify(req, now),
            ("GET", "/v1/ops/audit-logs/export.csv") => self.aud_export_csv(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn aud_filtered(&self, req: &HttpRequest, role_global: bool, assigned: &[String]) -> Vec<&AuditLogEntry> {
        let outlet = query_param(req, "outlet_id");
        let actor = query_param(req, "actor_id");
        let action = query_param(req, "action");
        let target = query_param(req, "target");
        let q = query_param(req, "q").map(str::to_ascii_lowercase);
        let from_u = query_param(req, "from_unix").and_then(|s| s.parse::<u64>().ok());
        let to_u = query_param(req, "to_unix").and_then(|s| s.parse::<u64>().ok());

        self.audit_logs
            .iter()
            .rev()
            .filter(|e| {
                if !role_global && e.outlet_id != "*" && !assigned.iter().any(|o| o == &e.outlet_id) {
                    return false;
                }
                if outlet.is_some_and(|o| e.outlet_id != o) {
                    return false;
                }
                if actor.is_some_and(|a| e.actor_id != a) {
                    return false;
                }
                if action.is_some_and(|a| e.action != a) {
                    return false;
                }
                if target.is_some_and(|t| e.target != t) {
                    return false;
                }
                if from_u.is_some_and(|f| e.timestamp_unix < f) {
                    return false;
                }
                if to_u.is_some_and(|t| e.timestamp_unix > t) {
                    return false;
                }
                if let Some(ref needle) = q {
                    let hay = format!("{} {} {} {}", e.actor_id, e.action, e.target, e.detail).to_ascii_lowercase();
                    if !hay.contains(needle) {
                        return false;
                    }
                }
                true
            })
            .collect()
    }

    fn aud_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let filtered = self.aud_filtered(req, sess.role.is_global_access(), &sess.assigned_outlets);
        let total = filtered.len();
        let page = query_param(req, "page")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(1)
            .max(1);
        let page_size = query_param(req, "page_size")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, MAX_AUDIT_PAGE_SIZE);
        let total_pages = total.div_ceil(page_size).max(1);
        let skip = (page - 1).saturating_mul(page_size);
        let logs: Vec<_> = filtered.into_iter().skip(skip).take(page_size).collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "count": total,
                "page": page,
                "page_size": page_size,
                "total_pages": total_pages,
                "immutable": true,
                "logs": logs,
            }),
        )
    }

    fn aud_entities(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let actions: BTreeSet<&str> = self.audit_logs.iter().map(|e| e.action.as_str()).collect();
        let targets: BTreeSet<&str> = self.audit_logs.iter().map(|e| e.target.as_str()).collect();
        HttpResponse::json(
            "200 OK",
            json!({ "actions": actions, "targets": targets }),
        )
    }

    fn aud_verify(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let report = verify_audit_chain(&self.audit_logs);
        let status = if report.valid { "200 OK" } else { "409 Conflict" };
        HttpResponse::json(status, serde_json::to_value(report).unwrap_or_else(|_| json!({ "valid": false })))
    }

    fn aud_export_csv(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let rows = self.aud_filtered(req, sess.role.is_global_access(), &sess.assigned_outlets);
        let mut csv = String::from("id,timestamp_unix,outlet_id,actor_id,action,target,detail,prev_hash,entry_hash\n");
        for e in rows.into_iter().take(MAX_AUDIT_EXPORT_ROWS) {
            let actor = sanitize_spreadsheet_cell(&e.actor_id);
            let act = sanitize_spreadsheet_cell(&e.action);
            let tgt = sanitize_spreadsheet_cell(&e.target);
            let det = sanitize_spreadsheet_cell(&e.detail);
            csv.push_str(&format!(
                "{},{},\"{}\",\"{actor}\",\"{act}\",\"{tgt}\",\"{det}\",\"{}\",\"{}\"\n",
                e.id, e.timestamp_unix, e.outlet_id, e.prev_hash, e.entry_hash
            ));
        }
        HttpResponse::json("200 OK", json!({ "filename": "bhojantra-audit-logs.csv", "csv": csv }))
    }
}
