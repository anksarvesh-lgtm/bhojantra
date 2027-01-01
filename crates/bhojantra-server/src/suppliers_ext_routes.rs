//! Feature #40 Hardened Supplier Records, Dues, Payments & Statements
//! (dispatched ahead of `dispatch_stock_suppliers` and `dispatch_tools`):
//! - Upgrades `GET/POST /v1/suppliers`, `PUT/PATCH/DELETE /v1/suppliers/{id}`:
//!   - Search/dues filter & sorting, name >= 2, GSTIN (15-char alphanumeric), email checks,
//!     duplicate name/GSTIN guard (`409`), and delete guard for both dues and open POs (`409`).
//! - Upgrades `POST /v1/suppliers/{id}/pay`:
//!   - Enforces management role (`can_approve_cash()`), outlet RBAC, idempotency key,
//!     payment method/reference tracking, and atomic journal-first posting (no silent drop).
//! - Adds `GET /v1/suppliers/dues/summary`, `GET /v1/suppliers/{id}/statement`, and
//!   `POST /v1/suppliers/{id}/adjust-dues`.
//! - Persists atomically to `bhojantra_suppliers_ext.json` (DDL mirror: migration 046).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param, JournalEntryRow, LedgerLineRow, SupplierRow};
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_SUPPLIER_PAYMENTS: usize = 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupplierPaymentRecord {
    pub id: String,
    pub supplier_id: String,
    pub outlet_id: String,
    pub kind: String, // "payment" | "adjustment_add" | "adjustment_sub"
    pub amount_paise: i64,
    pub method: String,
    pub reference: String,
    pub idempotency_key: Option<String>,
    pub note: String,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SuppliersExtState {
    pub payments: Vec<SupplierPaymentRecord>,
    pub seen_idem_keys: BTreeMap<String, String>,
}

impl SuppliersExtState {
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

    fn record_payment(&mut self, rec: SupplierPaymentRecord) {
        if let Some(k) = rec.idempotency_key.as_ref() {
            self.seen_idem_keys.insert(k.clone(), rec.id.clone());
        }
        self.payments.push(rec);
        if self.payments.len() > MAX_SUPPLIER_PAYMENTS {
            let drop_n = self.payments.len() - MAX_SUPPLIER_PAYMENTS;
            self.payments.drain(0..drop_n);
        }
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

fn is_valid_gstin(raw: &str) -> bool {
    raw.is_empty() || (raw.len() == 15 && raw.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn is_valid_email(raw: &str) -> bool {
    raw.is_empty() || (raw.contains('@') && raw.contains('.'))
}

impl ServerState {
    pub(crate) fn dispatch_suppliers_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("GET", "/v1/suppliers") => return Some(self.sx_list(req, now)),
            ("POST", "/v1/suppliers") => return Some(self.sx_create(req, now)),
            ("GET", "/v1/suppliers/dues/summary") => return Some(self.sx_dues_summary(req, now)),
            _ => {}
        }

        if let Some(rest) = p.strip_prefix("/v1/suppliers/") {
            if let Some((id, action)) = rest.split_once('/') {
                if !id.is_empty() {
                    return match (m, action) {
                        ("POST", "pay") => Some(self.sx_pay(req, id, now)),
                        ("POST", "adjust-dues") => Some(self.sx_adjust(req, id, now)),
                        ("GET", "statement") => Some(self.sx_statement(req, id, now)),
                        _ => None,
                    };
                }
            } else if !rest.is_empty() {
                return match m {
                    "PUT" | "PATCH" => Some(self.sx_update(req, rest, now)),
                    "DELETE" => Some(self.sx_delete(req, rest, now)),
                    _ => None,
                };
            }
        }
        None
    }

    fn sx_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let q = query_param(req, "q").map(|s| s.to_ascii_lowercase());
        let has_dues = query_param(req, "has_dues").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let sort = query_param(req, "sort").unwrap_or("name");
        let mut list: Vec<&SupplierRow> = self
            .tools
            .suppliers
            .values()
            .filter(|s| !has_dues || s.payable_paise > 0)
            .filter(|s| {
                q.as_deref().map_or(true, |kw| {
                    s.name.to_ascii_lowercase().contains(kw)
                        || s.gstin.to_ascii_lowercase().contains(kw)
                        || s.phone.contains(kw)
                })
            })
            .collect();
        if sort == "dues_desc" {
            list.sort_by(|a, b| b.payable_paise.cmp(&a.payable_paise));
        } else {
            list.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
        }
        let total_payable: i64 = list.iter().map(|s| s.payable_paise).sum();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "total_payable_paise": total_payable, "suppliers": list }))
    }

    fn sx_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 120);
        let gstin = clean(v.get("gstin").and_then(Value::as_str).unwrap_or(""), 15).to_ascii_uppercase();
        let email = clean(v.get("email").and_then(Value::as_str).unwrap_or(""), 120);
        if name.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SUPPLIER_NAME_REQUIRED" }));
        }
        if !is_valid_gstin(&gstin) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GSTIN" }));
        }
        if !is_valid_email(&email) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EMAIL" }));
        }
        if self.tools.suppliers.values().any(|s| s.name.eq_ignore_ascii_case(&name)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_SUPPLIER_NAME" }));
        }
        if !gstin.is_empty() && self.tools.suppliers.values().any(|s| s.gstin == gstin) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_SUPPLIER_GSTIN" }));
        }
        let row = SupplierRow {
            id: new_uuid_v7(),
            name: name.clone(),
            contact: clean(v.get("contact").and_then(Value::as_str).unwrap_or(""), 80),
            phone: clean(v.get("phone").and_then(Value::as_str).unwrap_or(""), 24),
            email,
            gstin,
            payment_terms: clean(v.get("payment_terms").and_then(Value::as_str).unwrap_or("Net 15"), 48),
            payable_paise: 0,
        };
        self.tools.suppliers.insert(row.id.clone(), row.clone());
        self.log_audit(&sess.user_id, "supplier.create", &row.id, "global", now, &name);
        HttpResponse::json("201 Created", json!({ "supplier": row }))
    }

    fn sx_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        if !self.tools.suppliers.contains_key(id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        }
        if let Some(n) = v.get("name").and_then(Value::as_str).map(|x| clean(x, 120)) {
            if n.len() < 2 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SUPPLIER_NAME_REQUIRED" }));
            }
            if self.tools.suppliers.values().any(|s| s.id != id && s.name.eq_ignore_ascii_case(&n)) {
                return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_SUPPLIER_NAME" }));
            }
        }
        if let Some(g) = v.get("gstin").and_then(Value::as_str).map(|x| clean(x, 15).to_ascii_uppercase()) {
            if !is_valid_gstin(&g) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GSTIN" }));
            }
            if !g.is_empty() && self.tools.suppliers.values().any(|s| s.id != id && s.gstin == g) {
                return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_SUPPLIER_GSTIN" }));
            }
        }
        if let Some(e) = v.get("email").and_then(Value::as_str).map(|x| clean(x, 120)) {
            if !is_valid_email(&e) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EMAIL" }));
            }
        }
        let s = self.tools.suppliers.get_mut(id).unwrap();
        if let Some(n) = v.get("name").and_then(Value::as_str) { s.name = clean(n, 120); }
        if let Some(c) = v.get("contact").and_then(Value::as_str) { s.contact = clean(c, 80); }
        if let Some(p) = v.get("phone").and_then(Value::as_str) { s.phone = clean(p, 24); }
        if let Some(e) = v.get("email").and_then(Value::as_str) { s.email = clean(e, 120); }
        if let Some(g) = v.get("gstin").and_then(Value::as_str) { s.gstin = clean(g, 15).to_ascii_uppercase(); }
        if let Some(t) = v.get("payment_terms").and_then(Value::as_str) { s.payment_terms = clean(t, 48); }
        let snap = s.clone();
        self.log_audit(&sess.user_id, "supplier.update", id, "global", now, &snap.name);
        HttpResponse::json("200 OK", json!({ "supplier": snap }))
    }

    fn sx_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Some(s) = self.tools.suppliers.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        };
        if s.payable_paise > 0 {
            return HttpResponse::json("409 Conflict", json!({ "error": "SUPPLIER_HAS_DUES" }));
        }
        let has_open_po = self
            .tools
            .purchase_orders
            .values()
            .any(|po| po.supplier_id == id && !matches!(po.status.as_str(), "received" | "cancelled"));
        if has_open_po {
            return HttpResponse::json("409 Conflict", json!({ "error": "SUPPLIER_HAS_OPEN_POS" }));
        }
        self.tools.suppliers.remove(id);
        self.log_audit(&sess.user_id, "supplier.delete", id, "global", now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn sx_pay(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let idem = req
            .header("x-idempotency-key")
            .or_else(|| v.get("idempotency_key").and_then(Value::as_str))
            .map(|s| clean(s, 80))
            .filter(|s| !s.is_empty());
        if let Some(ref k) = idem {
            if let Some(prev_id) = self.suppliers_ext.seen_idem_keys.get(k) {
                let rem = self.tools.suppliers.get(id).map_or(0, |s| s.payable_paise);
                return HttpResponse::json("200 OK", json!({ "supplier_id": id, "payment_id": prev_id, "replayed": true, "remaining_payable_paise": rem }));
            }
        }
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let Some(payable) = self.tools.suppliers.get(id).map(|s| s.payable_paise) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        };
        let amt = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        if amt <= 0 || amt > payable {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PAYMENT_AMOUNT", "payable_paise": payable }));
        }
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let entry_date = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).to_string();
        let mk = month_key_from_date(&entry_date);
        // Post journal FIRST so period lock or ledger failure never leaves payable mutated
        if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
            id: new_uuid_v7(),
            outlet_id: outlet_id.clone(),
            month_key: mk,
            entry_date,
            reference: format!("SUP-PAY-{id}"),
            memo: "Supplier payable settlement".to_owned(),
            lines: vec![
                LedgerLineRow { account_head: "2000 Accounts Payable".into(), debit_paise: amt, credit_paise: 0 },
                LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: 0, credit_paise: amt },
            ],
            actor_id: sess.user_id.clone(),
            created_unix: now,
        }) {
            return HttpResponse::json("409 Conflict", json!({ "error": code }));
        }
        self.tools.suppliers.get_mut(id).unwrap().payable_paise -= amt;
        let remaining = self.tools.suppliers[id].payable_paise;
        let method = clean(v.get("method").and_then(Value::as_str).unwrap_or("bank_transfer"), 32).to_ascii_lowercase();
        let reference = clean(v.get("reference").and_then(Value::as_str).unwrap_or(""), 80);
        let pid = format!("SPY-{}", new_uuid_v7().to_ascii_uppercase());
        self.suppliers_ext.record_payment(SupplierPaymentRecord {
            id: pid.clone(),
            supplier_id: id.to_owned(),
            outlet_id: outlet_id.clone(),
            kind: "payment".to_owned(),
            amount_paise: amt,
            method,
            reference,
            idempotency_key: idem,
            note: clean(v.get("note").and_then(Value::as_str).unwrap_or(""), 160),
            actor: sess.user_id.clone(),
            ts_unix: now,
        });
        self.log_audit(&sess.user_id, "supplier.pay", id, &outlet_id, now, &format!("paid={amt};rem={remaining}"));
        HttpResponse::json(
            "200 OK",
            json!({ "supplier_id": id, "payment_id": pid, "paid_paise": amt, "remaining_payable_paise": remaining, "replayed": false }),
        )
    }

    fn sx_adjust(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amt = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        let dir = clean(v.get("direction").and_then(Value::as_str).unwrap_or("increase"), 16).to_ascii_lowercase();
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or(""), 160);
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if amt <= 0 || reason.len() < 3 || !matches!(dir.as_str(), "increase" | "decrease") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_ADJUSTMENT" }));
        }
        let Some(payable) = self.tools.suppliers.get(id).map(|s| s.payable_paise) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        };
        if dir == "decrease" && amt > payable {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ADJUSTMENT_EXCEEDS_PAYABLE" }));
        }
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let entry_date = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).to_string();
        let mk = month_key_from_date(&entry_date);
        let lines = if dir == "increase" {
            vec![
                LedgerLineRow { account_head: "5900 Purchase Adjustment".into(), debit_paise: amt, credit_paise: 0 },
                LedgerLineRow { account_head: "2000 Accounts Payable".into(), debit_paise: 0, credit_paise: amt },
            ]
        } else {
            vec![
                LedgerLineRow { account_head: "2000 Accounts Payable".into(), debit_paise: amt, credit_paise: 0 },
                LedgerLineRow { account_head: "5900 Purchase Adjustment".into(), debit_paise: 0, credit_paise: amt },
            ]
        };
        if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
            id: new_uuid_v7(), outlet_id: outlet_id.clone(), month_key: mk, entry_date,
            reference: format!("SUP-ADJ-{id}"), memo: reason.clone(), lines,
            actor_id: sess.user_id.clone(), created_unix: now,
        }) {
            return HttpResponse::json("409 Conflict", json!({ "error": code }));
        }
        let s = self.tools.suppliers.get_mut(id).unwrap();
        if dir == "increase" { s.payable_paise += amt; } else { s.payable_paise -= amt; }
        let rem = s.payable_paise;
        self.suppliers_ext.record_payment(SupplierPaymentRecord {
            id: format!("SAJ-{}", new_uuid_v7().to_ascii_uppercase()),
            supplier_id: id.to_owned(), outlet_id: outlet_id.clone(),
            kind: if dir == "increase" { "adjustment_add".to_owned() } else { "adjustment_sub".to_owned() },
            amount_paise: amt, method: "adjustment".to_owned(), reference: String::new(),
            idempotency_key: None, note: reason.clone(), actor: sess.user_id.clone(), ts_unix: now,
        });
        self.log_audit(&sess.user_id, "supplier.adjust_dues", id, &outlet_id, now, &format!("{dir}={amt};{reason}"));
        HttpResponse::json("200 OK", json!({ "supplier_id": id, "direction": dir, "amount_paise": amt, "remaining_payable_paise": rem }))
    }

    fn sx_dues_summary(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let mut with_dues: Vec<&SupplierRow> = self.tools.suppliers.values().filter(|s| s.payable_paise > 0).collect();
        with_dues.sort_by(|a, b| b.payable_paise.cmp(&a.payable_paise));
        let total_dues: i64 = with_dues.iter().map(|s| s.payable_paise).sum();
        let total_paid: i64 = self.suppliers_ext.payments.iter().filter(|p| p.kind == "payment").map(|p| p.amount_paise).sum();
        HttpResponse::json("200 OK", json!({
            "suppliers_with_dues": with_dues.len(),
            "total_payable_paise": total_dues,
            "total_paid_logged_paise": total_paid,
            "top_creditors": with_dues.into_iter().take(10).collect::<Vec<_>>(),
        }))
    }

    fn sx_statement(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(s) = self.tools.suppliers.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SUPPLIER_NOT_FOUND" }));
        };
        let pos: Vec<_> = self.tools.purchase_orders.values().filter(|po| po.supplier_id == id).collect();
        let payments: Vec<_> = self.suppliers_ext.payments.iter().filter(|p| p.supplier_id == id).collect();
        HttpResponse::json("200 OK", json!({
            "supplier": s,
            "purchase_orders": pos,
            "payments": payments,
            "payable_paise": s.payable_paise,
        }))
    }
}
