//! Feature #31 Hardened Course Timing & Delay Watchdog
//! (dispatched ahead of `dispatch_phase3` and `dispatch_kitchen_floor_bar_rooms`):
//! - Upgrades `POST /v1/kds/courses` (outlet RBAC when order exists, persistent timestamps:
//!   `held_at_unix`, `fire_after_unix`, `fired_at_unix`, `ready_at_unix`, `served_at_unix`,
//!   plus optional `fire_in_minutes` & audit log; synced with `phase3.courses`).
//! - Upgrades `GET /v1/kds/courses/{order_id}` (returns legacy `courses` map plus `timings`
//!   with `elapsed_secs`, `due_to_fire`, `prep_secs` & `overdue`).
//! - Adds `POST /v1/kds/courses/{order_id}/fire-next`, `GET /v1/kds/courses/delayed`,
//!   and `GET/PUT/PATCH /v1/kds/courses/pacing/{outlet_id}`.
//! - Upgrades `GET /v1/kds/watchdog` with live delayed courses/orders counts and adds
//!   `POST /v1/kds/watchdog/tick` and `POST /v1/kds/watchdog/ack`.
//! - Persists atomically to `bhojantra_course_watchdog.json` (DDL mirror: migration 038).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ledger_math::{AcceptanceState, BillingState, KotState};
use bhojantra_core::ops_phase3::{CourseKind, CourseState};
use bhojantra_core::rbac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_ALERTS: usize = 300;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutletCoursePacing {
    pub outlet_id: String,
    pub warning_secs: u64,
    pub overdue_secs: u64,
    pub watchdog_interval_secs: u64,
    pub course_gaps_minutes: BTreeMap<String, u16>,
    pub updated_unix: u64,
}

impl OutletCoursePacing {
    fn default_for(outlet_id: &str, now: u64) -> Self {
        let mut gaps = BTreeMap::new();
        gaps.insert("Drink".to_owned(), 0);
        gaps.insert("Starter".to_owned(), 5);
        gaps.insert("Main".to_owned(), 15);
        gaps.insert("Dessert".to_owned(), 25);
        Self {
            outlet_id: outlet_id.to_owned(),
            warning_secs: 600,
            overdue_secs: 1_200,
            watchdog_interval_secs: 60,
            course_gaps_minutes: gaps,
            updated_unix: now,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CourseTimingRecord {
    pub order_id: String,
    pub outlet_id: String,
    pub course: String,
    pub state: CourseState,
    pub held_at_unix: Option<u64>,
    pub fire_after_unix: Option<u64>,
    pub fired_at_unix: Option<u64>,
    pub ready_at_unix: Option<u64>,
    pub served_at_unix: Option<u64>,
    pub updated_by: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogAlert {
    pub id: String,
    pub outlet_id: String,
    pub kind: String,
    pub target_id: String,
    pub elapsed_secs: u64,
    pub acknowledged: bool,
    pub ack_by: Option<String>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CourseWatchdogExtState {
    pub pacing_configs: BTreeMap<String, OutletCoursePacing>,
    pub entries: BTreeMap<String, BTreeMap<String, CourseTimingRecord>>,
    pub alerts: Vec<WatchdogAlert>,
}

impl CourseWatchdogExtState {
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

    fn pacing_for(&self, outlet_id: &str, now: u64) -> OutletCoursePacing {
        self.pacing_configs
            .get(outlet_id)
            .cloned()
            .unwrap_or_else(|| OutletCoursePacing::default_for(outlet_id, now))
    }

    fn push_alert_dedup(&mut self, outlet_id: &str, kind: &str, target_id: &str, elapsed_secs: u64, now: u64) {
        if self.alerts.iter().any(|a| !a.acknowledged && a.kind == kind && a.target_id == target_id) {
            return;
        }
        self.alerts.push(WatchdogAlert {
            id: format!("WDG-{}", bhojantra_core::ledger_math::new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.to_owned(),
            kind: kind.to_owned(),
            target_id: target_id.to_owned(),
            elapsed_secs,
            acknowledged: false,
            ack_by: None,
            created_unix: now,
        });
        if self.alerts.len() > MAX_ALERTS {
            let drop_n = self.alerts.len() - MAX_ALERTS;
            self.alerts.drain(0..drop_n);
        }
    }
}

fn course_key(c: CourseKind) -> &'static str {
    match c {
        CourseKind::Drink => "Drink",
        CourseKind::Starter => "Starter",
        CourseKind::Main => "Main",
        CourseKind::Dessert => "Dessert",
    }
}

fn course_timing_view(rec: &CourseTimingRecord, pacing: &OutletCoursePacing, now: u64) -> Value {
    let due_to_fire = rec.state == CourseState::Hold
        && rec.fire_after_unix.is_some_and(|t| now >= t);
    let elapsed_secs = match rec.state {
        CourseState::Hold => now.saturating_sub(rec.held_at_unix.unwrap_or(rec.updated_unix)),
        CourseState::Fired => now.saturating_sub(rec.fired_at_unix.unwrap_or(rec.updated_unix)),
        CourseState::Ready => rec
            .ready_at_unix
            .unwrap_or(now)
            .saturating_sub(rec.fired_at_unix.unwrap_or(rec.held_at_unix.unwrap_or(rec.updated_unix))),
        CourseState::Served => rec
            .served_at_unix
            .unwrap_or(now)
            .saturating_sub(rec.fired_at_unix.unwrap_or(rec.held_at_unix.unwrap_or(rec.updated_unix))),
    };
    let overdue = due_to_fire || (rec.state == CourseState::Fired && elapsed_secs >= pacing.overdue_secs);
    let prep_secs = rec
        .fired_at_unix
        .zip(rec.ready_at_unix)
        .map(|(f, r)| r.saturating_sub(f));
    json!({
        "order_id": rec.order_id,
        "outlet_id": rec.outlet_id,
        "course": rec.course,
        "state": rec.state,
        "held_at_unix": rec.held_at_unix,
        "fire_after_unix": rec.fire_after_unix,
        "fired_at_unix": rec.fired_at_unix,
        "ready_at_unix": rec.ready_at_unix,
        "served_at_unix": rec.served_at_unix,
        "elapsed_secs": elapsed_secs,
        "prep_secs": prep_secs,
        "due_to_fire": due_to_fire,
        "overdue": overdue,
    })
}

impl ServerState {
    pub(crate) fn dispatch_course_watchdog_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("POST", "/v1/kds/courses") => return Some(self.cw_set_course(req, now)),
            ("GET", "/v1/kds/courses/delayed") => return Some(self.cw_delayed_courses(req, now)),
            ("GET", "/v1/kds/watchdog") => return Some(self.cw_watchdog_get(req, now)),
            ("POST", "/v1/kds/watchdog/tick") => return Some(self.cw_watchdog_tick(req, now)),
            ("POST", "/v1/kds/watchdog/ack") => return Some(self.cw_watchdog_ack(req, now)),
            _ => {}
        }

        if let Some(oid) = p.strip_prefix("/v1/kds/courses/pacing/") {
            if !oid.is_empty() && !oid.contains('/') {
                return match m {
                    "GET" => Some(self.cw_get_pacing(req, oid, now)),
                    "PUT" | "PATCH" => Some(self.cw_put_pacing(req, oid, now)),
                    _ => None,
                };
            }
        }

        if let Some(rest) = p.strip_prefix("/v1/kds/courses/") {
            if let Some(oid) = rest.strip_suffix("/fire-next") {
                if m == "POST" && !oid.is_empty() {
                    return Some(self.cw_fire_next(req, oid, now));
                }
            } else if m == "GET" && !rest.is_empty() && !rest.contains('/') {
                return Some(self.cw_get_courses(req, rest, now));
            }
        }

        None
    }

    fn apply_course_state(
        &mut self,
        order_id: &str,
        outlet_id: &str,
        course: CourseKind,
        state: CourseState,
        fire_in_minutes: Option<u64>,
        actor: &str,
        now: u64,
    ) -> CourseTimingRecord {
        self.phase3.courses.set_state(order_id, course, state);
        let ckey = course_key(course).to_owned();
        let pacing = self.course_watchdog_ext.pacing_for(outlet_id, now);
        let default_gap = u64::from(*pacing.course_gaps_minutes.get(&ckey).unwrap_or(&0));
        let rec = self
            .course_watchdog_ext
            .entries
            .entry(order_id.to_owned())
            .or_default()
            .entry(ckey.clone())
            .or_insert_with(|| CourseTimingRecord {
                order_id: order_id.to_owned(),
                outlet_id: outlet_id.to_owned(),
                course: ckey.clone(),
                state,
                held_at_unix: None,
                fire_after_unix: None,
                fired_at_unix: None,
                ready_at_unix: None,
                served_at_unix: None,
                updated_by: actor.to_owned(),
                updated_unix: now,
            });
        rec.state = state;
        match state {
            CourseState::Hold => {
                rec.held_at_unix = Some(now);
                let delay_mins = fire_in_minutes.unwrap_or(default_gap).clamp(0, 240);
                rec.fire_after_unix = Some(now.saturating_add(delay_mins * 60));
            }
            CourseState::Fired => {
                if rec.fired_at_unix.is_none() {
                    rec.fired_at_unix = Some(now);
                }
            }
            CourseState::Ready => {
                if rec.fired_at_unix.is_none() {
                    rec.fired_at_unix = Some(now);
                }
                rec.ready_at_unix = Some(now);
            }
            CourseState::Served => {
                if rec.ready_at_unix.is_none() {
                    rec.ready_at_unix = Some(now);
                }
                rec.served_at_unix = Some(now);
            }
        }
        rec.updated_by = actor.to_owned();
        rec.updated_unix = now;
        rec.clone()
    }

    fn cw_set_course(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = v.get("order_id").and_then(Value::as_str).unwrap_or("").trim();
        if oid.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ORDER_ID_REQUIRED" }));
        }
        let outlet_id = self
            .orders
            .get(oid)
            .map(|o| o.outlet_id.clone())
            .unwrap_or_else(|| "out-main".to_owned());
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let course: CourseKind = match v.get("course").cloned().ok_or(()).and_then(|x| serde_json::from_value(x).map_err(|_| ())) {
            Ok(c) => c,
            Err(_) => return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_COURSE" })),
        };
        let state: CourseState = match v.get("state").cloned().ok_or(()).and_then(|x| serde_json::from_value(x).map_err(|_| ())) {
            Ok(s) => s,
            Err(_) => return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_STATE" })),
        };
        let fire_in_mins = v.get("fire_in_minutes").and_then(Value::as_u64);
        let rec = self.apply_course_state(oid, &outlet_id, course, state, fire_in_mins, &sess.user_id, now);
        self.log_audit(&sess.user_id, "kds.course_state", oid, &outlet_id, now, &format!("{course:?}:{state:?}"));
        HttpResponse::json(
            "200 OK",
            json!({ "order_id": oid, "course": course, "state": state, "timing": rec }),
        )
    }

    fn cw_get_courses(&self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let outlet_id = self
            .orders
            .get(order_id)
            .map(|o| o.outlet_id.clone())
            .unwrap_or_else(|| "out-main".to_owned());
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let pacing = self.course_watchdog_ext.pacing_for(&outlet_id, now);
        let states = self.phase3.courses.courses.get(order_id).cloned().unwrap_or_default();
        let timings: Vec<Value> = self
            .course_watchdog_ext
            .entries
            .get(order_id)
            .map(|m| m.values().map(|r| course_timing_view(r, &pacing, now)).collect())
            .unwrap_or_default();
        HttpResponse::json("200 OK", json!({ "order_id": order_id, "courses": states, "timings": timings }))
    }

    fn cw_fire_next(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let outlet_id = self
            .orders
            .get(order_id)
            .map(|o| o.outlet_id.clone())
            .unwrap_or_else(|| "out-main".to_owned());
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let next = CourseKind::ALL.into_iter().find(|c| {
            self.course_watchdog_ext
                .entries
                .get(order_id)
                .and_then(|m| m.get(course_key(*c)))
                .is_some_and(|r| r.state == CourseState::Hold)
        });
        let Some(course) = next else {
            return HttpResponse::json("409 Conflict", json!({ "error": "NO_HELD_COURSE" }));
        };
        let rec = self.apply_course_state(order_id, &outlet_id, course, CourseState::Fired, None, &sess.user_id, now);
        self.log_audit(&sess.user_id, "kds.course_fire_next", order_id, &outlet_id, now, course_key(course));
        HttpResponse::json("200 OK", json!({ "order_id": order_id, "course": course, "state": CourseState::Fired, "timing": rec }))
    }

    fn collect_delayed_courses(&self, oid_filter: Option<&str>, allowed_outlets: &[String], role: bhojantra_core::models::Role, now: u64) -> Vec<Value> {
        let mut out = Vec::new();
        for m in self.course_watchdog_ext.entries.values() {
            for rec in m.values() {
                if !rbac::can_access_outlet(role, allowed_outlets, &rec.outlet_id, &self.rbac_policy) {
                    continue;
                }
                if oid_filter.is_some_and(|x| rec.outlet_id != x) {
                    continue;
                }
                let pacing = self.course_watchdog_ext.pacing_for(&rec.outlet_id, now);
                let view = course_timing_view(rec, &pacing, now);
                if view["overdue"] == true {
                    out.push(view);
                }
            }
        }
        out
    }

    fn cw_delayed_courses(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let delayed = self.collect_delayed_courses(oid, &sess.assigned_outlets, sess.role, now);
        HttpResponse::json("200 OK", json!({ "count": delayed.len(), "delayed": delayed }))
    }

    fn cw_get_pacing(&self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        HttpResponse::json("200 OK", json!({ "pacing": self.course_watchdog_ext.pacing_for(outlet_id, now) }))
    }

    fn cw_put_pacing(&mut self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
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
        let mut p = self.course_watchdog_ext.pacing_for(outlet_id, now);
        if let Some(w) = v.get("warning_secs").and_then(Value::as_u64) { p.warning_secs = w.clamp(30, 10_800); }
        if let Some(o) = v.get("overdue_secs").and_then(Value::as_u64) { p.overdue_secs = o.clamp(60, 14_400); }
        if p.overdue_secs <= p.warning_secs { p.overdue_secs = p.warning_secs + 60; }
        if let Some(i) = v.get("watchdog_interval_secs").and_then(Value::as_u64) { p.watchdog_interval_secs = i.clamp(15, 600); }
        if let Some(gaps) = v.get("course_gaps_minutes").and_then(Value::as_object) {
            for (k, val) in gaps {
                if let Some(m) = val.as_u64() {
                    p.course_gaps_minutes.insert(k.clone(), m.clamp(0, 240) as u16);
                }
            }
        }
        p.updated_unix = now;
        self.course_watchdog_ext.pacing_configs.insert(outlet_id.to_owned(), p.clone());
        self.log_audit(&sess.user_id, "kds.course_pacing", outlet_id, outlet_id, now, "updated");
        HttpResponse::json("200 OK", json!({ "pacing": p }))
    }

    fn delayed_active_orders(&self, oid_filter: Option<&str>, allowed_outlets: &[String], role: bhojantra_core::models::Role, now: u64) -> Vec<(String, String, u64)> {
        let mut out = Vec::new();
        for o in self.orders.values() {
            if !rbac::can_access_outlet(role, allowed_outlets, &o.outlet_id, &self.rbac_policy) {
                continue;
            }
            if oid_filter.is_some_and(|x| o.outlet_id != x) {
                continue;
            }
            if o.lifecycle.billing == BillingState::Voided
                || matches!(o.lifecycle.acceptance, AcceptanceState::Rejected | AcceptanceState::Cancelled)
                || o.lifecycle.kot == KotState::Served
            {
                continue;
            }
            let pacing = self.course_watchdog_ext.pacing_for(&o.outlet_id, now);
            let elapsed = now.saturating_sub(o.created_unix);
            if elapsed >= pacing.overdue_secs {
                out.push((o.id.clone(), o.outlet_id.clone(), elapsed));
            }
        }
        out
    }

    fn cw_watchdog_get(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let idle_secs = now.saturating_sub(self.phase3.watchdog.last_ack_unix);
        let delayed_courses = self.collect_delayed_courses(oid, &sess.assigned_outlets, sess.role, now);
        let delayed_orders = self.delayed_active_orders(oid, &sess.assigned_outlets, sess.role, now);
        let open_alerts = self
            .course_watchdog_ext
            .alerts
            .iter()
            .filter(|a| !a.acknowledged && oid.map_or(true, |x| a.outlet_id == x))
            .count();
        HttpResponse::json(
            "200 OK",
            json!({
                "last_reconciled_unix": self.phase3.watchdog.last_reconciled_unix,
                "last_ack_unix": self.phase3.watchdog.last_ack_unix,
                "idle_secs": idle_secs,
                "missed_ticks": self.phase3.watchdog.missed_ticks,
                "overdue": idle_secs >= 60 || !delayed_courses.is_empty() || !delayed_orders.is_empty(),
                "delayed_courses_count": delayed_courses.len(),
                "delayed_orders_count": delayed_orders.len(),
                "delayed_courses": delayed_courses,
                "open_alerts_count": open_alerts,
            }),
        )
    }

    fn cw_watchdog_tick(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let oid = body.get("outlet_id").and_then(Value::as_str);
        let delayed_courses = self.collect_delayed_courses(oid, &sess.assigned_outlets, sess.role, now);
        let delayed_orders = self.delayed_active_orders(oid, &sess.assigned_outlets, sess.role, now);
        let pending = delayed_courses.len() + delayed_orders.len() + 1;
        let sync_overdue = self.phase3.watchdog.tick(now, pending);
        if sync_overdue {
            let idle = now.saturating_sub(self.phase3.watchdog.last_ack_unix);
            self.course_watchdog_ext.push_alert_dedup(oid.unwrap_or("out-main"), "sync_overdue", "kot-sync", idle, now);
        }
        for c in &delayed_courses {
            let coid = c["outlet_id"].as_str().unwrap_or("out-main");
            let target = format!("{}:{}", c["order_id"].as_str().unwrap_or(""), c["course"].as_str().unwrap_or(""));
            let el = c["elapsed_secs"].as_u64().unwrap_or(0);
            self.course_watchdog_ext.push_alert_dedup(coid, "course_overdue", &target, el, now);
        }
        for (ord_id, o_outlet, elapsed) in &delayed_orders {
            self.course_watchdog_ext.push_alert_dedup(o_outlet, "order_overdue", ord_id, *elapsed, now);
        }
        let open_alerts = self.course_watchdog_ext.alerts.iter().filter(|a| !a.acknowledged).count();
        HttpResponse::json(
            "200 OK",
            json!({
                "sync_overdue": sync_overdue,
                "missed_ticks": self.phase3.watchdog.missed_ticks,
                "delayed_courses_count": delayed_courses.len(),
                "delayed_orders_count": delayed_orders.len(),
                "open_alerts_count": open_alerts,
            }),
        )
    }

    fn cw_watchdog_ack(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        self.phase3.watchdog.acknowledge(now);
        let mut acked = 0usize;
        for a in &mut self.course_watchdog_ext.alerts {
            if !a.acknowledged {
                a.acknowledged = true;
                a.ack_by = Some(sess.user_id.clone());
                acked += 1;
            }
        }
        self.log_audit(&sess.user_id, "kds.watchdog_ack", "watchdog", "*", now, &format!("alerts={acked}"));
        HttpResponse::json("200 OK", json!({ "acknowledged": true, "alerts_acked": acked, "last_ack_unix": now }))
    }
}
