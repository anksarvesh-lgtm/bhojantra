//! Feature #49 Hardened Live Profit & Loss Statement
//! (dispatched ahead of `dispatch_period_locks_ext`, `dispatch_accounts_franchise`, and `dispatch_finance`):
//! Rules & report views aligned with standard accounting P&L statements (date-range periodicity,
//! accumulated vs discrete buckets, Growth & Margin views, Green/Red summary indicators,
//! and GL Income/Expense aggregation ignoring closing entries):
//! - Upgraded `GET /v1/finance/pnl`: outlet RBAC, `from`/`to`/`month_key` filtering,
//!   separates `revenue_paise`, `refunds_paise`, `net_revenue_paise`, `cogs_paise`,
//!   `gross_profit_paise`, `gross_margin_bps`, outlet-scoped `depreciation_paise`,
//!   `cash_expenses_paise`, `direct_expenses_paise`, `utilities_paise`, `payroll_paise`,
//!   `total_operating_expenses_paise`, `net_profit_paise`, `net_margin_bps`,
//!   `report_summary`, and `gl_reconciliation` (Operational vs Double-Entry GL variance).
//! - `GET /v1/finance/pnl/ledger`: pure GL double-entry P&L grouped by Income (`4xxx`) and
//!   Expense (`5xxx`/`6xxx`) accounts (excludes `CLOSE-` closing entries).
//! - `GET /v1/finance/pnl/periods`: `periodicity=monthly|daily|quarterly`, optional
//!   `accumulated=true`, with period-over-period `growth_bps` and `margin_bps`.
//! - `GET /v1/finance/pnl/compare`: compares two explicit date ranges (`from`/`to` vs
//!   `prev_from`/`prev_to`).
//! - `POST/GET /v1/finance/pnl/snapshots`: persists monthly P&L snapshots atomically to
//!   `bhojantra_pnl_ext.json` (DDL mirror: migration 055).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, BillingState, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PnlSnapshotRow {
    pub id: String,
    pub outlet_id: String,
    pub from_date: String,
    pub to_date: String,
    pub label: String,
    pub revenue_paise: i64,
    pub refunds_paise: i64,
    pub net_revenue_paise: i64,
    pub cogs_paise: i64,
    pub gross_profit_paise: i64,
    pub total_operating_expenses_paise: i64,
    pub net_profit_paise: i64,
    pub net_margin_bps: i64,
    pub created_by: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PnlExtState {
    pub snapshots: Vec<PnlSnapshotRow>,
}

impl PnlExtState {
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

#[derive(Debug, Default, Clone)]
struct PnlFigures {
    revenue_paise: i64,
    discounts_paise: i64,
    refunds_paise: i64,
    cogs_paise: i64,
    cash_expenses_paise: i64,
    direct_expenses_paise: i64,
    utilities_paise: i64,
    payroll_paise: i64,
    depreciation_paise: i64,
}

impl PnlFigures {
    fn net_revenue(&self) -> i64 {
        self.revenue_paise - self.refunds_paise
    }
    fn gross_profit(&self) -> i64 {
        self.net_revenue() - self.cogs_paise
    }
    fn total_opex(&self) -> i64 {
        self.cash_expenses_paise
            + self.direct_expenses_paise
            + self.utilities_paise
            + self.payroll_paise
            + self.depreciation_paise
    }
    fn net_profit(&self) -> i64 {
        self.gross_profit() - self.total_opex()
    }
}

fn bps_ratio(num: i64, den: i64) -> i64 {
    if den > 0 {
        ((i128::from(num) * 10_000) / i128::from(den)) as i64
    } else {
        0
    }
}

fn growth_bps(curr: i64, prev: i64) -> Option<i64> {
    if prev == 0 {
        return None;
    }
    let delta = i128::from(curr - prev);
    Some(((delta * 10_000) / i128::from(prev.abs())) as i64)
}

fn date_ist(ts_unix: u64) -> String {
    let dt = DateTime::<Utc>::from_timestamp(ts_unix as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string()
}

fn in_date_range(date: &str, from: Option<&str>, to: Option<&str>, month_key: Option<&str>) -> bool {
    if let Some(mk) = month_key {
        if !date.starts_with(mk) {
            return false;
        }
    }
    if let Some(f) = from {
        if date < f {
            return false;
        }
    }
    if let Some(t) = to {
        if date > t {
            return false;
        }
    }
    true
}

fn month_in_range(mk: &str, from: Option<&str>, to: Option<&str>, filter_mk: Option<&str>) -> bool {
    if let Some(m) = filter_mk {
        if mk != m {
            return false;
        }
    }
    if let Some(f) = from {
        if mk < month_key_from_date(f).as_str() {
            return false;
        }
    }
    if let Some(t) = to {
        if mk > month_key_from_date(t).as_str() {
            return false;
        }
    }
    true
}

fn bucket_key(date: &str, periodicity: &str) -> String {
    match periodicity {
        "daily" => date.to_owned(),
        "quarterly" if date.len() >= 7 => {
            let y = &date[0..4];
            let m: u32 = date[5..7].parse().unwrap_or(1);
            let q = ((m - 1) / 3) + 1;
            format!("{y}-Q{q}")
        }
        _ => month_key_from_date(date),
    }
}

fn is_gl_income_or_expense(
    account_head: &str,
    coa: &BTreeMap<String, crate::double_entry_ext_routes::AccountHeadDef>,
) -> Option<&'static str> {
    let tok = account_head.split_whitespace().next()?;
    if let Some(def) = coa.get(tok) {
        return match def.account_type.as_str() {
            "income" => Some("income"),
            "expense" => Some("expense"),
            _ => None,
        };
    }
    match tok.chars().next() {
        Some('4') => Some("income"),
        Some('5') | Some('6') => Some("expense"),
        _ => None,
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
    pub(crate) fn dispatch_pnl_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/finance/pnl") => self.pnl_live(req, now),
            ("GET", "/v1/finance/pnl/ledger") => self.pnl_ledger_statement(req, now),
            ("GET", "/v1/finance/pnl/periods") => self.pnl_periods(req, now),
            ("GET", "/v1/finance/pnl/compare") => self.pnl_compare(req, now),
            ("POST", "/v1/finance/pnl/snapshots") => self.pnl_save_snapshot(req, now),
            ("GET", "/v1/finance/pnl/snapshots") => self.pnl_list_snapshots(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn compute_operational_pnl(
        &self,
        role: bhojantra_core::models::Role,
        assigned: &[String],
        oid: Option<&str>,
        from: Option<&str>,
        to: Option<&str>,
        mk: Option<&str>,
    ) -> PnlFigures {
        let allow_outlet = |target: &str| {
            rbac::can_access_outlet(role, assigned, target, &self.rbac_policy)
                && oid.map_or(true, |x| target == x)
        };
        let mut fig = PnlFigures::default();
        for o in self.orders.values() {
            if !allow_outlet(&o.outlet_id) { continue; }
            if !in_date_range(&o.business_date, from, to, mk) { continue; }
            if matches!(
                o.lifecycle.billing,
                BillingState::Paid | BillingState::PartiallyRefunded | BillingState::Refunded
            ) {
                fig.revenue_paise += o.pricing.taxable_paise;
                fig.discounts_paise += o.pricing.discount_paise;
            }
        }
        for r in &self.settlement_ext.refunds {
            if !allow_outlet(&r.outlet_id) { continue; }
            let d = date_ist(r.created_unix);
            if !in_date_range(&d, from, to, mk) { continue; }
            fig.refunds_paise += r.amount_paise;
        }
        for c in &self.stock_costing_ext.consumption_log {
            if !allow_outlet(&c.outlet_id) { continue; }
            let d = date_ist(c.ts_unix);
            if !in_date_range(&d, from, to, mk) { continue; }
            fig.cogs_paise += c.cogs_paise;
        }
        for c in &self.cash_entries {
            if c.direction != "out" || c.status == "rejected" || !allow_outlet(&c.outlet_id) { continue; }
            let d = date_ist(c.created_unix);
            if !in_date_range(&d, from, to, mk) { continue; }
            fig.cash_expenses_paise += c.amount_paise;
        }
        for e in self.expenses.expenses.values() {
            if e.status != "approved" || !allow_outlet(&e.outlet_id) { continue; }
            if !in_date_range(&e.expense_date, from, to, mk) { continue; }
            fig.direct_expenses_paise += e.sanctioned_amount_paise;
        }
        for u in &self.phase4.utilities {
            if !allow_outlet(&u.outlet_id) { continue; }
            if !in_date_range(&u.business_date, from, to, mk) { continue; }
            fig.utilities_paise += u.total_cost_paise().unwrap_or(0);
        }
        for r in &self.tools.payroll_runs {
            if !allow_outlet(&r.outlet_id) { continue; }
            if !month_in_range(&r.month_key, from, to, mk) { continue; }
            fig.payroll_paise += r.gross_paise;
        }
        let has_date_filter = from.is_some() || to.is_some() || mk.is_some();
        if has_date_filter || !self.assets_ext.dep_runs.is_empty() {
            for run in &self.assets_ext.dep_runs {
                let a_oid = self.assets_ext.meta.get(&run.asset_id)
                    .map(|m| m.outlet_id.as_str()).unwrap_or("out-main");
                if !allow_outlet(a_oid) { continue; }
                if !month_in_range(&run.month_key, from, to, mk) { continue; }
                fig.depreciation_paise += run.amount_paise;
            }
        } else {
            for a in &self.phase4.assets {
                let a_oid = self.assets_ext.meta.get(&a.asset_id)
                    .map(|m| m.outlet_id.as_str()).unwrap_or("out-main");
                if !allow_outlet(a_oid) { continue; }
                fig.depreciation_paise += a.accumulated_dep_paise;
            }
        }
        fig
    }

    fn compute_gl_pnl(
        &self,
        role: bhojantra_core::models::Role,
        assigned: &[String],
        oid: Option<&str>,
        from: Option<&str>,
        to: Option<&str>,
        mk: Option<&str>,
    ) -> (i64, i64, BTreeMap<String, i64>, BTreeMap<String, i64>) {
        let mut income_accts: BTreeMap<String, i64> = BTreeMap::new();
        let mut expense_accts: BTreeMap<String, i64> = BTreeMap::new();
        let mut total_inc = 0i64;
        let mut total_exp = 0i64;
        for j in &self.tools.journal {
            // Mirror standard P&L statement: exclude period-closing entries
            if j.reference.starts_with("CLOSE-") { continue; }
            if !rbac::can_access_outlet(role, assigned, &j.outlet_id, &self.rbac_policy) { continue; }
            if oid.is_some_and(|x| j.outlet_id != x) { continue; }
            if !in_date_range(&j.entry_date, from, to, mk) { continue; }
            for l in &j.lines {
                match is_gl_income_or_expense(&l.account_head, &self.double_entry_ext.accounts) {
                    Some("income") => {
                        let net = l.credit_paise - l.debit_paise;
                        total_inc += net;
                        *income_accts.entry(l.account_head.clone()).or_insert(0) += net;
                    }
                    Some("expense") => {
                        let net = l.debit_paise - l.credit_paise;
                        total_exp += net;
                        *expense_accts.entry(l.account_head.clone()).or_insert(0) += net;
                    }
                    _ => {}
                }
            }
        }
        (total_inc, total_exp, income_accts, expense_accts)
    }

    fn pnl_live(&self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let fig = self.compute_operational_pnl(sess.role, &sess.assigned_outlets, oid, from, to, mk);
        let net_rev = fig.net_revenue();
        let gross_profit = fig.gross_profit();
        let total_opex = fig.total_opex();
        let net_profit = fig.net_profit();
        let (gl_inc, gl_exp, _, _) = self.compute_gl_pnl(sess.role, &sess.assigned_outlets, oid, from, to, mk);
        let gl_net = gl_inc - gl_exp;
        let indicator = if net_profit > 0 { "Green" } else { "Red" };
        HttpResponse::json("200 OK", json!({
            "revenue_paise": fig.revenue_paise,
            "discounts_paise": fig.discounts_paise,
            "refunds_paise": fig.refunds_paise,
            "net_revenue_paise": net_rev,
            "cogs_paise": fig.cogs_paise,
            "gross_profit_paise": gross_profit,
            "gross_margin_bps": bps_ratio(gross_profit, net_rev),
            "cash_expenses_paise": fig.cash_expenses_paise,
            "direct_expenses_paise": fig.direct_expenses_paise,
            "utilities_paise": fig.utilities_paise,
            "payroll_paise": fig.payroll_paise,
            "depreciation_paise": fig.depreciation_paise,
            "total_operating_expenses_paise": total_opex,
            "net_profit_paise": net_profit,
            "net_margin_bps": bps_ratio(net_profit, net_rev),
            "report_summary": [
                { "label": "Total Income", "value_paise": net_rev },
                { "label": "Total Expense", "value_paise": fig.cogs_paise + total_opex },
                { "label": "Net Profit", "value_paise": net_profit, "indicator": indicator }
            ],
            "gl_reconciliation": {
                "income_paise": gl_inc,
                "expense_paise": gl_exp,
                "net_profit_paise": gl_net,
                "variance_vs_operational_paise": net_profit - gl_net,
            },
        }))
    }

    fn pnl_ledger_statement(&self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let (inc, exp, inc_map, exp_map) = self.compute_gl_pnl(sess.role, &sess.assigned_outlets, oid, from, to, mk);
        let net = inc - exp;
        HttpResponse::json("200 OK", json!({
            "source": "general_ledger",
            "total_income_paise": inc,
            "total_expense_paise": exp,
            "net_profit_paise": net,
            "net_margin_bps": bps_ratio(net, inc),
            "indicator": if net > 0 { "Green" } else { "Red" },
            "income_accounts": inc_map.into_iter().map(|(k, v)| json!({ "account_head": k, "amount_paise": v })).collect::<Vec<_>>(),
            "expense_accounts": exp_map.into_iter().map(|(k, v)| json!({ "account_head": k, "amount_paise": v })).collect::<Vec<_>>(),
        }))
    }

    fn pnl_periods(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let periodicity = match query_param(req, "periodicity") {
            Some("daily") => "daily",
            Some("quarterly") => "quarterly",
            _ => "monthly",
        };
        let accumulated = query_param(req, "accumulated").is_some_and(|v| v == "true" || v == "1");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let allow_outlet = |target: &str| {
            rbac::can_access_outlet(sess.role, &sess.assigned_outlets, target, &self.rbac_policy)
                && oid.map_or(true, |x| target == x)
        };
        let mut buckets: BTreeMap<String, PnlFigures> = BTreeMap::new();
        let mut keys = BTreeSet::new();
        let mut add = |date: &str, f: fn(&mut PnlFigures, i64), amt: i64| {
            if !in_date_range(date, from, to, None) { return; }
            let k = bucket_key(date, periodicity);
            keys.insert(k.clone());
            f(buckets.entry(k).or_default(), amt);
        };
        for o in self.orders.values() {
            if allow_outlet(&o.outlet_id) && matches!(o.lifecycle.billing, BillingState::Paid | BillingState::PartiallyRefunded | BillingState::Refunded) {
                add(&o.business_date, |b, v| b.revenue_paise += v, o.pricing.taxable_paise);
            }
        }
        for r in &self.settlement_ext.refunds {
            if allow_outlet(&r.outlet_id) {
                let d = date_ist(r.created_unix);
                add(&d, |b, v| b.refunds_paise += v, r.amount_paise);
            }
        }
        for c in &self.stock_costing_ext.consumption_log {
            if allow_outlet(&c.outlet_id) {
                let d = date_ist(c.ts_unix);
                add(&d, |b, v| b.cogs_paise += v, c.cogs_paise);
            }
        }
        for c in &self.cash_entries {
            if c.direction == "out" && c.status != "rejected" && allow_outlet(&c.outlet_id) {
                let d = date_ist(c.created_unix);
                add(&d, |b, v| b.cash_expenses_paise += v, c.amount_paise);
            }
        }
        for e in self.expenses.expenses.values() {
            if e.status == "approved" && allow_outlet(&e.outlet_id) {
                add(&e.expense_date, |b, v| b.direct_expenses_paise += v, e.sanctioned_amount_paise);
            }
        }
        for u in &self.phase4.utilities {
            if allow_outlet(&u.outlet_id) {
                add(&u.business_date, |b, v| b.utilities_paise += v, u.total_cost_paise().unwrap_or(0));
            }
        }
        for r in &self.tools.payroll_runs {
            if allow_outlet(&r.outlet_id) {
                let d = format!("{}-01", r.month_key);
                add(&d, |b, v| b.payroll_paise += v, r.gross_paise);
            }
        }
        for run in &self.assets_ext.dep_runs {
            let a_oid = self.assets_ext.meta.get(&run.asset_id).map(|m| m.outlet_id.as_str()).unwrap_or("out-main");
            if allow_outlet(a_oid) {
                let d = format!("{}-01", run.month_key);
                add(&d, |b, v| b.depreciation_paise += v, run.amount_paise);
            }
        }

        let mut acc_rev = 0i64;
        let mut acc_cogs = 0i64;
        let mut acc_opex = 0i64;
        let mut prev_profit: Option<i64> = None;
        let mut periods = Vec::new();
        for k in keys {
            let f = buckets.get(&k).cloned().unwrap_or_default();
            let (rev, cogs, opex) = if accumulated {
                acc_rev += f.net_revenue();
                acc_cogs += f.cogs_paise;
                acc_opex += f.total_opex();
                (acc_rev, acc_cogs, acc_opex)
            } else {
                (f.net_revenue(), f.cogs_paise, f.total_opex())
            };
            let gross = rev - cogs;
            let net = gross - opex;
            let growth = prev_profit.and_then(|p| growth_bps(net, p));
            prev_profit = Some(net);
            periods.push(json!({
                "period": k,
                "net_revenue_paise": rev,
                "cogs_paise": cogs,
                "gross_profit_paise": gross,
                "operating_expenses_paise": opex,
                "net_profit_paise": net,
                "margin_bps": bps_ratio(net, rev),
                "profit_growth_bps": growth,
            }));
        }
        HttpResponse::json("200 OK", json!({
            "periodicity": periodicity,
            "accumulated": accumulated,
            "count": periods.len(),
            "periods": periods,
        }))
    }

    fn pnl_compare(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let (Some(from), Some(to), Some(pfrom), Some(pto)) = (
            query_param(req, "from"),
            query_param(req, "to"),
            query_param(req, "prev_from"),
            query_param(req, "prev_to"),
        ) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "DATE_RANGES_REQUIRED" }));
        };
        if [from, to, pfrom, pto].iter().any(|s| s.len() != 10 || NaiveDate::parse_from_str(s, "%Y-%m-%d").is_err()) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_FORMAT" }));
        }
        let cur = self.compute_operational_pnl(sess.role, &sess.assigned_outlets, oid, Some(from), Some(to), None);
        let prev = self.compute_operational_pnl(sess.role, &sess.assigned_outlets, oid, Some(pfrom), Some(pto), None);
        HttpResponse::json("200 OK", json!({
            "current": { "from": from, "to": to, "net_revenue_paise": cur.net_revenue(), "total_opex_paise": cur.total_opex(), "net_profit_paise": cur.net_profit() },
            "previous": { "from": pfrom, "to": pto, "net_revenue_paise": prev.net_revenue(), "total_opex_paise": prev.total_opex(), "net_profit_paise": prev.net_profit() },
            "delta": {
                "revenue_delta_paise": cur.net_revenue() - prev.net_revenue(),
                "revenue_growth_bps": growth_bps(cur.net_revenue(), prev.net_revenue()),
                "opex_delta_paise": cur.total_opex() - prev.total_opex(),
                "net_profit_delta_paise": cur.net_profit() - prev.net_profit(),
                "net_profit_growth_bps": growth_bps(cur.net_profit(), prev.net_profit()),
            },
        }))
    }

    fn pnl_save_snapshot(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let from = clean(v.get("from_date").and_then(Value::as_str).unwrap_or(""), 16);
        let to = clean(v.get("to_date").and_then(Value::as_str).unwrap_or(""), 16);
        if from.len() != 10 || to.len() != 10 || from > to {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_RANGE" }));
        }
        let fig = self.compute_operational_pnl(sess.role, &sess.assigned_outlets, Some(&outlet_id), Some(&from), Some(&to), None);
        let snap = PnlSnapshotRow {
            id: format!("PNL-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.clone(),
            from_date: from.clone(),
            to_date: to.clone(),
            label: clean(v.get("label").and_then(Value::as_str).unwrap_or(&format!("{from}..{to}")), 80),
            revenue_paise: fig.revenue_paise,
            refunds_paise: fig.refunds_paise,
            net_revenue_paise: fig.net_revenue(),
            cogs_paise: fig.cogs_paise,
            gross_profit_paise: fig.gross_profit(),
            total_operating_expenses_paise: fig.total_opex(),
            net_profit_paise: fig.net_profit(),
            net_margin_bps: bps_ratio(fig.net_profit(), fig.net_revenue()),
            created_by: sess.user_id.clone(),
            created_unix: now,
        };
        self.pnl_ext.snapshots.push(snap.clone());
        self.log_audit(&sess.user_id, "finance.pnl_snapshot", &snap.id, &outlet_id, now, &snap.label);
        HttpResponse::json("201 Created", json!({ "snapshot": snap }))
    }

    fn pnl_list_snapshots(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        let list: Vec<&PnlSnapshotRow> = self.pnl_ext.snapshots.iter()
            .filter(|s| rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &s.outlet_id, &self.rbac_policy))
            .filter(|s| oid.map_or(true, |x| s.outlet_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "snapshots": list }))
    }
}
