//! Section L — Smart Suggestions Suite completing Features #76–#80:
//! - #76 `GET /v1/ai/dishes/analysis` (live best/worst sellers, zero-sale dishes, BCG matrix from paid orders)
//! - #77 `GET /v1/ai/combos/live`, `POST/DELETE /v1/ai/combos/pin` (live market-basket lift mining + pinned pairs)
//! - #78 `POST /v1/ai/upsell/live` (live cart-aware add-on suggestions filtered by availability & pause state)
//! - #79 `GET /v1/ai/stockout/live`, `POST /v1/ai/auto-86/apply`, `GET /v1/ai/auto-86/history`
//!       (6-week median stockout ETA from `stock_movements` + auto-disable syncing `MenuItemRow`, `dish_pauses` & `menu_cache`)
//! - #80 `POST /v1/ai/voice-order` (multi-item EN/HI/Hinglish voice intent parser resolving catalog SKUs & prices strictly server-side)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, MenuItemRow};
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::ledger_math::{new_uuid_v7, BillingState};
use bhojantra_core::revenue_phase7::{
    compute_bcg_matrix, compute_lift_combos, evaluate_auto_86, parse_voice_intent,
    stockout_eta_hours, suggest_cart_upsells, ComboSuggestion, MenuSaleSnapshot, VoiceIntentAction,
};
use bhojantra_core::security::compute_gst_paise;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_AUTO_86_EVENTS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedComboPair {
    pub sku_a: String,
    pub sku_b: String,
    pub discount_bps: i64,
    pub created_by: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Auto86EventRecord {
    pub id: String,
    pub outlet_id: String,
    pub actor_id: String,
    pub pause_new_orders: bool,
    pub disabled_item_ids: Vec<String>,
    pub disabled_skus: Vec<String>,
    pub resume_at_unix: u64,
    pub reason: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmartSuggestionsState {
    pub pinned_pairs: Vec<PinnedComboPair>,
    pub auto_86_events: Vec<Auto86EventRecord>,
    pub voice_orders_parsed: u64,
}

impl SmartSuggestionsState {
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

fn canonical_pair(a: &str, b: &str) -> (String, String) {
    let x = a.trim().to_ascii_uppercase();
    let y = b.trim().to_ascii_uppercase();
    if x <= y { (x, y) } else { (y, x) }
}

fn slug_sku(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else if (ch == ' ' || ch == '-' || ch == '_') && !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

fn detect_language_hint(utterance: &str) -> &'static str {
    if utterance.chars().any(|c| ('\u{0900}'..='\u{097F}').contains(&c)) {
        return "hi";
    }
    let lower = utterance.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    let hinglish = [
        "ek", "do", "teen", "char", "paanch", "panch", "aur", "karo", "kar", "de", "dena",
        "lagao", "hata", "hatao", "banao", "kitne", "chahiye", "bhai",
    ];
    if tokens.iter().any(|t| hinglish.contains(t)) {
        "hinglish"
    } else {
        "en"
    }
}

fn normalize_hindi_aliases(hint: &str) -> String {
    let mut s = hint.to_lowercase();
    let aliases = [
        ("कोल्ड ब्रू", "cold brew"),
        ("मसाला चाय", "masala chai"),
        ("पनीर टिक्का", "paneer tikka"),
        ("चाय", "chai"),
        ("कॉफी", "coffee"),
        ("कॉफ़ी", "coffee"),
        ("समोसा", "samosa"),
        ("पनीर", "paneer"),
        ("बर्गर", "burger"),
        ("पिज्जा", "pizza"),
        ("पिज़्ज़ा", "pizza"),
        ("लस्सी", "lassi"),
        ("नान", "naan"),
        ("रोटी", "roti"),
        ("बिरयानी", "biryani"),
        ("पानी", "water"),
        ("टिक्का", "tikka"),
        ("रोल", "roll"),
        ("टोस्ट", "toast"),
        ("कुकी", "cookie"),
    ];
    for (hi, en) in aliases {
        if s.contains(hi) {
            s = s.replace(hi, en);
        }
    }
    s.trim().to_owned()
}

fn split_voice_clauses(utterance: &str) -> Vec<String> {
    let normalized = utterance
        .replace(" और ", " , ")
        .replace(" aur ", " , ")
        .replace(" AUR ", " , ")
        .replace(" and ", " , ")
        .replace(" AND ", " , ")
        .replace(';', ",")
        .replace('+', ",");
    let parts: Vec<String> = normalized
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    if parts.is_empty() {
        vec![utterance.trim().to_owned()]
    } else {
        parts
    }
}

impl ServerState {
    pub(crate) fn dispatch_smart_suggestions(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/ai/dishes/analysis") => self.ss_dish_analysis(req, now),
            ("GET", "/v1/ai/combos/live") => self.ss_live_combos(req, now),
            ("GET", "/v1/ai/combos/pinned") => self.ss_list_pinned_combos(req, now),
            ("POST", "/v1/ai/combos/pin") => self.ss_pin_combo(req, now),
            ("DELETE", "/v1/ai/combos/pin") => self.ss_unpin_combo(req, now),
            ("POST", "/v1/ai/upsell/live") => self.ss_live_upsell(req, now),
            ("GET", "/v1/ai/stockout/live") => self.ss_live_stockout(req, now),
            ("POST", "/v1/ai/auto-86/apply") => self.ss_apply_auto_86(req, now),
            ("POST", "/v1/ai/auto-86/restore") => self.ss_restore_auto_86(req, now),
            ("GET", "/v1/ai/auto-86/history") => self.ss_auto_86_history(req, now),
            ("POST", "/v1/ai/voice-order") => self.ss_voice_order(req, now),
            ("GET", "/v1/ai/voice-order/stats") => self.ss_voice_stats(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn is_menu_item_sellable(&self, item: &MenuItemRow, now: u64) -> bool {
        if !item.available {
            return false;
        }
        if item.paused_until_unix.is_some_and(|until| until > now) {
            return false;
        }
        self.phase3.dish_pauses.is_available(&item.id, now)
    }

    fn menu_lookup_by_name(&self, outlet_id: Option<&str>) -> BTreeMap<String, MenuItemRow> {
        let mut map = BTreeMap::new();
        for item in self.tools.menu_items.values() {
            if outlet_id.is_some_and(|o| item.outlet_id != o) {
                continue;
            }
            map.insert(item.name.trim().to_ascii_lowercase(), item.clone());
        }
        map
    }

    fn menu_lookup_by_sku(&self, outlet_id: Option<&str>) -> BTreeMap<String, MenuItemRow> {
        let mut map = BTreeMap::new();
        for item in self.tools.menu_items.values() {
            if outlet_id.is_some_and(|o| item.outlet_id != o) {
                continue;
            }
            if !item.sku.trim().is_empty() {
                map.insert(item.sku.trim().to_ascii_uppercase(), item.clone());
            }
        }
        map
    }

    fn build_live_combos(
        &self,
        outlet_id: Option<&str>,
        min_support: usize,
        min_lift_x100: i64,
    ) -> (Vec<ComboSuggestion>, usize) {
        let by_name = self.menu_lookup_by_name(outlet_id);
        let mut baskets: Vec<Vec<String>> = Vec::new();
        for o in self.orders.values() {
            if o.lifecycle.billing != BillingState::Paid {
                continue;
            }
            if outlet_id.is_some_and(|x| o.outlet_id != x) {
                continue;
            }
            let basket: Vec<String> = o
                .items
                .iter()
                .map(|it| {
                    by_name
                        .get(&it.item_name.trim().to_ascii_lowercase())
                        .map(|m| m.sku.trim().to_ascii_uppercase())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| slug_sku(&it.item_name))
                })
                .filter(|s| !s.is_empty())
                .collect();
            if !basket.is_empty() {
                baskets.push(basket);
            }
        }
        let pinned: Vec<(String, String)> = self
            .smart_suggestions
            .pinned_pairs
            .iter()
            .map(|p| (p.sku_a.clone(), p.sku_b.clone()))
            .collect();
        let total_baskets = baskets.len();
        let combos = compute_lift_combos(&baskets, min_support, min_lift_x100, &pinned);
        (combos, total_baskets)
    }

    // ── #76 Best & Worst Selling Dish Analysis (Live BCG Matrix) ─────────────

    fn ss_dish_analysis(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let from = query_param(req, "from");
        let to = query_param(req, "to");
        let class_f = query_param(req, "class").map(|s| s.to_ascii_lowercase());
        let limit = query_param(req, "limit")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(5)
            .clamp(1, 50);

        let by_name = self.menu_lookup_by_name(oid);
        let mut snapshots = Vec::new();
        let mut sold_skus: BTreeSet<String> = BTreeSet::new();

        for o in self.orders.values() {
            if !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &o.outlet_id, &self.rbac_policy) {
                continue;
            }
            if o.lifecycle.billing != BillingState::Paid {
                continue;
            }
            if oid.is_some_and(|x| o.outlet_id != x) {
                continue;
            }
            if from.is_some_and(|f| o.business_date.as_str() < f) || to.is_some_and(|t| o.business_date.as_str() > t) {
                continue;
            }
            for it in &o.items {
                if it.qty <= 0 {
                    continue;
                }
                let matched = by_name.get(&it.item_name.trim().to_ascii_lowercase());
                let sku = matched
                    .map(|m| m.sku.trim().to_ascii_uppercase())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| slug_sku(&it.item_name));
                let cost = matched.map(|m| m.cost_paise).unwrap_or(0);
                sold_skus.insert(sku.clone());
                snapshots.push(MenuSaleSnapshot {
                    sku,
                    name: it.item_name.clone(),
                    qty_sold: it.qty,
                    unit_price_snapshot_paise: it.unit_price_paise,
                    unit_cost_snapshot_paise: cost,
                });
            }
        }

        let all_matrix = compute_bcg_matrix(&snapshots);
        let mut bcg_counts: BTreeMap<String, usize> = BTreeMap::new();
        for e in &all_matrix {
            *bcg_counts.entry(format!("{:?}", e.class)).or_insert(0) += 1;
        }
        let matrix: Vec<_> = all_matrix
            .into_iter()
            .filter(|e| class_f.as_ref().map_or(true, |cf| format!("{:?}", e.class).to_ascii_lowercase() == *cf))
            .collect();
        let mut best_sellers = matrix.clone();
        best_sellers.sort_by(|a, b| b.qty_sold.cmp(&a.qty_sold).then(b.total_revenue_paise.cmp(&a.total_revenue_paise)));
        best_sellers.truncate(limit);

        let mut worst_sellers = matrix.clone();
        worst_sellers.sort_by(|a, b| a.qty_sold.cmp(&b.qty_sold).then(a.total_revenue_paise.cmp(&b.total_revenue_paise)));
        worst_sellers.truncate(limit);

        let mut highest_margin = matrix.clone();
        highest_margin.sort_by(|a, b| b.unit_margin_paise.cmp(&a.unit_margin_paise));
        highest_margin.truncate(limit);

        let zero_sale_items: Vec<Value> = self
            .tools
            .menu_items
            .values()
            .filter(|m| bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &m.outlet_id, &self.rbac_policy))
            .filter(|m| oid.map_or(true, |x| m.outlet_id == x))
            .filter(|m| {
                let s = m.sku.trim().to_ascii_uppercase();
                !sold_skus.contains(&s) && !sold_skus.contains(&slug_sku(&m.name))
            })
            .map(|m| {
                json!({
                    "id": m.id,
                    "sku": m.sku,
                    "name": m.name,
                    "price_paise": m.price_paise,
                    "available": self.is_menu_item_sellable(m, now),
                })
            })
            .collect();

        let total_units: i64 = matrix.iter().map(|e| e.qty_sold).sum();
        let total_revenue: i64 = matrix.iter().map(|e| e.total_revenue_paise).sum();
        let total_margin: i64 = matrix.iter().map(|e| e.unit_margin_paise * e.qty_sold).sum();

        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": oid.unwrap_or("*"),
                "from": from,
                "to": to,
                "bcg_counts": bcg_counts,
                "total_dishes_sold": matrix.len(),
                "total_units_sold": total_units,
                "total_revenue_paise": total_revenue,
                "total_margin_paise": total_margin,
                "best_sellers": best_sellers,
                "worst_sellers": worst_sellers,
                "highest_margin": highest_margin,
                "zero_sale_items": zero_sale_items,
                "bcg_matrix": matrix,
            }),
        )
    }

    // ── #77 Live Combo Suggestions & Pinned Promo Pairs ──────────────────────

    fn ss_live_combos(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let min_sup = query_param(req, "min_support")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(2)
            .max(1);
        let min_lift = query_param(req, "min_lift_x100")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(100)
            .max(1);
        let by_sku = self.menu_lookup_by_sku(oid);
        let (combos, basket_count) = self.build_live_combos(oid, min_sup, min_lift);

        let enriched: Vec<Value> = combos
            .into_iter()
            .map(|c| {
                let ia = by_sku.get(&c.sku_a);
                let ib = by_sku.get(&c.sku_b);
                let combined_price = ia.map_or(0, |m| m.price_paise) + ib.map_or(0, |m| m.price_paise);
                let discount_bps = self
                    .smart_suggestions
                    .pinned_pairs
                    .iter()
                    .find(|p| p.sku_a == c.sku_a && p.sku_b == c.sku_b)
                    .map_or(1_000, |p| p.discount_bps.clamp(0, 5_000));
                let discount_paise = (i128::from(combined_price) * i128::from(discount_bps) / 10_000) as i64;
                json!({
                    "sku_a": c.sku_a,
                    "name_a": ia.map(|m| m.name.clone()).unwrap_or_else(|| c.sku_a.clone()),
                    "sku_b": c.sku_b,
                    "name_b": ib.map(|m| m.name.clone()).unwrap_or_else(|| c.sku_b.clone()),
                    "support_count": c.support_count,
                    "lift_x100": c.lift_x100,
                    "pinned": c.pinned,
                    "combined_price_paise": combined_price,
                    "discount_bps": discount_bps,
                    "suggested_combo_price_paise": combined_price.saturating_sub(discount_paise),
                })
            })
            .collect();

        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": oid.unwrap_or("*"),
                "baskets_analyzed": basket_count,
                "count": enriched.len(),
                "combos": enriched,
            }),
        )
    }

    fn ss_list_pinned_combos(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        HttpResponse::json("200 OK", json!({
            "count": self.smart_suggestions.pinned_pairs.len(),
            "pinned_pairs": self.smart_suggestions.pinned_pairs,
        }))
    }

    fn ss_pin_combo(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let raw_a = v.get("sku_a").and_then(Value::as_str).unwrap_or("");
        let raw_b = v.get("sku_b").and_then(Value::as_str).unwrap_or("");
        let (sku_a, sku_b) = canonical_pair(raw_a, raw_b);
        if sku_a.is_empty() || sku_b.is_empty() || sku_a == sku_b {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_COMBO_PAIR" }));
        }
        if v.get("require_catalog").and_then(Value::as_bool).unwrap_or(false) {
            let by_sku = self.menu_lookup_by_sku(None);
            if !by_sku.contains_key(&sku_a) || !by_sku.contains_key(&sku_b) {
                return HttpResponse::json("404 Not Found", json!({ "error": "COMBO_SKU_NOT_FOUND" }));
            }
        }
        let discount_bps = v.get("discount_bps").and_then(Value::as_i64).unwrap_or(1_000).clamp(0, 5_000);
        let pair = PinnedComboPair {
            sku_a: sku_a.clone(),
            sku_b: sku_b.clone(),
            discount_bps,
            created_by: sess.user_id.clone(),
            created_unix: now,
        };
        self.smart_suggestions
            .pinned_pairs
            .retain(|p| !(p.sku_a == sku_a && p.sku_b == sku_b));
        self.smart_suggestions.pinned_pairs.push(pair.clone());
        self.log_audit(&sess.user_id, "ai.combo_pin", &format!("{sku_a}+{sku_b}"), "*", now, &format!("discount_bps={discount_bps}"));
        HttpResponse::json("201 Created", json!({ "pinned_pair": pair }))
    }

    fn ss_unpin_combo(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let (sku_a, sku_b) = canonical_pair(
            v.get("sku_a").and_then(Value::as_str).unwrap_or(""),
            v.get("sku_b").and_then(Value::as_str).unwrap_or(""),
        );
        let before = self.smart_suggestions.pinned_pairs.len();
        self.smart_suggestions
            .pinned_pairs
            .retain(|p| !(p.sku_a == sku_a && p.sku_b == sku_b));
        if self.smart_suggestions.pinned_pairs.len() == before {
            return HttpResponse::json("404 Not Found", json!({ "error": "PINNED_COMBO_NOT_FOUND" }));
        }
        self.log_audit(&sess.user_id, "ai.combo_unpin", &format!("{sku_a}+{sku_b}"), "*", now, "removed");
        HttpResponse::json("200 OK", json!({ "removed": format!("{sku_a}+{sku_b}") }))
    }

    // ── #78 Live Billing Upsell Suggestions ──────────────────────────────────

    fn ss_live_upsell(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let oid = v.get("outlet_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        if let Some(o) = oid {
            if !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let max_c = v.get("max_count").and_then(Value::as_u64).unwrap_or(2).clamp(1, 10) as usize;
        let by_sku = self.menu_lookup_by_sku(oid);
        let by_name = self.menu_lookup_by_name(oid);

        let mut cart_skus: Vec<String> = v
            .get("cart_skus")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_ascii_uppercase())
                    .collect()
            })
            .unwrap_or_default();
        if let Some(names) = v.get("cart_item_names").and_then(Value::as_array) {
            for n in names.iter().filter_map(Value::as_str) {
                let sku = by_name
                    .get(&n.trim().to_ascii_lowercase())
                    .map(|m| m.sku.trim().to_ascii_uppercase())
                    .unwrap_or_else(|| slug_sku(n));
                if !sku.is_empty() && !cart_skus.contains(&sku) {
                    cart_skus.push(sku);
                }
            }
        }

        let (combos, _) = self.build_live_combos(oid, 1, 100);
        // Filter out combos whose suggested target is currently unavailable or paused.
        let in_cart: BTreeSet<&str> = cart_skus.iter().map(String::as_str).collect();
        let sellable_combos: Vec<ComboSuggestion> = combos
            .into_iter()
            .filter(|c| {
                let cand = if in_cart.contains(c.sku_a.as_str()) {
                    &c.sku_b
                } else if in_cart.contains(c.sku_b.as_str()) {
                    &c.sku_a
                } else {
                    return false;
                };
                match by_sku.get(cand) {
                    Some(item) => self.is_menu_item_sellable(item, now),
                    None => by_sku.is_empty(),
                }
            })
            .collect();

        let picked = suggest_cart_upsells(&cart_skus, &sellable_combos, max_c);
        let suggestions: Vec<Value> = picked
            .into_iter()
            .map(|sku| {
                let meta = sellable_combos
                    .iter()
                    .find(|c| c.sku_a == sku || c.sku_b == sku);
                let item = by_sku.get(&sku);
                json!({
                    "sku": sku,
                    "item_id": item.map(|m| m.id.clone()),
                    "name": item.map(|m| m.name.clone()).unwrap_or_else(|| sku.clone()),
                    "price_paise": item.map(|m| m.price_paise),
                    "reason": if meta.is_some_and(|m| m.pinned) { "pinned_combo" } else { "co_ordered" },
                    "lift_x100": meta.map_or(100, |m| m.lift_x100),
                })
            })
            .collect();

        HttpResponse::json(
            "200 OK",
            json!({
                "cart_skus": cart_skus,
                "pricing_source": "server_catalog_only",
                "upsells": suggestions,
            }),
        )
    }

    // ── #79 Live Stock-Out Prediction & Auto-Disable (Auto-86) ───────────────

    fn compute_ingredient_weekly_samples(&self, ing_id: &str, now: u64) -> Vec<i64> {
        let mut buckets = [0i64; 6];
        for mv in &self.tools.stock_movements {
            if mv.ingredient_id != ing_id || mv.qty_delta_milli >= 0 {
                continue;
            }
            let age_secs = now.saturating_sub(mv.timestamp_unix);
            let week_idx = (age_secs / (7 * 86_400)) as usize;
            if week_idx < 6 {
                buckets[week_idx] += mv.qty_delta_milli.saturating_abs();
            }
        }
        buckets.into_iter().filter(|&v| v > 0).collect()
    }

    fn ss_live_stockout(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let oid = query_param(req, "outlet_id");
        if let Some(o) = oid {
            if !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let warn_hours = query_param(req, "warn_hours")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(48)
            .clamp(1, 720);

        let active_kds_tickets = self
            .orders
            .values()
            .filter(|o| oid.map_or(true, |x| o.outlet_id == x))
            .filter(|o| matches!(o.lifecycle.billing, BillingState::Unpaid | BillingState::BillIssued))
            .count();

        let mut predictions = Vec::new();
        for ing in self.tools.ingredients.values() {
            if oid.is_some_and(|x| ing.outlet_id != x) {
                continue;
            }
            let samples = self.compute_ingredient_weekly_samples(&ing.id, now);
            let eta_hours = stockout_eta_hours(ing.stock_milli, &samples);
            let basis = if ing.stock_milli <= 0 {
                "out_of_stock"
            } else if !samples.is_empty() {
                "movement_history"
            } else {
                "no_usage_history"
            };
            let severity = if ing.stock_milli <= 0 || eta_hours.is_some_and(|h| h <= 24) {
                "critical"
            } else if ing.stock_milli <= ing.alert_milli || eta_hours.is_some_and(|h| h <= warn_hours) {
                "warning"
            } else {
                "healthy"
            };
            let affected_items: Vec<Value> = self
                .tools
                .menu_items
                .values()
                .filter(|m| m.outlet_id == ing.outlet_id && m.recipe.iter().any(|r| r.ingredient_id == ing.id))
                .map(|m| json!({ "id": m.id, "sku": m.sku, "name": m.name, "available": self.is_menu_item_sellable(m, now) }))
                .collect();
            predictions.push(json!({
                "ingredient_id": ing.id,
                "outlet_id": ing.outlet_id,
                "sku": ing.sku,
                "name": ing.name,
                "stock_milli": ing.stock_milli,
                "alert_milli": ing.alert_milli,
                "weekly_samples_milli": samples,
                "eta_hours": eta_hours,
                "basis": basis,
                "severity": severity,
                "affected_items": affected_items,
            }));
        }
        predictions.sort_by(|a, b| {
            let rank = |v: &Value| match v.get("severity").and_then(Value::as_str) {
                Some("critical") => 0,
                Some("warning") => 1,
                _ => 2,
            };
            rank(a).cmp(&rank(b)).then_with(|| {
                a.get("eta_hours")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::MAX)
                    .cmp(&b.get("eta_hours").and_then(Value::as_u64).unwrap_or(u64::MAX))
            })
        });

        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": oid.unwrap_or("*"),
                "warn_hours": warn_hours,
                "active_kds_tickets": active_kds_tickets,
                "count": predictions.len(),
                "predictions": predictions,
            }),
        )
    }

    fn ss_apply_auto_86(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        if !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let max_kds_tickets = v.get("max_kds_tickets").and_then(Value::as_u64).unwrap_or(15) as usize;
        let min_stock_milli = v.get("min_stock_milli").and_then(Value::as_i64).unwrap_or(0);
        let use_alert_threshold = v.get("use_alert_threshold").and_then(Value::as_bool).unwrap_or(false);
        let pause_duration_secs = v.get("pause_duration_secs").and_then(Value::as_u64).unwrap_or(3_600).clamp(60, 86_400);
        let dry_run = v.get("dry_run").and_then(Value::as_bool).unwrap_or(false);

        let active_kds_tickets = self
            .orders
            .values()
            .filter(|o| o.outlet_id == outlet_id)
            .filter(|o| matches!(o.lifecycle.billing, BillingState::Unpaid | BillingState::BillIssued))
            .count();

        let stocks: Vec<(String, i64)> = self
            .tools
            .ingredients
            .values()
            .filter(|i| i.outlet_id == outlet_id)
            .map(|i| {
                let effective = if use_alert_threshold {
                    i.stock_milli - i.alert_milli
                } else {
                    i.stock_milli
                };
                (i.id.clone(), effective)
            })
            .collect();

        let threshold = if use_alert_threshold { 0 } else { min_stock_milli };
        let decision = evaluate_auto_86(active_kds_tickets, max_kds_tickets, &stocks, threshold);
        let low_ing_ids: BTreeSet<String> = decision.unavailable_skus.iter().cloned().collect();

        let affected_item_ids: Vec<(String, String)> = self
            .tools
            .menu_items
            .values()
            .filter(|m| m.outlet_id == outlet_id)
            .filter(|m| m.recipe.iter().any(|r| low_ing_ids.contains(&r.ingredient_id)))
            .map(|m| (m.id.clone(), m.sku.clone()))
            .collect();

        let resume_at = now.saturating_add(pause_duration_secs);
        let mut disabled_ids = Vec::new();
        let mut disabled_skus = Vec::new();

        if !dry_run && !affected_item_ids.is_empty() {
            for (item_id, sku) in &affected_item_ids {
                if let Some(m) = self.tools.menu_items.get_mut(item_id) {
                    m.available = false;
                    m.paused_until_unix = Some(resume_at);
                    m.updated_unix = now;
                }
                self.phase3
                    .dish_pauses
                    .pause(item_id, &decision.reason, resume_at);
                disabled_ids.push(item_id.clone());
                disabled_skus.push(sku.clone());
            }
            let ck = menu_cache_key(&outlet_id);
            *self.menu_cache.entry(ck).or_insert(1) += 1;

            let ev = Auto86EventRecord {
                id: format!("A86-{}", new_uuid_v7().to_ascii_uppercase()),
                outlet_id: outlet_id.clone(),
                actor_id: sess.user_id.clone(),
                pause_new_orders: decision.pause_new_orders,
                disabled_item_ids: disabled_ids.clone(),
                disabled_skus: disabled_skus.clone(),
                resume_at_unix: resume_at,
                reason: decision.reason.clone(),
                created_unix: now,
            };
            self.smart_suggestions.auto_86_events.push(ev);
            if self.smart_suggestions.auto_86_events.len() > MAX_AUTO_86_EVENTS {
                let drop_n = self.smart_suggestions.auto_86_events.len() - MAX_AUTO_86_EVENTS;
                self.smart_suggestions.auto_86_events.drain(0..drop_n);
            }
            self.log_audit(
                &sess.user_id,
                "ai.auto_86_apply",
                &outlet_id,
                &outlet_id,
                now,
                &format!("disabled={}", disabled_ids.len()),
            );
        } else {
            for (item_id, sku) in &affected_item_ids {
                disabled_ids.push(item_id.clone());
                disabled_skus.push(sku.clone());
            }
        }

        HttpResponse::json(
            "200 OK",
            json!({
                "outlet_id": outlet_id,
                "dry_run": dry_run,
                "decision": decision,
                "low_ingredient_ids": low_ing_ids,
                "disabled_item_ids": disabled_ids,
                "disabled_skus": disabled_skus,
                "resume_at_unix": resume_at,
                "menu_cache_version": self.menu_cache.get(&menu_cache_key(&outlet_id)).copied().unwrap_or(1),
            }),
        )
    }

    fn ss_restore_auto_86(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        if !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let target_ids: Vec<String> = if let Some(ev_id) = v.get("event_id").and_then(Value::as_str) {
            match self.smart_suggestions.auto_86_events.iter().find(|e| e.id == ev_id) {
                Some(ev) => ev.disabled_item_ids.clone(),
                None => return HttpResponse::json("404 Not Found", json!({ "error": "AUTO_86_EVENT_NOT_FOUND" })),
            }
        } else if let Some(arr) = v.get("item_ids").and_then(Value::as_array) {
            arr.iter().filter_map(Value::as_str).map(str::to_owned).collect()
        } else {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "EVENT_ID_OR_ITEM_IDS_REQUIRED" }));
        };
        let mut restored = Vec::new();
        for id in &target_ids {
            if let Some(m) = self.tools.menu_items.get_mut(id) {
                if m.outlet_id == outlet_id {
                    m.available = true;
                    m.paused_until_unix = None;
                    m.updated_unix = now;
                    self.phase3.dish_pauses.unpause(id);
                    restored.push(id.clone());
                }
            }
        }
        if !restored.is_empty() {
            let ck = menu_cache_key(&outlet_id);
            *self.menu_cache.entry(ck).or_insert(1) += 1;
        }
        self.log_audit(&sess.user_id, "ai.auto_86_restore", &outlet_id, &outlet_id, now, &format!("restored={}", restored.len()));
        HttpResponse::json("200 OK", json!({ "outlet_id": outlet_id, "restored_count": restored.len(), "restored_item_ids": restored }))
    }

    fn ss_auto_86_history(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let oid = query_param(req, "outlet_id");
        let events: Vec<_> = self
            .smart_suggestions
            .auto_86_events
            .iter()
            .filter(|e| oid.map_or(true, |x| e.outlet_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": events.len(), "events": events }))
    }

    // ── #80 Multi-Item EN / HI / Hinglish Voice Order Resolver ───────────────

    fn match_catalog_item(&self, hint: &str, outlet_id: Option<&str>) -> Option<MenuItemRow> {
        let normalized = normalize_hindi_aliases(hint);
        if normalized.is_empty() {
            return None;
        }
        let candidates: Vec<&MenuItemRow> = self
            .tools
            .menu_items
            .values()
            .filter(|m| outlet_id.map_or(true, |o| m.outlet_id == o))
            .collect();
        // Exact SKU or name match first.
        if let Some(m) = candidates.iter().find(|m| {
            m.name.eq_ignore_ascii_case(&normalized) || m.sku.eq_ignore_ascii_case(&normalized)
        }) {
            return Some((*m).clone());
        }
        // Substring match (either direction) preferring shortest exact-containing dish name.
        let mut subs: Vec<&&MenuItemRow> = candidates
            .iter()
            .filter(|m| {
                let n = m.name.to_ascii_lowercase();
                n.contains(&normalized) || normalized.contains(&n)
            })
            .collect();
        subs.sort_by_key(|m| m.name.len());
        subs.first().map(|m| (**m).clone())
    }

    fn normalize_hindi_numerals(clause: &str) -> String {
        let map: &[(&str, &str)] = &[
            ("एक", "1"), ("दो", "2"), ("तीन", "3"), ("चार", "4"),
            ("पाँच", "5"), ("पांच", "5"), ("छह", "6"), ("सात", "7"),
            ("आठ", "8"), ("नौ", "9"), ("दस", "10"),
        ];
        let mut s = clause.to_owned();
        for (hi, num) in map {
            s = s.replace(hi, num);
        }
        s
    }

    fn ss_voice_stats(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        HttpResponse::json("200 OK", json!({
            "voice_orders_parsed": self.smart_suggestions.voice_orders_parsed,
            "supported_languages": ["en", "hi", "hinglish"],
            "pricing_source": "server_catalog_only",
        }))
    }

    fn ss_voice_order(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let utterance = v.get("utterance").and_then(Value::as_str).unwrap_or("").trim();
        if utterance.is_empty() || utterance.len() > 500 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_UTTERANCE" }));
        }
        let oid = v.get("outlet_id").and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        if let Some(o) = oid {
            if !bhojantra_core::rbac::can_access_outlet(sess.role, &sess.assigned_outlets, o, &self.rbac_policy) {
                return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
            }
        }
        let lang = detect_language_hint(utterance);
        let clauses = split_voice_clauses(utterance);

        let mut parsed_actions = Vec::new();
        let mut matched_items = Vec::new();
        let mut unmatched_hints = Vec::new();
        let mut draft_lines: Vec<crate::backends::OrderLineDto> = Vec::new();
        let mut cart_taxable = 0i64;
        let mut cart_cgst = 0i64;
        let mut cart_sgst = 0i64;
        let mut cart_total = 0i64;

        for clause in &clauses {
            let norm_clause = Self::normalize_hindi_numerals(clause);
            let act = parse_voice_intent(&norm_clause);
            parsed_actions.push(act.clone());
            match act {
                VoiceIntentAction::AddItem { ref item_hint, qty } => {
                    let qty = qty.clamp(1, 50);
                    if let Some(item) = self.match_catalog_item(item_hint, oid) {
                        let sellable = self.is_menu_item_sellable(&item, now);
                        let line_sub = item.price_paise.saturating_mul(i64::from(qty));
                        let gst = compute_gst_paise(line_sub, item.tax_bps, false);
                        if sellable {
                            cart_taxable += gst.taxable_paise;
                            cart_cgst += gst.cgst_paise;
                            cart_sgst += gst.sgst_paise;
                            cart_total += gst.grand_total_paise;
                            draft_lines.push(crate::backends::OrderLineDto {
                                item_name: item.name.clone(),
                                station: "hot".to_owned(),
                                notes: "voice-order".to_owned(),
                                unit_price_paise: item.price_paise,
                                modifiers_paise: Vec::new(),
                                qty: i64::from(qty),
                                discount_bps: 0,
                                discount_flat_paise: 0,
                                tax_bps: item.tax_bps,
                                tax_inclusive: false,
                            });
                        }
                        matched_items.push(json!({
                            "action": "add_item",
                            "item_id": item.id,
                            "sku": item.sku,
                            "name": item.name,
                            "qty": qty,
                            "unit_price_paise": item.price_paise,
                            "tax_bps": item.tax_bps,
                            "line_total_paise": gst.grand_total_paise,
                            "available": sellable,
                            "unavailable_or_paused": !sellable,
                        }));
                    } else {
                        unmatched_hints.push(item_hint.clone());
                    }
                }
                VoiceIntentAction::AskPrice { ref item_hint } => {
                    if let Some(item) = self.match_catalog_item(item_hint, oid) {
                        matched_items.push(json!({
                            "action": "ask_price",
                            "item_id": item.id,
                            "sku": item.sku,
                            "name": item.name,
                            "unit_price_paise": item.price_paise,
                            "available": self.is_menu_item_sellable(&item, now),
                        }));
                    } else {
                        unmatched_hints.push(item_hint.clone());
                    }
                }
                VoiceIntentAction::RemoveItem { ref item_hint } => {
                    if let Some(item) = self.match_catalog_item(item_hint, oid) {
                        matched_items.push(json!({
                            "action": "remove_item",
                            "item_id": item.id,
                            "sku": item.sku,
                            "name": item.name,
                        }));
                    } else {
                        unmatched_hints.push(item_hint.clone());
                    }
                }
                VoiceIntentAction::Checkout => {}
                VoiceIntentAction::Unknown { ref raw } => {
                    if !raw.is_empty() {
                        unmatched_hints.push(raw.clone());
                    }
                }
            }
        }

        self.smart_suggestions.voice_orders_parsed = self.smart_suggestions.voice_orders_parsed.saturating_add(1);
        let create_draft = v.get("create_draft_order").and_then(Value::as_bool).unwrap_or(false);
        let mut draft_order_id = None;
        if create_draft {
            if draft_lines.is_empty() {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "NO_SELLABLE_ITEMS", "unmatched_hints": unmatched_hints }));
            }
            let target_oid = oid.unwrap_or("out-main");
            let sub_req = HttpRequest {
                method: "POST".to_owned(),
                path: "/v1/orders".to_owned(),
                query: String::new(),
                headers: req.headers.clone(),
                body: serde_json::to_vec(&json!({
                    "outlet_id": target_oid,
                    "payment_method": "cash",
                    "items": draft_lines,
                })).unwrap_or_default(),
            };
            let created = self.dispatch_at(&sub_req, now);
            if created.status == "201 Created" {
                draft_order_id = serde_json::from_str::<Value>(&created.body)
                    .ok()
                    .and_then(|j| j["order"]["id"].as_str().map(str::to_owned));
            }
        }

        HttpResponse::json(
            "200 OK",
            json!({
                "language_hint": lang,
                "pricing_source": "server_catalog_only",
                "actions": parsed_actions,
                "matched_items": matched_items,
                "unmatched_hints": unmatched_hints,
                "draft_order_id": draft_order_id,
                "cart_preview": {
                    "taxable_paise": cart_taxable,
                    "cgst_paise": cart_cgst,
                    "sgst_paise": cart_sgst,
                    "grand_total_paise": cart_total,
                },
                "voice_orders_parsed": self.smart_suggestions.voice_orders_parsed,
            }),
        )
    }
}
