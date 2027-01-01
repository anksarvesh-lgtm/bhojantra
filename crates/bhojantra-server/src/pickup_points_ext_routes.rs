//! Feature #18 Hardened Pickup Points (dispatched ahead of `dispatch_menu_rules`):
//! - Validates `outlet_id` existence, phone format, `name.len() >= 2` on both create & update,
//!   coordinates (`lat`/`lng`), IST operating hours (`open_time`/`close_time`), `max_concurrent_orders`,
//!   and unique `place_title`/`name` per outlet.
//! - Adds `GET /v1/catalog/pickup-points/pos` (active-only POS selector with live `is_open_now_ist`
//!   and active queue count).
//! - Adds `PATCH /v1/catalog/pickup-points/{id}/active` toggle and `?active=`, `?outlet_id=`, `?search=`.
//! - Adds `POST /v1/catalog/pickup-points/{id}/assign-order` & `GET /v1/catalog/pickup-points/{id}/orders`
//!   with capacity guard (`409 PICKUP_CAPACITY_FULL`) and delete-in-use guard (`409 PICKUP_POINT_IN_USE_BY_ORDERS`).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, PickupPointRow};
use bhojantra_core::ledger_math::{new_uuid_v7, BillingState};
use bhojantra_core::rbac;
use bhojantra_core::security::is_outlet_open_ist;
use chrono::{DateTime, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PickupPointOpsMeta {
    pub open_time: String,  // HH:MM IST (empty = always open)
    pub close_time: String, // HH:MM IST
    pub max_concurrent_orders: u32,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub is_default: bool,
}

impl Default for PickupPointOpsMeta {
    fn default() -> Self {
        Self {
            open_time: String::new(),
            close_time: String::new(),
            max_concurrent_orders: 0, // 0 = unlimited
            lat: None,
            lng: None,
            is_default: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PickupPointsExtState {
    pub meta: BTreeMap<String, PickupPointOpsMeta>,
    pub order_assignments: BTreeMap<String, String>, // order_id -> pickup_point_id
}

impl PickupPointsExtState {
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
}

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn valid_phone_optional(raw: &str) -> Result<String, &'static str> {
    let trimmed = clean(raw, 24);
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let digits = trimmed.chars().filter(|c| c.is_ascii_digit()).count();
    let chars_ok = trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')'));
    if chars_ok && (7..=15).contains(&digits) {
        Ok(trimmed)
    } else {
        Err("INVALID_PHONE")
    }
}

fn valid_hhmm_optional(raw: &str) -> Result<String, &'static str> {
    let t = raw.trim();
    if t.is_empty() {
        return Ok(String::new());
    }
    let Some((h, m)) = t.split_once(':') else {
        return Err("INVALID_TIME_FORMAT");
    };
    let (Ok(hh), Ok(mm)) = (h.parse::<u32>(), m.parse::<u32>()) else {
        return Err("INVALID_TIME_FORMAT");
    };
    if hh <= 23 && mm <= 59 {
        Ok(format!("{hh:02}:{mm:02}"))
    } else {
        Err("INVALID_TIME_FORMAT")
    }
}

fn current_ist_minutes(now_unix: u64) -> u32 {
    let dt = DateTime::<Utc>::from_timestamp((now_unix as i64).saturating_add(19_800), 0)
        .unwrap_or_else(Utc::now);
    dt.hour() * 60 + dt.minute()
}

impl ServerState {
    fn can_manage_pickup(&self, role: bhojantra_core::models::Role) -> bool {
        rbac::can_edit_menu(role, &self.rbac_policy) || role.can("manage_pickup_points")
    }

    fn pickup_active_order_count(&self, pickup_id: &str) -> usize {
        self.pickup_ext
            .order_assignments
            .iter()
            .filter(|(_, pid)| pid.as_str() == pickup_id)
            .filter(|(oid, _)| {
                self.orders.get(*oid).is_some_and(|o| {
                    matches!(o.lifecycle.billing, BillingState::Unpaid | BillingState::BillIssued)
                })
            })
            .count()
    }

    fn pickup_total_order_count(&self, pickup_id: &str) -> usize {
        self.pickup_ext
            .order_assignments
            .values()
            .filter(|pid| pid.as_str() == pickup_id)
            .count()
    }

    fn pickup_json(&self, p: &PickupPointRow, now: u64) -> Value {
        let meta = self.pickup_ext.meta.get(&p.id).cloned().unwrap_or_default();
        let is_open = if meta.open_time.is_empty() || meta.close_time.is_empty() {
            p.active
        } else {
            p.active && is_outlet_open_ist(&meta.open_time, &meta.close_time, current_ist_minutes(now))
        };
        let active_orders = self.pickup_active_order_count(&p.id);
        let total_orders = self.pickup_total_order_count(&p.id);
        json!({
            "id": p.id,
            "outlet_id": p.outlet_id,
            "name": p.name,
            "place_title": p.name,
            "person_name": p.person_name,
            "phone": p.phone,
            "address": p.address,
            "instructions": p.instructions,
            "active": p.active,
            "open_time": meta.open_time,
            "close_time": meta.close_time,
            "is_open_now_ist": is_open,
            "max_concurrent_orders": meta.max_concurrent_orders,
            "active_orders_count": active_orders,
            "total_orders_count": total_orders,
            "lat": meta.lat,
            "lng": meta.lng,
            "is_default": meta.is_default,
            "updated_unix": p.updated_unix,
        })
    }

    pub(crate) fn dispatch_pickup_points_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/catalog/pickup-points") => self.ppe_list(req, now),
            ("POST", "/v1/catalog/pickup-points") => self.ppe_create(req, now),
            ("GET", "/v1/catalog/pickup-points/pos") => self.ppe_list_pos(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/catalog/pickup-points/") {
                    if let Some(id) = rest.strip_suffix("/active") {
                        if m == "PATCH" && !id.is_empty() { return Some(self.ppe_toggle_active(req, id, now)); }
                    } else if let Some(id) = rest.strip_suffix("/assign-order") {
                        if m == "POST" && !id.is_empty() { return Some(self.ppe_assign_order(req, id, now)); }
                    } else if let Some(id) = rest.strip_suffix("/orders") {
                        if m == "GET" && !id.is_empty() { return Some(self.ppe_list_orders(req, id, now)); }
                    } else if !rest.is_empty() && !rest.contains('/') && rest != "pos" {
                        return match m {
                            "GET" => Some(self.ppe_show(req, rest, now)),
                            "PUT" | "PATCH" => Some(self.ppe_update(req, rest, now)),
                            "DELETE" => Some(self.ppe_delete(req, rest, now)),
                            _ => None,
                        };
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn ppe_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let active_f = query_param(req, "active").map(|s| s == "1" || s.eq_ignore_ascii_case("true"));
        let search_f = query_param(req, "search").map(|s| s.trim().to_ascii_lowercase());
        let mut rows: Vec<&PickupPointRow> = self
            .tools
            .pickup_points
            .values()
            .filter(|p| oid.map_or(true, |x| p.outlet_id == x))
            .filter(|p| active_f.map_or(true, |a| p.active == a))
            .filter(|p| {
                search_f.as_deref().map_or(true, |q| {
                    p.name.to_ascii_lowercase().contains(q)
                        || p.address.to_ascii_lowercase().contains(q)
                        || p.person_name.to_ascii_lowercase().contains(q)
                })
            })
            .collect();
        rows.sort_by(|a, b| b.updated_unix.cmp(&a.updated_unix).then(a.name.cmp(&b.name)));
        let list: Vec<Value> = rows.into_iter().map(|p| self.pickup_json(p, now)).collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "pickup_points": list }))
    }

    fn ppe_list_pos(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let list: Vec<Value> = self
            .tools
            .pickup_points
            .values()
            .filter(|p| p.active && oid.map_or(true, |x| p.outlet_id == x))
            .map(|p| self.pickup_json(p, now))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "pickup_points": list }))
    }

    fn ppe_show(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(p) = self.tools.pickup_points.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PICKUP_POINT_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "pickup_point": self.pickup_json(p, now) }))
    }

    fn ppe_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !self.can_manage_pickup(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PERMISSION_DENIED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !self.outlets.contains_key(&outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let name = clean(v.get("name").or_else(|| v.get("place_title")).and_then(Value::as_str).unwrap_or(""), 120);
        if name.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PICKUP_TITLE_REQUIRED" }));
        }
        if self.tools.pickup_points.values().any(|p| p.outlet_id == outlet_id && p.name.eq_ignore_ascii_case(&name)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PICKUP_TITLE_EXISTS" }));
        }
        let phone = match valid_phone_optional(v.get("phone").and_then(Value::as_str).unwrap_or("")) {
            Ok(p) => p,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let open_time = match valid_hhmm_optional(v.get("open_time").and_then(Value::as_str).unwrap_or("")) {
            Ok(t) => t,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let close_time = match valid_hhmm_optional(v.get("close_time").and_then(Value::as_str).unwrap_or("")) {
            Ok(t) => t,
            Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        };
        let lat = v.get("lat").and_then(Value::as_f64);
        let lng = v.get("lng").and_then(Value::as_f64);
        if lat.is_some_and(|x| !(-90.0..=90.0).contains(&x)) || lng.is_some_and(|x| !(-180.0..=180.0).contains(&x)) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COORDINATES" }));
        }
        let is_default = v.get("is_default").and_then(Value::as_bool).unwrap_or(false);
        if is_default {
            let same_outlet_ids: Vec<String> = self.tools.pickup_points.values()
                .filter(|p| p.outlet_id == outlet_id)
                .map(|p| p.id.clone()).collect();
            for oid_key in same_outlet_ids {
                if let Some(m) = self.pickup_ext.meta.get_mut(&oid_key) { m.is_default = false; }
            }
        }
        let id = format!("pp-{}", new_uuid_v7());
        let row = PickupPointRow {
            id: id.clone(),
            outlet_id: outlet_id.clone(),
            name: name.clone(),
            address: clean(v.get("address").and_then(Value::as_str).unwrap_or(""), 240),
            phone,
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
            person_name: clean(v.get("person_name").and_then(Value::as_str).unwrap_or(""), 120),
            instructions: clean(v.get("instructions").and_then(Value::as_str).unwrap_or(""), 200),
            updated_unix: now,
        };
        let meta = PickupPointOpsMeta {
            open_time,
            close_time,
            max_concurrent_orders: v.get("max_concurrent_orders").and_then(Value::as_u64).unwrap_or(0) as u32,
            lat,
            lng,
            is_default,
        };
        self.tools.pickup_points.insert(id.clone(), row.clone());
        self.pickup_ext.meta.insert(id.clone(), meta);
        self.log_audit(&sess.user_id, "catalog.pickup_create", &id, &outlet_id, now, &name);
        HttpResponse::json("201 Created", json!({ "pickup_point": self.pickup_json(&row, now) }))
    }

    fn ppe_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !self.can_manage_pickup(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PERMISSION_DENIED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(mut p) = self.tools.pickup_points.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PICKUP_POINT_NOT_FOUND" }));
        };
        if let Some(new_oid) = v.get("outlet_id").and_then(Value::as_str) {
            let clean_oid = clean(new_oid, 48);
            if !self.outlets.contains_key(&clean_oid) {
                return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
            }
            p.outlet_id = clean_oid;
        }
        if let Some(rn) = v.get("name").or_else(|| v.get("place_title")).and_then(Value::as_str) {
            let name = clean(rn, 120);
            if name.len() < 2 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PICKUP_TITLE_REQUIRED" }));
            }
            if self.tools.pickup_points.values().any(|x| x.id != id && x.outlet_id == p.outlet_id && x.name.eq_ignore_ascii_case(&name)) {
                return HttpResponse::json("409 Conflict", json!({ "error": "PICKUP_TITLE_EXISTS" }));
            }
            p.name = name;
        }
        if let Some(a) = v.get("address").and_then(Value::as_str) { p.address = clean(a, 240); }
        if let Some(ph) = v.get("phone").and_then(Value::as_str) {
            match valid_phone_optional(ph) {
                Ok(ok) => p.phone = ok,
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            }
        }
        if let Some(pn) = v.get("person_name").and_then(Value::as_str) { p.person_name = clean(pn, 120); }
        if let Some(ins) = v.get("instructions").and_then(Value::as_str) { p.instructions = clean(ins, 200); }
        if let Some(act) = v.get("active").and_then(Value::as_bool) { p.active = act; }

        let mut meta = self.pickup_ext.meta.get(id).cloned().unwrap_or_default();
        if let Some(ot) = v.get("open_time").and_then(Value::as_str) {
            match valid_hhmm_optional(ot) {
                Ok(ok) => meta.open_time = ok,
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            }
        }
        if let Some(ct) = v.get("close_time").and_then(Value::as_str) {
            match valid_hhmm_optional(ct) {
                Ok(ok) => meta.close_time = ok,
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            }
        }
        if let Some(cap) = v.get("max_concurrent_orders").and_then(Value::as_u64) {
            meta.max_concurrent_orders = cap as u32;
        }
        if let Some(lat) = v.get("lat") {
            let lv = lat.as_f64();
            if lv.is_some_and(|x| !(-90.0..=90.0).contains(&x)) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COORDINATES" }));
            }
            meta.lat = lv;
        }
        if let Some(lng) = v.get("lng") {
            let lv = lng.as_f64();
            if lv.is_some_and(|x| !(-180.0..=180.0).contains(&x)) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COORDINATES" }));
            }
            meta.lng = lv;
        }
        if let Some(def) = v.get("is_default").and_then(Value::as_bool) {
            if def {
                let same_outlet_ids: Vec<String> = self.tools.pickup_points.values()
                    .filter(|x| x.outlet_id == p.outlet_id && x.id != id)
                    .map(|x| x.id.clone()).collect();
                for k in same_outlet_ids {
                    if let Some(m) = self.pickup_ext.meta.get_mut(&k) { m.is_default = false; }
                }
            }
            meta.is_default = def;
        }
        p.updated_unix = now;
        self.tools.pickup_points.insert(id.to_owned(), p.clone());
        self.pickup_ext.meta.insert(id.to_owned(), meta);
        self.log_audit(&sess.user_id, "catalog.pickup_update", id, &p.outlet_id, now, &p.name);
        HttpResponse::json("200 OK", json!({ "pickup_point": self.pickup_json(&p, now) }))
    }

    fn ppe_toggle_active(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !self.can_manage_pickup(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PERMISSION_DENIED" }));
        }
        let active = serde_json::from_slice::<Value>(&req.body).ok().and_then(|v| v.get("active").and_then(Value::as_bool)).unwrap_or(false);
        let Some(p) = self.tools.pickup_points.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PICKUP_POINT_NOT_FOUND" }));
        };
        p.active = active;
        p.updated_unix = now;
        let snap = p.clone();
        self.log_audit(&sess.user_id, "catalog.pickup_toggle", id, &snap.outlet_id, now, if active { "active" } else { "inactive" });
        HttpResponse::json("200 OK", json!({ "pickup_point": self.pickup_json(&snap, now) }))
    }

    fn ppe_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !self.can_manage_pickup(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PERMISSION_DENIED" }));
        }
        if !self.tools.pickup_points.contains_key(id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "PICKUP_POINT_NOT_FOUND" }));
        }
        let used = self.pickup_total_order_count(id);
        if used > 0 {
            return HttpResponse::json(
                "409 Conflict",
                json!({ "error": "PICKUP_POINT_IN_USE_BY_ORDERS", "orders_count": used }),
            );
        }
        let p = self.tools.pickup_points.remove(id).expect("checked");
        self.pickup_ext.meta.remove(id);
        self.log_audit(&sess.user_id, "catalog.pickup_delete", id, &p.outlet_id, now, &p.name);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    // ── Order Assignment, Capacity Check & Delete-Guard History ──────────────

    fn ppe_assign_order(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let order_id = v.get("order_id").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        let Some(p) = self.tools.pickup_points.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PICKUP_POINT_NOT_FOUND" }));
        };
        if !p.active {
            return HttpResponse::json("409 Conflict", json!({ "error": "PICKUP_POINT_INACTIVE" }));
        }
        let Some(o) = self.orders.get(&order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if o.outlet_id != p.outlet_id {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PICKUP_OUTLET_MISMATCH" }));
        }
        let meta = self.pickup_ext.meta.get(id).cloned().unwrap_or_default();
        if !meta.open_time.is_empty() && !meta.close_time.is_empty()
            && !is_outlet_open_ist(&meta.open_time, &meta.close_time, current_ist_minutes(now))
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "PICKUP_POINT_CLOSED" }));
        }
        let already = self.pickup_ext.order_assignments.get(&order_id).map(String::as_str) == Some(id);
        if !already && meta.max_concurrent_orders > 0 && self.pickup_active_order_count(id) >= meta.max_concurrent_orders as usize {
            return HttpResponse::json("409 Conflict", json!({ "error": "PICKUP_CAPACITY_FULL" }));
        }
        self.pickup_ext.order_assignments.insert(order_id.clone(), id.to_owned());
        self.log_audit(&sess.user_id, "catalog.pickup_assign_order", id, &p.outlet_id, now, &order_id);
        HttpResponse::json("200 OK", json!({ "pickup_point_id": id, "order_id": order_id, "active_orders_count": self.pickup_active_order_count(id) }))
    }

    fn ppe_list_orders(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        if !self.tools.pickup_points.contains_key(id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "PICKUP_POINT_NOT_FOUND" }));
        }
        let order_ids: Vec<&String> = self
            .pickup_ext
            .order_assignments
            .iter()
            .filter(|(_, pid)| pid.as_str() == id)
            .map(|(oid, _)| oid)
            .collect();
        HttpResponse::json("200 OK", json!({ "pickup_point_id": id, "count": order_ids.len(), "order_ids": order_ids }))
    }
}
