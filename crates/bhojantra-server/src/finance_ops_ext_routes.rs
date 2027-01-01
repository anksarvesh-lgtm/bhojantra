//! Features #50, #51 & #52 Hardened Finance Operations Suite
//! (dispatched ahead of `dispatch_pnl_ext`, `dispatch_accounts_franchise`, `dispatch_finance`, and `dispatch_phase4`):
//! Rules aligned with standard accounting workflows (budget variance with alert levels,
//! persistent bank reconciliation with manual match/unmatch & summary gap, and AP/AR
//! aging buckets 0–30 / 31–60 / 61–90 / 90+ with double-entry settlement journals).
//! - #50 Budget vs Actual: hardened `POST /v1/finance/budgets`, `DELETE /v1/finance/budgets/{id}`,
//!   `POST /v1/finance/budgets/annual-distribute`, upgraded `GET /v1/finance/budgets/variance`
//!   (fixes month-key leak on cash entries; adds utilities/payroll actuals & alert levels).
//! - #51 Dept Costs & Bank Matching: upgraded `GET /v1/finance/department-costs` (RBAC, dates,
//!   payroll & share bps); persistent `POST /v1/finance/bank/import`,
//!   `GET /v1/finance/bank/transactions`, `POST /v1/finance/bank/reconcile/auto`,
//!   `POST /v1/finance/bank/transactions/{id}/match`, `POST /v1/finance/bank/transactions/{id}/unmatch`,
//!   and `GET /v1/finance/bank/statement-summary`.
//! - #52 AP/AR Party Invoices: hardened `POST/GET /v1/finance/party-invoices`, journal-first
//!   `POST /v1/finance/party-invoices/{id}/pay`, `GET /v1/finance/party-invoices/aging`,
//!   and upgraded `GET /v1/finance/party-invoices/overdue`.
//! Persists atomically to `bhojantra_finance_ops_ext.json` (DDL mirror: migration 056).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{
    month_key_from_date, query_param, BudgetRow, JournalEntryRow, LedgerLineRow, PartyInvoiceRow,
};
use bhojantra_core::erp_phase4::{
    distribute_annual_budget, reconcile_bank_statement, BankTxnLine, BookEntryLine,
};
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
pub struct BudgetPolicyMeta {
    pub action_on_exceed: String, // "warn" | "stop"
    pub updated_by: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredBankTxn {
    pub outlet_id: String,
    pub line: BankTxnLine,
    pub imported_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartyPaymentRecord {
    pub id: String,
    pub invoice_id: String,
    pub outlet_id: String,
    pub kind: String,
    pub amount_paise: i64,
    pub method: String,
    pub reference: String,
    pub journal_id: Option<String>,
    pub actor_id: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FinanceOpsExtState {
    pub budget_policies: BTreeMap<String, BudgetPolicyMeta>,
    pub bank_txns: BTreeMap<String, StoredBankTxn>,
    pub party_payments: Vec<PartyPaymentRecord>,
}

impl FinanceOpsExtState {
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

fn is_valid_month_key(mk: &str) -> bool {
    let b = mk.as_bytes();
    b.len() == 7
        && b[4] == b'-'
        && mk[0..4].parse::<u32>().is_ok_and(|y| (2000..=2100).contains(&y))
        && mk[5..7].parse::<u32>().is_ok_and(|m| (1..=12).contains(&m))
}

fn date_ist(ts_unix: u64) -> String {
    let dt = DateTime::<Utc>::from_timestamp(ts_unix as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string()
}

fn bps(num: i64, den: i64) -> i64 {
    if den > 0 { ((i128::from(num) * 10_000) / i128::from(den)) as i64 } else { 0 }
}

impl ServerState {
    pub(crate) fn dispatch_finance_ops_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            // #50 Budgets
            ("POST", "/v1/finance/budgets") => return Some(self.fo_upsert_budget(req, now)),
            ("POST", "/v1/finance/budgets/annual-distribute") => return Some(self.fo_annual_distribute(req, now)),
            ("GET", "/v1/finance/budgets/variance") => return Some(self.fo_budget_variance(req, now)),
            // #51 Department costs & Bank reconciliation
            ("GET", "/v1/finance/department-costs") => return Some(self.fo_department_costs(req, now)),
            ("POST", "/v1/finance/bank/import") => return Some(self.fo_bank_import(req, now)),
            ("GET", "/v1/finance/bank/transactions") => return Some(self.fo_bank_list(req, now)),
            ("POST", "/v1/finance/bank/reconcile/auto") => return Some(self.fo_bank_reconcile_auto(req, now)),
            ("GET", "/v1/finance/bank/statement-summary") => return Some(self.fo_bank_summary(req, now)),
            // #52 AP / AR party invoices
            ("GET", "/v1/finance/party-invoices") => return Some(self.fo_list_party(req, now)),
            ("POST", "/v1/finance/party-invoices") => return Some(self.fo_create_party(req, now)),
            ("GET", "/v1/finance/party-invoices/aging") => return Some(self.fo_party_aging(req, now)),
            ("GET", "/v1/finance/party-invoices/overdue") => return Some(self.fo_party_overdue(req, now)),
            _ => {}
        }
        if let Some(id) = p.strip_prefix("/v1/finance/budgets/") {
            if m == "DELETE" && !id.is_empty() && !id.contains('/') {
                return Some(self.fo_delete_budget(req, id, now));
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/finance/bank/transactions/") {
            if let Some((id, action)) = rest.split_once('/') {
                if m == "POST" && !id.is_empty() {
                    return match action {
                        "match" => Some(self.fo_bank_match(req, id, now)),
                        "unmatch" => Some(self.fo_bank_unmatch(req, id, now)),
                        _ => None,
                    };
                }
            }
        }
        if let Some(rest) = p.strip_prefix("/v1/finance/party-invoices/") {
            if let Some(id) = rest.strip_suffix("/pay") {
                if m == "POST" && !id.is_empty() {
                    return Some(self.fo_pay_party(req, id, now));
                }
            }
        }
        None
    }

    // ── #50 Budget vs Actual Spending ────────────────────────────────────────

    fn fo_upsert_budget(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let month_key = clean(v.get("month_key").and_then(Value::as_str).unwrap_or("2026-12"), 7);
        if !is_valid_month_key(&month_key) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MONTH_KEY" }));
        }
        let category = clean(v.get("category").and_then(Value::as_str).unwrap_or("general"), 64);
        let planned = v.get("planned_paise").and_then(Value::as_i64).unwrap_or(0);
        let actual = v.get("actual_paise").and_then(Value::as_i64).unwrap_or(0);
        if category.is_empty() || planned < 0 || actual < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_BUDGET_PARAMS" }));
        }
        let action = if v.get("action_on_exceed").and_then(Value::as_str) == Some("stop") { "stop" } else { "warn" };
        let row = BudgetRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            month_key: month_key.clone(),
            category: category.clone(),
            planned_paise: planned,
            actual_paise: actual,
        };
        let key = format!("{outlet_id}:{month_key}:{category}");
        self.tools.budgets.insert(key.clone(), row.clone());
        self.finance_ops_ext.budget_policies.insert(key, BudgetPolicyMeta {
            action_on_exceed: action.to_owned(),
            updated_by: sess.user_id.clone(),
            updated_unix: now,
        });
        self.log_audit(&sess.user_id, "finance.budget_upsert", &row.id, &outlet_id, now, &format!("{month_key}:{category}={planned}"));
        HttpResponse::json("200 OK", json!({ "budget": row, "action_on_exceed": action }))
    }

    fn fo_delete_budget(&mut self, req: &HttpRequest, id_or_key: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let found_key = if self.tools.budgets.contains_key(id_or_key) {
            Some(id_or_key.to_owned())
        } else {
            self.tools.budgets.iter().find(|(_, b)| b.id == id_or_key).map(|(k, _)| k.clone())
        };
        let Some(k) = found_key else {
            return HttpResponse::json("404 Not Found", json!({ "error": "BUDGET_NOT_FOUND" }));
        };
        let outlet_id = self.tools.budgets[&k].outlet_id.clone();
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        self.tools.budgets.remove(&k);
        self.finance_ops_ext.budget_policies.remove(&k);
        self.log_audit(&sess.user_id, "finance.budget_delete", &k, &outlet_id, now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": k }))
    }

    fn fo_annual_distribute(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let year = v.get("year").and_then(Value::as_u64).unwrap_or(2026);
        let category = clean(v.get("category").and_then(Value::as_str).unwrap_or("general"), 64);
        let annual = v.get("annual_paise").and_then(Value::as_i64).unwrap_or(-1);
        if !(2000..=2100).contains(&year) || category.is_empty() || annual < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_BUDGET_PARAMS" }));
        }
        let weights: [i64; 12] = match v.get("weights_bps").cloned().and_then(|x| serde_json::from_value(x).ok()) {
            Some(w) => w,
            None => {
                let mut w = [833i64; 12];
                w[11] = 10_000 - (833 * 11);
                w
            }
        };
        let dist = match distribute_annual_budget(annual, weights) {
            Ok(d) => d,
            Err(code) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
        };
        let mut created = Vec::with_capacity(12);
        for (i, amt) in dist.iter().enumerate() {
            let mk = format!("{year}-{:02}", i + 1);
            let row = BudgetRow {
                id: new_uuid_v7(),
                outlet_id: outlet_id.clone(),
                month_key: mk.clone(),
                category: category.clone(),
                planned_paise: *amt,
                actual_paise: 0,
            };
            self.tools.budgets.insert(format!("{outlet_id}:{mk}:{category}"), row.clone());
            created.push(row);
        }
        self.log_audit(&sess.user_id, "finance.budget_distribute", &category, &outlet_id, now, &format!("year={year};annual={annual}"));
        HttpResponse::json("201 Created", json!({ "year": year, "category": category, "annual_paise": annual, "budgets": created }))
    }

    fn fo_budget_variance(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let mk_f = query_param(req, "month_key");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let rows: Vec<Value> = self.tools.budgets.iter()
            .filter(|(_, b)| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &b.outlet_id, &self.rbac_policy))
            .filter(|(_, b)| oid.map_or(true, |x| b.outlet_id == x))
            .filter(|(_, b)| mk_f.map_or(true, |m| b.month_key == m))
            .map(|(k, b)| {
                let live_exp: i64 = self.expenses.expenses.values()
                    .filter(|e| e.status == "approved" && e.outlet_id == b.outlet_id && e.expense_date.starts_with(&b.month_key) && e.category.eq_ignore_ascii_case(&b.category))
                    .map(|e| e.sanctioned_amount_paise)
                    .sum();
                // Bugfix: filter cash-out entries to the SAME month_key!
                let live_cash: i64 = self.cash_entries.iter()
                    .filter(|c| c.direction == "out" && c.status != "rejected" && c.outlet_id == b.outlet_id && date_ist(c.created_unix).starts_with(&b.month_key) && c.category.eq_ignore_ascii_case(&b.category))
                    .map(|c| c.amount_paise)
                    .sum();
                let live_util: i64 = if b.category.eq_ignore_ascii_case("utilities") {
                    self.phase4.utilities.iter()
                        .filter(|u| u.outlet_id == b.outlet_id && u.business_date.starts_with(&b.month_key))
                        .filter_map(|u| u.total_cost_paise().ok())
                        .sum()
                } else { 0 };
                let live_pay: i64 = if b.category.eq_ignore_ascii_case("payroll") {
                    self.tools.payroll_runs.iter()
                        .filter(|r| r.outlet_id == b.outlet_id && r.month_key == b.month_key)
                        .map(|r| r.gross_paise)
                        .sum()
                } else { 0 };
                let live_total = live_exp + live_cash + live_util + live_pay;
                let actual = if live_total > 0 { live_total } else { b.actual_paise };
                let util_bps = bps(actual, b.planned_paise);
                let over = actual > b.planned_paise;
                let alert_level = if over { "exceeded" } else if util_bps >= 8_000 { "warning" } else { "ok" };
                let action = self.finance_ops_ext.budget_policies.get(k).map(|p| p.action_on_exceed.as_str()).unwrap_or("warn");
                json!({
                    "outlet_id": b.outlet_id,
                    "category": b.category,
                    "month_key": b.month_key,
                    "planned_paise": b.planned_paise,
                    "actual_paise": actual,
                    "variance_paise": b.planned_paise - actual,
                    "utilization_bps": util_bps,
                    "over_budget": over,
                    "alert_level": alert_level,
                    "action_on_exceed": action,
                })
            }).collect();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "variance": rows }))
    }

    // ── #51 Cost Tracking by Department & Persistent Bank Matching ───────────

    fn fo_department_costs(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let mk = query_param(req, "month_key");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let in_range = |d: &str| {
            mk.map_or(true, |m| d.starts_with(m))
                && from.map_or(true, |f| d >= f)
                && to.map_or(true, |t| d <= t)
        };
        let allow = |target: &str| {
            rbac::can_access_outlet(sess.role, &sess.assigned_outlets, target, &self.rbac_policy)
                && oid.map_or(true, |x| target == x)
        };
        let mut by_dept: BTreeMap<String, i64> = BTreeMap::new();
        for e in self.expenses.expenses.values() {
            if e.status == "approved" && allow(&e.outlet_id) && in_range(&e.expense_date) {
                *by_dept.entry(e.department.clone()).or_insert(0) += e.sanctioned_amount_paise;
            }
        }
        let cash_out: i64 = self.cash_entries.iter()
            .filter(|c| c.direction == "out" && c.status != "rejected" && allow(&c.outlet_id) && in_range(&date_ist(c.created_unix)))
            .map(|c| c.amount_paise)
            .sum();
        if cash_out > 0 { *by_dept.entry("Cash Counter".to_owned()).or_insert(0) += cash_out; }
        let util: i64 = self.phase4.utilities.iter()
            .filter(|u| allow(&u.outlet_id) && in_range(&u.business_date))
            .filter_map(|u| u.total_cost_paise().ok())
            .sum();
        if util > 0 { *by_dept.entry("Utilities".to_owned()).or_insert(0) += util; }
        let payroll: i64 = self.tools.payroll_runs.iter()
            .filter(|r| allow(&r.outlet_id) && mk.map_or(true, |m| r.month_key == m))
            .filter(|r| from.map_or(true, |f| r.month_key.as_str() >= &f[..7.min(f.len())]) && to.map_or(true, |t| r.month_key.as_str() <= &t[..7.min(t.len())]))
            .map(|r| r.gross_paise)
            .sum();
        if payroll > 0 { *by_dept.entry("Payroll".to_owned()).or_insert(0) += payroll; }
        let total: i64 = by_dept.values().sum();
        let shares_bps: BTreeMap<String, i64> = by_dept.iter().map(|(k, v)| (k.clone(), bps(*v, total))).collect();
        HttpResponse::json("200 OK", json!({
            "total_paise": total,
            "by_department": by_dept,
            "share_bps_by_department": shares_bps,
        }))
    }

    fn fo_bank_import(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let lines: Vec<BankTxnLine> = match v.get("transactions").cloned().and_then(|x| serde_json::from_value::<Vec<BankTxnLine>>(x).ok()) {
            Some(l) if !l.is_empty() => l,
            _ => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TRANSACTIONS_REQUIRED" })),
        };
        let (mut imported, mut skipped_duplicates, mut rejected) = (0usize, 0usize, 0usize);
        for mut line in lines {
            line.id = clean(&line.id, 64);
            line.txn_date = clean(&line.txn_date, 16);
            line.reference = clean(&line.reference, 120);
            if line.id.is_empty() || !is_valid_iso_date(&line.txn_date) || line.amount_paise == 0 {
                rejected += 1;
                continue;
            }
            if self.finance_ops_ext.bank_txns.contains_key(&line.id) {
                skipped_duplicates += 1;
                continue;
            }
            self.finance_ops_ext.bank_txns.insert(line.id.clone(), StoredBankTxn {
                outlet_id: outlet_id.clone(),
                line,
                imported_unix: now,
            });
            imported += 1;
        }
        self.log_audit(&sess.user_id, "finance.bank_import", &outlet_id, &outlet_id, now, &format!("imported={imported};dup={skipped_duplicates};rej={rejected}"));
        HttpResponse::json("201 Created", json!({ "imported": imported, "skipped_duplicates": skipped_duplicates, "rejected": rejected }))
    }

    fn fo_bank_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let matched_f = query_param(req, "matched");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let mut unmatched_paise = 0i64;
        let rows: Vec<&StoredBankTxn> = self.finance_ops_ext.bank_txns.values()
            .filter(|t| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &t.outlet_id, &self.rbac_policy))
            .filter(|t| oid.map_or(true, |x| t.outlet_id == x))
            .filter(|t| match matched_f {
                Some("true") | Some("1") => t.line.matched_ledger_id.is_some(),
                Some("false") | Some("0") => t.line.matched_ledger_id.is_none(),
                _ => true,
            })
            .inspect(|t| { if t.line.matched_ledger_id.is_none() { unmatched_paise += t.line.amount_paise; } })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "unreconciled_net_paise": unmatched_paise, "transactions": rows }))
    }

    fn fo_bank_reconcile_auto(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let oid = body.get("outlet_id").and_then(Value::as_str);
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        // Build candidate book entries from request or live `1000` cash/bank ledger lines
        let books: Vec<BookEntryLine> = body.get("books").cloned()
            .and_then(|x| serde_json::from_value(x).ok())
            .unwrap_or_else(|| {
                let mut out = Vec::new();
                for j in &self.tools.journal {
                    if oid.is_some_and(|x| j.outlet_id != x) { continue; }
                    for l in &j.lines {
                        if l.account_head.starts_with("1000") {
                            out.push(BookEntryLine {
                                ledger_id: j.id.clone(),
                                entry_date: j.entry_date.clone(),
                                amount_paise: l.debit_paise - l.credit_paise,
                                reference: j.reference.clone(),
                            });
                        }
                    }
                }
                out
            });
        let keys: Vec<String> = self.finance_ops_ext.bank_txns.iter()
            .filter(|(_, t)| oid.map_or(true, |x| t.outlet_id == x))
            .map(|(k, _)| k.clone())
            .collect();
        let mut lines: Vec<BankTxnLine> = keys.iter().map(|k| self.finance_ops_ext.bank_txns[k].line.clone()).collect();
        let matched = reconcile_bank_statement(&mut lines, &books);
        for (k, updated) in keys.into_iter().zip(lines) {
            if let Some(slot) = self.finance_ops_ext.bank_txns.get_mut(&k) {
                slot.line = updated;
            }
        }
        self.log_audit(&sess.user_id, "finance.bank_auto_reconcile", oid.unwrap_or("*"), oid.unwrap_or("*"), now, &format!("matched={matched}"));
        HttpResponse::json("200 OK", json!({ "matched_count": matched, "book_candidates": books.len() }))
    }

    fn fo_bank_match(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let ledger_id = clean(v.get("ledger_id").and_then(Value::as_str).unwrap_or(""), 64);
        if ledger_id.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "LEDGER_ID_REQUIRED" }));
        }
        if !self.tools.journal.iter().any(|j| j.id == ledger_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "JOURNAL_ENTRY_NOT_FOUND" }));
        }
        let Some(t) = self.finance_ops_ext.bank_txns.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "BANK_TXN_NOT_FOUND" }));
        };
        if t.line.matched_ledger_id.is_some() {
            return HttpResponse::json("409 Conflict", json!({ "error": "ALREADY_MATCHED" }));
        }
        let clearance = clean(v.get("clearance_date").and_then(Value::as_str).unwrap_or(&t.line.txn_date), 16);
        if !is_valid_iso_date(&clearance) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_CLEARANCE_DATE" }));
        }
        t.line.matched_ledger_id = Some(ledger_id.clone());
        t.line.clearance_date = Some(clearance);
        let snap = t.clone();
        self.log_audit(&sess.user_id, "finance.bank_manual_match", id, &snap.outlet_id, now, &ledger_id);
        HttpResponse::json("200 OK", json!({ "transaction": snap }))
    }

    fn fo_bank_unmatch(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Some(t) = self.finance_ops_ext.bank_txns.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "BANK_TXN_NOT_FOUND" }));
        };
        t.line.matched_ledger_id = None;
        t.line.clearance_date = None;
        let snap = t.clone();
        self.log_audit(&sess.user_id, "finance.bank_unmatch", id, &snap.outlet_id, now, "unmatched");
        HttpResponse::json("200 OK", json!({ "transaction": snap }))
    }

    fn fo_bank_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let mut book_cash = 0i64;
        for j in &self.tools.journal {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &j.outlet_id, &self.rbac_policy) { continue; }
            if oid.is_some_and(|x| j.outlet_id != x) { continue; }
            for l in &j.lines {
                if l.account_head.starts_with("1000") {
                    book_cash += l.debit_paise - l.credit_paise;
                }
            }
        }
        let (mut stmt_net, mut matched_count, mut unmatched_count, mut unmatched_dep, mut unmatched_wd) = (0i64, 0usize, 0usize, 0i64, 0i64);
        for t in self.finance_ops_ext.bank_txns.values() {
            if oid.is_some_and(|x| t.outlet_id != x) { continue; }
            stmt_net += t.line.amount_paise;
            if t.line.matched_ledger_id.is_some() { matched_count += 1; }
            else {
                unmatched_count += 1;
                if t.line.amount_paise >= 0 { unmatched_dep += t.line.amount_paise; }
                else { unmatched_wd += t.line.amount_paise; }
            }
        }
        HttpResponse::json("200 OK", json!({
            "book_cash_balance_paise": book_cash,
            "statement_net_paise": stmt_net,
            "matched_count": matched_count,
            "unmatched_count": unmatched_count,
            "unmatched_deposits_paise": unmatched_dep,
            "unmatched_withdrawals_paise": unmatched_wd,
            "gap_paise": book_cash - stmt_net,
        }))
    }

    // ── #52 Bills to Pay & Receive (AP/AR + Aging + Journals) ────────────────

    fn fo_list_party(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let kind_f = query_param(req, "kind");
        let status_f = query_param(req, "status");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let rows: Vec<&PartyInvoiceRow> = self.tools.party_invoices.values()
            .filter(|i| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &i.outlet_id, &self.rbac_policy))
            .filter(|i| oid.map_or(true, |x| i.outlet_id == x))
            .filter(|i| kind_f.map_or(true, |k| i.kind.eq_ignore_ascii_case(k)))
            .filter(|i| status_f.map_or(true, |s| i.status.eq_ignore_ascii_case(s)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": rows.len(), "party_invoices": rows }))
    }

    fn fo_create_party(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let kind = clean(v.get("kind").and_then(Value::as_str).unwrap_or("payable"), 16).to_ascii_lowercase();
        if kind != "payable" && kind != "receivable" {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_INVOICE_KIND" }));
        }
        let party_name = clean(v.get("party_name").and_then(Value::as_str).unwrap_or(""), 120);
        let amount = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        let due_date = clean(v.get("due_date").and_then(Value::as_str).unwrap_or("2027-01-15"), 16);
        if party_name.is_empty() || amount <= 0 || !is_valid_iso_date(&due_date) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PARTY_INVOICE" }));
        }
        let id = new_uuid_v7();
        let invoice_ref = clean(v.get("invoice_ref").and_then(Value::as_str).unwrap_or("REF"), 64);
        let post_journal = v.get("post_journal").and_then(Value::as_bool).unwrap_or(false);
        if post_journal {
            let today = date_ist(now);
            let lines = if kind == "payable" {
                vec![
                    LedgerLineRow { account_head: "5000 Operating Expense".into(), debit_paise: amount, credit_paise: 0 },
                    LedgerLineRow { account_head: "2000 Accounts Payable".into(), debit_paise: 0, credit_paise: amount },
                ]
            } else {
                vec![
                    LedgerLineRow { account_head: "1200 Accounts Receivable".into(), debit_paise: amount, credit_paise: 0 },
                    LedgerLineRow { account_head: "4000 POS Sales".into(), debit_paise: 0, credit_paise: amount },
                ]
            };
            if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                id: new_uuid_v7(), outlet_id: outlet_id.clone(), month_key: month_key_from_date(&today),
                entry_date: today, reference: invoice_ref.clone(), memo: format!("{kind} invoice {party_name}"),
                lines, actor_id: sess.user_id.clone(), created_unix: now,
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": code }));
            }
        }
        let row = PartyInvoiceRow {
            id: id.clone(), outlet_id: outlet_id.clone(), kind, party_name, invoice_ref,
            amount_paise: amount, paid_paise: 0, due_date, status: "open".to_owned(),
        };
        self.tools.party_invoices.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "finance.party_create", &id, &outlet_id, now, &format!("amt={amount}"));
        HttpResponse::json("201 Created", json!({ "party_invoice": row }))
    }

    fn fo_pay_party(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amt = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        let Some(inv_snap) = self.tools.party_invoices.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PARTY_INVOICE_NOT_FOUND" }));
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &inv_snap.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        if amt <= 0 || inv_snap.paid_paise + amt > inv_snap.amount_paise {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SETTLEMENT_AMOUNT" }));
        }
        let post_journal = v.get("post_journal").and_then(Value::as_bool).unwrap_or(true);
        let method = clean(v.get("method").and_then(Value::as_str).unwrap_or("bank"), 24);
        let reference = clean(v.get("reference").and_then(Value::as_str).unwrap_or(&inv_snap.invoice_ref), 64);
        let mut journal_id = None;
        if post_journal {
            let today = date_ist(now);
            let jid = new_uuid_v7();
            let lines = if inv_snap.kind == "payable" {
                vec![
                    LedgerLineRow { account_head: "2000 Accounts Payable".into(), debit_paise: amt, credit_paise: 0 },
                    LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: 0, credit_paise: amt },
                ]
            } else {
                vec![
                    LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: amt, credit_paise: 0 },
                    LedgerLineRow { account_head: "1200 Accounts Receivable".into(), debit_paise: 0, credit_paise: amt },
                ]
            };
            if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                id: jid.clone(), outlet_id: inv_snap.outlet_id.clone(), month_key: month_key_from_date(&today),
                entry_date: today, reference: reference.clone(), memo: format!("Settle {} {}", inv_snap.kind, inv_snap.party_name),
                lines, actor_id: sess.user_id.clone(), created_unix: now,
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": code }));
            }
            journal_id = Some(jid);
        }
        let inv = self.tools.party_invoices.get_mut(id).unwrap();
        inv.paid_paise += amt;
        inv.status = if inv.paid_paise == inv.amount_paise { "paid" } else { "partial" }.to_owned();
        let snap = inv.clone();
        let pay_rec = PartyPaymentRecord {
            id: format!("PPAY-{}", new_uuid_v7().to_ascii_uppercase()),
            invoice_id: id.to_owned(), outlet_id: snap.outlet_id.clone(), kind: snap.kind.clone(),
            amount_paise: amt, method, reference, journal_id, actor_id: sess.user_id.clone(), ts_unix: now,
        };
        self.finance_ops_ext.party_payments.push(pay_rec.clone());
        self.log_audit(&sess.user_id, "finance.party_pay", id, &snap.outlet_id, now, &amt.to_string());
        HttpResponse::json("200 OK", json!({ "party_invoice": snap, "payment": pay_rec }))
    }

    fn fo_party_overdue(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let kind_f = query_param(req, "kind");
        let today_str = date_ist(now);
        let today = NaiveDate::parse_from_str(&today_str, "%Y-%m-%d").unwrap_or_else(|_| Utc::now().date_naive());
        let mut total_due = 0i64;
        let overdue: Vec<Value> = self.tools.party_invoices.values()
            .filter(|i| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &i.outlet_id, &self.rbac_policy))
            .filter(|i| oid.map_or(true, |x| i.outlet_id == x))
            .filter(|i| kind_f.map_or(true, |k| i.kind.eq_ignore_ascii_case(k)))
            .filter(|i| i.status != "paid" && i.paid_paise < i.amount_paise && i.due_date < today_str)
            .map(|i| {
                let outstanding = i.amount_paise - i.paid_paise;
                total_due += outstanding;
                let days_overdue = NaiveDate::parse_from_str(&i.due_date, "%Y-%m-%d")
                    .map(|d| (today - d).num_days().max(0)).unwrap_or(0);
                let mut val = serde_json::to_value(i).unwrap_or(Value::Null);
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("outstanding_paise".into(), json!(outstanding));
                    obj.insert("days_overdue".into(), json!(days_overdue));
                }
                val
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": overdue.len(), "total_overdue_paise": total_due, "invoices": overdue }))
    }

    fn fo_party_aging(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let kind_f = query_param(req, "kind");
        let as_of_str = query_param(req, "as_of").map(str::to_owned).unwrap_or_else(|| date_ist(now));
        let as_of = NaiveDate::parse_from_str(&as_of_str, "%Y-%m-%d").unwrap_or_else(|_| Utc::now().date_naive());
        let (mut current, mut d_1_30, mut d_31_60, mut d_61_90, mut d_90_plus) = (0i64, 0i64, 0i64, 0i64, 0i64);
        let mut by_party: BTreeMap<String, i64> = BTreeMap::new();
        for i in self.tools.party_invoices.values() {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &i.outlet_id, &self.rbac_policy) { continue; }
            if oid.is_some_and(|x| i.outlet_id != x) { continue; }
            if kind_f.is_some_and(|k| !i.kind.eq_ignore_ascii_case(k)) { continue; }
            let outstanding = (i.amount_paise - i.paid_paise).max(0);
            if outstanding == 0 || i.status == "paid" { continue; }
            let age = NaiveDate::parse_from_str(&i.due_date, "%Y-%m-%d").map(|d| (as_of - d).num_days()).unwrap_or(0);
            if age <= 0 { current += outstanding; }
            else if age <= 30 { d_1_30 += outstanding; }
            else if age <= 60 { d_31_60 += outstanding; }
            else if age <= 90 { d_61_90 += outstanding; }
            else { d_90_plus += outstanding; }
            *by_party.entry(i.party_name.clone()).or_insert(0) += outstanding;
        }
        let total = current + d_1_30 + d_31_60 + d_61_90 + d_90_plus;
        HttpResponse::json("200 OK", json!({
            "as_of": as_of_str,
            "total_outstanding_paise": total,
            "buckets": {
                "current_paise": current,
                "days_1_30_paise": d_1_30,
                "days_31_60_paise": d_31_60,
                "days_61_90_paise": d_61_90,
                "days_90_plus_paise": d_90_plus,
            },
            "by_party": by_party,
        }))
    }
}
