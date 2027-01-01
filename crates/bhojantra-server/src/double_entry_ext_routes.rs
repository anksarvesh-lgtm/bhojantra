//! Feature #47 Hardened Double-Entry Accounts & General Ledger
//! (dispatched ahead of `dispatch_utilities_ext`, `dispatch_accounts_franchise`, and `dispatch_finance`):
//! - Seeded Chart of Accounts (`GET/POST /v1/finance/accounts`, `PATCH /v1/finance/accounts/{code}`)
//!   with account types (`asset|liability|equity|income|expense`), normal balance, active flag,
//!   and optional `strict_coa: true` enforcement on manual posting.
//! - Hardened `POST /v1/finance/ledger`: outlet RBAC, calendar `YYYY-MM-DD` validation,
//!   single-sided non-zero line enforcement, inactive-CoA-code guard (`409 ACCOUNT_INACTIVE`),
//!   and `idempotency_key` replay protection (`200 OK` replay with original entry).
//! - Immutable entries (`PUT`/`PATCH`/`DELETE /v1/finance/ledger/{id}` -> `405 Method Not Allowed`),
//!   detail (`GET /v1/finance/ledger/{id}`), reversal (`POST /v1/finance/ledger/{id}/reverse`,
//!   swaps Dr/Cr with period-lock check & duplicate-reversal guard `409`),
//!   account running-balance ledger (`GET /v1/finance/accounts/{code}/ledger`),
//!   upgraded filtered `GET /v1/finance/ledger`, upgraded `GET /v1/finance/trial-balance`,
//!   `GET /v1/finance/balance-sheet`, and `GET /v1/finance/ledger/verify`.
//! - Persists CoA, idempotency keys & reversal links atomically to `bhojantra_double_entry_ext.json`
//!   (`tools.journal` persists atomically to `bhojantra_tools_db.json`; DDL mirror: migration 053).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param, JournalEntryRow, LedgerLineRow};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountHeadDef {
    pub code: String,
    pub name: String,
    pub account_type: String,   // asset | liability | equity | income | expense
    pub normal_balance: String, // debit | credit
    pub system: bool,
    pub active: bool,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReversalLink {
    pub original_id: String,
    pub reversal_id: String,
    pub reason: String,
    pub actor_id: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoubleEntryExtState {
    pub accounts: BTreeMap<String, AccountHeadDef>,
    pub idempotency: BTreeMap<String, String>, // key -> journal_id
    pub reversals_by_orig: BTreeMap<String, ReversalLink>,
    pub originals_by_rev: BTreeMap<String, String>,
}

impl Default for DoubleEntryExtState {
    fn default() -> Self {
        Self::seeded()
    }
}

impl DoubleEntryExtState {
    pub fn seeded() -> Self {
        let seed: &[(&str, &str, &str, &str)] = &[
            ("1000", "Cash & Bank Clearing", "asset", "debit"),
            ("1200", "Accounts Receivable", "asset", "debit"),
            ("1300", "Inventory Stock", "asset", "debit"),
            ("1500", "Fixed Assets", "asset", "debit"),
            ("1510", "Accumulated Depreciation", "asset", "credit"),
            ("2000", "Accounts Payable", "liability", "credit"),
            ("2100", "GST & Accrued Payables", "liability", "credit"),
            ("2200", "Payroll & TDS Payable", "liability", "credit"),
            ("3000", "Owner Equity", "equity", "credit"),
            ("4000", "POS Sales", "income", "credit"),
            ("4310", "Gain on Asset Disposal", "income", "credit"),
            ("5000", "Operating Expense", "expense", "debit"),
            ("5100", "Cost of Goods Sold", "expense", "debit"),
            ("5200", "Payroll & Wastage Expense", "expense", "debit"),
            ("5210", "Stock Shrinkage", "expense", "debit"),
            ("5300", "Depreciation Expense", "expense", "debit"),
            ("5310", "Loss on Asset Disposal", "expense", "debit"),
            ("5400", "Utilities Expense", "expense", "debit"),
        ];
        let mut accounts = BTreeMap::new();
        for &(code, name, atype, nbal) in seed {
            accounts.insert(
                code.to_owned(),
                AccountHeadDef {
                    code: code.to_owned(),
                    name: name.to_owned(),
                    account_type: atype.to_owned(),
                    normal_balance: nbal.to_owned(),
                    system: true,
                    active: true,
                    updated_unix: 0,
                },
            );
        }
        Self {
            accounts,
            idempotency: BTreeMap::new(),
            reversals_by_orig: BTreeMap::new(),
            originals_by_rev: BTreeMap::new(),
        }
    }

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

fn is_valid_iso_date(s: &str) -> bool {
    s.len() == 10 && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn extract_account_code(account_head: &str) -> Option<&str> {
    let tok = account_head.split_whitespace().next()?;
    if !tok.is_empty() && tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && tok.chars().any(|c| c.is_ascii_digit()) {
        Some(tok)
    } else {
        None
    }
}

fn classify_head<'a>(account_head: &str, coa: &'a BTreeMap<String, AccountHeadDef>) -> (&'static str, &'static str) {
    if let Some(code) = extract_account_code(account_head) {
        if let Some(def) = coa.get(code) {
            let t = match def.account_type.as_str() {
                "asset" => "asset",
                "liability" => "liability",
                "equity" => "equity",
                "income" => "income",
                "expense" => "expense",
                _ => "unclassified",
            };
            let n = if def.normal_balance == "credit" { "credit" } else { "debit" };
            return (t, n);
        }
        if let Some(first) = code.chars().next() {
            return match first {
                '1' => ("asset", "debit"),
                '2' => ("liability", "credit"),
                '3' => ("equity", "credit"),
                '4' => ("income", "credit"),
                '5' | '6' => ("expense", "debit"),
                _ => ("unclassified", "debit"),
            };
        }
    }
    ("unclassified", "debit")
}

fn normalize_account_type(raw: &str) -> Option<(&'static str, &'static str)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "asset" => Some(("asset", "debit")),
        "liability" => Some(("liability", "credit")),
        "equity" => Some(("equity", "credit")),
        "income" | "revenue" => Some(("income", "credit")),
        "expense" => Some(("expense", "debit")),
        _ => None,
    }
}

impl ServerState {
    pub(crate) fn dispatch_double_entry_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/finance/accounts") => return Some(self.de_list_accounts(req, now)),
            ("POST", "/v1/finance/accounts") => return Some(self.de_create_account(req, now)),
            ("GET", "/v1/finance/ledger") => return Some(self.de_list_ledger(req, now)),
            ("POST", "/v1/finance/ledger") => return Some(self.de_post_ledger(req, now)),
            ("GET", "/v1/finance/ledger/verify") => return Some(self.de_verify_ledger(req, now)),
            ("GET", "/v1/finance/trial-balance") => return Some(self.de_trial_balance(req, now)),
            ("GET", "/v1/finance/balance-sheet") => return Some(self.de_balance_sheet(req, now)),
            _ => {}
        }
        if let Some(rest) = p.strip_prefix("/v1/finance/accounts/") {
            if let Some(code) = rest.strip_suffix("/ledger") {
                if m == "GET" && !code.is_empty() {
                    return Some(self.de_account_ledger(req, code, now));
                }
            } else if !rest.is_empty() && !rest.contains('/') {
                return match m {
                    "PATCH" | "PUT" => Some(self.de_update_account(req, rest, now)),
                    _ => None,
                };
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/finance/ledger/") {
            if rest == "verify" {
                return None;
            }
            if let Some(id) = rest.strip_suffix("/reverse") {
                if m == "POST" && !id.is_empty() {
                    return Some(self.de_reverse_entry(req, id, now));
                }
            } else if !rest.is_empty() && !rest.contains('/') {
                return match m {
                    "GET" => Some(self.de_get_entry(req, rest, now)),
                    "PUT" | "PATCH" | "DELETE" => Some(
                        HttpResponse::json(
                            "405 Method Not Allowed",
                            json!({ "error": "JOURNAL_IMMUTABLE", "hint": "Use POST /v1/finance/ledger/{id}/reverse" }),
                        )
                        .with_header("Allow", "GET"),
                    ),
                    _ => None,
                };
            }
        }
        None
    }

    fn de_list_accounts(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let type_f = query_param(req, "type");
        let active_only = query_param(req, "active").is_some_and(|v| v == "true" || v == "1");
        let list: Vec<&AccountHeadDef> = self.double_entry_ext.accounts.values()
            .filter(|a| type_f.map_or(true, |t| a.account_type.eq_ignore_ascii_case(t)))
            .filter(|a| !active_only || a.active)
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "accounts": list }))
    }

    fn de_create_account(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let code = clean(v.get("code").and_then(Value::as_str).unwrap_or(""), 16);
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 80);
        if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') || name.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ACCOUNT_CODE_OR_NAME" }));
        }
        if self.double_entry_ext.accounts.contains_key(&code) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ACCOUNT_CODE_EXISTS" }));
        }
        let Some((atype, default_nbal)) = normalize_account_type(v.get("account_type").and_then(Value::as_str).unwrap_or("")) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ACCOUNT_TYPE" }));
        };
        let normal_balance = match v.get("normal_balance").and_then(Value::as_str) {
            Some(s) if s.eq_ignore_ascii_case("debit") => "debit",
            Some(s) if s.eq_ignore_ascii_case("credit") => "credit",
            _ => default_nbal,
        };
        let def = AccountHeadDef {
            code: code.clone(),
            name,
            account_type: atype.to_owned(),
            normal_balance: normal_balance.to_owned(),
            system: false,
            active: true,
            updated_unix: now,
        };
        self.double_entry_ext.accounts.insert(code.clone(), def.clone());
        self.log_audit(&sess.user_id, "finance.account_create", &code, "global", now, &def.name);
        HttpResponse::json("201 Created", json!({ "account": def }))
    }

    fn de_update_account(&mut self, req: &HttpRequest, code: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(acc) = self.double_entry_ext.accounts.get_mut(code) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACCOUNT_NOT_FOUND" }));
        };
        if let Some(n) = v.get("name").and_then(Value::as_str) {
            let trimmed = clean(n, 80);
            if !trimmed.is_empty() { acc.name = trimmed; }
        }
        if let Some(active) = v.get("active").and_then(Value::as_bool) {
            acc.active = active;
        }
        acc.updated_unix = now;
        let snap = acc.clone();
        self.log_audit(&sess.user_id, "finance.account_update", code, "global", now, &format!("active={}", snap.active));
        HttpResponse::json("200 OK", json!({ "account": snap }))
    }

    fn de_post_ledger(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let default_date = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string();
        let entry_date = clean(v.get("entry_date").and_then(Value::as_str).unwrap_or(&default_date), 16);
        if !is_valid_iso_date(&entry_date) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ENTRY_DATE" }));
        }

        // Idempotency key replay check
        let idem_key = v.get("idempotency_key").and_then(Value::as_str)
            .or_else(|| req.header("idempotency-key"))
            .map(|s| clean(s, 96))
            .filter(|s| !s.is_empty());
        if let Some(ref k) = idem_key {
            let scoped = format!("{outlet_id}:{k}");
            if let Some(existing_id) = self.double_entry_ext.idempotency.get(&scoped) {
                if let Some(entry) = self.tools.journal.iter().find(|j| &j.id == existing_id) {
                    return HttpResponse::json("200 OK", json!({ "entry": entry, "replayed": true }));
                }
            }
        }

        let strict_coa = v.get("strict_coa").and_then(Value::as_bool).unwrap_or(false);
        let mut lines: Vec<LedgerLineRow> = match v.get("lines").cloned().and_then(|x| serde_json::from_value(x).ok()) {
            Some(l) => l,
            None => Vec::new(),
        };
        if lines.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "JOURNAL_NEEDS_AT_LEAST_2_LINES" }));
        }
        for l in &mut lines {
            l.account_head = clean(&l.account_head, 80);
            if l.account_head.is_empty() {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "EMPTY_ACCOUNT_HEAD" }));
            }
            if l.debit_paise < 0 || l.credit_paise < 0 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNBALANCED_DOUBLE_ENTRY" }));
            }
            if (l.debit_paise > 0 && l.credit_paise > 0) || (l.debit_paise == 0 && l.credit_paise == 0) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "LINE_MUST_BE_SINGLE_SIDED" }));
            }
            match extract_account_code(&l.account_head) {
                Some(code) => {
                    if let Some(def) = self.double_entry_ext.accounts.get(code) {
                        if !def.active {
                            return HttpResponse::json("409 Conflict", json!({ "error": "ACCOUNT_INACTIVE", "code": code }));
                        }
                    } else if strict_coa {
                        return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNKNOWN_ACCOUNT_CODE", "code": code }));
                    }
                }
                None if strict_coa => {
                    return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ACCOUNT_CODE_REQUIRED" }));
                }
                None => {}
            }
        }

        let month_key = month_key_from_date(&entry_date);
        let entry = JournalEntryRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            month_key,
            entry_date,
            reference: clean(v.get("reference").and_then(Value::as_str).unwrap_or("MANUAL"), 64),
            memo: clean(v.get("memo").and_then(Value::as_str).unwrap_or(""), 240),
            lines,
            actor_id: sess.user_id.clone(),
            created_unix: now,
        };
        match self.tools.post_journal_entry(entry.clone()) {
            Ok(()) => {
                if let Some(k) = idem_key {
                    self.double_entry_ext.idempotency.insert(format!("{outlet_id}:{k}"), entry.id.clone());
                }
                self.log_audit(&sess.user_id, "finance.journal_post", &entry.id, &outlet_id, now, &entry.reference);
                HttpResponse::json("201 Created", json!({ "entry": entry }))
            }
            Err("PERIOD_LOCKED") => HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" })),
            Err(code) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
        }
    }

    fn de_list_ledger(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let mk = query_param(req, "month_key");
        let head = query_param(req, "account_head").map(|s| s.to_ascii_lowercase());
        let ref_f = query_param(req, "reference").map(|s| s.to_ascii_lowercase());
        let entries: Vec<Value> = self.tools.journal.iter()
            .filter(|j| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &j.outlet_id, &self.rbac_policy))
            .filter(|j| oid.map_or(true, |x| j.outlet_id == x))
            .filter(|j| from.map_or(true, |f| j.entry_date.as_str() >= f))
            .filter(|j| to.map_or(true, |t| j.entry_date.as_str() <= t))
            .filter(|j| mk.map_or(true, |m| j.month_key == m))
            .filter(|j| ref_f.as_ref().map_or(true, |r| j.reference.to_ascii_lowercase().contains(r)))
            .filter(|j| head.as_ref().map_or(true, |h| j.lines.iter().any(|l| l.account_head.to_ascii_lowercase().contains(h))))
            .map(|j| {
                let mut val = serde_json::to_value(j).unwrap_or(Value::Null);
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("reversed_by_id".into(), json!(self.double_entry_ext.reversals_by_orig.get(&j.id).map(|r| r.reversal_id.as_str())));
                    obj.insert("reverses_id".into(), json!(self.double_entry_ext.originals_by_rev.get(&j.id).map(String::as_str)));
                }
                val
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": entries.len(), "entries": entries }))
    }

    fn de_get_entry(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(j) = self.tools.journal.iter().find(|e| e.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "JOURNAL_ENTRY_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &j.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let total_dr: i64 = j.lines.iter().map(|l| l.debit_paise).sum();
        let total_cr: i64 = j.lines.iter().map(|l| l.credit_paise).sum();
        HttpResponse::json("200 OK", json!({
            "entry": j,
            "total_debit_paise": total_dr,
            "total_credit_paise": total_cr,
            "balanced": total_dr == total_cr,
            "reversed_by": self.double_entry_ext.reversals_by_orig.get(id),
            "reverses_id": self.double_entry_ext.originals_by_rev.get(id),
        }))
    }

    fn de_reverse_entry(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Some(orig) = self.tools.journal.iter().find(|e| e.id == id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "JOURNAL_ENTRY_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &orig.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if self.double_entry_ext.reversals_by_orig.contains_key(id) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_REVERSED" }));
        }
        if self.double_entry_ext.originals_by_rev.contains_key(id) {
            return HttpResponse::json("409 Conflict", json!({ "error": "CANNOT_REVERSE_REVERSAL" }));
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let reason = clean(body.get("reason").and_then(Value::as_str).unwrap_or(""), 200);
        if reason.len() < 4 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "REVERSAL_REASON_REQUIRED" }));
        }
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string();
        let rev_date = clean(body.get("entry_date").and_then(Value::as_str).unwrap_or(&today), 16);
        if !is_valid_iso_date(&rev_date) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ENTRY_DATE" }));
        }
        let rev_lines: Vec<LedgerLineRow> = orig.lines.iter().map(|l| LedgerLineRow {
            account_head: l.account_head.clone(),
            debit_paise: l.credit_paise,
            credit_paise: l.debit_paise,
        }).collect();
        let rev_entry = JournalEntryRow {
            id: new_uuid_v7(),
            outlet_id: orig.outlet_id.clone(),
            month_key: month_key_from_date(&rev_date),
            entry_date: rev_date,
            reference: format!("REV-{}", orig.reference),
            memo: format!("Reversal of {}: {reason}", orig.id),
            lines: rev_lines,
            actor_id: sess.user_id.clone(),
            created_unix: now,
        };
        if let Err(code) = self.tools.post_journal_entry(rev_entry.clone()) {
            return HttpResponse::json("409 Conflict", json!({ "error": code }));
        }
        let link = ReversalLink {
            original_id: orig.id.clone(),
            reversal_id: rev_entry.id.clone(),
            reason: reason.clone(),
            actor_id: sess.user_id.clone(),
            ts_unix: now,
        };
        self.double_entry_ext.originals_by_rev.insert(rev_entry.id.clone(), orig.id.clone());
        self.double_entry_ext.reversals_by_orig.insert(orig.id.clone(), link.clone());
        self.log_audit(&sess.user_id, "finance.journal_reverse", &orig.id, &orig.outlet_id, now, &reason);
        HttpResponse::json("201 Created", json!({ "reversal": rev_entry, "link": link }))
    }

    fn de_account_ledger(&self, req: &HttpRequest, code: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let code_lc = code.to_ascii_lowercase();
        let (_, nbal) = classify_head(code, &self.double_entry_ext.accounts);
        let mut opening_net_dr = 0i64;
        let mut running_dr = 0i64;
        let mut total_dr = 0i64;
        let mut total_cr = 0i64;
        let mut rows = Vec::new();
        let mut entries: Vec<&JournalEntryRow> = self.tools.journal.iter()
            .filter(|j| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &j.outlet_id, &self.rbac_policy))
            .filter(|j| oid.map_or(true, |x| j.outlet_id == x))
            .collect();
        entries.sort_by(|a, b| a.entry_date.cmp(&b.entry_date).then(a.created_unix.cmp(&b.created_unix)));

        for j in entries {
            for l in &j.lines {
                let matched = extract_account_code(&l.account_head).is_some_and(|c| c.eq_ignore_ascii_case(code))
                    || l.account_head.to_ascii_lowercase().starts_with(&code_lc);
                if !matched { continue; }
                if from.is_some_and(|f| j.entry_date.as_str() < f) {
                    opening_net_dr += l.debit_paise - l.credit_paise;
                    running_dr = opening_net_dr;
                    continue;
                }
                if to.is_some_and(|t| j.entry_date.as_str() > t) { continue; }
                total_dr += l.debit_paise;
                total_cr += l.credit_paise;
                running_dr += l.debit_paise - l.credit_paise;
                let norm_bal = if nbal == "credit" { -running_dr } else { running_dr };
                rows.push(json!({
                    "journal_id": j.id,
                    "outlet_id": j.outlet_id,
                    "entry_date": j.entry_date,
                    "reference": j.reference,
                    "account_head": l.account_head,
                    "debit_paise": l.debit_paise,
                    "credit_paise": l.credit_paise,
                    "running_balance_paise": norm_bal,
                }));
            }
        }
        let closing_net_dr = opening_net_dr + total_dr - total_cr;
        let opening_bal = if nbal == "credit" { -opening_net_dr } else { opening_net_dr };
        let closing_bal = if nbal == "credit" { -closing_net_dr } else { closing_net_dr };
        HttpResponse::json("200 OK", json!({
            "account_code": code,
            "normal_balance": nbal,
            "opening_balance_paise": opening_bal,
            "period_debit_paise": total_dr,
            "period_credit_paise": total_cr,
            "closing_balance_paise": closing_bal,
            "rows": rows,
        }))
    }

    fn de_trial_balance(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let from = query_param(req, "from");
        let to = query_param(req, "to").or_else(|| query_param(req, "as_of"));
        let mut heads: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for j in &self.tools.journal {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &j.outlet_id, &self.rbac_policy) { continue; }
            if oid.is_some_and(|x| j.outlet_id != x) { continue; }
            if from.is_some_and(|f| j.entry_date.as_str() < f) { continue; }
            if to.is_some_and(|t| j.entry_date.as_str() > t) { continue; }
            for l in &j.lines {
                let slot = heads.entry(l.account_head.clone()).or_insert((0, 0));
                slot.0 += l.debit_paise;
                slot.1 += l.credit_paise;
            }
        }
        let mut total_dr = 0i64;
        let mut total_cr = 0i64;
        let accounts: Vec<Value> = heads.into_iter().map(|(head, (dr, cr))| {
            total_dr += dr;
            total_cr += cr;
            let (atype, nbal) = classify_head(&head, &self.double_entry_ext.accounts);
            json!({
                "account_head": head,
                "account_type": atype,
                "normal_balance": nbal,
                "debit_paise": dr,
                "credit_paise": cr,
                "net_debit_paise": dr - cr,
            })
        }).collect();
        HttpResponse::json("200 OK", json!({
            "balanced": total_dr == total_cr,
            "total_debit_paise": total_dr,
            "total_credit_paise": total_cr,
            "difference_paise": total_dr - total_cr,
            "accounts": accounts,
        }))
    }

    fn de_balance_sheet(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let as_of = query_param(req, "as_of");
        let (mut assets, mut liabilities, mut equity, mut income, mut expenses) = (0i64, 0i64, 0i64, 0i64, 0i64);
        for j in &self.tools.journal {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &j.outlet_id, &self.rbac_policy) { continue; }
            if oid.is_some_and(|x| j.outlet_id != x) { continue; }
            if as_of.is_some_and(|t| j.entry_date.as_str() > t) { continue; }
            for l in &j.lines {
                let (atype, _) = classify_head(&l.account_head, &self.double_entry_ext.accounts);
                match atype {
                    "asset" => assets += l.debit_paise - l.credit_paise,
                    "liability" => liabilities += l.credit_paise - l.debit_paise,
                    "equity" => equity += l.credit_paise - l.debit_paise,
                    "income" => income += l.credit_paise - l.debit_paise,
                    "expense" => expenses += l.debit_paise - l.credit_paise,
                    _ => {}
                }
            }
        }
        let net_income = income - expenses;
        let total_liab_and_equity = liabilities + equity + net_income;
        HttpResponse::json("200 OK", json!({
            "assets_paise": assets,
            "liabilities_paise": liabilities,
            "equity_paise": equity,
            "current_period_net_income_paise": net_income,
            "total_liabilities_and_equity_paise": total_liab_and_equity,
            "balanced": assets == total_liab_and_equity,
        }))
    }

    fn de_verify_ledger(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let mut imbalanced = Vec::new();
        let mut global_dr = 0i128;
        let mut global_cr = 0i128;
        for j in &self.tools.journal {
            let dr: i128 = j.lines.iter().map(|l| i128::from(l.debit_paise)).sum();
            let cr: i128 = j.lines.iter().map(|l| i128::from(l.credit_paise)).sum();
            global_dr += dr;
            global_cr += cr;
            let bad_line = j.lines.iter().any(|l| l.debit_paise < 0 || l.credit_paise < 0);
            if j.lines.len() < 2 || dr <= 0 || dr != cr || bad_line {
                imbalanced.push(j.id.clone());
            }
        }
        let ok = imbalanced.is_empty() && global_dr == global_cr;
        HttpResponse::json("200 OK", json!({
            "ok": ok,
            "checked_entries": self.tools.journal.len(),
            "global_debit_paise": global_dr as i64,
            "global_credit_paise": global_cr as i64,
            "imbalanced_entries": imbalanced,
        }))
    }
}
