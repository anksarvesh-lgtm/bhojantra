//! Feature #29 Hardened Kitchen Display System (Zero-Price, Zero-PII)
//! (dispatched ahead of `dispatch_kitchen_floor_bar_rooms` and core `GET /v1/kds/orders`):
//! - Upgrades `GET /v1/kds/orders` and `GET /v1/kds/orders/station/{station}`:
//!   - Strict allowlist projection omitting all prices, taxes, totals, payment & PII fields.
//!   - Scrubs accidental phone numbers (7+ digits) and emails from kitchen notes.
//!   - Enforces outlet RBAC; hides `Voided`, `Rejected`, `Cancelled`, and (by default) `Served`.
//!   - Supports unassigned-station fallback so dishes without a station never vanish.
//!   - Computes live SLA elapsed seconds and `ok | warning | overdue` status; rush priority first.
//! - Adds `GET /v1/kds/incoming`, `GET /v1/kds/served`, `GET /v1/kds/stations`,
//!   `GET /v1/kds/progress`, `GET /v1/kds/performance`, `GET/PUT/PATCH /v1/kds/config/{outlet_id}`,
//!   and bump/action endpoints: `POST /v1/kds/orders/{id}/{status|priority|recall|reject}`.
//! - Persists atomically to `bhojantra_kds_display.json` (DDL mirror: migration 036).

use crate::backends::{HttpRequest, HttpResponse, ServerState, StoredOrder};
use crate::tools::query_param;
use bhojantra_core::ledger_math::{AcceptanceState, BillingState, KotState};
use bhojantra_core::rbac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_BUMP_EVENTS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KdsOutletConfig {
    pub outlet_id: String,
    pub warning_minutes: u16,
    pub overdue_minutes: u16,
    pub audio_alert: bool,
    pub include_unassigned_station: bool,
    pub max_active_tickets: u16,
    pub updated_unix: u64,
}

impl KdsOutletConfig {
    fn default_for(outlet_id: &str, now: u64) -> Self {
        Self {
            outlet_id: outlet_id.to_owned(),
            warning_minutes: 10,
            overdue_minutes: 20,
            audio_alert: true,
            include_unassigned_station: true,
            max_active_tickets: 40,
            updated_unix: now,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KdsTicketMeta {
    pub priority: bool,
    pub started_unix: Option<u64>,
    pub ready_unix: Option<u64>,
    pub served_unix: Option<u64>,
    pub bumped_by: Option<String>,
    pub recalled_count: u32,
    pub rejected_reason: Option<String>,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KdsBumpEvent {
    pub order_id: String,
    pub outlet_id: String,
    pub action: String,
    pub actor: String,
    pub stations: Vec<String>,
    pub prep_secs: Option<u64>,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KdsDisplayExtState {
    pub outlet_configs: BTreeMap<String, KdsOutletConfig>,
    pub ticket_meta: BTreeMap<String, KdsTicketMeta>,
    pub events: Vec<KdsBumpEvent>,
}

impl KdsDisplayExtState {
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

    fn cfg_for(&self, outlet_id: &str, now: u64) -> KdsOutletConfig {
        self.outlet_configs
            .get(outlet_id)
            .cloned()
            .unwrap_or_else(|| KdsOutletConfig::default_for(outlet_id, now))
    }

    fn record_event(&mut self, ev: KdsBumpEvent) {
        self.events.push(ev);
        if self.events.len() > MAX_BUMP_EVENTS {
            let drop_n = self.events.len() - MAX_BUMP_EVENTS;
            self.events.drain(0..drop_n);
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

/// Scrubs accidental phone numbers (7+ digits allowing space/`-`) and email tokens
/// from kitchen notes so staff-entered remarks never leak guest contact info to KDS.
fn scrub_pii_from_note(raw: &str) -> String {
    let mut out = Vec::new();
    for tok in raw.split_whitespace() {
        if tok.contains('@') && tok.contains('.') {
            out.push("[redacted]".to_owned());
            continue;
        }
        let digit_count = tok.chars().filter(|c| c.is_ascii_digit()).count();
        let phone_like = tok
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '(' | ')'));
        if digit_count >= 7 && phone_like {
            out.push("[redacted]".to_owned());
        } else {
            out.push(tok.to_owned());
        }
    }
    clean(&out.join(" "), 240)
}

fn parse_kot_state(raw: &str) -> Option<KotState> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "not_sent" | "notsent" | "new" => Some(KotState::NotSent),
        "sent" => Some(KotState::Sent),
        "preparing" | "cooking" | "in_progress" => Some(KotState::Preparing),
        "ready" => Some(KotState::Ready),
        "served" | "bumped" | "done" => Some(KotState::Served),
        "reprint_requested" | "reprint" => Some(KotState::ReprintRequested),
        _ => None,
    }
}

fn is_active_kds_order(o: &StoredOrder, include_served: bool) -> bool {
    if o.lifecycle.billing == BillingState::Voided {
        return false;
    }
    if matches!(o.lifecycle.acceptance, AcceptanceState::Rejected | AcceptanceState::Cancelled) {
        return false;
    }
    if !include_served && o.lifecycle.kot == KotState::Served {
        return false;
    }
    true
}

fn sla_status(elapsed_secs: u64, cfg: &KdsOutletConfig) -> &'static str {
    let warn = u64::from(cfg.warning_minutes) * 60;
    let over = u64::from(cfg.overdue_minutes) * 60;
    if elapsed_secs >= over {
        "overdue"
    } else if elapsed_secs >= warn {
        "warning"
    } else {
        "ok"
    }
}

fn project_ticket(
    o: &StoredOrder,
    meta: Option<&KdsTicketMeta>,
    cfg: &KdsOutletConfig,
    station_filter: Option<&str>,
    include_unassigned: bool,
    now: u64,
) -> Option<Value> {
    let st_lower = station_filter.map(|s| s.trim().to_ascii_lowercase());
    let items: Vec<Value> = o
        .items
        .iter()
        .filter(|it| match st_lower.as_deref() {
            None | Some("all") | Some("") => true,
            Some(target) => {
                it.station.eq_ignore_ascii_case(target)
                    || (include_unassigned && it.station.trim().is_empty())
            }
        })
        .map(|it| {
            json!({
                "item_name": it.item_name,
                "station": it.station,
                "notes": scrub_pii_from_note(&it.notes),
                "qty": it.qty,
            })
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    let clock_start = meta.and_then(|m| m.started_unix).unwrap_or(o.created_unix);
    let end_ts = meta.and_then(|m| m.ready_unix.or(m.served_unix)).unwrap_or(now);
    let elapsed_secs = end_ts.saturating_sub(clock_start);
    let priority = meta.is_some_and(|m| m.priority);
    let recalled_count = meta.map_or(0, |m| m.recalled_count);
    Some(json!({
        "id": o.id,
        "order_id": o.id,
        "outlet_id": o.outlet_id,
        "business_date": o.business_date,
        "kot": o.lifecycle.kot,
        "kot_state": o.lifecycle.kot,
        "acceptance": o.lifecycle.acceptance,
        "acceptance_state": o.lifecycle.acceptance,
        "version": o.lifecycle.version,
        "priority": priority,
        "recalled_count": recalled_count,
        "elapsed_secs": elapsed_secs,
        "sla_status": sla_status(elapsed_secs, cfg),
        "created_unix": o.created_unix,
        "items": items,
    }))
}

impl ServerState {
    pub(crate) fn dispatch_kds_display_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/kds/orders") => return Some(self.kd_list_orders(req, None, now)),
            ("GET", "/v1/kds/incoming") => return Some(self.kd_list_incoming(req, now)),
            ("GET", "/v1/kds/served") => return Some(self.kd_list_served(req, now)),
            ("GET", "/v1/kds/stations") => return Some(self.kd_list_stations(req, now)),
            ("GET", "/v1/kds/progress") => return Some(self.kd_progress(req, now)),
            ("GET", "/v1/kds/performance") => return Some(self.kd_performance(req, now)),
            _ => {}
        }

        if let Some(station) = p.strip_prefix("/v1/kds/orders/station/") {
            if m == "GET" && !station.is_empty() && !station.contains('/') {
                return Some(self.kd_list_orders(req, Some(station), now));
            }
        }

        if let Some(outlet_id) = p.strip_prefix("/v1/kds/config/") {
            if !outlet_id.is_empty() && !outlet_id.contains('/') {
                return match m {
                    "GET" => Some(self.kd_get_config(req, outlet_id, now)),
                    "PUT" | "PATCH" => Some(self.kd_put_config(req, outlet_id, now)),
                    _ => None,
                };
            }
        }

        if let Some(rest) = p.strip_prefix("/v1/kds/orders/") {
            if let Some((oid, action)) = rest.split_once('/') {
                if m == "POST" && !oid.is_empty() {
                    return match action {
                        "status" => Some(self.kd_update_status(req, oid, now)),
                        "priority" => Some(self.kd_set_priority(req, oid, now)),
                        "recall" => Some(self.kd_recall(req, oid, now)),
                        "reject" => Some(self.kd_reject(req, oid, now)),
                        _ => None,
                    };
                }
            }
        }

        None
    }

    fn kd_list_orders(
        &self,
        req: &HttpRequest,
        path_station: Option<&str>,
        now: u64,
    ) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid_filter = query_param(req, "outlet_id");
        if let Some(oid) = oid_filter {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, oid, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let include_served = query_param(req, "include_served")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let priority_only = query_param(req, "priority_only")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let state_filter = query_param(req, "state").and_then(parse_kot_state);
        let station_filter = path_station.or_else(|| query_param(req, "station"));
        let unassign_override = query_param(req, "include_unassigned")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"));

        let mut rows: Vec<(bool, u64, Value)> = Vec::new();
        for o in self.orders.values() {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid_filter.is_some_and(|x| o.outlet_id != x) {
                continue;
            }
            if !is_active_kds_order(o, include_served) {
                continue;
            }
            if state_filter.is_some_and(|st| o.lifecycle.kot != st) {
                continue;
            }
            let meta = self.kds_display_ext.ticket_meta.get(&o.id);
            let is_prio = meta.is_some_and(|m| m.priority);
            if priority_only && !is_prio {
                continue;
            }
            let cfg = self.kds_display_ext.cfg_for(&o.outlet_id, now);
            let include_unassigned = unassign_override.unwrap_or(cfg.include_unassigned_station);
            if let Some(ticket) = project_ticket(o, meta, &cfg, station_filter, include_unassigned, now) {
                rows.push((!is_prio, o.created_unix, ticket));
            }
        }
        rows.sort_by_key(|(not_prio, ts, _)| (*not_prio, *ts));
        let tickets: Vec<Value> = rows.into_iter().map(|(_, _, v)| v).collect();
        let overdue_count = tickets.iter().filter(|t| t["sla_status"] == "overdue").count();
        if let Some(st) = path_station {
            HttpResponse::json(
                "200 OK",
                json!({ "station": st, "count": tickets.len(), "overdue_count": overdue_count, "tickets": tickets }),
            )
        } else {
            HttpResponse::json(
                "200 OK",
                json!({ "count": tickets.len(), "overdue_count": overdue_count, "orders": tickets }),
            )
        }
    }

    fn kd_list_incoming(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid_filter = query_param(req, "outlet_id");
        let mut incoming = Vec::new();
        for o in self.orders.values() {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid_filter.is_some_and(|x| o.outlet_id != x) {
                continue;
            }
            if o.lifecycle.billing == BillingState::Voided
                || o.lifecycle.acceptance != AcceptanceState::Pending
            {
                continue;
            }
            let cfg = self.kds_display_ext.cfg_for(&o.outlet_id, now);
            let meta = self.kds_display_ext.ticket_meta.get(&o.id);
            if let Some(t) = project_ticket(o, meta, &cfg, None, true, now) {
                incoming.push(t);
            }
        }
        HttpResponse::json("200 OK", json!({ "count": incoming.len(), "incoming": incoming }))
    }

    fn kd_list_served(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid_filter = query_param(req, "outlet_id");
        let limit = query_param(req, "limit")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, 200);
        let mut list: Vec<(u64, Value)> = Vec::new();
        for o in self.orders.values() {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid_filter.is_some_and(|x| o.outlet_id != x) {
                continue;
            }
            if o.lifecycle.kot != KotState::Served {
                continue;
            }
            let meta = self.kds_display_ext.ticket_meta.get(&o.id);
            let cfg = self.kds_display_ext.cfg_for(&o.outlet_id, now);
            let served_at = meta.and_then(|m| m.served_unix).unwrap_or(o.created_unix);
            if let Some(t) = project_ticket(o, meta, &cfg, None, true, now) {
                list.push((served_at, t));
            }
        }
        list.sort_by(|a, b| b.0.cmp(&a.0));
        let tickets: Vec<Value> = list.into_iter().take(limit).map(|(_, v)| v).collect();
        HttpResponse::json("200 OK", json!({ "count": tickets.len(), "tickets": tickets }))
    }

    fn kd_list_stations(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid_filter = query_param(req, "outlet_id");
        let mut buckets: BTreeMap<String, (usize, usize, usize, usize)> = BTreeMap::new();
        for o in self.orders.values() {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid_filter.is_some_and(|x| o.outlet_id != x) || !is_active_kds_order(o, false) {
                continue;
            }
            let cfg = self.kds_display_ext.cfg_for(&o.outlet_id, now);
            let meta = self.kds_display_ext.ticket_meta.get(&o.id);
            let clock_start = meta.and_then(|m| m.started_unix).unwrap_or(o.created_unix);
            let overdue = sla_status(now.saturating_sub(clock_start), &cfg) == "overdue";
            let seen_stations: BTreeSet<String> = o
                .items
                .iter()
                .map(|it| {
                    let s = it.station.trim().to_ascii_lowercase();
                    if s.is_empty() { "unassigned".to_owned() } else { s }
                })
                .collect();
            for st in seen_stations {
                let b = buckets.entry(st).or_insert((0, 0, 0, 0));
                b.0 += 1;
                match o.lifecycle.kot {
                    KotState::Preparing => b.1 += 1,
                    KotState::Ready => b.2 += 1,
                    _ => {}
                }
                if overdue {
                    b.3 += 1;
                }
            }
        }
        let stations: Vec<Value> = buckets
            .into_iter()
            .map(|(name, (active, preparing, ready, overdue))| {
                json!({ "station": name, "active": active, "preparing": preparing, "ready": ready, "overdue": overdue })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": stations.len(), "stations": stations }))
    }

    fn kd_progress(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid_filter = query_param(req, "outlet_id");
        let items: Vec<Value> = self
            .orders
            .values()
            .filter(|o| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.outlet_id, &self.rbac_policy))
            .filter(|o| oid_filter.map_or(true, |x| o.outlet_id == x))
            .filter(|o| is_active_kds_order(o, false))
            .map(|o| {
                let cfg = self.kds_display_ext.cfg_for(&o.outlet_id, now);
                let meta = self.kds_display_ext.ticket_meta.get(&o.id);
                let elapsed = now.saturating_sub(meta.and_then(|m| m.started_unix).unwrap_or(o.created_unix));
                json!({
                    "order_id": o.id,
                    "outlet_id": o.outlet_id,
                    "kot": o.lifecycle.kot,
                    "priority": meta.is_some_and(|m| m.priority),
                    "elapsed_secs": elapsed,
                    "sla_status": sla_status(elapsed, &cfg),
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": items.len(), "progress": items }))
    }

    fn kd_update_status(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(next) = v.get("status").or_else(|| v.get("kot")).and_then(Value::as_str).and_then(parse_kot_state) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_KOT_STATUS" }));
        };
        let Some(ord) = self.orders.get_mut(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &ord.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if ord.lifecycle.billing == BillingState::Voided
            || matches!(ord.lifecycle.acceptance, AcceptanceState::Rejected | AcceptanceState::Cancelled)
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_CLOSED" }));
        }
        let expected = v.get("expected_version").and_then(Value::as_u64).unwrap_or(ord.lifecycle.version);
        if let Err(err) = ord.lifecycle.transition_kot(expected, next) {
            return HttpResponse::json("409 Conflict", json!({ "error": "LIFECYCLE_CONFLICT", "detail": format!("{err:?}") }));
        }
        let oid = ord.outlet_id.clone();
        let created = ord.created_unix;
        let ver = ord.lifecycle.version;
        let stations: Vec<String> = ord
            .items
            .iter()
            .map(|i| if i.station.trim().is_empty() { "unassigned".to_owned() } else { i.station.to_ascii_lowercase() })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let meta = self.kds_display_ext.ticket_meta.entry(order_id.to_owned()).or_default();
        let mut prep_secs = None;
        match next {
            KotState::Preparing => {
                if meta.started_unix.is_none() {
                    meta.started_unix = Some(now);
                }
            }
            KotState::Ready => {
                let start = meta.started_unix.unwrap_or(created);
                meta.ready_unix = Some(now);
                prep_secs = Some(now.saturating_sub(start));
            }
            KotState::Served => {
                let start = meta.started_unix.unwrap_or(created);
                if meta.ready_unix.is_none() {
                    meta.ready_unix = Some(now);
                }
                meta.served_unix = Some(now);
                meta.bumped_by = Some(sess.user_id.clone());
                prep_secs = Some(meta.ready_unix.unwrap_or(now).saturating_sub(start));
            }
            _ => {}
        }
        meta.updated_unix = now;
        self.kds_display_ext.record_event(KdsBumpEvent {
            order_id: order_id.to_owned(),
            outlet_id: oid.clone(),
            action: format!("{next:?}"),
            actor: sess.user_id.clone(),
            stations,
            prep_secs,
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "kds.status", order_id, &oid, now, &format!("{next:?}"));
        HttpResponse::json("200 OK", json!({ "order_id": order_id, "kot": next, "version": ver, "prep_secs": prep_secs }))
    }

    fn kd_set_priority(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(ord) = self.orders.get(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &ord.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let priority = v.get("priority").and_then(Value::as_bool).unwrap_or(true);
        let oid = ord.outlet_id.clone();
        let meta = self.kds_display_ext.ticket_meta.entry(order_id.to_owned()).or_default();
        meta.priority = priority;
        meta.updated_unix = now;
        self.log_audit(&sess.user_id, "kds.priority", order_id, &oid, now, if priority { "rush" } else { "normal" });
        HttpResponse::json("200 OK", json!({ "order_id": order_id, "priority": priority }))
    }

    fn kd_recall(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(ord) = self.orders.get_mut(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &ord.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if !matches!(ord.lifecycle.kot, KotState::Served | KotState::Ready) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ONLY_READY_OR_SERVED_CAN_RECALL" }));
        }
        ord.lifecycle.kot = KotState::Preparing;
        ord.lifecycle.version += 1;
        let oid = ord.outlet_id.clone();
        let ver = ord.lifecycle.version;
        let meta = self.kds_display_ext.ticket_meta.entry(order_id.to_owned()).or_default();
        meta.served_unix = None;
        meta.ready_unix = None;
        meta.recalled_count = meta.recalled_count.saturating_add(1);
        meta.updated_unix = now;
        let rc = meta.recalled_count;
        self.kds_display_ext.record_event(KdsBumpEvent {
            order_id: order_id.to_owned(),
            outlet_id: oid.clone(),
            action: "recall".to_owned(),
            actor: sess.user_id.clone(),
            stations: vec![],
            prep_secs: None,
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "kds.recall", order_id, &oid, now, &format!("count={rc}"));
        HttpResponse::json("200 OK", json!({ "order_id": order_id, "kot": KotState::Preparing, "version": ver, "recalled_count": rc }))
    }

    fn kd_reject(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or(""), 200);
        if reason.len() < 3 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "REJECT_REASON_REQUIRED" }));
        }
        let Some(ord) = self.orders.get_mut(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &ord.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if ord.lifecycle.confirm_started && !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OVERRIDE_REQUIRED" }));
        }
        ord.lifecycle.acceptance = AcceptanceState::Rejected;
        ord.void_reason = Some(reason.clone());
        ord.lifecycle.version += 1;
        let oid = ord.outlet_id.clone();
        let meta = self.kds_display_ext.ticket_meta.entry(order_id.to_owned()).or_default();
        meta.rejected_reason = Some(reason.clone());
        meta.updated_unix = now;
        self.log_audit(&sess.user_id, "kds.reject", order_id, &oid, now, &reason);
        HttpResponse::json("200 OK", json!({ "order_id": order_id, "acceptance": AcceptanceState::Rejected, "reason": reason }))
    }

    fn kd_get_config(&self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let cfg = self.kds_display_ext.cfg_for(outlet_id, now);
        HttpResponse::json("200 OK", json!({ "config": cfg }))
    }

    fn kd_put_config(&mut self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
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
        let mut cfg = self.kds_display_ext.cfg_for(outlet_id, now);
        if let Some(w) = v.get("warning_minutes").and_then(Value::as_u64) {
            cfg.warning_minutes = w.clamp(1, 180) as u16;
        }
        if let Some(o) = v.get("overdue_minutes").and_then(Value::as_u64) {
            cfg.overdue_minutes = o.clamp(2, 240) as u16;
        }
        if cfg.overdue_minutes <= cfg.warning_minutes {
            cfg.overdue_minutes = cfg.warning_minutes.saturating_add(5);
        }
        if let Some(b) = v.get("audio_alert").and_then(Value::as_bool) { cfg.audio_alert = b; }
        if let Some(b) = v.get("include_unassigned_station").and_then(Value::as_bool) { cfg.include_unassigned_station = b; }
        if let Some(m) = v.get("max_active_tickets").and_then(Value::as_u64) { cfg.max_active_tickets = m.clamp(5, 500) as u16; }
        cfg.updated_unix = now;
        self.kds_display_ext.outlet_configs.insert(outlet_id.to_owned(), cfg.clone());
        self.log_audit(&sess.user_id, "kds.config", outlet_id, outlet_id, now, "updated");
        HttpResponse::json("200 OK", json!({ "config": cfg }))
    }

    fn kd_performance(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid_filter = query_param(req, "outlet_id");
        let mut by_station: BTreeMap<String, (usize, u64)> = BTreeMap::new();
        for ev in &self.kds_display_ext.events {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &ev.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid_filter.is_some_and(|x| ev.outlet_id != x) {
                continue;
            }
            let Some(secs) = ev.prep_secs else { continue };
            for st in &ev.stations {
                let b = by_station.entry(st.clone()).or_insert((0, 0));
                b.0 += 1;
                b.1 = b.1.saturating_add(secs);
            }
        }
        let stations: Vec<Value> = by_station
            .into_iter()
            .map(|(st, (count, total_secs))| {
                json!({
                    "station": st,
                    "tickets_completed": count,
                    "avg_prep_secs": if count == 0 { 0 } else { total_secs / count as u64 },
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "stations": stations }))
    }
}
