//! Features #53, #54 & #55 Hardened Cash Counter, Franchise/Royalty & E-Invoice/UPI Suite
//! (dispatched ahead of `dispatch_finance_ops_ext`, `dispatch_accounts_franchise`,
//! `dispatch_finance`, `dispatch_phase7`, and legacy cash handlers in `backends.rs`):
//! - #53 Cash counter entries with manager approval: strict `direction` (`in|out`),
//!   outlet RBAC, `PERIOD_LOCKED` check, blocks re-deciding (`409 ALREADY_DECIDED`),
//!   NoSelf enforcement (`403`), journal-first posting on approve, void reversal,
//!   and physical drawer reconciliation (`POST /v1/cash/reconcile`).
//! - #54 Franchise partners & royalty: management RBAC, GSTIN/email/dup validation,
//!   partner CRUD + delete guard, duplicate `(partner_id, month_key)` guard (`409`),
//!   active-partner check, strict monthly royalty invoicing with balanced receivable
//!   journal (`POST /v1/franchise/royalties/generate`), and `GET /v1/franchise/summary`.
//! - #55 E-invoice preview & UPI payment link: GSTIN/HSN/tax-rule validation (no IGST+CGST mix),
//!   NIC IRP-shaped JSON payload + `irn_sha256` + QR SVG, order-derived preview,
//!   strict NPCI VPA validation + RFC-3986 percent-encoding + optional QR SVG.
//! Persists extensions atomically to `bhojantra_cash_franchise_ext.json`
//! (DDL mirror: migration 057).

use crate::backends::{CashEntry, HttpRequest, HttpResponse, ServerState, CASH_CATEGORIES};
use crate::tools::{
    month_key_from_date, query_param, FranchisePartnerRow, JournalEntryRow, LedgerLineRow,
    RoyaltyRunRow,
};
use bhojantra_core::brand;
use bhojantra_core::ledger_math::{
    business_date_ist, new_uuid_v7, BillingState, DEFAULT_DAY_CUTOFF_MINUTES, MAX_CASH_AMOUNT_PAISE,
};
use bhojantra_core::qr::render_branded_qr_svg;
use bhojantra_core::rbac;
use bhojantra_core::revenue_phase7::build_irp_einvoice_preview;
use bhojantra_core::security::{compute_gst_paise, hex_encode, sha256};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CashEntryMeta {
    pub entry_id: u64,
    pub outlet_id: String,
    pub business_date: String,
    pub decision_note: String,
    pub journal_id: Option<String>,
    pub voided: bool,
    pub void_reason: String,
    pub reversal_journal_id: Option<String>,
    pub decided_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CashReconciliationRow {
    pub id: String,
    pub outlet_id: String,
    pub business_date: String,
    pub expected_paise: i64,
    pub counted_paise: i64,
    pub variance_paise: i64,
    pub notes: String,
    pub actor_id: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FranchisePartnerMeta {
    pub partner_id: String,
    pub gstin: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoyaltyRunMeta {
    pub run_id: String,
    pub partner_id: String,
    pub month_key: String,
    pub status: String, // "draft" | "invoiced"
    pub journal_id: Option<String>,
    pub strict_month_filtered: bool,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EinvoicePreviewLog {
    pub irn_sha256: String,
    pub invoice_no: String,
    pub supplier_gstin: String,
    pub total_paise: i64,
    pub actor_id: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CashFranchiseExtState {
    pub cash_meta: BTreeMap<u64, CashEntryMeta>,
    pub reconciliations: Vec<CashReconciliationRow>,
    pub partner_meta: BTreeMap<String, FranchisePartnerMeta>,
    pub royalty_meta: BTreeMap<String, RoyaltyRunMeta>,
    pub einvoice_previews: Vec<EinvoicePreviewLog>,
}

impl CashFranchiseExtState {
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

fn date_ist(ts_unix: u64) -> String {
    let dt = DateTime::<Utc>::from_timestamp(ts_unix as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string()
}

fn is_valid_month_key(mk: &str) -> bool {
    let b = mk.as_bytes();
    b.len() == 7
        && b[4] == b'-'
        && mk[0..4].parse::<u32>().is_ok_and(|y| (2000..=2100).contains(&y))
        && mk[5..7].parse::<u32>().is_ok_and(|m| (1..=12).contains(&m))
}

fn is_valid_gstin(raw: &str) -> bool {
    raw.len() == 15
        && raw.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && raw[0..2].bytes().all(|b| b.is_ascii_digit())
}

fn is_valid_hsn(raw: &str) -> bool {
    (4..=8).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_digit())
}

fn is_valid_vpa(raw: &str) -> bool {
    let Some((user, handle)) = raw.split_once('@') else { return false; };
    !user.is_empty()
        && !handle.is_empty()
        && !handle.contains('@')
        && user.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && handle.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

fn pct_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            let hex = b"0123456789ABCDEF";
            out.push(hex[(b >> 4) as usize] as char);
            out.push(hex[(b & 0x0F) as usize] as char);
        }
    }
    out
}

fn build_upi_uri_strict(vpa: &str, merchant: &str, amount_paise: i64, order_ref: &str, note: &str, mc: &str) -> String {
    let inr = format!("{}.{:02}", amount_paise / 100, amount_paise.abs() % 100);
    // Keep '@' literal in NPCI `pa=` parameter (vpa is already strict-validated)
    let mut uri = format!(
        "upi://pay?pa={vpa}&pn={}&tr={}&am={inr}&cu=INR",
        pct_encode(merchant),
        pct_encode(order_ref),
    );
    if !note.is_empty() {
        uri.push_str("&tn=");
        uri.push_str(&pct_encode(note));
    }
    if !mc.is_empty() {
        uri.push_str("&mc=");
        uri.push_str(&pct_encode(mc));
    }
    uri
}

impl ServerState {
    pub(crate) fn dispatch_cash_franchise_einvoice_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            // #53 Cash counter entries
            ("POST", "/v1/cash/entries") => return Some(self.cf_cash_create(req, now)),
            ("GET", "/v1/cash/entries") => return Some(self.cf_cash_list(req, now)),
            ("GET", "/v1/cash/summary") => return Some(self.cf_cash_summary(req, now)),
            ("POST", "/v1/cash/reconcile") => return Some(self.cf_cash_reconcile(req, now)),
            // #54 Franchise partners & royalties
            ("POST", "/v1/franchise/partners") => return Some(self.cf_partner_create(req, now)),
            ("POST", "/v1/franchise/royalties/run") => return Some(self.cf_royalty_run(req, now, false)),
            ("POST", "/v1/franchise/royalties/generate") => return Some(self.cf_royalty_run(req, now, true)),
            ("GET", "/v1/franchise/royalties") => return Some(self.cf_royalty_list(req, now)),
            ("GET", "/v1/franchise/summary") => return Some(self.cf_franchise_summary(req, now)),
            // #55 E-invoice preview & UPI payment link
            ("POST", "/v1/gst/irp-preview") => return Some(self.cf_irp_preview(req, now)),
            ("POST", "/v1/finance/upi-link") => return Some(self.cf_upi_link(req, now)),
            _ => {}
        }
        if let Some(rest) = p.strip_prefix("/v1/cash/entries/") {
            if let Some((id_s, action)) = rest.split_once('/') {
                if m == "POST" {
                    let Ok(id) = id_s.parse::<u64>() else {
                        return Some(HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_CASH_ENTRY_ID" })));
                    };
                    return match action {
                        "decide" => Some(self.cf_cash_decide(req, id, now)),
                        "void" => Some(self.cf_cash_void(req, id, now)),
                        _ => None,
                    };
                }
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/franchise/partners/") {
            if !rest.is_empty() && !rest.contains('/') {
                return match m {
                    "GET" => Some(self.cf_partner_get(req, rest, now)),
                    "PATCH" | "PUT" => Some(self.cf_partner_update(req, rest, now)),
                    "DELETE" => Some(self.cf_partner_delete(req, rest, now)),
                    _ => None,
                };
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/orders/") {
            if let Some(id) = rest.strip_suffix("/einvoice-preview") {
                if m == "GET" && !id.is_empty() {
                    return Some(self.cf_order_einvoice_preview(req, id, now));
                }
            } else if let Some(id) = rest.strip_suffix("/upi-link") {
                if m == "POST" && !id.is_empty() {
                    return Some(self.cf_order_upi_link(req, id, now));
                }
            }
        }
        None
    }

    // ── #53 Cash Counter Entries ─────────────────────────────────────────────

    fn cf_cash_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amount_paise = payload.get("amount_paise").and_then(Value::as_i64).unwrap_or(-1);
        if amount_paise <= 0 || amount_paise > MAX_CASH_AMOUNT_PAISE {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CASH_AMOUNT_OUT_OF_RANGE", "max_paise": MAX_CASH_AMOUNT_PAISE }));
        }
        let category = clean(payload.get("category").and_then(Value::as_str).unwrap_or(""), 32);
        if !CASH_CATEGORIES.contains(&category.as_str()) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_CASH_CATEGORY" }));
        }
        let direction = clean(payload.get("direction").and_then(Value::as_str).unwrap_or("in"), 8).to_ascii_lowercase();
        if direction != "in" && direction != "out" {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_CASH_DIRECTION" }));
        }
        let outlet_id = clean(payload.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let bdate = date_ist(now);
        if self.tools.is_period_locked(&outlet_id, &month_key_from_date(&bdate)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        let id = self.alloc_cash_id();
        let entry = CashEntry {
            id,
            outlet_id: outlet_id.clone(),
            category: category.clone(),
            amount_paise,
            direction,
            note: clean(payload.get("note").and_then(Value::as_str).unwrap_or(""), 240),
            requester_id: sess.user_id.clone(),
            status: "pending".to_owned(),
            approved_by: None,
            created_unix: now,
        };
        self.cash_entries.push(entry.clone());
        self.cash_franchise_ext.cash_meta.insert(id, CashEntryMeta {
            entry_id: id, outlet_id: outlet_id.clone(), business_date: bdate,
            decision_note: String::new(), journal_id: None, voided: false,
            void_reason: String::new(), reversal_journal_id: None, decided_unix: 0,
        });
        self.log_audit(&sess.user_id, "cash.create", &id.to_string(), &outlet_id, now, &category);
        HttpResponse::json("201 Created", json!({ "entry": entry }))
    }

    fn cf_cash_decide(&mut self, req: &HttpRequest, entry_id: u64, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let approve = payload.get("approve").and_then(Value::as_bool).unwrap_or(false);
        let note = clean(payload.get("note").and_then(Value::as_str).unwrap_or(""), 200);
        let Some(pos) = self.cash_entries.iter().position(|e| e.id == entry_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CASH_ENTRY_NOT_FOUND" }));
        };
        let snap_pre = self.cash_entries[pos].clone();
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &snap_pre.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if !rbac::can_approve_request(sess.role, &sess.user_id, &snap_pre.requester_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "NO_SELF_APPROVAL" }));
        }
        if snap_pre.status != "pending" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_DECIDED", "status": snap_pre.status }));
        }
        let bdate = date_ist(snap_pre.created_unix);
        let mk = month_key_from_date(&bdate);
        if self.tools.is_period_locked(&snap_pre.outlet_id, &mk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" }));
        }
        let want_journal = payload.get("post_journal").and_then(Value::as_bool).unwrap_or(true);
        let mut journal_id = None;
        if approve && want_journal {
            let jid = new_uuid_v7();
            let lines = if snap_pre.direction == "out" {
                vec![
                    LedgerLineRow { account_head: "5000 Operating Expense".into(), debit_paise: snap_pre.amount_paise, credit_paise: 0 },
                    LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: 0, credit_paise: snap_pre.amount_paise },
                ]
            } else if snap_pre.category == "opening_float" || snap_pre.category == "correction_in" {
                vec![
                    LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: snap_pre.amount_paise, credit_paise: 0 },
                    LedgerLineRow { account_head: "3000 Owner Equity".into(), debit_paise: 0, credit_paise: snap_pre.amount_paise },
                ]
            } else {
                vec![
                    LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: snap_pre.amount_paise, credit_paise: 0 },
                    LedgerLineRow { account_head: "4000 POS Sales".into(), debit_paise: 0, credit_paise: snap_pre.amount_paise },
                ]
            };
            if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                id: jid.clone(), outlet_id: snap_pre.outlet_id.clone(), month_key: mk,
                entry_date: bdate.clone(), reference: format!("CASH-{entry_id}"),
                memo: format!("Cash {} {}", snap_pre.direction, snap_pre.category),
                lines, actor_id: sess.user_id.clone(), created_unix: now,
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": code }));
            }
            journal_id = Some(jid);
        }
        let entry = &mut self.cash_entries[pos];
        entry.status = if approve { "approved" } else { "rejected" }.to_owned();
        entry.approved_by = Some(sess.user_id.clone());
        let snapshot = entry.clone();
        let meta = self.cash_franchise_ext.cash_meta.entry(entry_id).or_insert_with(|| CashEntryMeta {
            entry_id, outlet_id: snapshot.outlet_id.clone(), business_date: bdate,
            decision_note: String::new(), journal_id: None, voided: false,
            void_reason: String::new(), reversal_journal_id: None, decided_unix: 0,
        });
        meta.decision_note = note;
        meta.journal_id = journal_id.clone();
        meta.decided_unix = now;
        self.log_audit(&sess.user_id, "cash.decide", &entry_id.to_string(), &snapshot.outlet_id, now, &snapshot.status);
        HttpResponse::json("200 OK", json!({ "entry": snapshot, "journal_id": journal_id }))
    }

    fn cf_cash_void(&mut self, req: &HttpRequest, entry_id: u64, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let reason = clean(body.get("reason").and_then(Value::as_str).unwrap_or(""), 200);
        if reason.len() < 4 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "VOID_REASON_REQUIRED" }));
        }
        let Some(pos) = self.cash_entries.iter().position(|e| e.id == entry_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CASH_ENTRY_NOT_FOUND" }));
        };
        let snap = self.cash_entries[pos].clone();
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &snap.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if snap.status == "rejected" {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_VOIDED_OR_REJECTED" }));
        }
        let mut rev_jid = None;
        if let Some(orig_jid) = self.cash_franchise_ext.cash_meta.get(&entry_id).and_then(|m| m.journal_id.clone()) {
            if let Some(orig_j) = self.tools.journal.iter().find(|j| j.id == orig_jid).cloned() {
                let today = date_ist(now);
                let rid = new_uuid_v7();
                let rev_lines = orig_j.lines.iter().map(|l| LedgerLineRow {
                    account_head: l.account_head.clone(), debit_paise: l.credit_paise, credit_paise: l.debit_paise,
                }).collect();
                if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                    id: rid.clone(), outlet_id: snap.outlet_id.clone(), month_key: month_key_from_date(&today),
                    entry_date: today, reference: format!("REV-CASH-{entry_id}"),
                    memo: format!("Void cash entry #{entry_id}: {reason}"),
                    lines: rev_lines, actor_id: sess.user_id.clone(), created_unix: now,
                }) {
                    return HttpResponse::json("409 Conflict", json!({ "error": code }));
                }
                rev_jid = Some(rid);
            }
        }
        self.cash_entries[pos].status = "rejected".to_owned();
        if let Some(m) = self.cash_franchise_ext.cash_meta.get_mut(&entry_id) {
            m.voided = true;
            m.void_reason = reason.clone();
            m.reversal_journal_id = rev_jid.clone();
        }
        self.log_audit(&sess.user_id, "cash.void", &entry_id.to_string(), &snap.outlet_id, now, &reason);
        HttpResponse::json("200 OK", json!({ "voided": entry_id, "reversal_journal_id": rev_jid }))
    }

    fn cf_cash_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let st_f = query_param(req, "status");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let list: Vec<Value> = self.cash_entries.iter()
            .filter(|c| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &c.outlet_id, &self.rbac_policy))
            .filter(|c| oid.map_or(true, |x| c.outlet_id == x))
            .filter(|c| st_f.map_or(true, |s| c.status.eq_ignore_ascii_case(s)))
            .map(|c| {
                let mut val = serde_json::to_value(c).unwrap_or(Value::Null);
                if let (Some(obj), Some(m)) = (val.as_object_mut(), self.cash_franchise_ext.cash_meta.get(&c.id)) {
                    obj.insert("journal_id".into(), json!(m.journal_id));
                    obj.insert("decision_note".into(), json!(m.decision_note));
                    obj.insert("voided".into(), json!(m.voided));
                }
                val
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "entries": list }))
    }

    fn drawer_totals(&self, oid: Option<&str>, role: bhojantra_core::models::Role, assigned: &[String]) -> (i64, i64, i64, usize) {
        let (mut opening_float, mut cash_in, mut cash_out, mut pending) = (0i64, 0i64, 0i64, 0usize);
        for c in &self.cash_entries {
            if !rbac::can_access_outlet(role, assigned, &c.outlet_id, &self.rbac_policy) { continue; }
            if oid.is_some_and(|x| c.outlet_id != x) { continue; }
            if c.status == "pending" { pending += 1; continue; }
            if c.status == "rejected" { continue; }
            if c.category == "opening_float" && c.direction == "in" { opening_float += c.amount_paise; }
            else if c.direction == "in" { cash_in += c.amount_paise; }
            else if c.direction == "out" { cash_out += c.amount_paise; }
        }
        (opening_float, cash_in, cash_out, pending)
    }

    fn cf_cash_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let (opening_float, cash_in, cash_out, pending) = self.drawer_totals(oid, sess.role, &sess.assigned_outlets);
        HttpResponse::json("200 OK", json!({
            "opening_float_paise": opening_float,
            "cash_in_paise": cash_in,
            "cash_out_paise": cash_out,
            "expected_drawer_paise": opening_float + cash_in - cash_out,
            "pending_approvals": pending,
        }))
    }

    fn cf_cash_reconcile(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let counted = v.get("counted_paise").and_then(Value::as_i64).unwrap_or(-1);
        if counted < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COUNTED_AMOUNT" }));
        }
        let (opening_float, cash_in, cash_out, _) = self.drawer_totals(Some(&outlet_id), sess.role, &sess.assigned_outlets);
        let expected = opening_float + cash_in - cash_out;
        let rec = CashReconciliationRow {
            id: format!("CREC-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            business_date: date_ist(now),
            expected_paise: expected,
            counted_paise: counted,
            variance_paise: counted - expected,
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 200),
            actor_id: sess.user_id.clone(),
            ts_unix: now,
        };
        self.cash_franchise_ext.reconciliations.push(rec.clone());
        self.log_audit(&sess.user_id, "cash.reconcile", &rec.id, &outlet_id, now, &format!("var={}", rec.variance_paise));
        HttpResponse::json("201 Created", json!({ "reconciliation": rec }))
    }

    // ── #54 Franchise Partners & Royalties ───────────────────────────────────

    fn cf_partner_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let partner_name = clean(v.get("partner_name").and_then(Value::as_str).unwrap_or(""), 120);
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-north"), 48);
        let email = clean(v.get("email").and_then(Value::as_str).unwrap_or(""), 120);
        let gstin = clean(v.get("gstin").and_then(Value::as_str).unwrap_or(""), 16).to_ascii_uppercase();
        if partner_name.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PARTNER_NAME_REQUIRED" }));
        }
        if !email.is_empty() && !(email.contains('@') && email.contains('.')) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EMAIL" }));
        }
        if !gstin.is_empty() && !is_valid_gstin(&gstin) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GSTIN" }));
        }
        if self.tools.franchise_partners.values().any(|p| p.outlet_id == outlet_id && p.partner_name.eq_ignore_ascii_case(&partner_name)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_PARTNER" }));
        }
        let row = FranchisePartnerRow {
            id: new_uuid_v7(),
            partner_name,
            outlet_id: outlet_id.clone(),
            email,
            royalty_bps: v.get("royalty_bps").and_then(Value::as_i64).unwrap_or(600).clamp(0, 5_000),
            active: true,
        };
        self.tools.franchise_partners.insert(row.id.clone(), row.clone());
        self.cash_franchise_ext.partner_meta.insert(row.id.clone(), FranchisePartnerMeta {
            partner_id: row.id.clone(), gstin: gstin.clone(), updated_unix: now,
        });
        self.log_audit(&sess.user_id, "franchise.partner_create", &row.id, &outlet_id, now, &row.partner_name);
        HttpResponse::json("201 Created", json!({ "partner": row, "gstin": gstin }))
    }

    fn cf_partner_get(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(p) = self.tools.franchise_partners.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PARTNER_NOT_FOUND" }));
        };
        let runs: Vec<&RoyaltyRunRow> = self.tools.royalty_runs.iter().filter(|r| r.partner_id == id).collect();
        let gstin = self.cash_franchise_ext.partner_meta.get(id).map(|m| m.gstin.as_str()).unwrap_or("");
        HttpResponse::json("200 OK", json!({ "partner": p, "gstin": gstin, "royalty_runs": runs }))
    }

    fn cf_partner_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(p) = self.tools.franchise_partners.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PARTNER_NOT_FOUND" }));
        };
        if let Some(n) = v.get("partner_name").and_then(Value::as_str) {
            let trimmed = clean(n, 120);
            if !trimmed.is_empty() { p.partner_name = trimmed; }
        }
        if let Some(bps) = v.get("royalty_bps").and_then(Value::as_i64) { p.royalty_bps = bps.clamp(0, 5_000); }
        if let Some(active) = v.get("active").and_then(Value::as_bool) { p.active = active; }
        if let Some(gstin) = v.get("gstin").and_then(Value::as_str) {
            let g = clean(gstin, 16).to_ascii_uppercase();
            if !g.is_empty() && !is_valid_gstin(&g) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GSTIN" }));
            }
            self.cash_franchise_ext.partner_meta.insert(id.to_owned(), FranchisePartnerMeta {
                partner_id: id.to_owned(), gstin: g, updated_unix: now,
            });
        }
        let snap = p.clone();
        self.log_audit(&sess.user_id, "franchise.partner_update", id, &snap.outlet_id, now, &format!("active={}", snap.active));
        HttpResponse::json("200 OK", json!({ "partner": snap }))
    }

    fn cf_partner_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        if !self.tools.franchise_partners.contains_key(id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "PARTNER_NOT_FOUND" }));
        }
        if self.tools.royalty_runs.iter().any(|r| r.partner_id == id) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PARTNER_HAS_ROYALTY_HISTORY" }));
        }
        let removed = self.tools.franchise_partners.remove(id).unwrap();
        self.cash_franchise_ext.partner_meta.remove(id);
        self.log_audit(&sess.user_id, "franchise.partner_delete", id, &removed.outlet_id, now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn cf_royalty_run(&mut self, req: &HttpRequest, now: u64, strict_default: bool) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let pid = clean(v.get("partner_id").and_then(Value::as_str).unwrap_or(""), 64);
        let month_key = clean(v.get("month_key").and_then(Value::as_str).unwrap_or("2026-12"), 7);
        if !is_valid_month_key(&month_key) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MONTH_KEY" }));
        }
        let Some(p) = self.tools.franchise_partners.get(&pid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PARTNER_NOT_FOUND" }));
        };
        if !p.active {
            return HttpResponse::json("409 Conflict", json!({ "error": "PARTNER_INACTIVE" }));
        }
        if self.tools.royalty_runs.iter().any(|r| r.partner_id == p.id && r.month_key == month_key) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ROYALTY_ALREADY_RUN_FOR_MONTH", "month_key": month_key }));
        }
        let filter_by_month = v.get("filter_by_month").and_then(Value::as_bool).unwrap_or(strict_default);
        let gross: i64 = self.orders.values()
            .filter(|o| o.outlet_id == p.outlet_id && o.lifecycle.billing == BillingState::Paid)
            .filter(|o| !filter_by_month || o.business_date.starts_with(&month_key))
            .map(|o| o.pricing.taxable_paise)
            .sum();
        let royalty = ((i128::from(gross) * i128::from(p.royalty_bps)) / 10_000) as i64;
        let gst = compute_gst_paise(royalty, 1_800, false);
        let post_journal = v.get("post_journal").and_then(Value::as_bool).unwrap_or(strict_default);
        let mut journal_id = None;
        if post_journal && gst.grand_total_paise > 0 {
            let jid = new_uuid_v7();
            let entry_date = format!("{month_key}-28");
            if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                id: jid.clone(), outlet_id: p.outlet_id.clone(), month_key: month_key.clone(),
                entry_date, reference: format!("ROY-{month_key}"),
                memo: format!("Franchise royalty {}", p.partner_name),
                lines: vec![
                    LedgerLineRow { account_head: "1200 Accounts Receivable".into(), debit_paise: gst.grand_total_paise, credit_paise: 0 },
                    LedgerLineRow { account_head: "4200 Franchise Royalty Income".into(), debit_paise: 0, credit_paise: royalty },
                    LedgerLineRow { account_head: "2100 GST Payable".into(), debit_paise: 0, credit_paise: gst.total_tax_paise },
                ],
                actor_id: sess.user_id.clone(), created_unix: now,
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": code }));
            }
            journal_id = Some(jid);
        }
        let run = RoyaltyRunRow {
            id: new_uuid_v7(),
            partner_id: p.id.clone(),
            outlet_id: p.outlet_id.clone(),
            month_key: month_key.clone(),
            gross_sales_paise: gross,
            royalty_paise: royalty,
            gst_paise: gst.total_tax_paise,
            total_invoice_paise: gst.grand_total_paise,
        };
        self.tools.royalty_runs.push(run.clone());
        self.cash_franchise_ext.royalty_meta.insert(run.id.clone(), RoyaltyRunMeta {
            run_id: run.id.clone(), partner_id: p.id, month_key,
            status: if journal_id.is_some() { "invoiced" } else { "draft" }.to_owned(),
            journal_id: journal_id.clone(), strict_month_filtered: filter_by_month, created_unix: now,
        });
        self.log_audit(&sess.user_id, "franchise.royalty_run", &run.id, &p.outlet_id, now, &format!("total={}", run.total_invoice_paise));
        HttpResponse::json("201 Created", json!({ "royalty_run": run, "journal_id": journal_id, "strict_month_filtered": filter_by_month }))
    }

    fn cf_royalty_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let pid_f = query_param(req, "partner_id");
        let mk_f = query_param(req, "month_key");
        let mut total = 0i64;
        let rows: Vec<Value> = self.tools.royalty_runs.iter()
            .filter(|r| pid_f.map_or(true, |p| r.partner_id == p))
            .filter(|r| mk_f.map_or(true, |m| r.month_key == m))
            .map(|r| {
                total += r.total_invoice_paise;
                let mut val = serde_json::to_value(r).unwrap_or(Value::Null);
                if let (Some(obj), Some(m)) = (val.as_object_mut(), self.cash_franchise_ext.royalty_meta.get(&r.id)) {
                    obj.insert("status".into(), json!(m.status));
                    obj.insert("journal_id".into(), json!(m.journal_id));
                }
                val
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "total_invoiced_paise": total, "royalties": rows }))
    }

    fn cf_franchise_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let active_partners = self.tools.franchise_partners.values().filter(|p| p.active).count();
        let total_royalty: i64 = self.tools.royalty_runs.iter().map(|r| r.royalty_paise).sum();
        let total_gst: i64 = self.tools.royalty_runs.iter().map(|r| r.gst_paise).sum();
        let total_invoiced: i64 = self.tools.royalty_runs.iter().map(|r| r.total_invoice_paise).sum();
        HttpResponse::json("200 OK", json!({
            "partner_count": self.tools.franchise_partners.len(),
            "active_partners": active_partners,
            "run_count": self.tools.royalty_runs.len(),
            "total_royalty_paise": total_royalty,
            "total_gst_paise": total_gst,
            "total_invoiced_paise": total_invoiced,
        }))
    }

    // ── #55 E-Invoice Preview & Strict UPI Payment Link ──────────────────────

    fn build_validated_einvoice(
        &mut self,
        actor_id: &str,
        now: u64,
        supplier_gstin: &str,
        buyer_gstin: &str,
        invoice_no: &str,
        fy_code: &str,
        hsn_sac: &str,
        taxable_paise: i64,
        cgst_paise: i64,
        sgst_paise: i64,
        igst_paise: i64,
        include_qr: bool,
    ) -> HttpResponse {
        if !is_valid_gstin(supplier_gstin) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SUPPLIER_GSTIN" }));
        }
        if !buyer_gstin.is_empty() && !is_valid_gstin(buyer_gstin) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_BUYER_GSTIN" }));
        }
        if invoice_no.is_empty() || !is_valid_hsn(hsn_sac) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_INVOICE_OR_HSN" }));
        }
        if taxable_paise < 0 || cgst_paise < 0 || sgst_paise < 0 || igst_paise < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_TAX_OR_VALUE" }));
        }
        if igst_paise > 0 && (cgst_paise > 0 || sgst_paise > 0) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TAX_REGIME_MIX" }));
        }
        let core = build_irp_einvoice_preview(
            supplier_gstin, invoice_no, fy_code, hsn_sac, taxable_paise, cgst_paise, sgst_paise, igst_paise,
        );
        let total = taxable_paise + cgst_paise + sgst_paise + igst_paise;
        let qr_payload = format!(
            "IRP|{}|{}|{}|{}",
            core.supplier_gstin, core.invoice_no, &core.irn_sha256[..16], total
        );
        let qr_svg = if include_qr { render_branded_qr_svg(&qr_payload).ok() } else { None };
        let mut einv = serde_json::to_value(&core).unwrap_or(Value::Null);
        if let Some(obj) = einv.as_object_mut() {
            obj.insert("total_invoice_paise".into(), json!(total));
            obj.insert("buyer_gstin".into(), json!(buyer_gstin));
            obj.insert("signed_qr_payload".into(), json!(qr_payload));
            obj.insert("irp_payload".into(), json!({
                "Version": "1.1",
                "TranDtls": { "TaxSch": "GST", "SupTyp": if buyer_gstin.is_empty() { "B2C" } else { "B2B" } },
                "DocDtls": { "Typ": "INV", "No": invoice_no, "Fy": fy_code },
                "SellerDtls": { "Gstin": supplier_gstin },
                "BuyerDtls": { "Gstin": if buyer_gstin.is_empty() { "URP" } else { buyer_gstin } },
                "ValDtls": { "AssValPaise": taxable_paise, "CgstValPaise": cgst_paise, "SgstValPaise": sgst_paise, "IgstValPaise": igst_paise, "TotInvValPaise": total },
            }));
        }
        self.cash_franchise_ext.einvoice_previews.push(EinvoicePreviewLog {
            irn_sha256: core.irn_sha256.clone(),
            invoice_no: invoice_no.to_owned(),
            supplier_gstin: supplier_gstin.to_owned(),
            total_paise: total,
            actor_id: actor_id.to_owned(),
            ts_unix: now,
        });
        if self.cash_franchise_ext.einvoice_previews.len() > 200 {
            let drop_n = self.cash_franchise_ext.einvoice_previews.len() - 200;
            self.cash_franchise_ext.einvoice_previews.drain(0..drop_n);
        }
        HttpResponse::json("200 OK", json!({ "einvoice": einv, "qr_svg": qr_svg }))
    }

    fn cf_irp_preview(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let sg = clean(v.get("supplier_gstin").and_then(Value::as_str).unwrap_or(""), 16).to_ascii_uppercase();
        let bg = clean(v.get("buyer_gstin").and_then(Value::as_str).unwrap_or(""), 16).to_ascii_uppercase();
        let inv = clean(v.get("invoice_no").and_then(Value::as_str).unwrap_or(""), 32);
        let fy = clean(v.get("fy_code").and_then(Value::as_str).unwrap_or("2627"), 8);
        let hsn = clean(v.get("hsn_sac").and_then(Value::as_str).unwrap_or("996331"), 12);
        let include_qr = v.get("include_qr").and_then(Value::as_bool).unwrap_or(false);
        self.build_validated_einvoice(
            &sess.user_id, now, &sg, &bg, &inv, &fy, &hsn,
            v.get("taxable_paise").and_then(Value::as_i64).unwrap_or(-1),
            v.get("cgst_paise").and_then(Value::as_i64).unwrap_or(0),
            v.get("sgst_paise").and_then(Value::as_i64).unwrap_or(0),
            v.get("igst_paise").and_then(Value::as_i64).unwrap_or(0),
            include_qr,
        )
    }

    fn cf_order_einvoice_preview(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(o) = self.orders.get(order_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let sg = query_param(req, "supplier_gstin").map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| "09AAACA1234A1Z5".to_owned());
        let inv = o.invoice_no.clone().unwrap_or_else(|| o.id.clone());
        let cgst = o.pricing.total_tax_paise / 2;
        let sgst = o.pricing.total_tax_paise - cgst;
        self.build_validated_einvoice(
            &sess.user_id, now, &sg, "", &inv, "2627", "996331",
            o.pricing.taxable_paise, cgst, sgst, 0, false,
        )
    }

    fn cf_upi_link(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let vpa = clean(v.get("vpa").and_then(Value::as_str).unwrap_or("pay@bhojantra"), 80);
        let merchant = clean(v.get("merchant").and_then(Value::as_str).unwrap_or(brand::APP_NAME), 60);
        let amount_paise = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        let order_ref = clean(v.get("order_ref").and_then(Value::as_str).unwrap_or("ORD"), 35);
        let note = clean(v.get("note").and_then(Value::as_str).unwrap_or(""), 80);
        let mc = clean(v.get("mc").and_then(Value::as_str).unwrap_or(""), 8);
        if amount_paise <= 0 || !is_valid_vpa(&vpa) || order_ref.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_UPI_PARAMS" }));
        }
        let uri = build_upi_uri_strict(&vpa, &merchant, amount_paise, &order_ref, &note, &mc);
        let include_qr = v.get("include_qr").and_then(Value::as_bool).unwrap_or(false);
        let qr_svg = if include_qr { render_branded_qr_svg(&uri).ok() } else { None };
        let exceeds_npci_limit = amount_paise > 10_000_000;
        HttpResponse::json("200 OK", json!({
            "upi_uri": uri,
            "vpa": vpa,
            "merchant": merchant,
            "amount_paise": amount_paise,
            "order_ref": order_ref,
            "exceeds_standard_upi_limit": exceeds_npci_limit,
            "uri_sha256": hex_encode(&sha256(uri.as_bytes())),
            "qr_svg": qr_svg,
        }))
    }

    fn cf_order_upi_link(&self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(o) = self.orders.get(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let vpa = clean(body.get("vpa").and_then(Value::as_str).unwrap_or("pay@bhojantra"), 80);
        if !is_valid_vpa(&vpa) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_UPI_PARAMS" }));
        }
        let ref_id = o.invoice_no.as_deref().unwrap_or(&o.id);
        let uri = build_upi_uri_strict(&vpa, brand::APP_NAME, o.pricing.grand_total_paise, ref_id, "Pay at outlet", "");
        let include_qr = body.get("include_qr").and_then(Value::as_bool).unwrap_or(false);
        let qr_svg = if include_qr { render_branded_qr_svg(&uri).ok() } else { None };
        HttpResponse::json("200 OK", json!({
            "order_id": o.id,
            "upi_uri": uri,
            "amount_paise": o.pricing.grand_total_paise,
            "pay_at_outlet_only": true,
            "qr_svg": qr_svg,
        }))
    }
}
