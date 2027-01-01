//! Section H — Accounts & Franchise Suite completing Features #47–#55:
//! - #47 `GET /v1/finance/trial-balance` (double-entry debit/credit balance check)
//! - #48 `POST /v1/finance/period-locks/unlock` (Founder/Owner only, reason >= 5, audited)
//! - #49 Upgraded `GET /v1/finance/pnl` (adds approved direct expenses, gross profit & margin bps)
//! - #50 Upgraded `GET /v1/finance/budgets/variance` (live actuals from approved expenses & cash-out)
//! - #51 `GET /v1/finance/department-costs` (cost tracking by department in pure integer paise)
//! - #52 `GET /v1/finance/party-invoices/overdue` (AP/AR bills past due against IST today)
//! - #53 `GET /v1/cash/entries` & `GET /v1/cash/summary` (opening float, in, out, expected drawer)
//! - #54 `GET /v1/franchise/royalties` (historical royalty run register)
//! - #55 `POST /v1/finance/upi-link` (NPCI `upi://pay` link reusing `revenue_phase7::build_upi_intent_uri`)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::brand;
use bhojantra_core::ledger_math::{business_date_ist, BillingState, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::revenue_phase7::build_upi_intent_uri;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;

impl ServerState {
    pub(crate) fn dispatch_accounts_franchise(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/finance/trial-balance") => self.af_trial_balance(req, now),
            ("POST", "/v1/finance/period-locks/unlock") => self.af_unlock_period(req, now),
            ("GET", "/v1/finance/pnl") => self.af_pnl(req, now),
            ("GET", "/v1/finance/budgets/variance") => self.af_budget_variance(req, now),
            ("GET", "/v1/finance/department-costs") => self.af_department_costs(req, now),
            ("GET", "/v1/finance/party-invoices/overdue") => self.af_overdue_invoices(req, now),
            ("GET", "/v1/cash/entries") => self.af_list_cash(req, now),
            ("GET", "/v1/cash/summary") => self.af_cash_summary(req, now),
            ("GET", "/v1/franchise/royalties") => self.af_list_royalties(req, now),
            ("POST", "/v1/finance/upi-link") => self.af_upi_link(req, now),
            _ => return None,
        };
        Some(resp)
    }

    // ── #47 Trial Balance ────────────────────────────────────────────────────

    fn af_trial_balance(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let mut heads: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for j in &self.tools.journal {
            if oid.is_some_and(|x| j.outlet_id != x) { continue; }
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
            json!({ "account_head": head, "debit_paise": dr, "credit_paise": cr, "net_debit_paise": dr - cr })
        }).collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "balanced": total_dr == total_cr,
                "total_debit_paise": total_dr,
                "total_credit_paise": total_cr,
                "accounts": accounts,
            }),
        )
    }

    // ── #48 Unlock Closed Period (Global Superuser Only) ─────────────────────

    fn af_unlock_period(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "GLOBAL_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let month_key = v.get("month_key").and_then(Value::as_str).unwrap_or("");
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("").trim();
        if reason.len() < 5 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "UNLOCK_REASON_REQUIRED" }));
        }
        let key = format!("{outlet_id}:{month_key}");
        if self.tools.period_locks.remove(&key).is_none() {
            return HttpResponse::json("404 Not Found", json!({ "error": "PERIOD_LOCK_NOT_FOUND" }));
        }
        self.log_audit(&sess.user_id, "finance.period_unlock", month_key, outlet_id, now, reason);
        HttpResponse::json("200 OK", json!({ "unlocked": key, "reason": reason }))
    }

    // ── #49 Enhanced Live P&L ────────────────────────────────────────────────

    fn af_pnl(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let sales_paise: i64 = self.orders.values()
            .filter(|o| o.lifecycle.billing == BillingState::Paid && oid.map_or(true, |x| o.outlet_id == x))
            .map(|o| o.pricing.taxable_paise)
            .sum();
        let cash_exp_paise: i64 = self.cash_entries.iter()
            .filter(|c| c.direction == "out" && c.status != "rejected" && oid.map_or(true, |x| c.outlet_id == x))
            .map(|c| c.amount_paise)
            .sum();
        let direct_exp_paise: i64 = self.expenses.expenses.values()
            .filter(|e| e.status == "approved" && oid.map_or(true, |x| e.outlet_id == x))
            .map(|e| e.sanctioned_amount_paise)
            .sum();
        let util_paise: i64 = self.phase4.utilities.iter()
            .filter(|u| oid.map_or(true, |x| u.outlet_id == x))
            .filter_map(|u| u.total_cost_paise().ok())
            .sum();
        let payroll_paise: i64 = self.tools.payroll_runs.iter()
            .filter(|r| oid.map_or(true, |x| r.outlet_id == x))
            .map(|r| r.gross_paise)
            .sum();
        let dep_paise: i64 = self.phase4.assets.iter().map(|a| a.accumulated_dep_paise).sum();
        let total_opex = cash_exp_paise + direct_exp_paise + util_paise + payroll_paise + dep_paise;
        let net_profit_paise = sales_paise - total_opex;
        let margin_bps = if sales_paise > 0 { ((i128::from(net_profit_paise) * 10_000) / i128::from(sales_paise)) as i64 } else { 0 };
        HttpResponse::json(
            "200 OK",
            json!({
                "revenue_paise": sales_paise,
                "cash_expenses_paise": cash_exp_paise,
                "direct_expenses_paise": direct_exp_paise,
                "utilities_paise": util_paise,
                "payroll_paise": payroll_paise,
                "depreciation_paise": dep_paise,
                "total_operating_expenses_paise": total_opex,
                "net_profit_paise": net_profit_paise,
                "net_margin_bps": margin_bps,
            }),
        )
    }

    // ── #50 Live Budget vs Actual Spending ───────────────────────────────────

    fn af_budget_variance(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let rows: Vec<Value> = self.tools.budgets.values().map(|b| {
            let live_exp: i64 = self.expenses.expenses.values()
                .filter(|e| e.status == "approved" && e.outlet_id == b.outlet_id && e.expense_date.starts_with(&b.month_key) && e.category.eq_ignore_ascii_case(&b.category))
                .map(|e| e.sanctioned_amount_paise)
                .sum();
            let live_cash: i64 = self.cash_entries.iter()
                .filter(|c| c.direction == "out" && c.status != "rejected" && c.outlet_id == b.outlet_id && c.category.eq_ignore_ascii_case(&b.category))
                .map(|c| c.amount_paise)
                .sum();
            let actual = if live_exp + live_cash > 0 { live_exp + live_cash } else { b.actual_paise };
            json!({
                "outlet_id": b.outlet_id,
                "category": b.category,
                "month_key": b.month_key,
                "planned_paise": b.planned_paise,
                "actual_paise": actual,
                "variance_paise": b.planned_paise - actual,
                "over_budget": actual > b.planned_paise,
            })
        }).collect();
        HttpResponse::json("200 OK", json!({ "variance": rows }))
    }

    // ── #51 Cost Tracking by Department ──────────────────────────────────────

    fn af_department_costs(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let mut by_dept: BTreeMap<String, i64> = BTreeMap::new();
        for e in self.expenses.expenses.values() {
            if e.status == "approved" && oid.map_or(true, |x| e.outlet_id == x) {
                *by_dept.entry(e.department.clone()).or_insert(0) += e.sanctioned_amount_paise;
            }
        }
        let cash_out: i64 = self.cash_entries.iter()
            .filter(|c| c.direction == "out" && c.status != "rejected" && oid.map_or(true, |x| c.outlet_id == x))
            .map(|c| c.amount_paise)
            .sum();
        if cash_out > 0 { *by_dept.entry("Cash Counter".to_owned()).or_insert(0) += cash_out; }
        let util: i64 = self.phase4.utilities.iter()
            .filter(|u| oid.map_or(true, |x| u.outlet_id == x))
            .filter_map(|u| u.total_cost_paise().ok())
            .sum();
        if util > 0 { *by_dept.entry("Utilities".to_owned()).or_insert(0) += util; }
        let total: i64 = by_dept.values().sum();
        HttpResponse::json("200 OK", json!({ "total_paise": total, "by_department": by_dept }))
    }

    // ── #52 Overdue AP / AR Party Invoices ───────────────────────────────────

    fn af_overdue_invoices(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string();
        let overdue: Vec<_> = self.tools.party_invoices.values()
            .filter(|i| i.status != "paid" && i.paid_paise < i.amount_paise && i.due_date < today)
            .collect();
        let total_due: i64 = overdue.iter().map(|i| i.amount_paise - i.paid_paise).sum();
        HttpResponse::json("200 OK", json!({ "count": overdue.len(), "total_overdue_paise": total_due, "invoices": overdue }))
    }

    // ── #53 Cash Counter Entries List & Drawer Summary ───────────────────────

    fn af_list_cash(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let st_f = query_param(req, "status");
        let list: Vec<_> = self.cash_entries.iter()
            .filter(|c| oid.map_or(true, |x| c.outlet_id == x))
            .filter(|c| st_f.map_or(true, |s| c.status.eq_ignore_ascii_case(s)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "entries": list }))
    }

    fn af_cash_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let (mut opening_float, mut cash_in, mut cash_out, mut pending) = (0i64, 0i64, 0i64, 0usize);
        for c in &self.cash_entries {
            if oid.is_some_and(|x| c.outlet_id != x) { continue; }
            if c.status == "pending" { pending += 1; continue; }
            if c.status == "rejected" { continue; }
            if c.category == "opening_float" && c.direction == "in" { opening_float += c.amount_paise; }
            else if c.direction == "in" { cash_in += c.amount_paise; }
            else if c.direction == "out" { cash_out += c.amount_paise; }
        }
        let expected_drawer = opening_float + cash_in - cash_out;
        HttpResponse::json(
            "200 OK",
            json!({
                "opening_float_paise": opening_float,
                "cash_in_paise": cash_in,
                "cash_out_paise": cash_out,
                "expected_drawer_paise": expected_drawer,
                "pending_approvals": pending,
            }),
        )
    }

    // ── #54 Franchise Royalty Runs History ───────────────────────────────────

    fn af_list_royalties(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let total: i64 = self.tools.royalty_runs.iter().map(|r| r.total_invoice_paise).sum();
        HttpResponse::json("200 OK", json!({ "count": self.tools.royalty_runs.len(), "total_invoiced_paise": total, "royalties": self.tools.royalty_runs }))
    }

    // ── #55 UPI Payment Link Builder ─────────────────────────────────────────

    fn af_upi_link(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let vpa = v.get("vpa").and_then(Value::as_str).unwrap_or("pay@bhojantra").trim();
        let merchant = v.get("merchant").and_then(Value::as_str).unwrap_or(brand::APP_NAME);
        let amount_paise = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        let order_ref = v.get("order_ref").and_then(Value::as_str).unwrap_or("ORD").trim();
        if amount_paise <= 0 || !vpa.contains('@') {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_UPI_PARAMS" }));
        }
        let uri = build_upi_intent_uri(vpa, merchant, amount_paise, order_ref);
        HttpResponse::json("200 OK", json!({ "upi_uri": uri, "vpa": vpa, "amount_paise": amount_paise, "order_ref": order_ref }))
    }
}
