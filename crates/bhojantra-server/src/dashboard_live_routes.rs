//! Live Management Dashboard Backend combining best features from all reference repos:
//! - `GET /v1/dashboard/summary` (sales, GST CGST/SGST/IGST, discounts, expenses, payroll, utilities,
//!   net profit, tables, kitchen queue, payment breakdown, staff on duty, pending approvals across
//!   cash/leaves/ops/devices, low stock, last 10 sold items, & period comparison)
//! - `GET /v1/dashboard/trends?days=14` (daily revenue/expense series with integer `0..=100` `bar_pct`)
//! - `GET /v1/dashboard/red-flags` (prioritized CRITICAL/WARNING/INFO operational alerts feed)
//! - `GET /v1/dashboard/aging` (AP/AR `0-30` / `31-60` / `60+` / `overdue` integer-paise buckets)
//! - `GET /v1/dashboard/cadence` (Daily/Weekly/Monthly/Quarterly operating cadence checklist)
//! - `GET` / `PUT /v1/dashboard/preferences` (per-user widget layout preferences, read-only on figures)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ledger_math::{business_date_ist, AcceptanceState, BillingState, KotState};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardPrefs {
    pub visible_widgets: Vec<String>,
    pub compact_mode: bool,
}

impl Default for DashboardPrefs {
    fn default() -> Self {
        Self {
            visible_widgets: vec![
                "sales".into(),
                "gst".into(),
                "profit".into(),
                "orders".into(),
                "kitchen".into(),
                "tables".into(),
                "stock".into(),
                "approvals".into(),
                "staff".into(),
            ],
            compact_mode: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct AgingSummary {
    pub due_0_30_paise: i64,
    pub due_31_60_paise: i64,
    pub due_60_plus_paise: i64,
    pub overdue_paise: i64,
    pub open_count: usize,
}

fn bucket_due_date(summary: &mut AgingSummary, due_iso: &str, today: NaiveDate, rem: i64) {
    let Ok(due) = NaiveDate::parse_from_str(due_iso.trim(), "%Y-%m-%d") else {
        summary.due_0_30_paise = summary.due_0_30_paise.saturating_add(rem);
        return;
    };
    let delta = (due - today).num_days();
    if delta < 0 {
        summary.overdue_paise = summary.overdue_paise.saturating_add(rem);
    } else if delta <= 30 {
        summary.due_0_30_paise = summary.due_0_30_paise.saturating_add(rem);
    } else if delta <= 60 {
        summary.due_31_60_paise = summary.due_31_60_paise.saturating_add(rem);
    } else {
        summary.due_60_plus_paise = summary.due_60_plus_paise.saturating_add(rem);
    }
}

fn build_bar_pct(points: &[(String, i64)]) -> Vec<Value> {
    let max_val = points.iter().map(|(_, v)| (*v).max(0)).max().unwrap_or(0);
    points
        .iter()
        .map(|(label, val)| {
            let safe = (*val).max(0);
            let pct = if max_val == 0 {
                0u8
            } else {
                ((i128::from(safe) * 100) / i128::from(max_val)).clamp(0, 100) as u8
            };
            json!({ "date": label, "amount_paise": safe, "bar_pct": pct })
        })
        .collect()
}

fn today_ist(now_unix: u64) -> NaiveDate {
    let dt = DateTime::<Utc>::from_timestamp(now_unix as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, 0)
}

impl ServerState {
    pub(crate) fn dispatch_dashboard_live(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/dashboard/summary") => self.dl_summary(req, now),
            ("GET", "/v1/dashboard/trends") => self.dl_trends(req, now),
            ("GET", "/v1/dashboard/red-flags") => self.dl_red_flags(req, now),
            ("GET", "/v1/dashboard/aging") => self.dl_aging(req, now),
            ("GET", "/v1/dashboard/cadence") => self.dl_cadence(req, now),
            ("GET", "/v1/dashboard/preferences") => self.dl_get_prefs(req, now),
            ("PUT", "/v1/dashboard/preferences") => self.dl_put_prefs(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn compute_aging_summaries(&self, today: NaiveDate) -> (AgingSummary, AgingSummary) {
        let mut ap = AgingSummary::default();
        let mut ar = AgingSummary::default();
        for inv in self.tools.party_invoices.values() {
            if inv.status == "paid" {
                continue;
            }
            let rem = inv.amount_paise.saturating_sub(inv.paid_paise).max(0);
            if rem == 0 {
                continue;
            }
            if inv.kind == "payable" {
                ap.open_count += 1;
                bucket_due_date(&mut ap, &inv.due_date, today, rem);
            } else {
                ar.open_count += 1;
                bucket_due_date(&mut ar, &inv.due_date, today, rem);
            }
        }
        (ap, ar)
    }

    fn dl_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let oid = query_param(req, "outlet_id");
        let period = query_param(req, "period").unwrap_or("all");
        let window_secs: Option<u64> = match period {
            "today" => Some(86_400),
            "week" => Some(7 * 86_400),
            "month" => Some(30 * 86_400),
            _ => None,
        };
        let cur_start = window_secs.map_or(0, |w| now.saturating_sub(w));
        let prev_start = window_secs.map_or(0, |w| cur_start.saturating_sub(w));

        let mut net_sales = 0i64;
        let mut prev_net_sales = 0i64;
        let mut cgst = 0i64;
        let mut sgst = 0i64;
        let mut igst = 0i64;
        let mut gross_sales = 0i64;
        let mut discount_total = 0i64;
        let mut paid_count = 0usize;
        let mut open_orders = 0usize;
        let mut by_method: BTreeMap<String, i64> = BTreeMap::new();
        let mut kds_new = 0usize;
        let mut kds_accepted = 0usize;
        let mut kds_preparing = 0usize;
        let mut kds_ready = 0usize;

        for o in self.orders.values() {
            if oid.is_some_and(|x| o.outlet_id != x) {
                continue;
            }
            if o.lifecycle.billing == BillingState::Paid {
                if o.created_unix >= cur_start {
                    paid_count += 1;
                    net_sales += o.pricing.taxable_paise;
                    cgst += o.pricing.cgst_paise;
                    sgst += o.pricing.sgst_paise;
                    igst += o.pricing.igst_paise;
                    gross_sales += o.pricing.grand_total_paise;
                    discount_total += o.pricing.discount_paise;
                    *by_method.entry(o.payment_method.clone()).or_insert(0) += o.pricing.grand_total_paise;
                } else if window_secs.is_some() && o.created_unix >= prev_start {
                    prev_net_sales += o.pricing.taxable_paise;
                }
            } else if o.lifecycle.billing != BillingState::Voided {
                open_orders += 1;
                if o.lifecycle.acceptance == AcceptanceState::Pending {
                    kds_new += 1;
                } else {
                    match o.lifecycle.kot {
                        KotState::NotSent | KotState::Sent | KotState::ReprintRequested => kds_accepted += 1,
                        KotState::Preparing => kds_preparing += 1,
                        KotState::Ready => kds_ready += 1,
                        KotState::Served => {}
                    }
                }
            }
        }
        let gst_payable = cgst + sgst + igst;
        let cash_expenses: i64 = self
            .cash_entries
            .iter()
            .filter(|c| c.direction == "out" && c.status != "rejected" && c.created_unix >= cur_start && oid.map_or(true, |x| c.outlet_id == x))
            .map(|c| c.amount_paise)
            .sum();
        let utilities: i64 = self
            .phase4
            .utilities
            .iter()
            .filter(|u| oid.map_or(true, |x| u.outlet_id == x))
            .filter_map(|u| u.total_cost_paise().ok())
            .sum();
        let payroll: i64 = self
            .tools
            .payroll_runs
            .iter()
            .filter(|r| oid.map_or(true, |x| r.outlet_id == x))
            .map(|r| r.gross_paise)
            .sum();
        let low_stock = self
            .tools
            .ingredients
            .values()
            .filter(|i| oid.map_or(true, |x| i.outlet_id == x) && i.stock_milli <= i.alert_milli)
            .count();
        let pending_ops = self.tools.approvals.values().filter(|a| a.status == "pending").count();
        let pending_cash = self.cash_entries.iter().filter(|c| c.status == "pending").count();
        let pending_leaves = self.tools.leaves.values().filter(|l| l.status == "pending").count();
        let pending_devices = self.att_qr.devices.values().filter(|d| d.status == "pending_approval").count();
        let pending_approvals = pending_ops + pending_cash + pending_leaves + pending_devices;
        let active_staff = self.tools.employees.values().filter(|e| e.active && oid.map_or(true, |x| e.outlet_id == x)).count();
        let on_duty_staff = self.att_qr.shifts.values().filter(|s| s.check_out_unix.is_none() && oid.map_or(true, |x| s.outlet_id == x)).count();
        let tables_occupied = self.tools.tables.values().filter(|t| t.occupied && oid.map_or(true, |x| t.outlet_id == x)).count();
        let tables_available = self.tools.tables.values().filter(|t| !t.occupied && oid.map_or(true, |x| t.outlet_id == x)).count();

        let mut last_sold: Vec<Value> = Vec::new();
        for o in self.orders.values().rev().filter(|o| o.lifecycle.billing == BillingState::Paid && oid.map_or(true, |x| o.outlet_id == x)) {
            for it in &o.items {
                if last_sold.len() >= 10 {
                    break;
                }
                last_sold.push(json!({
                    "invoice_no": o.invoice_no,
                    "item_name": it.item_name,
                    "qty": it.qty,
                    "unit_price_paise": it.unit_price_paise,
                }));
            }
            if last_sold.len() >= 10 {
                break;
            }
        }

        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": oid.unwrap_or("all"),
                "period": period,
                "paid_orders_count": paid_count,
                "net_sales_paise": net_sales,
                "prev_net_sales_paise": prev_net_sales,
                "discounts_paise": discount_total,
                "cgst_paise": cgst,
                "sgst_paise": sgst,
                "igst_paise": igst,
                "gst_payable_paise": gst_payable,
                "gross_sales_paise": gross_sales,
                "cash_expenses_paise": cash_expenses,
                "utilities_paise": utilities,
                "payroll_paise": payroll,
                "gross_profit_estimate_paise": net_sales - cash_expenses,
                "net_profit_paise": net_sales - cash_expenses - utilities - payroll,
                "open_orders_count": open_orders,
                "kitchen_queue": { "new": kds_new, "accepted": kds_accepted, "preparing": kds_preparing, "ready": kds_ready },
                "tables": { "occupied": tables_occupied, "available": tables_available },
                "low_stock_count": low_stock,
                "pending_approvals_count": pending_approvals,
                "approvals_breakdown": {
                    "ops": pending_ops,
                    "cash": pending_cash,
                    "leaves": pending_leaves,
                    "devices": pending_devices,
                },
                "active_employees_count": active_staff,
                "staff_on_duty_count": on_duty_staff,
                "customers_count": self.tools.customers.len(),
                "by_payment_method": by_method,
                "last_sold_items": last_sold,
            }),
        )
    }

    fn dl_trends(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let oid = query_param(req, "outlet_id");
        let days = query_param(req, "days")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(14)
            .clamp(1, 90);
        let today = today_ist(now);
        let mut rev_by_day: BTreeMap<String, i64> = BTreeMap::new();
        let mut exp_by_day: BTreeMap<String, i64> = BTreeMap::new();
        for i in (0..days).rev() {
            let d = (today - chrono::Duration::days(i)).to_string();
            rev_by_day.insert(d.clone(), 0);
            exp_by_day.insert(d, 0);
        }
        for o in self.orders.values().filter(|o| o.lifecycle.billing == BillingState::Paid && oid.map_or(true, |x| o.outlet_id == x)) {
            if let Some(slot) = rev_by_day.get_mut(&o.business_date) {
                *slot += o.pricing.grand_total_paise;
            }
        }
        for c in self.cash_entries.iter().filter(|c| c.direction == "out" && c.status != "rejected" && oid.map_or(true, |x| c.outlet_id == x)) {
            let d = today_ist(c.created_unix).to_string();
            if let Some(slot) = exp_by_day.get_mut(&d) {
                *slot += c.amount_paise;
            }
        }
        let rev_pts: Vec<_> = rev_by_day.into_iter().collect();
        let exp_pts: Vec<_> = exp_by_day.into_iter().collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "days": days,
                "revenue": build_bar_pct(&rev_pts),
                "expenses": build_bar_pct(&exp_pts),
            }),
        )
    }

    fn dl_red_flags(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let oid = query_param(req, "outlet_id");
        let mut flags: Vec<Value> = Vec::new();
        for ing in self.tools.ingredients.values().filter(|i| oid.map_or(true, |x| i.outlet_id == x) && i.stock_milli <= i.alert_milli) {
            flags.push(json!({
                "severity": if ing.stock_milli == 0 { "CRITICAL" } else { "WARNING" },
                "category": "Stock",
                "outlet_id": ing.outlet_id,
                "summary": format!("{} ({}) low stock: {} / {} {}", ing.name, ing.sku, ing.stock_milli, ing.alert_milli, ing.unit),
            }));
        }
        for c in self.cash_entries.iter().filter(|c| c.status == "pending" && c.amount_paise > 50_000) {
            flags.push(json!({
                "severity": "CRITICAL",
                "category": "Cash Approval",
                "outlet_id": c.outlet_id,
                "summary": format!("Pending {} cash entry ({} paise) exceeds ₹500 threshold", c.category, c.amount_paise),
            }));
        }
        for j in self.outbox.jobs.iter().filter(|j| j.alert_triggered) {
            flags.push(json!({
                "severity": "WARNING",
                "category": "Outbox Alert",
                "outlet_id": "all",
                "summary": format!("Failed {} alert for {} ({} attempts)", j.channel, j.reference, j.attempts),
            }));
        }
        let (ap, ar) = self.compute_aging_summaries(today_ist(now));
        if ap.overdue_paise > 0 {
            flags.push(json!({ "severity": "WARNING", "category": "Overdue Payable", "outlet_id": "all", "summary": format!("AP overdue: {} paise", ap.overdue_paise) }));
        }
        if ar.overdue_paise > 0 {
            flags.push(json!({ "severity": "INFO", "category": "Overdue Receivable", "outlet_id": "all", "summary": format!("AR overdue: {} paise", ar.overdue_paise) }));
        }
        flags.sort_by_key(|f| match f["severity"].as_str() {
            Some("CRITICAL") => 0,
            Some("WARNING") => 1,
            _ => 2,
        });
        HttpResponse::json("200 OK", json!({ "count": flags.len(), "flags": flags }))
    }

    fn dl_aging(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let (payables, receivables) = self.compute_aging_summaries(today_ist(now));
        HttpResponse::json("200 OK", json!({ "payables": payables, "receivables": receivables }))
    }

    fn dl_cadence(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let pending_approvals = self.tools.approvals.values().filter(|a| a.status == "pending").count()
            + self.cash_entries.iter().filter(|c| c.status == "pending").count();
        let (ap, ar) = self.compute_aging_summaries(today_ist(now));
        let critical_stock = self.tools.ingredients.values().filter(|i| i.stock_milli == 0).count();
        let checklist = vec![
            json!({ "cadence": "DAILY", "title": "Clear pending approvals & out-of-stock alerts", "done": pending_approvals == 0 && critical_stock == 0, "detail": format!("{pending_approvals} approvals, {critical_stock} zero-stock") }),
            json!({ "cadence": "WEEKLY", "title": "Follow up overdue payables & receivables", "done": ap.overdue_paise == 0 && ar.overdue_paise == 0, "detail": format!("AP overdue {} p · AR overdue {} p", ap.overdue_paise, ar.overdue_paise) }),
            json!({ "cadence": "MONTHLY", "title": "Verify encrypted backups & lock closed month", "done": !self.backups.is_empty() && !self.tools.period_locks.is_empty(), "detail": format!("{} backups, {} locked period(s)", self.backups.len(), self.tools.period_locks.len()) }),
            json!({ "cadence": "QUARTERLY", "title": "Run dry-run backup restore drill & rotate keys", "done": false, "detail": "Use POST /v1/backups/restore with dry_run:true" }),
        ];
        HttpResponse::json("200 OK", json!({ "cadence": checklist }))
    }

    fn dl_get_prefs(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let prefs = self
            .dashboard_prefs
            .get(&sess.user_id)
            .cloned()
            .unwrap_or_default();
        HttpResponse::json("200 OK", json!({ "preferences": prefs }))
    }

    fn dl_put_prefs(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(mut prefs) = serde_json::from_slice::<DashboardPrefs>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_PREFS" }));
        };
        prefs.visible_widgets.truncate(20);
        self.dashboard_prefs.insert(sess.user_id, prefs.clone());
        HttpResponse::json("200 OK", json!({ "preferences": prefs }))
    }
}
