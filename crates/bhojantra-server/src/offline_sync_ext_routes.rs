//! Feature #27 Hardened Offline Billing & Sync Reconciliation
//! (dispatched ahead of `dispatch_billing_orders`):
//! - Upgrades `POST /v1/sync/batch`:
//!   - Enforces outlet RBAC and Pay-at-Outlet tender guard (`ONLINE_PAYMENT_DISABLED`).
//!   - Preserves offline discounts, delivery/packaging/service charges, IGST, rounding,
//!     and original `created_unix` (accurate cross-midnight IST `business_date`).
//!   - Blocks syncing into locked accounting periods (`PERIOD_LOCKED`).
//!   - Detects tampered duplicate `TMP-*` payloads via SHA-256 hash comparison.
//!   - Quarantines rejected items in a persistent conflict/DLQ queue instead of silently dropping them.
//!   - Unifies `phase5.temp_to_server` mappings with persistent `mappings`.
//! - Adds `GET /v1/sync/mappings`, `GET /v1/sync/conflicts`, `POST /v1/sync/conflicts/{id}/resolve`,
//!   and `GET /v1/sync/status`.

use crate::backends::{HttpRequest, HttpResponse, OrderLineDto, ServerState, StoredOrder};
use crate::pay_at_outlet_policy_routes::is_blocked_online_tender;
use crate::tools::{month_key_from_date, query_param};
use bhojantra_core::ledger_math::{
    business_date_ist, compute_order_pricing_paise, new_uuid_v7, OrderLifecycle, PricingInput,
    PricingLineInput, TEMP_OFFLINE_PREFIX,
};
use bhojantra_core::rbac;
use bhojantra_core::security::{hex_encode, sha256};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

const MAX_BATCH_SYNC_ORDERS: usize = 100;
const MAX_CONFLICTS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfflineMappingRecord {
    pub temp_offline_id: String,
    pub server_order_id: String,
    pub outlet_id: String,
    pub station_id: String,
    pub business_date: String,
    pub payload_sha256: String,
    pub synced_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncConflictRecord {
    pub id: String,
    pub outlet_id: String,
    pub station_id: String,
    pub temp_offline_id: String,
    pub reason: String,
    pub payload_sha256: String,
    pub resolved: bool,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OfflineSyncExtState {
    pub mappings: BTreeMap<String, OfflineMappingRecord>, // temp_offline_id -> record
    pub conflicts: Vec<SyncConflictRecord>,
    pub station_last_sync: BTreeMap<String, u64>,
    pub total_batches: u64,
}

impl OfflineSyncExtState {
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

    fn record_conflict(&mut self, outlet_id: &str, station_id: &str, tid: &str, reason: &str, sha: &str, now: u64) {
        self.conflicts.push(SyncConflictRecord {
            id: format!("SYC-{}", new_uuid_v7().to_ascii_uppercase()),
            outlet_id: outlet_id.to_owned(),
            station_id: station_id.to_owned(),
            temp_offline_id: tid.to_owned(),
            reason: reason.to_owned(),
            payload_sha256: sha.to_owned(),
            resolved: false,
            created_unix: now,
        });
        if self.conflicts.len() > MAX_CONFLICTS {
            let drop_n = self.conflicts.len() - MAX_CONFLICTS;
            self.conflicts.drain(0..drop_n);
        }
    }
}

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars().filter(|c| !c.is_control() || *c == ' ').take(max_chars).collect::<String>().trim().to_owned()
}

impl ServerState {
    pub(crate) fn dispatch_offline_sync_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("POST", "/v1/sync/batch") => Some(self.ose_sync_batch(req, now)),
            ("GET", "/v1/sync/mappings") => Some(self.ose_list_mappings(req, now)),
            ("GET", "/v1/sync/conflicts") => Some(self.ose_list_conflicts(req, now)),
            ("GET", "/v1/sync/status") => Some(self.ose_sync_status(req, now)),
            _ => {
                if let Some(rest) = p.strip_prefix("/v1/sync/conflicts/") {
                    if let Some(id) = rest.strip_suffix("/resolve") {
                        if m == "POST" && !id.is_empty() {
                            return Some(self.ose_resolve_conflict(req, id, now));
                        }
                    }
                }
                None
            }
        }
    }

    fn ose_sync_batch(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = clean(v.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main"), 48);
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, &outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let Some(outlet) = self.outlets.get(&outlet_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        let station_id = clean(
            req.header("x-station-id")
                .or_else(|| v.get("station_id").and_then(Value::as_str))
                .unwrap_or("pos-default"),
            48,
        );
        let list = v.get("orders").and_then(Value::as_array).cloned().unwrap_or_default();
        if list.len() > MAX_BATCH_SYNC_ORDERS {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "BATCH_TOO_LARGE", "max": MAX_BATCH_SYNC_ORDERS }));
        }
        let online_ok = self.outlet_capabilities.get(&outlet_id).is_some_and(|c| c.online_payments_enabled);
        let (mut synced, mut replayed, mut rejected, mut conflicts) = (0usize, 0usize, 0usize, 0usize);
        let mut mappings = Vec::new();

        for item in list {
            let tid = item.get("temp_offline_id").and_then(Value::as_str).unwrap_or("").trim().to_owned();
            let item_sha = hex_encode(&sha256(item.to_string().as_bytes()));
            if !tid.starts_with(TEMP_OFFLINE_PREFIX) {
                rejected += 1;
                self.offline_sync_ext.record_conflict(&outlet_id, &station_id, &tid, "INVALID_TEMP_OFFLINE_ID", &item_sha, now);
                mappings.push(json!({ "temp_offline_id": tid, "error": "INVALID_TEMP_OFFLINE_ID" }));
                continue;
            }
            if let Some(ex) = self.orders.values().find(|o| o.temp_offline_id.as_deref() == Some(tid.as_str())) {
                let prev_sha = self.offline_sync_ext.mappings.get(&tid).map(|m| m.payload_sha256.as_str());
                if prev_sha.is_some_and(|h| h != item_sha) {
                    conflicts += 1;
                    self.offline_sync_ext.record_conflict(&outlet_id, &station_id, &tid, "DUPLICATE_TMP_PAYLOAD_MISMATCH", &item_sha, now);
                    mappings.push(json!({ "temp_offline_id": tid, "server_order_id": ex.id, "replayed": true, "conflict": "DUPLICATE_TMP_PAYLOAD_MISMATCH" }));
                } else {
                    replayed += 1;
                    mappings.push(json!({ "temp_offline_id": tid, "server_order_id": ex.id, "replayed": true }));
                }
                continue;
            }
            let pm = clean(item.get("payment_method").and_then(Value::as_str).unwrap_or("cash"), 32).to_ascii_lowercase();
            if is_blocked_online_tender(&pm) && !online_ok {
                rejected += 1;
                self.offline_sync_ext.record_conflict(&outlet_id, &station_id, &tid, "ONLINE_PAYMENT_DISABLED", &item_sha, now);
                mappings.push(json!({ "temp_offline_id": tid, "error": "ONLINE_PAYMENT_DISABLED" }));
                continue;
            }
            let lines: Vec<OrderLineDto> = item.get("items").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
            let pricing_in = PricingInput {
                lines: lines.iter().map(|l| PricingLineInput {
                    unit_price_paise: l.unit_price_paise, modifiers_paise: l.modifiers_paise.clone(),
                    qty: l.qty, discount_bps: l.discount_bps, discount_flat_paise: l.discount_flat_paise,
                    tax_bps: l.tax_bps, tax_inclusive: l.tax_inclusive,
                }).collect(),
                order_discount_bps: item.get("order_discount_bps").and_then(Value::as_i64).unwrap_or(0),
                order_discount_flat_paise: item.get("order_discount_flat_paise").and_then(Value::as_i64).unwrap_or(0),
                delivery_fee_paise: item.get("delivery_fee_paise").and_then(Value::as_i64).unwrap_or(0),
                packaging_fee_paise: item.get("packaging_fee_paise").and_then(Value::as_i64).unwrap_or(0),
                voluntary_service_charge_paise: item.get("voluntary_service_charge_paise").and_then(Value::as_i64).unwrap_or(0),
                inter_state_igst: item.get("inter_state_igst").and_then(Value::as_bool).unwrap_or(false),
                round_to_rupee: item.get("round_to_rupee").and_then(Value::as_bool).unwrap_or(false),
                payment_legs_paise: vec![],
            };
            let Ok(pricing) = compute_order_pricing_paise(&pricing_in) else {
                rejected += 1;
                self.offline_sync_ext.record_conflict(&outlet_id, &station_id, &tid, "PRICING_VALIDATION_FAILED", &item_sha, now);
                mappings.push(json!({ "temp_offline_id": tid, "error": "PRICING_VALIDATION_FAILED" }));
                continue;
            };
            // Honor original offline punch timestamp (cannot be future-dated > 5 min or older than 31 days)
            let raw_ts = item.get("created_unix").and_then(Value::as_u64).unwrap_or(now);
            let ord_ts = raw_ts.clamp(now.saturating_sub(31 * 86_400), now.saturating_add(300));
            let dt = DateTime::<Utc>::from_timestamp(ord_ts as i64, 0).unwrap_or_else(Utc::now);
            let biz_date = business_date_ist(dt, outlet.day_cutoff_minutes).to_string();
            let mk = month_key_from_date(&biz_date);
            if self.tools.is_period_locked(&outlet_id, &mk) {
                rejected += 1;
                self.offline_sync_ext.record_conflict(&outlet_id, &station_id, &tid, "PERIOD_LOCKED", &item_sha, now);
                mappings.push(json!({ "temp_offline_id": tid, "error": "PERIOD_LOCKED" }));
                continue;
            }
            // Reuse unified ID from phase5.temp_to_server if previously pre-registered via /sync/push
            let id = self.phase5.temp_to_server.entry(tid.clone()).or_insert_with(new_uuid_v7).clone();
            let ord = StoredOrder {
                id: id.clone(),
                temp_offline_id: Some(tid.clone()),
                outlet_id: outlet.id.clone(),
                outlet_code: outlet.code.clone(),
                business_date: biz_date.clone(),
                invoice_no: None,
                lifecycle: OrderLifecycle::default(),
                pricing,
                items: lines,
                customer_phone: item.get("customer_phone").and_then(Value::as_str).map(str::to_owned),
                payment_method: pm,
                void_reason: None,
                created_unix: ord_ts,
            };
            self.orders.insert(id.clone(), ord);
            self.offline_sync_ext.mappings.insert(tid.clone(), OfflineMappingRecord {
                temp_offline_id: tid.clone(),
                server_order_id: id.clone(),
                outlet_id: outlet.id.clone(),
                station_id: station_id.clone(),
                business_date: biz_date.clone(),
                payload_sha256: item_sha,
                synced_unix: now,
            });
            synced += 1;
            mappings.push(json!({ "temp_offline_id": tid, "server_order_id": id, "business_date": biz_date, "replayed": false }));
        }
        self.offline_sync_ext.station_last_sync.insert(station_id.clone(), now);
        self.offline_sync_ext.total_batches = self.offline_sync_ext.total_batches.saturating_add(1);
        self.log_audit(&sess.user_id, "sync.batch", &outlet_id, &outlet_id, now, &format!("synced={synced};replayed={replayed};rejected={rejected};conflicts={conflicts}"));
        HttpResponse::json(
            "200 OK",
            json!({
                "station_id": station_id,
                "synced": synced,
                "replayed": replayed,
                "rejected": rejected,
                "conflicts": conflicts,
                "mappings": mappings,
            }),
        )
    }

    fn ose_list_mappings(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let tid = query_param(req, "temp_offline_id");
        let list: Vec<_> = self.offline_sync_ext.mappings.values()
            .filter(|m| oid.map_or(true, |x| m.outlet_id == x))
            .filter(|m| tid.map_or(true, |x| m.temp_offline_id == x))
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "mappings": list }))
    }

    fn ose_list_conflicts(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let open_only = query_param(req, "open_only").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let list: Vec<_> = self.offline_sync_ext.conflicts.iter()
            .filter(|c| oid.map_or(true, |x| c.outlet_id == x))
            .filter(|c| !open_only || !c.resolved)
            .collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "conflicts": list }))
    }

    fn ose_resolve_conflict(&mut self, req: &HttpRequest, id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        if !sess.role.can_approve_cash() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGEMENT_ROLE_REQUIRED" }));
        }
        let Some(c) = self.offline_sync_ext.conflicts.iter_mut().find(|x| x.id == id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "SYNC_CONFLICT_NOT_FOUND" }));
        };
        c.resolved = true;
        let oid = c.outlet_id.clone();
        self.log_audit(&sess.user_id, "sync.conflict_resolve", id, &oid, now, "resolved");
        HttpResponse::json("200 OK", json!({ "resolved": id }))
    }

    fn ose_sync_status(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let oid = query_param(req, "outlet_id");
        let reconciled = self.offline_sync_ext.mappings.values().filter(|m| oid.map_or(true, |x| m.outlet_id == x)).count();
        let open_conflicts = self.offline_sync_ext.conflicts.iter().filter(|c| !c.resolved && oid.map_or(true, |x| c.outlet_id == x)).count();
        HttpResponse::json("200 OK", json!({
            "total_batches": self.offline_sync_ext.total_batches,
            "reconciled_orders": reconciled,
            "open_conflicts": open_conflicts,
            "station_last_sync": self.offline_sync_ext.station_last_sync,
        }))
    }
}
