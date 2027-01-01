//! Phase 3 backend routes mounted inside `ServerState`:
//! KOT diff + print-once/reprint + watchdog, course fire/hold, dish pause-until,
//! Sub-POS register closing guard, floor map drag/cluster merge, turnover reservations
//! + no-show sweep, integer-mL bar inventory, cycle-safe allergen DAG, Guest Rooms CRUD,
//! Seating PIN guard, and public QR Email OTP.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::ops_phase3::{
    can_close_main_register, diff_kot_lines, format_combined_waiter_slip, AllergenDag, BarBottle,
    CourseKind, CourseState, CourseTracker, DishPauseRegistry, EmailOtpChallenge, FloorNode,
    FloorPlan, KotLineSnapshot, KotPrintGuard, KotWatchdog, RegisterSession, ReservationBook,
    RoomRecord, SeatingPinGuard, TableResStatus, TableReservation,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Phase3State {
    pub kot_snapshots: BTreeMap<String, Vec<KotLineSnapshot>>,
    pub print_guard: KotPrintGuard,
    pub watchdog: KotWatchdog,
    pub courses: CourseTracker,
    pub dish_pauses: DishPauseRegistry,
    pub registers: Vec<RegisterSession>,
    pub floor: FloorPlan,
    pub reservations: ReservationBook,
    pub bar_bottles: BTreeMap<String, BarBottle>,
    pub allergens: AllergenDag,
    pub rooms: BTreeMap<String, RoomRecord>,
    pub seating_pins: BTreeMap<String, SeatingPinGuard>,
    pub email_otps: BTreeMap<String, EmailOtpChallenge>,
}

impl Phase3State {
    pub fn seeded(now: u64) -> Self {
        let mut floor = FloorPlan::default();
        for (id, x, seats) in [("T1", 40.0, 4), ("T2", 180.0, 4), ("T3", 320.0, 6)] {
            floor.nodes.insert(
                id.to_owned(),
                FloorNode {
                    table_id: id.to_owned(),
                    label: id.to_owned(),
                    x,
                    y: 60.0,
                    seats,
                    cluster_id: None,
                    occupied: false,
                },
            );
        }

        let mut bar_bottles = BTreeMap::new();
        bar_bottles.insert(
            "BR-MALT-750".to_owned(),
            BarBottle {
                sku: "BR-MALT-750".to_owned(),
                name: "House Malt 750mL".to_owned(),
                bottle_ml: 750,
                stock_ml: 1_500,
                default_pour_ml: 30,
                reorder_ml: 1_000,
            },
        );

        let mut allergens = AllergenDag::default();
        allergens.add_allergen("cream", "dairy");
        allergens.add_allergen("cashew", "nuts");
        allergens.add_dependency("makhani-sauce", "cream");
        allergens.add_dependency("makhani-sauce", "cashew");
        allergens.add_dependency("paneer-makhani", "makhani-sauce");

        let registers = vec![
            RegisterSession {
                id: "reg-main".to_owned(),
                label: "Main Counter".to_owned(),
                is_main: true,
                open: true,
                expected_paise: 150_000,
                counted_paise: 150_000,
            },
            RegisterSession {
                id: "reg-bar".to_owned(),
                label: "Bar Sub-POS".to_owned(),
                is_main: false,
                open: true,
                expected_paise: 40_000,
                counted_paise: 40_000,
            },
        ];

        Self {
            kot_snapshots: BTreeMap::new(),
            print_guard: KotPrintGuard::default(),
            watchdog: KotWatchdog::new(now),
            courses: CourseTracker::default(),
            dish_pauses: DishPauseRegistry::default(),
            registers,
            floor,
            reservations: ReservationBook::default(),
            bar_bottles,
            allergens,
            rooms: BTreeMap::new(),
            seating_pins: BTreeMap::new(),
            email_otps: BTreeMap::new(),
        }
    }
}

impl ServerState {
    pub(crate) fn dispatch_phase3(&mut self, req: &HttpRequest, now: u64) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/v1/kds/kot-diff") => self.p3_kot_diff(req, now),
            ("POST", "/v1/kds/courses") => self.p3_courses(req, now),
            ("POST", "/v1/menu/pause") => self.p3_menu_pause(req, now),
            ("GET", "/v1/menu/pauses") => self.p3_menu_pauses(req, now),
            ("GET", "/v1/pos/registers") => self.p3_registers_list(req, now),
            ("POST", "/v1/pos/registers/close") => self.p3_registers_close(req, now),
            ("POST", "/v1/floor/tables/move") => self.p3_floor_move(req, now),
            ("POST", "/v1/floor/clusters/merge") => self.p3_floor_merge(req, now),
            ("POST", "/v1/floor/clusters/unmerge") => self.p3_floor_unmerge(req, now),
            ("POST", "/v1/reservations/book") => self.p3_res_book(req, now),
            ("POST", "/v1/reservations/sweep-no-shows") => self.p3_res_sweep(req, now),
            ("POST", "/v1/bar/receive-cases") => self.p3_bar_receive(req, now),
            ("POST", "/v1/bar/pour") => self.p3_bar_pour(req, now),
            ("GET", "/v1/allergens") => self.p3_allergens(req, now),
            ("GET", "/v1/rooms") => self.p3_rooms_list(req, now),
            ("POST", "/v1/rooms") => self.p3_rooms_upsert(req, now),
            ("POST", "/v1/tables/seating-pin") => self.p3_seating_pin(req, now),
            ("POST", "/v1/qr/email-otp/issue") => self.p3_otp_issue(req, now),
            ("POST", "/v1/qr/email-otp/verify") => self.p3_otp_verify(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn p3_kot_diff(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let kot_id = v.get("kot_id").and_then(Value::as_str).unwrap_or("").trim();
        let table = v.get("table").and_then(Value::as_str).unwrap_or("Counter");
        let reprint = v.get("reprint").and_then(Value::as_bool).unwrap_or(false);
        if kot_id.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "KOT_ID_REQUIRED" }));
        }
        let lines: Vec<KotLineSnapshot> = match v
            .get("lines")
            .cloned()
            .ok_or(())
            .and_then(|x| serde_json::from_value(x).map_err(|_| ()))
        {
            Ok(l) => l,
            Err(_) => return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_LINES" })),
        };
        let ticket = if reprint {
            self.phase3.print_guard.reprint(kot_id)
        } else {
            match self.phase3.print_guard.print_once(kot_id) {
                Ok(t) => t,
                Err(code) => return HttpResponse::json("409 Conflict", json!({ "error": code })),
            }
        };
        let prev = self.phase3.kot_snapshots.get(kot_id).cloned().unwrap_or_default();
        let diffs = diff_kot_lines(&prev, &lines);
        let slip = format_combined_waiter_slip(kot_id, table, &diffs);
        self.phase3.kot_snapshots.insert(kot_id.to_owned(), lines);
        let overdue = self.phase3.watchdog.tick(now, diffs.len());
        self.phase3.watchdog.acknowledge(now);
        HttpResponse::json(
            "200 OK",
            json!({
                "ticket": ticket,
                "diffs": diffs,
                "waiter_slip": slip,
                "watchdog_overdue": overdue,
            }),
        )
    }

    fn p3_courses(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = v.get("order_id").and_then(Value::as_str).unwrap_or("");
        let course: CourseKind = match v
            .get("course")
            .cloned()
            .ok_or(())
            .and_then(|x| serde_json::from_value(x).map_err(|_| ()))
        {
            Ok(c) => c,
            Err(_) => return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_COURSE" })),
        };
        let state: CourseState = match v
            .get("state")
            .cloned()
            .ok_or(())
            .and_then(|x| serde_json::from_value(x).map_err(|_| ()))
        {
            Ok(s) => s,
            Err(_) => return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_STATE" })),
        };
        self.phase3.courses.set_state(oid, course, state);
        HttpResponse::json("200 OK", json!({ "order_id": oid, "course": course, "state": state }))
    }

    fn p3_menu_pause(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let item_id = v.get("item_id").and_then(Value::as_str).unwrap_or("").trim();
        if item_id.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "ITEM_ID_REQUIRED" }));
        }
        if v.get("resume").and_then(Value::as_bool).unwrap_or(false) {
            self.phase3.dish_pauses.unpause(item_id);
            return HttpResponse::json("200 OK", json!({ "item_id": item_id, "available": true }));
        }
        let duration_secs = v.get("duration_secs").and_then(Value::as_u64).unwrap_or(1_800);
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("Paused by kitchen");
        let resume_at = now.saturating_add(duration_secs);
        self.phase3.dish_pauses.pause(item_id, reason, resume_at);
        HttpResponse::json(
            "200 OK",
            json!({ "item_id": item_id, "available": false, "resume_at_unix": resume_at }),
        )
    }

    fn p3_menu_pauses(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let active = self.phase3.dish_pauses.active_pauses(now);
        HttpResponse::json("200 OK", json!({ "pauses": active }))
    }

    fn p3_registers_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        HttpResponse::json("200 OK", json!({ "registers": self.phase3.registers }))
    }

    fn p3_registers_close(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reg_id = v.get("register_id").and_then(Value::as_str).unwrap_or("");
        let Some(idx) = self.phase3.registers.iter().position(|r| r.id == reg_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "REGISTER_NOT_FOUND" }));
        };
        if self.phase3.registers[idx].is_main {
            if let Err(open_subs) = can_close_main_register(&self.phase3.registers) {
                return HttpResponse::json(
                    "409 Conflict",
                    json!({ "error": "SUB_POS_STILL_OPEN", "open_sub_pos": open_subs }),
                );
            }
        }
        self.phase3.registers[idx].open = false;
        self.log_audit(&sess.user_id, "register.close", reg_id, "*", now, "closed");
        HttpResponse::json("200 OK", json!({ "register": self.phase3.registers[idx] }))
    }

    fn p3_floor_move(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let tid = v.get("table_id").and_then(Value::as_str).unwrap_or("");
        let x = v.get("x").and_then(Value::as_f64).unwrap_or(0.0) as f32;
        let y = v.get("y").and_then(Value::as_f64).unwrap_or(0.0) as f32;
        match self.phase3.floor.move_table(tid, x, y) {
            Ok(()) => HttpResponse::json("200 OK", json!({ "table": self.phase3.floor.nodes.get(tid) })),
            Err(code) => HttpResponse::json("404 Not Found", json!({ "error": code })),
        }
    }

    fn p3_floor_merge(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let cid = v.get("cluster_id").and_then(Value::as_str).unwrap_or("");
        let tids: Vec<String> = v
            .get("table_ids")
            .cloned()
            .and_then(|x| serde_json::from_value(x).ok())
            .unwrap_or_default();
        match self.phase3.floor.merge_cluster(cid, &tids) {
            Ok(seats) => HttpResponse::json("200 OK", json!({ "cluster_id": cid, "total_seats": seats })),
            Err(code) => HttpResponse::json("400 Bad Request", json!({ "error": code })),
        }
    }

    fn p3_floor_unmerge(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let cid = v.get("cluster_id").and_then(Value::as_str).unwrap_or("");
        let count = self.phase3.floor.unmerge_cluster(cid);
        HttpResponse::json("200 OK", json!({ "cluster_id": cid, "released_tables": count }))
    }

    fn p3_res_book(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let res = TableReservation {
            id: new_uuid_v7(),
            table_id: v.get("table_id").and_then(Value::as_str).unwrap_or("T1").to_owned(),
            guest_name: v.get("guest_name").and_then(Value::as_str).unwrap_or("Guest").to_owned(),
            party_size: v.get("party_size").and_then(Value::as_u64).unwrap_or(2) as u8,
            start_unix: v.get("start_unix").and_then(Value::as_u64).unwrap_or(now),
            turnover_minutes: v.get("turnover_minutes").and_then(Value::as_u64).unwrap_or(60) as u32,
            grace_minutes: v.get("grace_minutes").and_then(Value::as_u64).unwrap_or(15) as u32,
            status: TableResStatus::Confirmed,
        };
        match self.phase3.reservations.book(res.clone()) {
            Ok(()) => HttpResponse::json("201 Created", json!({ "reservation": res })),
            Err(code) => HttpResponse::json("409 Conflict", json!({ "error": code })),
        }
    }

    fn p3_res_sweep(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let released = self.phase3.reservations.sweep_no_shows(now);
        HttpResponse::json("200 OK", json!({ "no_show_released": released }))
    }

    fn p3_bar_receive(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let sku = v.get("sku").and_then(Value::as_str).unwrap_or("");
        let cases = v.get("cases").and_then(Value::as_i64).unwrap_or(0);
        let bpc = v.get("bottles_per_case").and_then(Value::as_i64).unwrap_or(6);
        let Some(btl) = self.phase3.bar_bottles.get_mut(sku) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SKU_NOT_FOUND" }));
        };
        match btl.receive_cases(cases, bpc) {
            Ok(stock_ml) => {
                let (full, rem) = btl.full_and_partial_bottles();
                HttpResponse::json(
                    "200 OK",
                    json!({ "sku": sku, "stock_ml": stock_ml, "full_bottles": full, "partial_ml": rem }),
                )
            }
            Err(code) => HttpResponse::json("400 Bad Request", json!({ "error": code })),
        }
    }

    fn p3_bar_pour(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let sku = v.get("sku").and_then(Value::as_str).unwrap_or("");
        let pour_ml = v.get("pour_ml").and_then(Value::as_i64).unwrap_or(0);
        let Some(btl) = self.phase3.bar_bottles.get_mut(sku) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SKU_NOT_FOUND" }));
        };
        match btl.pour(pour_ml) {
            Ok(stock_ml) => HttpResponse::json(
                "200 OK",
                json!({ "sku": sku, "stock_ml": stock_ml, "needs_reorder": btl.needs_reorder() }),
            ),
            Err(code) => HttpResponse::json("409 Conflict", json!({ "error": code })),
        }
    }

    fn p3_allergens(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let item = req
            .query
            .split('&')
            .find_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                (k == "item" && !v.is_empty()).then_some(v)
            })
            .unwrap_or("");
        let list = self.phase3.allergens.allergens_for(item);
        HttpResponse::json("200 OK", json!({ "item": item, "allergens": list }))
    }

    fn p3_rooms_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let list: Vec<&RoomRecord> = self.phase3.rooms.values().collect();
        HttpResponse::json("200 OK", json!({ "rooms": list }))
    }

    fn p3_rooms_upsert(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(new_uuid_v7);
        let rec = RoomRecord {
            id: id.clone(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            name: v.get("name").and_then(Value::as_str).unwrap_or("Deluxe Room").to_owned(),
            room_type: v.get("room_type").and_then(Value::as_str).unwrap_or("Suite").to_owned(),
            capacity: v.get("capacity").and_then(Value::as_u64).unwrap_or(2) as u8,
            rate_paise: v.get("rate_paise").and_then(Value::as_i64).unwrap_or(350_000),
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
        };
        self.phase3.rooms.insert(id.clone(), rec.clone());
        self.log_audit(&sess.user_id, "room.upsert", &id, &rec.outlet_id, now, &rec.name);
        HttpResponse::json("200 OK", json!({ "room": rec }))
    }

    fn p3_seating_pin(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let table_id = v.get("table_id").and_then(Value::as_str).unwrap_or("").trim();
        let action = v.get("action").and_then(Value::as_str).unwrap_or("issue");
        let pin = v.get("pin").and_then(Value::as_str).unwrap_or("");
        if action == "issue" {
            if let Err(r) = self.require_auth(req, now) {
                return r;
            }
            let ttl_h = v.get("ttl_hours").and_then(Value::as_u64).unwrap_or(4);
            return match SeatingPinGuard::issue(pin, now, ttl_h) {
                Ok(g) => {
                    self.phase3.seating_pins.insert(table_id.to_owned(), g);
                    HttpResponse::json("201 Created", json!({ "table_id": table_id, "ttl_hours": ttl_h }))
                }
                Err(code) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
            };
        }
        let Some(guard) = self.phase3.seating_pins.get_mut(table_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SEATING_PIN_NOT_ISSUED" }));
        };
        match guard.verify(pin, now) {
            Ok(()) => HttpResponse::json("200 OK", json!({ "verified": true, "table_id": table_id })),
            Err(code) => HttpResponse::json("401 Unauthorized", json!({ "error": code })),
        }
    }

    fn p3_otp_issue(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let email = v.get("email").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        // Deterministic dev-only 6-digit generator when no mail gateway is attached.
        let code = v
            .get("test_code")
            .and_then(Value::as_str)
            .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit()))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{:06}", (now.wrapping_mul(2_654_435_761) % 900_000) + 100_000));
        match EmailOtpChallenge::issue(&email, &code, now) {
            Ok(ch) => {
                self.phase3.email_otps.insert(email.clone(), ch);
                self.outbox.enqueue("email", "qr_email_otp", &email, "qr-otp", now);
                HttpResponse::json("200 OK", json!({ "sent": true, "email": email }))
            }
            Err(err) => HttpResponse::json("400 Bad Request", json!({ "error": err })),
        }
    }

    fn p3_otp_verify(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let email = v.get("email").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        let code = v.get("code").and_then(Value::as_str).unwrap_or("");
        let Some(ch) = self.phase3.email_otps.get_mut(&email) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OTP_NOT_FOUND" }));
        };
        match ch.verify(code, now) {
            Ok(()) => HttpResponse::json("200 OK", json!({ "verified": true, "email": email })),
            Err(err) => HttpResponse::json("401 Unauthorized", json!({ "error": err })),
        }
    }
}
