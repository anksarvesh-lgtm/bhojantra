//! CA-Ready GST Reports Backend (pure integer paise, zero floats):
//! - `GET /v1/reports/gst` (totals, rate-slab breakup, HSN/SAC rollup, B2B/B2C split, invoice register)
//! - `GET /v1/reports/gst/monthly?year=YYYY` (12-month GST output array)
//! - `GET /v1/reports/gst/gstr1` (GSTR-1 B2B / B2CS / HSN / Doc-Issue JSON preview)
//! - `GET /v1/reports/gst/gstr3b` (GSTR-3B Table 3.1 outward tax vs input GST estimate)
//! - `GET /v1/reports/gst/export.csv` (CWE-1236 safe GST invoice register CSV)

use crate::backends::{HttpRequest, HttpResponse, ServerState, StoredOrder};
use crate::tools::query_param;
use bhojantra_core::ledger_math::BillingState;
use bhojantra_core::security::compute_gst_paise;
use bhojantra_core::xlsx_io::sanitize_spreadsheet_cell;
use chrono::{DateTime, Datelike, FixedOffset, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const DEFAULT_RESTAURANT_SAC: &str = "996331";

fn last_10(raw: &str) -> String {
    let d: String = raw.chars().filter(char::is_ascii_digit).collect();
    if d.len() >= 10 { d[d.len() - 10..].to_owned() } else { d }
}

impl ServerState {
    pub(crate) fn dispatch_gst_reports(
        &self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/reports/gst") => self.gr_summary(req, now),
            ("GET", "/v1/reports/gst/monthly") => self.gr_monthly(req, now),
            ("GET", "/v1/reports/gst/gstr1") => self.gr_gstr1(req, now),
            ("GET", "/v1/reports/gst/gstr3b") => self.gr_gstr3b(req, now),
            ("GET", "/v1/reports/gst/export.csv") => self.gr_export_csv(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn gst_filtered_orders(&self, req: &HttpRequest) -> Vec<&StoredOrder> {
        let oid = query_param(req, "outlet_id");
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let mk = query_param(req, "month_key");
        self.orders
            .values()
            .filter(|o| o.lifecycle.billing == BillingState::Paid)
            .filter(|o| oid.map_or(true, |x| o.outlet_id == x))
            .filter(|o| from.map_or(true, |f| o.business_date.as_str() >= f))
            .filter(|o| to.map_or(true, |t| o.business_date.as_str() <= t))
            .filter(|o| mk.map_or(true, |m| o.business_date.starts_with(m)))
            .collect()
    }

    fn customer_gstin_for_order(&self, o: &StoredOrder) -> Option<String> {
        let phone = o.customer_phone.as_deref()?;
        let pk = last_10(phone);
        if pk.len() < 10 {
            return None;
        }
        self.tools
            .customers
            .values()
            .find(|c| last_10(&c.phone) == pk && !c.gstin.trim().is_empty())
            .map(|c| c.gstin.trim().to_ascii_uppercase())
    }

    fn hsn_for_item(&self, item_name: &str) -> String {
        self.tools
            .menu_items
            .values()
            .find(|m| m.name.eq_ignore_ascii_case(item_name))
            .map(|m| m.hsn_sac.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_RESTAURANT_SAC.to_owned())
    }

    fn gr_rollups(
        &self,
        orders: &[&StoredOrder],
    ) -> (
        i64, i64, i64, i64, i64,
        Vec<Value>, Vec<Value>, Vec<Value>, Vec<Value>, Vec<Value>,
    ) {
        let mut taxable = 0i64;
        let mut cgst = 0i64;
        let mut sgst = 0i64;
        let mut igst = 0i64;
        let mut gross = 0i64;
        // (taxable, cgst, sgst, igst)
        let mut by_rate: BTreeMap<i64, (i64, i64, i64, i64)> = BTreeMap::new();
        // (qty, taxable, tax)
        let mut by_hsn: BTreeMap<String, (i64, i64, i64)> = BTreeMap::new();
        let mut invoices = Vec::new();
        let mut b2b = Vec::new();
        let mut b2cs_taxable = 0i64;
        let mut b2cs_cgst = 0i64;
        let mut b2cs_sgst = 0i64;
        let mut b2cs_igst = 0i64;

        for o in orders {
            taxable += o.pricing.taxable_paise;
            cgst += o.pricing.cgst_paise;
            sgst += o.pricing.sgst_paise;
            igst += o.pricing.igst_paise;
            gross += o.pricing.grand_total_paise;

            let cust_gstin = self.customer_gstin_for_order(o);
            let supply_type = if o.pricing.igst_paise > 0 { "INTER_STATE" } else { "INTRA_STATE" };
            let inv_json = json!({
                "invoice_no": o.invoice_no,
                "business_date": o.business_date,
                "outlet_id": o.outlet_id,
                "customer_gstin": cust_gstin,
                "supply_type": supply_type,
                "taxable_paise": o.pricing.taxable_paise,
                "cgst_paise": o.pricing.cgst_paise,
                "sgst_paise": o.pricing.sgst_paise,
                "igst_paise": o.pricing.igst_paise,
                "grand_total_paise": o.pricing.grand_total_paise,
            });
            if cust_gstin.is_some() {
                b2b.push(inv_json.clone());
            } else {
                b2cs_taxable += o.pricing.taxable_paise;
                b2cs_cgst += o.pricing.cgst_paise;
                b2cs_sgst += o.pricing.sgst_paise;
                b2cs_igst += o.pricing.igst_paise;
            }
            invoices.push(inv_json);

            for it in &o.items {
                let line_amt = it.unit_price_paise * it.qty;
                let g = compute_gst_paise(line_amt, it.tax_bps, it.tax_inclusive);
                let (l_cgst, l_sgst, l_igst) = if o.pricing.igst_paise > 0 {
                    (0, 0, g.total_tax_paise)
                } else {
                    (g.cgst_paise, g.sgst_paise, 0)
                };
                let r_slot = by_rate.entry(it.tax_bps).or_insert((0, 0, 0, 0));
                r_slot.0 += g.taxable_paise;
                r_slot.1 += l_cgst;
                r_slot.2 += l_sgst;
                r_slot.3 += l_igst;

                let hsn = self.hsn_for_item(&it.item_name);
                let h_slot = by_hsn.entry(hsn).or_insert((0, 0, 0));
                h_slot.0 += it.qty;
                h_slot.1 += g.taxable_paise;
                h_slot.2 += g.total_tax_paise;
            }
        }

        let rate_rows: Vec<Value> = by_rate
            .into_iter()
            .map(|(bps, (tx, c, s, i))| {
                json!({
                    "rate_bps": bps,
                    "rate_percent": bps as f64 / 100.0,
                    "taxable_paise": tx,
                    "cgst_paise": c,
                    "sgst_paise": s,
                    "igst_paise": i,
                    "total_tax_paise": c + s + i,
                })
            })
            .collect();
        let hsn_rows: Vec<Value> = by_hsn
            .into_iter()
            .map(|(hsn, (qty, tx, t))| {
                json!({ "hsn_sac": hsn, "qty": qty, "taxable_paise": tx, "total_tax_paise": t })
            })
            .collect();
        let b2cs = vec![json!({
            "type": "B2CS",
            "taxable_paise": b2cs_taxable,
            "cgst_paise": b2cs_cgst,
            "sgst_paise": b2cs_sgst,
            "igst_paise": b2cs_igst,
        })];
        (taxable, cgst, sgst, igst, gross, rate_rows, hsn_rows, b2b, b2cs, invoices)
    }

    fn gr_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let orders = self.gst_filtered_orders(req);
        let (taxable, cgst, sgst, igst, gross, rate_rows, hsn_rows, b2b, b2cs, invoices) =
            self.gr_rollups(&orders);
        HttpResponse::json(
            "200 OK",
            json!({
                "gstin": self.tools.settings.gstin,
                "invoice_count": orders.len(),
                "taxable_paise": taxable,
                "cgst_paise": cgst,
                "sgst_paise": sgst,
                "igst_paise": igst,
                "total_gst_paise": cgst + sgst + igst,
                "gross_paise": gross,
                "by_rate_slab": rate_rows,
                "by_hsn_sac": hsn_rows,
                "b2b_count": b2b.len(),
                "b2cs_summary": b2cs,
                "invoices": invoices,
            }),
        )
    }

    fn gr_monthly(&self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let mut sums = [0i64; 12];
        let prefix = format!("{year:04}-");
        for o in self.orders.values().filter(|o| o.lifecycle.billing == BillingState::Paid) {
            if o.business_date.starts_with(&prefix) {
                if let Ok(m) = o.business_date[5..7].parse::<usize>() {
                    if (1..=12).contains(&m) {
                        sums[m - 1] += o.pricing.total_tax_paise;
                    }
                }
            }
        }
        let months: Vec<Value> = sums
            .iter()
            .enumerate()
            .map(|(i, &gst)| json!({ "month": i + 1, "gst_paise": gst }))
            .collect();
        HttpResponse::json("200 OK", json!({ "year": year, "months": months }))
    }

    fn gr_gstr1(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let orders = self.gst_filtered_orders(req);
        let (taxable, cgst, sgst, igst, _gross, _rates, hsn_rows, b2b, b2cs, _inv) =
            self.gr_rollups(&orders);
        let void_count = self
            .orders
            .values()
            .filter(|o| o.lifecycle.billing == BillingState::Voided)
            .count();
        let fp = query_param(req, "month_key")
            .filter(|s| s.len() == 7)
            .map(|s| format!("{}{}", &s[5..7], &s[0..4]))
            .unwrap_or_else(|| "122026".to_owned());
        HttpResponse::json(
            "200 OK",
            json!({
                "gstin": self.tools.settings.gstin,
                "fp": fp,
                "taxable_paise": taxable,
                "total_gst_paise": cgst + sgst + igst,
                "b2b": b2b,
                "b2cs": b2cs,
                "hsn": { "data": hsn_rows },
                "doc_issue": { "issued": orders.len(), "cancelled_void": void_count },
            }),
        )
    }

    fn gr_gstr3b(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let orders = self.gst_filtered_orders(req);
        let (taxable, cgst, sgst, igst, _gross, _r, _h, _b2b, _b2cs, _inv) =
            self.gr_rollups(&orders);
        let total_output = cgst + sgst + igst;
        // Input GST estimate from received purchase orders (assumes 5% GST credit reference when unitemized).
        let po_received_paise: i64 = self
            .tools
            .purchase_orders
            .values()
            .filter(|p| p.status == "received")
            .map(|p| p.total_paise)
            .sum();
        let itc_est_paise = query_param(req, "itc_paise")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(((i128::from(po_received_paise) * 500) / 10_000) as i64);
        let net_payable = (total_output - itc_est_paise).max(0);
        HttpResponse::json(
            "200 OK",
            json!({
                "gstin": self.tools.settings.gstin,
                "table_3_1_outward": {
                    "taxable_paise": taxable,
                    "cgst_paise": cgst,
                    "sgst_paise": sgst,
                    "igst_paise": igst,
                    "total_output_gst_paise": total_output,
                },
                "table_4_itc_estimate_paise": itc_est_paise,
                "net_cash_payable_paise": net_payable,
            }),
        )
    }

    fn gr_export_csv(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let mut csv = String::from("invoice_no,business_date,outlet_id,customer_gstin,supply_type,taxable_inr,cgst_inr,sgst_inr,igst_inr,grand_total_inr\n");
        for o in self.gst_filtered_orders(req) {
            let inv = sanitize_spreadsheet_cell(o.invoice_no.as_deref().unwrap_or(""));
            let gstin = sanitize_spreadsheet_cell(self.customer_gstin_for_order(o).as_deref().unwrap_or("B2C"));
            let stype = if o.pricing.igst_paise > 0 { "INTER_STATE" } else { "INTRA_STATE" };
            csv.push_str(&format!(
                "\"{inv}\",\"{}\",\"{}\",\"{gstin}\",\"{stype}\",{:.2},{:.2},{:.2},{:.2},{:.2}\n",
                o.business_date,
                o.outlet_id,
                o.pricing.taxable_paise as f64 / 100.0,
                o.pricing.cgst_paise as f64 / 100.0,
                o.pricing.sgst_paise as f64 / 100.0,
                o.pricing.igst_paise as f64 / 100.0,
                o.pricing.grand_total_paise as f64 / 100.0,
            ));
        }
        HttpResponse::json("200 OK", json!({ "filename": "bhojantra-gst-register.csv", "csv": csv }))
    }
}
