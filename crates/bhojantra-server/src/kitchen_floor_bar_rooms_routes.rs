//! Section F — Kitchen, Tables, Bar & Rooms completing Features #29–#37:
//! - #29 `GET /v1/kds/orders/station/{station}` (strict zero-price, zero-PII KDS view)
//! - #30 `GET /v1/kds/tickets/{kot_id}` (latest KOT snapshot & combined waiter slip)
//! - #31 `GET /v1/kds/courses/{order_id}` & `GET /v1/kds/watchdog`
//! - #32 `GET/PUT/PATCH/DELETE /v1/tables/{id}` (occupied-table delete guard `409`)
//! - #33 `POST /v1/tables/{from_id}/transfer-order` & `POST /v1/tables/split-bill`
//! - #34 `GET /v1/reservations` & `POST /v1/reservations/{id}/cancel`
//! - #35 `GET/POST /v1/bar/bottles` (integer-mL stock, full/partial breakdown, reorder flag)
//! - #36 `GET/DELETE /v1/rooms/{id}`, `GET/POST /v1/rooms/bookings` (overlap guard `409`)
//! - #37 `POST /v1/qr/dining/session` (Seating PIN or Email OTP gate + IP rate limiter `429`)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::ops_phase3::{diff_kot_lines, format_combined_waiter_slip, BarBottle, TableResStatus};
use bhojantra_core::qr::{QrAccessStatus, QrRateLimiter};
use bhojantra_core::security::{hex_encode, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomBookingRow {
    pub id: String,
    pub room_id: String,
    pub outlet_id: String,
    pub guest_name: String,
    pub check_in_unix: u64,
    pub check_out_unix: u64,
    pub nights: u32,
    pub total_paise: i64,
    pub status: String, // confirmed | checked_in | checked_out | cancelled
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KitchenFloorOpsState {
    pub room_bookings: BTreeMap<String, RoomBookingRow>,
    #[serde(skip)]
    pub qr_limiter: QrRateLimiter,
}

impl KitchenFloorOpsState {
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

impl ServerState {
    pub(crate) fn dispatch_kitchen_floor_bar_rooms(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/kds/watchdog") => self.kf_watchdog(req, now),
            ("POST", "/v1/tables/split-bill") => self.kf_split_bill(req, now),
            ("GET", "/v1/reservations") => self.kf_list_reservations(req, now),
            ("GET", "/v1/bar/bottles") => self.kf_list_bottles(req, now),
            ("POST", "/v1/bar/bottles") => self.kf_create_bottle(req, now),
            ("GET", "/v1/rooms/bookings") => self.kf_list_room_bookings(req, now),
            ("POST", "/v1/rooms/bookings") => self.kf_create_room_booking(req, now),
            ("POST", "/v1/qr/dining/session") => self.kf_qr_dining_session(req, now),
            _ => {
                if let Some(station) = p.strip_prefix("/v1/kds/orders/station/") {
                    if m == "GET" && !station.is_empty() { return Some(self.kf_kds_station(req, station, now)); }
                } else if let Some(kot_id) = p.strip_prefix("/v1/kds/tickets/") {
                    if m == "GET" && !kot_id.is_empty() { return Some(self.kf_kot_ticket(req, kot_id, now)); }
                } else if let Some(oid) = p.strip_prefix("/v1/kds/courses/") {
                    if m == "GET" && !oid.is_empty() { return Some(self.kf_courses_get(req, oid, now)); }
                } else if let Some(rest) = p.strip_prefix("/v1/tables/") {
                    if let Some(from_id) = rest.strip_suffix("/transfer-order") {
                        if m == "POST" && !from_id.is_empty() { return Some(self.kf_transfer_table_order(req, from_id, now)); }
                    } else if !rest.is_empty() && !rest.contains('/') && !matches!(rest, "open" | "close" | "seating-pin") {
                        return match m {
                            "GET" => Some(self.kf_get_table(req, rest, now)),
                            "PUT" | "PATCH" => Some(self.kf_update_table(req, rest, now)),
                            "DELETE" => Some(self.kf_delete_table(req, rest, now)),
                            _ => None,
                        };
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/reservations/") {
                    if let Some(id) = rest.strip_suffix("/cancel") {
                        if m == "POST" && !id.is_empty() { return Some(self.kf_cancel_reservation(req, id, now)); }
                    }
                } else if let Some(id) = p.strip_prefix("/v1/rooms/") {
                    if !id.is_empty() && !id.contains('/') && id != "bookings" {
                        return match m {
                            "GET" => Some(self.kf_get_room(req, id, now)),
                            "DELETE" => Some(self.kf_delete_room(req, id, now)),
                            _ => None,
                        };
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    // ── #29 Zero-Price, Zero-PII Station KDS View ────────────────────────────

    fn kf_kds_station(&self, req: &HttpRequest, station: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let st_lower = station.trim().to_ascii_lowercase();
        let mut tickets = Vec::new();
        for o in self.orders.values() {
            if oid.is_some_and(|x| o.outlet_id != x) { continue; }
            // Strict projection: zero prices, zero phone, zero email, zero payment fields
            let items: Vec<Value> = o.items.iter()
                .filter(|it| st_lower == "all" || it.station.eq_ignore_ascii_case(&st_lower))
                .map(|it| json!({ "item_name": it.item_name, "qty": it.qty, "station": it.station, "notes": it.notes }))
                .collect();
            if !items.is_empty() {
                tickets.push(json!({
                    "order_id": o.id,
                    "outlet_id": o.outlet_id,
                    "business_date": o.business_date,
                    "kot_state": o.lifecycle.kot,
                    "acceptance_state": o.lifecycle.acceptance,
                    "items": items,
                }));
            }
        }
        HttpResponse::json("200 OK", json!({ "station": station, "count": tickets.len(), "tickets": tickets }))
    }

    // ── #30 KOT Ticket Snapshot & Waiter Slip ────────────────────────────────

    fn kf_kot_ticket(&self, req: &HttpRequest, kot_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(lines) = self.phase3.kot_snapshots.get(kot_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "KOT_NOT_FOUND" }));
        };
        let diffs = diff_kot_lines(&[], lines);
        let slip = format_combined_waiter_slip(kot_id, "Table", &diffs);
        HttpResponse::json("200 OK", json!({ "kot_id": kot_id, "lines": lines, "waiter_slip": slip }))
    }

    // ── #31 Courses State & Delay Watchdog ───────────────────────────────────

    fn kf_courses_get(&self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let states = self.phase3.courses.courses.get(order_id).cloned().unwrap_or_default();
        HttpResponse::json("200 OK", json!({ "order_id": order_id, "courses": states }))
    }

    fn kf_watchdog(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let idle_secs = now.saturating_sub(self.phase3.watchdog.last_ack_unix);
        HttpResponse::json(
            "200 OK",
            json!({
                "last_reconciled_unix": self.phase3.watchdog.last_reconciled_unix,
                "last_ack_unix": self.phase3.watchdog.last_ack_unix,
                "idle_secs": idle_secs,
                "missed_ticks": self.phase3.watchdog.missed_ticks,
                "overdue": idle_secs >= 60,
            }),
        )
    }

    // ── #32 Tables Detail / Update / Safe Delete ─────────────────────────────

    fn kf_get_table(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(t) = self.tools.tables.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "table": t }))
    }

    fn kf_update_table(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(t) = self.tools.tables.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_NOT_FOUND" }));
        };
        if let Some(l) = v.get("label").and_then(Value::as_str) { t.label = clean(l, 48); }
        if let Some(z) = v.get("zone").and_then(Value::as_str) { t.zone = clean(z, 48); }
        if let Some(c) = v.get("capacity").and_then(Value::as_u64) { t.capacity = c.clamp(1, 40) as u8; }
        if let Some(o) = v.get("active_order_id").and_then(Value::as_str) { t.active_order_id = Some(o.to_owned()); }
        let snap = t.clone();
        self.log_audit(&sess.user_id, "table.update", id, &snap.outlet_id, now, &snap.label);
        HttpResponse::json("200 OK", json!({ "table": snap }))
    }

    fn kf_delete_table(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(t) = self.tools.tables.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TABLE_NOT_FOUND" }));
        };
        if t.occupied || t.active_order_id.is_some() {
            return HttpResponse::json("409 Conflict", json!({ "error": "TABLE_OCCUPIED" }));
        }
        let oid = t.outlet_id.clone();
        self.tools.tables.remove(id);
        self.log_audit(&sess.user_id, "table.delete", id, &oid, now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    // ── #33 Table Order Transfer & Exact Equal Split-Bill ────────────────────

    fn kf_transfer_table_order(&mut self, req: &HttpRequest, from_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let to_id = v.get("to_table_id").and_then(Value::as_str).unwrap_or("").trim();
        if to_id.is_empty() || to_id == from_id {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TARGET_TABLE" }));
        }
        let Some(from_ord) = self.tools.tables.get(from_id).and_then(|t| t.active_order_id.clone()) else {
            return HttpResponse::json("409 Conflict", json!({ "error": "SOURCE_TABLE_HAS_NO_ACTIVE_ORDER" }));
        };
        let Some(target) = self.tools.tables.get(to_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TARGET_TABLE_NOT_FOUND" }));
        };
        if target.occupied || target.active_order_id.is_some() {
            return HttpResponse::json("409 Conflict", json!({ "error": "TARGET_TABLE_OCCUPIED" }));
        }
        let oid = target.outlet_id.clone();
        if let Some(src) = self.tools.tables.get_mut(from_id) {
            src.active_order_id = None;
            src.occupied = false;
        }
        if let Some(dst) = self.tools.tables.get_mut(to_id) {
            dst.active_order_id = Some(from_ord.clone());
            dst.occupied = true;
        }
        self.log_audit(&sess.user_id, "table.transfer_order", from_id, &oid, now, &format!("to={to_id};order={from_ord}"));
        HttpResponse::json("200 OK", json!({ "from_table_id": from_id, "to_table_id": to_id, "order_id": from_ord }))
    }

    fn kf_split_bill(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let ways = v.get("ways").and_then(Value::as_u64).unwrap_or(0) as i64;
        if !(2..=20).contains(&ways) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SPLIT_WAYS_OUT_OF_RANGE" }));
        }
        let total = if let Some(oid) = v.get("order_id").and_then(Value::as_str) {
            let Some(o) = self.orders.get(oid) else {
                return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
            };
            o.pricing.grand_total_paise
        } else {
            v.get("total_paise").and_then(Value::as_i64).unwrap_or(0)
        };
        if total <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TOTAL_PAISE" }));
        }
        let base = total / ways;
        let rem = total % ways;
        let shares: Vec<i64> = (0..ways).map(|i| if i == 0 { base + rem } else { base }).collect();
        HttpResponse::json("200 OK", json!({ "total_paise": total, "ways": ways, "shares_paise": shares }))
    }

    // ── #34 Reservations List & Cancel ───────────────────────────────────────

    fn kf_list_reservations(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let tid = query_param(req, "table_id");
        let list: Vec<_> = self.phase3.reservations.items.iter()
            .filter(|r| tid.map_or(true, |x| r.table_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "reservations": list }))
    }

    fn kf_cancel_reservation(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(r) = self.phase3.reservations.items.iter_mut().find(|x| x.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "RESERVATION_NOT_FOUND" }));
        };
        r.status = TableResStatus::Cancelled;
        let snap = r.clone();
        self.log_audit(&sess.user_id, "reservation.cancel", id, "*", now, &snap.table_id);
        HttpResponse::json("200 OK", json!({ "reservation": snap }))
    }

    // ── #35 Bar Bottles List & Register (integer mL) ─────────────────────────

    fn kf_list_bottles(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let list: Vec<Value> = self.phase3.bar_bottles.values().map(|b| {
            let (full, partial) = b.full_and_partial_bottles();
            json!({
                "sku": b.sku, "name": b.name, "bottle_ml": b.bottle_ml,
                "stock_ml": b.stock_ml, "full_bottles": full, "partial_ml": partial,
                "default_pour_ml": b.default_pour_ml, "reorder_ml": b.reorder_ml,
                "needs_reorder": b.needs_reorder(),
            })
        }).collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "bottles": list }))
    }

    fn kf_create_bottle(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let sku = clean(v.get("sku").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 80);
        let bottle_ml = v.get("bottle_ml").and_then(Value::as_i64).unwrap_or(750);
        if sku.is_empty() || name.is_empty() || bottle_ml <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_BOTTLE_SPEC" }));
        }
        let btl = BarBottle {
            sku: sku.clone(),
            name,
            bottle_ml,
            stock_ml: v.get("stock_ml").and_then(Value::as_i64).unwrap_or(0).max(0),
            default_pour_ml: v.get("default_pour_ml").and_then(Value::as_i64).unwrap_or(30).max(1),
            reorder_ml: v.get("reorder_ml").and_then(Value::as_i64).unwrap_or(bottle_ml).max(0),
        };
        self.phase3.bar_bottles.insert(sku.clone(), btl.clone());
        self.log_audit(&sess.user_id, "bar.bottle_create", &sku, "*", now, &btl.name);
        HttpResponse::json("201 Created", json!({ "bottle": btl }))
    }

    // ── #36 Guest Rooms Detail, Delete & Bookings (Overlap Guard) ────────────

    fn kf_get_room(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(room) = self.phase3.rooms.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ROOM_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "room": room }))
    }

    fn kf_delete_room(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if self.kitchen_ops.room_bookings.values().any(|b| b.room_id == id && b.status == "confirmed") {
            return HttpResponse::json("409 Conflict", json!({ "error": "ROOM_HAS_ACTIVE_BOOKING" }));
        }
        let Some(r) = self.phase3.rooms.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ROOM_NOT_FOUND" }));
        };
        self.log_audit(&sess.user_id, "room.delete", id, &r.outlet_id, now, &r.name);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn kf_list_room_bookings(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let list: Vec<_> = self.kitchen_ops.room_bookings.values().collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "bookings": list }))
    }

    fn kf_create_room_booking(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let room_id = clean(v.get("room_id").and_then(Value::as_str).unwrap_or(""), 64);
        let Some(room) = self.phase3.rooms.get(&room_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ROOM_NOT_FOUND" }));
        };
        let check_in = v.get("check_in_unix").and_then(Value::as_u64).unwrap_or(now);
        let check_out = v.get("check_out_unix").and_then(Value::as_u64).unwrap_or(now + 86_400);
        if check_out <= check_in {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_RANGE" }));
        }
        let overlap = self.kitchen_ops.room_bookings.values().any(|b| {
            b.room_id == room_id && b.status != "cancelled" && check_in < b.check_out_unix && b.check_in_unix < check_out
        });
        if overlap {
            return HttpResponse::json("409 Conflict", json!({ "error": "ROOM_BOOKING_CONFLICT" }));
        }
        let nights = (((check_out - check_in) + 86_399) / 86_400).max(1) as u32;
        let total_paise = room.rate_paise * i64::from(nights);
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
        self.kitchen_ops.room_bookings.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "room.book", &id, &room.outlet_id, now, &row.guest_name);
        HttpResponse::json("201 Created", json!({ "booking": row }))
    }

    // ── #37 QR Dining Session (PIN or Email OTP + Rate Limit) ────────────────

    fn kf_qr_dining_session(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let client_ip = req.header("x-forwarded-for").unwrap_or("local").to_owned();
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let table_id = v.get("table_id").and_then(Value::as_str).unwrap_or("").trim();
        let email = v.get("email").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        let code = v.get("otp_code").and_then(Value::as_str).unwrap_or("").trim();
        let pin = v.get("seating_pin").and_then(Value::as_str).unwrap_or("").trim();

        let verified = if !email.is_empty() && !code.is_empty() {
            self.phase3.email_otps.get_mut(&email).is_some_and(|ch| ch.verify(code, now).is_ok())
        } else if !table_id.is_empty() && !pin.is_empty() {
            self.phase3.seating_pins.get_mut(table_id).is_some_and(|g| g.verify(pin, now).is_ok())
        } else {
            false
        };

        if !verified {
            if matches!(self.kitchen_ops.qr_limiter.record_invalid(&client_ip, now), QrAccessStatus::LockedOutRedirect) {
                return HttpResponse::json("429 Too Many Requests", json!({ "error": "QR_RATE_LIMITED" }));
            }
            return HttpResponse::json("401 Unauthorized", json!({ "error": "QR_VERIFICATION_FAILED" }));
        }
        self.kitchen_ops.qr_limiter.clear_ip(&client_ip);
        let token = hex_encode(&sha256(format!("qr-dine:{table_id}:{email}:{now}").as_bytes()));
        HttpResponse::json("201 Created", json!({ "dining_session_token": &token[..32], "table_id": table_id, "expires_unix": now + 7_200 }))
    }
}
