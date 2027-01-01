//! Feature #16 Hardened Tax Rules Engine (dispatched ahead of `dispatch_menu_rules`):
//! - Fixes tax CRUD (`PUT/PATCH` validates duplicate titles, updates `is_vat`/`is_fixed`/
//!   `fixed_amount_paise`/`tax_code`, protects sole default, rejects conflicting flags,
//!   bumps `menu_cache` across outlets, blocks delete when referenced by items or rules).
//! - Fixes `POST /v1/catalog/taxes/preview` (supports fixed flat tax × qty, single-line VAT,
//!   intra-state CGST+SGST, inter-state IGST override, inclusive/exclusive mode override).
//! - Adds `GET /v1/catalog/taxes/pos` (POS-safe projection omitting internal `tax_code`).
//! - Adds `GET /v1/catalog/taxes/regimes` + `GET/PUT/PATCH /v1/catalog/taxes/branch/{outlet_id}`
//!   (multi-region regimes: `INDIA_GST`, `US_SALES_TAX`, `EU_VAT`, `ES_IVA`, `CUSTOM`).
//! - Adds priority + specificity conditional assignment rules (`GET/POST /v1/catalog/taxes/assignments`,
//!   `DELETE /v1/catalog/taxes/assignments/{id}`, `POST /v1/catalog/taxes/resolve`) with
//!   date-window overlap conflict detection (`409 CONFLICTING_TAX_RULE`).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{query_param, TaxRuleRow};
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::ledger_math::new_uuid_v7;
use bhojantra_core::security::compute_gst_paise;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaxRegimePreset {
    pub regime: &'static str,
    pub display_name: &'static str,
    pub default_mode: &'static str,
    pub tax_label: &'static str,
    pub tax_id_label: &'static str,
    pub split_cgst_sgst: bool,
    pub example_rates: &'static str,
    pub default_country: &'static str,
}

pub const TAX_REGIME_PRESETS: [TaxRegimePreset; 5] = [
    TaxRegimePreset {
        regime: "INDIA_GST",
        display_name: "India — GST",
        default_mode: "INCLUSIVE",
        tax_label: "GST",
        tax_id_label: "GSTIN",
        split_cgst_sgst: true,
        example_rates: "5% / 12% / 18% (typical restaurant slabs)",
        default_country: "IN",
    },
    TaxRegimePreset {
        regime: "US_SALES_TAX",
        display_name: "United States — Sales Tax",
        default_mode: "EXCLUSIVE",
        tax_label: "Sales Tax",
        tax_id_label: "Sales Tax / EIN",
        split_cgst_sgst: false,
        example_rates: "Varies by state/city — commonly 6-10%",
        default_country: "US",
    },
    TaxRegimePreset {
        regime: "EU_VAT",
        display_name: "European Union — VAT",
        default_mode: "INCLUSIVE",
        tax_label: "VAT",
        tax_id_label: "VAT No.",
        split_cgst_sgst: false,
        example_rates: "Reduced hospitality rate (e.g. 10%)",
        default_country: "DE",
    },
    TaxRegimePreset {
        regime: "ES_IVA",
        display_name: "Spain — IVA",
        default_mode: "INCLUSIVE",
        tax_label: "IVA",
        tax_id_label: "Tax ID",
        split_cgst_sgst: false,
        example_rates: "10% hospitality / 21% general",
        default_country: "ES",
    },
    TaxRegimePreset {
        regime: "CUSTOM",
        display_name: "Custom",
        default_mode: "INCLUSIVE",
        tax_label: "Tax",
        tax_id_label: "Tax ID",
        split_cgst_sgst: false,
        example_rates: "Set per menu item",
        default_country: "IN",
    },
];

fn find_regime(code: &str) -> Option<&'static TaxRegimePreset> {
    let upper = code.trim().to_ascii_uppercase();
    TAX_REGIME_PRESETS.iter().find(|p| p.regime == upper)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchTaxSettings {
    pub outlet_id: String,
    pub regime: String,
    pub tax_mode: String, // INCLUSIVE | EXCLUSIVE
    pub tax_label_override: Option<String>,
    pub tax_id: String,
    pub home_state: String,
    pub default_tax_id: Option<String>,
    pub updated_unix: u64,
}

impl BranchTaxSettings {
    pub fn default_for(outlet_id: &str) -> Self {
        Self {
            outlet_id: outlet_id.to_owned(),
            regime: "INDIA_GST".to_owned(),
            tax_mode: "EXCLUSIVE".to_owned(),
            tax_label_override: None,
            tax_id: String::new(),
            home_state: String::new(),
            default_tax_id: None,
            updated_unix: 0,
        }
    }

    pub fn effective_label(&self) -> String {
        if let Some(ref ov) = self.tax_label_override {
            let t = ov.trim();
            if !t.is_empty() {
                return t.to_owned();
            }
        }
        find_regime(&self.regime)
            .map(|r| r.tax_label.to_owned())
            .unwrap_or_else(|| "Tax".to_owned())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaxAssignmentRule {
    pub id: String,
    pub tax_type: String, // Sales | Purchase
    pub tax_id: String,
    pub outlet_id: String,
    pub billing_state: String,
    pub shipping_state: String,
    pub customer_group: String,
    pub supplier_group: String,
    pub tax_category: String,
    pub valid_from: Option<String>, // YYYY-MM-DD
    pub valid_to: Option<String>,   // YYYY-MM-DD
    pub priority: i32,
    pub active: bool,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaxRulesExtState {
    pub branch_settings: BTreeMap<String, BranchTaxSettings>,
    pub assignments: BTreeMap<String, TaxAssignmentRule>,
}

impl TaxRulesExtState {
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

fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn date_ranges_overlap(
    a_from: Option<&str>,
    a_to: Option<&str>,
    b_from: Option<&str>,
    b_to: Option<&str>,
) -> bool {
    // Open-ended bounds treated as unbounded past/future.
    let start_before_end = match (a_from, b_to) {
        (Some(af), Some(bt)) => af <= bt,
        _ => true,
    };
    let other_before_end = match (b_from, a_to) {
        (Some(bf), Some(at)) => bf <= at,
        _ => true,
    };
    start_before_end && other_before_end
}

fn compute_rule_breakup(
    t: &TaxRuleRow,
    unit_amount_paise: i64,
    qty: i64,
    inclusive_override: Option<bool>,
    inter_state_override: Option<bool>,
    regime_splits_cgst_sgst: bool,
) -> Value {
    let qty_c = qty.clamp(1, 10_000);
    let line_amount = unit_amount_paise.max(0).saturating_mul(qty_c);
    let inclusive = inclusive_override.unwrap_or(t.inclusive);
    let inter_state = inter_state_override.unwrap_or(t.is_inter_state_igst);

    if t.is_fixed {
        let total_tax = t.fixed_amount_paise.max(0).saturating_mul(qty_c);
        let taxable = if inclusive {
            line_amount.saturating_sub(total_tax)
        } else {
            line_amount
        };
        let gross = if inclusive {
            line_amount
        } else {
            line_amount.saturating_add(total_tax)
        };
        return json!({
            "tax_id": t.id,
            "title": t.title,
            "mode": if t.is_vat { "FIXED_VAT" } else { "FIXED" },
            "qty": qty_c,
            "rate_bps": t.rate_bps,
            "fixed_amount_paise": t.fixed_amount_paise,
            "inclusive": inclusive,
            "inter_state": inter_state,
            "taxable_paise": taxable,
            "cgst_paise": 0,
            "sgst_paise": 0,
            "igst_paise": 0,
            "vat_paise": if t.is_vat { total_tax } else { 0 },
            "fixed_tax_paise": if t.is_vat { 0 } else { total_tax },
            "total_tax_paise": total_tax,
            "gross_paise": gross,
        });
    }

    let g = compute_gst_paise(line_amount, t.rate_bps, inclusive);
    let (cgst, sgst, igst, vat) = if t.is_vat || !regime_splits_cgst_sgst {
        (0, 0, 0, g.total_tax_paise)
    } else if inter_state {
        (0, 0, g.total_tax_paise, 0)
    } else {
        (g.cgst_paise, g.sgst_paise, 0, 0)
    };
    json!({
        "tax_id": t.id,
        "title": t.title,
        "mode": if t.is_vat { "VAT" } else if inter_state { "IGST" } else if regime_splits_cgst_sgst { "CGST_SGST" } else { "SINGLE_TAX" },
        "qty": qty_c,
        "rate_bps": t.rate_bps,
        "inclusive": inclusive,
        "inter_state": inter_state,
        "taxable_paise": g.taxable_paise,
        "cgst_paise": cgst,
        "sgst_paise": sgst,
        "igst_paise": igst,
        "vat_paise": vat,
        "fixed_tax_paise": 0,
        "total_tax_paise": g.total_tax_paise,
        "gross_paise": g.taxable_paise + g.total_tax_paise,
    })
}

impl ServerState {
    fn bump_all_menu_caches(&mut self) {
        let outlet_ids: Vec<String> = self.outlets.keys().cloned().collect();
        for oid in outlet_ids {
            let ck = menu_cache_key(&oid);
            *self.menu_cache.entry(ck).or_insert(1) += 1;
        }
    }

    fn require_tax_admin(&self, req: &HttpRequest, now: u64) -> Result<crate::auth::SessionRecord, HttpResponse> {
        let (_, sess) = self.require_auth(req, now)?;
        if !sess.role.is_super() && !sess.role.can("tax_configuration") {
            return Err(HttpResponse::json("403 Forbidden", json!({ "error": "TAX_ADMIN_REQUIRED" })));
        }
        Ok(sess)
    }

    fn resolve_default_tax_id(&self, outlet_id: Option<&str>) -> Option<String> {
        if let Some(oid) = outlet_id {
            if let Some(pref) = self
                .tax_rules_ext
                .branch_settings
                .get(oid)
                .and_then(|b| b.default_tax_id.clone())
            {
                if self.tools.tax_rules.contains_key(&pref) {
                    return Some(pref);
                }
            }
        }
        self.tools
            .tax_rules
            .values()
            .find(|t| t.is_default)
            .or_else(|| self.tools.tax_rules.get("gst-5"))
            .or_else(|| self.tools.tax_rules.values().next())
            .map(|t| t.id.clone())
    }

    pub(crate) fn dispatch_tax_rules_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        let resp = match (m, p) {
            ("GET", "/v1/catalog/taxes") => self.txe_list(req, now),
            ("POST", "/v1/catalog/taxes") => self.txe_create(req, now),
            ("GET", "/v1/catalog/taxes/pos") => self.txe_list_pos(req, now),
            ("GET", "/v1/catalog/taxes/regimes") => self.txe_list_regimes(req, now),
            ("POST", "/v1/catalog/taxes/preview") => self.txe_preview(req, now),
            ("GET", "/v1/catalog/taxes/assignments") => self.txe_list_assignments(req, now),
            ("POST", "/v1/catalog/taxes/assignments") => self.txe_create_assignment(req, now),
            ("POST", "/v1/catalog/taxes/resolve") => self.txe_resolve(req, now),
            _ => {
                if let Some(oid) = p.strip_prefix("/v1/catalog/taxes/branch/") {
                    if !oid.is_empty() && !oid.contains('/') {
                        return match m {
                            "GET" => Some(self.txe_get_branch(req, oid, now)),
                            "PUT" | "PATCH" => Some(self.txe_set_branch(req, oid, now)),
                            _ => None,
                        };
                    }
                }
                if let Some(id) = p.strip_prefix("/v1/catalog/taxes/assignments/") {
                    if !id.is_empty() && !id.contains('/') && m == "DELETE" {
                        return Some(self.txe_delete_assignment(req, id, now));
                    }
                }
                if let Some(id) = p.strip_prefix("/v1/catalog/taxes/") {
                    if !id.is_empty()
                        && !id.contains('/')
                        && !matches!(id, "pos" | "regimes" | "preview" | "assignments" | "resolve" | "branch")
                    {
                        return match m {
                            "GET" => Some(self.txe_show(req, id, now)),
                            "PUT" | "PATCH" => Some(self.txe_update(req, id, now)),
                            "DELETE" => Some(self.txe_delete(req, id, now)),
                            _ => None,
                        };
                    }
                }
                return None;
            }
        };
        Some(resp)
    }

    // ── Tax Rule Listing / POS View / Show ───────────────────────────────────

    fn txe_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let kind_f = query_param(req, "kind").map(|s| s.to_ascii_lowercase());
        let search_f = query_param(req, "search").map(|s| s.trim().to_ascii_lowercase());
        let list: Vec<&TaxRuleRow> = self
            .tools
            .tax_rules
            .values()
            .filter(|t| match kind_f.as_deref() {
                Some("gst") => !t.is_vat && !t.is_inter_state_igst && !t.is_fixed,
                Some("igst") => t.is_inter_state_igst,
                Some("vat") => t.is_vat,
                Some("fixed") => t.is_fixed,
                Some("inclusive") => t.inclusive,
                Some("exclusive") => !t.inclusive,
                _ => true,
            })
            .filter(|t| {
                search_f.as_deref().map_or(true, |q| {
                    t.title.to_ascii_lowercase().contains(q)
                        || t.tax_code.to_ascii_lowercase().contains(q)
                })
            })
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "count": list.len(),
                "default_tax_id": self.resolve_default_tax_id(query_param(req, "outlet_id")),
                "taxes": list,
            }),
        )
    }

    fn txe_list_pos(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let taxes: Vec<Value> = self
            .tools
            .tax_rules
            .values()
            .map(|t| {
                json!({
                    "id": t.id,
                    "title": t.title,
                    "rate_bps": t.rate_bps,
                    "inclusive": t.inclusive,
                    "is_inter_state_igst": t.is_inter_state_igst,
                    "is_vat": t.is_vat,
                    "is_fixed": t.is_fixed,
                    "fixed_amount_paise": t.fixed_amount_paise,
                    "is_default": t.is_default,
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": taxes.len(), "taxes": taxes }))
    }

    fn txe_show(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Some(t) = self.tools.tax_rules.get(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_NOT_FOUND" }));
        };
        let linked_items = self
            .tools
            .menu_items
            .values()
            .filter(|m| m.tax_bps == t.rate_bps)
            .count();
        let linked_assignments = self
            .tax_rules_ext
            .assignments
            .values()
            .filter(|a| a.tax_id == id)
            .count();
        HttpResponse::json(
            "200 OK",
            json!({
                "tax": t,
                "linked_items_same_rate": linked_items,
                "linked_assignments": linked_assignments,
            }),
        )
    }

    // ── Hardened Tax Rule CRUD ───────────────────────────────────────────────

    fn txe_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let sess = match self.require_tax_admin(req, now) {
            Ok(s) => s,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let title = clean(
            v.get("title")
                .or_else(|| v.get("tax_title"))
                .and_then(Value::as_str)
                .unwrap_or(""),
            50,
        );
        if title.len() < 2 {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_TITLE_REQUIRED" }));
        }
        if self
            .tools
            .tax_rules
            .values()
            .any(|t| t.title.eq_ignore_ascii_case(&title))
        {
            return HttpResponse::json("409 Conflict", json!({ "error": "TAX_TITLE_EXISTS" }));
        }
        let is_fixed = v.get("is_fixed").and_then(Value::as_bool).unwrap_or(false);
        let is_vat = v.get("is_vat").and_then(Value::as_bool).unwrap_or(false);
        let is_igst = v
            .get("is_inter_state_igst")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_vat && is_igst {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "VAT_AND_IGST_MUTUALLY_EXCLUSIVE" }),
            );
        }
        let rate_bps = v.get("rate_bps").and_then(Value::as_i64).unwrap_or(if is_fixed { 0 } else { 500 });
        if !(0..=2_800).contains(&rate_bps) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_BPS_OUT_OF_RANGE" }));
        }
        let fixed_amount_paise = v.get("fixed_amount_paise").and_then(Value::as_i64).unwrap_or(0);
        if is_fixed && fixed_amount_paise <= 0 {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "FIXED_AMOUNT_MUST_BE_POSITIVE" }),
            );
        }
        let id = format!("tax-{}", new_uuid_v7());
        let row = TaxRuleRow {
            id: id.clone(),
            title,
            rate_bps,
            inclusive: v.get("inclusive").and_then(Value::as_bool).unwrap_or(false),
            is_inter_state_igst: is_igst,
            is_vat,
            is_fixed,
            fixed_amount_paise: fixed_amount_paise.max(0),
            tax_code: clean(v.get("tax_code").and_then(Value::as_str).unwrap_or(""), 32),
            is_default: v.get("is_default").and_then(Value::as_bool).unwrap_or(false),
            updated_unix: now,
        };
        if row.is_default {
            for t in self.tools.tax_rules.values_mut() {
                t.is_default = false;
            }
        }
        self.tools.tax_rules.insert(id.clone(), row.clone());
        self.bump_all_menu_caches();
        self.log_audit(&sess.user_id, "catalog.tax_create", &id, "global", now, &row.title);
        HttpResponse::json("201 Created", json!({ "tax": row }))
    }

    fn txe_update(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let sess = match self.require_tax_admin(req, now) {
            Ok(s) => s,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(mut t) = self.tools.tax_rules.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_NOT_FOUND" }));
        };
        if let Some(rt) = v.get("title").or_else(|| v.get("tax_title")).and_then(Value::as_str) {
            let next_title = clean(rt, 50);
            if next_title.len() < 2 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_TITLE_REQUIRED" }));
            }
            if self
                .tools
                .tax_rules
                .values()
                .any(|o| o.id != id && o.title.eq_ignore_ascii_case(&next_title))
            {
                return HttpResponse::json("409 Conflict", json!({ "error": "TAX_TITLE_EXISTS" }));
            }
            t.title = next_title;
        }
        if let Some(rb) = v.get("rate_bps").and_then(Value::as_i64) {
            if !(0..=2_800).contains(&rb) {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "TAX_BPS_OUT_OF_RANGE" }));
            }
            t.rate_bps = rb;
        }
        if let Some(inc) = v.get("inclusive").and_then(Value::as_bool) {
            t.inclusive = inc;
        }
        if let Some(ig) = v.get("is_inter_state_igst").and_then(Value::as_bool) {
            t.is_inter_state_igst = ig;
        }
        if let Some(vat) = v.get("is_vat").and_then(Value::as_bool) {
            t.is_vat = vat;
        }
        if t.is_vat && t.is_inter_state_igst {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "VAT_AND_IGST_MUTUALLY_EXCLUSIVE" }),
            );
        }
        if let Some(fix) = v.get("is_fixed").and_then(Value::as_bool) {
            t.is_fixed = fix;
        }
        if let Some(fa) = v.get("fixed_amount_paise").and_then(Value::as_i64) {
            t.fixed_amount_paise = fa.max(0);
        }
        if t.is_fixed && t.fixed_amount_paise <= 0 {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "FIXED_AMOUNT_MUST_BE_POSITIVE" }),
            );
        }
        if let Some(code) = v.get("tax_code").and_then(Value::as_str) {
            t.tax_code = clean(code, 32);
        }
        if let Some(def) = v.get("is_default").and_then(Value::as_bool) {
            if !def && t.is_default {
                let other_default = self.tools.tax_rules.values().any(|o| o.id != id && o.is_default);
                if !other_default {
                    return HttpResponse::json(
                        "409 Conflict",
                        json!({ "error": "CANNOT_UNSET_SOLE_DEFAULT_TAX" }),
                    );
                }
            }
            if def {
                for o in self.tools.tax_rules.values_mut() {
                    o.is_default = false;
                }
            }
            t.is_default = def;
        }
        t.updated_unix = now;
        self.tools.tax_rules.insert(id.to_owned(), t.clone());
        self.bump_all_menu_caches();
        self.log_audit(&sess.user_id, "catalog.tax_update", id, "global", now, &t.title);
        HttpResponse::json("200 OK", json!({ "tax": t }))
    }

    fn txe_delete(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let sess = match self.require_tax_admin(req, now) {
            Ok(s) => s,
            Err(r) => return r,
        };
        let Some(t) = self.tools.tax_rules.get(id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_NOT_FOUND" }));
        };
        if t.is_default || self.tools.tax_rules.len() <= 1 {
            return HttpResponse::json("409 Conflict", json!({ "error": "DEFAULT_TAX_CANNOT_BE_DELETED" }));
        }
        if self.tax_rules_ext.assignments.values().any(|a| a.tax_id == id) {
            return HttpResponse::json(
                "409 Conflict",
                json!({ "error": "TAX_IN_USE_BY_ASSIGNMENT_RULES" }),
            );
        }
        let other_has_rate = self
            .tools
            .tax_rules
            .values()
            .any(|x| x.id != id && x.rate_bps == t.rate_bps);
        if !other_has_rate && self.tools.menu_items.values().any(|m| m.tax_bps == t.rate_bps) {
            return HttpResponse::json("409 Conflict", json!({ "error": "TAX_IN_USE_BY_MENU_ITEMS" }));
        }
        self.tools.tax_rules.remove(id);
        self.bump_all_menu_caches();
        self.log_audit(&sess.user_id, "catalog.tax_delete", id, "global", now, &t.title);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    // ── Fixed / VAT / IGST / CGST+SGST Preview ───────────────────────────────

    fn txe_preview(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amount_paise = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let qty = v.get("qty").and_then(Value::as_i64).unwrap_or(1);
        let tax_id = v.get("tax_id").and_then(Value::as_str).unwrap_or("gst-5");
        let Some(t) = self.tools.tax_rules.get(tax_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_NOT_FOUND" }));
        };
        let inc_override = v.get("inclusive").and_then(Value::as_bool);
        let inter_override = v.get("inter_state").and_then(Value::as_bool);
        let outlet_id = v.get("outlet_id").and_then(Value::as_str);
        let splits_cgst = outlet_id
            .and_then(|o| self.tax_rules_ext.branch_settings.get(o))
            .and_then(|b| find_regime(&b.regime))
            .map_or(true, |r| r.split_cgst_sgst);
        let out = compute_rule_breakup(t, amount_paise, qty, inc_override, inter_override, splits_cgst);
        HttpResponse::json("200 OK", out)
    }

    // ── Multi-Region Tax Regimes & Branch Tax Settings ───────────────────────

    fn txe_list_regimes(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        HttpResponse::json("200 OK", json!({ "regimes": TAX_REGIME_PRESETS }))
    }

    fn txe_get_branch(&self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        if !self.outlets.contains_key(outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let s = self
            .tax_rules_ext
            .branch_settings
            .get(outlet_id)
            .cloned()
            .unwrap_or_else(|| BranchTaxSettings::default_for(outlet_id));
        let label = s.effective_label();
        let preset = find_regime(&s.regime);
        HttpResponse::json(
            "200 OK",
            json!({
                "branch_tax": s,
                "effective_label": label,
                "split_cgst_sgst": preset.map_or(true, |p| p.split_cgst_sgst),
                "tax_id_label": preset.map_or("Tax ID", |p| p.tax_id_label),
            }),
        )
    }

    fn txe_set_branch(&mut self, req: &HttpRequest, outlet_id: &str, now: u64) -> HttpResponse {
        let sess = match self.require_tax_admin(req, now) {
            Ok(s) => s,
            Err(r) => return r,
        };
        if !self.outlets.contains_key(outlet_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let mut s = self
            .tax_rules_ext
            .branch_settings
            .get(outlet_id)
            .cloned()
            .unwrap_or_else(|| BranchTaxSettings::default_for(outlet_id));
        if let Some(reg) = v.get("regime").and_then(Value::as_str) {
            let Some(preset) = find_regime(reg) else {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TAX_REGIME" }));
            };
            s.regime = preset.regime.to_owned();
            if v.get("tax_mode").is_none() {
                s.tax_mode = preset.default_mode.to_owned();
            }
        }
        if let Some(mode) = v.get("tax_mode").and_then(Value::as_str) {
            let upper = mode.trim().to_ascii_uppercase();
            if !matches!(upper.as_str(), "INCLUSIVE" | "EXCLUSIVE") {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TAX_MODE" }));
            }
            s.tax_mode = upper;
        }
        if let Some(lbl) = v.get("tax_label_override") {
            s.tax_label_override = if lbl.is_null() {
                None
            } else {
                lbl.as_str().map(|x| clean(x, 30)).filter(|x| !x.is_empty())
            };
        }
        if let Some(tid) = v.get("tax_id").and_then(Value::as_str) {
            s.tax_id = clean(tid, 50);
        }
        if let Some(hs) = v.get("home_state").and_then(Value::as_str) {
            s.home_state = clean(hs, 48).to_ascii_uppercase();
        }
        if let Some(def) = v.get("default_tax_id") {
            if def.is_null() {
                s.default_tax_id = None;
            } else if let Some(d_id) = def.as_str() {
                if !self.tools.tax_rules.contains_key(d_id) {
                    return HttpResponse::json("404 Not Found", json!({ "error": "DEFAULT_TAX_NOT_FOUND" }));
                }
                s.default_tax_id = Some(d_id.to_owned());
            }
        }
        s.updated_unix = now;
        let label = s.effective_label();
        self.tax_rules_ext.branch_settings.insert(outlet_id.to_owned(), s.clone());
        let ck = menu_cache_key(outlet_id);
        *self.menu_cache.entry(ck).or_insert(1) += 1;
        self.log_audit(&sess.user_id, "catalog.tax_branch_update", outlet_id, outlet_id, now, &s.regime);
        HttpResponse::json("200 OK", json!({ "branch_tax": s, "effective_label": label }))
    }

    // ── Conditional Priority + Specificity Tax Assignment Rules ──────────────

    fn txe_list_assignments(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let type_f = query_param(req, "tax_type");
        let list: Vec<_> = self
            .tax_rules_ext
            .assignments
            .values()
            .filter(|a| type_f.map_or(true, |t| a.tax_type.eq_ignore_ascii_case(t)))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "assignments": list }))
    }

    fn txe_create_assignment(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let sess = match self.require_tax_admin(req, now) {
            Ok(s) => s,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let tax_type = match v.get("tax_type").and_then(Value::as_str).unwrap_or("Sales").trim().to_ascii_lowercase().as_str() {
            "sales" => "Sales".to_owned(),
            "purchase" => "Purchase".to_owned(),
            _ => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_TAX_TYPE" })),
        };
        let tax_id = v.get("tax_id").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        if !self.tools.tax_rules.contains_key(&tax_id) {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_NOT_FOUND" }));
        }
        let valid_from = v.get("valid_from").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let valid_to = v.get("valid_to").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        if valid_from.as_deref().is_some_and(|d| !is_iso_date(d))
            || valid_to.as_deref().is_some_and(|d| !is_iso_date(d))
        {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_FORMAT" }));
        }
        if let (Some(f), Some(t)) = (valid_from.as_deref(), valid_to.as_deref()) {
            if f > t {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_DATE_WINDOW" }));
            }
        }
        let priority = v.get("priority").and_then(Value::as_i64).unwrap_or(1) as i32;
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or(""), 48);
        let billing_state = clean(v.get("billing_state").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();
        let shipping_state = clean(v.get("shipping_state").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();
        let customer_group = if tax_type == "Sales" {
            clean(v.get("customer_group").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase()
        } else {
            String::new()
        };
        let supplier_group = if tax_type == "Purchase" {
            clean(v.get("supplier_group").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase()
        } else {
            String::new()
        };
        let tax_category = clean(v.get("tax_category").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();

        // Conflict guard: reject identical scope + overlapping date window + equal priority.
        let conflict = self.tax_rules_ext.assignments.values().find(|ex| {
            ex.active
                && ex.tax_type == tax_type
                && ex.outlet_id == outlet_id
                && ex.billing_state == billing_state
                && ex.shipping_state == shipping_state
                && ex.customer_group == customer_group
                && ex.supplier_group == supplier_group
                && ex.tax_category == tax_category
                && ex.priority == priority
                && date_ranges_overlap(
                    ex.valid_from.as_deref(),
                    ex.valid_to.as_deref(),
                    valid_from.as_deref(),
                    valid_to.as_deref(),
                )
        });
        if let Some(c) = conflict {
            return HttpResponse::json(
                "409 Conflict",
                json!({ "error": "CONFLICTING_TAX_RULE", "conflicts_with": c.id }),
            );
        }

        let id = format!("TXR-{}", new_uuid_v7().to_ascii_uppercase());
        let row = TaxAssignmentRule {
            id: id.clone(),
            tax_type,
            tax_id,
            outlet_id,
            billing_state,
            shipping_state,
            customer_group,
            supplier_group,
            tax_category,
            valid_from,
            valid_to,
            priority,
            active: true,
            created_unix: now,
        };
        self.tax_rules_ext.assignments.insert(id.clone(), row.clone());
        self.log_audit(&sess.user_id, "catalog.tax_assignment_create", &id, "global", now, &row.tax_id);
        HttpResponse::json("201 Created", json!({ "assignment": row }))
    }

    fn txe_delete_assignment(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let sess = match self.require_tax_admin(req, now) {
            Ok(s) => s,
            Err(r) => return r,
        };
        let Some(removed) = self.tax_rules_ext.assignments.remove(id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_ASSIGNMENT_NOT_FOUND" }));
        };
        self.log_audit(&sess.user_id, "catalog.tax_assignment_delete", id, "global", now, &removed.tax_id);
        HttpResponse::json("200 OK", json!({ "deleted": id }))
    }

    fn txe_resolve(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let tax_type = v.get("tax_type").and_then(Value::as_str).unwrap_or("Sales");
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or(""), 48);
        let billing_state = clean(v.get("billing_state").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();
        let shipping_state = clean(v.get("shipping_state").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();
        let customer_group = clean(v.get("customer_group").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();
        let supplier_group = clean(v.get("supplier_group").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();
        let tax_category = clean(v.get("tax_category").and_then(Value::as_str).unwrap_or(""), 48).to_ascii_uppercase();
        let date = v.get("date").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let amount_paise = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let qty = v.get("qty").and_then(Value::as_i64).unwrap_or(1);

        let mut best: Option<(&TaxAssignmentRule, usize)> = None;
        for r in self.tax_rules_ext.assignments.values() {
            if !r.active || !r.tax_type.eq_ignore_ascii_case(tax_type) {
                continue;
            }
            if let Some(d) = date {
                if r.valid_from.as_deref().is_some_and(|f| d < f) { continue; }
                if r.valid_to.as_deref().is_some_and(|t| d > t) { continue; }
            }
            let checks = [
                (&r.outlet_id, &outlet_id),
                (&r.billing_state, &billing_state),
                (&r.shipping_state, &shipping_state),
                (&r.customer_group, &customer_group),
                (&r.supplier_group, &supplier_group),
                (&r.tax_category, &tax_category),
            ];
            let mut matched_keys = 0usize;
            let mut ok = true;
            for (rule_val, req_val) in checks {
                if !rule_val.is_empty() {
                    if rule_val == req_val {
                        matched_keys += 1;
                    } else {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            match best {
                None => best = Some((r, matched_keys)),
                Some((prev, prev_keys)) => {
                    if matched_keys > prev_keys || (matched_keys == prev_keys && r.priority > prev.priority) {
                        best = Some((r, matched_keys));
                    }
                }
            }
        }

        let resolved_tax_id = best
            .map(|(r, _)| r.tax_id.clone())
            .or_else(|| self.resolve_default_tax_id((!outlet_id.is_empty()).then_some(outlet_id.as_str())));
        let Some(tax_id) = resolved_tax_id else {
            return HttpResponse::json("404 Not Found", json!({ "error": "NO_TAX_RULE_AVAILABLE" }));
        };
        let Some(tax) = self.tools.tax_rules.get(&tax_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "TAX_NOT_FOUND" }));
        };

        let branch = (!outlet_id.is_empty()).then(|| self.tax_rules_ext.branch_settings.get(&outlet_id)).flatten();
        let regime_code = branch.map(|b| b.regime.as_str()).unwrap_or("INDIA_GST");
        let preset = find_regime(regime_code);
        let splits_cgst = preset.map_or(true, |p| p.split_cgst_sgst);
        let eff_label = branch.map(BranchTaxSettings::effective_label).unwrap_or_else(|| preset.map_or("GST", |p| p.tax_label).to_owned());
        let inter_state = if regime_code == "INDIA_GST" && !billing_state.is_empty() && !shipping_state.is_empty() {
            Some(billing_state != shipping_state)
        } else {
            None
        };
        let breakup = compute_rule_breakup(tax, amount_paise, qty, None, inter_state, splits_cgst);

        HttpResponse::json(
            "200 OK",
            json!({
                "matched_rule_id": best.map(|(r, _)| r.id.clone()),
                "matched_keys_count": best.map_or(0, |(_, k)| k),
                "regime": regime_code,
                "effective_label": eff_label,
                "tax_rule": tax,
                "breakup": breakup,
            }),
        )
    }
}
