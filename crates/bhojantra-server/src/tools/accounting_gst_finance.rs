//! Double-Entry Accounting Ledger, Accounting Period Locks (`409`), Live P&L,
//! Budgets + Variance, AP/AR Party Invoices & Settlement, and Franchise Royalties.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{
    month_key_from_date, query_param, BudgetRow, FranchisePartnerRow, JournalEntryRow,
    LedgerLineRow, PartyInvoiceRow, PeriodLockRow, RoyaltyRunRow,
};
use bhojantra_core::ledger_math::{new_uuid_v7, BillingState};
use bhojantra_core::security::compute_gst_paise;
use serde_json::{json, Value};

impl ServerState {
    pub(crate) fn dispatch_finance(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/finance/ledger") => self.fin_list_ledger(req, now),
            ("POST", "/v1/finance/ledger") => self.fin_post_ledger(req, now),
            ("GET", "/v1/finance/pnl") => self.fin_pnl(req, now),
            ("GET", "/v1/finance/budgets") => self.fin_list_budgets(req, now),
            ("POST", "/v1/finance/budgets") => self.fin_upsert_budget(req, now),
            ("GET", "/v1/finance/budgets/variance") => self.fin_budget_variance(req, now),
            ("GET", "/v1/finance/party-invoices") => self.fin_list_party(req, now),
            ("POST", "/v1/finance/party-invoices") => self.fin_create_party(req, now),
            ("GET", "/v1/finance/period-locks") => self.fin_list_locks(req, now),
            ("POST", "/v1/finance/period-locks") => self.fin_create_lock(req, now),
            ("GET", "/v1/franchise/partners") => self.fr_list_partners(req, now),
            ("POST", "/v1/franchise/partners") => self.fr_create_partner(req, now),
            ("POST", "/v1/franchise/royalties/run") => self.fr_run_royalty(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/finance/party-invoices/") {
                    if let Some(id) = rest.strip_suffix("/pay") {
                        if m == "POST" { return Some(self.fin_pay_party(req, id, now)); }
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn fin_list_ledger(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let entries: Vec<_> = self
            .tools
            .journal
            .iter()
            .filter(|j| oid.map_or(true, |x| j.outlet_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": entries.len(), "entries": entries }))
    }

    fn fin_post_ledger(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can("manage_finance") && !sess.role.is_global_access() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "FINANCE_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        let entry_date = v.get("entry_date").and_then(Value::as_str).unwrap_or("2026-12-30").to_owned();
        let month_key = month_key_from_date(&entry_date);
        let lines: Vec<LedgerLineRow> = v.get("lines").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        let entry = JournalEntryRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            month_key,
            entry_date,
            reference: v.get("reference").and_then(Value::as_str).unwrap_or("MANUAL").to_owned(),
            memo: v.get("memo").and_then(Value::as_str).unwrap_or("").to_owned(),
            lines,
            actor_id: sess.user_id.clone(),
            created_unix: now,
        };
        match self.tools.post_journal_entry(entry.clone()) {
            Ok(()) => {
                self.log_audit(&sess.user_id, "finance.journal_post", &entry.id, &outlet_id, now, &entry.reference);
                HttpResponse::json("201 Created", json!({ "entry": entry }))
            }
            Err("PERIOD_LOCKED") => HttpResponse::json("409 Conflict", json!({ "error": "PERIOD_LOCKED" })),
            Err(code) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
        }
    }

    fn fin_pnl(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let sales_paise: i64 = self
            .orders
            .values()
            .filter(|o| o.lifecycle.billing == BillingState::Paid && oid.map_or(true, |x| o.outlet_id == x))
            .map(|o| o.pricing.taxable_paise)
            .sum();
        let cash_exp_paise: i64 = self
            .cash_entries
            .iter()
            .filter(|c| c.direction == "out" && c.status != "rejected" && oid.map_or(true, |x| c.outlet_id == x))
            .map(|c| c.amount_paise)
            .sum();
        let util_paise: i64 = self
            .phase4
            .utilities
            .iter()
            .filter(|u| oid.map_or(true, |x| u.outlet_id == x))
            .filter_map(|u| u.total_cost_paise().ok())
            .sum();
        let payroll_paise: i64 = self
            .tools
            .payroll_runs
            .iter()
            .filter(|r| oid.map_or(true, |x| r.outlet_id == x))
            .map(|r| r.gross_paise)
            .sum();
        let dep_paise: i64 = self
            .phase4
            .assets
            .iter()
            .map(|a| a.accumulated_dep_paise)
            .sum();
        let net_profit_paise = sales_paise - cash_exp_paise - util_paise - payroll_paise - dep_paise;
        HttpResponse::json(
            "200 OK",
            json!({
                "revenue_paise": sales_paise,
                "cash_expenses_paise": cash_exp_paise,
                "utilities_paise": util_paise,
                "payroll_paise": payroll_paise,
                "depreciation_paise": dep_paise,
                "net_profit_paise": net_profit_paise,
            }),
        )
    }

    fn fin_list_budgets(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "budgets": self.tools.budgets.values().collect::<Vec<_>>() }))
    }

    fn fin_upsert_budget(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = BudgetRow {
            id: new_uuid_v7(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            month_key: v.get("month_key").and_then(Value::as_str).unwrap_or("2026-12").to_owned(),
            category: v.get("category").and_then(Value::as_str).unwrap_or("general").to_owned(),
            planned_paise: v.get("planned_paise").and_then(Value::as_i64).unwrap_or(0),
            actual_paise: v.get("actual_paise").and_then(Value::as_i64).unwrap_or(0),
        };
        let key = format!("{}:{}:{}", row.outlet_id, row.month_key, row.category);
        self.tools.budgets.insert(key, row.clone());
        HttpResponse::json("200 OK", json!({ "budget": row }))
    }

    fn fin_budget_variance(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let rows: Vec<_> = self
            .tools
            .budgets
            .values()
            .map(|b| json!({ "category": b.category, "month_key": b.month_key, "planned_paise": b.planned_paise, "actual_paise": b.actual_paise, "variance_paise": b.planned_paise - b.actual_paise }))
            .collect();
        HttpResponse::json("200 OK", json!({ "variance": rows }))
    }

    fn fin_list_party(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "party_invoices": self.tools.party_invoices.values().collect::<Vec<_>>() }))
    }

    fn fin_create_party(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = PartyInvoiceRow {
            id: new_uuid_v7(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            kind: v.get("kind").and_then(Value::as_str).unwrap_or("payable").to_owned(),
            party_name: v.get("party_name").and_then(Value::as_str).unwrap_or("Party").to_owned(),
            invoice_ref: v.get("invoice_ref").and_then(Value::as_str).unwrap_or("REF").to_owned(),
            amount_paise: v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0),
            paid_paise: 0,
            due_date: v.get("due_date").and_then(Value::as_str).unwrap_or("2027-01-15").to_owned(),
            status: "open".to_owned(),
        };
        self.tools.party_invoices.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "party_invoice": row }))
    }

    fn fin_pay_party(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amt = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        let Some(inv) = self.tools.party_invoices.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PARTY_INVOICE_NOT_FOUND" }));
        };
        if amt <= 0 || inv.paid_paise + amt > inv.amount_paise {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SETTLEMENT_AMOUNT" }));
        }
        inv.paid_paise += amt;
        inv.status = if inv.paid_paise == inv.amount_paise { "paid" } else { "partial" }.to_owned();
        let snap = inv.clone();
        self.log_audit(&sess.user_id, "finance.party_pay", id, &snap.outlet_id, now, &amt.to_string());
        HttpResponse::json("200 OK", json!({ "party_invoice": snap }))
    }

    fn fin_list_locks(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "locks": self.tools.period_locks.values().collect::<Vec<_>>() }))
    }

    fn fin_create_lock(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_lock_period() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PERIOD_LOCK_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        let month_key = v.get("month_key").and_then(Value::as_str).unwrap_or("2026-12").to_owned();
        let row = PeriodLockRow {
            outlet_id: outlet_id.clone(),
            month_key: month_key.clone(),
            locked_by: sess.user_id.clone(),
            locked_unix: now,
        };
        self.tools.period_locks.insert(format!("{outlet_id}:{month_key}"), row.clone());
        self.log_audit(&sess.user_id, "finance.period_lock", &month_key, &outlet_id, now, "locked");
        HttpResponse::json("201 Created", json!({ "lock": row }))
    }

    fn fr_list_partners(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "partners": self.tools.franchise_partners.values().collect::<Vec<_>>() }))
    }

    fn fr_create_partner(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = FranchisePartnerRow {
            id: new_uuid_v7(),
            partner_name: v.get("partner_name").and_then(Value::as_str).unwrap_or("Partner").to_owned(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-north").to_owned(),
            email: v.get("email").and_then(Value::as_str).unwrap_or("").to_owned(),
            royalty_bps: v.get("royalty_bps").and_then(Value::as_i64).unwrap_or(600).clamp(0, 5_000),
            active: true,
        };
        self.tools.franchise_partners.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "partner": row }))
    }

    fn fr_run_royalty(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let pid = v.get("partner_id").and_then(Value::as_str).unwrap_or("");
        let month_key = v.get("month_key").and_then(Value::as_str).unwrap_or("2026-12").to_owned();
        let Some(p) = self.tools.franchise_partners.get(pid).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PARTNER_NOT_FOUND" }));
        };
        let gross: i64 = self
            .orders
            .values()
            .filter(|o| o.outlet_id == p.outlet_id && o.lifecycle.billing == BillingState::Paid)
            .map(|o| o.pricing.taxable_paise)
            .sum();
        let royalty = ((i128::from(gross) * i128::from(p.royalty_bps)) / 10_000) as i64;
        let gst = compute_gst_paise(royalty, 1_800, false);
        let run = RoyaltyRunRow {
            id: new_uuid_v7(),
            partner_id: p.id,
            outlet_id: p.outlet_id,
            month_key,
            gross_sales_paise: gross,
            royalty_paise: royalty,
            gst_paise: gst.total_tax_paise,
            total_invoice_paise: gst.grand_total_paise,
        };
        self.tools.royalty_runs.push(run.clone());
        HttpResponse::json("201 Created", json!({ "royalty_run": run }))
    }
}
