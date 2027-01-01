//! Feature #30 Hardened Kitchen Tickets, Waiter Slips & Reprint Marking
//! (dispatched ahead of `dispatch_phase3` and `dispatch_kitchen_floor_bar_rooms`):
//! - Upgrades `POST /v1/kds/kot-diff` (outlet RBAC, PII scrubbing in notes, reprint enable
//!   policy, ticket type classification `NEW|MODIFIED|CANCELLED|PARTIALLY_CANCELLED|REPRINT`,
//!   station-split ticket buckets, persistent metadata & `*** REPRINT #n ***` banner).
//! - Upgrades `GET /v1/kds/tickets/{kot_id}` (returns persisted table label, stamp,
//!   print/reprint counts, station tickets, diffs, waiter slip & cancel-verify state; falls
//!   back to `phase3.kot_snapshots` for tickets created via legacy flows).
//! - Adds `GET /v1/kds/tickets`, `GET /v1/kds/tickets/{kot_id}/waiter-slip`,
//!   `POST /v1/kds/tickets/{kot_id}/reprint` (mandatory reason + `409 KOT_NOT_YET_PRINTED`),
//!   `GET /v1/kds/tickets/{kot_id}/reprints`, `POST /v1/kds/tickets/{kot_id}/verify-cancel`
//!   (management-only cancellation verification), and `GET/PUT/PATCH /v1/kds/print-policy/{outlet_id}`.
//! - Persists atomically to `bhojantra_kot_tickets.json` (DDL mirror: migration 037).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ops_phase3::{
    diff_kot_lines, format_combined_waiter_slip, KotDiffEntry, KotLineSnapshot,
};
use bhojantra_core::rbac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_REPRINT_EVENTS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KotPrintPolicy {
    pub outlet_id: String,
    pub enable_reprint: bool,
    pub require_reprint_reason: bool,
    pub split_by_station: bool,
    pub show_order_type: bool,
    pub updated_unix: u64,
}

impl KotPrintPolicy {
    fn default_for(outlet_id: &str, now: u64) -> Self {
        Self {
            outlet_id: outlet_id.to_owned(),
            enable_reprint: true,
            require_reprint_reason: true,
            split_by_station: true,
            show_order_type: true,
            updated_unix: now,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KotTicketRecord {
    pub kot_id: String,
    pub outlet_id: String,
    pub order_id: Option<String>,
    pub table_label: String,
    pub order_type: String,
    pub ticket_type: String,
    pub stamp: String,
    pub print_count: u32,
    pub reprint_count: u32,
    pub reprint_banner: Option<String>,
    pub lines: Vec<KotLineSnapshot>,
    pub diffs: Vec<KotDiffEntry>,
    pub waiter_slip: String,
    pub station_tickets: BTreeMap<String, Vec<KotDiffEntry>>,
    pub created_by: String,
    pub created_unix: u64,
    pub updated_unix: u64,
    pub last_reprint_reason: Option<String>,
    pub last_reprint_by: Option<String>,
    pub last_reprint_unix: Option<u64>,
    pub cancel_verified: bool,
    pub cancel_verified_by: Option<String>,
    pub cancel_verified_unix: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KotReprintEvent {
    pub kot_id: String,
    pub outlet_id: String,
    pub copy_no: u32,
    pub reason: String,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KotTicketsExtState {
    pub policies: BTreeMap<String, KotPrintPolicy>,
    pub tickets: BTreeMap<String, KotTicketRecord>,
    pub reprint_log: Vec<KotReprintEvent>,
}

impl KotTicketsExtState {
    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_from(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }

    fn policy_for(&self, outlet_id: &str, now: u64) -> KotPrintPolicy {
        self.policies
            .get(outlet_id)
            .cloned()
            .unwrap_or_else(|| KotPrintPolicy::default_for(outlet_id, now))
    }

    fn push_reprint(&mut self, ev: KotReprintEvent) {
        self.reprint_log.push(ev);
        if self.reprint_log.len() > MAX_REPRINT_EVENTS {
            let drop_n = self.reprint_log.len() - MAX_REPRINT_EVENTS;
            self.reprint_log.drain(0..drop_n);
        }
    }
}

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn scrub_note(raw: &str) -> String {
    let mut out = Vec::new();
    for tok in raw.split_whitespace() {
        if tok.contains('@') && tok.contains('.') {
            out.push("[redacted]".to_owned());
            continue;
        }
        let digits = tok.chars().filter(|c| c.is_ascii_digit()).count();
        let phone_like = tok
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '(' | ')'));
        if digits >= 7 && phone_like {
            out.push("[redacted]".to_owned());
        } else {
            out.push(tok.to_owned());
        }
    }
    clean(&out.join(" "), 240)
}

fn classify_ticket_type(prev: &[KotLineSnapshot], curr: &[KotLineSnapshot], diffs: &[KotDiffEntry], is_reprint: bool) -> &'static str {
    if prev.is_empty() && !curr.is_empty() {
        "NEW"
    } else if curr.is_empty() && !prev.is_empty() {
        "CANCELLED"
    } else if diffs.is_empty() && is_reprint {
        "REPRINT"
    } else if diffs.iter().any(|d| d.delta < 0) {
        "PARTIALLY_CANCELLED"
    } else {
        "MODIFIED"
    }
}

fn split_by_station(diffs: &[KotDiffEntry]) -> BTreeMap<String, Vec<KotDiffEntry>> {
    let mut buckets: BTreeMap<String, Vec<KotDiffEntry>> = BTreeMap::new();
    for d in diffs {
        let key = {
            let s = d.station.trim().to_ascii_lowercase();
            if s.is_empty() { "unassigned".to_owned() } else { s }
        };
        buckets.entry(key).or_default().push(d.clone());
    }
    buckets
}

fn build_waiter_slip(
    kot_id: &str,
    table_label: &str,
    order_type: &str,
    ticket_type: &str,
    reprint_banner: Option<&str>,
    diffs: &[KotDiffEntry],
    show_order_type: bool,
) -> String {
    let base = format_combined_waiter_slip(kot_id, table_label, diffs);
    let mut lines = Vec::new();
    if let Some(banner) = reprint_banner {
        lines.push(banner.to_owned());
    }
    if show_order_type {
        lines.push(format!("TYPE: {ticket_type} | CHANNEL: {}", order_type.to_ascii_uppercase()));
    } else {
        lines.push(format!("TYPE: {ticket_type}"));
    }
    lines.push(base);
    lines.join("\n")
}

fn build_station_slips(
    kot_id: &str,
    table_label: &str,
    reprint_banner: Option<&str>,
    station_tickets: &BTreeMap<String, Vec<KotDiffEntry>>,
) -> BTreeMap<String, String> {
    let mut slips = BTreeMap::new();
    for (st, entries) in station_tickets {
        let mut head = Vec::new();
        if let Some(b) = reprint_banner {
            head.push(b.to_owned());
        }
        head.push(format!("STATION: {}", st.to_ascii_uppercase()));
        head.push(format_combined_waiter_slip(kot_id, table_label, entries));
        slips.insert(st.clone(), head.join("\n"));
    }
    slips
}

impl ServerState {
    pub(crate) fn dispatch_kot_tickets_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("POST", "/v1/kds/kot-diff") => return Some(self.kt_kot_diff(req, now)),
            ("GET", "/v1/kds/tickets") => return Some(self.kt_list_tickets(req, now)),
            _ => {}
        }

        if let Some(oid) = p.strip_prefix("/v1/kds/print-policy/") {
            if !oid.is_empty() && !oid.contains('/') {
                return match m {
                    "GET" => Some(self.kt_get_policy(req, oid, now)),
                    "PUT" | "PATCH" => Some(self.kt_put_policy(req, oid, now)),
                    _ => None,
                };
            }
        }

        if let Some(rest) = p.strip_prefix("/v1/kds/tickets/") {
            if let Some((kot_id, action)) = rest.split_once('/') {
                if !kot_id.is_empty() {
                    return match (m, action) {
                        ("GET", "waiter-slip") => Some(self.kt_waiter_slip(req, kot_id, now)),
                        ("GET", "reprints") => Some(self.kt_reprint_history(req, kot_id, now)),
                        ("POST", "reprint") => Some(self.kt_reprint(req, kot_id, now)),
                        ("POST", "verify-cancel") => Some(self.kt_verify_cancel(req, kot_id, now)),
                        _ => None,
                    };
                }
            } else if m == "GET" && !rest.is_empty() {
                return Some(self.kt_get_ticket(req, rest, now));
            }
        }

        None
    }

    fn kt_kot_diff(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let kot_id = clean(v.get("kot_id").and_then(Value::as_str).unwrap_or(""), 64);
        if kot_id.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "KOT_ID_REQUIRED" }));
        }
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let table = clean(v.get("table").and_then(Value::as_str).unwrap_or("Counter"), 48);
        let order_type = clean(v.get("order_type").and_then(Value::as_str).unwrap_or("dine_in"), 24).to_ascii_lowercase();
        let order_id = v.get("order_id").and_then(Value::as_str).map(|s| clean(s, 64)).filter(|s| !s.is_empty());
        let reprint = v.get("reprint").and_then(Value::as_bool).unwrap_or(false);
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or(""), 200);
        let policy = self.kot_tickets_ext.policy_for(&outlet_id, now);
        if reprint && !policy.enable_reprint {
            return HttpResponse::json("403 Forbidden", json!({ "error": "KOT_REPRINT_DISABLED" }));
        }
        let mut lines: Vec<KotLineSnapshot> = match v
            .get("lines")
            .cloned()
            .ok_or(())
            .and_then(|x| serde_json::from_value(x).map_err(|_| ()))
        {
            Ok(l) => l,
            Err(_) => return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_LINES" })),
        };
        for l in &mut lines {
            l.notes = scrub_note(&l.notes);
            l.station = l.station.trim().to_ascii_lowercase();
        }
        let ticket = if reprint {
            self.phase3.print_guard.reprint(&kot_id)
        } else {
            match self.phase3.print_guard.print_once(&kot_id) {
                Ok(t) => t,
                Err(code) => return HttpResponse::json("409 Conflict", json!({ "error": code })),
            }
        };
        let prev = self.phase3.kot_snapshots.get(&kot_id).cloned().unwrap_or_default();
        let diffs = diff_kot_lines(&prev, &lines);
        let ttype = classify_ticket_type(&prev, &lines, &diffs, reprint).to_owned();
        let reprint_count = if reprint { ticket.print_count.saturating_sub(1).max(1) } else { 0 };
        let banner = reprint.then(|| format!("*** REPRINT #{reprint_count} ***"));
        let station_tickets = if policy.split_by_station {
            split_by_station(&diffs)
        } else {
            BTreeMap::new()
        };
        let slip = build_waiter_slip(
            &kot_id,
            &table,
            &order_type,
            &ttype,
            banner.as_deref(),
            &diffs,
            policy.show_order_type,
        );
        self.phase3.kot_snapshots.insert(kot_id.clone(), lines.clone());
        let overdue = self.phase3.watchdog.tick(now, diffs.len());
        self.phase3.watchdog.acknowledge(now);

        let rec = KotTicketRecord {
            kot_id: kot_id.clone(),
            outlet_id: outlet_id.clone(),
            order_id,
            table_label: table,
            order_type,
            ticket_type: ttype.clone(),
            stamp: ticket.stamp.clone(),
            print_count: ticket.print_count,
            reprint_count,
            reprint_banner: banner.clone(),
            lines,
            diffs: diffs.clone(),
            waiter_slip: slip.clone(),
            station_tickets: station_tickets.clone(),
            created_by: self
                .kot_tickets_ext
                .tickets
                .get(&kot_id)
                .map(|r| r.created_by.clone())
                .unwrap_or_else(|| sess.user_id.clone()),
            created_unix: self
                .kot_tickets_ext
                .tickets
                .get(&kot_id)
                .map(|r| r.created_unix)
                .unwrap_or(now),
            updated_unix: now,
            last_reprint_reason: if reprint && !reason.is_empty() { Some(reason.clone()) } else { None },
            last_reprint_by: reprint.then(|| sess.user_id.clone()),
            last_reprint_unix: reprint.then_some(now),
            cancel_verified: false,
            cancel_verified_by: None,
            cancel_verified_unix: None,
        };
        if reprint {
            self.kot_tickets_ext.push_reprint(KotReprintEvent {
                kot_id: kot_id.clone(),
                outlet_id: outlet_id.clone(),
                copy_no: reprint_count,
                reason: if reason.is_empty() { "reprint_via_kot_diff".to_owned() } else { reason },
                actor: sess.user_id.clone(),
                ts_unix: now,
            });
        }
        self.kot_tickets_ext.tickets.insert(kot_id.clone(), rec);
        self.log_audit(
            &sess.user_id,
            if reprint { "kot.reprint" } else { "kot.print" },
            &kot_id,
            &outlet_id,
            now,
            &format!("type={ttype};copy={}", ticket.print_count),
        );
        HttpResponse::json(
            "200 OK",
            json!({
                "ticket": ticket,
                "ticket_type": ttype,
                "reprint_banner": banner,
                "diffs": diffs,
                "station_tickets": station_tickets,
                "waiter_slip": slip,
                "watchdog_overdue": overdue,
            }),
        )
    }

    fn kt_list_tickets(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let st = query_param(req, "station").map(|s| s.to_ascii_lowercase());
        let tt = query_param(req, "ticket_type").map(|s| s.to_ascii_uppercase());
        let reprint_only = query_param(req, "reprint_only")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let unverified_cancels = query_param(req, "unverified_cancels")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let list: Vec<_> = self
            .kot_tickets_ext
            .tickets
            .values()
            .filter(|t| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.outlet_id, &self.rbac_policy))
            .filter(|t| oid.map_or(true, |x| t.outlet_id == x))
            .filter(|t| st.as_deref().map_or(true, |x| t.station_tickets.contains_key(x) || t.lines.iter().any(|l| l.station == x)))
            .filter(|t| tt.as_deref().map_or(true, |x| t.ticket_type == x))
            .filter(|t| !reprint_only || t.reprint_count > 0)
            .filter(|t| !unverified_cancels || (matches!(t.ticket_type.as_str(), "CANCELLED" | "PARTIALLY_CANCELLED") && !t.cancel_verified))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "tickets": list }))
    }

    fn kt_get_ticket(&self, req: &HttpRequest, kot_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if let Some(rec) = self.kot_tickets_ext.tickets.get(kot_id) {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &rec.outlet_id, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
            return HttpResponse::json("200 OK", json!({ "ticket": rec, "waiter_slip": rec.waiter_slip, "lines": rec.lines }));
        }
        let Some(lines) = self.phase3.kot_snapshots.get(kot_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "KOT_NOT_FOUND" }));
        };
        let diffs = diff_kot_lines(&[], lines);
        let slip = format_combined_waiter_slip(kot_id, "Table", &diffs);
        HttpResponse::json("200 OK", json!({ "kot_id": kot_id, "lines": lines, "waiter_slip": slip }))
    }

    fn kt_waiter_slip(&self, req: &HttpRequest, kot_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(rec) = self.kot_tickets_ext.tickets.get(kot_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "KOT_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &rec.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let station_slips = build_station_slips(
            &rec.kot_id,
            &rec.table_label,
            rec.reprint_banner.as_deref(),
            &rec.station_tickets,
        );
        HttpResponse::json(
            "200 OK",
            json!({
                "kot_id": rec.kot_id,
                "stamp": rec.stamp,
                "print_count": rec.print_count,
                "reprint_banner": rec.reprint_banner,
                "waiter_slip": rec.waiter_slip,
                "station_slips": station_slips,
            }),
        )
    }

    fn kt_reprint(&mut self, req: &HttpRequest, kot_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let reason = clean(body.get("reason").and_then(Value::as_str).unwrap_or(""), 200);
        let Some(outlet_id) = self.kot_tickets_ext.tickets.get(kot_id).map(|t| t.outlet_id.clone()) else {
            return HttpResponse::json("409 Conflict", json!({ "error": "KOT_NOT_YET_PRINTED" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let policy = self.kot_tickets_ext.policy_for(&outlet_id, now);
        if !policy.enable_reprint {
            return HttpResponse::json("403 Forbidden", json!({ "error": "KOT_REPRINT_DISABLED" }));
        }
        if policy.require_reprint_reason && reason.len() < 3 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "REPRINT_REASON_REQUIRED" }));
        }
        let guard_ticket = self.phase3.print_guard.reprint(kot_id);
        let rec = self.kot_tickets_ext.tickets.get_mut(kot_id).unwrap();
        rec.stamp = "REPRINT".to_owned();
        rec.print_count = guard_ticket.print_count;
        rec.reprint_count = rec.reprint_count.saturating_add(1);
        let copy_no = rec.reprint_count;
        let banner = format!("*** REPRINT #{copy_no} ***");
        rec.reprint_banner = Some(banner.clone());
        rec.waiter_slip = build_waiter_slip(
            &rec.kot_id,
            &rec.table_label,
            &rec.order_type,
            "REPRINT",
            Some(&banner),
            &rec.diffs,
            policy.show_order_type,
        );
        rec.last_reprint_reason = Some(reason.clone());
        rec.last_reprint_by = Some(sess.user_id.clone());
        rec.last_reprint_unix = Some(now);
        rec.updated_unix = now;
        let snap = rec.clone();
        self.kot_tickets_ext.push_reprint(KotReprintEvent {
            kot_id: kot_id.to_owned(),
            outlet_id: outlet_id.clone(),
            copy_no,
            reason: reason.clone(),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "kot.reprint", kot_id, &outlet_id, now, &format!("copy={copy_no};{reason}"));
        HttpResponse::json(
            "200 OK",
            json!({
                "kot_id": kot_id,
                "stamp": "REPRINT",
                "reprint_banner": banner,
                "print_count": snap.print_count,
                "reprint_count": copy_no,
                "waiter_slip": snap.waiter_slip,
            }),
        )
    }

    fn kt_reprint_history(&self, req: &HttpRequest, kot_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let events: Vec<_> = self
            .kot_tickets_ext
            .reprint_log
            .iter()
            .filter(|e| e.kot_id == kot_id)
            .collect();
        HttpResponse::json("200 OK", json!({ "kot_id": kot_id, "count": events.len(), "reprints": events }))
    }

    fn kt_verify_cancel(&mut self, req: &HttpRequest, kot_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Some(rec) = self.kot_tickets_ext.tickets.get_mut(kot_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "KOT_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &rec.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if !matches!(rec.ticket_type.as_str(), "CANCELLED" | "PARTIALLY_CANCELLED") {
            return HttpResponse::json("409 Conflict", json!({ "error": "KOT_NOT_CANCELLED" }));
        }
        rec.cancel_verified = true;
        rec.cancel_verified_by = Some(sess.user_id.clone());
        rec.cancel_verified_unix = Some(now);
        rec.updated_unix = now;
        let oid = rec.outlet_id.clone();
        self.log_audit(&sess.user_id, "kot.verify_cancel", kot_id, &oid, now, "verified");
        HttpResponse::json("200 OK", json!({ "kot_id": kot_id, "cancel_verified": true, "verified_by": sess.user_id }))
    }

    fn kt_get_policy(&self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        HttpResponse::json("200 OK", json!({ "policy": self.kot_tickets_ext.policy_for(outlet_id, now) }))
    }

    fn kt_put_policy(&mut self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        if !self.outlets.contains_key(outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let mut pol = self.kot_tickets_ext.policy_for(outlet_id, now);
        if let Some(b) = v.get("enable_reprint").and_then(Value::as_bool) { pol.enable_reprint = b; }
        if let Some(b) = v.get("require_reprint_reason").and_then(Value::as_bool) { pol.require_reprint_reason = b; }
        if let Some(b) = v.get("split_by_station").and_then(Value::as_bool) { pol.split_by_station = b; }
        if let Some(b) = v.get("show_order_type").and_then(Value::as_bool) { pol.show_order_type = b; }
        pol.updated_unix = now;
        self.kot_tickets_ext.policies.insert(outlet_id.to_owned(), pol.clone());
        self.log_audit(&sess.user_id, "kot.print_policy", outlet_id, outlet_id, now, "updated");
        HttpResponse::json("200 OK", json!({ "policy": pol }))
    }
}
