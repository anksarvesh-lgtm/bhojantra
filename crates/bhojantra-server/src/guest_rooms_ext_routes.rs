//! Feature #36 Hardened Guest Rooms, Housekeeping, GST Tariff & Room-Service Folio
//! (dispatched ahead of `dispatch_phase3` and `dispatch_kitchen_floor_bar_rooms`):
//! - Upgrades `GET/POST /v1/rooms` (outlet RBAC, rate > 0, capacity bounds, housekeeping state).
//! - Upgrades `POST /v1/rooms/bookings` (blocks inactive/maintenance rooms, ignores cancelled &
//!   checked-out stays in overlap check, Indian hotel GST slab 12% <= ₹7,500/night else 18%,
//!   masked phone, synced with `kitchen_ops.room_bookings`).
//! - Upgrades `GET /v1/rooms/bookings` (RBAC, filters, GST & folio balance) and `DELETE /v1/rooms/{id}`
//!   (guards both `confirmed` and `checked_in` stays).
//! - Adds `GET /v1/rooms/available`, `POST /v1/rooms/{id}/housekeeping`, and booking lifecycle
//!   `POST /v1/rooms/bookings/{id}/{check-in|charge|check-out|cancel}` (Pay-at-Outlet enforced).
//! - Persists atomically to `bhojantra_guest_rooms.json` (DDL mirror: migration 043).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::kitchen_floor_bar_rooms_routes::RoomBookingRow;
use crate::pay_at_outlet_policy_routes::is_blocked_online_tender;
use bhojantra_core::ops_phase3::RoomRecord;
use crate::tools::query_param;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::rbac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomFolioCharge {
    pub id: String,
    pub description: String,
    pub amount_paise: i64,
    pub order_id: Option<String>,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomBookingMeta {
    pub booking_id: String,
    pub guest_phone_masked: String,
    pub gst_bps: i64,
    pub room_gst_paise: i64,
    pub folio_charges: Vec<RoomFolioCharge>,
    pub paid_paise: i64,
    pub payment_method: Option<String>,
    pub checked_in_unix: Option<u64>,
    pub checked_out_unix: Option<u64>,
    pub cancel_reason: Option<String>,
}

impl RoomBookingMeta {
    fn folio_total(&self) -> i64 {
        self.folio_charges.iter().map(|c| c.amount_paise).sum()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GuestRoomsExtState {
    pub housekeeping: BTreeMap<String, String>,
    pub booking_meta: BTreeMap<String, RoomBookingMeta>,
}

impl GuestRoomsExtState {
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

fn mask_phone(raw: &str) -> String {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 4 {
        format!("******{}", &digits[digits.len() - 4..])
    } else if !digits.is_empty() {
        "****".to_owned()
    } else {
        String::new()
    }
}

fn hotel_gst_bps(nightly_rate_paise: i64) -> i64 {
    if nightly_rate_paise <= 750_000 { 1_200 } else { 1_800 }
}

fn is_valid_hk(s: &str) -> bool {
    matches!(s, "clean" | "dirty" | "inspecting" | "maintenance")
}

fn booking_view(b: &RoomBookingRow, meta: Option<&RoomBookingMeta>) -> Value {
    let room_gst = meta.map_or(0, |m| m.room_gst_paise);
    let folio = meta.map_or(0, |m| m.folio_total());
    let grand = b.total_paise + room_gst + folio;
    let paid = meta.map_or(0, |m| m.paid_paise);
    json!({
        "id": b.id,
        "room_id": b.room_id,
        "outlet_id": b.outlet_id,
        "guest_name": b.guest_name,
        "guest_phone_masked": meta.map(|m| m.guest_phone_masked.as_str()).unwrap_or(""),
        "check_in_unix": b.check_in_unix,
        "check_out_unix": b.check_out_unix,
        "nights": b.nights,
        "total_paise": b.total_paise,
        "gst_bps": meta.map_or(0, |m| m.gst_bps),
        "room_gst_paise": room_gst,
        "folio_total_paise": folio,
        "grand_total_paise": grand,
        "paid_paise": paid,
        "balance_due_paise": (grand - paid).max(0),
        "status": b.status,
        "folio_charges": meta.map(|m| &m.folio_charges),
        "created_unix": b.created_unix,
    })
}

impl ServerState {
    pub(crate) fn dispatch_guest_rooms_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/rooms") => return Some(self.gr_list_rooms(req, now)),
            ("POST", "/v1/rooms") => return Some(self.gr_upsert_room(req, now)),
            ("GET", "/v1/rooms/available") => return Some(self.gr_available_rooms(req, now)),
            ("GET", "/v1/rooms/bookings") => return Some(self.gr_list_bookings(req, now)),
            ("POST", "/v1/rooms/bookings") => return Some(self.gr_create_booking(req, now)),
            _ => {}
        }

        if let Some(rest) = p.strip_prefix("/v1/rooms/bookings/") {
            if let Some((bid, action)) = rest.split_once('/') {
                if m == "POST" && !bid.is_empty() {
                    return match action {
                        "check-in" => Some(self.gr_check_in(req, bid, now)),
                        "charge" => Some(self.gr_add_charge(req, bid, now)),
                        "check-out" => Some(self.gr_check_out(req, bid, now)),
                        "cancel" => Some(self.gr_cancel_booking(req, bid, now)),
                        _ => None,
                    };
                }
            }
        }

        if let Some(rest) = p.strip_prefix("/v1/rooms/") {
            if matches!(rest, "bookings" | "available") {
                return None;
            }
            if let Some(id) = rest.strip_suffix("/housekeeping") {
                if m == "POST" && !id.is_empty() {
                    return Some(self.gr_set_housekeeping(req, id, now));
                }
            } else if m == "DELETE" && !rest.is_empty() && !rest.contains('/') {
                return Some(self.gr_delete_room(req, rest, now));
            }
        }
        None
    }

    fn gr_list_rooms(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let hk_f = query_param(req, "housekeeping").map(|s| s.to_ascii_lowercase());
        let rooms: Vec<Value> = self
            .phase3
            .rooms
            .values()
            .filter(|r| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy))
            .filter(|r| oid.map_or(true, |x| r.outlet_id == x))
            .filter(|r| {
                let hk = self.guest_rooms_ext.housekeeping.get(&r.id).map(String::as_str).unwrap_or("clean");
                hk_f.as_deref().map_or(true, |f| hk == f)
            })
            .map(|r| {
                let hk = self.guest_rooms_ext.housekeeping.get(&r.id).map(String::as_str).unwrap_or("clean");
                json!({
                    "id": r.id, "outlet_id": r.outlet_id, "name": r.name, "room_type": r.room_type,
                    "capacity": r.capacity, "rate_paise": r.rate_paise, "active": r.active,
                    "gst_bps": hotel_gst_bps(r.rate_paise), "housekeeping": hk,
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": rooms.len(), "rooms": rooms }))
    }

    fn gr_upsert_room(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let rate_paise = v.get("rate_paise").and_then(Value::as_i64).unwrap_or(350_000);
        if rate_paise <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ROOM_RATE" }));
        }
        let id = v.get("id").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_owned).unwrap_or_else(new_uuid_v7);
        let rec = RoomRecord {
            id: id.clone(),
            outlet_id: outlet_id.clone(),
            name: clean(v.get("name").and_then(Value::as_str).unwrap_or("Deluxe Room"), 80),
            room_type: clean(v.get("room_type").and_then(Value::as_str).unwrap_or("Suite"), 40),
            capacity: v.get("capacity").and_then(Value::as_u64).unwrap_or(2).clamp(1, 20) as u8,
            rate_paise,
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
        };
        self.phase3.rooms.insert(id.clone(), rec.clone());
        self.guest_rooms_ext.housekeeping.entry(id.clone()).or_insert_with(|| "clean".to_owned());
        self.log_audit(&sess.user_id, "room.upsert", &id, &outlet_id, now, &rec.name);
        HttpResponse::json("200 OK", json!({ "room": rec, "gst_bps": hotel_gst_bps(rate_paise) }))
    }

    fn gr_set_housekeeping(&mut self, req: &HttpRequest, room_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let state = clean(v.get("state").and_then(Value::as_str).unwrap_or(""), 24).to_ascii_lowercase();
        if !is_valid_hk(&state) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_HOUSEKEEPING_STATE" }));
        }
        let Some(room) = self.phase3.rooms.get(room_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ROOM_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &room.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let oid = room.outlet_id.clone();
        self.guest_rooms_ext.housekeeping.insert(room_id.to_owned(), state.clone());
        self.log_audit(&sess.user_id, "room.housekeeping", room_id, &oid, now, &state);
        HttpResponse::json("200 OK", json!({ "room_id": room_id, "housekeeping": state }))
    }

    fn gr_available_rooms(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let check_in = query_param(req, "check_in_unix").and_then(|s| s.parse::<u64>().ok()).unwrap_or(now);
        let check_out = query_param(req, "check_out_unix").and_then(|s| s.parse::<u64>().ok()).unwrap_or(check_in + 86_400);
        if check_out <= check_in {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_RANGE" }));
        }
        let rooms: Vec<_> = self
            .phase3
            .rooms
            .values()
            .filter(|r| r.active && rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy))
            .filter(|r| self.guest_rooms_ext.housekeeping.get(&r.id).map(String::as_str) != Some("maintenance"))
            .filter(|r| {
                !self.kitchen_ops.room_bookings.values().any(|b| {
                    b.room_id == r.id
                        && matches!(b.status.as_str(), "confirmed" | "checked_in")
                        && check_in < b.check_out_unix
                        && b.check_in_unix < check_out
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": rooms.len(), "rooms": rooms }))
    }

    fn gr_delete_room(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if self.kitchen_ops.room_bookings.values().any(|b| b.room_id == id && matches!(b.status.as_str(), "confirmed" | "checked_in")) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ROOM_HAS_ACTIVE_BOOKING" }));
        }
        let Some(r) = self.phase3.rooms.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ROOM_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &r.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        self.phase3.rooms.remove(id);
        self.guest_rooms_ext.housekeeping.remove(id);
        self.log_audit(&sess.user_id, "room.delete", id, &r.outlet_id, now, &r.name);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn gr_list_bookings(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let room_f = query_param(req, "room_id");
        let status_f = query_param(req, "status").map(|s| s.to_ascii_lowercase());
        let list: Vec<Value> = self
            .kitchen_ops
            .room_bookings
            .values()
            .filter(|b| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b.outlet_id, &self.rbac_policy))
            .filter(|b| room_f.map_or(true, |x| b.room_id == x))
            .filter(|b| status_f.as_deref().map_or(true, |x| b.status == x))
            .map(|b| booking_view(b, self.guest_rooms_ext.booking_meta.get(&b.id)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "bookings": list }))
    }

    fn gr_create_booking(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let room_id = clean(v.get("room_id").and_then(Value::as_str).unwrap_or(""), 64);
        let Some(room) = self.phase3.rooms.get(&room_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ROOM_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &room.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if !room.active || self.guest_rooms_ext.housekeeping.get(&room_id).map(String::as_str) == Some("maintenance") {
            return HttpResponse::json("409 Conflict", json!({ "error": "ROOM_UNAVAILABLE" }));
        }
        let check_in = v.get("check_in_unix").and_then(Value::as_u64).unwrap_or(now);
        let check_out = v.get("check_out_unix").and_then(Value::as_u64).unwrap_or(now + 86_400);
        if check_out <= check_in {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_RANGE" }));
        }
        let overlap = self.kitchen_ops.room_bookings.values().any(|b| {
            b.room_id == room_id
                && matches!(b.status.as_str(), "confirmed" | "checked_in")
                && check_in < b.check_out_unix
                && b.check_in_unix < check_out
        });
        if overlap {
            return HttpResponse::json("409 Conflict", json!({ "error": "ROOM_BOOKING_CONFLICT" }));
        }
        let nights = (((check_out - check_in) + 86_399) / 86_400).max(1) as u32;
        let total_paise = room.rate_paise * i64::from(nights);
        let gst_bps = hotel_gst_bps(room.rate_paise);
        let room_gst_paise = (total_paise as i128 * gst_bps as i128 / 10_000) as i64;
        let id = format!("RB-{}", new_uuid_v7().to_ascii_uppercase());
        let row = RoomBookingRow {
            id: id.clone(),
            room_id,
            outlet_id: room.outlet_id.clone(),
            guest_name: clean(v.get("guest_name").and_then(Value::as_str).unwrap_or("Guest"), 120),
            check_in_unix: check_in,
            check_out_unix: check_out,
            nights,
            total_paise,
            status: "confirmed".to_owned(),
            created_unix: now,
        };
        let meta = RoomBookingMeta {
            booking_id: id.clone(),
            guest_phone_masked: mask_phone(v.get("phone").and_then(Value::as_str).unwrap_or("")),
            gst_bps,
            room_gst_paise,
            folio_charges: vec![],
            paid_paise: 0,
            payment_method: None,
            checked_in_unix: None,
            checked_out_unix: None,
            cancel_reason: None,
        };
        self.kitchen_ops.room_bookings.insert(id.clone(), row.clone());
        self.guest_rooms_ext.booking_meta.insert(id.clone(), meta.clone());
        self.log_audit(&sess.user_id, "room.book", &id, &room.outlet_id, now, &row.guest_name);
        HttpResponse::json("201 Created", json!({ "booking": booking_view(&row, Some(&meta)) }))
    }

    fn gr_check_in(&mut self, req: &HttpRequest, bid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(b) = self.kitchen_ops.room_bookings.get_mut(bid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ROOM_BOOKING_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if b.status != "confirmed" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ONLY_CONFIRMED_CAN_CHECK_IN" }));
        }
        b.status = "checked_in".to_owned();
        let snap = b.clone();
        let meta = self.guest_rooms_ext.booking_meta.entry(bid.to_owned()).or_insert_with(|| RoomBookingMeta {
            booking_id: bid.to_owned(), guest_phone_masked: String::new(), gst_bps: 1_200, room_gst_paise: 0,
            folio_charges: vec![], paid_paise: 0, payment_method: None, checked_in_unix: None, checked_out_unix: None, cancel_reason: None,
        });
        meta.checked_in_unix = Some(now);
        let msnap = meta.clone();
        self.log_audit(&sess.user_id, "room.check_in", bid, &snap.outlet_id, now, &snap.room_id);
        HttpResponse::json("200 OK", json!({ "booking": booking_view(&snap, Some(&msnap)) }))
    }

    fn gr_add_charge(&mut self, req: &HttpRequest, bid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amount = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        let desc = clean(v.get("description").and_then(Value::as_str).unwrap_or(""), 120);
        if amount <= 0 || desc.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_FOLIO_CHARGE" }));
        }
        let Some(b) = self.kitchen_ops.room_bookings.get(bid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ROOM_BOOKING_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if b.status != "checked_in" {
            return HttpResponse::json("409 Conflict", json!({ "error": "GUEST_NOT_CHECKED_IN" }));
        }
        let meta = self.guest_rooms_ext.booking_meta.entry(bid.to_owned()).or_insert_with(|| RoomBookingMeta {
            booking_id: bid.to_owned(), guest_phone_masked: String::new(), gst_bps: 1_200, room_gst_paise: 0,
            folio_charges: vec![], paid_paise: 0, payment_method: None, checked_in_unix: None, checked_out_unix: None, cancel_reason: None,
        });
        meta.folio_charges.push(RoomFolioCharge {
            id: format!("RFC-{}", new_uuid_v7().to_ascii_uppercase()),
            description: desc.clone(),
            amount_paise: amount,
            order_id: v.get("order_id").and_then(Value::as_str).map(str::to_owned),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        let msnap = meta.clone();
        self.log_audit(&sess.user_id, "room.folio_charge", bid, &b.outlet_id, now, &format!("{amount};{desc}"));
        HttpResponse::json("200 OK", json!({ "booking": booking_view(&b, Some(&msnap)) }))
    }

    fn gr_check_out(&mut self, req: &HttpRequest, bid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let method = clean(body.get("payment_method").and_then(Value::as_str).unwrap_or("cash"), 24).to_ascii_lowercase();
        if is_blocked_online_tender(&method) {
            return HttpResponse::json("410 Gone", json!({ "error": "ONLINE_PAYMENT_DISABLED" }));
        }
        let Some(b) = self.kitchen_ops.room_bookings.get_mut(bid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ROOM_BOOKING_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if b.status != "checked_in" {
            return HttpResponse::json("409 Conflict", json!({ "error": "GUEST_NOT_CHECKED_IN" }));
        }
        b.status = "checked_out".to_owned();
        let snap = b.clone();
        let meta = self.guest_rooms_ext.booking_meta.entry(bid.to_owned()).or_insert_with(|| RoomBookingMeta {
            booking_id: bid.to_owned(), guest_phone_masked: String::new(), gst_bps: 1_200, room_gst_paise: 0,
            folio_charges: vec![], paid_paise: 0, payment_method: None, checked_in_unix: None, checked_out_unix: None, cancel_reason: None,
        });
        let grand = snap.total_paise + meta.room_gst_paise + meta.folio_total();
        meta.paid_paise = grand;
        meta.payment_method = Some(method);
        meta.checked_out_unix = Some(now);
        let msnap = meta.clone();
        self.guest_rooms_ext.housekeeping.insert(snap.room_id.clone(), "dirty".to_owned());
        self.log_audit(&sess.user_id, "room.check_out", bid, &snap.outlet_id, now, &format!("settled={grand}"));
        HttpResponse::json("200 OK", json!({ "booking": booking_view(&snap, Some(&msnap)), "housekeeping": "dirty" }))
    }

    fn gr_cancel_booking(&mut self, req: &HttpRequest, bid: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let reason = clean(body.get("reason").and_then(Value::as_str).unwrap_or("Guest cancelled"), 160);
        let Some(b) = self.kitchen_ops.room_bookings.get_mut(bid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ROOM_BOOKING_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if b.status != "confirmed" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ONLY_CONFIRMED_CAN_CANCEL" }));
        }
        b.status = "cancelled".to_owned();
        let snap = b.clone();
        if let Some(meta) = self.guest_rooms_ext.booking_meta.get_mut(bid) {
            meta.cancel_reason = Some(reason.clone());
        }
        let msnap = self.guest_rooms_ext.booking_meta.get(bid).cloned();
        self.log_audit(&sess.user_id, "room.booking_cancel", bid, &snap.outlet_id, now, &reason);
        HttpResponse::json("200 OK", json!({ "booking": booking_view(&snap, msnap.as_ref()) }))
    }
}
