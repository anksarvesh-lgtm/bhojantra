//! Unified CWE-1236 Safe CSV Export Hub (RFC 4180, UTF-8 BOM for Hindi/`₹`,
//! pure integer paise formatting, RBAC + outlet scoping, DPDP-safe customer masking,
//! SHA-256 integrity digest, strict row/byte caps, immutable audit log entry per export,
//! and dual delivery: JSON envelope by default OR raw `text/csv` attachment via `?download=1`
//! or `Accept: text/csv`).
//!
//! Routes:
//! - `GET /v1/exports/csv/resources`
//! - `GET /v1/exports/csv/{resource}`
//! - `POST /v1/exports/csv`
//! - `GET /v1/reports/export.csv` (upgraded, backwards-compatible sales CSV)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ledger_math::BillingState;
use bhojantra_core::security::{hex_encode, sha256};
use bhojantra_core::xlsx_io::{
    build_safe_csv_document, safe_export_filename, CsvCell, CsvOptions,
};
use serde_json::{json, Value};

pub const MAX_CSV_EXPORT_ROWS: usize = 5_000;
pub const MAX_CSV_EXPORT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
struct CsvResourceSpec {
    key: &'static str,
    file_base: &'static str,
    permission: &'static str,
    columns: &'static [&'static str],
}

const RESOURCES: [CsvResourceSpec; 18] = [
    CsvResourceSpec { key: "sales", file_base: "bhojantra-sales", permission: "report", columns: &["invoice_no", "business_date", "outlet_id", "payment_method", "taxable_inr", "gst_inr", "total_inr"] },
    CsvResourceSpec { key: "gst", file_base: "bhojantra-gst-register", permission: "report", columns: &["invoice_no", "business_date", "outlet_id", "supply_type", "taxable_inr", "cgst_inr", "sgst_inr", "igst_inr", "grand_total_inr"] },
    CsvResourceSpec { key: "expenses", file_base: "bhojantra-expenses", permission: "report", columns: &["id", "business_date", "outlet_id", "category", "department", "paid_to", "title", "status", "amount_inr"] },
    CsvResourceSpec { key: "audit_logs", file_base: "bhojantra-audit-logs", permission: "audit", columns: &["id", "timestamp_unix", "outlet_id", "actor_id", "action", "target", "detail", "prev_hash", "entry_hash"] },
    CsvResourceSpec { key: "customers", file_base: "bhojantra-customers", permission: "manage", columns: &["id", "name", "phone", "email", "gstin", "visits", "total_spent_inr"] },
    CsvResourceSpec { key: "categories", file_base: "bhojantra-categories", permission: "menu", columns: &["id", "outlet_id", "name", "sort_order", "active"] },
    CsvResourceSpec { key: "menu_items", file_base: "bhojantra-menu-items", permission: "menu", columns: &["id", "outlet_id", "sku", "name", "hsn_sac", "price_inr", "cost_inr", "tax_bps", "station", "available"] },
    CsvResourceSpec { key: "modifiers", file_base: "bhojantra-modifiers", permission: "menu", columns: &["id", "name", "price_inr", "active"] },
    CsvResourceSpec { key: "taxes", file_base: "bhojantra-taxes", permission: "menu", columns: &["id", "title", "rate_bps", "inclusive", "is_inter_state_igst"] },
    CsvResourceSpec { key: "coupons", file_base: "bhojantra-coupons", permission: "menu", columns: &["code", "pct_bps", "max_discount_inr", "min_order_inr", "active"] },
    CsvResourceSpec { key: "tables", file_base: "bhojantra-tables", permission: "menu", columns: &["id", "outlet_id", "label", "zone", "capacity", "occupied"] },
    CsvResourceSpec { key: "ingredients", file_base: "bhojantra-ingredients", permission: "inventory", columns: &["id", "outlet_id", "sku", "name", "unit", "stock_milli", "alert_milli", "unit_cost_inr", "expiry_date", "batch_no"] },
    CsvResourceSpec { key: "suppliers", file_base: "bhojantra-suppliers", permission: "inventory", columns: &["id", "name", "contact", "phone", "email", "gstin", "payment_terms", "payable_inr"] },
    CsvResourceSpec { key: "purchase_orders", file_base: "bhojantra-purchase-orders", permission: "inventory", columns: &["id", "outlet_id", "supplier_id", "status", "total_inr", "created_unix"] },
    CsvResourceSpec { key: "employees", file_base: "bhojantra-employees", permission: "hr", columns: &["id", "emp_code", "outlet_id", "full_name", "designation", "role", "monthly_ctc_inr", "annual_leave_cap", "leaves_used", "active"] },
    CsvResourceSpec { key: "cash_entries", file_base: "bhojantra-cash-entries", permission: "finance", columns: &["id", "outlet_id", "category", "direction", "amount_inr", "status", "requester_id", "approved_by", "note", "created_unix"] },
    CsvResourceSpec { key: "party_invoices", file_base: "bhojantra-party-invoices", permission: "finance", columns: &["id", "outlet_id", "kind", "party_name", "invoice_ref", "amount_inr", "paid_inr", "due_date", "status"] },
    CsvResourceSpec { key: "ledger", file_base: "bhojantra-ledger", permission: "finance", columns: &["entry_id", "entry_date", "outlet_id", "reference", "memo", "account_head", "debit_inr", "credit_inr"] },
];

fn find_spec(key: &str) -> Option<CsvResourceSpec> {
    RESOURCES.iter().copied().find(|r| r.key.eq_ignore_ascii_case(key))
}

fn mask_phone(raw: &str) -> String {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.len() >= 4 {
        format!("XXXXXX{}", &digits[digits.len() - 4..])
    } else if raw.is_empty() {
        String::new()
    } else {
        "REDACTED".to_owned()
    }
}

fn mask_email(raw: &str) -> String {
    let Some((_, dom)) = raw.split_once('@') else {
        return if raw.is_empty() { String::new() } else { "REDACTED".to_owned() };
    };
    format!("***@{dom}")
}

fn parse_delim(raw: Option<&str>) -> char {
    match raw {
        Some(";") | Some("semicolon") => ';',
        Some("\t") | Some("tab") | Some("tsv") => '\t',
        _ => ',',
    }
}

struct ExportParams<'a> {
    resource: &'a str,
    outlet_id: Option<&'a str>,
    from: Option<&'a str>,
    to: Option<&'a str>,
    download: bool,
    bom: bool,
    delimiter: char,
    redact_pii: bool,
}

impl ServerState {
    pub(crate) fn dispatch_safe_csv(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/exports/csv/resources") => self.csv_list_resources(req, now),
            ("POST", "/v1/exports/csv") => self.csv_export_post(req, now),
            ("GET", "/v1/reports/export.csv") => {
                let params = ExportParams {
                    resource: "sales",
                    outlet_id: query_param(req, "outlet_id"),
                    from: query_param(req, "from"),
                    to: query_param(req, "to"),
                    download: self.csv_wants_raw(req, query_param(req, "download")),
                    bom: query_param(req, "bom").map_or(false, |v| v == "1" || v.eq_ignore_ascii_case("true")),
                    delimiter: parse_delim(query_param(req, "delimiter")),
                    redact_pii: query_param(req, "redact_pii").map_or(false, |v| v == "1" || v.eq_ignore_ascii_case("true")),
                };
                self.csv_export_exec(req, params, now)
            }
            _ => {
                if let Some(res_key) = p.strip_prefix("/v1/exports/csv/") {
                    if m == "GET" && !res_key.is_empty() && !res_key.contains('/') {
                        let params = ExportParams {
                            resource: res_key,
                            outlet_id: query_param(req, "outlet_id"),
                            from: query_param(req, "from"),
                            to: query_param(req, "to"),
                            download: self.csv_wants_raw(req, query_param(req, "download")),
                            bom: query_param(req, "bom").map_or(true, |v| v != "0" && !v.eq_ignore_ascii_case("false")),
                            delimiter: parse_delim(query_param(req, "delimiter")),
                            redact_pii: query_param(req, "redact_pii").map_or(false, |v| v == "1" || v.eq_ignore_ascii_case("true")),
                        };
                        return Some(self.csv_export_exec(req, params, now));
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn csv_wants_raw(&self, req: &HttpRequest, download_flag: Option<&str>) -> bool {
        if download_flag.is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true")) {
            return true;
        }
        req.header("accept")
            .is_some_and(|a| a.to_ascii_lowercase().contains("text/csv"))
    }

    fn csv_role_allowed(&self, role: bhojantra_core::models::Role, perm: &str) -> bool {
        if role.is_global_access() {
            return true;
        }
        match perm {
            "report" => role.can_approve_cash() || role.can("overall_sale_report") || role.can("tax_report") || role.can("manage_finance"),
            "audit" => matches!(role, bhojantra_core::models::Role::Admin | bhojantra_core::models::Role::Auditor),
            "finance" => role.can("manage_finance") || matches!(role, bhojantra_core::models::Role::Admin | bhojantra_core::models::Role::Accountant | bhojantra_core::models::Role::Auditor),
            "hr" => role.can("manage_hr") || role.can_approve_cash(),
            "inventory" => role.can("manage_inventory") || role.can_approve_cash(),
            "menu" => role.can("manage_food_items") || role.can_approve_cash(),
            "manage" => role.can_approve_cash() || role.can("manage_sales"),
            _ => false,
        }
    }

    fn csv_list_resources(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let list: Vec<Value> = RESOURCES
            .iter()
            .map(|r| {
                json!({
                    "resource": r.key,
                    "filename": safe_export_filename(r.file_base, "csv"),
                    "columns": r.columns,
                    "allowed_for_role": self.csv_role_allowed(sess.role, r.permission),
                })
            })
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "count": list.len(),
                "max_rows": MAX_CSV_EXPORT_ROWS,
                "max_bytes": MAX_CSV_EXPORT_BYTES,
                "cwe_1236_protected": true,
                "resources": list,
            }),
        )
    }

    fn csv_export_post(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let resource = v.get("resource").and_then(Value::as_str).unwrap_or("").to_owned();
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).map(str::to_owned);
        let from = v.get("from").and_then(Value::as_str).map(str::to_owned);
        let to = v.get("to").and_then(Value::as_str).map(str::to_owned);
        let download = v.get("download").and_then(Value::as_bool).unwrap_or_else(|| self.csv_wants_raw(req, None));
        let bom = v.get("bom").and_then(Value::as_bool).unwrap_or(true);
        let delimiter = parse_delim(v.get("delimiter").and_then(Value::as_str));
        let redact_pii = v.get("redact_pii").and_then(Value::as_bool).unwrap_or(false);
        self.csv_export_exec(
            req,
            ExportParams {
                resource: &resource,
                outlet_id: outlet_id.as_deref(),
                from: from.as_deref(),
                to: to.as_deref(),
                download,
                bom,
                delimiter,
                redact_pii,
            },
            now,
        )
    }

    fn csv_export_exec(&mut self, req: &HttpRequest, p: ExportParams<'_>, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(spec) = find_spec(p.resource) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "EXPORT_RESOURCE_NOT_FOUND" }));
        };
        if !self.csv_role_allowed(sess.role, spec.permission) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "EXPORT_PERMISSION_DENIED" }));
        }
        let global = sess.role.is_global_access();
        let assigned = sess.assigned_outlets.clone();
        let oid_ok = |oid: &str| {
            let scoped = global || assigned.iter().any(|o| o == oid);
            scoped && p.outlet_id.map_or(true, |req_oid| req_oid == oid)
        };
        let date_ok = |d: &str| {
            p.from.map_or(true, |f| d >= f) && p.to.map_or(true, |t| d <= t)
        };

        let mut rows: Vec<Vec<CsvCell>> = Vec::new();
        match spec.key {
            "sales" => {
                for o in self.orders.values() {
                    if o.lifecycle.billing != BillingState::Paid || !oid_ok(&o.outlet_id) || !date_ok(&o.business_date) {
                        continue;
                    }
                    rows.push(vec![
                        CsvCell::Text(o.invoice_no.clone().unwrap_or_default()),
                        CsvCell::Text(o.business_date.clone()),
                        CsvCell::Text(o.outlet_id.clone()),
                        CsvCell::Text(o.payment_method.clone()),
                        CsvCell::MoneyPaise(o.pricing.taxable_paise),
                        CsvCell::MoneyPaise(o.pricing.total_tax_paise),
                        CsvCell::MoneyPaise(o.pricing.grand_total_paise),
                    ]);
                }
            }
            "gst" => {
                for o in self.orders.values() {
                    if o.lifecycle.billing != BillingState::Paid || !oid_ok(&o.outlet_id) || !date_ok(&o.business_date) {
                        continue;
                    }
                    let stype = if o.pricing.igst_paise > 0 { "INTER_STATE" } else { "INTRA_STATE" };
                    rows.push(vec![
                        CsvCell::Text(o.invoice_no.clone().unwrap_or_default()),
                        CsvCell::Text(o.business_date.clone()),
                        CsvCell::Text(o.outlet_id.clone()),
                        CsvCell::Text(stype.to_owned()),
                        CsvCell::MoneyPaise(o.pricing.taxable_paise),
                        CsvCell::MoneyPaise(o.pricing.cgst_paise),
                        CsvCell::MoneyPaise(o.pricing.sgst_paise),
                        CsvCell::MoneyPaise(o.pricing.igst_paise),
                        CsvCell::MoneyPaise(o.pricing.grand_total_paise),
                    ]);
                }
            }
            "expenses" => {
                for e in self.expenses.expenses.values() {
                    if !oid_ok(&e.outlet_id) || !date_ok(&e.expense_date) {
                        continue;
                    }
                    let amt = if e.status == "approved" { e.sanctioned_amount_paise } else { e.amount_paise };
                    rows.push(vec![
                        CsvCell::Text(e.id.clone()),
                        CsvCell::Text(e.expense_date.clone()),
                        CsvCell::Text(e.outlet_id.clone()),
                        CsvCell::Text(e.category.clone()),
                        CsvCell::Text(e.department.clone()),
                        CsvCell::Text(e.paid_to.clone()),
                        CsvCell::Text(e.title.clone()),
                        CsvCell::Text(e.status.clone()),
                        CsvCell::MoneyPaise(amt),
                    ]);
                }
            }
            "audit_logs" => {
                for e in &self.audit_logs {
                    if e.outlet_id != "global" && !oid_ok(&e.outlet_id) {
                        continue;
                    }
                    rows.push(vec![
                        CsvCell::Int(e.id as i64),
                        CsvCell::Int(e.timestamp_unix as i64),
                        CsvCell::Text(e.outlet_id.clone()),
                        CsvCell::Text(e.actor_id.clone()),
                        CsvCell::Text(e.action.clone()),
                        CsvCell::Text(e.target.clone()),
                        CsvCell::Text(e.detail.clone()),
                        CsvCell::Text(e.prev_hash.clone()),
                        CsvCell::Text(e.entry_hash.clone()),
                    ]);
                }
            }
            "customers" => {
                for c in self.tools.customers.values() {
                    let phone = if p.redact_pii { mask_phone(&c.phone) } else { c.phone.clone() };
                    let email = if p.redact_pii { mask_email(&c.email) } else { c.email.clone() };
                    rows.push(vec![
                        CsvCell::Text(c.id.clone()),
                        CsvCell::Text(c.name.clone()),
                        CsvCell::Text(phone),
                        CsvCell::Text(email),
                        CsvCell::Text(c.gstin.clone()),
                        CsvCell::Int(i64::from(c.visits)),
                        CsvCell::MoneyPaise(c.total_spent_paise),
                    ]);
                }
            }
            "categories" => {
                for c in self.tools.categories.values() {
                    if !oid_ok(&c.outlet_id) { continue; }
                    rows.push(vec![
                        CsvCell::Text(c.id.clone()),
                        CsvCell::Text(c.outlet_id.clone()),
                        CsvCell::Text(c.name.clone()),
                        CsvCell::Int(i64::from(c.sort_order)),
                        CsvCell::Bool(c.active),
                    ]);
                }
            }
            "menu_items" => {
                for m in self.tools.menu_items.values() {
                    if !oid_ok(&m.outlet_id) { continue; }
                    rows.push(vec![
                        CsvCell::Text(m.id.clone()),
                        CsvCell::Text(m.outlet_id.clone()),
                        CsvCell::Text(m.sku.clone()),
                        CsvCell::Text(m.name.clone()),
                        CsvCell::Text(m.hsn_sac.clone()),
                        CsvCell::MoneyPaise(m.price_paise),
                        CsvCell::MoneyPaise(m.cost_paise),
                        CsvCell::Int(m.tax_bps),
                        CsvCell::Text(m.station.clone()),
                        CsvCell::Bool(m.available),
                    ]);
                }
            }
            "modifiers" => {
                for m in self.tools.modifiers.values() {
                    rows.push(vec![
                        CsvCell::Text(m.id.clone()),
                        CsvCell::Text(m.name.clone()),
                        CsvCell::MoneyPaise(m.price_paise),
                        CsvCell::Bool(m.active),
                    ]);
                }
            }
            "taxes" => {
                for t in self.tools.tax_rules.values() {
                    rows.push(vec![
                        CsvCell::Text(t.id.clone()),
                        CsvCell::Text(t.title.clone()),
                        CsvCell::Int(t.rate_bps),
                        CsvCell::Bool(t.inclusive),
                        CsvCell::Bool(t.is_inter_state_igst),
                    ]);
                }
            }
            "coupons" => {
                for c in self.tools.coupons.values() {
                    rows.push(vec![
                        CsvCell::Text(c.code.clone()),
                        CsvCell::Int(c.pct_bps),
                        CsvCell::MoneyPaise(c.max_discount_paise),
                        CsvCell::MoneyPaise(c.min_order_paise),
                        CsvCell::Bool(c.active),
                    ]);
                }
            }
            "tables" => {
                for t in self.tools.tables.values() {
                    if !oid_ok(&t.outlet_id) { continue; }
                    rows.push(vec![
                        CsvCell::Text(t.id.clone()),
                        CsvCell::Text(t.outlet_id.clone()),
                        CsvCell::Text(t.label.clone()),
                        CsvCell::Text(t.zone.clone()),
                        CsvCell::Int(i64::from(t.capacity)),
                        CsvCell::Bool(t.occupied),
                    ]);
                }
            }
            "ingredients" => {
                for i in self.tools.ingredients.values() {
                    if !oid_ok(&i.outlet_id) { continue; }
                    rows.push(vec![
                        CsvCell::Text(i.id.clone()),
                        CsvCell::Text(i.outlet_id.clone()),
                        CsvCell::Text(i.sku.clone()),
                        CsvCell::Text(i.name.clone()),
                        CsvCell::Text(i.unit.clone()),
                        CsvCell::Int(i.stock_milli),
                        CsvCell::Int(i.alert_milli),
                        CsvCell::MoneyPaise(i.unit_cost_paise),
                        CsvCell::Text(i.expiry_date.clone()),
                        CsvCell::Text(i.batch_no.clone()),
                    ]);
                }
            }
            "suppliers" => {
                for s in self.tools.suppliers.values() {
                    rows.push(vec![
                        CsvCell::Text(s.id.clone()),
                        CsvCell::Text(s.name.clone()),
                        CsvCell::Text(s.contact.clone()),
                        CsvCell::Text(if p.redact_pii { mask_phone(&s.phone) } else { s.phone.clone() }),
                        CsvCell::Text(if p.redact_pii { mask_email(&s.email) } else { s.email.clone() }),
                        CsvCell::Text(s.gstin.clone()),
                        CsvCell::Text(s.payment_terms.clone()),
                        CsvCell::MoneyPaise(s.payable_paise),
                    ]);
                }
            }
            "purchase_orders" => {
                for po in self.tools.purchase_orders.values() {
                    if !oid_ok(&po.outlet_id) { continue; }
                    rows.push(vec![
                        CsvCell::Text(po.id.clone()),
                        CsvCell::Text(po.outlet_id.clone()),
                        CsvCell::Text(po.supplier_id.clone()),
                        CsvCell::Text(po.status.clone()),
                        CsvCell::MoneyPaise(po.total_paise),
                        CsvCell::Int(po.created_unix as i64),
                    ]);
                }
            }
            "employees" => {
                for e in self.tools.employees.values() {
                    if !oid_ok(&e.outlet_id) { continue; }
                    rows.push(vec![
                        CsvCell::Text(e.id.clone()),
                        CsvCell::Text(e.emp_code.clone()),
                        CsvCell::Text(e.outlet_id.clone()),
                        CsvCell::Text(e.full_name.clone()),
                        CsvCell::Text(e.designation.clone()),
                        CsvCell::Text(e.role.clone()),
                        CsvCell::MoneyPaise(e.monthly_ctc_paise),
                        CsvCell::Int(i64::from(e.annual_leave_cap)),
                        CsvCell::Int(i64::from(e.leaves_used)),
                        CsvCell::Bool(e.active),
                    ]);
                }
            }
            "cash_entries" => {
                for c in &self.cash_entries {
                    if !oid_ok(&c.outlet_id) { continue; }
                    rows.push(vec![
                        CsvCell::Int(c.id as i64),
                        CsvCell::Text(c.outlet_id.clone()),
                        CsvCell::Text(c.category.clone()),
                        CsvCell::Text(c.direction.clone()),
                        CsvCell::MoneyPaise(c.amount_paise),
                        CsvCell::Text(c.status.clone()),
                        CsvCell::Text(c.requester_id.clone()),
                        CsvCell::Text(c.approved_by.clone().unwrap_or_default()),
                        CsvCell::Text(c.note.clone()),
                        CsvCell::Int(c.created_unix as i64),
                    ]);
                }
            }
            "party_invoices" => {
                for pi in self.tools.party_invoices.values() {
                    if !oid_ok(&pi.outlet_id) { continue; }
                    rows.push(vec![
                        CsvCell::Text(pi.id.clone()),
                        CsvCell::Text(pi.outlet_id.clone()),
                        CsvCell::Text(pi.kind.clone()),
                        CsvCell::Text(pi.party_name.clone()),
                        CsvCell::Text(pi.invoice_ref.clone()),
                        CsvCell::MoneyPaise(pi.amount_paise),
                        CsvCell::MoneyPaise(pi.paid_paise),
                        CsvCell::Text(pi.due_date.clone()),
                        CsvCell::Text(pi.status.clone()),
                    ]);
                }
            }
            "ledger" => {
                for j in &self.tools.journal {
                    if !oid_ok(&j.outlet_id) || !date_ok(&j.entry_date) { continue; }
                    for l in &j.lines {
                        rows.push(vec![
                            CsvCell::Text(j.id.clone()),
                            CsvCell::Text(j.entry_date.clone()),
                            CsvCell::Text(j.outlet_id.clone()),
                            CsvCell::Text(j.reference.clone()),
                            CsvCell::Text(j.memo.clone()),
                            CsvCell::Text(l.account_head.clone()),
                            CsvCell::MoneyPaise(l.debit_paise),
                            CsvCell::MoneyPaise(l.credit_paise),
                        ]);
                    }
                }
            }
            _ => return HttpResponse::json("404 Not Found", json!({ "error": "EXPORT_RESOURCE_NOT_FOUND" })),
        }

        let row_count = rows.len();
        let csv = match build_safe_csv_document(
            spec.columns,
            &rows,
            CsvOptions {
                include_bom: p.bom,
                crlf: true,
                delimiter: p.delimiter,
                max_rows: MAX_CSV_EXPORT_ROWS,
            },
        ) {
            Ok(c) => c,
            Err(_) => {
                return HttpResponse::json(
                    "422 Unprocessable Entity",
                    json!({ "error": "CSV_ROW_LIMIT_EXCEEDED", "max_rows": MAX_CSV_EXPORT_ROWS }),
                );
            }
        };
        if csv.len() > MAX_CSV_EXPORT_BYTES {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "CSV_BYTE_LIMIT_EXCEEDED", "max_bytes": MAX_CSV_EXPORT_BYTES }),
            );
        }

        let digest = hex_encode(&sha256(csv.as_bytes()));
        let filename = safe_export_filename(spec.file_base, "csv");
        let audit_oid = p.outlet_id.unwrap_or("global");
        self.log_audit(
            &sess.user_id,
            "export.csv",
            spec.key,
            audit_oid,
            now,
            &format!("rows={row_count};sha256={}", &digest[..12]),
        );

        if p.download {
            HttpResponse {
                status: "200 OK",
                body: csv,
                raw_body: None,
                extra_headers: vec![
                    ("Content-Type".to_owned(), "text/csv; charset=utf-8".to_owned()),
                    ("Content-Disposition".to_owned(), format!("attachment; filename=\"{filename}\"")),
                    ("Cache-Control".to_owned(), "private, no-store".to_owned()),
                    ("X-Export-Sha256".to_owned(), digest),
                    ("X-Export-Row-Count".to_owned(), row_count.to_string()),
                ],
            }
        } else {
            HttpResponse::json(
                "200 OK",
                json!({
                    "filename": filename,
                    "content_type": "text/csv; charset=utf-8",
                    "resource": spec.key,
                    "row_count": row_count,
                    "bom": p.bom,
                    "delimiter": p.delimiter.to_string(),
                    "sha256": digest,
                    "csv": csv,
                }),
            )
        }
    }
}
