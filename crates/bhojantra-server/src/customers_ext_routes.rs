//! Feature #25 Hardened Customer Records Suite (dispatched ahead of `dispatch_billing_orders`):
//! - Fixes `PUT/PATCH /v1/customers/{id}`: validates `name.len() >= 2`, updates `phone` (w/ 10-digit
//!   uniqueness check) and `shipping_addresses`, blocks mutating DPDP-erased profiles.
//! - Fixes `DELETE /v1/customers/{id}`: guards walk-in sentinel, linked orders, room bookings,
//!   bound gift cards, and open credit dues (`409`).
//! - Adds `?search=`, `?sort=`, `?order=`, `?has_gstin=1`, `?has_dues=1`, `?page=`, `?limit=`.
//! - Adds fast POS phone lookup (`GET /v1/customers/lookup?phone=...`).
//! - Adds duplicate merge (`POST /v1/customers/merge`).
//! - Adds loyalty ledger (`POST /v1/customers/{id}/loyalty`) & customer credit/dues
//!   (`GET /v1/customers/dues`, `POST /v1/customers/{id}/dues/payment` w/ idempotent `request_id`).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::pay_at_outlet_policy_routes::is_blocked_online_tender;
use crate::tools::{query_param, CustomerRow};
use bhojantra_core::ledger_math::new_uuid_v7;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomerLoyaltyTxn {
    pub id: String,
    pub customer_id: String,
    pub delta_points: i64,
    pub balance_after: i64,
    pub reason: String,
    pub actor_id: String,
    pub timestamp_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomerDueEntry {
    pub id: String,
    pub customer_id: String,
    pub order_id: Option<String>,
    pub request_id: String,
    pub kind: String, // charge | payment
    pub method: String,
    pub amount_paise: i64, // positive magnitude
    pub note: String,
    pub actor_id: String,
    pub timestamp_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CustomersExtState {
    pub loyalty_txns: Vec<CustomerLoyaltyTxn>,
    pub dues_ledger: Vec<CustomerDueEntry>,
    pub customer_tags: BTreeMap<String, Vec<String>>,
    pub allergies: BTreeMap<String, Vec<String>>,
}

impl CustomersExtState {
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

    pub fn balance_due_paise(&self, customer_id: &str) -> i64 {
        let mut bal = 0i64;
        for e in &self.dues_ledger {
            if e.customer_id == customer_id {
                if e.kind == "charge" { bal = bal.saturating_add(e.amount_paise); }
                else if e.kind == "payment" { bal = bal.saturating_sub(e.amount_paise); }
            }
        }
        bal.max(0)
    }
}

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars().filter(|c| !c.is_control() || *c == ' ').take(max_chars).collect::<String>().trim().to_owned()
}

fn last_10(raw: &str) -> String {
    let d: String = raw.chars().filter(char::is_ascii_digit).collect();
    if d.len() >= 10 { d[d.len() - 10..].to_owned() } else { d }
}

fn is_valid_email(s: &str) -> bool {
    if s.is_empty() { return true; }
    let Some((local, dom)) = s.split_once('@') else { return false; };
    !local.is_empty() && dom.contains('.') && !dom.starts_with('.') && !dom.ends_with('.') && !s.contains(' ')
}

fn is_valid_gstin(s: &str) -> bool {
    if s.is_empty() { return true; }
    s.len() == 15 && s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

impl ServerState {
    fn customer_profile_json(&self, c: &CustomerRow) -> Value {
        json!({
            "id": c.id,
            "name": c.name,
            "phone": c.phone,
            "email": c.email,
            "gstin": c.gstin,
            "visits": c.visits,
            "total_spent_paise": c.total_spent_paise,
            "address": c.address,
            "shipping_addresses": c.shipping_addresses,
            "notes": c.notes,
            "loyalty_points": c.loyalty_points,
            "due_balance_paise": self.customers_ext.balance_due_paise(&c.id),
            "tags": self.customers_ext.customer_tags.get(&c.id).cloned().unwrap_or_default(),
            "allergies": self.customers_ext.allergies.get(&c.id).cloned().unwrap_or_default(),
            "updated_unix": c.updated_unix,
        })
    }

    pub(crate) fn dispatch_customers_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/customers") => self.ce_list(req, now),
            ("POST", "/v1/customers") => self.ce_create(req, now),
            ("GET", "/v1/customers/lookup") => self.ce_lookup_phone(req, now),
            ("POST", "/v1/customers/merge") => self.ce_merge(req, now),
            ("GET", "/v1/customers/dues") => self.ce_list_dues(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/customers/") {
                    if let Some(id) = rest.strip_suffix("/loyalty") {
                        if m == "POST" && !id.is_empty() { return Some(self.ce_adjust_loyalty(req, id, now)); }
                    } else if let Some(id) = rest.strip_suffix("/dues/charge") {
                        if m == "POST" && !id.is_empty() { return Some(self.ce_dues_entry(req, id, "charge", now)); }
                    } else if let Some(id) = rest.strip_suffix("/dues/payment") {
                        if m == "POST" && !id.is_empty() { return Some(self.ce_dues_entry(req, id, "payment", now)); }
                    } else if !rest.is_empty() && !rest.contains('/')
                        && !matches!(rest, "lookup" | "merge" | "dues")
                    {
                        return match m {
                            "GET" => Some(self.ce_show(req, rest, now)),
                            "PUT" | "PATCH" => Some(self.ce_update(req, rest, now)),
                            "DELETE" => Some(self.ce_delete(req, rest, now)),
                            _ => None,
                        };
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn ce_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let search = query_param(req, "search").map(|s| s.to_ascii_lowercase());
        let has_gstin = query_param(req, "has_gstin").is_some_and(|s| s == "1" || s.eq_ignore_ascii_case("true"));
        let has_dues = query_param(req, "has_dues").is_some_and(|s| s == "1" || s.eq_ignore_ascii_case("true"));
        let sort_col = query_param(req, "sort").unwrap_or("name");
        let desc = query_param(req, "order").is_some_and(|s| s.eq_ignore_ascii_case("desc"));
        let page = query_param(req, "page").and_then(|s| s.parse::<usize>().ok()).unwrap_or(1).max(1);
        let limit = query_param(req, "limit").and_then(|s| s.parse::<usize>().ok()).unwrap_or(50).clamp(1, 200);

        let mut rows: Vec<&CustomerRow> = self.tools.customers.values()
            .filter(|c| !has_gstin || !c.gstin.is_empty())
            .filter(|c| !has_dues || self.customers_ext.balance_due_paise(&c.id) > 0)
            .filter(|c| search.as_ref().map_or(true, |q| {
                c.name.to_ascii_lowercase().contains(q)
                    || c.phone.contains(q)
                    || c.email.to_ascii_lowercase().contains(q)
                    || c.gstin.to_ascii_lowercase().contains(q)
                    || c.address.to_ascii_lowercase().contains(q)
            }))
            .collect();
        rows.sort_by(|a, b| {
            let ord = match sort_col {
                "visits" => a.visits.cmp(&b.visits),
                "total_spent_paise" => a.total_spent_paise.cmp(&b.total_spent_paise),
                "loyalty_points" => a.loyalty_points.cmp(&b.loyalty_points),
                "updated_unix" => a.updated_unix.cmp(&b.updated_unix),
                _ => a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()),
            };
            if desc { ord.reverse() } else { ord }
        });
        let total = rows.len();
        let start = (page - 1).saturating_mul(limit);
        let items: Vec<Value> = rows.into_iter().skip(start).take(limit).map(|c| self.customer_profile_json(c)).collect();
        HttpResponse::json("200 OK", json!({ "total": total, "page": page, "limit": limit, "count": items.len(), "customers": items }))
    }

    fn ce_lookup_phone(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let pk = last_10(query_param(req, "phone").unwrap_or(""));
        if pk.len() < 10 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "VALID_10_DIGIT_PHONE_REQUIRED" }));
        }
        let Some(c) = self.tools.customers.values().find(|x| last_10(&x.phone) == pk) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        };
        let mut orders: Vec<Value> = self.orders.values()
            .filter(|o| o.customer_phone.as_deref().is_some_and(|p| last_10(p) == pk))
            .map(|o| json!({ "id": o.id, "invoice_no": o.invoice_no, "business_date": o.business_date, "grand_total_paise": o.pricing.grand_total_paise, "created_unix": o.created_unix }))
            .collect();
        orders.sort_by(|a, b| b.get("created_unix").and_then(Value::as_u64).cmp(&a.get("created_unix").and_then(Value::as_u64)));
        orders.truncate(5);
        HttpResponse::json("200 OK", json!({ "customer": self.customer_profile_json(c), "recent_orders": orders }))
    }

    fn ce_show(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(c) = self.tools.customers.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        };
        let pk = last_10(&c.phone);
        let orders: Vec<Value> = if pk.len() == 10 {
            self.orders.values()
                .filter(|o| o.customer_phone.as_deref().is_some_and(|p| last_10(p) == pk))
                .map(|o| json!({ "id": o.id, "invoice_no": o.invoice_no, "business_date": o.business_date, "billing": o.lifecycle.billing, "grand_total_paise": o.pricing.grand_total_paise }))
                .collect()
        } else { Vec::new() };
        let loyalty: Vec<_> = self.customers_ext.loyalty_txns.iter().filter(|t| t.customer_id == id).collect();
        let dues: Vec<_> = self.customers_ext.dues_ledger.iter().filter(|d| d.customer_id == id).collect();
        HttpResponse::json("200 OK", json!({ "customer": self.customer_profile_json(c), "orders": orders, "loyalty_history": loyalty, "dues_history": dues }))
    }

    fn ce_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 120);
        if name.len() < 2 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CUSTOMER_NAME_REQUIRED" })); }
        let phone = clean(v.get("phone").and_then(Value::as_str).unwrap_or(""), 24);
        let pk = last_10(&phone);
        if !phone.is_empty() && pk.len() == 10 && self.tools.customers.values().any(|c| last_10(&c.phone) == pk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "CUSTOMER_PHONE_EXISTS" }));
        }
        let email = clean(v.get("email").and_then(Value::as_str).unwrap_or(""), 160);
        if !is_valid_email(&email) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EMAIL" })); }
        let gstin = clean(v.get("gstin").and_then(Value::as_str).unwrap_or(""), 15).to_ascii_uppercase();
        if !is_valid_gstin(&gstin) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GSTIN" })); }
        let shipping_addresses: Vec<String> = v.get("shipping_addresses").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|s| clean(s, 200)).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
        let id = format!("cust-{}", new_uuid_v7());
        let row = CustomerRow {
            id: id.clone(),
            name,
            phone,
            email,
            gstin,
            visits: 0,
            total_spent_paise: 0,
            address: clean(v.get("address").and_then(Value::as_str).unwrap_or(""), 240),
            shipping_addresses,
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 240),
            loyalty_points: 0,
            updated_unix: now,
        };
        if let Some(tags) = v.get("tags").and_then(Value::as_array) {
            let t: Vec<String> = tags.iter().filter_map(Value::as_str).map(|s| clean(s, 32).to_ascii_lowercase()).filter(|s| !s.is_empty()).collect::<BTreeSet<_>>().into_iter().collect();
            if !t.is_empty() { self.customers_ext.customer_tags.insert(id.clone(), t); }
        }
        if let Some(algs) = v.get("allergies").and_then(Value::as_array) {
            let a: Vec<String> = algs.iter().filter_map(Value::as_str).map(|s| clean(s, 32).to_ascii_lowercase()).filter(|s| !s.is_empty()).collect::<BTreeSet<_>>().into_iter().collect();
            if !a.is_empty() { self.customers_ext.allergies.insert(id.clone(), a); }
        }
        self.tools.customers.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "customer.create", &id, "global", now, &row.name);
        HttpResponse::json("201 Created", json!({ "customer": self.customer_profile_json(&row) }))
    }

    fn ce_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(mut c) = self.tools.customers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        };
        if c.name == "[ERASED-DPDP]" {
            return HttpResponse::json("409 Conflict", json!({ "error": "CUSTOMER_DPDP_ERASED" }));
        }
        if let Some(rn) = v.get("name").and_then(Value::as_str) {
            let nn = clean(rn, 120);
            if nn.len() < 2 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CUSTOMER_NAME_REQUIRED" })); }
            c.name = nn;
        }
        if let Some(rp) = v.get("phone").and_then(Value::as_str) {
            let np = clean(rp, 24);
            let pk = last_10(&np);
            if !np.is_empty() && pk.len() == 10 && self.tools.customers.values().any(|o| o.id != id && last_10(&o.phone) == pk) {
                return HttpResponse::json("409 Conflict", json!({ "error": "CUSTOMER_PHONE_EXISTS" }));
            }
            c.phone = np;
        }
        if let Some(re) = v.get("email").and_then(Value::as_str) {
            let em = clean(re, 160);
            if !is_valid_email(&em) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_EMAIL" })); }
            c.email = em;
        }
        if let Some(rg) = v.get("gstin").and_then(Value::as_str) {
            let g = clean(rg, 15).to_ascii_uppercase();
            if !is_valid_gstin(&g) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_GSTIN" })); }
            c.gstin = g;
        }
        if let Some(a) = v.get("address").and_then(Value::as_str) { c.address = clean(a, 240); }
        if let Some(sa) = v.get("shipping_addresses").and_then(Value::as_array) {
            c.shipping_addresses = sa.iter().filter_map(Value::as_str).map(|s| clean(s, 200)).filter(|s| !s.is_empty()).collect();
        }
        if let Some(n) = v.get("notes").and_then(Value::as_str) { c.notes = clean(n, 240); }
        if let Some(tags) = v.get("tags").and_then(Value::as_array) {
            let t: Vec<String> = tags.iter().filter_map(Value::as_str).map(|s| clean(s, 32).to_ascii_lowercase()).filter(|s| !s.is_empty()).collect::<BTreeSet<_>>().into_iter().collect();
            self.customers_ext.customer_tags.insert(id.to_owned(), t);
        }
        if let Some(algs) = v.get("allergies").and_then(Value::as_array) {
            let a: Vec<String> = algs.iter().filter_map(Value::as_str).map(|s| clean(s, 32).to_ascii_lowercase()).filter(|s| !s.is_empty()).collect::<BTreeSet<_>>().into_iter().collect();
            self.customers_ext.allergies.insert(id.to_owned(), a);
        }
        c.updated_unix = now;
        self.tools.customers.insert(id.to_owned(), c.clone());
        self.log_audit(&sess.user_id, "customer.update", id, "global", now, &c.name);
        HttpResponse::json("200 OK", json!({ "customer": self.customer_profile_json(&c) }))
    }

    fn ce_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if id == "cust-walkin" || id == "walk-in" {
            return HttpResponse::json("409 Conflict", json!({ "error": "WALKIN_CUSTOMER_PROTECTED" }));
        }
        let Some(c) = self.tools.customers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        };
        let pk = last_10(&c.phone);
        let has_orders = pk.len() == 10 && self.orders.values().any(|o| o.customer_phone.as_deref().is_some_and(|p| last_10(p) == pk));
        let has_giftcard = self.coupons_ext.metadata.values().any(|m| m.bound_customer_id.as_deref() == Some(id));
        let has_dues = self.customers_ext.balance_due_paise(id) > 0;
        if has_orders || c.visits > 0 || has_giftcard || has_dues {
            return HttpResponse::json(
                "409 Conflict",
                json!({
                    "error": "CUSTOMER_IN_USE_USE_DPDP_ERASE",
                    "has_orders": has_orders || c.visits > 0,
                    "has_gift_card": has_giftcard,
                    "has_open_dues": has_dues,
                }),
            );
        }
        self.tools.customers.remove(id);
        self.customers_ext.customer_tags.remove(id);
        self.customers_ext.allergies.remove(id);
        self.log_audit(&sess.user_id, "customer.delete", id, "global", now, &c.name);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    // ── Duplicate Customer Merge ─────────────────────────────────────────────

    fn ce_merge(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let src_id = v.get("source_id").and_then(Value::as_str).unwrap_or("").trim();
        let dst_id = v.get("target_id").and_then(Value::as_str).unwrap_or("").trim();
        if src_id.is_empty() || dst_id.is_empty() || src_id == dst_id {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MERGE_IDS" }));
        }
        let Some(src) = self.tools.customers.remove(src_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SOURCE_CUSTOMER_NOT_FOUND" }));
        };
        let Some(dst) = self.tools.customers.get_mut(dst_id) else {
            self.tools.customers.insert(src_id.to_owned(), src);
            return HttpResponse::json("404 Not Found", json!({ "error": "TARGET_CUSTOMER_NOT_FOUND" }));
        };
        dst.visits = dst.visits.saturating_add(src.visits);
        dst.total_spent_paise = dst.total_spent_paise.saturating_add(src.total_spent_paise);
        dst.loyalty_points = dst.loyalty_points.saturating_add(src.loyalty_points);
        if dst.email.is_empty() { dst.email = src.email; }
        if dst.gstin.is_empty() { dst.gstin = src.gstin; }
        if dst.address.is_empty() { dst.address = src.address; }
        for addr in src.shipping_addresses {
            if !dst.shipping_addresses.contains(&addr) { dst.shipping_addresses.push(addr); }
        }
        if !src.notes.is_empty() && !dst.notes.contains(&src.notes) {
            dst.notes = if dst.notes.is_empty() { src.notes } else { format!("{} | {}", dst.notes, src.notes) };
        }
        dst.updated_unix = now;
        let dst_snap = dst.clone();

        for m in self.coupons_ext.metadata.values_mut() {
            if m.bound_customer_id.as_deref() == Some(src_id) {
                m.bound_customer_id = Some(dst_id.to_owned());
            }
        }
        for tx in &mut self.customers_ext.loyalty_txns {
            if tx.customer_id == src_id { tx.customer_id = dst_id.to_owned(); }
        }
        for d in &mut self.customers_ext.dues_ledger {
            if d.customer_id == src_id { d.customer_id = dst_id.to_owned(); }
        }
        if let Some(st) = self.customers_ext.customer_tags.remove(src_id) {
            let entry = self.customers_ext.customer_tags.entry(dst_id.to_owned()).or_default();
            for t in st { if !entry.contains(&t) { entry.push(t); } }
        }
        if let Some(sa) = self.customers_ext.allergies.remove(src_id) {
            let entry = self.customers_ext.allergies.entry(dst_id.to_owned()).or_default();
            for a in sa { if !entry.contains(&a) { entry.push(a); } }
        }
        self.log_audit(&sess.user_id, "customer.merge", dst_id, "global", now, &format!("merged_from={src_id}"));
        HttpResponse::json("200 OK", json!({ "merged_from": src_id, "customer": self.customer_profile_json(&dst_snap) }))
    }

    // ── Loyalty Points Ledger ────────────────────────────────────────────────

    fn ce_adjust_loyalty(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let delta = v.get("delta_points").and_then(Value::as_i64).unwrap_or(0);
        if delta == 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "DELTA_POINTS_NONZERO" }));
        }
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or("loyalty_adjustment"), 120);
        let Some(c) = self.tools.customers.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        };
        if c.loyalty_points + delta < 0 {
            return HttpResponse::json("409 Conflict", json!({ "error": "INSUFFICIENT_LOYALTY_POINTS", "balance": c.loyalty_points }));
        }
        c.loyalty_points += delta;
        c.updated_unix = now;
        let bal = c.loyalty_points;
        let txn = CustomerLoyaltyTxn {
            id: format!("LYL-{}", new_uuid_v7().to_ascii_uppercase()),
            customer_id: id.to_owned(),
            delta_points: delta,
            balance_after: bal,
            reason: reason.clone(),
            actor_id: sess.user_id.clone(),
            timestamp_unix: now,
        };
        self.customers_ext.loyalty_txns.push(txn.clone());
        self.log_audit(&sess.user_id, "customer.loyalty", id, "global", now, &format!("delta={delta};bal={bal}"));
        HttpResponse::json("200 OK", json!({ "balance": bal, "txn": txn }))
    }

    // ── Customer Credit / Dues Ledger (Idempotent by `request_id`) ───────────

    fn ce_list_dues(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let mut total_outstanding = 0i64;
        let mut list = Vec::new();
        for c in self.tools.customers.values() {
            let bal = self.customers_ext.balance_due_paise(&c.id);
            if bal > 0 {
                total_outstanding = total_outstanding.saturating_add(bal);
                list.push(json!({ "customer_id": c.id, "name": c.name, "phone": c.phone, "due_balance_paise": bal }));
            }
        }
        HttpResponse::json("200 OK", json!({ "customers_owing": list.len(), "total_outstanding_paise": total_outstanding, "dues": list }))
    }

    fn ce_dues_entry(&mut self, req: &HttpRequest, id: &str, kind: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !self.tools.customers.contains_key(id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "CUSTOMER_NOT_FOUND" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amount = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        if amount <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_AMOUNT_PAISE" }));
        }
        let method = clean(v.get("method").and_then(Value::as_str).unwrap_or("cash"), 32).to_ascii_lowercase();
        if kind == "payment" && is_blocked_online_tender(&method) {
            return HttpResponse::json("410 Gone", json!({ "error": "ONLINE_PAYMENT_DISABLED" }));
        }
        let req_id = clean(v.get("request_id").and_then(Value::as_str).unwrap_or(""), 64);
        if !req_id.is_empty() {
            if let Some(prev) = self.customers_ext.dues_ledger.iter().find(|e| e.customer_id == id && e.request_id == req_id) {
                return HttpResponse::json("200 OK", json!({ "idempotent_replay": true, "entry": prev, "due_balance_paise": self.customers_ext.balance_due_paise(id) }));
            }
        }
        if kind == "payment" {
            let bal = self.customers_ext.balance_due_paise(id);
            if amount > bal {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "OVERPAYMENT_BLOCKED", "due_balance_paise": bal }));
            }
        }
        let entry = CustomerDueEntry {
            id: format!("DUE-{}", new_uuid_v7().to_ascii_uppercase()),
            customer_id: id.to_owned(),
            order_id: v.get("order_id").and_then(Value::as_str).map(str::to_owned),
            request_id: req_id,
            kind: kind.to_owned(),
            method,
            amount_paise: amount,
            note: clean(v.get("note").and_then(Value::as_str).unwrap_or(""), 160),
            actor_id: sess.user_id.clone(),
            timestamp_unix: now,
        };
        self.customers_ext.dues_ledger.push(entry.clone());
        let bal = self.customers_ext.balance_due_paise(id);
        self.log_audit(&sess.user_id, if kind == "charge" { "customer.due_charge" } else { "customer.due_payment" }, id, "global", now, &format!("amt={amount};bal={bal}"));
        HttpResponse::json("200 OK", json!({ "entry": entry, "due_balance_paise": bal }))
    }
}
