//! Phase 3 Clean-Room Operational Engines (shared across Android, Windows, macOS & Server):
//! - KOT line aggregation, diff (`old_qty -> new_qty`), combined waiter slip & 1-min watchdog
//! - Print-once KOT lock (`409` repeat) with explicit `REPRINT` stamp
//! - Course Fire / Hold tracker (`Drink`, `Starter`, `Main`, `Dessert`)
//! - Dish pause-until-return-time registry (auto-resumes on clock advance)
//! - Sub-POS register closing guard (blocks main register close while sub-tills open)
//! - Pre-billing checklist clearance gates
//! - Drag-drop floor map nodes + table cluster merge / unmerge
//! - Turnover-based table reservations + 1-min no-show grace sweeper
//! - Bar bottle stock in exact integer `mL`, pours & case receiving (zero floats)
//! - Cycle-safe transitive allergen DAG (`ingredient -> sub-recipe -> dish`)
//! - Guest room records, weak-PIN / 5-try / 15m Seating PIN guard & Email OTP (SHA-256 only)

use crate::math::is_weak_pin;
use crate::security::{ct_eq, hex_encode, sha256};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const WATCHDOG_INTERVAL_SECS: u64 = 60;
pub const EMAIL_OTP_TTL_SECS: u64 = 300;
pub const EMAIL_OTP_MAX_ATTEMPTS: u32 = 3;
pub const SEATING_PIN_MAX_ATTEMPTS: u32 = 5;
pub const SEATING_PIN_LOCK_SECS: u64 = 15 * 60;

// ── 1. KOT Aggregation, Diff, Waiter Slip, Print-Once & 1-min Watchdog ───────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KotLineSnapshot {
    pub item_id: String,
    pub name: String,
    pub station: String,
    pub qty: i32,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KotDiffEntry {
    pub item_id: String,
    pub name: String,
    pub station: String,
    pub old_qty: i32,
    pub new_qty: i32,
    pub delta: i32,
    pub notes: String,
}

/// Aggregates duplicate `(item_id, station, notes)` lines before computing a KOT diff.
pub fn aggregate_kot_lines(lines: &[KotLineSnapshot]) -> Vec<KotLineSnapshot> {
    let mut map: BTreeMap<(String, String, String), KotLineSnapshot> = BTreeMap::new();
    for l in lines {
        let norm_note = l.notes.trim().to_owned();
        let key = (l.item_id.clone(), l.station.to_ascii_lowercase(), norm_note.clone());
        map.entry(key)
            .and_modify(|e| e.qty = e.qty.saturating_add(l.qty))
            .or_insert_with(|| KotLineSnapshot {
                item_id: l.item_id.clone(),
                name: l.name.clone(),
                station: l.station.to_ascii_lowercase(),
                qty: l.qty,
                notes: norm_note,
            });
    }
    map.into_values().filter(|l| l.qty > 0).collect()
}

/// Computes exact `old_qty -> new_qty` KOT deltas after aggregating both snapshots.
pub fn diff_kot_lines(previous: &[KotLineSnapshot], current: &[KotLineSnapshot]) -> Vec<KotDiffEntry> {
    let prev = aggregate_kot_lines(previous);
    let curr = aggregate_kot_lines(current);
    let mut by_key: BTreeMap<(String, String, String), (Option<KotLineSnapshot>, Option<KotLineSnapshot>)> =
        BTreeMap::new();
    for p in prev {
        let key = (p.item_id.clone(), p.station.clone(), p.notes.clone());
        by_key.entry(key).or_default().0 = Some(p);
    }
    for c in curr {
        let key = (c.item_id.clone(), c.station.clone(), c.notes.clone());
        by_key.entry(key).or_default().1 = Some(c);
    }

    let mut diffs = Vec::new();
    for ((item_id, station, notes), (old_o, new_o)) in by_key {
        let old_qty = old_o.as_ref().map_or(0, |x| x.qty);
        let new_qty = new_o.as_ref().map_or(0, |x| x.qty);
        if old_qty != new_qty {
            let name = new_o
                .or(old_o)
                .map(|x| x.name)
                .unwrap_or_else(|| item_id.clone());
            diffs.push(KotDiffEntry {
                item_id,
                name,
                station,
                old_qty,
                new_qty,
                delta: new_qty - old_qty,
                notes,
            });
        }
    }
    diffs
}

/// Formats a combined waiter slip showing exact `old_qty -> new_qty` adjustments.
pub fn format_combined_waiter_slip(order_ref: &str, table_label: &str, diffs: &[KotDiffEntry]) -> String {
    let mut out = format!("WAITER SLIP | {order_ref} | {table_label}\n");
    if diffs.is_empty() {
        out.push_str("  (no line changes)\n");
        return out;
    }
    for d in diffs {
        let tag = if d.old_qty == 0 {
            "ADD"
        } else if d.new_qty == 0 {
            "REM"
        } else {
            "MOD"
        };
        out.push_str(&format!(
            "  [{tag}] {} ({}) : {} -> {} ({:+})\n",
            d.name, d.station, d.old_qty, d.new_qty, d.delta
        ));
        if !d.notes.is_empty() {
            out.push_str(&format!("        Note: {}\n", d.notes));
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KotPrintTicket {
    pub kot_id: String,
    pub stamp: String, // "ORIGINAL" or "REPRINT"
    pub print_count: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KotPrintGuard {
    printed_counts: BTreeMap<String, u32>,
}

impl KotPrintGuard {
    /// Enforces print-once semantics: second non-reprint call returns `Err("KOT_ALREADY_PRINTED_409")`.
    pub fn print_once(&mut self, kot_id: &str) -> Result<KotPrintTicket, &'static str> {
        if self.printed_counts.contains_key(kot_id) {
            return Err("KOT_ALREADY_PRINTED_409");
        }
        self.printed_counts.insert(kot_id.to_owned(), 1);
        Ok(KotPrintTicket {
            kot_id: kot_id.to_owned(),
            stamp: "ORIGINAL".to_owned(),
            print_count: 1,
        })
    }

    /// Explicit reprint allowed with mandatory `REPRINT` stamp and incremented counter.
    pub fn reprint(&mut self, kot_id: &str) -> KotPrintTicket {
        let c = self.printed_counts.entry(kot_id.to_owned()).or_insert(0);
        *c += 1;
        KotPrintTicket {
            kot_id: kot_id.to_owned(),
            stamp: "REPRINT".to_owned(),
            print_count: *c,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KotWatchdog {
    pub last_reconciled_unix: u64,
    pub last_ack_unix: u64,
    pub missed_ticks: u32,
}

impl KotWatchdog {
    pub fn new(now_unix: u64) -> Self {
        Self {
            last_reconciled_unix: now_unix,
            last_ack_unix: now_unix,
            missed_ticks: 0,
        }
    }

    /// 1-minute watchdog check returning true when unacknowledged KOT sync is overdue.
    pub fn tick(&mut self, now_unix: u64, pending_diffs: usize) -> bool {
        if now_unix.saturating_sub(self.last_reconciled_unix) >= WATCHDOG_INTERVAL_SECS {
            self.last_reconciled_unix = now_unix;
            if pending_diffs > 0 && now_unix.saturating_sub(self.last_ack_unix) >= WATCHDOG_INTERVAL_SECS {
                self.missed_ticks += 1;
                return true;
            }
        }
        false
    }

    pub fn acknowledge(&mut self, now_unix: u64) {
        self.last_ack_unix = now_unix;
        self.missed_ticks = 0;
    }
}

// ── 2. Course Fire / Hold ────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CourseKind {
    Drink,
    Starter,
    Main,
    Dessert,
}

impl CourseKind {
    pub const ALL: [CourseKind; 4] = [
        CourseKind::Drink,
        CourseKind::Starter,
        CourseKind::Main,
        CourseKind::Dessert,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CourseKind::Drink => "Drinks",
            CourseKind::Starter => "Starters",
            CourseKind::Main => "Mains",
            CourseKind::Dessert => "Desserts",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CourseState {
    #[default]
    Hold,
    Fired,
    Ready,
    Served,
}

impl CourseState {
    pub fn label(self) -> &'static str {
        match self {
            CourseState::Hold => "HOLD",
            CourseState::Fired => "FIRED",
            CourseState::Ready => "READY",
            CourseState::Served => "SERVED",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CourseTracker {
    pub courses: BTreeMap<String, BTreeMap<CourseKind, CourseState>>,
}

impl CourseTracker {
    pub fn set_state(&mut self, order_id: &str, course: CourseKind, state: CourseState) {
        self.courses
            .entry(order_id.to_owned())
            .or_default()
            .insert(course, state);
    }

    pub fn get_state(&self, order_id: &str, course: CourseKind) -> CourseState {
        self.courses
            .get(order_id)
            .and_then(|m| m.get(&course))
            .copied()
            .unwrap_or(CourseState::Hold)
    }
}

// ── 3. Dish Pause-Until-Return-Time ──────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DishPause {
    pub item_id: String,
    pub reason: String,
    pub resume_at_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DishPauseRegistry {
    pauses: BTreeMap<String, DishPause>,
}

impl DishPauseRegistry {
    pub fn pause(&mut self, item_id: &str, reason: &str, resume_at_unix: u64) {
        self.pauses.insert(
            item_id.to_owned(),
            DishPause {
                item_id: item_id.to_owned(),
                reason: reason.trim().to_owned(),
                resume_at_unix,
            },
        );
    }

    pub fn unpause(&mut self, item_id: &str) {
        self.pauses.remove(item_id);
    }

    /// Returns true once unpaused or once `now_unix >= resume_at_unix`.
    pub fn is_available(&self, item_id: &str, now_unix: u64) -> bool {
        match self.pauses.get(item_id) {
            Some(p) => now_unix >= p.resume_at_unix,
            None => true,
        }
    }

    pub fn active_pauses(&mut self, now_unix: u64) -> Vec<DishPause> {
        self.pauses.retain(|_, p| p.resume_at_unix > now_unix);
        self.pauses.values().cloned().collect()
    }
}

// ── 4. Sub-POS Closing & Pre-Billing Checklists ──────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterSession {
    pub id: String,
    pub label: String,
    pub is_main: bool,
    pub open: bool,
    pub expected_paise: i64,
    pub counted_paise: i64,
}

/// Blocks closing the main register while any sub-POS till remains open.
pub fn can_close_main_register(sessions: &[RegisterSession]) -> Result<(), Vec<String>> {
    let open_subs: Vec<String> = sessions
        .iter()
        .filter(|s| !s.is_main && s.open)
        .map(|s| s.label.clone())
        .collect();
    if open_subs.is_empty() {
        Ok(())
    } else {
        Err(open_subs)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PreBillingChecklist {
    pub items_confirmed: bool,
    pub discounts_approved: bool,
    pub complimentary_logged: bool,
    pub tax_mode_checked: bool,
    pub table_cleared: bool,
}

impl PreBillingChecklist {
    pub fn missing(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if !self.items_confirmed {
            out.push("Confirm all KOT items served");
        }
        if !self.discounts_approved {
            out.push("Verify discount approvals");
        }
        if !self.complimentary_logged {
            out.push("Log any complimentary items");
        }
        if !self.tax_mode_checked {
            out.push("Verify CGST/SGST vs IGST mode");
        }
        if !self.table_cleared {
            out.push("Confirm table/bill review complete");
        }
        out
    }

    pub fn is_ready(&self) -> bool {
        self.missing().is_empty()
    }
}

// ── 5. Drag-Drop Floor Map & Cluster Merge / Unmerge ─────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FloorNode {
    pub table_id: String,
    pub label: String,
    pub x: f32,
    pub y: f32,
    pub seats: u8,
    pub cluster_id: Option<String>,
    pub occupied: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FloorPlan {
    pub nodes: BTreeMap<String, FloorNode>,
}

impl FloorPlan {
    pub fn move_table(&mut self, table_id: &str, x: f32, y: f32) -> Result<(), &'static str> {
        let n = self.nodes.get_mut(table_id).ok_or("TABLE_NOT_FOUND")?;
        n.x = x.clamp(0.0, 2000.0);
        n.y = y.clamp(0.0, 2000.0);
        Ok(())
    }

    pub fn merge_cluster(&mut self, cluster_id: &str, table_ids: &[String]) -> Result<u16, &'static str> {
        if cluster_id.trim().is_empty() || table_ids.len() < 2 {
            return Err("CLUSTER_REQUIRES_AT_LEAST_2_TABLES");
        }
        let mut total_seats = 0u16;
        for tid in table_ids {
            let n = self.nodes.get(tid).ok_or("TABLE_NOT_FOUND")?;
            total_seats += u16::from(n.seats);
        }
        for tid in table_ids {
            if let Some(n) = self.nodes.get_mut(tid) {
                n.cluster_id = Some(cluster_id.trim().to_owned());
            }
        }
        Ok(total_seats)
    }

    pub fn unmerge_cluster(&mut self, cluster_id: &str) -> usize {
        let mut count = 0;
        for n in self.nodes.values_mut() {
            if n.cluster_id.as_deref() == Some(cluster_id) {
                n.cluster_id = None;
                count += 1;
            }
        }
        count
    }

    pub fn cluster_capacity(&self, cluster_id: &str) -> u16 {
        self.nodes
            .values()
            .filter(|n| n.cluster_id.as_deref() == Some(cluster_id))
            .map(|n| u16::from(n.seats))
            .sum()
    }
}

// ── 6. Turnover-Based Table Reservations & 1-min No-Show Cron ────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableResStatus {
    Confirmed,
    Seated,
    NoShow,
    Cancelled,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableReservation {
    pub id: String,
    pub table_id: String,
    pub guest_name: String,
    pub party_size: u8,
    pub start_unix: u64,
    pub turnover_minutes: u32,
    pub grace_minutes: u32,
    pub status: TableResStatus,
}

impl TableReservation {
    pub fn end_unix(&self) -> u64 {
        self.start_unix.saturating_add(u64::from(self.turnover_minutes) * 60)
    }

    pub fn overlaps(&self, other_start: u64, other_turnover_min: u32) -> bool {
        let other_end = other_start.saturating_add(u64::from(other_turnover_min) * 60);
        self.start_unix < other_end && other_start < self.end_unix()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReservationBook {
    pub items: Vec<TableReservation>,
}

impl ReservationBook {
    pub fn book(&mut self, res: TableReservation) -> Result<(), &'static str> {
        if res.turnover_minutes == 0 || res.turnover_minutes > 480 {
            return Err("INVALID_TURNOVER_MINUTES");
        }
        let conflict = self.items.iter().any(|existing| {
            existing.table_id == res.table_id
                && matches!(existing.status, TableResStatus::Confirmed | TableResStatus::Seated)
                && existing.overlaps(res.start_unix, res.turnover_minutes)
        });
        if conflict {
            return Err("TABLE_TURNOVER_CONFLICT");
        }
        self.items.push(res);
        Ok(())
    }

    /// Sweeps overdue `Confirmed` reservations past `start + grace_minutes` (1-min cron).
    pub fn sweep_no_shows(&mut self, now_unix: u64) -> Vec<String> {
        let mut released = Vec::new();
        for r in &mut self.items {
            let deadline = r.start_unix.saturating_add(u64::from(r.grace_minutes) * 60);
            if r.status == TableResStatus::Confirmed && now_unix >= deadline {
                r.status = TableResStatus::NoShow;
                released.push(r.id.clone());
            }
        }
        released
    }
}

// ── 7. Bar Bottles in Exact Integer `mL`, Pours & Case Receiving ─────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarBottle {
    pub sku: String,
    pub name: String,
    pub bottle_ml: i64,
    pub stock_ml: i64,
    pub default_pour_ml: i64,
    pub reorder_ml: i64,
}

impl BarBottle {
    pub fn receive_cases(&mut self, cases: i64, bottles_per_case: i64) -> Result<i64, &'static str> {
        if cases <= 0 || bottles_per_case <= 0 || self.bottle_ml <= 0 {
            return Err("INVALID_CASE_RECEIPT");
        }
        let add_ml = cases
            .checked_mul(bottles_per_case)
            .and_then(|n| n.checked_mul(self.bottle_ml))
            .ok_or("ML_OVERFLOW")?;
        self.stock_ml = self.stock_ml.checked_add(add_ml).ok_or("ML_OVERFLOW")?;
        Ok(self.stock_ml)
    }

    pub fn pour(&mut self, pour_ml: i64) -> Result<i64, &'static str> {
        let ml = if pour_ml == 0 { self.default_pour_ml } else { pour_ml };
        if ml <= 0 || ml > 500 {
            return Err("INVALID_POUR_ML");
        }
        if self.stock_ml < ml {
            return Err("INSUFFICIENT_BAR_STOCK_ML");
        }
        self.stock_ml -= ml;
        Ok(self.stock_ml)
    }

    pub fn full_and_partial_bottles(&self) -> (i64, i64) {
        if self.bottle_ml <= 0 {
            return (0, self.stock_ml);
        }
        (self.stock_ml / self.bottle_ml, self.stock_ml % self.bottle_ml)
    }

    pub fn needs_reorder(&self) -> bool {
        self.stock_ml <= self.reorder_ml
    }
}

// ── 8. Cycle-Safe Transitive Allergen DAG ────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AllergenDag {
    pub direct_allergens: BTreeMap<String, BTreeSet<String>>,
    /// Maps a node (dish or sub-recipe) to the ingredient / sub-recipe nodes it depends on.
    pub dependencies: BTreeMap<String, Vec<String>>,
}

impl AllergenDag {
    pub fn add_allergen(&mut self, ingredient_id: &str, allergen: &str) {
        self.direct_allergens
            .entry(ingredient_id.to_owned())
            .or_default()
            .insert(allergen.trim().to_ascii_lowercase());
    }

    pub fn add_dependency(&mut self, parent_id: &str, child_id: &str) {
        self.dependencies
            .entry(parent_id.to_owned())
            .or_default()
            .push(child_id.to_owned());
    }

    /// Transitive DFS with cycle protection (`visited`), returning sorted unique allergens.
    pub fn allergens_for(&self, root_id: &str) -> Vec<String> {
        let mut visited = HashSet::new();
        let mut found = BTreeSet::new();
        let mut stack = vec![root_id.to_owned()];
        while let Some(node) = stack.pop() {
            if !visited.insert(node.clone()) {
                continue; // Cycle-safe termination
            }
            if let Some(tags) = self.direct_allergens.get(&node) {
                found.extend(tags.iter().cloned());
            }
            if let Some(children) = self.dependencies.get(&node) {
                for ch in children {
                    if !visited.contains(ch) {
                        stack.push(ch.clone());
                    }
                }
            }
        }
        found.into_iter().collect()
    }
}

// ── 9. Guest Room CRUD, Seating PIN Guard & Email OTP (SHA-256 Only) ─────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomRecord {
    pub id: String,
    pub outlet_id: String,
    pub name: String,
    pub room_type: String,
    pub capacity: u8,
    pub rate_paise: i64,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeatingPinGuard {
    pub pin_hash_hex: String,
    pub expires_unix: u64,
    pub failed_attempts: u32,
    pub locked_until_unix: u64,
}

impl SeatingPinGuard {
    pub fn issue(pin: &str, now_unix: u64, ttl_hours: u64) -> Result<Self, &'static str> {
        if pin.len() != 6 || !pin.bytes().all(|b| b.is_ascii_digit()) {
            return Err("PIN_MUST_BE_6_DIGITS");
        }
        if is_weak_pin(pin) {
            return Err("WEAK_SEATING_PIN_REJECTED");
        }
        Ok(Self {
            pin_hash_hex: hex_encode(&sha256(pin.as_bytes())),
            expires_unix: now_unix.saturating_add(ttl_hours.max(1) * 3_600),
            failed_attempts: 0,
            locked_until_unix: 0,
        })
    }

    pub fn verify(&mut self, attempt: &str, now_unix: u64) -> Result<(), &'static str> {
        if self.locked_until_unix > now_unix {
            return Err("SEATING_PIN_LOCKED_15M");
        }
        if now_unix >= self.expires_unix {
            return Err("SEATING_PIN_EXPIRED");
        }
        let h = hex_encode(&sha256(attempt.trim().as_bytes()));
        if !ct_eq(h.as_bytes(), self.pin_hash_hex.as_bytes()) {
            self.failed_attempts += 1;
            if self.failed_attempts >= SEATING_PIN_MAX_ATTEMPTS {
                self.locked_until_unix = now_unix + SEATING_PIN_LOCK_SECS;
                self.failed_attempts = 0;
                return Err("SEATING_PIN_LOCKED_15M");
            }
            return Err("INVALID_SEATING_PIN");
        }
        self.failed_attempts = 0;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailOtpChallenge {
    pub email: String,
    pub otp_hash_hex: String,
    pub expires_unix: u64,
    pub attempts: u32,
    pub consumed: bool,
}

impl EmailOtpChallenge {
    pub fn issue(email: &str, otp_6digit: &str, now_unix: u64) -> Result<Self, &'static str> {
        if !email.contains('@') {
            return Err("INVALID_EMAIL");
        }
        if otp_6digit.len() != 6 || !otp_6digit.bytes().all(|b| b.is_ascii_digit()) {
            return Err("OTP_MUST_BE_6_DIGITS");
        }
        Ok(Self {
            email: email.trim().to_ascii_lowercase(),
            otp_hash_hex: hex_encode(&sha256(otp_6digit.as_bytes())),
            expires_unix: now_unix.saturating_add(EMAIL_OTP_TTL_SECS),
            attempts: 0,
            consumed: false,
        })
    }

    pub fn verify(&mut self, code: &str, now_unix: u64) -> Result<(), &'static str> {
        if self.consumed {
            return Err("OTP_ALREADY_USED");
        }
        if now_unix >= self.expires_unix {
            return Err("OTP_EXPIRED");
        }
        if self.attempts >= EMAIL_OTP_MAX_ATTEMPTS {
            return Err("OTP_ATTEMPTS_EXCEEDED");
        }
        self.attempts += 1;
        let h = hex_encode(&sha256(code.trim().as_bytes()));
        if !ct_eq(h.as_bytes(), self.otp_hash_hex.as_bytes()) {
            return Err("INVALID_OTP");
        }
        self.consumed = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kot_diff_aggregates_waiter_slip_print_once_and_watchdog() {
        let prev = vec![
            KotLineSnapshot { item_id: "d1".into(), name: "Chai".into(), station: "HOT".into(), qty: 1, notes: "".into() },
            KotLineSnapshot { item_id: "d1".into(), name: "Chai".into(), station: "hot".into(), qty: 1, notes: "".into() },
            KotLineSnapshot { item_id: "d2".into(), name: "Samosa".into(), station: "hot".into(), qty: 2, notes: "".into() },
        ];
        let curr = vec![
            KotLineSnapshot { item_id: "d1".into(), name: "Chai".into(), station: "hot".into(), qty: 3, notes: "".into() },
            KotLineSnapshot { item_id: "d3".into(), name: "Paneer Roll".into(), station: "grill".into(), qty: 1, notes: "spicy".into() },
        ];
        let diffs = diff_kot_lines(&prev, &curr);
        assert_eq!(diffs.len(), 3);
        let slip = format_combined_waiter_slip("ORD-12", "T-04", &diffs);
        assert!(slip.contains("2 -> 3 (+1)"));
        assert!(slip.contains("2 -> 0 (-2)"));
        assert!(slip.contains("[ADD] Paneer Roll"));

        let mut pg = KotPrintGuard::default();
        assert_eq!(pg.print_once("KOT-7").unwrap().stamp, "ORIGINAL");
        assert_eq!(pg.print_once("KOT-7"), Err("KOT_ALREADY_PRINTED_409"));
        let rp = pg.reprint("KOT-7");
        assert_eq!(rp.stamp, "REPRINT");
        assert_eq!(rp.print_count, 2);

        let mut wd = KotWatchdog::new(1_000);
        assert!(!wd.tick(1_030, 1));
        assert!(wd.tick(1_065, 1));
        assert_eq!(wd.missed_ticks, 1);
        wd.acknowledge(1_070);
        assert_eq!(wd.missed_ticks, 0);
    }

    #[test]
    fn courses_dish_pause_sub_pos_and_pre_billing() {
        let mut ct = CourseTracker::default();
        assert_eq!(ct.get_state("o1", CourseKind::Main), CourseState::Hold);
        ct.set_state("o1", CourseKind::Main, CourseState::Fired);
        assert_eq!(ct.get_state("o1", CourseKind::Main), CourseState::Fired);

        let mut pauses = DishPauseRegistry::default();
        pauses.pause("paneer-tikka", "prep refill", 2_000);
        assert!(!pauses.is_available("paneer-tikka", 1_900));
        assert!(pauses.is_available("paneer-tikka", 2_000));
        assert!(pauses.active_pauses(2_000).is_empty());

        let mut regs = vec![
            RegisterSession { id: "main".into(), label: "Main Till".into(), is_main: true, open: true, expected_paise: 1000, counted_paise: 1000 },
            RegisterSession { id: "bar".into(), label: "Bar Sub-POS".into(), is_main: false, open: true, expected_paise: 500, counted_paise: 500 },
        ];
        assert_eq!(can_close_main_register(&regs), Err(vec!["Bar Sub-POS".to_owned()]));
        regs[1].open = false;
        assert!(can_close_main_register(&regs).is_ok());

        let mut cl = PreBillingChecklist::default();
        assert!(!cl.is_ready());
        assert_eq!(cl.missing().len(), 5);
        cl.items_confirmed = true;
        cl.discounts_approved = true;
        cl.complimentary_logged = true;
        cl.tax_mode_checked = true;
        cl.table_cleared = true;
        assert!(cl.is_ready());
    }

    #[test]
    fn floor_clusters_turnover_reservations_bar_ml_and_allergen_dag() {
        let mut fp = FloorPlan::default();
        fp.nodes.insert("T1".into(), FloorNode { table_id: "T1".into(), label: "T1".into(), x: 10.0, y: 20.0, seats: 4, cluster_id: None, occupied: false });
        fp.nodes.insert("T2".into(), FloorNode { table_id: "T2".into(), label: "T2".into(), x: 90.0, y: 20.0, seats: 6, cluster_id: None, occupied: false });
        fp.move_table("T1", 30.0, 40.0).unwrap();
        assert_eq!(fp.merge_cluster("GRP-A", &["T1".into(), "T2".into()]).unwrap(), 10);
        assert_eq!(fp.cluster_capacity("GRP-A"), 10);
        assert_eq!(fp.unmerge_cluster("GRP-A"), 2);

        let mut rb = ReservationBook::default();
        rb.book(TableReservation { id: "R1".into(), table_id: "T1".into(), guest_name: "Asha".into(), party_size: 4, start_unix: 10_000, turnover_minutes: 60, grace_minutes: 15, status: TableResStatus::Confirmed }).unwrap();
        assert_eq!(rb.book(TableReservation { id: "R2".into(), table_id: "T1".into(), guest_name: "Vikram".into(), party_size: 2, start_unix: 11_800, turnover_minutes: 60, grace_minutes: 15, status: TableResStatus::Confirmed }), Err("TABLE_TURNOVER_CONFLICT"));
        assert_eq!(rb.sweep_no_shows(10_900), vec!["R1".to_owned()]);

        let mut btl = BarBottle { sku: "BR-01".into(), name: "House Malt".into(), bottle_ml: 750, stock_ml: 0, default_pour_ml: 30, reorder_ml: 1500 };
        assert_eq!(btl.receive_cases(1, 6).unwrap(), 4_500);
        assert_eq!(btl.pour(60).unwrap(), 4_440);
        assert_eq!(btl.full_and_partial_bottles(), (5, 690));

        // Cycle-safe transitive DAG: dish -> sauce -> cream -> sauce (cycle!)
        let mut dag = AllergenDag::default();
        dag.add_allergen("cream", "Dairy");
        dag.add_allergen("flour", "Gluten");
        dag.add_dependency("pasta", "sauce");
        dag.add_dependency("pasta", "flour");
        dag.add_dependency("sauce", "cream");
        dag.add_dependency("cream", "sauce"); // intentional cycle
        assert_eq!(dag.allergens_for("pasta"), vec!["dairy", "gluten"]);
    }

    #[test]
    fn seating_pin_and_email_otp_security_rules() {
        assert_eq!(SeatingPinGuard::issue("123456", 1_000, 2).unwrap_err(), "WEAK_SEATING_PIN_REJECTED");
        let mut pin = SeatingPinGuard::issue("749281", 1_000, 2).unwrap();
        for _ in 0..4 {
            assert_eq!(pin.verify("111111", 1_010), Err("INVALID_SEATING_PIN"));
        }
        assert_eq!(pin.verify("111111", 1_010), Err("SEATING_PIN_LOCKED_15M"));
        assert_eq!(pin.verify("749281", 1_050), Err("SEATING_PIN_LOCKED_15M"));

        let mut otp = EmailOtpChallenge::issue("guest@example.com", "839204", 1_000).unwrap();
        assert_eq!(otp.verify("000000", 1_010), Err("INVALID_OTP"));
        assert!(otp.verify("839204", 1_020).is_ok());
        assert_eq!(otp.verify("839204", 1_025), Err("OTP_ALREADY_USED"));
    }
}
