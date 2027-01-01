//! Modifiers (Add-ons), Modifier Groups (Choice Rules), Item Attachment & Bulk Price Changes.
//! - Modifiers with cost, margin, category link, kitchen note, allergen tags & ingredient recipes
//! - Modifier groups enforcing `max_select >= effective_min` (impossible choice shapes rejected `422`)
//! - Live selection validator computing exact integer add-on paise
//! - Safe delete (soft-hides when referenced by groups/allergens; zero broken order history)
//! - Pure-integer bulk percentage price change with `preview: true` dry-run & audit trail
//! - Atomic persistence for groups at `BHOJANTRA_DATA_DIR/bhojantra_modifier_groups.json`
//!
//! Routes:
//! - `GET/POST       /v1/catalog/modifiers`
//! - `POST           /v1/catalog/modifiers/batch-delete`
//! - `GET/PUT/PATCH/DELETE /v1/catalog/modifiers/{id}`
//! - `GET/POST       /v1/catalog/modifier-groups`
//! - `POST           /v1/catalog/modifier-groups/validate-selection`
//! - `GET/PUT/PATCH/DELETE /v1/catalog/modifier-groups/{id}`
//! - `POST           /v1/catalog/items/{id}/modifier-groups`
//! - `POST           /v1/catalog/items/bulk-price-change`

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, MenuItemRecipeLine, ModifierRow};
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::rbac;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModifierGroupRow {
    pub id: String,
    pub outlet_id: String,
    pub name: String,
    pub is_required: bool,
    pub min_select: u32,
    pub max_select: u32,
    pub modifier_ids: Vec<String>,
    pub sort_order: i32,
    pub active: bool,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModifierGroupState {
    pub groups: BTreeMap<String, ModifierGroupRow>,
}

impl ModifierGroupState {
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

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn assert_group_shape(is_required: bool, min_select: u32, max_select: u32) -> Result<u32, &'static str> {
    let eff_min = if is_required { min_select.max(1) } else { min_select };
    if max_select < eff_min {
        return Err("MAX_SELECT_BELOW_MIN_SELECT");
    }
    Ok(eff_min)
}

fn apply_bps_price(paise: i64, percent_bps: i64, round_whole_inr: bool) -> i64 {
    let next = ((i128::from(paise) * (10_000 + i128::from(percent_bps))) / 10_000).max(0) as i64;
    if round_whole_inr {
        ((next + 50) / 100) * 100
    } else {
        next
    }
}

impl ServerState {
    pub(crate) fn dispatch_modifiers(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/catalog/modifiers") => self.mod_index(req, now),
            ("POST", "/v1/catalog/modifiers") => self.mod_create(req, now),
            ("POST", "/v1/catalog/modifiers/batch-delete") => self.mod_batch_delete(req, now),
            ("GET", "/v1/catalog/modifier-groups") => self.mg_index(req, now),
            ("POST", "/v1/catalog/modifier-groups") => self.mg_create(req, now),
            ("POST", "/v1/catalog/modifier-groups/validate-selection") => self.mg_validate_selection(req, now),
            ("POST", "/v1/catalog/items/bulk-price-change") => self.mi_bulk_price_change(req, now),
            _ => {
                if let Some(id) = p.strip_prefix("/v1/catalog/modifiers/") {
                    if !id.is_empty() && !id.contains('/') {
                        return match m {
                            "GET" => Some(self.mod_show(req, id, now)),
                            "PUT" | "PATCH" => Some(self.mod_update(req, id, now)),
                            "DELETE" => Some(self.mod_delete(req, id, now)),
                            _ => None,
                        };
                    }
                }
                if let Some(id) = p.strip_prefix("/v1/catalog/modifier-groups/") {
                    if !id.is_empty() && !id.contains('/') {
                        return match m {
                            "GET" => Some(self.mg_show(req, id, now)),
                            "PUT" | "PATCH" => Some(self.mg_update(req, id, now)),
                            "DELETE" => Some(self.mg_delete(req, id, now)),
                            _ => None,
                        };
                    }
                }
                if let Some(rest) = p.strip_prefix("/v1/catalog/items/") {
                    if let Some(item_id) = rest.strip_suffix("/modifier-groups") {
                        if m == "POST" && !item_id.is_empty() {
                            return Some(self.mi_attach_groups(req, item_id, now));
                        }
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn mod_bump_cache(&mut self, outlet_id: &str) -> u64 {
        let k = menu_cache_key(outlet_id);
        let v = self.menu_cache.entry(k).or_insert(1);
        *v += 1;
        *v
    }

    fn mod_parse_ingredients(&self, v: &Value) -> Result<Vec<MenuItemRecipeLine>, &'static str> {
        let Some(arr) = v.as_array() else { return Ok(Vec::new()); };
        let mut out = Vec::with_capacity(arr.len());
        for entry in arr {
            let iid = clean(entry.get("ingredient_id").and_then(Value::as_str).unwrap_or(""), 64);
            let qty = entry.get("qty_milli").and_then(Value::as_i64).unwrap_or(0);
            if iid.is_empty() || !self.tools.ingredients.contains_key(&iid) {
                return Err("UNKNOWN_MODIFIER_INGREDIENT");
            }
            if qty <= 0 {
                return Err("INGREDIENT_QTY_MUST_BE_POSITIVE");
            }
            out.push(MenuItemRecipeLine { ingredient_id: iid, qty_milli: qty });
        }
        Ok(out)
    }

    fn mod_to_json(&self, m: &ModifierRow) -> Value {
        let oid = if m.outlet_id.is_empty() { "out-main" } else { m.outlet_id.as_str() };
        json!({
            "id": m.id,
            "outlet_id": oid,
            "name": m.name,
            "price_paise": m.price_paise,
            "cost_paise": m.cost_paise,
            "margin_paise": m.price_paise - m.cost_paise,
            "category_id": m.category_id,
            "group_id": m.group_id,
            "kitchen_note": m.kitchen_note,
            "is_default": m.is_default,
            "sort_order": m.sort_order,
            "ingredients": m.ingredients,
            "allergens": m.allergens,
            "active": m.active,
            "updated_unix": m.updated_unix,
        })
    }

    fn mod_index(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let gid = query_param(req, "group_id");
        let cid = query_param(req, "category_id");
        let search = query_param(req, "search").map(|s| s.to_ascii_lowercase());
        let active_f = query_param(req, "active").and_then(|v| match v {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        });
        let mut list: Vec<&ModifierRow> = self
            .tools
            .modifiers
            .values()
            .filter(|m| oid.map_or(true, |x| if m.outlet_id.is_empty() { "out-main" } else { &m.outlet_id } == x))
            .filter(|m| gid.map_or(true, |x| m.group_id.as_deref() == Some(x)))
            .filter(|m| cid.map_or(true, |x| m.category_id.as_deref() == Some(x)))
            .filter(|m| active_f.map_or(true, |a| m.active == a))
            .filter(|m| search.as_ref().map_or(true, |q| m.name.to_ascii_lowercase().contains(q)))
            .collect();
        list.sort_by(|a, b| a.sort_order.cmp(&b.sort_order).then_with(|| a.name.cmp(&b.name)));
        let mapped: Vec<Value> = list.into_iter().map(|m| self.mod_to_json(m)).collect();
        HttpResponse::json("200 OK", json!({ "count": mapped.len(), "modifiers": mapped }))
    }

    fn mod_show(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(m) = self.tools.modifiers.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "MODIFIER_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "modifier": self.mod_to_json(m) }))
    }

    fn mod_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let name = clean(v.get("name").or_else(|| v.get("title")).and_then(Value::as_str).unwrap_or(""), 80);
        if name.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "MODIFIER_NAME_REQUIRED" }));
        }
        if self.tools.modifiers.values().any(|m| {
            (if m.outlet_id.is_empty() { "out-main" } else { &m.outlet_id }) == outlet_id
                && m.active
                && m.name.eq_ignore_ascii_case(&name)
        }) {
            return HttpResponse::json("409 Conflict", json!({ "error": "MODIFIER_NAME_EXISTS" }));
        }
        let price_paise = v.get("price_paise").and_then(Value::as_i64).unwrap_or(0);
        let cost_paise = v.get("cost_paise").and_then(Value::as_i64).unwrap_or(0);
        if price_paise < 0 || cost_paise < 0 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PRICE_OR_COST" }));
        }
        let category_id = v.get("category_id").and_then(Value::as_str).map(|s| clean(s, 64)).filter(|s| !s.is_empty());
        if let Some(ref cid) = category_id {
            if !self.tools.categories.contains_key(cid) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_CATEGORY" }));
            }
        }
        let group_id = v.get("group_id").and_then(Value::as_str).map(|s| clean(s, 64)).filter(|s| !s.is_empty());
        if let Some(ref gid) = group_id {
            if !self.modifier_groups.groups.contains_key(gid) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MODIFIER_GROUP" }));
            }
        }
        let ingredients = match v.get("ingredients") {
            Some(iv) => match self.mod_parse_ingredients(iv) {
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
        let id = format!("mod-{}", new_uuid_v7());
        let row = ModifierRow {
            id: id.clone(),
            name: name.clone(),
            price_paise,
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
            outlet_id: outlet_id.clone(),
            category_id,
            group_id: group_id.clone(),
            cost_paise,
            kitchen_note: clean(v.get("kitchen_note").and_then(Value::as_str).unwrap_or(""), 120),
            is_default: v.get("is_default").and_then(Value::as_bool).unwrap_or(false),
            sort_order: v.get("sort_order").and_then(Value::as_i64).unwrap_or(0) as i32,
            ingredients,
            allergens,
            updated_unix: now,
        };
        self.tools.modifiers.insert(id.clone(), row.clone());
        if let Some(ref gid) = group_id {
            if let Some(g) = self.modifier_groups.groups.get_mut(gid) {
                if !g.modifier_ids.contains(&id) {
                    g.modifier_ids.push(id.clone());
                }
            }
        }
        let cv = self.mod_bump_cache(&outlet_id);
        self.log_audit(&sess.user_id, "catalog.modifier_create", &id, &outlet_id, now, &name);
        HttpResponse::json("201 Created", json!({ "modifier": self.mod_to_json(&row), "menu_cache_version": cv }))
    }

    fn mod_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(mut u) = self.tools.modifiers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "MODIFIER_NOT_FOUND" }));
        };
        if let Some(rn) = v.get("name").or_else(|| v.get("title")).and_then(Value::as_str) {
            let name = clean(rn, 80);
            if name.len() < 2 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "MODIFIER_NAME_REQUIRED" })); }
            u.name = name;
        }
        if let Some(p) = v.get("price_paise").and_then(Value::as_i64) {
            if p < 0 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PRICE_OR_COST" })); }
            u.price_paise = p;
        }
        if let Some(c) = v.get("cost_paise").and_then(Value::as_i64) {
            if c < 0 { return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PRICE_OR_COST" })); }
            u.cost_paise = c;
        }
        if let Some(kn) = v.get("kitchen_note").and_then(Value::as_str) { u.kitchen_note = clean(kn, 120); }
        if let Some(d) = v.get("is_default").and_then(Value::as_bool) { u.is_default = d; }
        if let Some(a) = v.get("active").and_then(Value::as_bool) { u.active = a; }
        if let Some(iv) = v.get("ingredients") {
            match self.mod_parse_ingredients(iv) {
                Ok(list) => u.ingredients = list,
                Err(code) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code })),
            }
        }
        u.updated_unix = now;
        let oid = if u.outlet_id.is_empty() { "out-main".to_owned() } else { u.outlet_id.clone() };
        self.tools.modifiers.insert(id.to_owned(), u.clone());
        let cv = self.mod_bump_cache(&oid);
        self.log_audit(&sess.user_id, "catalog.modifier_update", id, &oid, now, &u.name);
        HttpResponse::json("200 OK", json!({ "modifier": self.mod_to_json(&u), "menu_cache_version": cv }))
    }

    fn mod_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Some(existing) = self.tools.modifiers.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "MODIFIER_NOT_FOUND" }));
        };
        let oid = if existing.outlet_id.is_empty() { "out-main".to_owned() } else { existing.outlet_id.clone() };
        let referenced = self.modifier_groups.groups.values().any(|g| g.modifier_ids.iter().any(|x| x == id))
            || !existing.allergens.is_empty();
        if referenced {
            if let Some(m) = self.tools.modifiers.get_mut(id) {
                m.active = false;
                m.is_default = false;
                m.updated_unix = now;
            }
            self.mod_bump_cache(&oid);
            self.log_audit(&sess.user_id, "catalog.modifier_hide", id, &oid, now, "soft_hidden_referenced");
            return HttpResponse::json("200 OK", json!({ "id": id, "mode": "soft_hidden" }));
        }
        self.tools.modifiers.remove(id);
        self.mod_bump_cache(&oid);
        self.log_audit(&sess.user_id, "catalog.modifier_delete", id, &oid, now, &existing.name);
        HttpResponse::json("200 OK", json!({ "deleted": id, "mode": "hard_deleted" }))
    }

    fn mod_batch_delete(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let ids: Vec<String> = v.get("ids").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        let (mut deleted, mut hidden) = (Vec::new(), Vec::new());
        for id in ids {
            let Some(ex) = self.tools.modifiers.get(&id).cloned() else { continue; };
            let referenced = self.modifier_groups.groups.values().any(|g| g.modifier_ids.iter().any(|x| x == &id))
                || !ex.allergens.is_empty();
            if referenced {
                if let Some(m) = self.tools.modifiers.get_mut(&id) {
                    m.active = false;
                    m.is_default = false;
                }
                hidden.push(id);
            } else {
                self.tools.modifiers.remove(&id);
                deleted.push(id);
            }
        }
        self.mod_bump_cache("out-main");
        HttpResponse::json("200 OK", json!({ "deleted": deleted, "soft_hidden": hidden }))
    }

    fn mg_to_json(&self, g: &ModifierGroupRow) -> Value {
        let options: Vec<Value> = g.modifier_ids.iter()
            .filter_map(|mid| self.tools.modifiers.get(mid))
            .filter(|m| m.active)
            .map(|m| self.mod_to_json(m))
            .collect();
        let linked_item_count = self.tools.menu_items.values()
            .filter(|it| it.modifier_group_ids.iter().any(|x| x == &g.id))
            .count();
        json!({
            "id": g.id,
            "outlet_id": g.outlet_id,
            "name": g.name,
            "is_required": g.is_required,
            "min_select": g.min_select,
            "max_select": g.max_select,
            "active": g.active,
            "sort_order": g.sort_order,
            "linked_item_count": linked_item_count,
            "options": options,
            "updated_unix": g.updated_unix,
        })
    }

    fn mg_index(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let list: Vec<Value> = self.modifier_groups.groups.values()
            .filter(|g| oid.map_or(true, |x| g.outlet_id == x))
            .map(|g| self.mg_to_json(g))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "groups": list }))
    }

    fn mg_show(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(g) = self.modifier_groups.groups.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "MODIFIER_GROUP_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "group": self.mg_to_json(g) }))
    }

    fn mg_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let name = clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 80);
        if name.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "GROUP_NAME_REQUIRED" }));
        }
        let is_required = v.get("is_required").and_then(Value::as_bool).unwrap_or(false);
        let min_select = v.get("min_select").and_then(Value::as_u64).unwrap_or(0) as u32;
        let max_select = v.get("max_select").and_then(Value::as_u64).unwrap_or(1) as u32;
        if let Err(code) = assert_group_shape(is_required, min_select, max_select) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
        }
        let mod_ids: Vec<String> = v.get("modifier_ids").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        if mod_ids.iter().any(|mid| !self.tools.modifiers.contains_key(mid)) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNKNOWN_MODIFIER_IN_GROUP" }));
        }
        let id = format!("mg-{}", new_uuid_v7());
        let row = ModifierGroupRow {
            id: id.clone(),
            outlet_id: outlet_id.clone(),
            name: name.clone(),
            is_required,
            min_select,
            max_select,
            modifier_ids: mod_ids,
            sort_order: v.get("sort_order").and_then(Value::as_i64).unwrap_or(0) as i32,
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
            updated_unix: now,
        };
        self.modifier_groups.groups.insert(id.clone(), row.clone());
        self.mod_bump_cache(&outlet_id);
        self.log_audit(&sess.user_id, "catalog.modifier_group_create", &id, &outlet_id, now, &name);
        HttpResponse::json("201 Created", json!({ "group": self.mg_to_json(&row) }))
    }

    fn mg_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(mut g) = self.modifier_groups.groups.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "MODIFIER_GROUP_NOT_FOUND" }));
        };
        if let Some(n) = v.get("name").and_then(Value::as_str) { g.name = clean(n, 80); }
        if let Some(r) = v.get("is_required").and_then(Value::as_bool) { g.is_required = r; }
        if let Some(mn) = v.get("min_select").and_then(Value::as_u64) { g.min_select = mn as u32; }
        if let Some(mx) = v.get("max_select").and_then(Value::as_u64) { g.max_select = mx as u32; }
        if let Err(code) = assert_group_shape(g.is_required, g.min_select, g.max_select) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
        }
        if let Some(ids) = v.get("modifier_ids").and_then(Value::as_array) {
            let parsed: Vec<String> = ids.iter().filter_map(Value::as_str).map(str::to_owned).collect();
            if parsed.iter().any(|mid| !self.tools.modifiers.contains_key(mid)) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNKNOWN_MODIFIER_IN_GROUP" }));
            }
            g.modifier_ids = parsed;
        }
        if let Some(a) = v.get("active").and_then(Value::as_bool) { g.active = a; }
        g.updated_unix = now;
        let oid = g.outlet_id.clone();
        self.modifier_groups.groups.insert(id.to_owned(), g.clone());
        self.mod_bump_cache(&oid);
        self.log_audit(&sess.user_id, "catalog.modifier_group_update", id, &oid, now, &g.name);
        HttpResponse::json("200 OK", json!({ "group": self.mg_to_json(&g) }))
    }

    fn mg_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Some(g) = self.modifier_groups.groups.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "MODIFIER_GROUP_NOT_FOUND" }));
        };
        let in_use = self.tools.menu_items.values().any(|it| it.modifier_group_ids.iter().any(|x| x == id));
        let detach = query_param(req, "detach").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        if in_use && !detach {
            return HttpResponse::json("409 Conflict", json!({ "error": "GROUP_IN_USE" }));
        }
        if detach {
            for it in self.tools.menu_items.values_mut() {
                it.modifier_group_ids.retain(|x| x != id);
            }
        }
        self.modifier_groups.groups.remove(id);
        self.mod_bump_cache(&g.outlet_id);
        self.log_audit(&sess.user_id, "catalog.modifier_group_delete", id, &g.outlet_id, now, &g.name);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn mg_validate_selection(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let gid = v.get("group_id").and_then(Value::as_str).unwrap_or("");
        let Some(g) = self.modifier_groups.groups.get(gid) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "MODIFIER_GROUP_NOT_FOUND" }));
        };
        let chosen: Vec<&str> = v.get("modifier_ids").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let unique: HashSet<&str> = chosen.iter().copied().collect();
        let eff_min = if g.is_required { g.min_select.max(1) } else { g.min_select };
        if (unique.len() as u32) < eff_min {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "valid": false, "error": "MIN_SELECT_NOT_MET", "min_select": eff_min }));
        }
        if (unique.len() as u32) > g.max_select {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "valid": false, "error": "MAX_SELECT_EXCEEDED", "max_select": g.max_select }));
        }
        let mut addon_paise = 0i64;
        for cid in &unique {
            if !g.modifier_ids.iter().any(|m| m == cid) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "valid": false, "error": "MODIFIER_NOT_IN_GROUP" }));
            }
            match self.tools.modifiers.get(*cid) {
                Some(m) if m.active => addon_paise += m.price_paise,
                _ => return HttpResponse::json("422 Unprocessable Entity", json!({ "valid": false, "error": "MODIFIER_INACTIVE" })),
            }
        }
        HttpResponse::json("200 OK", json!({ "valid": true, "selected_count": unique.len(), "addon_total_paise": addon_paise }))
    }

    fn mi_attach_groups(&mut self, req: &HttpRequest, item_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(it_oid) = self.tools.menu_items.get(item_id).map(|m| m.outlet_id.clone()) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        let gids: Vec<String> = v.get("modifier_group_ids").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        if gids.iter().any(|gid| !self.modifier_groups.groups.get(gid).is_some_and(|g| g.outlet_id == it_oid)) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_MODIFIER_GROUP_FOR_OUTLET" }));
        }
        if let Some(it) = self.tools.menu_items.get_mut(item_id) {
            it.modifier_group_ids = gids.clone();
            it.updated_unix = now;
        }
        let cv = self.mod_bump_cache(&it_oid);
        self.log_audit(&sess.user_id, "catalog.item_attach_groups", item_id, &it_oid, now, &format!("groups={}", gids.len()));
        HttpResponse::json("200 OK", json!({ "item_id": item_id, "modifier_group_ids": gids, "menu_cache_version": cv }))
    }

    fn mi_bulk_price_change(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let category_id = v.get("category_id").and_then(Value::as_str).map(|s| clean(s, 64)).filter(|s| !s.is_empty());
        let percent_bps = v.get("percent_bps").and_then(Value::as_i64).unwrap_or(0);
        if !(-9_000..=50_000).contains(&percent_bps) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "PERCENT_BPS_OUT_OF_RANGE" }));
        }
        let round_whole = v.get("round_to_whole_inr").and_then(Value::as_bool).unwrap_or(true);
        let preview = v.get("preview").and_then(Value::as_bool).unwrap_or(true);

        let mut changes = Vec::new();
        for it in self.tools.menu_items.values_mut() {
            if it.outlet_id != outlet_id { continue; }
            if category_id.as_deref().is_some_and(|cid| it.category_id != cid) { continue; }
            let after = apply_bps_price(it.price_paise, percent_bps, round_whole);
            let half_after = it.half_price_paise.map(|hp| apply_bps_price(hp, percent_bps, round_whole));
            if after != it.price_paise || half_after != it.half_price_paise {
                changes.push(json!({
                    "id": it.id, "name": it.name,
                    "before_paise": it.price_paise, "after_paise": after,
                    "half_before_paise": it.half_price_paise, "half_after_paise": half_after,
                }));
                if !preview {
                    it.price_paise = after;
                    it.half_price_paise = half_after;
                    for var in &mut it.variants {
                        var.price_paise = apply_bps_price(var.price_paise, percent_bps, round_whole);
                    }
                    it.updated_unix = now;
                }
            }
        }
        let cv = if !preview && !changes.is_empty() {
            let c = self.mod_bump_cache(&outlet_id);
            self.log_audit(&sess.user_id, "catalog.bulk_price_change", &outlet_id, &outlet_id, now, &format!("bps={percent_bps};count={}", changes.len()));
            c
        } else {
            self.menu_cache.get(&menu_cache_key(&outlet_id)).copied().unwrap_or(1)
        };
        HttpResponse::json(
            "200 OK",
            json!({ "preview": preview, "changed_count": changes.len(), "changes": changes, "menu_cache_version": cv }),
        )
    }
}
