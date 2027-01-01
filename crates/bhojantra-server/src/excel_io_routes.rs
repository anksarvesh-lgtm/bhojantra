//! Excel (`.xlsx`) Import/Export Hub & Staged Preview → Confirm → Undo-Reversal Pipeline.
//! Security & integrity:
//! - Pure-Rust OOXML `.xlsx` writer & parser (`bhojantra-core::xlsx_io`), zero macros/XXE/formulas
//! - Hard limits: <= 5 MB file, <= 2,000 data rows on import, <= 5,000 rows on export, INR 1 Cr cap
//! - Staged preview validates every row BEFORE mutating live tables (zero blind writes)
//! - Cash & expenses always land `pending` (NoSelf enforcement) and check accounting period locks
//! - Zero hard deletes on undo: offsetting reversal rows for cash, rejected/disabled flags elsewhere
//! - Atomic persistence at `BHOJANTRA_DATA_DIR/bhojantra_excel_imports.json`
//!
//! Routes:
//! - `GET  /v1/imports/excel/templates/{kind}` (`cash`, `menu_items`, `ingredients`, `customers`, `expenses`)
//! - `GET  /v1/exports/xlsx/{resource}` (11 datasets, JSON base64 or binary `?download=1`)
//! - `POST /v1/imports/excel/preview` (`.xlsx` base64 or `csv_text`)
//! - `GET  /v1/imports/excel/batches`
//! - `GET  /v1/imports/excel/batches/{id}`
//! - `POST /v1/imports/excel/batches/{id}/confirm`
//! - `POST /v1/imports/excel/batches/{id}/undo`
//! - `POST /v1/imports/excel/batches/{id}/discard`

use crate::backends::{CashEntry, HttpRequest, HttpResponse, ServerState, CASH_CATEGORIES};
use crate::expense_reports_routes::ExpenseClaimRow;
use crate::tools::{month_key_from_date, query_param, CustomerRow, IngredientRow, MenuItemRow};
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::ledger_math::{new_uuid_v7, BillingState, MAX_CASH_AMOUNT_PAISE, MAX_EXCEL_BYTES};
use bhojantra_core::security::{hex_encode, sha256};
use bhojantra_core::xlsx_io::{
    build_cash_import_template_xlsx, decode_base64_std, encode_base64_std, export_table_xlsx,
    parse_amount_paise_exact, parse_csv_rfc4180, parse_tabular_xlsx, safe_export_filename,
    CsvCell, ParsedSheet,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedImportRow {
    pub row_number: usize,
    pub fields: BTreeMap<String, String>,
    pub amount_paise: i64,
    pub errors: Vec<String>,
    pub is_duplicate: bool,
    pub is_period_locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportBatchRecord {
    pub id: String,
    pub kind: String, // cash | menu_items | ingredients | customers | expenses
    pub outlet_id: String,
    pub file_name: String,
    pub file_sha256: String,
    pub file_size_bytes: usize,
    pub row_count: usize,
    pub valid_count: usize,
    pub error_count: usize,
    pub duplicate_count: usize,
    pub locked_period_count: usize,
    pub total_amount_paise: i64,
    pub status: String, // previewed | imported | undone | discarded
    pub created_by: String,
    pub created_unix: u64,
    pub confirmed_unix: Option<u64>,
    pub undone_by: Option<String>,
    pub undone_unix: Option<u64>,
    pub undo_reason: String,
    #[serde(default)]
    pub committed_ids: Vec<String>,
    pub rows: Vec<StagedImportRow>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExcelImportState {
    pub batches: BTreeMap<String, ImportBatchRecord>,
}

impl ExcelImportState {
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

fn col_val(sheet: &ParsedSheet, cells: &[String], key: &str) -> String {
    sheet
        .headers
        .iter()
        .position(|h| h == key)
        .and_then(|idx| cells.get(idx))
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
        && (1..=12).contains(&s[5..7].parse::<u32>().unwrap_or(0))
        && (1..=31).contains(&s[8..10].parse::<u32>().unwrap_or(0))
}

impl ServerState {
    pub(crate) fn dispatch_excel_io(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        if m == "GET" {
            if let Some(kind) = p.strip_prefix("/v1/imports/excel/templates/") {
                return Some(self.xl_template(req, kind, now));
            }
            if let Some(res) = p.strip_prefix("/v1/exports/xlsx/") {
                return Some(self.xl_export(req, res, now));
            }
            if p == "/v1/imports/excel/batches" {
                return Some(self.xl_list_batches(req, now));
            }
            if let Some(id) = p.strip_prefix("/v1/imports/excel/batches/") {
                if !id.contains('/') {
                    return Some(self.xl_get_batch(req, id, now));
                }
            }
        } else if m == "POST" {
            if p == "/v1/imports/excel/preview" {
                return Some(self.xl_preview(req, now));
            }
            if let Some(rest) = p.strip_prefix("/v1/imports/excel/batches/") {
                if let Some(id) = rest.strip_suffix("/confirm") {
                    return Some(self.xl_confirm(req, id, now));
                }
                if let Some(id) = rest.strip_suffix("/undo") {
                    return Some(self.xl_undo(req, id, now));
                }
                if let Some(id) = rest.strip_prefix("").and_then(|s| s.strip_suffix("/discard")) {
                    return Some(self.xl_discard(req, id, now));
                }
            }
        }
        None
    }

    fn xl_wants_binary(&self, req: &HttpRequest) -> bool {
        query_param(req, "download").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            || req
                .header("accept")
                .is_some_and(|a| a.to_ascii_lowercase().contains("spreadsheetml.sheet"))
    }

    fn xl_respond(&self, req: &HttpRequest, base_name: &str, bytes: Vec<u8>) -> HttpResponse {
        let filename = safe_export_filename(base_name, "xlsx");
        let sha = hex_encode(&sha256(&bytes));
        if self.xl_wants_binary(req) {
            HttpResponse {
                status: "200 OK",
                body: String::new(),
                raw_body: Some(bytes),
                extra_headers: vec![
                    ("Content-Type".to_owned(), XLSX_MIME.to_owned()),
                    ("Content-Disposition".to_owned(), format!("attachment; filename=\"{filename}\"")),
                    ("Cache-Control".to_owned(), "private, no-store".to_owned()),
                    ("X-Export-Sha256".to_owned(), sha),
                ],
            }
        } else {
            HttpResponse::json(
                "200 OK",
                json!({
                    "filename": filename,
                    "content_type": XLSX_MIME,
                    "size_bytes": bytes.len(),
                    "sha256": sha,
                    "data_base64": encode_base64_std(&bytes),
                }),
            )
        }
    }

    fn xl_template(&self, req: &HttpRequest, kind: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let built = match kind {
            "cash" => build_cash_import_template_xlsx(),
            "menu_items" => export_table_xlsx(
                "MenuItems",
                &["sku", "name", "category", "hsn_sac", "price_inr", "cost_inr", "tax_bps", "station"],
                &[vec![
                    CsvCell::Text("CHAI-001".into()),
                    CsvCell::Text("Masala Chai".into()),
                    CsvCell::Text("Beverages".into()),
                    CsvCell::Text("2101".into()),
                    CsvCell::MoneyPaise(4000),
                    CsvCell::MoneyPaise(1200),
                    CsvCell::Int(500),
                    CsvCell::Text("hot".into()),
                ]],
            ),
            "ingredients" => export_table_xlsx(
                "Ingredients",
                &["sku", "name", "unit", "stock_milli", "alert_milli", "unit_cost_inr", "expiry_date", "batch_no"],
                &[vec![
                    CsvCell::Text("ING-MILK".into()),
                    CsvCell::Text("Full Cream Milk".into()),
                    CsvCell::Text("L".into()),
                    CsvCell::Int(25000),
                    CsvCell::Int(5000),
                    CsvCell::MoneyPaise(6200),
                    CsvCell::Text("2027-01-05".into()),
                    CsvCell::Text("B-01".into()),
                ]],
            ),
            "customers" => export_table_xlsx(
                "Customers",
                &["name", "phone", "email", "gstin"],
                &[vec![
                    CsvCell::Text("Asha Verma".into()),
                    CsvCell::Text("9876543210".into()),
                    CsvCell::Text("asha@example.com".into()),
                    CsvCell::Text("".into()),
                ]],
            ),
            "expenses" => export_table_xlsx(
                "Expenses",
                &["expense_date", "category", "title", "paid_to", "amount_inr", "receipt_ref", "department"],
                &[vec![
                    CsvCell::Text("2026-12-30".into()),
                    CsvCell::Text("et-raw-materials".into()),
                    CsvCell::Text("Fresh Milk Batch".into()),
                    CsvCell::Text("Dairy Co".into()),
                    CsvCell::MoneyPaise(150000),
                    CsvCell::Text("INV-881".into()),
                    CsvCell::Text("Kitchen".into()),
                ]],
            ),
            _ => return HttpResponse::json("404 Not Found", json!({ "error": "TEMPLATE_NOT_FOUND" })),
        };
        match built {
            Ok(bytes) => self.xl_respond(req, &format!("bhojantra-{kind}-template"), bytes),
            Err(e) => HttpResponse::json("500 Internal Server Error", json!({ "error": e })),
        }
    }

    fn xl_export(&mut self, req: &HttpRequest, resource: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let allowed = match resource {
            "ledger" | "party_invoices" | "cash_entries" => sess.role.is_global_access() || sess.role.can("manage_finance") || sess.role.is_super(),
            "employees" => sess.role.is_global_access() || sess.role.can("manage_hr") || sess.role.can_approve_cash(),
            _ => sess.role.is_global_access() || sess.role.can_approve_cash() || sess.role.can("overall_sale_report") || sess.role.can("manage_inventory"),
        };
        if !allowed {
            return HttpResponse::json("403 Forbidden", json!({ "error": "EXPORT_PERMISSION_DENIED" }));
        }
        let oid = query_param(req, "outlet_id");
        let global = sess.role.is_global_access();
        let assigned = sess.assigned_outlets.clone();
        let ok_oid = |x: &str| (global || assigned.iter().any(|o| o == x)) && oid.map_or(true, |q| q == x);

        let built = match resource {
            "sales" => {
                let rows: Vec<Vec<CsvCell>> = self.orders.values()
                    .filter(|o| o.lifecycle.billing == BillingState::Paid && ok_oid(&o.outlet_id))
                    .map(|o| vec![
                        CsvCell::Text(o.invoice_no.clone().unwrap_or_default()),
                        CsvCell::Text(o.business_date.clone()),
                        CsvCell::Text(o.outlet_id.clone()),
                        CsvCell::Text(o.payment_method.clone()),
                        CsvCell::MoneyPaise(o.pricing.taxable_paise),
                        CsvCell::MoneyPaise(o.pricing.total_tax_paise),
                        CsvCell::MoneyPaise(o.pricing.grand_total_paise),
                    ]).collect();
                export_table_xlsx("Sales", &["invoice_no", "business_date", "outlet_id", "payment_method", "taxable_inr", "gst_inr", "total_inr"], &rows)
            }
            "gst" => {
                let rows: Vec<Vec<CsvCell>> = self.orders.values()
                    .filter(|o| o.lifecycle.billing == BillingState::Paid && ok_oid(&o.outlet_id))
                    .map(|o| vec![
                        CsvCell::Text(o.invoice_no.clone().unwrap_or_default()),
                        CsvCell::Text(o.business_date.clone()),
                        CsvCell::Text(o.outlet_id.clone()),
                        CsvCell::MoneyPaise(o.pricing.taxable_paise),
                        CsvCell::MoneyPaise(o.pricing.cgst_paise),
                        CsvCell::MoneyPaise(o.pricing.sgst_paise),
                        CsvCell::MoneyPaise(o.pricing.igst_paise),
                        CsvCell::MoneyPaise(o.pricing.grand_total_paise),
                    ]).collect();
                export_table_xlsx("GST", &["invoice_no", "business_date", "outlet_id", "taxable_inr", "cgst_inr", "sgst_inr", "igst_inr", "total_inr"], &rows)
            }
            "expenses" => {
                let rows: Vec<Vec<CsvCell>> = self.expenses.expenses.values()
                    .filter(|e| ok_oid(&e.outlet_id))
                    .map(|e| vec![
                        CsvCell::Text(e.id.clone()),
                        CsvCell::Text(e.expense_date.clone()),
                        CsvCell::Text(e.outlet_id.clone()),
                        CsvCell::Text(e.category.clone()),
                        CsvCell::Text(e.title.clone()),
                        CsvCell::Text(e.paid_to.clone()),
                        CsvCell::Text(e.status.clone()),
                        CsvCell::MoneyPaise(if e.status == "approved" { e.sanctioned_amount_paise } else { e.amount_paise }),
                    ]).collect();
                export_table_xlsx("Expenses", &["id", "expense_date", "outlet_id", "category", "title", "paid_to", "status", "amount_inr"], &rows)
            }
            "cash_entries" => {
                let rows: Vec<Vec<CsvCell>> = self.cash_entries.iter()
                    .filter(|c| ok_oid(&c.outlet_id))
                    .map(|c| vec![
                        CsvCell::Int(c.id as i64),
                        CsvCell::Text(c.outlet_id.clone()),
                        CsvCell::Text(c.category.clone()),
                        CsvCell::Text(c.direction.clone()),
                        CsvCell::MoneyPaise(c.amount_paise),
                        CsvCell::Text(c.status.clone()),
                        CsvCell::Text(c.note.clone()),
                    ]).collect();
                export_table_xlsx("CashCounter", &["id", "outlet_id", "category", "direction", "amount_inr", "status", "note"], &rows)
            }
            "menu_items" => {
                let rows: Vec<Vec<CsvCell>> = self.tools.menu_items.values()
                    .filter(|m| ok_oid(&m.outlet_id))
                    .map(|m| vec![
                        CsvCell::Text(m.sku.clone()),
                        CsvCell::Text(m.name.clone()),
                        CsvCell::Text(m.hsn_sac.clone()),
                        CsvCell::MoneyPaise(m.price_paise),
                        CsvCell::MoneyPaise(m.cost_paise),
                        CsvCell::Int(m.tax_bps),
                        CsvCell::Text(m.station.clone()),
                        CsvCell::Bool(m.available),
                    ]).collect();
                export_table_xlsx("MenuItems", &["sku", "name", "hsn_sac", "price_inr", "cost_inr", "tax_bps", "station", "available"], &rows)
            }
            "ingredients" => {
                let rows: Vec<Vec<CsvCell>> = self.tools.ingredients.values()
                    .filter(|i| ok_oid(&i.outlet_id))
                    .map(|i| vec![
                        CsvCell::Text(i.sku.clone()),
                        CsvCell::Text(i.name.clone()),
                        CsvCell::Text(i.unit.clone()),
                        CsvCell::Int(i.stock_milli),
                        CsvCell::Int(i.alert_milli),
                        CsvCell::MoneyPaise(i.unit_cost_paise),
                        CsvCell::Text(i.expiry_date.clone()),
                    ]).collect();
                export_table_xlsx("Ingredients", &["sku", "name", "unit", "stock_milli", "alert_milli", "unit_cost_inr", "expiry_date"], &rows)
            }
            "customers" => {
                let rows: Vec<Vec<CsvCell>> = self.tools.customers.values()
                    .map(|c| vec![
                        CsvCell::Text(c.name.clone()),
                        CsvCell::Text(c.phone.clone()),
                        CsvCell::Text(c.email.clone()),
                        CsvCell::Text(c.gstin.clone()),
                        CsvCell::Int(i64::from(c.visits)),
                        CsvCell::MoneyPaise(c.total_spent_paise),
                    ]).collect();
                export_table_xlsx("Customers", &["name", "phone", "email", "gstin", "visits", "total_spent_inr"], &rows)
            }
            "suppliers" => {
                let rows: Vec<Vec<CsvCell>> = self.tools.suppliers.values()
                    .map(|s| vec![
                        CsvCell::Text(s.name.clone()),
                        CsvCell::Text(s.phone.clone()),
                        CsvCell::Text(s.gstin.clone()),
                        CsvCell::MoneyPaise(s.payable_paise),
                    ]).collect();
                export_table_xlsx("Suppliers", &["name", "phone", "gstin", "payable_inr"], &rows)
            }
            "employees" => {
                let rows: Vec<Vec<CsvCell>> = self.tools.employees.values()
                    .filter(|e| ok_oid(&e.outlet_id))
                    .map(|e| vec![
                        CsvCell::Text(e.emp_code.clone()),
                        CsvCell::Text(e.full_name.clone()),
                        CsvCell::Text(e.designation.clone()),
                        CsvCell::MoneyPaise(e.monthly_ctc_paise),
                        CsvCell::Bool(e.active),
                    ]).collect();
                export_table_xlsx("Employees", &["emp_code", "full_name", "designation", "monthly_ctc_inr", "active"], &rows)
            }
            "party_invoices" => {
                let rows: Vec<Vec<CsvCell>> = self.tools.party_invoices.values()
                    .filter(|p| ok_oid(&p.outlet_id))
                    .map(|p| vec![
                        CsvCell::Text(p.kind.clone()),
                        CsvCell::Text(p.party_name.clone()),
                        CsvCell::Text(p.invoice_ref.clone()),
                        CsvCell::MoneyPaise(p.amount_paise),
                        CsvCell::MoneyPaise(p.paid_paise),
                        CsvCell::Text(p.due_date.clone()),
                        CsvCell::Text(p.status.clone()),
                    ]).collect();
                export_table_xlsx("PartyInvoices", &["kind", "party_name", "invoice_ref", "amount_inr", "paid_inr", "due_date", "status"], &rows)
            }
            "ledger" => {
                let mut rows = Vec::new();
                for j in &self.tools.journal {
                    if !ok_oid(&j.outlet_id) { continue; }
                    for l in &j.lines {
                        rows.push(vec![
                            CsvCell::Text(j.entry_date.clone()),
                            CsvCell::Text(j.reference.clone()),
                            CsvCell::Text(l.account_head.clone()),
                            CsvCell::MoneyPaise(l.debit_paise),
                            CsvCell::MoneyPaise(l.credit_paise),
                        ]);
                    }
                }
                export_table_xlsx("Ledger", &["entry_date", "reference", "account_head", "debit_inr", "credit_inr"], &rows)
            }
            _ => return HttpResponse::json("404 Not Found", json!({ "error": "EXPORT_RESOURCE_NOT_FOUND" })),
        };
        match built {
            Ok(bytes) => {
                let digest = hex_encode(&sha256(&bytes));
                self.log_audit(&sess.user_id, "export.xlsx", resource, oid.unwrap_or("global"), now, &format!("bytes={};sha256={}", bytes.len(), &digest[..12]));
                self.xl_respond(req, &format!("bhojantra-{resource}"), bytes)
            }
            Err(e) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        }
    }

    fn xl_preview(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let kind = v.get("kind").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
        let can_import = match kind.as_str() {
            "cash" | "expenses" => sess.role.is_super(),
            "menu_items" | "ingredients" | "customers" => sess.role.can_approve_cash(),
            _ => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNSUPPORTED_IMPORT_KIND" })),
        };
        if !can_import {
            return HttpResponse::json("403 Forbidden", json!({ "error": "IMPORT_ROLE_REQUIRED" }));
        }
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").trim().to_owned();
        if !self.outlets.contains_key(&outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        if !sess.role.is_global_access() && !sess.assigned_outlets.iter().any(|o| o == &outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }
        let filename = v.get("filename").and_then(Value::as_str).unwrap_or("import.xlsx").trim().to_owned();

        let (raw_bytes, sheet) = if let Some(b64) = v.get("data_base64").and_then(Value::as_str) {
            let decoded = match decode_base64_std(b64) {
                Ok(b) => b,
                Err(e) => return HttpResponse::json("400 Bad Request", json!({ "error": e })),
            };
            if decoded.is_empty() || decoded.len() > MAX_EXCEL_BYTES {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "EXCEL_FILE_SIZE_OUT_OF_BOUNDS" }));
            }
            let parsed = match parse_tabular_xlsx(&filename, &decoded) {
                Ok(s) => s,
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            };
            (decoded, parsed)
        } else if let Some(csv_text) = v.get("csv_text").and_then(Value::as_str) {
            let bytes = csv_text.as_bytes().to_vec();
            if bytes.is_empty() || bytes.len() > MAX_EXCEL_BYTES {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CSV_FILE_SIZE_OUT_OF_BOUNDS" }));
            }
            let parsed = match parse_csv_rfc4180(csv_text) {
                Ok(s) => s,
                Err(e) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
            };
            (bytes, parsed)
        } else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "DATA_BASE64_OR_CSV_TEXT_REQUIRED" }));
        };

        let mut seen_keys = HashSet::new();
        let existing_cash_sigs: HashSet<String> = self.cash_entries.iter()
            .filter(|c| c.outlet_id == outlet_id)
            .map(|c| format!("{}|{}|{}|{}", c.category, c.direction, c.amount_paise, c.note.trim().to_ascii_lowercase()))
            .collect();
        let mut staged = Vec::with_capacity(sheet.rows.len());
        let (mut valid_count, mut error_count, mut dup_count, mut lock_count, mut total_paise) = (0usize, 0usize, 0usize, 0usize, 0i64);

        for r in &sheet.rows {
            let mut fields = BTreeMap::new();
            let mut errs = Vec::new();
            let mut amt_paise = 0i64;
            let mut is_dup = false;
            let mut is_locked = false;

            match kind.as_str() {
                "cash" => {
                    let bdate = col_val(&sheet, &r.cells, "business_date");
                    let cat = col_val(&sheet, &r.cells, "category").to_ascii_lowercase();
                    let dir = col_val(&sheet, &r.cells, "direction").to_ascii_lowercase();
                    let amt_s = col_val(&sheet, &r.cells, "amount_inr");
                    let note = col_val(&sheet, &r.cells, "note");
                    if !is_iso_date(&bdate) { errs.push("Invalid business_date (YYYY-MM-DD)".into()); }
                    if !CASH_CATEGORIES.contains(&cat.as_str()) { errs.push("Invalid cash category".into()); }
                    if dir != "in" && dir != "out" { errs.push("direction must be 'in' or 'out'".into()); }
                    match parse_amount_paise_exact(&amt_s) {
                        Ok(p) if p > 0 && p <= MAX_CASH_AMOUNT_PAISE => amt_paise = p,
                        _ => errs.push("amount_inr must be > 0 and <= 1 Cr".into()),
                    }
                    if is_iso_date(&bdate) && self.tools.is_period_locked(&outlet_id, &month_key_from_date(&bdate)) {
                        is_locked = true;
                        errs.push("Accounting period is locked".into());
                    }
                    let sig = format!("{cat}|{dir}|{amt_paise}|{}", note.trim().to_ascii_lowercase());
                    if existing_cash_sigs.contains(&sig) || !seen_keys.insert(format!("{bdate}|{sig}")) {
                        is_dup = true;
                    }
                    fields.insert("business_date".into(), bdate);
                    fields.insert("category".into(), cat);
                    fields.insert("direction".into(), dir);
                    fields.insert("note".into(), note);
                }
                "menu_items" => {
                    let sku = col_val(&sheet, &r.cells, "sku");
                    let name = col_val(&sheet, &r.cells, "name");
                    let category = col_val(&sheet, &r.cells, "category");
                    let hsn = col_val(&sheet, &r.cells, "hsn_sac");
                    let price_s = col_val(&sheet, &r.cells, "price_inr");
                    let cost_s = col_val(&sheet, &r.cells, "cost_inr");
                    let tax_s = col_val(&sheet, &r.cells, "tax_bps");
                    let station = col_val(&sheet, &r.cells, "station");
                    if name.len() < 2 { errs.push("name is required".into()); }
                    match parse_amount_paise_exact(&price_s) {
                        Ok(p) if p > 0 => amt_paise = p,
                        _ => errs.push("price_inr must be > 0".into()),
                    }
                    let cost_paise = if cost_s.is_empty() { 0 } else { parse_amount_paise_exact(&cost_s).unwrap_or(-1) };
                    if cost_paise < 0 { errs.push("invalid cost_inr".into()); }
                    let tax_bps: i64 = if tax_s.is_empty() { 500 } else { tax_s.parse().unwrap_or(-1) };
                    if !(0..=2800).contains(&tax_bps) { errs.push("tax_bps must be 0..=2800".into()); }
                    let dup_key = if sku.is_empty() { name.to_ascii_lowercase() } else { sku.to_ascii_lowercase() };
                    if !seen_keys.insert(dup_key) { is_dup = true; }
                    fields.insert("sku".into(), sku);
                    fields.insert("name".into(), name);
                    fields.insert("category".into(), category);
                    fields.insert("hsn_sac".into(), if hsn.is_empty() { "996331".into() } else { hsn });
                    fields.insert("cost_paise".into(), cost_paise.to_string());
                    fields.insert("tax_bps".into(), tax_bps.to_string());
                    fields.insert("station".into(), if station.is_empty() { "kitchen".into() } else { station });
                }
                "ingredients" => {
                    let sku = col_val(&sheet, &r.cells, "sku");
                    let name = col_val(&sheet, &r.cells, "name");
                    let unit = col_val(&sheet, &r.cells, "unit");
                    let stock_s = col_val(&sheet, &r.cells, "stock_milli");
                    let alert_s = col_val(&sheet, &r.cells, "alert_milli");
                    let cost_s = col_val(&sheet, &r.cells, "unit_cost_inr");
                    let exp = col_val(&sheet, &r.cells, "expiry_date");
                    let batch = col_val(&sheet, &r.cells, "batch_no");
                    if sku.is_empty() || name.is_empty() { errs.push("sku and name are required".into()); }
                    if stock_s.parse::<i64>().unwrap_or(-1) < 0 { errs.push("invalid stock_milli".into()); }
                    if alert_s.parse::<i64>().unwrap_or(-1) < 0 { errs.push("invalid alert_milli".into()); }
                    match parse_amount_paise_exact(&cost_s) {
                        Ok(p) => amt_paise = p,
                        Err(_) => errs.push("invalid unit_cost_inr".into()),
                    }
                    if !exp.is_empty() && !is_iso_date(&exp) { errs.push("invalid expiry_date".into()); }
                    if !seen_keys.insert(sku.to_ascii_lowercase()) { is_dup = true; }
                    fields.insert("sku".into(), sku);
                    fields.insert("name".into(), name);
                    fields.insert("unit".into(), if unit.is_empty() { "kg".into() } else { unit });
                    fields.insert("stock_milli".into(), stock_s);
                    fields.insert("alert_milli".into(), alert_s);
                    fields.insert("expiry_date".into(), exp);
                    fields.insert("batch_no".into(), batch);
                }
                "customers" => {
                    let name = col_val(&sheet, &r.cells, "name");
                    let phone = col_val(&sheet, &r.cells, "phone");
                    let email = col_val(&sheet, &r.cells, "email");
                    let gstin = col_val(&sheet, &r.cells, "gstin");
                    if name.len() < 2 { errs.push("name is required".into()); }
                    let pkey = phone.chars().filter(char::is_ascii_digit).collect::<String>();
                    if pkey.len() < 10 { errs.push("valid 10-digit phone required".into()); }
                    if self.tools.customers.values().any(|c| c.phone.ends_with(&pkey)) || !seen_keys.insert(pkey) {
                        is_dup = true;
                    }
                    fields.insert("name".into(), name);
                    fields.insert("phone".into(), phone);
                    fields.insert("email".into(), email);
                    fields.insert("gstin".into(), gstin);
                }
                "expenses" => {
                    let edate = col_val(&sheet, &r.cells, "expense_date");
                    let cat = col_val(&sheet, &r.cells, "category");
                    let title = col_val(&sheet, &r.cells, "title");
                    let paid_to = col_val(&sheet, &r.cells, "paid_to");
                    let amt_s = col_val(&sheet, &r.cells, "amount_inr");
                    let rref = col_val(&sheet, &r.cells, "receipt_ref");
                    let dept = col_val(&sheet, &r.cells, "department");
                    if !is_iso_date(&edate) { errs.push("invalid expense_date".into()); }
                    if title.len() < 3 { errs.push("title must be >= 3 chars".into()); }
                    match parse_amount_paise_exact(&amt_s) {
                        Ok(p) if p > 0 && p <= MAX_CASH_AMOUNT_PAISE => amt_paise = p,
                        _ => errs.push("amount_inr must be > 0 and <= 1 Cr".into()),
                    }
                    if is_iso_date(&edate) && self.tools.is_period_locked(&outlet_id, &month_key_from_date(&edate)) {
                        is_locked = true;
                        errs.push("Accounting period is locked".into());
                    }
                    if !seen_keys.insert(format!("{edate}|{}|{amt_paise}|{rref}", title.to_ascii_lowercase())) {
                        is_dup = true;
                    }
                    fields.insert("expense_date".into(), edate);
                    fields.insert("category".into(), if cat.is_empty() { "et-misc".into() } else { cat });
                    fields.insert("title".into(), title);
                    fields.insert("paid_to".into(), paid_to);
                    fields.insert("receipt_ref".into(), rref);
                    fields.insert("department".into(), if dept.is_empty() { "Operations".into() } else { dept });
                }
                _ => {}
            }

            if !errs.is_empty() { error_count += 1; } else if !is_dup { valid_count += 1; total_paise += amt_paise; }
            if is_dup { dup_count += 1; }
            if is_locked { lock_count += 1; }
            staged.push(StagedImportRow {
                row_number: r.line,
                fields,
                amount_paise: amt_paise,
                errors: errs,
                is_duplicate: is_dup,
                is_period_locked: is_locked,
            });
        }

        let batch_id = format!("IMP-{}", new_uuid_v7().to_ascii_uppercase());
        let batch = ImportBatchRecord {
            id: batch_id.clone(),
            kind,
            outlet_id: outlet_id.clone(),
            file_name: filename,
            file_sha256: hex_encode(&sha256(&raw_bytes)),
            file_size_bytes: raw_bytes.len(),
            row_count: staged.len(),
            valid_count,
            error_count,
            duplicate_count: dup_count,
            locked_period_count: lock_count,
            total_amount_paise: total_paise,
            status: "previewed".to_owned(),
            created_by: sess.user_id.clone(),
            created_unix: now,
            confirmed_unix: None,
            undone_by: None,
            undone_unix: None,
            undo_reason: String::new(),
            committed_ids: Vec::new(),
            rows: staged,
        };
        self.excel_imports.batches.insert(batch_id.clone(), batch.clone());
        self.log_audit(&sess.user_id, "import.excel.preview", &batch_id, &outlet_id, now, &format!("rows={};errs={error_count}", batch.row_count));
        HttpResponse::json("201 Created", json!({ "batch": batch }))
    }

    fn xl_list_batches(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let list: Vec<Value> = self.excel_imports.batches.values()
            .filter(|b| sess.role.is_global_access() || sess.assigned_outlets.iter().any(|o| o == &b.outlet_id))
            .filter(|b| oid.map_or(true, |x| b.outlet_id == x))
            .map(|b| json!({
                "id": b.id, "kind": b.kind, "outlet_id": b.outlet_id, "file_name": b.file_name,
                "row_count": b.row_count, "valid_count": b.valid_count, "error_count": b.error_count,
                "duplicate_count": b.duplicate_count, "status": b.status, "created_unix": b.created_unix,
            })).collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "batches": list }))
    }

    fn xl_get_batch(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(b) = self.excel_imports.batches.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "BATCH_NOT_FOUND" }));
        };
        if !sess.role.is_global_access() && !sess.assigned_outlets.iter().any(|o| o == &b.outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }
        HttpResponse::json("200 OK", json!({ "batch": b }))
    }

    fn xl_confirm(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let skip_invalid = v.get("skip_invalid").and_then(Value::as_bool).unwrap_or(false);
        let Some(batch) = self.excel_imports.batches.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "BATCH_NOT_FOUND" }));
        };
        let can = match batch.kind.as_str() {
            "cash" | "expenses" => sess.role.is_super(),
            _ => sess.role.can_approve_cash(),
        };
        if !can {
            return HttpResponse::json("403 Forbidden", json!({ "error": "IMPORT_ROLE_REQUIRED" }));
        }
        if batch.status != "previewed" {
            return HttpResponse::json("409 Conflict", json!({ "error": "BATCH_ALREADY_PROCESSED" }));
        }
        if batch.error_count > 0 && !skip_invalid {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "FIX_ROW_ERRORS_OR_SKIP_INVALID", "error_count": batch.error_count }));
        }

        let mut committed_ids = Vec::new();
        for r in &batch.rows {
            if !r.errors.is_empty() || r.is_duplicate {
                continue;
            }
            match batch.kind.as_str() {
                "cash" => {
                    let cid = self.cash_entries.iter().map(|c| c.id).max().unwrap_or(0) + 1;
                    let note = format!("[IMP:{id}] {}", r.fields.get("note").map(String::as_str).unwrap_or(""));
                    self.cash_entries.push(CashEntry {
                        id: cid,
                        outlet_id: batch.outlet_id.clone(),
                        category: r.fields.get("category").cloned().unwrap_or_default(),
                        amount_paise: r.amount_paise,
                        direction: r.fields.get("direction").cloned().unwrap_or_else(|| "out".into()),
                        note,
                        requester_id: sess.user_id.clone(),
                        status: "pending".to_owned(), // Always pending (NoSelf rule)
                        approved_by: None,
                        created_unix: now,
                    });
                    committed_ids.push(cid.to_string());
                }
                "expenses" => {
                    let eid = format!("EXP-{}", new_uuid_v7().to_ascii_uppercase());
                    let cat_id = r.fields.get("category").cloned().unwrap_or_else(|| "et-misc".into());
                    let et_id = if self.expenses.types.contains_key(&cat_id) { cat_id } else { "et-misc".to_owned() };
                    let cat_title = self.expenses.types.get(&et_id).map(|t| t.title.clone()).unwrap_or_else(|| "Miscellaneous Operating".into());
                    self.expenses.expenses.insert(eid.clone(), ExpenseClaimRow {
                        id: eid.clone(),
                        outlet_id: batch.outlet_id.clone(),
                        expense_type_id: et_id,
                        category: cat_title,
                        title: r.fields.get("title").cloned().unwrap_or_default(),
                        paid_to: r.fields.get("paid_to").cloned().unwrap_or_default(),
                        description: format!("Imported from {}", batch.file_name),
                        receipt_ref: r.fields.get("receipt_ref").cloned().unwrap_or_default(),
                        expense_date: r.fields.get("expense_date").cloned().unwrap_or_default(),
                        amount_paise: r.amount_paise,
                        sanctioned_amount_paise: r.amount_paise,
                        reimbursed_paise: 0,
                        paid_from_cash: false,
                        mode_of_payment: "bank".to_owned(),
                        employee_id: None,
                        department: r.fields.get("department").cloned().unwrap_or_else(|| "Operations".into()),
                        cost_center: batch.outlet_id.clone(),
                        client_request_id: None,
                        status: "pending".to_owned(),
                        paid_status: "pending".to_owned(),
                        created_by: sess.user_id.clone(),
                        decided_by: None,
                        decided_unix: None,
                        decision_note: String::new(),
                        is_imported: true,
                        import_batch_id: Some(id.to_owned()),
                        created_unix: now,
                    });
                    committed_ids.push(eid);
                }
                "menu_items" => {
                    let mid = format!("item-{}", new_uuid_v7());
                    let sku = r.fields.get("sku").cloned().filter(|s| !s.is_empty()).unwrap_or_else(|| mid.clone());
                    let cost_paise = r.fields.get("cost_paise").and_then(|s| s.parse().ok()).unwrap_or(0);
                    let tax_bps = r.fields.get("tax_bps").and_then(|s| s.parse().ok()).unwrap_or(500);
                    self.tools.menu_items.insert(mid.clone(), MenuItemRow {
                        id: mid.clone(),
                        outlet_id: batch.outlet_id.clone(),
                        category_id: "cat-imported".to_owned(),
                        sku,
                        name: r.fields.get("name").cloned().unwrap_or_default(),
                        hsn_sac: r.fields.get("hsn_sac").cloned().unwrap_or_else(|| "996331".into()),
                        price_paise: r.amount_paise,
                        cost_paise,
                        tax_bps,
                        station: r.fields.get("station").cloned().unwrap_or_else(|| "kitchen".into()),
                        available: true,
                        updated_unix: now,
                        ..MenuItemRow::default()
                    });
                    committed_ids.push(mid);
                }
                "ingredients" => {
                    let iid = format!("ing-{}", new_uuid_v7());
                    let stock_milli = r.fields.get("stock_milli").and_then(|s| s.parse().ok()).unwrap_or(0);
                    let alert_milli = r.fields.get("alert_milli").and_then(|s| s.parse().ok()).unwrap_or(0);
                    self.tools.ingredients.insert(iid.clone(), IngredientRow {
                        id: iid.clone(),
                        outlet_id: batch.outlet_id.clone(),
                        sku: r.fields.get("sku").cloned().unwrap_or_default(),
                        name: r.fields.get("name").cloned().unwrap_or_default(),
                        unit: r.fields.get("unit").cloned().unwrap_or_else(|| "kg".into()),
                        stock_milli,
                        alert_milli,
                        unit_cost_paise: r.amount_paise,
                        expiry_date: r.fields.get("expiry_date").cloned().unwrap_or_default(),
                        batch_no: r.fields.get("batch_no").cloned().unwrap_or_default(),
                    });
                    self.tools.record_stock_movement(&batch.outlet_id, &iid, "purchase_in", stock_milli, &format!("Excel import {id}"), &sess.user_id, now);
                    committed_ids.push(iid);
                }
                "customers" => {
                    let cid = format!("cust-{}", new_uuid_v7());
                    self.tools.customers.insert(cid.clone(), CustomerRow {
                        id: cid.clone(),
                        name: r.fields.get("name").cloned().unwrap_or_default(),
                        phone: r.fields.get("phone").cloned().unwrap_or_default(),
                        email: r.fields.get("email").cloned().unwrap_or_default(),
                        gstin: r.fields.get("gstin").cloned().unwrap_or_default(),
                        visits: 0,
                        total_spent_paise: 0,
                        updated_unix: now,
                        ..CustomerRow::default()
                    });
                    committed_ids.push(cid);
                }
                _ => {}
            }
        }
        if batch.kind == "menu_items" && !committed_ids.is_empty() {
            let ck = menu_cache_key(&batch.outlet_id);
            *self.menu_cache.entry(ck).or_insert(0) += 1;
        }
        let b_mut = self.excel_imports.batches.get_mut(id).expect("checked");
        b_mut.status = "imported".to_owned();
        b_mut.confirmed_unix = Some(now);
        b_mut.committed_ids = committed_ids.clone();
        let snap = b_mut.clone();
        self.log_audit(&sess.user_id, "import.excel.confirm", id, &snap.outlet_id, now, &format!("committed={}", committed_ids.len()));
        HttpResponse::json("200 OK", json!({ "committed_count": committed_ids.len(), "batch": snap }))
    }

    fn xl_undo(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        if reason.len() < 5 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "UNDO_REASON_REQUIRED" }));
        }
        let Some(batch) = self.excel_imports.batches.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "BATCH_NOT_FOUND" }));
        };
        if batch.status != "imported" {
            return HttpResponse::json("409 Conflict", json!({ "error": "BATCH_NOT_IMPORTED" }));
        }

        // Zero hard deletes: append offsetting reversal rows or mark inactive/rejected.
        let mut reversals = 0usize;
        match batch.kind.as_str() {
            "cash" => {
                let originals: Vec<CashEntry> = self.cash_entries.iter()
                    .filter(|c| batch.committed_ids.iter().any(|x| x == &c.id.to_string()))
                    .cloned()
                    .collect();
                for orig in originals {
                    let next_id = self.cash_entries.iter().map(|c| c.id).max().unwrap_or(0) + 1;
                    let (dir, cat) = if orig.direction == "in" { ("out", "correction_out") } else { ("in", "correction_in") };
                    self.cash_entries.push(CashEntry {
                        id: next_id,
                        outlet_id: orig.outlet_id,
                        category: cat.to_owned(),
                        amount_paise: orig.amount_paise,
                        direction: dir.to_owned(),
                        note: format!("REVERSAL[{id}]: {reason}"),
                        requester_id: sess.user_id.clone(),
                        status: "approved".to_owned(),
                        approved_by: Some(sess.user_id.clone()),
                        created_unix: now,
                    });
                    reversals += 1;
                }
            }
            "expenses" => {
                for eid in &batch.committed_ids {
                    if let Some(e) = self.expenses.expenses.get_mut(eid) {
                        if e.status == "pending" {
                            e.status = "rejected".to_owned();
                            e.paid_status = "rejected".to_owned();
                            e.sanctioned_amount_paise = 0;
                            e.decided_by = Some(sess.user_id.clone());
                            e.decided_unix = Some(now);
                            e.decision_note = format!("BATCH_UNDO[{id}]: {reason}");
                            reversals += 1;
                        }
                    }
                }
            }
            "menu_items" => {
                for mid in &batch.committed_ids {
                    if let Some(m) = self.tools.menu_items.get_mut(mid) {
                        m.available = false;
                        reversals += 1;
                    }
                }
                let ck = menu_cache_key(&batch.outlet_id);
                *self.menu_cache.entry(ck).or_insert(0) += 1;
            }
            "ingredients" => {
                for iid in &batch.committed_ids {
                    if let Some(ing) = self.tools.ingredients.get_mut(iid) {
                        let delta = -ing.stock_milli;
                        ing.stock_milli = 0;
                        self.tools.record_stock_movement(&batch.outlet_id, iid, "adjust", delta, &format!("BATCH_UNDO[{id}]: {reason}"), &sess.user_id, now);
                        reversals += 1;
                    }
                }
            }
            _ => {}
        }

        let b_mut = self.excel_imports.batches.get_mut(id).expect("checked");
        b_mut.status = "undone".to_owned();
        b_mut.undone_by = Some(sess.user_id.clone());
        b_mut.undone_unix = Some(now);
        b_mut.undo_reason = reason;
        let snap = b_mut.clone();
        self.log_audit(&sess.user_id, "import.excel.undo", id, &snap.outlet_id, now, &format!("reversals={reversals}"));
        HttpResponse::json("200 OK", json!({ "reversals_created": reversals, "batch": snap }))
    }

    fn xl_discard(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(b) = self.excel_imports.batches.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "BATCH_NOT_FOUND" }));
        };
        if b.status != "previewed" {
            return HttpResponse::json("409 Conflict", json!({ "error": "BATCH_ALREADY_PROCESSED" }));
        }
        b.status = "discarded".to_owned();
        let oid = b.outlet_id.clone();
        self.log_audit(&sess.user_id, "import.excel.discard", id, &oid, now, "discarded");
        HttpResponse::json("200 OK", json!({ "batch_id": id, "status": "discarded" }))
    }
}
