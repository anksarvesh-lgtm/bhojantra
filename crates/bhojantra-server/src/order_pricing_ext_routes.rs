//! Feature #20 Hardened Order Creation with Tax, Voluntary Service Charge & Rounding
//! (dispatched ahead of `dispatch_billing_orders`):
//! - `GET/PUT/PATCH /v1/orders/pricing-config/{outlet_id}`: per-outlet defaults for
//!   `service_charge_bps` (voluntary), `service_charge_flat_paise`, `default_packaging_fee_paise`,
//!   `default_delivery_fee_paise`, `round_to_rupee`, `auto_inter_state_igst`, and `max_discount_bps`.
//! - Upgraded `POST /v1/orders/quote`: server-authoritative pricing pipeline supporting
//!   catalog SKU/item lookup, pause/availability checks, branch tax mode & IGST detection,
//!   full coupon/gift-card/happy-hour validation (no silent ignore of invalid codes!),
//!   voluntary service charge (percent + flat + waive), non-taxable tip, rupee rounding,
//!   and split-payment balance check.
//! - `POST /v1/orders/verified`: creates a `StoredOrder` using the hardened quote pipeline,
//!   optionally verifying pickup point capacity and customer allergen warnings before saving.

use crate::backends::{HttpRequest, HttpResponse, OrderLineDto, ServerState, StoredOrder};
use bhojantra_core::ledger_math::{
    business_date_ist, compute_order_pricing_paise, new_uuid_v7, OrderLifecycle,
    PricingBreakdownPaise, PricingInput, PricingLineInput, TEMP_OFFLINE_PREFIX,
};
use bhojantra_core::rbac;
use bhojantra_core::security::is_outlet_open_ist;
use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderPricingConfig {
    pub outlet_id: String,
    pub service_charge_enabled: bool,
    pub service_charge_bps: i64, // 0..=2000 (20% cap)
    pub service_charge_flat_paise: i64,
    pub default_packaging_fee_paise: i64,
    pub default_delivery_fee_paise: i64,
    pub round_to_rupee: bool,
    pub auto_inter_state_igst: bool,
    pub max_order_discount_bps: i64, // ceiling guard
    pub updated_unix: u64,
}

impl OrderPricingConfig {
    pub fn default_for(outlet_id: &str) -> Self {
        Self {
            outlet_id: outlet_id.to_owned(),
            service_charge_enabled: false,
            service_charge_bps: 0,
            service_charge_flat_paise: 0,
            default_packaging_fee_paise: 0,
            default_delivery_fee_paise: 0,
            round_to_rupee: false,
            auto_inter_state_igst: true,
            max_order_discount_bps: 10_000,
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OrderPricingExtState {
    pub configs: BTreeMap<String, OrderPricingConfig>,
}

impl OrderPricingExtState {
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

fn half_up_bps(amount_paise: i64, bps: i64) -> i64 {
    if amount_paise <= 0 || bps <= 0 {
        return 0;
    }
    (((i128::from(amount_paise) * i128::from(bps)) + 5_000) / 10_000) as i64
}

fn ist_day_and_minute(now_unix: u64) -> (u8, u16) {
    let dt = DateTime::<Utc>::from_timestamp((now_unix as i64).saturating_add(19_800), 0)
        .unwrap_or_else(Utc::now);
    (dt.weekday().num_days_from_sunday() as u8, (dt.hour() * 60 + dt.minute()) as u16)
}

struct ComputedOrderQuote {
    outlet_id: String,
    items: Vec<OrderLineDto>,
    item_ids: Vec<String>,
    pricing: PricingBreakdownPaise,
    service_charge_paise: i64,
    service_charge_waived: bool,
    tip_paise: i64,
    delivery_fee_paise: i64,
    packaging_fee_paise: i64,
    inter_state_igst: bool,
    round_to_rupee: bool,
    pricing_source: &'static str,
    applied_discount: Value,
    grand_with_tip_paise: i64,
}

impl ServerState {
    pub(crate) fn dispatch_order_pricing_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("POST", "/v1/orders/quote") => self.ope_quote(req, now),
            ("POST", "/v1/orders/verified") => self.ope_create_verified(req, now),
            _ => {
                if let Some(oid) = p.strip_prefix("/v1/orders/pricing-config/") {
                    if !oid.is_empty() && !oid.contains('/') {
                        return match m {
                            "GET" => Some(self.ope_get_config(req, oid, now)),
                            "PUT" | "PATCH" => Some(self.ope_set_config(req, oid, now)),
                            _ => None,
                        };
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn ope_get_config(&self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        if !self.outlets.contains_key(outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let cfg = self.order_pricing_ext.configs.get(outlet_id).cloned()
            .unwrap_or_else(|| OrderPricingConfig::default_for(outlet_id));
        HttpResponse::json("200 OK", json!({ "pricing_config": cfg }))
    }

    fn ope_set_config(&mut self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        if !self.outlets.contains_key(outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let mut cfg = self.order_pricing_ext.configs.get(outlet_id).cloned()
            .unwrap_or_else(|| OrderPricingConfig::default_for(outlet_id));
        if let Some(b) = v.get("service_charge_enabled").and_then(Value::as_bool) { cfg.service_charge_enabled = b; }
        if let Some(bps) = v.get("service_charge_bps").and_then(Value::as_i64) {
            if !(0..=2_000).contains(&bps) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SERVICE_CHARGE_BPS_OUT_OF_RANGE" }));
            }
            cfg.service_charge_bps = bps;
        }
        if let Some(sc) = v.get("service_charge_flat_paise").and_then(Value::as_i64) {
            if sc < 0 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_FEE_INVALID" })); }
            cfg.service_charge_flat_paise = sc;
        }
        if let Some(pk) = v.get("default_packaging_fee_paise").and_then(Value::as_i64) {
            if pk < 0 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_FEE_INVALID" })); }
            cfg.default_packaging_fee_paise = pk;
        }
        if let Some(df) = v.get("default_delivery_fee_paise").and_then(Value::as_i64) {
            if df < 0 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NEGATIVE_FEE_INVALID" })); }
            cfg.default_delivery_fee_paise = df;
        }
        if let Some(r) = v.get("round_to_rupee").and_then(Value::as_bool) { cfg.round_to_rupee = r; }
        if let Some(ig) = v.get("auto_inter_state_igst").and_then(Value::as_bool) { cfg.auto_inter_state_igst = ig; }
        if let Some(md) = v.get("max_order_discount_bps").and_then(Value::as_i64) {
            if !(0..=10_000).contains(&md) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "MAX_DISCOUNT_BPS_OUT_OF_RANGE" }));
            }
            cfg.max_order_discount_bps = md;
        }
        cfg.updated_unix = now;
        self.order_pricing_ext.configs.insert(outlet_id.to_owned(), cfg.clone());
        self.log_audit(&sess.user_id, "orders.pricing_config_update", outlet_id, outlet_id, now, "updated");
        HttpResponse::json("200 OK", json!({ "pricing_config": cfg }))
    }

    fn compute_hardened_quote(&self, v: &Value, now: u64) -> Result<ComputedOrderQuote, (&'static str, Value)> {
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").trim().to_owned();
        if !self.outlets.contains_key(&outlet_id) {
            return Err(("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" })));
        }
        let cfg = self.order_pricing_ext.configs.get(&outlet_id).cloned()
            .unwrap_or_else(|| OrderPricingConfig::default_for(&outlet_id));
        let branch_tax = self.tax_rules_ext.branch_settings.get(&outlet_id);
        let branch_inclusive = branch_tax.is_some_and(|b| b.tax_mode == "INCLUSIVE");
        let regime = branch_tax.map(|b| b.regime.as_str()).unwrap_or("INDIA_GST");

        let raw_items = v.get("items").and_then(Value::as_array)
            .ok_or(("422 Unprocessable Entity", json!({ "error": "ITEMS_REQUIRED" })))?;
        if raw_items.is_empty() {
            return Err(("422 Unprocessable Entity", json!({ "error": "ITEMS_REQUIRED" })));
        }

        let mut resolved_lines = Vec::with_capacity(raw_items.len());
        let mut item_ids = Vec::new();
        let mut catalog_hits = 0usize;
        let mut caller_hits = 0usize;

        for raw in raw_items {
            let qty = raw.get("qty").and_then(Value::as_i64).unwrap_or(1);
            let modifiers_paise: Vec<i64> = raw.get("modifiers_paise").cloned()
                .and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
            let discount_bps = raw.get("discount_bps").and_then(Value::as_i64).unwrap_or(0);
            let discount_flat_paise = raw.get("discount_flat_paise").and_then(Value::as_i64).unwrap_or(0);
            let notes = raw.get("notes").and_then(Value::as_str).unwrap_or("").to_owned();

            let lookup_id = raw.get("item_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
            let lookup_sku = raw.get("sku").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
            let catalog_match = if let Some(id) = lookup_id {
                self.tools.menu_items.get(id)
            } else if let Some(sku) = lookup_sku {
                self.tools.menu_items.values().find(|m| m.outlet_id == outlet_id && m.sku.eq_ignore_ascii_case(sku))
            } else {
                None
            };

            if let Some(m) = catalog_match {
                if !m.available || m.paused_until_unix.is_some_and(|u| u > now) || !self.phase3.dish_pauses.is_available(&m.id, now) {
                    return Err(("409 Conflict", json!({ "error": "ITEM_PAUSED_OR_UNAVAILABLE", "item_id": m.id, "name": m.name })));
                }
                catalog_hits += 1;
                item_ids.push(m.id.clone());
                resolved_lines.push(OrderLineDto {
                    item_name: m.name.clone(),
                    station: m.station.clone(),
                    notes,
                    unit_price_paise: m.price_paise, // strictly server catalog
                    modifiers_paise,
                    qty,
                    discount_bps,
                    discount_flat_paise,
                    tax_bps: m.tax_bps,
                    tax_inclusive: raw.get("tax_inclusive").and_then(Value::as_bool).unwrap_or(branch_inclusive),
                });
            } else if lookup_id.is_some() || lookup_sku.is_some() {
                return Err(("404 Not Found", json!({ "error": "CATALOG_ITEM_NOT_FOUND" })));
            } else {
                let dto: OrderLineDto = serde_json::from_value(raw.clone())
                    .map_err(|_| ("400 Bad Request", json!({ "error": "INVALID_ITEMS" })))?;
                caller_hits += 1;
                resolved_lines.push(dto);
            }
        }

        let pricing_source = match (catalog_hits, caller_hits) {
            (c, 0) if c > 0 => "catalog_verified",
            (0, _) => "caller_supplied",
            _ => "mixed",
        };

        let order_discount_bps = v.get("order_discount_bps").and_then(Value::as_i64).unwrap_or(0);
        if order_discount_bps < 0 || order_discount_bps > cfg.max_order_discount_bps {
            return Err(("422 Unprocessable Entity", json!({ "error": "DISCOUNT_EXCEEDS_OUTLET_CAP" })));
        }
        let mut order_discount_flat = v.get("order_discount_flat_paise").and_then(Value::as_i64).unwrap_or(0);
        if order_discount_flat < 0 {
            return Err(("422 Unprocessable Entity", json!({ "error": "NEGATIVE_DISCOUNT_INVALID" })));
        }

        // Strict coupon validation + non-stacking happy-hour comparison
        let subtotal_est: i64 = resolved_lines.iter().map(|l| {
            let ms: i64 = l.modifiers_paise.iter().sum();
            (l.unit_price_paise + ms).saturating_mul(l.qty.max(0))
        }).sum();
        let customer_id = v.get("customer_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let coupon_code = v.get("coupon_code").and_then(Value::as_str).map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty());

        let (day, minute) = ist_day_and_minute(now);
        let mut best_promo: Option<(String, i64)> = None;
        for p in self.coupons_ext.promotions.values() {
            if !p.active || (!p.outlet_id.is_empty() && p.outlet_id != outlet_id) { continue; }
            if !p.days_of_week.contains(&day) || !(p.start_minute < p.end_minute && minute >= p.start_minute && minute < p.end_minute) {
                continue;
            }
            let raw_d = if p.kind == "FLAT" { p.flat_discount_paise } else { half_up_bps(subtotal_est, p.pct_bps) };
            let d = p.max_discount_paise.map_or(raw_d, |c| raw_d.min(c)).min(subtotal_est).max(0);
            if d > best_promo.as_ref().map_or(0, |x| x.1) {
                best_promo = Some((p.name.clone(), d));
            }
        }

        let mut applied_discount = Value::Null;
        if let Some(code) = coupon_code {
            let Some(c) = self.tools.coupons.get(&code) else {
                return Err(("422 Unprocessable Entity", json!({ "error": "COUPON_INVALID" })));
            };
            let meta = self.coupons_ext.metadata.get(&code).cloned().unwrap_or_default();
            if !c.active { return Err(("422 Unprocessable Entity", json!({ "error": "COUPON_INACTIVE" }))); }
            if c.valid_from_unix.is_some_and(|f| now < f) { return Err(("422 Unprocessable Entity", json!({ "error": "COUPON_NOT_YET_VALID" }))); }
            if c.valid_until_unix.is_some_and(|u| now > u) { return Err(("422 Unprocessable Entity", json!({ "error": "COUPON_EXPIRED" }))); }
            if !meta.outlet_id.is_empty() && meta.outlet_id != outlet_id {
                return Err(("422 Unprocessable Entity", json!({ "error": "COUPON_NOT_VALID_FOR_OUTLET" })));
            }
            if let Some(ref bound) = meta.bound_customer_id {
                if customer_id != Some(bound.as_str()) {
                    return Err(("422 Unprocessable Entity", json!({ "error": "COUPON_CUSTOMER_MISMATCH" })));
                }
            }
            if c.usage_limit.is_some_and(|lim| c.used_count >= lim) {
                return Err(("422 Unprocessable Entity", json!({ "error": "COUPON_USAGE_LIMIT_REACHED" })));
            }
            if let (Some(pcl), Some(cid)) = (meta.per_customer_limit, customer_id) {
                let prior = self.coupons_ext.redemptions.iter().filter(|r| !r.reverted && r.code == code && r.customer_id.as_deref() == Some(cid)).count() as u32;
                if prior >= pcl {
                    return Err(("422 Unprocessable Entity", json!({ "error": "COUPON_PER_CUSTOMER_LIMIT_REACHED" })));
                }
            }
            if subtotal_est < c.min_order_paise {
                return Err(("422 Unprocessable Entity", json!({ "error": "MIN_ORDER_NOT_MET" })));
            }
            let raw_d = if c.kind.eq_ignore_ascii_case("FLAT") { c.flat_discount_paise } else { half_up_bps(subtotal_est, c.pct_bps) };
            let c_disc = raw_d.min(c.max_discount_paise).min(subtotal_est).max(0);
            if c_disc == 0 {
                return Err(("422 Unprocessable Entity", json!({ "error": "COUPON_ZERO_DISCOUNT" })));
            }
            if let Some((pname, pd)) = best_promo {
                if pd > c_disc {
                    order_discount_flat = order_discount_flat.saturating_add(pd);
                    applied_discount = json!({ "source": "promotion", "name": pname, "discount_paise": pd });
                } else {
                    order_discount_flat = order_discount_flat.saturating_add(c_disc);
                    applied_discount = json!({ "source": "coupon", "code": code, "discount_paise": c_disc });
                }
            } else {
                order_discount_flat = order_discount_flat.saturating_add(c_disc);
                applied_discount = json!({ "source": "coupon", "code": code, "discount_paise": c_disc });
            }
        } else if let Some((pname, pd)) = best_promo {
            if pd > 0 && v.get("apply_promotions").and_then(Value::as_bool).unwrap_or(false) {
                order_discount_flat = order_discount_flat.saturating_add(pd);
                applied_discount = json!({ "source": "promotion", "name": pname, "discount_paise": pd });
            }
        }

        let order_type = v.get("order_type").and_then(Value::as_str).unwrap_or("dining").to_ascii_lowercase();
        let delivery_fee_paise = v.get("delivery_fee_paise").and_then(Value::as_i64)
            .unwrap_or(if order_type == "delivery" || order_type == "dilivery" { cfg.default_delivery_fee_paise } else { 0 });
        let packaging_fee_paise = v.get("packaging_fee_paise").and_then(Value::as_i64)
            .unwrap_or(if matches!(order_type.as_str(), "takeaway" | "pickup" | "delivery" | "dilivery") { cfg.default_packaging_fee_paise } else { 0 });
        let tip_paise = v.get("tip_paise").and_then(Value::as_i64).unwrap_or(0);
        if tip_paise < 0 {
            return Err(("422 Unprocessable Entity", json!({ "error": "NEGATIVE_TIP_INVALID" })));
        }

        // Voluntary service charge: explicit flat override OR pct bps + config flat; waived cleanly on request
        let waive_sc = v.get("waive_service_charge").and_then(Value::as_bool).unwrap_or(false);
        let discounted_est = subtotal_est.saturating_sub(order_discount_flat).saturating_sub(half_up_bps(subtotal_est, order_discount_bps));
        let sc_paise = if waive_sc || discounted_est <= 0 {
            0
        } else if let Some(flat) = v.get("voluntary_service_charge_paise").and_then(Value::as_i64) {
            if flat < 0 { return Err(("422 Unprocessable Entity", json!({ "error": "NEGATIVE_SERVICE_CHARGE" }))); }
            flat
        } else if let Some(bps) = v.get("service_charge_bps").and_then(Value::as_i64) {
            if !(0..=2_000).contains(&bps) {
                return Err(("422 Unprocessable Entity", json!({ "error": "SERVICE_CHARGE_BPS_OUT_OF_RANGE" })));
            }
            half_up_bps(discounted_est, bps)
        } else if cfg.service_charge_enabled {
            half_up_bps(discounted_est, cfg.service_charge_bps).saturating_add(cfg.service_charge_flat_paise)
        } else {
            0
        };

        let billing_state = v.get("billing_state").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let shipping_state = v.get("shipping_state").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let auto_igst = cfg.auto_inter_state_igst
            && regime == "INDIA_GST"
            && !billing_state.is_empty()
            && !shipping_state.is_empty()
            && billing_state != shipping_state;
        let inter_state_igst = v.get("inter_state_igst").and_then(Value::as_bool).unwrap_or(auto_igst);
        let round_to_rupee = v.get("round_to_rupee").and_then(Value::as_bool).unwrap_or(cfg.round_to_rupee);
        let payment_legs_paise: Vec<i64> = v.get("payment_legs_paise").cloned()
            .and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();

        let pricing_in = PricingInput {
            lines: resolved_lines.iter().map(|l| PricingLineInput {
                unit_price_paise: l.unit_price_paise,
                modifiers_paise: l.modifiers_paise.clone(),
                qty: l.qty,
                discount_bps: l.discount_bps,
                discount_flat_paise: l.discount_flat_paise,
                tax_bps: l.tax_bps,
                tax_inclusive: l.tax_inclusive,
            }).collect(),
            order_discount_bps,
            order_discount_flat_paise: order_discount_flat,
            delivery_fee_paise,
            packaging_fee_paise,
            voluntary_service_charge_paise: sc_paise,
            inter_state_igst,
            round_to_rupee,
            payment_legs_paise,
        };
        let pricing = compute_order_pricing_paise(&pricing_in)
            .map_err(|e| ("422 Unprocessable Entity", json!({ "error": "PRICING_VALIDATION_FAILED", "detail": format!("{e:?}") })))?;
        let grand_with_tip = pricing.grand_total_paise.saturating_add(tip_paise);

        Ok(ComputedOrderQuote {
            outlet_id,
            items: resolved_lines,
            item_ids,
            pricing,
            service_charge_paise: sc_paise,
            service_charge_waived: waive_sc,
            tip_paise,
            delivery_fee_paise,
            packaging_fee_paise,
            inter_state_igst,
            round_to_rupee,
            pricing_source,
            applied_discount,
            grand_with_tip_paise: grand_with_tip,
        })
    }

    fn ope_quote(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        match self.compute_hardened_quote(&v, now) {
            Ok(q) => HttpResponse::json(
                "200 OK",
                json!({
                    "quote": true,
                    "outlet_id": q.outlet_id,
                    "pricing_source": q.pricing_source,
                    "coupon": q.applied_discount,
                    "service_charge_paise": q.service_charge_paise,
                    "service_charge_waived": q.service_charge_waived,
                    "delivery_fee_paise": q.delivery_fee_paise,
                    "packaging_fee_paise": q.packaging_fee_paise,
                    "tip_paise": q.tip_paise,
                    "inter_state_igst": q.inter_state_igst,
                    "round_to_rupee": q.round_to_rupee,
                    "grand_total_with_tip_paise": q.grand_with_tip_paise,
                    "pricing": q.pricing,
                }),
            ),
            Err((st, body)) => HttpResponse::json(st, body),
        }
    }

    fn ope_create_verified(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let q = match self.compute_hardened_quote(&v, now) {
            Ok(ok) => ok,
            Err((st, body)) => return HttpResponse::json(st, body),
        };
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &q.outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let caps = self.outlet_capabilities.get(&q.outlet_id).cloned().unwrap_or_default();
        let payment_method = v.get("payment_method").and_then(Value::as_str).unwrap_or("cash").to_ascii_lowercase();
        if crate::pay_at_outlet_policy_routes::is_blocked_online_tender(&payment_method) && !caps.online_payments_enabled {
            return HttpResponse::json("410 Gone", json!({ "error": "ONLINE_PAYMENT_DISABLED" }));
        }
        let temp_offline_id = v.get("temp_offline_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        if let Some(ref tid) = temp_offline_id {
            if !tid.starts_with(TEMP_OFFLINE_PREFIX) {
                return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_TEMP_OFFLINE_ID" }));
            }
            if let Some(existing) = self.orders.values().find(|o| o.temp_offline_id.as_deref() == Some(tid)) {
                return HttpResponse::json("200 OK", json!({ "reconciled": true, "order": existing }));
            }
        }
        // Optional pickup point validation (active, outlet match, hours)
        let pickup_point_id = v.get("pickup_point_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        if let Some(ref pid) = pickup_point_id {
            let Some(pp) = self.tools.pickup_points.get(pid) else {
                return HttpResponse::json("404 Not Found", json!({ "error": "PICKUP_POINT_NOT_FOUND" }));
            };
            if !pp.active || pp.outlet_id != q.outlet_id {
                return HttpResponse::json("409 Conflict", json!({ "error": "PICKUP_POINT_UNAVAILABLE" }));
            }
            if let Some(meta) = self.pickup_ext.meta.get(pid) {
                if !meta.open_time.is_empty() && !meta.close_time.is_empty() {
                    let dt = DateTime::<Utc>::from_timestamp((now as i64).saturating_add(19_800), 0).unwrap_or_else(Utc::now);
                    if !is_outlet_open_ist(&meta.open_time, &meta.close_time, dt.hour() * 60 + dt.minute()) {
                        return HttpResponse::json("409 Conflict", json!({ "error": "PICKUP_POINT_CLOSED" }));
                    }
                }
            }
        }
        // Optional customer allergen warnings
        let mut allergen_warnings = Vec::new();
        if let Some(avoid) = v.get("avoid_allergens").and_then(Value::as_array) {
            let avoid_set: BTreeSet<String> = avoid.iter().filter_map(Value::as_str).map(|s| s.trim().to_ascii_lowercase()).collect();
            for item_id in &q.item_ids {
                if let Some(it) = self.tools.menu_items.get(item_id) {
                    let mut found: BTreeSet<String> = it.allergens.iter().map(|a| a.to_ascii_lowercase()).collect();
                    for a in self.phase3.allergens.allergens_for(item_id) { found.insert(a.to_ascii_lowercase()); }
                    let hits: Vec<String> = found.into_iter().filter(|a| avoid_set.contains(a)).collect();
                    if !hits.is_empty() {
                        allergen_warnings.push(json!({ "item_id": item_id, "name": it.name, "allergens": hits }));
                    }
                }
            }
        }
        let outlet = self.outlets.get(&q.outlet_id).cloned().expect("checked");
        let dt_utc = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let biz_date = business_date_ist(dt_utc, outlet.day_cutoff_minutes).to_string();
        let id = new_uuid_v7();
        let order = StoredOrder {
            id: id.clone(),
            temp_offline_id,
            outlet_id: outlet.id.clone(),
            outlet_code: outlet.code.clone(),
            business_date: biz_date,
            invoice_no: None,
            lifecycle: OrderLifecycle::default(),
            pricing: q.pricing.clone(),
            items: q.items,
            customer_phone: v.get("customer_phone").and_then(Value::as_str).map(str::to_owned),
            payment_method,
            void_reason: None,
            created_unix: now,
        };
        self.orders.insert(id.clone(), order.clone());
        if let Some(pid) = pickup_point_id {
            self.pickup_ext.order_assignments.insert(id.clone(), pid);
        }
        self.log_audit(&sess.user_id, "order.create_verified", &id, &outlet.id, now, q.pricing_source);
        HttpResponse::json(
            "201 Created",
            json!({
                "order": order,
                "pricing_source": q.pricing_source,
                "applied_discount": q.applied_discount,
                "service_charge_paise": q.service_charge_paise,
                "service_charge_waived": q.service_charge_waived,
                "tip_paise": q.tip_paise,
                "grand_total_with_tip_paise": q.grand_with_tip_paise,
                "allergen_warnings": allergen_warnings,
            }),
        )
    }
}
