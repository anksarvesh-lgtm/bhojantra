//! Upgraded Menu Items Backend (variants, recipe ingredient validation, weighted-item
//! invariants, half-portion bounds, expiry & pause status, pure-integer margin computation,
//! auto SKU generation, cross-outlet branch availability matrix, search/filter/sort,
//! reorder, batch delete, XSS-safe image URLs, `menu:v3:` cache bump & audit logs).
//!
//! Routes:
//! - `GET    /v1/catalog/items`
//! - `GET    /v1/catalog/items/branch-availability`
//! - `POST   /v1/catalog/items`
//! - `POST   /v1/catalog/items/reorder`
//! - `POST   /v1/catalog/items/batch-delete`
//! - `GET    /v1/catalog/items/{id}`
//! - `PUT    /v1/catalog/items/{id}` (and `PATCH`; preserves `paused_until_unix`)
//! - `DELETE /v1/catalog/items/{id}`
//! - `DELETE /v1/catalog/items/{id}/variants/{variant_id}`

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, MenuItemRecipeLine, MenuItemRow, MenuItemVariant};
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn safe_img(url: &str) -> bool {
    url.is_empty()
        || url.starts_with("https://")
        || (url.starts_with('/') && !url.starts_with("//") && !url.contains(".."))
}

fn valid_iso_date(s: &str) -> bool {
    s.is_empty()
        || (s.len() == 10
            && s.as_bytes()[4] == b'-'
            && s.as_bytes()[7] == b'-'
            && s.bytes().enumerate().all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit()))
}

fn valid_hhmm(s: &str) -> bool {
    s.is_empty()
        || (s.len() == 5
            && s.as_bytes()[2] == b':'
            && s[0..2].parse::<u8>().is_ok_and(|h| h < 24)
            && s[3..5].parse::<u8>().is_ok_and(|m| m < 60))
}

fn auto_sku(name: &str) -> String {
    let prefix: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(3)
        .collect::<String>()
        .to_ascii_uppercase();
    let p = if prefix.is_empty() { "ITM" } else { prefix.as_str() };
    let tail: String = new_uuid_v7()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .rev()
        .take(6)
        .collect::<String>()
        .to_ascii_uppercase();
    format!("{p}-{tail}")
}

fn check_weighted_invariants(
    sold_by_weight: bool,
    weight_price: Option<i64>,
    half_price: Option<i64>,
    is_combo: bool,
) -> Result<(), &'static str> {
    if sold_by_weight {
        if weight_price.is_none_or(|p| p <= 0) {
            return Err("WEIGHTED_ITEM_NEEDS_PRICE_PER_KG");
        }
        if half_price.is_some() {
            return Err("WEIGHTED_ITEM_NO_HALF_PORTION");
        }
        if is_combo {
            return Err("COMBO_CANNOT_BE_SOLD_BY_WEIGHT");
        }
    }
    Ok(())
}

fn ist_today(now: u64) -> String {
    let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
    business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES)
        .format("%Y-%m-%d")
        .to_string()
}

impl ServerState {
    pub(crate) fn dispatch_menu_items(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/catalog/items") => self.mi_index(req, now),
            ("GET", "/v1/catalog/items/branch-availability") => self.mi_branch_availability(req, now),
            ("POST", "/v1/catalog/items") => self.mi_create(req, now),
            ("POST", "/v1/catalog/items/reorder") => self.mi_reorder(req, now),
            ("POST", "/v1/catalog/items/batch-delete") => self.mi_batch_delete(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/catalog/items/") {
                    if let Some((id, var_id)) = rest.split_once("/variants/") {
                        if m == "DELETE" && !id.is_empty() && !var_id.is_empty() {
                            return Some(self.mi_delete_variant(req, id, var_id, now));
                        }
                        return None;
                    }
                    if !rest.is_empty() && !rest.contains('/') {
                        return match m {
                            "GET" => Some(self.mi_show(req, rest, now)),
                            "PUT" | "PATCH" => Some(self.mi_update(req, rest, now)),
                            "DELETE" => Some(self.mi_delete(req, rest, now)),
                            _ => None,
                        };
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn mi_bump_cache(&mut self, outlet_id: &str) -> u64 {
        let k = menu_cache_key(outlet_id);
        let v = self.menu_cache.entry(k).or_insert(1);
        *v += 1;
        *v
    }

    fn mi_outlet_ok(&self, global: bool, assigned: &[String], outlet_id: &str) -> bool {
        global || assigned.iter().any(|o| o == outlet_id)
    }

    fn mi_to_json(&self, it: &MenuItemRow, today: &str, now: u64) -> Value {
        let cat_name = self
            .tools
            .categories
            .get(&it.category_id)
            .map(|c| c.name.as_str())
            .unwrap_or("Uncategorized");
        let margin_paise = it.price_paise - it.cost_paise;
        let margin_bps = if it.price_paise > 0 {
            ((i128::from(margin_paise) * 10_000) / i128::from(it.price_paise)) as i64
        } else {
            0
        };
        let is_expired = !it.expiry_date.is_empty() && it.expiry_date.as_str() < today;
        let is_paused = it.paused_until_unix.is_some_and(|until| until > now);
        json!({
            "id": it.id,
            "outlet_id": it.outlet_id,
            "category_id": it.category_id,
            "category_name": cat_name,
            "sku": it.sku,
            "name": it.name,
            "hsn_sac": it.hsn_sac,
            "price_paise": it.price_paise,
            "cost_paise": it.cost_paise,
            "margin_paise": margin_paise,
            "margin_bps": margin_bps,
            "tax_bps": it.tax_bps,
            "station": it.station,
            "available": it.available,
            "description": it.description,
            "image_url": it.image_url,
            "is_veg": it.is_veg,
            "is_bar_type": it.is_bar_type,
            "spice_level": it.spice_level,
            "prep_time_minutes": it.prep_time_minutes,
            "calories": it.calories,
            "half_price_paise": it.half_price_paise,
            "sold_by_weight": it.sold_by_weight,
            "weight_price_per_kg_paise": it.weight_price_per_kg_paise,
            "is_combo": it.is_combo,
            "variants": it.variants,
            "recipe": it.recipe,
            "modifier_group_ids": it.modifier_group_ids,
            "allergens": it.allergens,
            "expiry_date": it.expiry_date,
            "available_from": it.available_from,
            "available_to": it.available_to,
            "paused_until_unix": it.paused_until_unix,
            "course_hint": it.course_hint,
            "sort_order": it.sort_order,
            "is_expired": is_expired,
            "is_paused": is_paused,
            "is_orderable_now": it.available && !is_expired && !is_paused,
            "updated_unix": it.updated_unix,
        })
    }

    fn mi_parse_variants(&self, v: &Value, item_name: &str) -> Result<Vec<MenuItemVariant>, &'static str> {
        let Some(arr) = v.as_array() else { return Ok(Vec::new()); };
        let mut out = Vec::with_capacity(arr.len());
        for entry in arr {
            let name = clean(entry.get("name").and_then(Value::as_str).unwrap_or(""), 64);
            if name.is_empty() {
                return Err("VARIANT_NAME_REQUIRED");
            }
            let price = entry.get("price_paise").and_then(Value::as_i64).unwrap_or(0);
            let cost = entry.get("cost_paise").and_then(Value::as_i64).unwrap_or(0);
            if price <= 0 || cost < 0 {
                return Err("VARIANT_PRICE_OR_COST_INVALID");
            }
            let id = entry
                .get("id")
                .and_then(Value::as_str)
                .map(|s| clean(s, 64))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("var-{}", new_uuid_v7()));
            let sku = entry
                .get("sku")
                .and_then(Value::as_str)
                .map(|s| clean(s, 48))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| auto_sku(&format!("{item_name}{name}")));
            out.push(MenuItemVariant { id, name, sku, price_paise: price, cost_paise: cost });
        }
        Ok(out)
    }

    fn mi_parse_recipe(&self, v: &Value) -> Result<Vec<MenuItemRecipeLine>, &'static str> {
        let Some(arr) = v.as_array() else { return Ok(Vec::new()); };
        let mut out = Vec::with_capacity(arr.len());
        for entry in arr {
            let ing_id = clean(entry.get("ingredient_id").and_then(Value::as_str).unwrap_or(""), 64);
            let qty = entry.get("qty_milli").and_then(Value::as_i64).unwrap_or(0);
            if ing_id.is_empty() || !self.tools.ingredients.contains_key(&ing_id) {
                return Err("UNKNOWN_RECIPE_INGREDIENT");
            }
            if qty <= 0 {
                return Err("RECIPE_QTY_MUST_BE_POSITIVE");
            }
            out.push(MenuItemRecipeLine { ingredient_id: ing_id, qty_milli: qty });
        }
        Ok(out)
    }

    fn mi_index(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let cat_id = query_param(req, "category_id");
        let station = query_param(req, "station");
        let search = query_param(req, "search").map(|s| s.to_ascii_lowercase());
        let veg_f = query_param(req, "is_veg").and_then(|v| match v {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        });
        let avail_f = query_param(req, "available").and_then(|v| match v {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        });
        let sort = query_param(req, "sort").unwrap_or("sort_order");
        let desc = query_param(req, "dir").is_some_and(|d| d.eq_ignore_ascii_case("desc"));
        let today = ist_today(now);

        let mut rows: Vec<&MenuItemRow> = self
            .tools
            .menu_items
            .values()
            .filter(|m| self.mi_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &m.outlet_id))
            .filter(|m| oid.map_or(true, |x| m.outlet_id == x))
            .filter(|m| cat_id.map_or(true, |x| m.category_id == x))
            .filter(|m| station.map_or(true, |x| m.station.eq_ignore_ascii_case(x)))
            .filter(|m| veg_f.map_or(true, |v| m.is_veg == v))
            .filter(|m| avail_f.map_or(true, |a| m.available == a))
            .filter(|m| {
                search.as_ref().map_or(true, |q| {
                    m.name.to_ascii_lowercase().contains(q)
                        || m.sku.to_ascii_lowercase().contains(q)
                        || m.description.to_ascii_lowercase().contains(q)
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            let ord = match sort {
                "name" => a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()),
                "price_paise" => a.price_paise.cmp(&b.price_paise),
                "updated_unix" => a.updated_unix.cmp(&b.updated_unix),
                _ => a.sort_order.cmp(&b.sort_order).then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())),
            };
            if desc { ord.reverse() } else { ord }
        });
        let cache_oid = oid.unwrap_or("out-main");
        let cache_ver = self.menu_cache.get(&menu_cache_key(cache_oid)).copied().unwrap_or(1);
        let mapped: Vec<Value> = rows.into_iter().map(|m| self.mi_to_json(m, &today, now)).collect();
        HttpResponse::json("200 OK", json!({ "count": mapped.len(), "menu_cache_version": cache_ver, "items": mapped }))
    }

    fn mi_branch_availability(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let branches: Vec<Value> = self
            .outlets
            .values()
            .filter(|o| self.mi_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &o.id))
            .map(|o| json!({ "id": o.id, "name": o.name }))
            .collect();
        let branch_ids: Vec<String> = branches.iter().filter_map(|b| b["id"].as_str().map(str::to_owned)).collect();

        let mut matrix: BTreeMap<String, (String, String, BTreeMap<String, Value>)> = BTreeMap::new();
        for it in self.tools.menu_items.values() {
            if !branch_ids.contains(&it.outlet_id) {
                continue;
            }
            let cat_name = self.tools.categories.get(&it.category_id).map(|c| c.name.clone()).unwrap_or_else(|| "Uncategorized".into());
            let key = format!("{}|{}", cat_name.to_ascii_lowercase(), it.name.to_ascii_lowercase());
            let entry = matrix.entry(key).or_insert_with(|| {
                let mut cells = BTreeMap::new();
                for bid in &branch_ids {
                    cells.insert(bid.clone(), Value::Null);
                }
                (cat_name, it.name.clone(), cells)
            });
            if entry.2.get(&it.outlet_id).is_some_and(Value::is_null) {
                entry.2.insert(
                    it.outlet_id.clone(),
                    json!({ "item_id": it.id, "available": it.available, "price_paise": it.price_paise }),
                );
            }
        }
        let rows: Vec<Value> = matrix
            .into_values()
            .map(|(category, name, cells)| json!({ "category": category, "name": name, "cells": cells }))
            .collect();
        HttpResponse::json("200 OK", json!({ "branches": branches, "rows": rows }))
    }

    fn mi_show(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(it) = self.tools.menu_items.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        if !self.mi_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &it.outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }
        HttpResponse::json("200 OK", json!({ "item": self.mi_to_json(it, &ist_today(now), now) }))
    }

    fn mi_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !self.outlets.contains_key(&outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        if !self.mi_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 120);
        if name.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ITEM_NAME_REQUIRED" }));
        }
        if self.tools.menu_items.values().any(|m| m.outlet_id == outlet_id && m.name.eq_ignore_ascii_case(&name)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ITEM_NAME_EXISTS" }));
        }
        let sku = v
            .get("sku")
            .and_then(Value::as_str)
            .map(|s| clean(s, 48))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| auto_sku(&name));
        if self.tools.menu_items.values().any(|m| m.outlet_id == outlet_id && m.sku.eq_ignore_ascii_case(&sku)) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ITEM_SKU_EXISTS" }));
        }
        let category_id = clean(v.get("category_id").and_then(Value::as_str).unwrap_or("cat-food"), 64);
        if category_id != "cat-uncategorized" {
            match self.tools.categories.get(&category_id) {
                Some(c) if c.outlet_id == outlet_id => {}
                _ => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_CATEGORY" })),
            }
        }
        let price_paise = v.get("price_paise").and_then(Value::as_i64).unwrap_or(0);
        let cost_paise = v.get("cost_paise").and_then(Value::as_i64).unwrap_or(0);
        let tax_bps = v.get("tax_bps").and_then(Value::as_i64).unwrap_or(500);
        if price_paise <= 0 || cost_paise < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PRICE_OR_COST" }));
        }
        if !(0..=2_800).contains(&tax_bps) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_BPS_OUT_OF_RANGE" }));
        }
        let half_price = v.get("half_price_paise").and_then(Value::as_i64);
        if let Some(hp) = half_price {
            if hp <= 0 || hp >= price_paise {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_HALF_PRICE" }));
            }
        }
        let sold_by_weight = v.get("sold_by_weight").and_then(Value::as_bool).unwrap_or(false);
        let weight_price = v.get("weight_price_per_kg_paise").and_then(Value::as_i64);
        let is_combo = v.get("is_combo").and_then(Value::as_bool).unwrap_or(false);
        if let Err(code) = check_weighted_invariants(sold_by_weight, weight_price, half_price, is_combo) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
        }
        let image_url = clean(v.get("image_url").and_then(Value::as_str).unwrap_or(""), 256);
        if !safe_img(&image_url) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNSAFE_IMAGE_URL" }));
        }
        let expiry_date = clean(v.get("expiry_date").and_then(Value::as_str).unwrap_or(""), 10);
        let available_from = clean(v.get("available_from").and_then(Value::as_str).unwrap_or(""), 5);
        let available_to = clean(v.get("available_to").and_then(Value::as_str).unwrap_or(""), 5);
        if !valid_iso_date(&expiry_date) || !valid_hhmm(&available_from) || !valid_hhmm(&available_to) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_OR_TIME" }));
        }
        let spice_level = clean(v.get("spice_level").and_then(Value::as_str).unwrap_or("NONE"), 12).to_ascii_uppercase();
        if !matches!(spice_level.as_str(), "NONE" | "MILD" | "MEDIUM" | "HOT") {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_SPICE_LEVEL" }));
        }
        let variants = match v.get("variants") {
            Some(vv) => match self.mi_parse_variants(vv, &name) {
                Ok(list) => list,
                Err(code) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
            },
            None => Vec::new(),
        };
        let recipe = match v.get("recipe") {
            Some(rv) => match self.mi_parse_recipe(rv) {
                Ok(list) => list,
                Err(code) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
            },
            None => Vec::new(),
        };
        let allergens = v
            .get("allergens")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|s| clean(s, 32).to_ascii_lowercase()).collect())
            .unwrap_or_default();
        let modifier_group_ids = v
            .get("modifier_group_ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|s| clean(s, 64)).collect())
            .unwrap_or_default();

        let id = format!("itm-{}", new_uuid_v7());
        let row = MenuItemRow {
            id: id.clone(),
            outlet_id: outlet_id.clone(),
            category_id,
            sku,
            name: name.clone(),
            hsn_sac: clean(v.get("hsn_sac").and_then(Value::as_str).unwrap_or("996331"), 16),
            price_paise,
            cost_paise,
            tax_bps,
            station: clean(v.get("station").and_then(Value::as_str).unwrap_or("hot"), 32),
            available: v.get("available").and_then(Value::as_bool).unwrap_or(true),
            description: clean(v.get("description").and_then(Value::as_str).unwrap_or(""), 300),
            image_url,
            is_veg: v.get("is_veg").and_then(Value::as_bool).unwrap_or(true),
            is_bar_type: v.get("is_bar_type").and_then(Value::as_bool).unwrap_or(false),
            spice_level,
            prep_time_minutes: v.get("prep_time_minutes").and_then(Value::as_u64).unwrap_or(0) as u16,
            calories: v.get("calories").and_then(Value::as_u64).unwrap_or(0) as u32,
            half_price_paise: half_price,
            sold_by_weight,
            weight_price_per_kg_paise: weight_price,
            is_combo,
            variants,
            recipe,
            modifier_group_ids,
            allergens,
            expiry_date,
            available_from,
            available_to,
            paused_until_unix: None,
            course_hint: clean(v.get("course_hint").and_then(Value::as_str).unwrap_or(""), 32),
            sort_order: v.get("sort_order").and_then(Value::as_i64).unwrap_or(0) as i32,
            updated_unix: now,
        };
        self.tools.menu_items.insert(id.clone(), row.clone());
        let cache_ver = self.mi_bump_cache(&outlet_id);
        self.log_audit(&sess.user_id, "catalog.item_create", &id, &outlet_id, now, &name);
        HttpResponse::json(
            "201 Created",
            json!({ "item": self.mi_to_json(&row, &ist_today(now), now), "menu_cache_version": cache_ver }),
        )
    }

    fn mi_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(existing) = self.tools.menu_items.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        if !self.mi_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &existing.outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }

        let mut u = existing.clone();
        if let Some(rn) = v.get("name").and_then(Value::as_str) {
            let name = clean(rn, 120);
            if name.len() < 2 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "ITEM_NAME_REQUIRED" })); }
            if self.tools.menu_items.values().any(|m| m.id != id && m.outlet_id == existing.outlet_id && m.name.eq_ignore_ascii_case(&name)) {
                return HttpResponse::json("409 Conflict", json!({ "error": "ITEM_NAME_EXISTS" }));
            }
            u.name = name;
        }
        if let Some(rs) = v.get("sku").and_then(Value::as_str) {
            let sku = clean(rs, 48);
            if self.tools.menu_items.values().any(|m| m.id != id && m.outlet_id == existing.outlet_id && m.sku.eq_ignore_ascii_case(&sku)) {
                return HttpResponse::json("409 Conflict", json!({ "error": "ITEM_SKU_EXISTS" }));
            }
            u.sku = sku;
        }
        if let Some(p) = v.get("price_paise").and_then(Value::as_i64) {
            if p <= 0 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PRICE_OR_COST" })); }
            u.price_paise = p;
        }
        if let Some(c) = v.get("cost_paise").and_then(Value::as_i64) {
            if c < 0 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PRICE_OR_COST" })); }
            u.cost_paise = c;
        }
        if let Some(t) = v.get("tax_bps").and_then(Value::as_i64) {
            if !(0..=2_800).contains(&t) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_BPS_OUT_OF_RANGE" })); }
            u.tax_bps = t;
        }
        if let Some(cid) = v.get("category_id").and_then(Value::as_str) {
            let clean_cid = clean(cid, 64);
            if clean_cid != "cat-uncategorized" && !self.tools.categories.get(&clean_cid).is_some_and(|c| c.outlet_id == existing.outlet_id) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_CATEGORY" }));
            }
            u.category_id = clean_cid;
        }
        if let Some(hp) = v.get("half_price_paise") {
            u.half_price_paise = if hp.is_null() { None } else { hp.as_i64() };
        }
        if let Some(sbw) = v.get("sold_by_weight").and_then(Value::as_bool) { u.sold_by_weight = sbw; }
        if let Some(wp) = v.get("weight_price_per_kg_paise") {
            u.weight_price_per_kg_paise = if wp.is_null() { None } else { wp.as_i64() };
        }
        if let Some(ic) = v.get("is_combo").and_then(Value::as_bool) { u.is_combo = ic; }
        if let Some(hp) = u.half_price_paise {
            if hp <= 0 || hp >= u.price_paise {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_HALF_PRICE" }));
            }
        }
        if let Err(code) = check_weighted_invariants(u.sold_by_weight, u.weight_price_per_kg_paise, u.half_price_paise, u.is_combo) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
        }
        if let Some(img) = v.get("image_url").and_then(Value::as_str) {
            let cimg = clean(img, 256);
            if !safe_img(&cimg) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNSAFE_IMAGE_URL" })); }
            u.image_url = cimg;
        }
        if let Some(d) = v.get("description").and_then(Value::as_str) { u.description = clean(d, 300); }
        if let Some(s) = v.get("station").and_then(Value::as_str) { u.station = clean(s, 32); }
        if let Some(h) = v.get("hsn_sac").and_then(Value::as_str) { u.hsn_sac = clean(h, 16); }
        if let Some(a) = v.get("available").and_then(Value::as_bool) { u.available = a; }
        if let Some(iv) = v.get("is_veg").and_then(Value::as_bool) { u.is_veg = iv; }
        if let Some(ib) = v.get("is_bar_type").and_then(Value::as_bool) { u.is_bar_type = ib; }
        if let Some(so) = v.get("sort_order").and_then(Value::as_i64) { u.sort_order = so as i32; }
        if let Some(exp) = v.get("expiry_date").and_then(Value::as_str) {
            let ce = clean(exp, 10);
            if !valid_iso_date(&ce) { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_OR_TIME" })); }
            u.expiry_date = ce;
        }
        if let Some(vv) = v.get("variants") {
            match self.mi_parse_variants(vv, &u.name) {
                Ok(list) => u.variants = list,
                Err(code) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
            }
        }
        if let Some(rv) = v.get("recipe") {
            match self.mi_parse_recipe(rv) {
                Ok(list) => u.recipe = list,
                Err(code) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
            }
        }
        // NOTE: `paused_until_unix` is intentionally preserved on generic item updates
        // so editing a cached item never accidentally unpauses an 86'd dish.
        u.paused_until_unix = existing.paused_until_unix;
        u.updated_unix = now;
        self.tools.menu_items.insert(id.to_owned(), u.clone());
        let cache_ver = self.mi_bump_cache(&u.outlet_id);
        self.log_audit(&sess.user_id, "catalog.item_update", id, &u.outlet_id, now, &u.name);
        HttpResponse::json(
            "200 OK",
            json!({ "item": self.mi_to_json(&u, &ist_today(now), now), "menu_cache_version": cache_ver }),
        )
    }

    fn mi_delete_variant(&mut self, req: &HttpRequest, id: &str, var_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Some(it) = self.tools.menu_items.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        let before = it.variants.len();
        it.variants.retain(|x| x.id != var_id);
        if it.variants.len() == before {
            return HttpResponse::json("404 Not Found", json!({ "error": "VARIANT_NOT_FOUND" }));
        }
        let oid = it.outlet_id.clone();
        it.updated_unix = now;
        let cache_ver = self.mi_bump_cache(&oid);
        self.log_audit(&sess.user_id, "catalog.item_variant_delete", id, &oid, now, var_id);
        HttpResponse::json("200 OK", json!({ "deleted_variant": var_id, "menu_cache_version": cache_ver }))
    }

    fn mi_reorder(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let mut updated = 0usize;
        if let Some(ids) = v.get("ordered_ids").and_then(Value::as_array) {
            for (idx, val) in ids.iter().enumerate() {
                if let Some(mid) = val.as_str() {
                    if let Some(it) = self.tools.menu_items.get_mut(mid) {
                        if it.outlet_id == oid {
                            it.sort_order = (idx + 1) as i32;
                            it.updated_unix = now;
                            updated += 1;
                        }
                    }
                }
            }
        }
        let cache_ver = self.mi_bump_cache(&oid);
        self.log_audit(&sess.user_id, "catalog.item_reorder", &oid, &oid, now, &format!("count={updated}"));
        HttpResponse::json("200 OK", json!({ "updated": updated, "menu_cache_version": cache_ver }))
    }

    fn mi_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Some(removed) = self.tools.menu_items.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        let cache_ver = self.mi_bump_cache(&removed.outlet_id);
        self.log_audit(&sess.user_id, "catalog.item_delete", id, &removed.outlet_id, now, &removed.name);
        HttpResponse::json("200 OK", json!({ "deleted": id, "menu_cache_version": cache_ver }))
    }

    fn mi_batch_delete(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let ids: Vec<String> = v
            .get("ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let mut deleted = Vec::new();
        let mut touched_outlets = Vec::new();
        for id in ids {
            if let Some(removed) = self.tools.menu_items.remove(&id) {
                self.log_audit(&sess.user_id, "catalog.item_delete", &id, &removed.outlet_id, now, &removed.name);
                if !touched_outlets.contains(&removed.outlet_id) {
                    touched_outlets.push(removed.outlet_id);
                }
                deleted.push(id);
            }
        }
        for oid in &touched_outlets {
            self.mi_bump_cache(oid);
        }
        HttpResponse::json("200 OK", json!({ "deleted": deleted }))
    }
}
