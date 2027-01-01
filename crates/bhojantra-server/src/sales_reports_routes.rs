//! Enhanced Sales Reports Backend combining features from all reference repos:
//! - `GET /v1/reports/sales` (date range `from`/`to`, `outlet_id`, `payment_method`,
//!   totals + AOV + estimated cost/profit + by-method/by-date/by-outlet/by-IST-hour + invoice list)
//! - `GET /v1/reports/sales/categories` (category-wise sales rollup)
//! - `GET /v1/reports/sales/top-items?limit=20` (most-sold dishes with qty, revenue, share_bps)
//! - `GET /v1/reports/sales/monthly?year=2026` (12-month sales array)
//! - `GET /v1/reports/z-report?business_date=...&width=58|80` (control-byte-sanitized EOD Z-Report)
//! - `PATCH /v1/reports/bills/{order_id}` (Owner/Founder/Admin only: edit payment_method with reason;
//!   items and tax totals are strictly immutable)

use crate::backends::{HttpRequest, HttpResponse, StoredOrder, ServerState};
use crate::tools::query_param;
use bhojantra_core::brand;
use bhojantra_core::ledger_math::BillingState;
use chrono::{DateTime, Datelike, FixedOffset, Timelike, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Strips ASCII control bytes (`0x00..=0x1F`, `0x7F`, incl. `ESC`/`GS`) so untrusted
/// text can never inject raw printer commands into thermal Z-Reports.
pub fn sanitize_print_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn format_inr_ascii(paise: i64) -> String {
    let neg = paise < 0;
    let abs = paise.unsigned_abs();
    let sign = if neg { "-" } else { "" };
    format!("{sign}Rs.{}.{:02}", abs / 100, abs % 100)
}

fn pad_pair(left: &str, right: &str, width: usize) -> String {
    let l = sanitize_print_text(left, width);
    let r = sanitize_print_text(right, width);
    if l.len() + r.len() + 1 >= width {
        let keep_l = width.saturating_sub(r.len() + 1);
        format!("{} {r}", l.chars().take(keep_l).collect::<String>())
    } else {
        format!("{l}{}{r}", " ".repeat(width - l.len() - r.len()))
    }
}

impl ServerState {
    pub(crate) fn dispatch_sales_reports(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/reports/sales") => self.sr_sales(req, now),
            ("GET", "/v1/reports/sales/categories") => self.sr_categories(req, now),
            ("GET", "/v1/reports/sales/top-items") => self.sr_top_items(req, now),
            ("GET", "/v1/reports/sales/monthly") => self.sr_monthly(req, now),
            ("GET", "/v1/reports/z-report") => self.sr_z_report(req, now),
            _ => {
                if let Some(oid) = p.strip_prefix("/v1/reports/bills/") {
                    if m == "PATCH" && !oid.is_empty() {
                        return Some(self.sr_patch_bill(req, oid, now));
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn filtered_paid_orders(&self, req: &HttpRequest) -> Vec<&StoredOrder> {
        let oid = query_param(req, "outlet_id");
        let date = query_param(req, "business_date");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let pm = query_param(req, "payment_method").map(str::to_ascii_lowercase);

        self.orders
            .values()
            .filter(|o| o.lifecycle.billing == BillingState::Paid)
            .filter(|o| oid.map_or(true, |x| o.outlet_id == x))
            .filter(|o| date.map_or(true, |d| o.business_date == d))
            .filter(|o| from.map_or(true, |f| o.business_date.as_str() >= f))
            .filter(|o| to.map_or(true, |t| o.business_date.as_str() <= t))
            .filter(|o| pm.as_deref().map_or(true, |m| o.payment_method == m))
            .collect()
    }

    fn item_cost_paise(&self, item_name: &str) -> i64 {
        self.tools
            .menu_items
            .values()
            .find(|m| m.name.eq_ignore_ascii_case(item_name))
            .map_or(0, |m| m.cost_paise)
    }

    fn item_category_name(&self, item_name: &str) -> String {
        self.tools
            .menu_items
            .values()
            .find(|m| m.name.eq_ignore_ascii_case(item_name))
            .and_then(|m| self.tools.categories.get(&m.category_id))
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "Uncategorized".to_owned())
    }

    fn sr_sales(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let orders = self.filtered_paid_orders(req);
        let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        let mut by_method: BTreeMap<String, i64> = BTreeMap::new();
        let mut by_date: BTreeMap<String, i64> = BTreeMap::new();
        let mut by_outlet: BTreeMap<String, i64> = BTreeMap::new();
        let mut by_hour = [0i64; 24];
        let mut total_paise = 0i64;
        let mut taxable_paise = 0i64;
        let mut discount_paise = 0i64;
        let mut tax_paise = 0i64;
        let mut est_cost_paise = 0i64;
        let mut rows = Vec::with_capacity(orders.len());

        for o in &orders {
            total_paise += o.pricing.grand_total_paise;
            taxable_paise += o.pricing.taxable_paise;
            discount_paise += o.pricing.discount_paise;
            tax_paise += o.pricing.total_tax_paise;
            let cost: i64 = o.items.iter().map(|it| self.item_cost_paise(&it.item_name) * it.qty).sum();
            est_cost_paise += cost;
            *by_method.entry(o.payment_method.clone()).or_insert(0) += o.pricing.grand_total_paise;
            *by_date.entry(o.business_date.clone()).or_insert(0) += o.pricing.grand_total_paise;
            *by_outlet.entry(o.outlet_id.clone()).or_insert(0) += o.pricing.grand_total_paise;
            let dt = DateTime::<Utc>::from_timestamp(o.created_unix as i64, 0).unwrap_or_else(Utc::now);
            let hr = dt.with_timezone(&ist).hour() as usize;
            by_hour[hr % 24] += o.pricing.grand_total_paise;

            rows.push(json!({
                "id": o.id,
                "invoice_no": o.invoice_no,
                "outlet_id": o.outlet_id,
                "business_date": o.business_date,
                "payment_method": o.payment_method,
                "taxable_paise": o.pricing.taxable_paise,
                "discount_paise": o.pricing.discount_paise,
                "tax_paise": o.pricing.total_tax_paise,
                "grand_total_paise": o.pricing.grand_total_paise,
            }));
        }
        let order_count = orders.len();
        let aov_paise = if order_count > 0 { total_paise / order_count as i64 } else { 0 };
        let peak_hours: Vec<Value> = by_hour
            .iter()
            .enumerate()
            .map(|(h, &v)| json!({ "hour_ist": format!("{h:02}:00"), "total_paise": v }))
            .collect();

        HttpResponse::json(
            "200 OK",
            json!({
                "order_count": order_count,
                "total_paise": total_paise,
                "taxable_paise": taxable_paise,
                "discount_paise": discount_paise,
                "tax_paise": tax_paise,
                "estimated_cost_paise": est_cost_paise,
                "estimated_profit_paise": taxable_paise - est_cost_paise,
                "avg_order_value_paise": aov_paise,
                "by_payment_method": by_method,
                "by_business_date": by_date,
                "by_outlet": by_outlet,
                "by_hour_ist": peak_hours,
                "orders": rows,
            }),
        )
    }

    fn sr_categories(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let mut by_cat: BTreeMap<String, (i64, i64)> = BTreeMap::new(); // (qty, revenue_paise)
        for o in self.filtered_paid_orders(req) {
            for it in &o.items {
                let cat = self.item_category_name(&it.item_name);
                let slot = by_cat.entry(cat).or_insert((0, 0));
                slot.0 += it.qty;
                slot.1 += it.unit_price_paise * it.qty;
            }
        }
        let categories: Vec<Value> = by_cat
            .into_iter()
            .map(|(name, (qty, rev))| json!({ "category": name, "qty_sold": qty, "revenue_paise": rev }))
            .collect();
        HttpResponse::json("200 OK", json!({ "categories": categories }))
    }

    fn sr_top_items(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let limit = query_param(req, "limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(20)
            .clamp(1, 100);
        let mut by_item: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        let mut total_rev = 0i64;
        for o in self.filtered_paid_orders(req) {
            for it in &o.items {
                let line = it.unit_price_paise * it.qty;
                total_rev += line;
                let slot = by_item.entry(it.item_name.clone()).or_insert((0, 0));
                slot.0 += it.qty;
                slot.1 += line;
            }
        }
        let mut items: Vec<_> = by_item.into_iter().collect();
        items.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then_with(|| b.1 .0.cmp(&a.1 .0)));
        let list: Vec<Value> = items
            .into_iter()
            .take(limit)
            .map(|(name, (qty, rev))| {
                let share_bps = if total_rev > 0 {
                    ((i128::from(rev) * 10_000) / i128::from(total_rev)) as i64
                } else {
                    0
                };
                json!({ "item_name": name, "qty_sold": qty, "revenue_paise": rev, "share_bps": share_bps })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "total_revenue_paise": total_rev, "items": list }))
    }

    fn sr_monthly(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
        let default_year = DateTime::<Utc>::from_timestamp(now as i64, 0)
            .unwrap_or_else(Utc::now)
            .with_timezone(&ist)
            .year();
        let year = query_param(req, "year")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(default_year);
        let oid = query_param(req, "outlet_id");
        let mut sums = [(0usize, 0i64); 12];
        for o in self
            .orders
            .values()
            .filter(|o| o.lifecycle.billing == BillingState::Paid && oid.map_or(true, |x| o.outlet_id == x))
        {
            let prefix = format!("{year:04}-");
            if o.business_date.starts_with(&prefix) {
                if let Ok(m) = o.business_date[5..7].parse::<usize>() {
                    if (1..=12).contains(&m) {
                        sums[m - 1].0 += 1;
                        sums[m - 1].1 += o.pricing.grand_total_paise;
                    }
                }
            }
        }
        let months: Vec<Value> = sums
            .iter()
            .enumerate()
            .map(|(i, &(cnt, amt))| json!({ "month": i + 1, "order_count": cnt, "total_paise": amt }))
            .collect();
        HttpResponse::json("200 OK", json!({ "year": year, "months": months }))
    }

    fn sr_z_report(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let width_cols = if query_param(req, "width") == Some("58") { 32 } else { 48 };
        let bdate = query_param(req, "business_date").unwrap_or("ALL");
        let oid = query_param(req, "outlet_id");
        let rule = "-".repeat(width_cols);
        let mut lines = vec![
            brand::APP_NAME.to_owned(),
            format!("END-OF-DAY Z-REPORT ({})", sanitize_print_text(bdate, 16)),
            rule.clone(),
        ];
        let mut grand_sales = 0i64;
        let mut grand_tax = 0i64;
        let mut grand_exp = 0i64;
        for out in self.outlets.values().filter(|x| oid.map_or(true, |o| x.id == o)) {
            let sales: i64 = self
                .orders
                .values()
                .filter(|o| o.outlet_id == out.id && o.lifecycle.billing == BillingState::Paid)
                .filter(|o| bdate == "ALL" || o.business_date == bdate)
                .map(|o| o.pricing.grand_total_paise)
                .sum();
            let tax: i64 = self
                .orders
                .values()
                .filter(|o| o.outlet_id == out.id && o.lifecycle.billing == BillingState::Paid)
                .filter(|o| bdate == "ALL" || o.business_date == bdate)
                .map(|o| o.pricing.total_tax_paise)
                .sum();
            let exp: i64 = self
                .cash_entries
                .iter()
                .filter(|c| c.outlet_id == out.id && c.direction == "out" && c.status != "rejected")
                .map(|c| c.amount_paise)
                .sum();
            grand_sales += sales;
            grand_tax += tax;
            grand_exp += exp;
            lines.push(sanitize_print_text(&format!("{} ({})", out.name, out.code), width_cols));
            lines.push(pad_pair("Sales", &format_inr_ascii(sales), width_cols));
            lines.push(pad_pair("GST", &format_inr_ascii(tax), width_cols));
            lines.push(pad_pair("Expenses", &format_inr_ascii(exp), width_cols));
        }
        lines.push(rule);
        lines.push(pad_pair("TOTAL SALES", &format_inr_ascii(grand_sales), width_cols));
        lines.push(pad_pair("TOTAL GST", &format_inr_ascii(grand_tax), width_cols));
        lines.push(pad_pair("TOTAL EXP", &format_inr_ascii(grand_exp), width_cols));
        HttpResponse::json(
            "200 OK",
            json!({
                "width_cols": width_cols,
                "business_date": bdate,
                "total_sales_paise": grand_sales,
                "total_gst_paise": grand_tax,
                "total_expenses_paise": grand_exp,
                "text": lines.join("\n"),
            }),
        )
    }

    /// Corrects payment method on a paid bill (strictly Owner/Founder/Admin; items/tax immutable).
    fn sr_patch_bill(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OWNER_OR_ADMIN_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("").trim();
        if reason.len() < 3 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "REASON_MIN_3_CHARS" }));
        }
        let Some(order) = self.orders.get_mut(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        let old_pm = order.payment_method.clone();
        if let Some(new_pm) = v.get("payment_method").and_then(Value::as_str) {
            let pm = new_pm.to_ascii_lowercase();
            if !matches!(pm.as_str(), "cash" | "upi" | "card" | "split" | "other") {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PAYMENT_METHOD" }));
            }
            order.payment_method = pm;
        }
        let new_pm = order.payment_method.clone();
        let oid = order.outlet_id.clone();
        self.log_audit(
            &sess.user_id,
            "bill.payment_method_corrected",
            order_id,
            &oid,
            now,
            &format!("{old_pm}->{new_pm} reason={reason}"),
        );
        HttpResponse::json(
            "200 OK",
            json!({ "ok": true, "order_id": order_id, "payment_method": new_pm }),
        )
    }
}
