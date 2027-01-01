//! Feature #17 Hardened Discount Coupons, Gift Cards & Happy-Hour Promotions
//! (dispatched ahead of `dispatch_menu_rules`):
//! - Fixes coupon CRUD (`PUT/PATCH` now updates `kind`, `flat_discount_paise`, `valid_from_unix`,
//!   `valid_until_unix`, `description`, enforces date window & `usage_limit >= used_count`;
//!   `POST` validates positive FLAT/PERCENT values, supports auto-generated codes & `GIFT_CARD`
//!   binding to a customer with forced `usage_limit = 1`).
//! - Adds per-outlet scoping, `per_customer_limit`, `PATCH /v1/catalog/coupons/{code}/active`,
//!   redemption history (`GET /v1/catalog/coupons/{code}/redemptions`), and idempotent reversal
//!   (`POST /v1/catalog/coupons/revert`).
//! - Adds happy-hour promotions (`GET/POST /v1/catalog/promotions`,
//!   `PATCH /v1/catalog/promotions/{id}/active`, `DELETE /v1/catalog/promotions/{id}`) in IST.
//! - Adds non-stacking best-of discount resolver (`POST /v1/catalog/discounts/resolve`).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, CouponRow};
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::rbac;
use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CouponMetadata {
    pub coupon_type: String, // PROMOTIONAL | GIFT_CARD
    pub outlet_id: String,   // "" = all outlets
    pub bound_customer_id: Option<String>,
    pub per_customer_limit: Option<u32>,
}

impl Default for CouponMetadata {
    fn default() -> Self {
        Self {
            coupon_type: "PROMOTIONAL".to_owned(),
            outlet_id: String::new(),
            bound_customer_id: None,
            per_customer_limit: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CouponRedemption {
    pub id: String,
    pub code: String,
    pub order_id: Option<String>,
    pub customer_id: Option<String>,
    pub outlet_id: String,
    pub order_paise: i64,
    pub discount_paise: i64,
    pub actor_id: String,
    pub reverted: bool,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HappyHourPromotion {
    pub id: String,
    pub outlet_id: String,
    pub name: String,
    pub kind: String, // PERCENT | FLAT
    pub pct_bps: i64,
    pub flat_discount_paise: i64,
    pub max_discount_paise: Option<i64>,
    pub days_of_week: Vec<u8>, // 0=Sun..6=Sat
    pub start_minute: u16,     // 0..1439 IST
    pub end_minute: u16,       // 0..1440 IST
    pub active: bool,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CouponsPromosExtState {
    pub metadata: BTreeMap<String, CouponMetadata>,
    pub redemptions: Vec<CouponRedemption>,
    pub promotions: BTreeMap<String, HappyHourPromotion>,
}

impl CouponsPromosExtState {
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

    fn customer_redemption_count(&self, code: &str, customer_id: &str) -> u32 {
        self.redemptions
            .iter()
            .filter(|r| !r.reverted && r.code == code && r.customer_id.as_deref() == Some(customer_id))
            .count() as u32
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

fn parse_hhmm_minutes(s: &str) -> Option<u16> {
    let (h, m) = s.trim().split_once(':')?;
    let hh = h.parse::<u16>().ok()?;
    let mm = m.parse::<u16>().ok()?;
    if hh <= 23 && mm <= 59 { Some(hh * 60 + mm) } else if hh == 24 && mm == 0 { Some(1440) } else { None }
}

fn fmt_minutes(min: u16) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

fn ist_day_and_minute(now_unix: u64) -> (u8, u16) {
    let ist_secs = (now_unix as i64).saturating_add(19_800);
    let dt = DateTime::<Utc>::from_timestamp(ist_secs, 0).unwrap_or_else(Utc::now);
    let day = dt.weekday().num_days_from_sunday() as u8;
    let minute = (dt.hour() * 60 + dt.minute()) as u16;
    (day, minute)
}

fn promo_discount_paise(p: &HappyHourPromotion, order_paise: i64) -> i64 {
    let raw = if p.kind == "FLAT" {
        p.flat_discount_paise
    } else {
        ((i128::from(order_paise.max(0)) * i128::from(p.pct_bps.clamp(0, 10_000))) / 10_000) as i64
    };
    let capped = p.max_discount_paise.map_or(raw, |cap| raw.min(cap));
    capped.min(order_paise.max(0)).max(0)
}

fn promo_active_at(p: &HappyHourPromotion, day: u8, minute: u16) -> bool {
    if !p.active || !p.days_of_week.contains(&day) {
        return false;
    }
    if p.start_minute < p.end_minute {
        minute >= p.start_minute && minute < p.end_minute
    } else {
        false
    }
}

fn auto_coupon_code(coupon_type: &str, name_hint: &str) -> String {
    let suffix = new_uuid_v7().replace('-', "").to_ascii_uppercase();
    let tail = &suffix[suffix.len().saturating_sub(6)..];
    if coupon_type == "GIFT_CARD" {
        format!("GC{tail}")
    } else {
        let prefix: String = name_hint
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .take(6)
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let base = if prefix.len() >= 2 { prefix } else { "PROMO".to_owned() };
        format!("{base}{tail}")
    }
}

fn eval_coupon_extended(
    c: &CouponRow,
    meta: &CouponMetadata,
    order_paise: i64,
    outlet_id: Option<&str>,
    customer_id: Option<&str>,
    prior_customer_uses: u32,
    now: u64,
) -> Result<i64, &'static str> {
    if !c.active { return Err("COUPON_INACTIVE"); }
    if c.valid_from_unix.is_some_and(|f| now < f) { return Err("COUPON_NOT_YET_VALID"); }
    if c.valid_until_unix.is_some_and(|u| now > u) { return Err("COUPON_EXPIRED"); }
    if !meta.outlet_id.is_empty() && outlet_id.is_some_and(|o| !o.is_empty() && o != meta.outlet_id) {
        return Err("COUPON_NOT_VALID_FOR_OUTLET");
    }
    if let Some(ref bound) = meta.bound_customer_id {
        if customer_id != Some(bound.as_str()) {
            return Err("COUPON_CUSTOMER_MISMATCH");
        }
    }
    if c.usage_limit.is_some_and(|lim| c.used_count >= lim) {
        return Err("COUPON_USAGE_LIMIT_REACHED");
    }
    if let Some(pcl) = meta.per_customer_limit {
        if customer_id.is_some_and(|id| !id.is_empty()) && prior_customer_uses >= pcl {
            return Err("COUPON_PER_CUSTOMER_LIMIT_REACHED");
        }
    }
    if order_paise < c.min_order_paise { return Err("MIN_ORDER_NOT_MET"); }
    let raw = if c.kind.eq_ignore_ascii_case("FLAT") {
        c.flat_discount_paise
    } else {
        ((i128::from(order_paise.max(0)) * i128::from(c.pct_bps.clamp(0, 10_000))) / 10_000) as i64
    };
    let disc = raw.min(c.max_discount_paise).min(order_paise.max(0)).max(0);
    if disc == 0 { return Err("COUPON_ZERO_DISCOUNT"); }
    Ok(disc)
}

impl ServerState {
    pub(crate) fn dispatch_coupons_promos_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/catalog/coupons") => self.cpe_list_coupons(req, now),
            ("POST", "/v1/catalog/coupons") => self.cpe_create_coupon(req, now),
            ("POST", "/v1/catalog/coupons/validate") => self.cpe_validate_coupon(req, now),
            ("POST", "/v1/catalog/coupons/redeem") => self.cpe_redeem_coupon(req, now),
            ("POST", "/v1/catalog/coupons/revert") => self.cpe_revert_coupon(req, now),
            ("GET", "/v1/catalog/promotions") => self.cpe_list_promos(req, now),
            ("POST", "/v1/catalog/promotions") => self.cpe_create_promo(req, now),
            ("POST", "/v1/catalog/discounts/resolve") => self.cpe_resolve_best(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/catalog/coupons/") {
                    if let Some(code) = rest.strip_suffix("/active") {
                        if m == "PATCH" && !code.is_empty() { return Some(self.cpe_toggle_coupon(req, code, now)); }
                    } else if let Some(code) = rest.strip_suffix("/redemptions") {
                        if m == "GET" && !code.is_empty() { return Some(self.cpe_list_redemptions(req, code, now)); }
                    } else if !rest.is_empty() && !rest.contains('/')
                        && !matches!(rest, "validate" | "redeem" | "revert")
                    {
                        return match m {
                            "GET" => Some(self.cpe_show_coupon(req, rest, now)),
                            "PUT" | "PATCH" => Some(self.cpe_update_coupon(req, rest, now)),
                            "DELETE" => Some(self.cpe_delete_coupon(req, rest, now)),
                            _ => None,
                        };
                    }
                }
                if let Some(rest) = p.strip_prefix("/v1/catalog/promotions/") {
                    if let Some(id) = rest.strip_suffix("/active") {
                        if m == "PATCH" && !id.is_empty() { return Some(self.cpe_toggle_promo(req, id, now)); }
                    } else if !rest.is_empty() && !rest.contains('/') && m == "DELETE" {
                        return Some(self.cpe_delete_promo(req, rest, now));
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn coupon_view(&self, c: &CouponRow) -> Value {
        let meta = self.coupons_ext.metadata.get(&c.code).cloned().unwrap_or_default();
        json!({
            "code": c.code,
            "kind": c.kind,
            "pct_bps": c.pct_bps,
            "flat_discount_paise": c.flat_discount_paise,
            "max_discount_paise": c.max_discount_paise,
            "min_order_paise": c.min_order_paise,
            "valid_from_unix": c.valid_from_unix,
            "valid_until_unix": c.valid_until_unix,
            "usage_limit": c.usage_limit,
            "used_count": c.used_count,
            "remaining_uses": c.usage_limit.map(|l| l.saturating_sub(c.used_count)),
            "description": c.description,
            "active": c.active,
            "coupon_type": meta.coupon_type,
            "outlet_id": meta.outlet_id,
            "bound_customer_id": meta.bound_customer_id,
            "per_customer_limit": meta.per_customer_limit,
            "updated_unix": c.updated_unix,
        })
    }

    // ── Hardened Coupon CRUD ─────────────────────────────────────────────────

    fn cpe_list_coupons(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let active_f = query_param(req, "active").map(|s| s == "1" || s.eq_ignore_ascii_case("true"));
        let oid_f = query_param(req, "outlet_id");
        let type_f = query_param(req, "coupon_type");
        let search_f = query_param(req, "search").map(|s| s.trim().to_ascii_uppercase());

        let coupons: Vec<Value> = self
            .tools
            .coupons
            .values()
            .filter(|c| active_f.map_or(true, |a| c.active == a))
            .filter(|c| search_f.as_deref().map_or(true, |q| c.code.contains(q) || c.description.to_ascii_uppercase().contains(q)))
            .filter(|c| {
                let meta = self.coupons_ext.metadata.get(&c.code);
                let outlet_ok = oid_f.map_or(true, |o| meta.map_or(true, |m| m.outlet_id.is_empty() || m.outlet_id == o));
                let type_ok = type_f.map_or(true, |t| meta.map_or("PROMOTIONAL".eq_ignore_ascii_case(t), |m| m.coupon_type.eq_ignore_ascii_case(t)));
                outlet_ok && type_ok
            })
            .map(|c| self.coupon_view(c))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": coupons.len(), "coupons": coupons }))
    }

    fn cpe_show_coupon(&self, req: &HttpRequest, code: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let key = code.trim().to_ascii_uppercase();
        let Some(c) = self.tools.coupons.get(&key) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "COUPON_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "coupon": self.coupon_view(c) }))
    }

    fn cpe_create_coupon(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let coupon_type = clean(v.get("coupon_type").and_then(Value::as_str).unwrap_or("PROMOTIONAL"), 16).to_ascii_uppercase();
        if !matches!(coupon_type.as_str(), "PROMOTIONAL" | "GIFT_CARD") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COUPON_TYPE" }));
        }
        let name_hint = v.get("name").or_else(|| v.get("description")).and_then(Value::as_str).unwrap_or("");
        let raw_code = clean(v.get("code").and_then(Value::as_str).unwrap_or(""), 32).to_ascii_uppercase();
        let code = if raw_code.is_empty() && !name_hint.trim().is_empty() {
            auto_coupon_code(&coupon_type, name_hint)
        } else {
            raw_code
        };
        if code.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "COUPON_CODE_REQUIRED" }));
        }
        if self.tools.coupons.contains_key(&code) {
            return HttpResponse::json("409 Conflict", json!({ "error": "COUPON_CODE_EXISTS" }));
        }
        let kind = clean(v.get("kind").and_then(Value::as_str).unwrap_or(if coupon_type == "GIFT_CARD" { "FLAT" } else { "PERCENT" }), 10).to_ascii_uppercase();
        if !matches!(kind.as_str(), "PERCENT" | "FLAT") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COUPON_KIND" }));
        }
        let pct_bps = v.get("pct_bps").and_then(Value::as_i64).unwrap_or(if kind == "PERCENT" { 1_000 } else { 0 }).clamp(0, 10_000);
        let flat_discount_paise = v.get("flat_discount_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        if kind == "FLAT" && flat_discount_paise <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "FLAT_DISCOUNT_MUST_BE_POSITIVE" }));
        }
        if kind == "PERCENT" && pct_bps <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PCT_BPS_MUST_BE_POSITIVE" }));
        }
        let vf = v.get("valid_from_unix").and_then(Value::as_u64);
        let vu = v.get("valid_until_unix").and_then(Value::as_u64);
        if let (Some(f), Some(u)) = (vf, vu) {
            if u < f { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_WINDOW" })); }
        }
        let bound_customer_id = v.get("customer_id").or_else(|| v.get("bound_customer_id"))
            .and_then(Value::as_str).map(|s| clean(s, 64)).filter(|s| !s.is_empty());
        if coupon_type == "GIFT_CARD" && bound_customer_id.is_none() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "GIFT_CARD_REQUIRES_CUSTOMER" }));
        }
        let usage_limit = if coupon_type == "GIFT_CARD" {
            Some(1)
        } else {
            v.get("usage_limit").and_then(Value::as_u64).map(|x| x as u32)
        };
        let default_max = if kind == "FLAT" { flat_discount_paise } else { 50_000 };
        let row = CouponRow {
            code: code.clone(),
            pct_bps,
            max_discount_paise: v.get("max_discount_paise").and_then(Value::as_i64).unwrap_or(default_max).max(0),
            min_order_paise: v.get("min_order_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
            kind,
            flat_discount_paise,
            valid_from_unix: vf,
            valid_until_unix: vu,
            usage_limit,
            used_count: 0,
            description: clean(v.get("description").and_then(Value::as_str).unwrap_or(""), 160),
            updated_unix: now,
        };
        let meta = CouponMetadata {
            coupon_type,
            outlet_id: clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or(""), 48),
            bound_customer_id,
            per_customer_limit: v.get("per_customer_limit").and_then(Value::as_u64).map(|x| (x as u32).max(1)),
        };
        self.tools.coupons.insert(code.clone(), row.clone());
        self.coupons_ext.metadata.insert(code.clone(), meta);
        self.log_audit(&sess.user_id, "catalog.coupon_create", &code, "global", now, &row.kind);
        HttpResponse::json("201 Created", json!({ "coupon": self.coupon_view(&row) }))
    }

    fn cpe_update_coupon(&mut self, req: &HttpRequest, code: &str, now: u64) -> HttpResponse {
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
        let mut meta = self.coupons_ext.metadata.get(&key).cloned().unwrap_or_default();
        if let Some(k) = v.get("kind").and_then(Value::as_str) {
            let ku = clean(k, 10).to_ascii_uppercase();
            if !matches!(ku.as_str(), "PERCENT" | "FLAT") {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COUPON_KIND" }));
            }
            c.kind = ku;
        }
        if let Some(a) = v.get("active").and_then(Value::as_bool) { c.active = a; }
        if let Some(p) = v.get("pct_bps").and_then(Value::as_i64) { c.pct_bps = p.clamp(0, 10_000); }
        if let Some(f) = v.get("flat_discount_paise").and_then(Value::as_i64) { c.flat_discount_paise = f.max(0); }
        if let Some(m) = v.get("max_discount_paise").and_then(Value::as_i64) { c.max_discount_paise = m.max(0); }
        if let Some(mn) = v.get("min_order_paise").and_then(Value::as_i64) { c.min_order_paise = mn.max(0); }
        if let Some(d) = v.get("description").and_then(Value::as_str) { c.description = clean(d, 160); }
        if let Some(vf) = v.get("valid_from_unix") { c.valid_from_unix = vf.as_u64(); }
        if let Some(vu) = v.get("valid_until_unix") { c.valid_until_unix = vu.as_u64(); }
        if let (Some(f), Some(u)) = (c.valid_from_unix, c.valid_until_unix) {
            if u < f { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_WINDOW" })); }
        }
        if let Some(lim) = v.get("usage_limit") {
            let next_lim = lim.as_u64().map(|x| x as u32);
            if next_lim.is_some_and(|l| l < c.used_count) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "USAGE_LIMIT_BELOW_USED_COUNT" }));
            }
            c.usage_limit = next_lim;
        }
        if c.kind == "FLAT" && c.flat_discount_paise <= 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "FLAT_DISCOUNT_MUST_BE_POSITIVE" }));
        }
        if let Some(oid) = v.get("outlet_id").and_then(Value::as_str) { meta.outlet_id = clean(oid, 48); }
        if let Some(pcl) = v.get("per_customer_limit") {
            meta.per_customer_limit = pcl.as_u64().map(|x| (x as u32).max(1));
        }
        c.updated_unix = now;
        self.tools.coupons.insert(key.clone(), c.clone());
        self.coupons_ext.metadata.insert(key.clone(), meta);
        self.log_audit(&sess.user_id, "catalog.coupon_update", &key, "global", now, "updated");
        HttpResponse::json("200 OK", json!({ "coupon": self.coupon_view(&c) }))
    }

    fn cpe_toggle_coupon(&mut self, req: &HttpRequest, code: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let key = code.trim().to_ascii_uppercase();
        let active = v.get("active").and_then(Value::as_bool).unwrap_or(false);
        let Some(c) = self.tools.coupons.get_mut(&key) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "COUPON_NOT_FOUND" }));
        };
        c.active = active;
        c.updated_unix = now;
        let snap = c.clone();
        self.log_audit(&sess.user_id, "catalog.coupon_toggle", &key, "global", now, if active { "active" } else { "inactive" });
        HttpResponse::json("200 OK", json!({ "coupon": self.coupon_view(&snap) }))
    }

    fn cpe_delete_coupon(&mut self, req: &HttpRequest, code: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let key = code.trim().to_ascii_uppercase();
        if self.tools.coupons.remove(&key).is_none() {
            return HttpResponse::json("404 Not Found", json!({ "error": "COUPON_NOT_FOUND" }));
        }
        self.coupons_ext.metadata.remove(&key);
        self.log_audit(&sess.user_id, "catalog.coupon_delete", &key, "global", now, "deleted");
        HttpResponse::json("200 OK", json!({ "deleted": key }))
    }

    // ── Validate / Redeem / Revert / Redemptions History ─────────────────────

    fn cpe_validate_coupon(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let code = v.get("code").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let order_paise = v.get("order_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let outlet_id = v.get("outlet_id").and_then(Value::as_str);
        let customer_id = v.get("customer_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let Some(c) = self.tools.coupons.get(&code) else {
            return HttpResponse::json("404 Not Found", json!({ "valid": false, "error": "COUPON_INVALID" }));
        };
        let meta = self.coupons_ext.metadata.get(&code).cloned().unwrap_or_default();
        let prior = customer_id.map_or(0, |cid| self.coupons_ext.customer_redemption_count(&code, cid));
        match eval_coupon_extended(c, &meta, order_paise, outlet_id, customer_id, prior, now) {
            Ok(discount_paise) => HttpResponse::json(
                "200 OK",
                json!({
                    "valid": true,
                    "code": code,
                    "discount_paise": discount_paise,
                    "remaining_uses": c.usage_limit.map(|l| l.saturating_sub(c.used_count)),
                    "customer_uses": prior,
                }),
            ),
            Err(err) => HttpResponse::json("422 Unprocessable Entity", json!({ "valid": false, "error": err })),
        }
    }

    fn cpe_redeem_coupon(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let code = v.get("code").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let order_paise = v.get("order_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        let customer_id = v.get("customer_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let order_id = v.get("order_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let Some(c) = self.tools.coupons.get(&code).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "COUPON_INVALID" }));
        };
        let meta = self.coupons_ext.metadata.get(&code).cloned().unwrap_or_default();
        let prior = customer_id.as_deref().map_or(0, |cid| self.coupons_ext.customer_redemption_count(&code, cid));
        let discount_paise = match eval_coupon_extended(&c, &meta, order_paise, Some(&outlet_id), customer_id.as_deref(), prior, now) {
            Ok(d) => d,
            Err(err) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": err })),
        };
        let entry = self.tools.coupons.get_mut(&code).expect("checked");
        entry.used_count = entry.used_count.saturating_add(1);
        entry.updated_unix = now;
        let used = entry.used_count;
        let rec = CouponRedemption {
            id: format!("RD-{}", new_uuid_v7().to_ascii_uppercase()),
            code: code.clone(),
            order_id,
            customer_id,
            outlet_id: outlet_id.clone(),
            order_paise,
            discount_paise,
            actor_id: sess.user_id.clone(),
            reverted: false,
            created_unix: now,
        };
        self.coupons_ext.redemptions.push(rec.clone());
        self.log_audit(&sess.user_id, "catalog.coupon_redeem", &code, &outlet_id, now, &format!("discount={discount_paise};used={used}"));
        HttpResponse::json("200 OK", json!({ "redeemed": true, "code": code, "discount_paise": discount_paise, "used_count": used, "redemption": rec }))
    }

    fn cpe_revert_coupon(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let red_id = v.get("redemption_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let ord_id = v.get("order_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let Some(rec) = self.coupons_ext.redemptions.iter_mut().find(|r| {
            !r.reverted && (red_id.is_some_and(|x| r.id == x) || ord_id.is_some_and(|o| r.order_id.as_deref() == Some(o)))
        }) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ACTIVE_REDEMPTION_NOT_FOUND" }));
        };
        rec.reverted = true;
        let code = rec.code.clone();
        let outlet_id = rec.outlet_id.clone();
        if let Some(c) = self.tools.coupons.get_mut(&code) {
            c.used_count = c.used_count.saturating_sub(1);
            c.updated_unix = now;
        }
        let used = self.tools.coupons.get(&code).map_or(0, |c| c.used_count);
        self.log_audit(&sess.user_id, "catalog.coupon_revert", &code, &outlet_id, now, &format!("used={used}"));
        HttpResponse::json("200 OK", json!({ "reverted": true, "code": code, "used_count": used }))
    }

    fn cpe_list_redemptions(&self, req: &HttpRequest, code: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let key = code.trim().to_ascii_uppercase();
        let list: Vec<_> = self.coupons_ext.redemptions.iter().filter(|r| r.code == key).collect();
        HttpResponse::json("200 OK", json!({ "code": key, "count": list.len(), "redemptions": list }))
    }

    // ── Happy-Hour Promotions & Non-Stacking Best-of Resolver ────────────────

    fn cpe_list_promos(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let list: Vec<Value> = self
            .coupons_ext
            .promotions
            .values()
            .filter(|p| oid.map_or(true, |o| p.outlet_id.is_empty() || p.outlet_id == o))
            .map(|p| {
                json!({
                    "id": p.id,
                    "outlet_id": p.outlet_id,
                    "name": p.name,
                    "kind": p.kind,
                    "pct_bps": p.pct_bps,
                    "flat_discount_paise": p.flat_discount_paise,
                    "max_discount_paise": p.max_discount_paise,
                    "days_of_week": p.days_of_week,
                    "start_time": fmt_minutes(p.start_minute),
                    "end_time": fmt_minutes(p.end_minute),
                    "active": p.active,
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "promotions": list }))
    }

    fn cpe_create_promo(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 80);
        if name.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PROMOTION_NAME_REQUIRED" }));
        }
        let kind = clean(v.get("kind").and_then(Value::as_str).unwrap_or("PERCENT"), 10).to_ascii_uppercase();
        if !matches!(kind.as_str(), "PERCENT" | "FLAT") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PROMOTION_KIND" }));
        }
        let Some(start_minute) = v.get("start_time").and_then(Value::as_str).and_then(parse_hhmm_minutes) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_START_TIME" }));
        };
        let Some(end_minute) = v.get("end_time").and_then(Value::as_str).and_then(parse_hhmm_minutes) else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_END_TIME" }));
        };
        if end_minute <= start_minute {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TIME_WINDOW" }));
        }
        let mut days: Vec<u8> = v.get("days_of_week").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_u64).filter(|&d| d <= 6).map(|d| d as u8).collect())
            .unwrap_or_else(|| vec![0, 1, 2, 3, 4, 5, 6]);
        days.sort_unstable();
        days.dedup();
        if days.is_empty() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "DAYS_REQUIRED" }));
        }
        let id = format!("PRM-{}", new_uuid_v7().to_ascii_uppercase());
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let row = HappyHourPromotion {
            id: id.clone(),
            outlet_id: outlet_id.clone(),
            name: name.clone(),
            kind,
            pct_bps: v.get("pct_bps").and_then(Value::as_i64).unwrap_or(1_000).clamp(0, 10_000),
            flat_discount_paise: v.get("flat_discount_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            max_discount_paise: v.get("max_discount_paise").and_then(Value::as_i64).map(|x| x.max(0)),
            days_of_week: days,
            start_minute,
            end_minute,
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
            created_unix: now,
        };
        self.coupons_ext.promotions.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "catalog.promo_create", &id, &outlet_id, now, &name);
        HttpResponse::json("201 Created", json!({ "promotion": row }))
    }

    fn cpe_toggle_promo(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let active = serde_json::from_slice::<Value>(&req.body).ok().and_then(|v| v.get("active").and_then(Value::as_bool)).unwrap_or(false);
        let Some(p) = self.coupons_ext.promotions.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PROMOTION_NOT_FOUND" }));
        };
        p.active = active;
        let snap = p.clone();
        self.log_audit(&sess.user_id, "catalog.promo_toggle", id, &snap.outlet_id, now, if active { "active" } else { "inactive" });
        HttpResponse::json("200 OK", json!({ "promotion": snap }))
    }

    fn cpe_delete_promo(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Some(p) = self.coupons_ext.promotions.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "PROMOTION_NOT_FOUND" }));
        };
        self.log_audit(&sess.user_id, "catalog.promo_delete", id, &p.outlet_id, now, &p.name);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn cpe_resolve_best(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let order_paise = v.get("order_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let customer_id = v.get("customer_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let coupon_code = v.get("coupon_code").and_then(Value::as_str).map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty());
        let (day, minute) = ist_day_and_minute(now);

        let mut best_source = "none";
        let mut best_discount = 0i64;
        let mut best_label = Value::Null;

        for p in self.coupons_ext.promotions.values() {
            if !p.outlet_id.is_empty() && p.outlet_id != outlet_id { continue; }
            if !promo_active_at(p, day, minute) { continue; }
            let d = promo_discount_paise(p, order_paise);
            if d > best_discount {
                best_discount = d;
                best_source = "promotion";
                best_label = json!({ "id": p.id, "name": p.name });
            }
        }

        if let Some(code) = coupon_code {
            let Some(c) = self.tools.coupons.get(&code) else {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "COUPON_INVALID" }));
            };
            let meta = self.coupons_ext.metadata.get(&code).cloned().unwrap_or_default();
            let prior = customer_id.map_or(0, |cid| self.coupons_ext.customer_redemption_count(&code, cid));
            match eval_coupon_extended(c, &meta, order_paise, Some(outlet_id), customer_id, prior, now) {
                Ok(d) => {
                    if d >= best_discount {
                        best_discount = d;
                        best_source = "coupon";
                        best_label = json!({ "code": code, "coupon_type": meta.coupon_type });
                    }
                }
                Err(err) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": err })),
            }
        }

        HttpResponse::json(
            "200 OK",
            json!({
                "source": best_source,
                "stacking": false,
                "discount_paise": best_discount,
                "payable_subtotal_paise": order_paise.saturating_sub(best_discount),
                "applied": best_label,
                "ist_day": day,
                "ist_time": fmt_minutes(minute),
            }),
        )
    }
}
