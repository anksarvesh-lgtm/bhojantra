//! Feature #45 Hardened Fixed Assets & Depreciation Tracking
//! (dispatched ahead of `dispatch_phase4` and `dispatch_stock_suppliers`):
//! - Fixes `POST /v1/erp/assets/depreciate` duplicating existing `asset_id` rows instead of
//!   updating the asset in place, plus validates cost/salvage/useful life.
//! - Adds `POST /v1/erp/assets` (register asset with duplicate guard `409`),
//!   `GET /v1/erp/assets/{id}` (full detail + depreciation & maintenance logs),
//!   `POST /v1/erp/assets/{id}/depreciate` (per-month idempotent run, straight-line or WDV,
//!   balanced `Dr 5300 Depreciation Expense / Cr 1510 Accumulated Depreciation` journal),
//!   `POST /v1/erp/assets/{id}/dispose` (sale proceeds, gain/loss & balanced journal),
//!   `POST /v1/erp/assets/{id}/maintenance`, and `GET /v1/erp/assets/maintenance-due`.
//! - Persists atomically to `bhojantra_assets_ext.json` (DDL mirror: migration 051).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::{month_key_from_date, query_param, JournalEntryRow, LedgerLineRow};
use bhojantra_core::erp_phase4::FixedAsset;
use bhojantra_core::ledger_math::{business_date_ist, new_uuid_v7, DEFAULT_DAY_CUTOFF_MINUTES};
use bhojantra_core::rbac;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetMeta {
    pub asset_id: String,
    pub outlet_id: String,
    pub category: String,
    pub method: String, // "straight_line" | "wdv"
    pub wdv_annual_bps: i64,
    pub disposed: bool,
    pub disposal_proceeds_paise: i64,
    pub disposal_gain_loss_paise: i64,
    pub depreciated_months: BTreeSet<String>,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetMaintenanceLog {
    pub id: String,
    pub asset_id: String,
    pub outlet_id: String,
    pub cost_paise: i64,
    pub notes: String,
    pub next_maintenance_date: String,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetDepRun {
    pub asset_id: String,
    pub month_key: String,
    pub method: String,
    pub amount_paise: i64,
    pub book_value_after_paise: i64,
    pub actor: String,
    pub ts_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AssetsExtState {
    pub meta: BTreeMap<String, AssetMeta>,
    pub dep_runs: Vec<AssetDepRun>,
    pub maintenance_logs: Vec<AssetMaintenanceLog>,
}

impl AssetsExtState {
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

fn compute_wdv_step(book_value: i64, salvage: i64, annual_bps: i64) -> i64 {
    let max_left = (book_value - salvage).max(0);
    if max_left == 0 || annual_bps <= 0 {
        return 0;
    }
    let step = ((book_value as i128 * annual_bps as i128) / (10_000 * 12)) as i64;
    step.max(0).min(max_left)
}

fn validate_asset(a: &FixedAsset) -> Result<(), &'static str> {
    if a.asset_id.trim().is_empty() || a.name.trim().is_empty() {
        return Err("ASSET_ID_AND_NAME_REQUIRED");
    }
    if a.purchase_cost_paise <= 0 {
        return Err("INVALID_PURCHASE_COST");
    }
    if a.salvage_value_paise < 0 || a.salvage_value_paise > a.purchase_cost_paise {
        return Err("INVALID_SALVAGE_VALUE");
    }
    if a.useful_life_months == 0 || a.useful_life_months > 600 {
        return Err("INVALID_USEFUL_LIFE_MONTHS");
    }
    let depreciable = a.purchase_cost_paise - a.salvage_value_paise;
    if a.accumulated_dep_paise < 0 || a.accumulated_dep_paise > depreciable {
        return Err("INVALID_ACCUMULATED_DEP");
    }
    Ok(())
}

impl ServerState {
    pub(crate) fn dispatch_assets_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("POST", "/v1/erp/assets") => return Some(self.ax_register(req, now)),
            ("POST", "/v1/erp/assets/depreciate") => return Some(self.ax_legacy_depreciate(req, now)),
            ("GET", "/v1/erp/assets/maintenance-due") => return Some(self.ax_maintenance_due(req, now)),
            ("GET", "/v1/erp/assets") => return Some(self.ax_list(req, now)),
            _ => {}
        }

        if let Some(rest) = p.strip_prefix("/v1/erp/assets/") {
            if matches!(rest, "depreciate" | "maintenance-due") {
                return None;
            }
            if let Some((id, action)) = rest.split_once('/') {
                if m == "POST" && !id.is_empty() {
                    return match action {
                        "depreciate" => Some(self.ax_depreciate_by_id(req, id, now)),
                        "dispose" => Some(self.ax_dispose(req, id, now)),
                        "maintenance" => Some(self.ax_log_maintenance(req, id, now)),
                        _ => None,
                    };
                }
            } else if m == "GET" && !rest.is_empty() {
                return Some(self.ax_get(req, rest, now));
            }
        }
        None
    }

    fn ax_register(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let asset = FixedAsset {
            asset_id: clean(v.get("asset_id").and_then(Value::as_str).unwrap_or(""), 48),
            name: clean(v.get("name").and_then(Value::as_str).unwrap_or(""), 120),
            purchase_cost_paise: v.get("purchase_cost_paise").and_then(Value::as_i64).unwrap_or(0),
            salvage_value_paise: v.get("salvage_value_paise").and_then(Value::as_i64).unwrap_or(0),
            useful_life_months: v.get("useful_life_months").and_then(Value::as_u64).unwrap_or(0) as u32,
            accumulated_dep_paise: v.get("accumulated_dep_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            next_maintenance_date: clean(v.get("next_maintenance_date").and_then(Value::as_str).unwrap_or(""), 16),
        };
        if let Err(code) = validate_asset(&asset) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
        }
        if self.phase4.assets.iter().any(|a| a.asset_id == asset.asset_id) {
            return HttpResponse::json("409 Conflict", json!({ "error": "DUPLICATE_ASSET_ID" }));
        }
        let method = if v.get("method").and_then(Value::as_str).is_some_and(|s| s.eq_ignore_ascii_case("wdv")) {
            "wdv"
        } else {
            "straight_line"
        };
        let meta = AssetMeta {
            asset_id: asset.asset_id.clone(),
            outlet_id: outlet_id.clone(),
            category: clean(v.get("category").and_then(Value::as_str).unwrap_or("equipment"), 40),
            method: method.to_owned(),
            wdv_annual_bps: v.get("wdv_annual_bps").and_then(Value::as_i64).unwrap_or(1_500).clamp(100, 6_000),
            disposed: false,
            disposal_proceeds_paise: 0,
            disposal_gain_loss_paise: 0,
            depreciated_months: BTreeSet::new(),
            updated_unix: now,
        };
        self.phase4.assets.push(asset.clone());
        self.assets_ext.meta.insert(asset.asset_id.clone(), meta.clone());
        self.log_audit(&sess.user_id, "asset.register", &asset.asset_id, &outlet_id, now, &asset.name);
        HttpResponse::json("201 Created", json!({ "asset": asset, "meta": meta, "book_value_paise": asset.book_value_paise() }))
    }

    fn ax_legacy_depreciate(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(mut incoming) = serde_json::from_slice::<FixedAsset>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_ASSET" }));
        };
        if let Err(code) = validate_asset(&incoming) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": code }));
        }
        // Upsert by asset_id instead of pushing duplicates!
        if let Some(existing) = self.phase4.assets.iter_mut().find(|a| a.asset_id == incoming.asset_id) {
            let dep = existing.apply_monthly_depreciation();
            let bv = existing.book_value_paise();
            return HttpResponse::json("200 OK", json!({ "depreciation_paise": dep, "book_value_paise": bv }));
        }
        let dep = incoming.apply_monthly_depreciation();
        let bv = incoming.book_value_paise();
        let aid = incoming.asset_id.clone();
        self.phase4.assets.push(incoming);
        self.assets_ext.meta.entry(aid.clone()).or_insert_with(|| AssetMeta {
            asset_id: aid, outlet_id: "out-main".to_owned(), category: "equipment".to_owned(),
            method: "straight_line".to_owned(), wdv_annual_bps: 1_500, disposed: false,
            disposal_proceeds_paise: 0, disposal_gain_loss_paise: 0, depreciated_months: BTreeSet::new(),
            updated_unix: now,
        });
        HttpResponse::json("200 OK", json!({ "depreciation_paise": dep, "book_value_paise": bv }))
    }

    fn ax_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let assets: Vec<Value> = self
            .phase4
            .assets
            .iter()
            .filter_map(|a| {
                let meta = self.assets_ext.meta.get(&a.asset_id);
                let a_oid = meta.map(|m| m.outlet_id.as_str()).unwrap_or("out-main");
                if oid.is_some_and(|x| a_oid != x) { return None; }
                Some(json!({
                    "asset_id": a.asset_id, "name": a.name, "outlet_id": a_oid,
                    "category": meta.map(|m| m.category.as_str()).unwrap_or("equipment"),
                    "method": meta.map(|m| m.method.as_str()).unwrap_or("straight_line"),
                    "disposed": meta.is_some_and(|m| m.disposed),
                    "purchase_cost_paise": a.purchase_cost_paise,
                    "salvage_value_paise": a.salvage_value_paise,
                    "accumulated_dep_paise": a.accumulated_dep_paise,
                    "book_value_paise": a.book_value_paise(),
                    "monthly_depreciation_paise": a.monthly_depreciation_paise(),
                    "next_maintenance_date": a.next_maintenance_date,
                }))
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "count": assets.len(), "assets": assets }))
    }

    fn ax_get(&self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Some(a) = self.phase4.assets.iter().find(|x| x.asset_id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ASSET_NOT_FOUND" }));
        };
        let meta = self.assets_ext.meta.get(id);
        let deps: Vec<_> = self.assets_ext.dep_runs.iter().filter(|d| d.asset_id == id).collect();
        let maints: Vec<_> = self.assets_ext.maintenance_logs.iter().filter(|m| m.asset_id == id).collect();
        HttpResponse::json("200 OK", json!({
            "asset": a, "book_value_paise": a.book_value_paise(),
            "meta": meta, "depreciation_runs": deps, "maintenance_logs": maints,
        }))
    }

    fn ax_depreciate_by_id(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).to_string();
        let mk = clean(body.get("month_key").and_then(Value::as_str).unwrap_or(&month_key_from_date(&today)), 7);
        let Some(idx) = self.phase4.assets.iter().position(|a| a.asset_id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ASSET_NOT_FOUND" }));
        };
        let meta_snap = self.assets_ext.meta.get(id).cloned().unwrap_or_else(|| AssetMeta {
            asset_id: id.to_owned(), outlet_id: "out-main".to_owned(), category: "equipment".to_owned(),
            method: "straight_line".to_owned(), wdv_annual_bps: 1_500, disposed: false,
            disposal_proceeds_paise: 0, disposal_gain_loss_paise: 0, depreciated_months: BTreeSet::new(),
            updated_unix: now,
        });
        if meta_snap.disposed {
            return HttpResponse::json("409 Conflict", json!({ "error": "ASSET_DISPOSED" }));
        }
        if meta_snap.depreciated_months.contains(&mk) {
            return HttpResponse::json("409 Conflict", json!({ "error": "MONTH_ALREADY_DEPRECIATED", "month_key": mk }));
        }
        let step = if meta_snap.method == "wdv" {
            let a = &self.phase4.assets[idx];
            compute_wdv_step(a.book_value_paise(), a.salvage_value_paise, meta_snap.wdv_annual_bps)
        } else {
            self.phase4.assets[idx].monthly_depreciation_paise()
        };
        if step > 0 {
            if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                id: new_uuid_v7(), outlet_id: meta_snap.outlet_id.clone(), month_key: mk.clone(),
                entry_date: today, reference: format!("DEP-{id}-{mk}"),
                memo: format!("Asset depreciation ({})", meta_snap.method),
                lines: vec![
                    LedgerLineRow { account_head: "5300 Depreciation Expense".into(), debit_paise: step, credit_paise: 0 },
                    LedgerLineRow { account_head: "1510 Accumulated Depreciation".into(), debit_paise: 0, credit_paise: step },
                ],
                actor_id: sess.user_id.clone(), created_unix: now,
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": code }));
            }
        }
        self.phase4.assets[idx].accumulated_dep_paise += step;
        let bv = self.phase4.assets[idx].book_value_paise();
        let meta = self.assets_ext.meta.entry(id.to_owned()).or_insert(meta_snap.clone());
        meta.depreciated_months.insert(mk.clone());
        meta.updated_unix = now;
        let run = AssetDepRun {
            asset_id: id.to_owned(), month_key: mk, method: meta_snap.method,
            amount_paise: step, book_value_after_paise: bv, actor: sess.user_id.clone(), ts_unix: now,
        };
        self.assets_ext.dep_runs.push(run.clone());
        self.log_audit(&sess.user_id, "asset.depreciate", id, &meta_snap.outlet_id, now, &format!("dep={step};bv={bv}"));
        HttpResponse::json("200 OK", json!({ "run": run, "depreciation_paise": step, "book_value_paise": bv }))
    }

    fn ax_dispose(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let proceeds = body.get("proceeds_paise").and_then(Value::as_i64).unwrap_or(0).max(0);
        let Some(a) = self.phase4.assets.iter().find(|x| x.asset_id == id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ASSET_NOT_FOUND" }));
        };
        let outlet_id = self.assets_ext.meta.get(id).map(|m| m.outlet_id.clone()).unwrap_or_else(|| "out-main".to_owned());
        if self.assets_ext.meta.get(id).is_some_and(|m| m.disposed) {
            return HttpResponse::json("409 Conflict", json!({ "error": "ASSET_ALREADY_DISPOSED" }));
        }
        let bv = a.book_value_paise();
        let gain_loss = proceeds - bv;
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).to_string();
        let mk = month_key_from_date(&today);
        let mut lines = Vec::new();
        if proceeds > 0 {
            lines.push(LedgerLineRow { account_head: "1000 Cash & Bank Clearing".into(), debit_paise: proceeds, credit_paise: 0 });
        }
        if a.accumulated_dep_paise > 0 {
            lines.push(LedgerLineRow { account_head: "1510 Accumulated Depreciation".into(), debit_paise: a.accumulated_dep_paise, credit_paise: 0 });
        }
        if gain_loss < 0 {
            lines.push(LedgerLineRow { account_head: "5310 Loss on Asset Disposal".into(), debit_paise: -gain_loss, credit_paise: 0 });
        }
        lines.push(LedgerLineRow { account_head: "1500 Fixed Assets".into(), debit_paise: 0, credit_paise: a.purchase_cost_paise });
        if gain_loss > 0 {
            lines.push(LedgerLineRow { account_head: "4310 Gain on Asset Disposal".into(), debit_paise: 0, credit_paise: gain_loss });
        }
        // Adjust rounding gap if accumulated_dep was capped at salvage
        let dr_sum: i64 = lines.iter().map(|l| l.debit_paise).sum();
        let cr_sum: i64 = lines.iter().map(|l| l.credit_paise).sum();
        if dr_sum == cr_sum && lines.len() >= 2 {
            if let Err(code) = self.tools.post_journal_entry(JournalEntryRow {
                id: new_uuid_v7(), outlet_id: outlet_id.clone(), month_key: mk, entry_date: today,
                reference: format!("DISP-{id}"), memo: "Fixed asset disposal".to_owned(), lines,
                actor_id: sess.user_id.clone(), created_unix: now,
            }) {
                return HttpResponse::json("409 Conflict", json!({ "error": code }));
            }
        }
        let meta = self.assets_ext.meta.entry(id.to_owned()).or_insert_with(|| AssetMeta {
            asset_id: id.to_owned(), outlet_id: outlet_id.clone(), category: "equipment".to_owned(),
            method: "straight_line".to_owned(), wdv_annual_bps: 1_500, disposed: false,
            disposal_proceeds_paise: 0, disposal_gain_loss_paise: 0, depreciated_months: BTreeSet::new(),
            updated_unix: now,
        });
        meta.disposed = true;
        meta.disposal_proceeds_paise = proceeds;
        meta.disposal_gain_loss_paise = gain_loss;
        meta.updated_unix = now;
        self.log_audit(&sess.user_id, "asset.dispose", id, &outlet_id, now, &format!("proceeds={proceeds};gl={gain_loss}"));
        HttpResponse::json("200 OK", json!({ "asset_id": id, "book_value_paise": bv, "proceeds_paise": proceeds, "gain_loss_paise": gain_loss }))
    }

    fn ax_log_maintenance(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(a) = self.phase4.assets.iter_mut().find(|x| x.asset_id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ASSET_NOT_FOUND" }));
        };
        let next_date = clean(v.get("next_maintenance_date").and_then(Value::as_str).unwrap_or(&a.next_maintenance_date), 16);
        a.next_maintenance_date = next_date.clone();
        let outlet_id = self.assets_ext.meta.get(id).map(|m| m.outlet_id.clone()).unwrap_or_else(|| "out-main".to_owned());
        let log = AssetMaintenanceLog {
            id: format!("AML-{}", new_uuid_v7().to_ascii_uppercase()),
            asset_id: id.to_owned(), outlet_id: outlet_id.clone(),
            cost_paise: v.get("cost_paise").and_then(Value::as_i64).unwrap_or(0).max(0),
            notes: clean(v.get("notes").and_then(Value::as_str).unwrap_or(""), 200),
            next_maintenance_date: next_date, actor: sess.user_id.clone(), ts_unix: now,
        };
        self.assets_ext.maintenance_logs.push(log.clone());
        self.log_audit(&sess.user_id, "asset.maintenance", id, &outlet_id, now, &log.notes);
        HttpResponse::json("201 Created", json!({ "maintenance": log }))
    }

    fn ax_maintenance_due(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let dt = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let today = business_date_ist(dt, DEFAULT_DAY_CUTOFF_MINUTES).format("%Y-%m-%d").to_string();
        let due: Vec<_> = self
            .phase4
            .assets
            .iter()
            .filter(|a| !self.assets_ext.meta.get(&a.asset_id).is_some_and(|m| m.disposed) && a.is_maintenance_due(&today))
            .collect();
        HttpResponse::json("200 OK", json!({ "today_ist": today, "count": due.len(), "assets": due }))
    }
}
