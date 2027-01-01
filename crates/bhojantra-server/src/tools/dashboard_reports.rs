//! Live Dashboard KPIs, Sales/GST/Expense Reports & CWE-1236 Safe CSV Export.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ledger_math::BillingState;
use bhojantra_core::xlsx_io::sanitize_spreadsheet_cell;
use serde_json::json;
use std::collections::BTreeMap;

impl ServerState {
    pub(crate) fn dispatch_dashboard_reports(
        &self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/dashboard/summary") => self.tr_dashboard_summary(req, now),
            ("GET", "/v1/reports/sales") => self.tr_sales_report(req, now),
            ("GET", "/v1/reports/gst") => self.tr_gst_report(req, now),
            ("GET", "/v1/reports/expenses") => self.tr_expenses_report(req, now),
            ("GET", "/v1/reports/export.csv") => self.tr_export_csv(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn tr_dashboard_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let paid_orders: Vec<_> = self
            .orders
            .values()
            .filter(|o| oid.map_or(true, |x| o.outlet_id == x))
            .filter(|o| o.lifecycle.billing == BillingState::Paid)
            .collect();
        let net_sales_paise: i64 = paid_orders.iter().map(|o| o.pricing.taxable_paise).sum();
        let gst_payable_paise: i64 = paid_orders.iter().map(|o| o.pricing.total_tax_paise).sum();
        let gross_sales_paise: i64 = paid_orders.iter().map(|o| o.pricing.grand_total_paise).sum();
        let cash_expenses_paise: i64 = self
            .cash_entries
            .iter()
            .filter(|c| c.direction == "out" && c.status != "rejected" && oid.map_or(true, |x| c.outlet_id == x))
            .map(|c| c.amount_paise)
            .sum();
        let open_kds = self
            .orders
            .values()
            .filter(|o| oid.map_or(true, |x| o.outlet_id == x))
            .filter(|o| o.lifecycle.billing != BillingState::Voided && o.lifecycle.billing != BillingState::Paid)
            .count();
        let low_stock = self
            .tools
            .ingredients
            .values()
            .filter(|i| oid.map_or(true, |x| i.outlet_id == x) && i.stock_milli <= i.alert_milli)
            .count();
        let pending_approvals = self
            .tools
            .approvals
            .values()
            .filter(|a| a.status == "pending")
            .count();
        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": oid.unwrap_or("all"),
                "paid_orders_count": paid_orders.len(),
                "net_sales_paise": net_sales_paise,
                "gst_payable_paise": gst_payable_paise,
                "gross_sales_paise": gross_sales_paise,
                "cash_expenses_paise": cash_expenses_paise,
                "gross_profit_estimate_paise": net_sales_paise - cash_expenses_paise,
                "open_orders_count": open_kds,
                "low_stock_count": low_stock,
                "pending_approvals_count": pending_approvals,
                "active_employees_count": self.tools.employees.values().filter(|e| e.active).count(),
            }),
        )
    }

    fn tr_sales_report(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let date = query_param(req, "business_date");
        let mut by_method: BTreeMap<String, i64> = BTreeMap::new();
        let mut by_date: BTreeMap<String, i64> = BTreeMap::new();
        let mut total_paise = 0i64;
        let mut order_count = 0usize;
        for o in self.orders.values() {
            if o.lifecycle.billing != BillingState::Paid {
                continue;
            }
            if oid.is_some_and(|x| o.outlet_id != x) || date.is_some_and(|d| o.business_date != d) {
                continue;
            }
            order_count += 1;
            total_paise += o.pricing.grand_total_paise;
            *by_method.entry(o.payment_method.clone()).or_insert(0) += o.pricing.grand_total_paise;
            *by_date.entry(o.business_date.clone()).or_insert(0) += o.pricing.grand_total_paise;
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "order_count": order_count,
                "total_paise": total_paise,
                "by_payment_method": by_method,
                "by_business_date": by_date,
            }),
        )
    }

    fn tr_gst_report(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let mut taxable = 0i64;
        let mut cgst = 0i64;
        let mut sgst = 0i64;
        let mut igst = 0i64;
        let mut invoices = Vec::new();
        for o in self.orders.values() {
            if o.lifecycle.billing != BillingState::Paid { continue; }
            if oid.is_some_and(|x| o.outlet_id != x) { continue; }
            taxable += o.pricing.taxable_paise;
            cgst += o.pricing.cgst_paise;
            sgst += o.pricing.sgst_paise;
            igst += o.pricing.igst_paise;
            invoices.push(json!({
                "invoice_no": o.invoice_no,
                "business_date": o.business_date,
                "taxable_paise": o.pricing.taxable_paise,
                "cgst_paise": o.pricing.cgst_paise,
                "sgst_paise": o.pricing.sgst_paise,
                "igst_paise": o.pricing.igst_paise,
                "grand_total_paise": o.pricing.grand_total_paise,
            }));
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "gstin": self.tools.settings.gstin,
                "taxable_paise": taxable,
                "cgst_paise": cgst,
                "sgst_paise": sgst,
                "igst_paise": igst,
                "total_gst_paise": cgst + sgst + igst,
                "invoices": invoices,
            }),
        )
    }

    fn tr_expenses_report(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let mut by_cat: BTreeMap<String, i64> = BTreeMap::new();
        for c in &self.cash_entries {
            if c.direction == "out" && c.status != "rejected" {
                *by_cat.entry(c.category.clone()).or_insert(0) += c.amount_paise;
            }
        }
        let util_total: i64 = self
            .phase4
            .utilities
            .iter()
            .filter_map(|u| u.total_cost_paise().ok())
            .sum();
        if util_total > 0 {
            *by_cat.entry("utilities".to_owned()).or_insert(0) += util_total;
        }
        let total: i64 = by_cat.values().sum();
        HttpResponse::json("200 OK", json!({ "total_expenses_paise": total, "by_category": by_cat }))
    }

    fn tr_export_csv(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let mut csv = String::from("invoice_no,business_date,outlet_id,payment_method,taxable_inr,gst_inr,total_inr\n");
        for o in self.orders.values() {
            if o.lifecycle.billing != BillingState::Paid { continue; }
            let inv = sanitize_spreadsheet_cell(o.invoice_no.as_deref().unwrap_or(""));
            let pm = sanitize_spreadsheet_cell(&o.payment_method);
            csv.push_str(&format!(
                "\"{inv}\",\"{}\",\"{}\",\"{pm}\",{:.2},{:.2},{:.2}\n",
                o.business_date,
                o.outlet_id,
                o.pricing.taxable_paise as f64 / 100.0,
                o.pricing.total_tax_paise as f64 / 100.0,
                o.pricing.grand_total_paise as f64 / 100.0
            ));
        }
        HttpResponse::json("200 OK", json!({ "filename": "bhojantra-sales.csv", "csv": csv }))
    }
}
