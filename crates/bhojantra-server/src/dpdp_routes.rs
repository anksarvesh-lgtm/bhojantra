//! DPDP Act 2023 Privacy, Consent (incl. Parental Gate), Data-Principal Requests,
//! Right-to-Access Export, and Live PII Erasure with 8-Year GST Invoice Retention.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::models::Role;
use bhojantra_core::security::{hex_encode, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

pub const GST_STATUTORY_RETENTION_YEARS: u8 = 8;
pub const DPDP_SLA_SECS: u64 = 30 * 86_400;
pub const ERASED_NAME_MARKER: &str = "[ERASED-DPDP]";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DpdpConsentRow {
    pub customer_id: String,
    pub dpdp_consent: bool,
    pub is_minor_flag: bool,
    pub parental_consent_unix: Option<u64>,
    pub marketing_opt_out: bool,
    pub notice_version: String,
    pub consent_at_unix: u64,
    pub withdrawn_at_unix: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DpdpRequestRow {
    pub id: String,
    pub customer_id: String,
    pub request_type: String, // erasure | access | correction | withdraw_consent
    pub reason: String,
    pub status: String, // pending | completed
    pub due_unix: u64,
    pub completed_by: Option<String>,
    pub completed_unix: Option<u64>,
    pub created_unix: u64,
}

/// Zero-PII erasure receipt (stores SHA-256 of subject identifier only).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DpdpErasureReceipt {
    pub id: String,
    pub subject_sha256: String,
    pub invoices_retained_count: usize,
    pub orders_scrubbed_count: usize,
    pub gst_retention_years: u8,
    pub executed_by: String,
    pub reason: String,
    pub executed_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DpdpState {
    pub consents: BTreeMap<String, DpdpConsentRow>,
    pub requests: BTreeMap<String, DpdpRequestRow>,
    pub erasures: Vec<DpdpErasureReceipt>,
}

impl DpdpState {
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

fn last_10_digits(raw: &str) -> String {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.len() >= 10 {
        digits[digits.len() - 10..].to_owned()
    } else {
        digits
    }
}

impl ServerState {
    pub(crate) fn dispatch_dpdp(&mut self, req: &HttpRequest, now: u64) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/v1/dpdp/consent") => self.dpdp_record_consent(req, now),
            ("GET", "/v1/dpdp/requests") => self.dpdp_list_requests(req, now),
            ("POST", "/v1/dpdp/requests") => self.dpdp_create_request(req, now),
            ("POST", "/v1/dpdp/erase-customer") => self.dpdp_erase_customer(req, now),
            ("GET", "/v1/dpdp/export") => self.dpdp_export_customer(req, now),
            ("GET", "/v1/dpdp/erasures") => self.dpdp_list_erasures(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn dpdp_record_consent(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let cid = v.get("customer_id").and_then(Value::as_str).unwrap_or("").trim();
        let consented = v.get("dpdp_consent").and_then(Value::as_bool).unwrap_or(false);
        let is_minor = v.get("is_minor_flag").and_then(Value::as_bool).unwrap_or(false);
        let parental_ack = v.get("parental_consent_ack").and_then(Value::as_bool).unwrap_or(false);
        if cid.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "CUSTOMER_ID_REQUIRED" }));
        }
        if !consented {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "DPDP_CONSENT_REQUIRED" }));
        }
        if is_minor && !parental_ack {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PARENTAL_CONSENT_REQUIRED" }));
        }
        let marketing_opt_out = v.get("marketing_opt_out").and_then(Value::as_bool).unwrap_or(true);
        let row = DpdpConsentRow {
            customer_id: cid.to_owned(),
            dpdp_consent: true,
            is_minor_flag: is_minor,
            parental_consent_unix: is_minor.then_some(now),
            marketing_opt_out,
            notice_version: v
                .get("notice_version")
                .and_then(Value::as_str)
                .unwrap_or("dpdp-2023-v1")
                .to_owned(),
            consent_at_unix: now,
            withdrawn_at_unix: None,
        };
        self.dpdp.consents.insert(cid.to_owned(), row.clone());
        self.log_audit(&sess.user_id, "dpdp.consent", cid, "*", now, "recorded");
        HttpResponse::json("201 Created", json!({ "ok": true, "consent": row }))
    }

    fn dpdp_list_requests(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let list: Vec<_> = self.dpdp.requests.values().collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "requests": list }))
    }

    fn dpdp_create_request(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let cid = v.get("customer_id").and_then(Value::as_str).unwrap_or("").trim();
        let rtype = v.get("request_type").and_then(Value::as_str).unwrap_or("erasure");
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("customer request").trim();
        if cid.is_empty() || !matches!(rtype, "erasure" | "access" | "correction" | "withdraw_consent") {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_DPDP_REQUEST" }));
        }
        let id = new_uuid_v7();
        let row = DpdpRequestRow {
            id: id.clone(),
            customer_id: cid.to_owned(),
            request_type: rtype.to_owned(),
            reason: reason.to_owned(),
            status: "pending".to_owned(),
            due_unix: now.saturating_add(DPDP_SLA_SECS),
            completed_by: None,
            completed_unix: None,
            created_unix: now,
        };
        self.dpdp.requests.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "dpdp.request_open", &id, "*", now, rtype);
        HttpResponse::json("201 Created", json!({ "ok": true, "request": row }))
    }

    /// Erases customer PII across `tools.customers` AND matching `orders.customer_phone`
    /// while strictly retaining GST invoice numbers, dates, and tax totals (`8 years`).
    fn dpdp_erase_customer(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !matches!(sess.role, Role::Founder | Role::Owner | Role::Admin) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "ADMIN_OR_FOUNDER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let cid = v.get("customer_id").and_then(Value::as_str).unwrap_or("").trim();
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("").trim();
        let retain_b2b_gstin = v.get("retain_b2b_gstin").and_then(Value::as_bool).unwrap_or(true);
        if cid.is_empty() || reason.len() < 5 {
            return HttpResponse::json("400 Bad Request", json!({ "error": "CUSTOMER_ID_AND_REASON_MIN_5" }));
        }
        let Some(cust) = self.tools.customers.get_mut(cid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        };
        let phone_key = last_10_digits(&cust.phone);
        let subj_hash = hex_encode(&sha256(format!("{cid}:{phone_key}").as_bytes()));
        cust.name = ERASED_NAME_MARKER.to_owned();
        cust.phone = String::new();
        cust.email = String::new();
        if !retain_b2b_gstin {
            cust.gstin = String::new();
        }

        // Scrub PII from orders while keeping every GST invoice & paise total intact.
        let mut orders_scrubbed = 0usize;
        let mut invoices_retained = 0usize;
        if phone_key.len() == 10 {
            for order in self.orders.values_mut() {
                if order
                    .customer_phone
                    .as_deref()
                    .is_some_and(|p| last_10_digits(p) == phone_key)
                {
                    order.customer_phone = None;
                    orders_scrubbed += 1;
                    if order.invoice_no.is_some() {
                        invoices_retained += 1;
                    }
                }
            }
        }
        if let Some(c) = self.dpdp.consents.get_mut(cid) {
            c.withdrawn_at_unix = Some(now);
            c.dpdp_consent = false;
        }
        for r in self.dpdp.requests.values_mut().filter(|r| r.customer_id == cid && r.status == "pending") {
            r.status = "completed".to_owned();
            r.completed_by = Some(sess.user_id.clone());
            r.completed_unix = Some(now);
        }
        let receipt = DpdpErasureReceipt {
            id: new_uuid_v7(),
            subject_sha256: subj_hash,
            invoices_retained_count: invoices_retained,
            orders_scrubbed_count: orders_scrubbed,
            gst_retention_years: GST_STATUTORY_RETENTION_YEARS,
            executed_by: sess.user_id.clone(),
            reason: reason.to_owned(),
            executed_unix: now,
        };
        self.dpdp.erasures.push(receipt.clone());
        // Zero PII written into the immutable audit trail.
        self.log_audit(
            &sess.user_id,
            "dpdp.erase_customer",
            &receipt.subject_sha256,
            "*",
            now,
            &format!("scrubbed={orders_scrubbed} gst_retained={invoices_retained}"),
        );
        HttpResponse::json(
            "200 OK",
            json!({
                "ok": true,
                "receipt": receipt,
                "gst_invoices_retained": true,
            }),
        )
    }

    fn dpdp_export_customer(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Some(cid) = query_param(req, "customer_id") else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "CUSTOMER_ID_REQUIRED" }));
        };
        let Some(cust) = self.tools.customers.get(cid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        };
        let phone_key = last_10_digits(&cust.phone);
        let invoices: Vec<Value> = self
            .orders
            .values()
            .filter(|o| {
                phone_key.len() == 10
                    && o.customer_phone
                        .as_deref()
                        .is_some_and(|p| last_10_digits(p) == phone_key)
            })
            .map(|o| {
                json!({
                    "invoice_no": o.invoice_no,
                    "business_date": o.business_date,
                    "taxable_paise": o.pricing.taxable_paise,
                    "total_tax_paise": o.pricing.total_tax_paise,
                    "grand_total_paise": o.pricing.grand_total_paise,
                })
            })
            .collect();
        let reqs: Vec<_> = self
            .dpdp
            .requests
            .values()
            .filter(|r| r.customer_id == cid)
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "profile": cust,
                "consent": self.dpdp.consents.get(cid),
                "privacy_requests": reqs,
                "gst_invoices": invoices,
                "gst_retention_years": GST_STATUTORY_RETENTION_YEARS,
            }),
        )
    }

    fn dpdp_list_erasures(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        HttpResponse::json(
            "200 OK",
            json!({ "count": self.dpdp.erasures.len(), "erasures": self.dpdp.erasures }),
        )
    }
}
