//! Upgraded Menu Categories Backend (outlet-scoped uniqueness, slug generation,
//! cycle-free parent hierarchy, course hint, icon/color/safe image URL validation,
//! linked item counts, search/filter/sort, atomic reorder, safe delete modes
//! `restrict|unlink|cascade`, batch delete, `menu:v3:` cache bump & audit trail).
//!
//! Routes:
//! - `GET    /v1/catalog/categories`
//! - `GET    /v1/catalog/categories/list`
//! - `POST   /v1/catalog/categories`
//! - `POST   /v1/catalog/categories/reorder`
//! - `POST   /v1/catalog/categories/batch-delete` (and `DELETE /v1/catalog/categories/batch`)
//! - `GET    /v1/catalog/categories/{id}`
//! - `PUT    /v1/catalog/categories/{id}` (and `PATCH`)
//! - `DELETE /v1/catalog/categories/{id}?mode=restrict|unlink|cascade`

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, CategoryRow};
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::rbac;
use serde_json::{json, Value};

fn sanitize_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn make_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() { "category".to_owned() } else { out }
}

fn is_safe_image_url(url: &str) -> bool {
    url.is_empty()
        || url.starts_with("https://")
        || (url.starts_with('/') && !url.starts_with("//") && !url.contains(".."))
}

fn is_valid_hex_color(s: &str) -> bool {
    s.is_empty()
        || (s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit()))
}

impl ServerState {
    pub(crate) fn dispatch_menu_categories(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/catalog/categories") => self.mc_index(req, now),
            ("GET", "/v1/catalog/categories/list") => self.mc_select_list(req, now),
            ("POST", "/v1/catalog/categories") => self.mc_create(req, now),
            ("POST", "/v1/catalog/categories/reorder") => self.mc_reorder(req, now),
            ("POST", "/v1/catalog/categories/batch-delete")
            | ("DELETE", "/v1/catalog/categories/batch") => self.mc_batch_delete(req, now),
            _ => {
                if let Some(id) = p.strip_prefix("/v1/catalog/categories/") {
                    if !id.is_empty() && !id.contains('/') {
                        return match m {
                            "GET" => Some(self.mc_show(req, id, now)),
                            "PUT" | "PATCH" => Some(self.mc_update(req, id, now)),
                            "DELETE" => Some(self.mc_delete(req, id, now)),
                            _ => None,
                        };
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    fn mc_bump_cache(&mut self, outlet_id: &str) -> u64 {
        let k = menu_cache_key(outlet_id);
        let v = self.menu_cache.entry(k).or_insert(1);
        *v += 1;
        *v
    }

    fn mc_outlet_ok(&self, role_global: bool, assigned: &[String], outlet_id: &str) -> bool {
        role_global || assigned.iter().any(|o| o == outlet_id)
    }

    fn mc_linked_item_count(&self, category_id: &str) -> usize {
        self.tools
            .menu_items
            .values()
            .filter(|m| m.category_id == category_id)
            .count()
    }

    fn mc_child_count(&self, category_id: &str) -> usize {
        self.tools
            .categories
            .values()
            .filter(|c| c.parent_id.as_deref() == Some(category_id))
            .count()
    }

    fn mc_to_json(&self, c: &CategoryRow) -> Value {
        let slug = if c.slug.is_empty() { make_slug(&c.name) } else { c.slug.clone() };
        json!({
            "id": c.id,
            "outlet_id": c.outlet_id,
            "name": c.name,
            "slug": slug,
            "description": c.description,
            "icon": c.icon,
            "image_url": c.image_url,
            "color_hex": c.color_hex,
            "parent_id": c.parent_id,
            "course_hint": c.course_hint,
            "sort_order": c.sort_order,
            "active": c.active,
            "linked_item_count": self.mc_linked_item_count(&c.id),
            "child_count": self.mc_child_count(&c.id),
            "updated_unix": c.updated_unix,
        })
    }

    fn mc_would_cycle(&self, category_id: &str, candidate_parent: &str) -> bool {
        if category_id == candidate_parent {
            return true;
        }
        let mut cursor = Some(candidate_parent);
        let mut hops = 0usize;
        while let Some(cur) = cursor {
            if cur == category_id {
                return true;
            }
            hops += 1;
            if hops > 64 {
                return true;
            }
            cursor = self.tools.categories.get(cur).and_then(|c| c.parent_id.as_deref());
        }
        false
    }

    fn mc_unique_slug(&self, outlet_id: &str, base: &str, ignore_id: Option<&str>) -> String {
        let mut candidate = base.to_owned();
        let mut n = 2usize;
        while self.tools.categories.values().any(|c| {
            c.outlet_id == outlet_id
                && ignore_id.map_or(true, |ig| c.id != ig)
                && (if c.slug.is_empty() { make_slug(&c.name) } else { c.slug.clone() }) == candidate
        }) {
            candidate = format!("{base}-{n}");
            n += 1;
        }
        candidate
    }

    fn mc_index(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let search = query_param(req, "search").map(|s| s.to_ascii_lowercase());
        let active_filter = query_param(req, "active").and_then(|v| match v {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        });
        let sort = query_param(req, "sort").unwrap_or("sort_order");
        let desc = query_param(req, "dir").is_some_and(|d| d.eq_ignore_ascii_case("desc"));

        let mut rows: Vec<&CategoryRow> = self
            .tools
            .categories
            .values()
            .filter(|c| self.mc_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &c.outlet_id))
            .filter(|c| oid.map_or(true, |x| c.outlet_id == x))
            .filter(|c| active_filter.map_or(true, |a| c.active == a))
            .filter(|c| {
                search.as_ref().map_or(true, |q| {
                    c.name.to_ascii_lowercase().contains(q)
                        || c.description.to_ascii_lowercase().contains(q)
                        || c.slug.to_ascii_lowercase().contains(q)
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            let ord = match sort {
                "name" => a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()),
                "updated_unix" => a.updated_unix.cmp(&b.updated_unix),
                _ => a.sort_order.cmp(&b.sort_order).then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())),
            };
            if desc { ord.reverse() } else { ord }
        });

        let cache_oid = oid.unwrap_or("out-main");
        let cache_ver = self.menu_cache.get(&menu_cache_key(cache_oid)).copied().unwrap_or(1);
        let mapped: Vec<Value> = rows.into_iter().map(|c| self.mc_to_json(c)).collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "count": mapped.len(),
                "menu_cache_version": cache_ver,
                "categories": mapped,
            }),
        )
    }

    fn mc_select_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let oid = query_param(req, "outlet_id");
        let mut rows: Vec<&CategoryRow> = self
            .tools
            .categories
            .values()
            .filter(|c| c.active)
            .filter(|c| self.mc_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &c.outlet_id))
            .filter(|c| oid.map_or(true, |x| c.outlet_id == x))
            .collect();
        rows.sort_by(|a, b| a.sort_order.cmp(&b.sort_order).then_with(|| a.name.cmp(&b.name)));
        let list: Vec<Value> = rows
            .into_iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "outlet_id": c.outlet_id,
                    "name": c.name,
                    "slug": if c.slug.is_empty() { make_slug(&c.name) } else { c.slug.clone() },
                    "parent_id": c.parent_id,
                    "linked_item_count": self.mc_linked_item_count(&c.id),
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "categories": list }))
    }

    fn mc_show(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(cat) = self.tools.categories.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CATEGORY_NOT_FOUND" }));
        };
        if !self.mc_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &cat.outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }
        let children: Vec<Value> = self
            .tools
            .categories
            .values()
            .filter(|c| c.parent_id.as_deref() == Some(id))
            .map(|c| self.mc_to_json(c))
            .collect();
        let mut obj = self.mc_to_json(cat);
        if let Some(m) = obj.as_object_mut() {
            m.insert("children".to_owned(), Value::Array(children));
        }
        HttpResponse::json("200 OK", json!({ "category": obj }))
    }

    fn mc_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let outlet_id = sanitize_text(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !self.outlets.contains_key(&outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        if !self.mc_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }
        let name = sanitize_text(v.get("name").and_then(Value::as_str).unwrap_or(""), 80);
        if name.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CATEGORY_NAME_REQUIRED" }));
        }
        if self
            .tools
            .categories
            .values()
            .any(|c| c.outlet_id == outlet_id && c.name.eq_ignore_ascii_case(&name))
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "CATEGORY_NAME_EXISTS" }));
        }

        let image_url = sanitize_text(v.get("image_url").and_then(Value::as_str).unwrap_or(""), 256);
        if !is_safe_image_url(&image_url) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNSAFE_IMAGE_URL" }));
        }
        let color_hex = sanitize_text(v.get("color_hex").and_then(Value::as_str).unwrap_or(""), 7);
        if !is_valid_hex_color(&color_hex) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COLOR_HEX" }));
        }
        let parent_id = v
            .get("parent_id")
            .and_then(Value::as_str)
            .map(|s| sanitize_text(s, 64))
            .filter(|s| !s.is_empty());
        if let Some(ref pid) = parent_id {
            match self.tools.categories.get(pid) {
                Some(p) if p.outlet_id == outlet_id => {}
                _ => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PARENT_CATEGORY" })),
            }
        }

        let requested_slug = v
            .get("slug")
            .and_then(Value::as_str)
            .map(make_slug)
            .unwrap_or_else(|| make_slug(&name));
        let slug = self.mc_unique_slug(&outlet_id, &requested_slug, None);
        let id = format!("cat-{}", new_uuid_v7());
        let row = CategoryRow {
            id: id.clone(),
            outlet_id: outlet_id.clone(),
            name: name.clone(),
            sort_order: v.get("sort_order").and_then(Value::as_i64).unwrap_or(0) as i32,
            active: v.get("active").and_then(Value::as_bool).unwrap_or(true),
            slug,
            description: sanitize_text(v.get("description").and_then(Value::as_str).unwrap_or(""), 240),
            icon: sanitize_text(v.get("icon").and_then(Value::as_str).unwrap_or(""), 48),
            image_url,
            color_hex,
            parent_id,
            course_hint: sanitize_text(v.get("course_hint").and_then(Value::as_str).unwrap_or(""), 32),
            updated_unix: now,
        };
        self.tools.categories.insert(id.clone(), row.clone());
        let cache_ver = self.mc_bump_cache(&outlet_id);
        self.log_audit(&sess.user_id, "catalog.category_create", &id, &outlet_id, now, &name);
        HttpResponse::json("201 Created", json!({ "category": self.mc_to_json(&row), "menu_cache_version": cache_ver }))
    }

    fn mc_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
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
        let Some(existing) = self.tools.categories.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CATEGORY_NOT_FOUND" }));
        };
        if !self.mc_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &existing.outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }

        let mut updated = existing.clone();
        if let Some(raw_name) = v.get("name").and_then(Value::as_str) {
            let name = sanitize_text(raw_name, 80);
            if name.len() < 2 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CATEGORY_NAME_REQUIRED" }));
            }
            if self.tools.categories.values().any(|c| {
                c.id != id && c.outlet_id == existing.outlet_id && c.name.eq_ignore_ascii_case(&name)
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": "CATEGORY_NAME_EXISTS" }));
            }
            updated.name = name;
        }
        if let Some(raw_slug) = v.get("slug").and_then(Value::as_str) {
            updated.slug = self.mc_unique_slug(&existing.outlet_id, &make_slug(raw_slug), Some(id));
        }
        if let Some(desc) = v.get("description").and_then(Value::as_str) {
            updated.description = sanitize_text(desc, 240);
        }
        if let Some(icon) = v.get("icon").and_then(Value::as_str) {
            updated.icon = sanitize_text(icon, 48);
        }
        if let Some(img) = v.get("image_url").and_then(Value::as_str) {
            let clean = sanitize_text(img, 256);
            if !is_safe_image_url(&clean) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "UNSAFE_IMAGE_URL" }));
            }
            updated.image_url = clean;
        }
        if let Some(hex) = v.get("color_hex").and_then(Value::as_str) {
            let clean = sanitize_text(hex, 7);
            if !is_valid_hex_color(&clean) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COLOR_HEX" }));
            }
            updated.color_hex = clean;
        }
        if let Some(pv) = v.get("parent_id") {
            if pv.is_null() || pv.as_str() == Some("") {
                updated.parent_id = None;
            } else if let Some(pid) = pv.as_str() {
                let clean = sanitize_text(pid, 64);
                match self.tools.categories.get(&clean) {
                    Some(p) if p.outlet_id == existing.outlet_id => {}
                    _ => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_PARENT_CATEGORY" })),
                }
                if self.mc_would_cycle(id, &clean) {
                    return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "CATEGORY_CYCLE_DETECTED" }));
                }
                updated.parent_id = Some(clean);
            }
        }
        if let Some(ch) = v.get("course_hint").and_then(Value::as_str) {
            updated.course_hint = sanitize_text(ch, 32);
        }
        if let Some(so) = v.get("sort_order").and_then(Value::as_i64) {
            updated.sort_order = so as i32;
        }
        if let Some(act) = v.get("active").and_then(Value::as_bool) {
            updated.active = act;
        }
        updated.updated_unix = now;
        self.tools.categories.insert(id.to_owned(), updated.clone());
        let cache_ver = self.mc_bump_cache(&updated.outlet_id);
        self.log_audit(&sess.user_id, "catalog.category_update", id, &updated.outlet_id, now, &updated.name);
        HttpResponse::json("200 OK", json!({ "category": self.mc_to_json(&updated), "menu_cache_version": cache_ver }))
    }

    fn mc_reorder(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let outlet_id = sanitize_text(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !self.mc_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &outlet_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
        }
        let mut updated_count = 0usize;
        if let Some(ids) = v.get("ordered_ids").and_then(Value::as_array) {
            for (idx, item) in ids.iter().enumerate() {
                if let Some(cid) = item.as_str() {
                    if let Some(cat) = self.tools.categories.get_mut(cid) {
                        if cat.outlet_id == outlet_id {
                            cat.sort_order = (idx + 1) as i32;
                            cat.updated_unix = now;
                            updated_count += 1;
                        }
                    }
                }
            }
        }
        let cache_ver = self.mc_bump_cache(&outlet_id);
        self.log_audit(&sess.user_id, "catalog.category_reorder", &outlet_id, &outlet_id, now, &format!("count={updated_count}"));
        HttpResponse::json("200 OK", json!({ "updated": updated_count, "menu_cache_version": cache_ver }))
    }

    fn mc_delete_one_internal(&mut self, id: &str, mode: &str, is_super: bool) -> Result<String, &'static str> {
        let Some(cat) = self.tools.categories.get(id).cloned() else {
            return Err("CATEGORY_NOT_FOUND");
        };
        let item_count = self.mc_linked_item_count(id);
        let child_count = self.mc_child_count(id);
        match mode {
            "unlink" => {
                for m in self.tools.menu_items.values_mut() {
                    if m.category_id == id {
                        m.category_id = "cat-uncategorized".to_owned();
                    }
                }
                for c in self.tools.categories.values_mut() {
                    if c.parent_id.as_deref() == Some(id) {
                        c.parent_id = None;
                    }
                }
            }
            "cascade" => {
                if !is_super {
                    return Err("CASCADE_DELETE_REQUIRES_SUPERUSER");
                }
                self.tools.menu_items.retain(|_, m| m.category_id != id);
                for c in self.tools.categories.values_mut() {
                    if c.parent_id.as_deref() == Some(id) {
                        c.parent_id = None;
                    }
                }
            }
            _ => {
                if item_count > 0 {
                    return Err("CATEGORY_HAS_ITEMS");
                }
                if child_count > 0 {
                    return Err("CATEGORY_HAS_CHILDREN");
                }
            }
        }
        self.tools.categories.remove(id);
        self.mc_bump_cache(&cat.outlet_id);
        Ok(cat.outlet_id)
    }

    fn mc_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        if let Some(cat) = self.tools.categories.get(id) {
            if !self.mc_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &cat.outlet_id) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_SCOPE_DENIED" }));
            }
        }
        let mode = query_param(req, "mode").unwrap_or("restrict");
        match self.mc_delete_one_internal(id, mode, sess.role.is_super()) {
            Ok(oid) => {
                self.log_audit(&sess.user_id, "catalog.category_delete", id, &oid, now, mode);
                HttpResponse::json("200 OK", json!({ "deleted": id, "mode": mode }))
            }
            Err("CATEGORY_NOT_FOUND") => HttpResponse::json("404 Not Found", json!({ "error": "CATEGORY_NOT_FOUND" })),
            Err("CASCADE_DELETE_REQUIRES_SUPERUSER") => HttpResponse::json("403 Forbidden", json!({ "error": "CASCADE_DELETE_REQUIRES_SUPERUSER" })),
            Err(code) => HttpResponse::json("409 Conflict", json!({ "error": code })),
        }
    }

    fn mc_batch_delete(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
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
        let mode = v.get("mode").and_then(Value::as_str).unwrap_or("restrict");
        let ids: Vec<String> = v
            .get("ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let mut deleted = Vec::new();
        let mut skipped = Vec::new();
        for id in ids {
            if let Some(cat) = self.tools.categories.get(&id) {
                if !self.mc_outlet_ok(sess.role.is_global_access(), &sess.assigned_outlets, &cat.outlet_id) {
                    skipped.push(json!({ "id": id, "reason": "OUTLET_SCOPE_DENIED" }));
                    continue;
                }
            }
            match self.mc_delete_one_internal(&id, mode, sess.role.is_super()) {
                Ok(oid) => {
                    self.log_audit(&sess.user_id, "catalog.category_delete", &id, &oid, now, mode);
                    deleted.push(id);
                }
                Err(code) => skipped.push(json!({ "id": id, "reason": code })),
            }
        }
        HttpResponse::json("200 OK", json!({ "deleted": deleted, "skipped": skipped, "mode": mode }))
    }
}
