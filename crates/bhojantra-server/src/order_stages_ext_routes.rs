//! Feature #22 Hardened Order Stages: Accept, Kitchen Ticket (KOT) & Bill
//! (dispatched ahead of `handle_order_lifecycle` in `backends.rs`):
//! - Fixes `PATCH /v1/orders/{id}/lifecycle`: rejects missing/invalid stage enums (`422`),
//!   blocks forward transitions on `Voided`/`Cancelled`/`Rejected` orders (`409`), enforces
//!   CAS `expected_version` (`409`), and records descriptive audit transitions.
//! - Dedicated stage action routes:
//!   - `POST /v1/orders/{id}/accept` (with optional `auto_fire_kot`)
//!   - `POST /v1/orders/{id}/reject` (requires reason >= 3; honors manager override)
//!   - `POST /v1/orders/{id}/fire-kot` (sequential KOT number, diff vs previous snapshot, reprint flag)
//!   - `POST /v1/orders/{id}/issue-bill` (`Unpaid -> BillIssued`, provisional bill summary)
//!   - `GET  /v1/orders/{id}/stages` (3-lane status, timestamps, KOT tickets & allowed actions)
//!   - `GET  /v1/orders/stages/board` (grouped queue across all 7 operational lanes)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ledger_math::{AcceptanceState, BillingState, KotState, LifecycleError};
use bhojantra_core::models::Role;
use bhojantra_core::ops_phase3::{diff_kot_lines, KotLineSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OrderStageMeta {
    pub accepted_unix: Option<u64>,
    pub rejected_unix: Option<u64>,
    pub reject_reason: Option<String>,
    pub kot_number: Option<String>,
    pub kot_sent_unix: Option<u64>,
    pub kot_print_count: u32,
    pub bill_issued_unix: Option<u64>,
    pub paid_unix: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OrderStagesExtState {
    pub kot_serial_by_outlet: BTreeMap<String, u64>,
    pub meta: BTreeMap<String, OrderStageMeta>,
}

impl OrderStagesExtState {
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

    fn next_kot_no(&mut self, outlet_id: &str, outlet_code: &str) -> String {
        let seq = self.kot_serial_by_outlet.entry(outlet_id.to_owned()).or_insert(0);
        *seq += 1;
        let clean: String = outlet_code.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_uppercase();
        format!("KOT-{clean}-{seq:04}")
    }
}

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars().filter(|c| !c.is_control() || *c == ' ').take(max_chars).collect::<String>().trim().to_owned()
}

fn is_terminal_closed(acc: AcceptanceState, bill: BillingState) -> bool {
    matches!(acc, AcceptanceState::Rejected | AcceptanceState::Cancelled) || bill == BillingState::Voided
}

fn allowed_next_actions(acc: AcceptanceState, kot: KotState, bill: BillingState) -> Vec<&'static str> {
    if is_terminal_closed(acc, bill) {
        return Vec::new();
    }
    let mut actions = Vec::new();
    if acc == AcceptanceState::Pending {
        actions.push("accept");
        actions.push("reject");
    }
    if acc == AcceptanceState::Accepted && kot == KotState::NotSent {
        actions.push("fire-kot");
    } else if acc == AcceptanceState::Accepted && kot != KotState::NotSent {
        actions.push("reprint-kot");
    }
    if kot == KotState::Sent { actions.push("preparing"); }
    if kot == KotState::Preparing { actions.push("ready"); }
    if kot == KotState::Ready { actions.push("served"); }
    if bill == BillingState::Unpaid { actions.push("issue-bill"); }
    if matches!(bill, BillingState::Unpaid | BillingState::BillIssued) {
        actions.push("settle");
        actions.push("void");
    }
    actions
}

impl ServerState {
    pub(crate) fn dispatch_order_stages_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        if m == "GET" && p == "/v1/orders/stages/board" {
            return Some(self.ose_board(req, now));
        }
        let rest = p.strip_prefix("/v1/orders/")?;
        if let Some(id) = rest.strip_suffix("/lifecycle") {
            if m == "PATCH" && !id.is_empty() { return Some(self.ose_patch_lifecycle(req, id, now)); }
        } else if let Some(id) = rest.strip_suffix("/accept") {
            if m == "POST" && !id.is_empty() { return Some(self.ose_accept(req, id, now)); }
        } else if let Some(id) = rest.strip_suffix("/reject") {
            if m == "POST" && !id.is_empty() { return Some(self.ose_reject(req, id, now)); }
        } else if let Some(id) = rest.strip_suffix("/fire-kot") {
            if m == "POST" && !id.is_empty() { return Some(self.ose_fire_kot(req, id, now)); }
        } else if let Some(id) = rest.strip_suffix("/issue-bill") {
            if m == "POST" && !id.is_empty() { return Some(self.ose_issue_bill(req, id, now)); }
        } else if let Some(id) = rest.strip_suffix("/stages") {
            if m == "GET" && !id.is_empty() { return Some(self.ose_get_stages(req, id, now)); }
        }
        None
    }

    fn order_kot_lines(&self, order_id: &str) -> Vec<KotLineSnapshot> {
        let Some(o) = self.orders.get(order_id) else { return Vec::new(); };
        o.items.iter().enumerate().map(|(idx, it)| KotLineSnapshot {
            item_id: format!("line-{idx}-{}", it.item_name.to_ascii_lowercase().replace(' ', "-")),
            name: it.item_name.clone(),
            station: it.station.clone(),
            qty: it.qty as i32,
            notes: it.notes.clone(),
        }).collect()
    }

    fn ose_patch_lifecycle(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(expected_version) = v.get("expected_version").and_then(Value::as_u64) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "EXPECTED_VERSION_REQUIRED" }));
        };
        let has_acc = v.get("acceptance").is_some();
        let has_kot = v.get("kot").is_some();
        let has_bill = v.get("billing").is_some();
        if !has_acc && !has_kot && !has_bill {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "STAGE_FIELD_REQUIRED" }));
        }
        let Some((cur_acc, cur_kot, cur_bill, oid)) = self.orders.get(order_id).map(|o| (o.lifecycle.acceptance, o.lifecycle.kot, o.lifecycle.billing, o.outlet_id.clone())) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if is_terminal_closed(cur_acc, cur_bill) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_CLOSED_TERMINAL" }));
        }

        let mgr_override = matches!(sess.role, Role::Founder | Role::Owner | Role::Admin | Role::Manager);
        let detail: String;
        let res: Result<(), LifecycleError>;
        if let Some(av) = v.get("acceptance").cloned() {
            let Ok(next) = serde_json::from_value::<AcceptanceState>(av) else {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ACCEPTANCE_STATE" }));
            };
            detail = format!("acceptance:{cur_acc:?}->{next:?}");
            let o = self.orders.get_mut(order_id).expect("checked");
            res = o.lifecycle.transition_acceptance(expected_version, next, mgr_override);
            if res.is_ok() {
                let m = self.order_stages_ext.meta.entry(order_id.to_owned()).or_default();
                if next == AcceptanceState::Accepted { m.accepted_unix = Some(now); }
                if next == AcceptanceState::Rejected { m.rejected_unix = Some(now); }
            }
        } else if let Some(kv) = v.get("kot").cloned() {
            let Ok(next) = serde_json::from_value::<KotState>(kv) else {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_KOT_STATE" }));
            };
            if cur_acc != AcceptanceState::Accepted {
                return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_NOT_ACCEPTED" }));
            }
            detail = format!("kot:{cur_kot:?}->{next:?}");
            let o = self.orders.get_mut(order_id).expect("checked");
            res = o.lifecycle.transition_kot(expected_version, next);
            if res.is_ok() && matches!(next, KotState::Sent | KotState::ReprintRequested) {
                let m = self.order_stages_ext.meta.entry(order_id.to_owned()).or_default();
                if m.kot_sent_unix.is_none() { m.kot_sent_unix = Some(now); }
                m.kot_print_count = m.kot_print_count.saturating_add(1);
            }
        } else {
            let bv = v.get("billing").cloned().expect("checked");
            let Ok(next) = serde_json::from_value::<BillingState>(bv) else {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_BILLING_STATE" }));
            };
            detail = format!("billing:{cur_bill:?}->{next:?}");
            let o = self.orders.get_mut(order_id).expect("checked");
            res = o.lifecycle.transition_billing(expected_version, next);
            if res.is_ok() {
                let m = self.order_stages_ext.meta.entry(order_id.to_owned()).or_default();
                if next == BillingState::BillIssued { m.bill_issued_unix = Some(now); }
                if next == BillingState::Paid { m.paid_unix = Some(now); }
            }
        }
        match res {
            Ok(()) => {
                let snap = self.orders[order_id].clone();
                self.log_audit(&sess.user_id, "order.lifecycle", order_id, &oid, now, &detail);
                HttpResponse::json("200 OK", json!({ "transition": detail, "order": snap }))
            }
            Err(LifecycleError::VersionConflict { expected, actual }) => HttpResponse::json("409 Conflict", json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual })),
            Err(LifecycleError::CancelBlockedAfterStart) => HttpResponse::json("409 Conflict", json!({ "error": "CANCEL_BLOCKED_AFTER_START" })),
            Err(LifecycleError::BillRequiresPaidOrIssued) => HttpResponse::json("409 Conflict", json!({ "error": "BILL_REQUIRES_PAID" })),
        }
    }

    fn ose_accept(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let auto_fire_kot = v.get("auto_fire_kot").and_then(Value::as_bool).unwrap_or(false);
        let Some((cur_acc, cur_bill, cur_ver, oid, ocode)) = self.orders.get(order_id).map(|o| {
            (o.lifecycle.acceptance, o.lifecycle.billing, o.lifecycle.version, o.outlet_id.clone(), o.outlet_code.clone())
        }) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if is_terminal_closed(cur_acc, cur_bill) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_CLOSED_TERMINAL" }));
        }
        let exp = v.get("expected_version").and_then(Value::as_u64).unwrap_or(cur_ver);
        let o = self.orders.get_mut(order_id).expect("checked");
        if let Err(LifecycleError::VersionConflict { expected, actual }) = o.lifecycle.transition_acceptance(exp, AcceptanceState::Accepted, false) {
            return HttpResponse::json("409 Conflict", json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual }));
        }
        let m = self.order_stages_ext.meta.entry(order_id.to_owned()).or_default();
        m.accepted_unix = Some(now);
        let mut kot_no = None;
        if auto_fire_kot {
            let new_ver = self.orders[order_id].lifecycle.version;
            let _ = self.orders.get_mut(order_id).expect("checked").lifecycle.transition_kot(new_ver, KotState::Sent);
            let kn = self.order_stages_ext.next_kot_no(&oid, &ocode);
            let lines = self.order_kot_lines(order_id);
            self.phase3.kot_snapshots.insert(order_id.to_owned(), lines);
            let m2 = self.order_stages_ext.meta.entry(order_id.to_owned()).or_default();
            m2.kot_number = Some(kn.clone());
            m2.kot_sent_unix = Some(now);
            m2.kot_print_count = m2.kot_print_count.saturating_add(1);
            kot_no = Some(kn);
        }
        self.log_audit(&sess.user_id, "order.accept", order_id, &oid, now, if auto_fire_kot { "accepted+kot" } else { "accepted" });
        HttpResponse::json("200 OK", json!({ "order": self.orders[order_id], "kot_number": kot_no }))
    }

    fn ose_reject(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or(""), 200);
        if reason.len() < 3 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "REJECTION_REASON_REQUIRED" }));
        }
        let Some((cur_bill, cur_ver, oid)) = self.orders.get(order_id).map(|o| (o.lifecycle.billing, o.lifecycle.version, o.outlet_id.clone())) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if cur_bill == BillingState::Paid {
            return HttpResponse::json("409 Conflict", json!({ "error": "CANNOT_REJECT_PAID_ORDER" }));
        }
        let exp = v.get("expected_version").and_then(Value::as_u64).unwrap_or(cur_ver);
        let mgr_override = matches!(sess.role, Role::Founder | Role::Owner | Role::Admin | Role::Manager);
        let o = self.orders.get_mut(order_id).expect("checked");
        match o.lifecycle.transition_acceptance(exp, AcceptanceState::Rejected, mgr_override) {
            Ok(()) => {
                o.void_reason = Some(reason.clone());
                let m = self.order_stages_ext.meta.entry(order_id.to_owned()).or_default();
                m.rejected_unix = Some(now);
                m.reject_reason = Some(reason.clone());
                self.log_audit(&sess.user_id, "order.reject", order_id, &oid, now, &reason);
                HttpResponse::json("200 OK", json!({ "order": self.orders[order_id], "reason": reason }))
            }
            Err(LifecycleError::VersionConflict { expected, actual }) => HttpResponse::json("409 Conflict", json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual })),
            Err(LifecycleError::CancelBlockedAfterStart) => HttpResponse::json("409 Conflict", json!({ "error": "CANCEL_BLOCKED_AFTER_START" })),
            Err(_) => HttpResponse::json("409 Conflict", json!({ "error": "REJECT_BLOCKED" })),
        }
    }

    fn ose_fire_kot(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let reprint = v.get("reprint").and_then(Value::as_bool).unwrap_or(false);
        let Some((cur_acc, cur_kot, cur_bill, cur_ver, oid, ocode)) = self.orders.get(order_id).map(|o| {
            (o.lifecycle.acceptance, o.lifecycle.kot, o.lifecycle.billing, o.lifecycle.version, o.outlet_id.clone(), o.outlet_code.clone())
        }) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if is_terminal_closed(cur_acc, cur_bill) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_CLOSED_TERMINAL" }));
        }
        if cur_acc != AcceptanceState::Accepted {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_NOT_ACCEPTED" }));
        }
        let exp = v.get("expected_version").and_then(Value::as_u64).unwrap_or(cur_ver);
        let is_reprint = reprint || cur_kot != KotState::NotSent;
        let next_kot = if is_reprint { KotState::ReprintRequested } else { KotState::Sent };
        let prev_lines = self.phase3.kot_snapshots.get(order_id).cloned().unwrap_or_default();
        let curr_lines = self.order_kot_lines(order_id);
        let diff = diff_kot_lines(&prev_lines, &curr_lines);

        let o = self.orders.get_mut(order_id).expect("checked");
        if let Err(LifecycleError::VersionConflict { expected, actual }) = o.lifecycle.transition_kot(exp, next_kot) {
            return HttpResponse::json("409 Conflict", json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual }));
        }
        self.phase3.kot_snapshots.insert(order_id.to_owned(), curr_lines);
        let kot_no = self.order_stages_ext.meta.get(order_id).and_then(|m| m.kot_number.clone())
            .unwrap_or_else(|| self.order_stages_ext.next_kot_no(&oid, &ocode));
        let m = self.order_stages_ext.meta.entry(order_id.to_owned()).or_default();
        m.kot_number = Some(kot_no.clone());
        if m.kot_sent_unix.is_none() { m.kot_sent_unix = Some(now); }
        m.kot_print_count = m.kot_print_count.saturating_add(1);
        let print_count = m.kot_print_count;
        self.log_audit(&sess.user_id, if is_reprint { "order.kot_reprint" } else { "order.kot_fire" }, order_id, &oid, now, &format!("{kot_no}#copy={print_count}"));
        HttpResponse::json(
            "200 OK",
            json!({
                "kot_number": kot_no,
                "duplicate": is_reprint,
                "print_count": print_count,
                "diff": diff,
                "order": self.orders[order_id],
            }),
        )
    }

    fn ose_issue_bill(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let Some((cur_acc, cur_bill, cur_ver, oid, grand)) = self.orders.get(order_id).map(|o| {
            (o.lifecycle.acceptance, o.lifecycle.billing, o.lifecycle.version, o.outlet_id.clone(), o.pricing.grand_total_paise)
        }) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if is_terminal_closed(cur_acc, cur_bill) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_CLOSED_TERMINAL" }));
        }
        if cur_bill == BillingState::Paid {
            return HttpResponse::json("409 Conflict", json!({ "error": "ORDER_ALREADY_PAID" }));
        }
        let exp = v.get("expected_version").and_then(Value::as_u64).unwrap_or(cur_ver);
        let o = self.orders.get_mut(order_id).expect("checked");
        if let Err(LifecycleError::VersionConflict { expected, actual }) = o.lifecycle.transition_billing(exp, BillingState::BillIssued) {
            return HttpResponse::json("409 Conflict", json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual }));
        }
        let m = self.order_stages_ext.meta.entry(order_id.to_owned()).or_default();
        m.bill_issued_unix = Some(now);
        self.log_audit(&sess.user_id, "order.issue_bill", order_id, &oid, now, &format!("payable_paise={grand}"));
        HttpResponse::json(
            "200 OK",
            json!({
                "bill_issued": true,
                "provisional": true,
                "payable_paise": grand,
                "order": self.orders[order_id],
            }),
        )
    }

    fn ose_get_stages(&self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(o) = self.orders.get(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        let meta = self.order_stages_ext.meta.get(order_id).cloned().unwrap_or_default();
        let next = allowed_next_actions(o.lifecycle.acceptance, o.lifecycle.kot, o.lifecycle.billing);
        let events: Vec<Value> = self.audit_logs.iter()
            .filter(|a| a.target == order_id)
            .map(|a| json!({ "action": a.action, "actor_id": a.actor_id, "detail": a.detail, "timestamp_unix": a.timestamp_unix }))
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "order_id": order_id,
                "invoice_no": o.invoice_no,
                "lifecycle": o.lifecycle,
                "meta": meta,
                "allowed_next_actions": next,
                "events": events,
            }),
        )
    }

    fn ose_board(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let (mut awaiting_accept, mut awaiting_kot, mut in_kitchen, mut ready_to_bill, mut bill_issued, mut paid, mut closed) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for o in self.orders.values() {
            if oid.is_some_and(|x| o.outlet_id != x) { continue; }
            let kot_no = self.order_stages_ext.meta.get(&o.id).and_then(|m| m.kot_number.clone());
            let card = json!({ "id": o.id, "outlet_id": o.outlet_id, "invoice_no": o.invoice_no, "kot_number": kot_no, "version": o.lifecycle.version, "grand_total_paise": o.pricing.grand_total_paise });
            if is_terminal_closed(o.lifecycle.acceptance, o.lifecycle.billing) { closed.push(card); }
            else if o.lifecycle.billing == BillingState::Paid { paid.push(card); }
            else if o.lifecycle.billing == BillingState::BillIssued { bill_issued.push(card); }
            else if o.lifecycle.acceptance == AcceptanceState::Pending { awaiting_accept.push(card); }
            else if o.lifecycle.kot == KotState::NotSent { awaiting_kot.push(card); }
            else if matches!(o.lifecycle.kot, KotState::Ready | KotState::Served) { ready_to_bill.push(card); }
            else { in_kitchen.push(card); }
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "awaiting_accept": awaiting_accept,
                "awaiting_kot": awaiting_kot,
                "in_kitchen": in_kitchen,
                "ready_to_bill": ready_to_bill,
                "bill_issued": bill_issued,
                "paid": paid,
                "closed_rejected": closed,
            }),
        )
    }
}
