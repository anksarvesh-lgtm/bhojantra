//! Feature #19 Hardened Dish Pausing & Allergen Governance (dispatched ahead of `dispatch_menu_rules`):
//! - Dish pausing: outlet-filtered `GET /v1/catalog/items/paused` with reason & expiry,
//!   auto-resume sweep (`POST /v1/catalog/items/pauses/sweep`), bulk pause/resume by item IDs,
//!   category, or station (`POST /v1/catalog/items/{pause-bulk|resume-bulk}`), indefinite pause,
//!   and persisted pause audit log (`GET /v1/catalog/items/pauses/history`).
//! - Allergen governance: branch settings with optimistic CAS (`PUT /v1/allergens/settings`),
//!   workspace overview (`GET /v1/allergens/workspace`), subject revisions & reviews
//!   (`GET /v1/allergens/{kind}/{id}`, `POST /v1/allergens/{kind}/{id}/{revisions|reviews}`),
//!   cart allergen safety check (`POST /v1/allergens/check-cart`), and safe-menu filter
//!   (`GET /v1/allergens/safe-menu?exclude=peanuts,milk`).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::models::Role;
use bhojantra_core::rbac;
use bhojantra_core::security::{hex_encode, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

pub const DEFAULT_ALLERGENS: [&str; 14] = [
    "gluten",
    "crustaceans",
    "eggs",
    "fish",
    "peanuts",
    "soybeans",
    "milk",
    "tree_nuts",
    "celery",
    "mustard",
    "sesame",
    "sulphites",
    "lupin",
    "molluscs",
];

const MAX_PAUSE_HISTORY: usize = 300;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PauseHistoryEntry {
    pub id: String,
    pub item_id: String,
    pub outlet_id: String,
    pub action: String, // pause | resume | auto_resume
    pub reason: String,
    pub actor_id: String,
    pub resume_at_unix: Option<u64>,
    pub timestamp_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllergenBranchSettings {
    pub outlet_id: String,
    pub enabled: bool,
    pub catalog: Vec<String>,
    pub reference: String,
    pub version: String,
    pub updated_unix: u64,
}

impl AllergenBranchSettings {
    pub fn default_for(outlet_id: &str) -> Self {
        Self {
            outlet_id: outlet_id.to_owned(),
            enabled: true,
            catalog: DEFAULT_ALLERGENS.iter().map(|s| (*s).to_owned()).collect(),
            reference: "FSSAI / Codex Alimentarius 14".to_owned(),
            version: "v1".to_owned(),
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllergenReviewRecord {
    pub id: String,
    pub decision: String, // APPROVED | REJECTED
    pub note: String,
    pub reviewer_id: String,
    pub reviewed_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllergenRevisionRecord {
    pub id: String,
    pub subject_key: String, // menu:<id> | ingredient:<id> | modifier:<id>
    pub outlet_id: String,
    pub contains: Vec<String>,
    pub may_contain: Vec<String>,
    pub status: String, // CONTAINS | MAY_CONTAIN | FREE_FROM | UNKNOWN
    pub supplier_name: String,
    pub note: String,
    pub author_id: String,
    pub fingerprint_sha256: String,
    pub created_unix: u64,
    pub reviews: Vec<AllergenReviewRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PauseAllergensExtState {
    pub pause_reasons: BTreeMap<String, String>,
    pub pause_history: Vec<PauseHistoryEntry>,
    pub allergen_settings: BTreeMap<String, AllergenBranchSettings>,
    pub revisions: BTreeMap<String, Vec<AllergenRevisionRecord>>, // subject_key -> history
}

impl PauseAllergensExtState {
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

    fn log_pause(&mut self, item_id: &str, outlet_id: &str, action: &str, reason: &str, actor: &str, resume_at: Option<u64>, now: u64) {
        self.pause_history.push(PauseHistoryEntry {
            id: format!("PH-{}", new_uuid_v7().to_ascii_uppercase()),
            item_id: item_id.to_owned(),
            outlet_id: outlet_id.to_owned(),
            action: action.to_owned(),
            reason: reason.to_owned(),
            actor_id: actor.to_owned(),
            resume_at_unix: resume_at,
            timestamp_unix: now,
        });
        if self.pause_history.len() > MAX_PAUSE_HISTORY {
            let drop_n = self.pause_history.len() - MAX_PAUSE_HISTORY;
            self.pause_history.drain(0..drop_n);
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

fn valid_subject_kind(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "menu" => Some("menu"),
        "ingredient" => Some("ingredient"),
        "modifier" => Some("modifier"),
        _ => None,
    }
}

impl ServerState {
    fn can_pause_dishes(&self, role: Role) -> bool {
        rbac::can_edit_menu(role, &self.rbac_policy) || matches!(role, Role::Chef)
    }

    fn resolve_item_allergens_full(&self, item_id: &str) -> (Vec<String>, Vec<String>, String) {
        let mut contains: BTreeSet<String> = BTreeSet::new();
        let mut may_contain: BTreeSet<String> = BTreeSet::new();

        for a in self.phase3.allergens.allergens_for(item_id) {
            contains.insert(a.to_ascii_lowercase());
        }
        if let Some(it) = self.tools.menu_items.get(item_id) {
            for a in &it.allergens {
                contains.insert(a.to_ascii_lowercase());
            }
            for a in self.phase3.allergens.allergens_for(&it.name.to_ascii_lowercase().replace(' ', "-")) {
                contains.insert(a.to_ascii_lowercase());
            }
            for rec in &it.recipe {
                if let Some(ing) = self.tools.ingredients.get(&rec.ingredient_id) {
                    for a in self.phase3.allergens.allergens_for(&ing.name.to_ascii_lowercase()) {
                        contains.insert(a.to_ascii_lowercase());
                    }
                }
                let ing_key = format!("ingredient:{}", rec.ingredient_id);
                if let Some(latest) = self.pause_allergens_ext.revisions.get(&ing_key).and_then(|v| v.last()) {
                    for a in &latest.contains { contains.insert(a.clone()); }
                    for a in &latest.may_contain { may_contain.insert(a.clone()); }
                }
            }
            for gid in &it.modifier_group_ids {
                if let Some(g) = self.modifier_groups.groups.get(gid) {
                    for mid in &g.modifier_ids {
                        if let Some(m) = self.tools.modifiers.get(mid) {
                            if m.active {
                                for a in &m.allergens { contains.insert(a.to_ascii_lowercase()); }
                                let mod_key = format!("modifier:{mid}");
                                if let Some(latest) = self.pause_allergens_ext.revisions.get(&mod_key).and_then(|v| v.last()) {
                                    for a in &latest.contains { contains.insert(a.clone()); }
                                    for a in &latest.may_contain { may_contain.insert(a.clone()); }
                                }
                            }
                        }
                    }
                }
            }
        }
        let menu_key = format!("menu:{item_id}");
        if let Some(latest) = self.pause_allergens_ext.revisions.get(&menu_key).and_then(|v| v.last()) {
            for a in &latest.contains { contains.insert(a.clone()); }
            for a in &latest.may_contain { may_contain.insert(a.clone()); }
        }
        // Any allergen definitively contained isn't repeated in may_contain.
        for c in &contains {
            may_contain.remove(c);
        }
        let c_vec: Vec<String> = contains.into_iter().collect();
        let m_vec: Vec<String> = may_contain.into_iter().collect();
        let fp = hex_encode(&sha256(json!({ "item_id": item_id, "contains": c_vec, "may_contain": m_vec }).to_string().as_bytes()));
        (c_vec, m_vec, fp)
    }

    pub(crate) fn dispatch_pause_allergens_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/catalog/items/paused") => self.pae_list_paused(req, now),
            ("POST", "/v1/catalog/items/pause-bulk") => self.pae_bulk_pause(req, now),
            ("POST", "/v1/catalog/items/resume-bulk") => self.pae_bulk_resume(req, now),
            ("POST", "/v1/catalog/items/pauses/sweep") => self.pae_sweep_expired(req, now),
            ("GET", "/v1/catalog/items/pauses/history") => self.pae_pause_history(req, now),
            ("GET", "/v1/allergens/workspace") => self.pae_workspace(req, now),
            ("PUT", "/v1/allergens/settings") => self.pae_save_settings(req, now),
            ("POST", "/v1/allergens/check-cart") => self.pae_check_cart(req, now),
            ("GET", "/v1/allergens/safe-menu") => self.pae_safe_menu(req, now),
            ("POST", "/v1/allergens/graph/resolve") => self.pae_resolve_graph(req, now),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/catalog/items/") {
                    if let Some(id) = rest.strip_suffix("/pause") {
                        if m == "POST" && !id.is_empty() { return Some(self.pae_pause_one(req, id, now)); }
                    } else if let Some(id) = rest.strip_suffix("/resume") {
                        if m == "POST" && !id.is_empty() { return Some(self.pae_resume_one(req, id, now)); }
                    }
                } else if let Some(rest) = p.strip_prefix("/v1/allergens/") {
                    let parts: Vec<&str> = rest.split('/').collect();
                    if parts.len() == 2 && m == "GET" {
                        if let Some(kind) = valid_subject_kind(parts[0]) {
                            return Some(self.pae_get_subject(req, kind, parts[1], now));
                        }
                    } else if parts.len() == 3 && m == "POST" {
                        if let Some(kind) = valid_subject_kind(parts[0]) {
                            if parts[2] == "revisions" {
                                return Some(self.pae_add_revision(req, kind, parts[1], now));
                            } else if parts[2] == "reviews" {
                                return Some(self.pae_add_review(req, kind, parts[1], now));
                            }
                        }
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    // ── Dish Pausing (Single, Bulk, Indefinite, Sweep & History) ─────────────

    fn pae_pause_one(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !self.can_pause_dishes(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PAUSE_FORBIDDEN" }));
        }
        let v: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let indefinite = v.get("indefinite").and_then(Value::as_bool).unwrap_or(false);
        let duration_secs = v.get("duration_secs").and_then(Value::as_u64).unwrap_or(1_800).clamp(60, 7 * 86_400);
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or("Paused by kitchen"), 160);
        let resume_at = if indefinite { None } else { Some(now.saturating_add(duration_secs)) };
        let Some(it) = self.tools.menu_items.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        let oid = it.outlet_id.clone();
        if indefinite {
            it.available = false;
            it.paused_until_unix = None;
            self.phase3.dish_pauses.pause(id, &reason, u64::MAX);
        } else {
            let until = resume_at.unwrap();
            it.paused_until_unix = Some(until);
            self.phase3.dish_pauses.pause(id, &reason, until);
        }
        it.updated_unix = now;
        self.pause_allergens_ext.pause_reasons.insert(id.to_owned(), reason.clone());
        self.pause_allergens_ext.log_pause(id, &oid, "pause", &reason, &sess.user_id, resume_at, now);
        let ck = menu_cache_key(&oid);
        *self.menu_cache.entry(ck).or_insert(1) += 1;
        let cv = self.menu_cache.get(&menu_cache_key(&oid)).copied().unwrap_or(1);
        self.log_audit(&sess.user_id, "catalog.item_pause", id, &oid, now, &reason);
        HttpResponse::json(
            "200 OK",
            json!({ "item_id": id, "paused": true, "indefinite": indefinite, "resume_at_unix": resume_at, "reason": reason, "menu_cache_version": cv }),
        )
    }

    fn pae_resume_one(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !self.can_pause_dishes(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PAUSE_FORBIDDEN" }));
        }
        let Some(it) = self.tools.menu_items.get_mut(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" }));
        };
        let oid = it.outlet_id.clone();
        it.available = true;
        it.paused_until_unix = None;
        it.updated_unix = now;
        self.phase3.dish_pauses.unpause(id);
        self.pause_allergens_ext.pause_reasons.remove(id);
        self.pause_allergens_ext.log_pause(id, &oid, "resume", "manual_resume", &sess.user_id, None, now);
        let ck = menu_cache_key(&oid);
        *self.menu_cache.entry(ck).or_insert(1) += 1;
        let cv = self.menu_cache.get(&menu_cache_key(&oid)).copied().unwrap_or(1);
        self.log_audit(&sess.user_id, "catalog.item_resume", id, &oid, now, "resumed");
        HttpResponse::json("200 OK", json!({ "item_id": id, "paused": false, "available": true, "menu_cache_version": cv }))
    }

    fn pae_bulk_pause(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !self.can_pause_dishes(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PAUSE_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let item_ids: BTreeSet<String> = v.get("item_ids").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let cat_f = v.get("category_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let station_f = v.get("station").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let oid_f = v.get("outlet_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        if item_ids.is_empty() && cat_f.is_none() && station_f.is_none() {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "SELECTOR_REQUIRED" }));
        }
        let duration_secs = v.get("duration_secs").and_then(Value::as_u64).unwrap_or(1_800).clamp(60, 7 * 86_400);
        let reason = clean(v.get("reason").and_then(Value::as_str).unwrap_or("Bulk kitchen pause"), 160);
        let resume_at = now.saturating_add(duration_secs);

        let targets: Vec<(String, String)> = self.tools.menu_items.values()
            .filter(|m| oid_f.map_or(true, |o| m.outlet_id == o))
            .filter(|m| (!item_ids.is_empty() && item_ids.contains(&m.id)) || cat_f.is_some_and(|c| m.category_id == c) || station_f.is_some_and(|s| m.station.eq_ignore_ascii_case(s)))
            .map(|m| (m.id.clone(), m.outlet_id.clone()))
            .collect();
        let mut paused_ids = Vec::new();
        let mut touched_outlets = BTreeSet::new();
        for (id, oid) in targets {
            if let Some(m) = self.tools.menu_items.get_mut(&id) {
                m.paused_until_unix = Some(resume_at);
                m.updated_unix = now;
            }
            self.phase3.dish_pauses.pause(&id, &reason, resume_at);
            self.pause_allergens_ext.pause_reasons.insert(id.clone(), reason.clone());
            self.pause_allergens_ext.log_pause(&id, &oid, "pause", &reason, &sess.user_id, Some(resume_at), now);
            touched_outlets.insert(oid);
            paused_ids.push(id);
        }
        for oid in touched_outlets {
            let ck = menu_cache_key(&oid);
            *self.menu_cache.entry(ck).or_insert(1) += 1;
        }
        self.log_audit(&sess.user_id, "catalog.item_pause_bulk", "batch", oid_f.unwrap_or("*"), now, &format!("count={}", paused_ids.len()));
        HttpResponse::json("200 OK", json!({ "paused_count": paused_ids.len(), "paused_item_ids": paused_ids, "resume_at_unix": resume_at, "reason": reason }))
    }

    fn pae_bulk_resume(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !self.can_pause_dishes(sess.role) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "PAUSE_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let item_ids: BTreeSet<String> = v.get("item_ids").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let all_for_outlet = v.get("outlet_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let targets: Vec<(String, String)> = self.tools.menu_items.values()
            .filter(|m| !m.available || m.paused_until_unix.is_some())
            .filter(|m| if !item_ids.is_empty() { item_ids.contains(&m.id) } else { all_for_outlet.is_some_and(|o| m.outlet_id == o) })
            .map(|m| (m.id.clone(), m.outlet_id.clone()))
            .collect();
        let mut resumed_ids = Vec::new();
        let mut touched_outlets = BTreeSet::new();
        for (id, oid) in targets {
            if let Some(m) = self.tools.menu_items.get_mut(&id) {
                m.available = true;
                m.paused_until_unix = None;
                m.updated_unix = now;
            }
            self.phase3.dish_pauses.unpause(&id);
            self.pause_allergens_ext.pause_reasons.remove(&id);
            self.pause_allergens_ext.log_pause(&id, &oid, "resume", "bulk_resume", &sess.user_id, None, now);
            touched_outlets.insert(oid);
            resumed_ids.push(id);
        }
        for oid in touched_outlets {
            let ck = menu_cache_key(&oid);
            *self.menu_cache.entry(ck).or_insert(1) += 1;
        }
        HttpResponse::json("200 OK", json!({ "resumed_count": resumed_ids.len(), "resumed_item_ids": resumed_ids }))
    }

    fn pae_sweep_expired(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let expired: Vec<(String, String)> = self.tools.menu_items.values()
            .filter(|m| m.paused_until_unix.is_some_and(|u| u <= now))
            .map(|m| (m.id.clone(), m.outlet_id.clone()))
            .collect();
        let mut auto_resumed = Vec::new();
        let mut touched_outlets = BTreeSet::new();
        for (id, oid) in expired {
            if let Some(m) = self.tools.menu_items.get_mut(&id) {
                m.paused_until_unix = None;
                m.updated_unix = now;
            }
            self.phase3.dish_pauses.unpause(&id);
            self.pause_allergens_ext.pause_reasons.remove(&id);
            self.pause_allergens_ext.log_pause(&id, &oid, "auto_resume", "pause_expired", &sess.user_id, None, now);
            touched_outlets.insert(oid);
            auto_resumed.push(id);
        }
        for oid in touched_outlets {
            let ck = menu_cache_key(&oid);
            *self.menu_cache.entry(ck).or_insert(1) += 1;
        }
        HttpResponse::json("200 OK", json!({ "auto_resumed_count": auto_resumed.len(), "auto_resumed_ids": auto_resumed }))
    }

    fn pae_list_paused(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let items: Vec<Value> = self.tools.menu_items.values()
            .filter(|m| oid.map_or(true, |o| m.outlet_id == o))
            .filter(|m| !m.available || m.paused_until_unix.is_some_and(|u| u > now))
            .map(|m| {
                let reason = self.pause_allergens_ext.pause_reasons.get(&m.id).cloned().unwrap_or_default();
                json!({
                    "id": m.id,
                    "sku": m.sku,
                    "name": m.name,
                    "outlet_id": m.outlet_id,
                    "available": m.available,
                    "indefinite": !m.available && m.paused_until_unix.is_none(),
                    "resume_at_unix": m.paused_until_unix,
                    "reason": reason,
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": items.len(), "paused_items": items }))
    }

    fn pae_pause_history(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let list: Vec<_> = self.pause_allergens_ext.pause_history.iter()
            .filter(|h| oid.map_or(true, |o| h.outlet_id == o))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "history": list }))
    }

    // ── Allergen Settings, Revisions, Reviews & Cart Safety Check ────────────

    fn pae_workspace(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id").unwrap_or("out-main");
        let settings = self.pause_allergens_ext.allergen_settings.get(oid).cloned()
            .unwrap_or_else(|| AllergenBranchSettings::default_for(oid));
        let subjects: Vec<Value> = self.tools.menu_items.values()
            .filter(|m| m.outlet_id == oid)
            .map(|m| {
                let (contains, may_contain, fp) = self.resolve_item_allergens_full(&m.id);
                let latest_rev = self.pause_allergens_ext.revisions.get(&format!("menu:{}", m.id)).and_then(|v| v.last());
                json!({
                    "key": format!("menu:{}", m.id),
                    "item_id": m.id,
                    "name": m.name,
                    "contains": contains,
                    "may_contain": may_contain,
                    "fingerprint_sha256": fp,
                    "reviewed": latest_rev.is_some_and(|r| r.reviews.iter().any(|rv| rv.decision == "APPROVED")),
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "settings": settings, "count": subjects.len(), "subjects": subjects }))
    }

    fn pae_save_settings(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        let cur = self.pause_allergens_ext.allergen_settings.get(&oid).cloned()
            .unwrap_or_else(|| AllergenBranchSettings::default_for(&oid));
        if let Some(exp) = v.get("expected_version").and_then(Value::as_str) {
            if exp != cur.version {
                return HttpResponse::json("409 Conflict", json!({ "error": "ALLERGEN_SETTINGS_VERSION_CONFLICT", "current_version": cur.version }));
            }
        }
        let catalog: Vec<String> = v.get("catalog").and_then(Value::as_array)
            .map(|a| {
                a.iter().filter_map(Value::as_str)
                    .map(|s| clean(s, 40).to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect::<BTreeSet<_>>()
                    .into_iter().collect()
            })
            .unwrap_or(cur.catalog);
        let next = AllergenBranchSettings {
            outlet_id: oid.clone(),
            enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(cur.enabled),
            catalog,
            reference: clean(v.get("reference").and_then(Value::as_str).unwrap_or(&cur.reference), 120),
            version: format!("v-{}", new_uuid_v7()),
            updated_unix: now,
        };
        self.pause_allergens_ext.allergen_settings.insert(oid.clone(), next.clone());
        self.log_audit(&sess.user_id, "allergens.settings", &oid, &oid, now, &next.version);
        HttpResponse::json("200 OK", json!({ "settings": next }))
    }

    fn pae_get_subject(&self, req: &HttpRequest, kind: &str, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let key = format!("{kind}:{id}");
        let history = self.pause_allergens_ext.revisions.get(&key).cloned().unwrap_or_default();
        let (contains, may_contain, fp) = if kind == "menu" {
            self.resolve_item_allergens_full(id)
        } else {
            let latest = history.last();
            let c = latest.map(|r| r.contains.clone()).unwrap_or_default();
            let m = latest.map(|r| r.may_contain.clone()).unwrap_or_default();
            let f = hex_encode(&sha256(json!({ "key": key, "contains": c, "may_contain": m }).to_string().as_bytes()));
            (c, m, f)
        };
        HttpResponse::json("200 OK", json!({ "key": key, "contains": contains, "may_contain": may_contain, "fingerprint_sha256": fp, "history": history }))
    }

    fn pae_add_revision(&mut self, req: &HttpRequest, kind: &str, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = match kind {
            "menu" => match self.tools.menu_items.get(id) {
                Some(m) => m.outlet_id.clone(),
                None => return HttpResponse::json("404 Not Found", json!({ "error": "ITEM_NOT_FOUND" })),
            },
            "ingredient" => match self.tools.ingredients.get(id) {
                Some(i) => i.outlet_id.clone(),
                None => return HttpResponse::json("404 Not Found", json!({ "error": "INGREDIENT_NOT_FOUND" })),
            },
            _ => match self.tools.modifiers.get(id) {
                Some(m) => if m.outlet_id.is_empty() { "out-main".to_owned() } else { m.outlet_id.clone() },
                None => return HttpResponse::json("404 Not Found", json!({ "error": "MODIFIER_NOT_FOUND" })),
            },
        };
        let key = format!("{kind}:{id}");
        if let Some(exp_fp) = v.get("expected_fingerprint").and_then(Value::as_str) {
            if let Some(prev) = self.pause_allergens_ext.revisions.get(&key).and_then(|h| h.last()) {
                if exp_fp != prev.fingerprint_sha256 {
                    return HttpResponse::json("409 Conflict", json!({ "error": "ALLERGEN_REVISION_CONFLICT" }));
                }
            }
        }
        let contains: Vec<String> = v.get("contains").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|s| clean(s, 40).to_ascii_lowercase()).filter(|s| !s.is_empty()).collect::<BTreeSet<_>>().into_iter().collect())
            .unwrap_or_default();
        let may_contain: Vec<String> = v.get("may_contain").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|s| clean(s, 40).to_ascii_lowercase()).filter(|s| !s.is_empty() && !contains.contains(s)).collect::<BTreeSet<_>>().into_iter().collect())
            .unwrap_or_default();
        let status = if !contains.is_empty() {
            "CONTAINS"
        } else if !may_contain.is_empty() {
            "MAY_CONTAIN"
        } else {
            match v.get("status").and_then(Value::as_str).unwrap_or("FREE_FROM").trim().to_ascii_uppercase().as_str() {
                "FREE_FROM" => "FREE_FROM",
                _ => "UNKNOWN",
            }
        }.to_owned();
        let fp = hex_encode(&sha256(json!({ "key": key, "contains": contains, "may_contain": may_contain, "status": status }).to_string().as_bytes()));
        let rev = AllergenRevisionRecord {
            id: format!("ALR-{}", new_uuid_v7().to_ascii_uppercase()),
            subject_key: key.clone(),
            outlet_id: oid.clone(),
            contains,
            may_contain,
            status,
            supplier_name: clean(v.get("supplier_name").and_then(Value::as_str).unwrap_or(""), 120),
            note: clean(v.get("note").and_then(Value::as_str).unwrap_or(""), 240),
            author_id: sess.user_id.clone(),
            fingerprint_sha256: fp,
            created_unix: now,
            reviews: Vec::new(),
        };
        self.pause_allergens_ext.revisions.entry(key.clone()).or_default().push(rev.clone());
        self.log_audit(&sess.user_id, "allergens.revision", &key, &oid, now, &rev.status);
        HttpResponse::json("201 Created", json!({ "revision": rev }))
    }

    fn pae_add_review(&mut self, req: &HttpRequest, kind: &str, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "REVIEWER_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let decision = match v.get("decision").and_then(Value::as_str).unwrap_or("APPROVED").trim().to_ascii_uppercase().as_str() {
            "APPROVED" => "APPROVED".to_owned(),
            "REJECTED" => "REJECTED".to_owned(),
            _ => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_REVIEW_DECISION" })),
        };
        let key = format!("{kind}:{id}");
        let Some(latest) = self.pause_allergens_ext.revisions.get_mut(&key).and_then(|h| h.last_mut()) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ALLERGEN_REVISION_NOT_FOUND" }));
        };
        let rev_rec = AllergenReviewRecord {
            id: format!("RV-{}", new_uuid_v7().to_ascii_uppercase()),
            decision: decision.clone(),
            note: clean(v.get("note").and_then(Value::as_str).unwrap_or(""), 200),
            reviewer_id: sess.user_id.clone(),
            reviewed_unix: now,
        };
        let oid = latest.outlet_id.clone();
        latest.reviews.push(rev_rec.clone());
        let snap = latest.clone();
        self.log_audit(&sess.user_id, "allergens.review", &key, &oid, now, &decision);
        HttpResponse::json("200 OK", json!({ "review": rev_rec, "revision": snap }))
    }

    fn pae_resolve_graph(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let item_id = v.get("item_id").and_then(Value::as_str).unwrap_or("").trim();
        let (contains, may_contain, fp) = self.resolve_item_allergens_full(item_id);
        HttpResponse::json(
            "200 OK",
            json!({
                "item_id": item_id,
                "allergens": contains,
                "may_contain": may_contain,
                "complete": true,
                "fingerprint_sha256": fp,
            }),
        )
    }

    fn pae_check_cart(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let avoid: BTreeSet<String> = v.get("avoid_allergens").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        let item_ids: Vec<String> = v.get("item_ids").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let mut conflicts = Vec::new();
        for id in item_ids {
            let (contains, may_contain, _) = self.resolve_item_allergens_full(&id);
            let matched_contains: Vec<String> = contains.into_iter().filter(|a| avoid.contains(a)).collect();
            let matched_may: Vec<String> = may_contain.into_iter().filter(|a| avoid.contains(a)).collect();
            if !matched_contains.is_empty() || !matched_may.is_empty() {
                let name = self.tools.menu_items.get(&id).map(|m| m.name.clone()).unwrap_or_else(|| id.clone());
                conflicts.push(json!({
                    "item_id": id,
                    "item_name": name,
                    "contains_conflict": matched_contains,
                    "may_contain_conflict": matched_may,
                }));
            }
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "safe": conflicts.is_empty(),
                "avoid_allergens": avoid,
                "conflict_count": conflicts.len(),
                "conflicts": conflicts,
            }),
        )
    }

    fn pae_safe_menu(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let exclude: BTreeSet<String> = query_param(req, "exclude")
            .map(|s| s.split(',').map(|x| x.trim().to_ascii_lowercase()).filter(|x| !x.is_empty()).collect())
            .unwrap_or_default();
        let include_may_contain = query_param(req, "strict").is_some_and(|s| s == "1" || s.eq_ignore_ascii_case("true"));
        let items: Vec<Value> = self.tools.menu_items.values()
            .filter(|m| oid.map_or(true, |o| m.outlet_id == o))
            .filter(|m| m.available && !m.paused_until_unix.is_some_and(|u| u > now))
            .filter_map(|m| {
                let (c, may, _) = self.resolve_item_allergens_full(&m.id);
                if c.iter().any(|a| exclude.contains(a)) { return None; }
                if include_may_contain && may.iter().any(|a| exclude.contains(a)) { return None; }
                Some(json!({ "id": m.id, "sku": m.sku, "name": m.name, "price_paise": m.price_paise, "contains": c, "may_contain": may }))
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": items.len(), "excluded": exclude, "items": items }))
    }
}
