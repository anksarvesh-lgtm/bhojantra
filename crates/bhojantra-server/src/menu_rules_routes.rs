//! Menu Rules Suite covering Features #16–#19:
//! - #16 Tax rules (CRUD, default/in-use delete guard, fixed/percent/VAT/IGST, preview)
//! - #17 Discount coupons (CRUD, PERCENT/FLAT, date windows, usage caps, redeem)
//! - #18 Pickup points (CRUD, outlet scoping, unique title per outlet)
//! - #19 Dish pausing (synced with `MenuItemRow.paused_until_unix` & `phase3.dish_pauses`)
//!   and allergen DAG tracking (cycle-safe resolution, SHA-256 fingerprint, recipe+modifier rollup)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, CouponRow, PickupPointRow, TaxRuleRow};
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::rbac;
use bhojantra_core::security::{compute_gst_paise, hex_encode, sha256};
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn eval_coupon(c: &CouponRow, order_paise: i64, now: u64) -> Result<i64, &'static str> {
    if !c.active { return Err("COUPON_INACTIVE"); }
    if c.valid_from_unix.is_some_and(|f| now < f) { return Err("COUPON_NOT_YET_VALID"); }
    if c.valid_until_unix.is_some_and(|u| now > u) { return Err("COUPON_EXPIRED"); }
    if c.usage_limit.is_some_and(|lim| c.used_count >= lim) { return Err("COUPON_USAGE_LIMIT_REACHED"); }
    if order_paise < c.min_order_paise { return Err("MIN_ORDER_NOT_MET"); }
    let raw = if c.kind.eq_ignore_ascii_case("FLAT") {
        c.flat_discount_paise
    } else {
        ((i128::from(order_paise) * i128::from(c.pct_bps)) / 10_000) as i64
    };
    let disc = raw.min(c.max_discount_paise).min(order_paise).max(0);
    if disc == 0 { return Err("COUPON_ZERO_DISCOUNT"); }
    Ok(disc)
}

impl ServerState {
    pub(crate) fn dispatch_menu_rules(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            // #16 Tax rules
            ("GET", "/v1/catalog/taxes") => self.tx_list(req, now),
            ("POST", "/v1/catalog/taxes") => self.tx_create(req, now),
            ("POST", "/v1/catalog/taxes/preview") => self.tx_preview(req, now),
            // #17 Coupons
            ("GET", "/v1/catalog/coupons") => self.cp_list(req, now),
            ("POST", "/v1/catalog/coupons") => self.cp_create(req, now),
            ("POST", "/v1/catalog/coupons/validate") => self.cp_validate(req, now),
            ("POST", "/v1/catalog/coupons/redeem") => self.cp_redeem(req, now),
            // #18 Pickup points
            ("GET", "/v1/catalog/pickup-points") => self.pp_list(req, now),
            ("POST", "/v1/catalog/pickup-points") => self.pp_create(req, now),
            // #19 Pause & allergens
            ("GET", "/v1/catalog/items/paused") => self.pa_list_paused(req, now),
            ("POST", "/v1/allergens/dependencies") => self.al_add_dep(req, now),
            ("POST", "/v1/allergens/graph/resolve") => self.al_resolve_item(req, now),
            _ => {
                if let Some(id) = p.strip_prefix("/v1/catalog/taxes/") {
                    if !id.is_empty() && !id.contains('/') {
                        return match m {
                            "GET" => Some(self.tx_show(req, id, now)),
                            "PUT" | "PATCH" => Some(self.tx_update(req, id, now)),
                            "DELETE" => Some(self.tx_delete(req, id, now)),
                            _ => None,
                        };
                    }
                }
                if let Some(code) = p.strip_prefix("/v1/catalog/coupons/") {
                    if !code.is_empty() && !code.contains('/') {
                        return match m {
                            "GET" => Some(self.cp_show(req, code, now)),
                            "PUT" | "PATCH" => Some(self.cp_update(req, code, now)),
                            "DELETE" => Some(self.cp_delete(req, code, now)),
                            _ => None,
                        };
                    }
                }
                if let Some(id) = p.strip_prefix("/v1/catalog/pickup-points/") {
                    if !id.is_empty() && !id.contains('/') {
                        return match m {
                            "GET" => Some(self.pp_show(req, id, now)),
                            "PUT" | "PATCH" => Some(self.pp_update(req, id, now)),
                            "DELETE" => Some(self.pp_delete(req, id, now)),
                            _ => None,
                        };
                    }
                }
                if let Some(rest) = p.strip_prefix("/v1/catalog/items/") {
                    if let Some(id) = rest.strip_suffix("/pause") {
                        if m == "POST" && !id.is_empty() { return Some(self.pa_pause_item(req, id, now)); }
                    }
                    if let Some(id) = rest.strip_suffix("/resume") {
                        if m == "POST" && !id.is_empty() { return Some(self.pa_resume_item(req, id, now)); }
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    // ── #16 Tax Rules ────────────────────────────────────────────────────────

    fn tx_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let list: Vec<_> = self.tools.tax_rules.values().collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "taxes": list }))
    }

    fn tx_show(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(t) = self.tools.tax_rules.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "tax": t }))
    }

    fn tx_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() && !sess.role.can("tax_configuration") {
            return HttpResponse::json("403 Forbidden", json!({ "error": "TAX_ADMIN_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let title = clean(v.get("title").or_else(|| v.get("tax_title")).and_then(Value::as_str).unwrap_or(""), 50);
        if title.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_TITLE_REQUIRED" }));
        }
        if self.tools.tax_rules.values().any(|t| t.title.eq_ignore_ascii_case(&title)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "TAX_TITLE_EXISTS" }));
        }
        let rate_bps = v.get("rate_bps").and_then(Value::as_i64).unwrap_or(500);
        if !(0..=2_800).contains(&rate_bps) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_BPS_OUT_OF_RANGE" }));
        }
        let id = format!("tax-{}", new_uuid_v7());
        let row = TaxRuleRow {
            id: id.clone(),
            title,
            rate_bps,
            inclusive: v.get("inclusive").and_then(Value::as_bool).unwrap_or(false),
            is_inter_state_igst: v.get("is_inter_state_igst").and_then(Value::as_bool).unwrap_or(false),
            is_vat: v.get("is_vat").and_then(Value::as_bool).unwrap_or(false),
            is_fixed: v.get("is_fixed").and_then(Value::as_bool).unwrap_or(false),
            fixed_amount_paise: v.get("fixed_amount_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            tax_code: clean(v.get("tax_code").and_then(Value::as_str).unwrap_or(""), 32),
            is_default: v.get("is_default").and_then(Value::as_bool).unwrap_or(false),
            updated_unix: now,
        };
        if row.is_default {
            for t in self.tools.tax_rules.values_mut() { t.is_default = false; }
        }
        self.tools.tax_rules.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "catalog.tax_create", &id, "global", now, &row.title);
        HttpResponse::json("201 Created", json!({ "tax": row }))
    }

    fn tx_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() && !sess.role.can("tax_configuration") {
            return HttpResponse::json("403 Forbidden", json!({ "error": "TAX_ADMIN_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(mut t) = self.tools.tax_rules.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_NOT_FOUND" }));
        };
        if let Some(rt) = v.get("title").and_then(Value::as_str) { t.title = clean(rt, 50); }
        if let Some(rb) = v.get("rate_bps").and_then(Value::as_i64) {
            if !(0..=2_800).contains(&rb) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_BPS_OUT_OF_RANGE" })); }
            t.rate_bps = rb;
        }
        if let Some(inc) = v.get("inclusive").and_then(Value::as_bool) { t.inclusive = inc; }
        if let Some(ig) = v.get("is_inter_state_igst").and_then(Value::as_bool) { t.is_inter_state_igst = ig; }
        if let Some(def) = v.get("is_default").and_then(Value::as_bool) {
            if def { for o in self.tools.tax_rules.values_mut() { o.is_default = false; } }
            t.is_default = def;
        }
        t.updated_unix = now;
        self.tools.tax_rules.insert(id.to_owned(), t.clone());
        self.log_audit(&sess.user_id, "catalog.tax_update", id, "global", now, &t.title);
        HttpResponse::json("200 OK", json!({ "tax": t }))
    }

    fn tx_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() && !sess.role.can("tax_configuration") {
            return HttpResponse::json("403 Forbidden", json!({ "error": "TAX_ADMIN_REQUIRED" }));
        }
        let Some(t) = self.tools.tax_rules.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_NOT_FOUND" }));
        };
        if t.is_default || self.tools.tax_rules.len() <= 1 {
            return HttpResponse::json("409 Conflict", json!({ "error": "DEFAULT_TAX_CANNOT_BE_DELETED" }));
        }
        let other_has_rate = self.tools.tax_rules.values().any(|x| x.id != id && x.rate_bps == t.rate_bps);
        if !other_has_rate && self.tools.menu_items.values().any(|m| m.tax_bps == t.rate_bps) {
            return HttpResponse::json("409 Conflict", json!({ "error": "TAX_IN_USE_BY_MENU_ITEMS" }));
        }
        self.tools.tax_rules.remove(id);
        self.log_audit(&sess.user_id, "catalog.tax_delete", id, "global", now, &t.title);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn tx_preview(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amount_paise = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let tax_id = v.get("tax_id").and_then(Value::as_str).unwrap_or("gst-5");
        let Some(t) = self.tools.tax_rules.get(tax_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_NOT_FOUND" }));
        };
        let g = compute_gst_paise(amount_paise, t.rate_bps, t.inclusive);
        HttpResponse::json("200 OK", json!({
            "tax_id": t.id,
            "rate_bps": t.rate_bps,
            "inclusive": t.inclusive,
            "taxable_paise": g.taxable_paise,
            "cgst_paise": if t.is_inter_state_igst { 0 } else { g.cgst_paise },
            "sgst_paise": if t.is_inter_state_igst { 0 } else { g.sgst_paise },
            "igst_paise": if t.is_inter_state_igst { g.total_tax_paise } else { 0 },
            "total_tax_paise": g.total_tax_paise,
            "gross_paise": g.taxable_paise + g.total_tax_paise,
        }))
    }

    // ── #17 Discount Coupons ─────────────────────────────────────────────────

    fn cp_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let list: Vec<_> = self.tools.coupons.values().collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "coupons": list }))
    }

    fn cp_show(&self, req: &HttpRequest, code: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let key = code.trim().to_ascii_uppercase();
        let Some(c) = self.tools.coupons.get(&key) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "COUPON_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "coupon": c }))
    }

    fn cp_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let code = clean(v.get("code").and_then(Value::as_str).unwrap_or(""), 32).to_ascii_uppercase();
        if code.len() < 2 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "COUPON_CODE_REQUIRED" })); }
        if self.tools.coupons.contains_key(&code) {
            return HttpResponse::json("409 Conflict", json!({ "error": "COUPON_CODE_EXISTS" }));
        }
        let kind = clean(v.get("kind").and_then(Value::as_str).unwrap_or("PERCENT"), 10).to_ascii_uppercase();
        if !matches!(kind.as_str(), "PERCENT" | "FLAT") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COUPON_KIND" }));
        }
        let vf = v.get("valid_from_unix").and_then(Value::as_u64);
        let vu = v.get("valid_until_unix").and_then(Value::as_u64);
        if let (Some(f), Some(u)) = (vf, vu) {
            if u < f { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_WINDOW" })); }
        }
        let row = CouponRow {
            code: code.clone(),
            pct_bps: v.get("pct_bps").and_then(Value::as_i64).unwrap_or(1_000).clamp(0, 10_000),
            max_discount_paise: v.get("max_discount_paise").and_then(Value::as_i64).unwrap_or(50_000).max(0),
            min_order_paise: v.get("min_order_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
            kind,
            flat_discount_paise: v.get("flat_discount_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            valid_from_unix: vf,
            valid_until_unix: vu,
            usage_limit: v.get("usage_limit").and_then(Value::as_u64).map(|x| x as u32),
            used_count: 0,
            description: clean(v.get("description").and_then(Value::as_str).unwrap_or(""), 160),
            updated_unix: now,
        };
        self.tools.coupons.insert(code.clone(), row.clone());
        self.log_audit(&sess.user_id, "catalog.coupon_create", &code, "global", now, &row.kind);
        HttpResponse::json("201 Created", json!({ "coupon": row }))
    }

    fn cp_update(&mut self, req: &HttpRequest, code: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let key = code.trim().to_ascii_uppercase();
        let Some(mut c) = self.tools.coupons.get(&key).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "COUPON_NOT_FOUND" }));
        };
        if let Some(a) = v.get("active").and_then(Value::as_bool) { c.active = a; }
        if let Some(p) = v.get("pct_bps").and_then(Value::as_i64) { c.pct_bps = p.clamp(0, 10_000); }
        if let Some(m) = v.get("max_discount_paise").and_then(Value::as_i64) { c.max_discount_paise = m.max(0); }
        if let Some(mn) = v.get("min_order_paise").and_then(Value::as_i64) { c.min_order_paise = mn.max(0); }
        if let Some(lim) = v.get("usage_limit") { c.usage_limit = lim.as_u64().map(|x| x as u32); }
        c.updated_unix = now;
        self.tools.coupons.insert(key.clone(), c.clone());
        self.log_audit(&sess.user_id, "catalog.coupon_update", &key, "global", now, "updated");
        HttpResponse::json("200 OK", json!({ "coupon": c }))
    }

    fn cp_delete(&mut self, req: &HttpRequest, code: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let key = code.trim().to_ascii_uppercase();
        if self.tools.coupons.remove(&key).is_none() {
            return HttpResponse::json("404 Not Found", json!({ "error": "COUPON_NOT_FOUND" }));
        }
        self.log_audit(&sess.user_id, "catalog.coupon_delete", &key, "global", now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": key }))
    }

    fn cp_validate(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let code = v.get("code").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let order_paise = v.get("order_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let Some(c) = self.tools.coupons.get(&code) else {
            return HttpResponse::json("404 Not Found", json!({ "valid": false, "error": "COUPON_INVALID" }));
        };
        match eval_coupon(c, order_paise, now) {
            Ok(discount_paise) => HttpResponse::json("200 OK", json!({ "valid": true, "code": code, "discount_paise": discount_paise, "remaining_uses": c.usage_limit.map(|l| l.saturating_sub(c.used_count)) })),
            Err(err) => HttpResponse::json("422 Unprocessable Entity", json!({ "valid": false, "error": err })),
        }
    }

    fn cp_redeem(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let code = v.get("code").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let order_paise = v.get("order_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let Some(c) = self.tools.coupons.get(&code).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "COUPON_INVALID" }));
        };
        let discount_paise = match eval_coupon(&c, order_paise, now) {
            Ok(d) => d,
            Err(err) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": err })),
        };
        let entry = self.tools.coupons.get_mut(&code).expect("checked");
        entry.used_count = entry.used_count.saturating_add(1);
        entry.updated_unix = now;
        let used = entry.used_count;
        self.log_audit(&sess.user_id, "catalog.coupon_redeem", &code, "global", now, &format!("discount={discount_paise};used={used}"));
        HttpResponse::json("200 OK", json!({ "redeemed": true, "code": code, "discount_paise": discount_paise, "used_count": used }))
    }

    // ── #18 Pickup Points ────────────────────────────────────────────────────

    fn pp_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self.tools.pickup_points.values().filter(|p| oid.map_or(true, |x| p.outlet_id == x)).collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "pickup_points": list }))
    }

    fn pp_show(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(p) = self.tools.pickup_points.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PICKUP_POINT_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "pickup_point": p }))
    }

    fn pp_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PERMISSION_DENIED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let name = clean(v.get("name").or_else(|| v.get("place_title")).and_then(Value::as_str).unwrap_or(""), 120);
        if name.len() < 2 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PICKUP_TITLE_REQUIRED" })); }
        if self.tools.pickup_points.values().any(|p| p.outlet_id == outlet_id && p.name.eq_ignore_ascii_case(&name)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "PICKUP_TITLE_EXISTS" }));
        }
        let id = format!("pp-{}", new_uuid_v7());
        let row = PickupPointRow {
            id: id.clone(),
            outlet_id: outlet_id.clone(),
            name: name.clone(),
            address: clean(v.get("address").and_then(Value::as_str).unwrap_or(""), 240),
            phone: clean(v.get("phone").and_then(Value::as_str).unwrap_or(""), 24),
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
            person_name: clean(v.get("person_name").and_then(Value::as_str).unwrap_or(""), 120),
            instructions: clean(v.get("instructions").and_then(Value::as_str).unwrap_or(""), 200),
            updated_unix: now,
        };
        self.tools.pickup_points.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "catalog.pickup_create", &id, &outlet_id, now, &name);
        HttpResponse::json("201 Created", json!({ "pickup_point": row }))
    }

    fn pp_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PERMISSION_DENIED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(mut p) = self.tools.pickup_points.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PICKUP_POINT_NOT_FOUND" }));
        };
        if let Some(rn) = v.get("name").or_else(|| v.get("place_title")).and_then(Value::as_str) {
            let name = clean(rn, 120);
            if self.tools.pickup_points.values().any(|x| x.id != id && x.outlet_id == p.outlet_id && x.name.eq_ignore_ascii_case(&name)) {
                return HttpResponse::json("409 Conflict", json!({ "error": "PICKUP_TITLE_EXISTS" }));
            }
            p.name = name;
        }
        if let Some(a) = v.get("address").and_then(Value::as_str) { p.address = clean(a, 240); }
        if let Some(ph) = v.get("phone").and_then(Value::as_str) { p.phone = clean(ph, 24); }
        if let Some(pn) = v.get("person_name").and_then(Value::as_str) { p.person_name = clean(pn, 120); }
        if let Some(ins) = v.get("instructions").and_then(Value::as_str) { p.instructions = clean(ins, 200); }
        if let Some(act) = v.get("active").and_then(Value::as_bool) { p.active = act; }
        p.updated_unix = now;
        self.tools.pickup_points.insert(id.to_owned(), p.clone());
        self.log_audit(&sess.user_id, "catalog.pickup_update", id, &p.outlet_id, now, &p.name);
        HttpResponse::json("200 OK", json!({ "pickup_point": p }))
    }

    fn pp_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PERMISSION_DENIED" }));
        }
        let Some(p) = self.tools.pickup_points.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PICKUP_POINT_NOT_FOUND" }));
        };
        self.log_audit(&sess.user_id, "catalog.pickup_delete", id, &p.outlet_id, now, &p.name);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    // ── #19 Dish Pause Sync & Allergen DAG Resolution ────────────────────────

    fn pa_pause_item(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) && !matches!(sess.role, bhojantra_core::models::Role::Chef) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PAUSE_FORBIDDEN" }));
        }
        let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let duration_secs = v.get("duration_secs").and_then(Value::as_u64).unwrap_or(1_800).clamp(60, 7 * 86_400);
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or("Paused by kitchen"), 160);
        let resume_at = now.saturating_add(duration_secs);
        let Some(it) = self.tools.menu_items.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        it.paused_until_unix = Some(resume_at);
        it.updated_unix = now;
        let oid = it.outlet_id.clone();
        self.phase3.dish_pauses.pause(id, &reason, resume_at);
        let k = menu_cache_key(&oid);
        let cv = self.menu_cache.entry(k).or_insert(1);
        *cv += 1;
        let cv_val = *cv;
        self.log_audit(&sess.user_id, "catalog.item_pause", id, &oid, now, &format!("until={resume_at};{reason}"));
        HttpResponse::json("200 OK", json!({ "item_id": id, "paused": true, "resume_at_unix": resume_at, "reason": reason, "menu_cache_version": cv_val }))
    }

    fn pa_resume_item(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) && !matches!(sess.role, bhojantra_core::models::Role::Chef) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PAUSE_FORBIDDEN" }));
        }
        let Some(it) = self.tools.menu_items.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        it.paused_until_unix = None;
        it.updated_unix = now;
        let oid = it.outlet_id.clone();
        self.phase3.dish_pauses.unpause(id);
        let k = menu_cache_key(&oid);
        let cv = self.menu_cache.entry(k).or_insert(1);
        *cv += 1;
        let cv_val = *cv;
        self.log_audit(&sess.user_id, "catalog.item_resume", id, &oid, now, "resumed");
        HttpResponse::json("200 OK", json!({ "item_id": id, "paused": false, "menu_cache_version": cv_val }))
    }

    fn pa_list_paused(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let items: Vec<Value> = self.tools.menu_items.values()
            .filter(|m| m.paused_until_unix.is_some_and(|u| u > now))
            .map(|m| json!({ "id": m.id, "name": m.name, "outlet_id": m.outlet_id, "resume_at_unix": m.paused_until_unix }))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": items.len(), "paused_items": items }))
    }

    fn al_add_dep(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let node = clean(v.get("node").and_then(Value::as_str).unwrap_or(""), 80).to_ascii_lowercase();
        let dep = clean(v.get("depends_on").and_then(Value::as_str).unwrap_or(""), 80).to_ascii_lowercase();
        let allergen = clean(v.get("allergen").and_then(Value::as_str).unwrap_or(""), 40).to_ascii_lowercase();
        if node.is_empty() || (dep.is_empty() && allergen.is_empty()) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NODE_AND_TARGET_REQUIRED" }));
        }
        if !dep.is_empty() { self.phase3.allergens.add_dependency(&node, &dep); }
        if !allergen.is_empty() { self.phase3.allergens.add_allergen(&node, &allergen); }
        self.log_audit(&sess.user_id, "allergen.link", &node, "global", now, &format!("dep={dep};alg={allergen}"));
        HttpResponse::json("201 Created", json!({ "node": node, "allergens": self.phase3.allergens.allergens_for(&node) }))
    }

    fn al_resolve_item(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let item_id = v.get("item_id").and_then(Value::as_str).unwrap_or("").trim();
        let mut present: BTreeSet<String> = BTreeSet::new();
        for a in self.phase3.allergens.allergens_for(item_id) {
            present.insert(a.to_ascii_lowercase());
        }
        if let Some(it) = self.tools.menu_items.get(item_id) {
            for a in &it.allergens { present.insert(a.to_ascii_lowercase()); }
            for a in self.phase3.allergens.allergens_for(&it.name.to_ascii_lowercase().replace(' ', "-")) {
                present.insert(a.to_ascii_lowercase());
            }
            for rec in &it.recipe {
                if let Some(ing) = self.tools.ingredients.get(&rec.ingredient_id) {
                    for a in self.phase3.allergens.allergens_for(&ing.name.to_ascii_lowercase()) {
                        present.insert(a.to_ascii_lowercase());
                    }
                }
            }
            for gid in &it.modifier_group_ids {
                if let Some(g) = self.modifier_groups.groups.get(gid) {
                    for mid in &g.modifier_ids {
                        if let Some(m) = self.tools.modifiers.get(mid) {
                            if m.active {
                                for a in &m.allergens { present.insert(a.to_ascii_lowercase()); }
                            }
                        }
                    }
                }
            }
        }
        let sorted: Vec<String> = present.into_iter().collect();
        let fp_input = json!({ "item_id": item_id, "allergens": sorted });
        let fingerprint = hex_encode(&sha256(fp_input.to_string().as_bytes()));
        HttpResponse::json(
            "200 OK",
            json!({ "item_id": item_id, "allergens": sorted, "complete": true, "fingerprint_sha256": fingerprint }),
        )
    }
}
