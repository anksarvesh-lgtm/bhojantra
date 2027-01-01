//! Full-CRUD Menu Catalog Backend: Categories, Items (auto-invalidates `menu:v3:`),
//! Modifiers, Tax Rules, Coupons (with live validator), and Pickup Points.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{CategoryRow, CouponRow, MenuItemRow, ModifierRow, PickupPointRow, TaxRuleRow};
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::rbac;
use serde_json::{json, Value};

impl ServerState {
    pub(crate) fn dispatch_catalog(&mut self, req: &HttpRequest, now: u64) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/catalog/categories") => self.cat_list_categories(req, now),
            ("POST", "/v1/catalog/categories") => self.cat_create_category(req, now),
            ("GET", "/v1/catalog/items") => self.cat_list_items(req, now),
            ("POST", "/v1/catalog/items") => self.cat_create_item(req, now),
            ("GET", "/v1/catalog/modifiers") => self.cat_list_modifiers(req, now),
            ("POST", "/v1/catalog/modifiers") => self.cat_create_modifier(req, now),
            ("GET", "/v1/catalog/taxes") => self.cat_list_taxes(req, now),
            ("POST", "/v1/catalog/taxes") => self.cat_create_tax(req, now),
            ("GET", "/v1/catalog/coupons") => self.cat_list_coupons(req, now),
            ("POST", "/v1/catalog/coupons") => self.cat_create_coupon(req, now),
            ("POST", "/v1/catalog/coupons/validate") => self.cat_validate_coupon(req, now),
            ("GET", "/v1/catalog/pickup-points") => self.cat_list_pickup(req, now),
            ("POST", "/v1/catalog/pickup-points") => self.cat_create_pickup(req, now),
            _ => {
                if let Some(id) = p.strip_prefix("/v1/catalog/categories/") {
                    if m == "DELETE" { return Some(self.cat_delete_category(req, id, now)); }
                } else if let Some(id) = p.strip_prefix("/v1/catalog/items/") {
                    if m == "PATCH" { return Some(self.cat_patch_item(req, id, now)); }
                    if m == "DELETE" { return Some(self.cat_delete_item(req, id, now)); }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn bump_menu_cache(&mut self, outlet_id: &str) {
        let k = menu_cache_key(outlet_id);
        let v = self.menu_cache.entry(k).or_insert(1);
        *v += 1;
    }

    fn cat_list_categories(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "categories": self.tools.categories.values().collect::<Vec<_>>() }))
    }

    fn cat_create_category(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let id = new_uuid_v7();
        let row = CategoryRow {
            id: id.clone(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            name: v.get("name").and_then(Value::as_str).unwrap_or("Category").to_owned(),
            sort_order: v.get("sort_order").and_then(Value::as_i64).unwrap_or(0) as i32,
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
            slug: String::new(),
            description: String::new(),
            icon: String::new(),
            image_url: String::new(),
            color_hex: String::new(),
            parent_id: None,
            course_hint: String::new(),
            updated_unix: now,
        };
        self.bump_menu_cache(&row.outlet_id);
        self.tools.categories.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "catalog.category_create", &id, &row.outlet_id, now, &row.name);
        HttpResponse::json("201 Created", json!({ "category": row }))
    }

    fn cat_delete_category(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Some(removed) = self.tools.categories.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CATEGORY_NOT_FOUND" }));
        };
        self.bump_menu_cache(&removed.outlet_id);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn cat_list_items(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "items": self.tools.menu_items.values().collect::<Vec<_>>() }))
    }

    fn cat_create_item(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let tax_bps = v.get("tax_bps").and_then(Value::as_i64).unwrap_or(500);
        if !(0..=2_800).contains(&tax_bps) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_BPS_OUT_OF_RANGE" }));
        }
        let id = new_uuid_v7();
        let row = MenuItemRow {
            id: id.clone(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            category_id: v.get("category_id").and_then(Value::as_str).unwrap_or("cat-food").to_owned(),
            sku: v.get("sku").and_then(Value::as_str).unwrap_or("ITEM").to_owned(),
            name: v.get("name").and_then(Value::as_str).unwrap_or("Menu Item").to_owned(),
            hsn_sac: v.get("hsn_sac").and_then(Value::as_str).unwrap_or("996331").to_owned(),
            price_paise: v.get("price_paise").and_then(Value::as_i64).unwrap_or(0),
            cost_paise: v.get("cost_paise").and_then(Value::as_i64).unwrap_or(0),
            tax_bps,
            station: v.get("station").and_then(Value::as_str).unwrap_or("hot").to_owned(),
            available: v.get("available").and_then(Value::as_bool).unwrap_or(true),
            updated_unix: now,
            ..MenuItemRow::default()
        };
        self.bump_menu_cache(&row.outlet_id);
        self.tools.menu_items.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "catalog.item_create", &id, &row.outlet_id, now, &row.name);
        HttpResponse::json("201 Created", json!({ "item": row }))
    }

    fn cat_patch_item(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(it) = self.tools.menu_items.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        if let Some(p) = v.get("price_paise").and_then(Value::as_i64) { it.price_paise = p.max(0); }
        if let Some(c) = v.get("cost_paise").and_then(Value::as_i64) { it.cost_paise = c.max(0); }
        if let Some(a) = v.get("available").and_then(Value::as_bool) { it.available = a; }
        if let Some(n) = v.get("name").and_then(Value::as_str) { it.name = n.to_owned(); }
        let snap = it.clone();
        self.bump_menu_cache(&snap.outlet_id);
        self.log_audit(&sess.user_id, "catalog.item_update", id, &snap.outlet_id, now, &snap.name);
        HttpResponse::json("200 OK", json!({ "item": snap }))
    }

    fn cat_delete_item(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Some(removed) = self.tools.menu_items.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        self.bump_menu_cache(&removed.outlet_id);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn cat_list_modifiers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "modifiers": self.tools.modifiers.values().collect::<Vec<_>>() }))
    }

    fn cat_create_modifier(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = ModifierRow {
            id: new_uuid_v7(),
            name: v.get("name").and_then(Value::as_str).unwrap_or("Extra").to_owned(),
            price_paise: v.get("price_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            active: true,
            updated_unix: now,
            ..ModifierRow::default()
        };
        self.tools.modifiers.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "modifier": row }))
    }

    fn cat_list_taxes(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "taxes": self.tools.tax_rules.values().collect::<Vec<_>>() }))
    }

    fn cat_create_tax(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let rate_bps = v.get("rate_bps").and_then(Value::as_i64).unwrap_or(500);
        if !(0..=2_800).contains(&rate_bps) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_BPS_OUT_OF_RANGE" }));
        }
        let row = TaxRuleRow {
            id: new_uuid_v7(),
            title: v.get("title").and_then(Value::as_str).unwrap_or("GST").to_owned(),
            rate_bps,
            inclusive: v.get("inclusive").and_then(Value::as_bool).unwrap_or(false),
            is_inter_state_igst: v.get("is_inter_state_igst").and_then(Value::as_bool).unwrap_or(false),
            updated_unix: now,
            ..TaxRuleRow::default()
        };
        self.tools.tax_rules.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "tax": row }))
    }

    fn cat_list_coupons(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "coupons": self.tools.coupons.values().collect::<Vec<_>>() }))
    }

    fn cat_create_coupon(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let code = v.get("code").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        if code.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "COUPON_CODE_REQUIRED" }));
        }
        let row = CouponRow {
            code: code.clone(),
            pct_bps: v.get("pct_bps").and_then(Value::as_i64).unwrap_or(1_000).clamp(0, 10_000),
            max_discount_paise: v.get("max_discount_paise").and_then(Value::as_i64).unwrap_or(50_000),
            min_order_paise: v.get("min_order_paise").and_then(Value::as_i64).unwrap_or(0),
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
            updated_unix: now,
            ..CouponRow::default()
        };
        self.tools.coupons.insert(code, row.clone());
        HttpResponse::json("201 Created", json!({ "coupon": row }))
    }

    fn cat_validate_coupon(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let code = v.get("code").and_then(Value::as_str).unwrap_or("").trim().to_ascii_uppercase();
        let order_paise = v.get("order_paise").and_then(Value::as_i64).unwrap_or(0);
        let Some(c) = self.tools.coupons.get(&code).filter(|x| x.active) else {
            return HttpResponse::json("404 Not Found", json!({ "valid": false, "error": "COUPON_INVALID" }));
        };
        if order_paise < c.min_order_paise {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "valid": false, "error": "MIN_ORDER_NOT_MET" }));
        }
        let raw_disc = ((i128::from(order_paise) * i128::from(c.pct_bps)) / 10_000) as i64;
        let discount_paise = raw_disc.min(c.max_discount_paise).min(order_paise);
        HttpResponse::json("200 OK", json!({ "valid": true, "code": code, "discount_paise": discount_paise }))
    }

    fn cat_list_pickup(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        HttpResponse::json("200 OK", json!({ "pickup_points": self.tools.pickup_points.values().collect::<Vec<_>>() }))
    }

    fn cat_create_pickup(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PERMISSION_DENIED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let row = PickupPointRow {
            id: new_uuid_v7(),
            outlet_id: v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned(),
            name: v.get("name").and_then(Value::as_str).unwrap_or("Counter").to_owned(),
            address: v.get("address").and_then(Value::as_str).unwrap_or("").to_owned(),
            phone: v.get("phone").and_then(Value::as_str).unwrap_or("").to_owned(),
            active: true,
            updated_unix: now,
            ..PickupPointRow::default()
        };
        self.tools.pickup_points.insert(row.id.clone(), row.clone());
        HttpResponse::json("201 Created", json!({ "pickup_point": row }))
    }
}
