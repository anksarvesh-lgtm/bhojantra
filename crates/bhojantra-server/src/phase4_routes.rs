//! Phase 4 REST endpoints wrapping clean-room ERP accounting, inventory, asset & HRMS engines in `bhojantra-core`.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use bhojantra_core::erp_phase4::{
    allocate_cost_centers, apply_landed_cost, compute_stock_reconciliation,
    distribute_annual_budget, generate_reorder_draft_pos, reconcile_bank_statement,
    BankTxnLine, BookEntryLine, CostCenterWeight, FixedAsset, InspectionStatus,
    LandedCostLine, LotInventory, ReorderRule, StockLot, UtilityReading,
};
use bhojantra_core::hrms_phase4::{
    compute_gratuity_paise, compute_payroll_slip, score_kra_appraisal, BoardingTemplate,
    KraGoal, PayrollSlipInput, DEFAULT_GRATUITY_CAP_PAISE,
};
use serde_json::{json, Value};

#[derive(Debug, Clone, Default)]
pub struct Phase4State {
    pub lot_inventory: LotInventory,
    pub assets: Vec<FixedAsset>,
    pub utilities: Vec<UtilityReading>,
    pub boarding: Vec<BoardingTemplate>,
}

impl ServerState {
    pub(crate) fn dispatch_phase4(&mut self, req: &HttpRequest, now: u64) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/v1/erp/cost-centers/allocate") => self.p4_cost_centers(req, now),
            ("POST", "/v1/erp/bank/reconcile") => self.p4_bank_reconcile(req, now),
            ("POST", "/v1/erp/budgets/distribute") => self.p4_budgets(req, now),
            ("POST", "/v1/erp/grn/receive") => self.p4_grn_receive(req, now),
            ("POST", "/v1/erp/grn/consume-fifo") => self.p4_grn_consume(req, now),
            ("POST", "/v1/erp/grn/landed-cost") => self.p4_landed_cost(req, now),
            ("POST", "/v1/erp/stock/reorder-check") => self.p4_reorder(req, now),
            ("POST", "/v1/erp/stock/reconcile") => self.p4_stock_reconcile(req, now),
            ("POST", "/v1/erp/assets/depreciate") => self.p4_asset_depreciate(req, now),
            ("POST", "/v1/erp/utilities/reading") => self.p4_utility_reading(req, now),
            ("POST", "/v1/hrms/payroll/run") => self.p4_payroll_run(req, now),
            ("POST", "/v1/hrms/gratuity/calc") => self.p4_gratuity(req, now),
            ("POST", "/v1/hrms/appraisal/score") => self.p4_appraisal(req, now),
            ("POST", "/v1/hrms/boarding/create") => self.p4_boarding(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn p4_cost_centers(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amt = v.get("amount_paise").and_then(Value::as_i64).unwrap_or(0);
        let weights: Vec<CostCenterWeight> = v.get("weights").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        match allocate_cost_centers(amt, &weights) {
            Ok(alloc) => HttpResponse::json("200 OK", json!({ "allocations": alloc })),
            Err(e) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        }
    }

    fn p4_bank_reconcile(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let mut bank: Vec<BankTxnLine> = v.get("bank").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        let books: Vec<BookEntryLine> = v.get("books").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        let count = reconcile_bank_statement(&mut bank, &books);
        HttpResponse::json("200 OK", json!({ "matched_count": count, "bank": bank }))
    }

    fn p4_budgets(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let annual = v.get("annual_paise").and_then(Value::as_i64).unwrap_or(0);
        let weights: [i64; 12] = match v.get("weights_bps").cloned().and_then(|x| serde_json::from_value(x).ok()) {
            Some(w) => w,
            None => return HttpResponse::json("400 Bad Request", json!({ "error": "WEIGHTS_12_REQUIRED" })),
        };
        match distribute_annual_budget(annual, weights) {
            Ok(m) => HttpResponse::json("200 OK", json!({ "monthly_paise": m })),
            Err(e) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        }
    }

    fn p4_grn_receive(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(mut lot) = serde_json::from_slice::<StockLot>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_LOT_JSON" }));
        };
        let sku = lot.sku.clone();
        if lot.inspection == InspectionStatus::Rejected {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "LOT_REJECTED_BY_QC" }));
        }
        if let Err(e) = self.phase4.lot_inventory.receive_grn(std::mem::replace(&mut lot, StockLot { lot_id: String::new(), sku: String::new(), batch_no: String::new(), expiry_date: String::new(), qty_milli: 0, unit_cost_paise: 0, inspection: InspectionStatus::Pending })) {
            return HttpResponse::json("422 Unprocessable Entity", json!({ "error": e }));
        }
        let wavg = self.phase4.lot_inventory.weighted_avg_cost_paise(&sku);
        HttpResponse::json("201 Created", json!({ "sku": sku, "weighted_avg_cost_paise": wavg }))
    }

    fn p4_grn_consume(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let sku = v.get("sku").and_then(Value::as_str).unwrap_or("");
        let qty = v.get("qty_milli").and_then(Value::as_i64).unwrap_or(0);
        match self.phase4.lot_inventory.consume_fifo(sku, qty) {
            Ok(cogs) => HttpResponse::json("200 OK", json!({ "sku": sku, "cogs_paise": cogs, "remaining_milli": self.phase4.lot_inventory.active_qty_milli(sku) })),
            Err(e) => HttpResponse::json("409 Conflict", json!({ "error": e })),
        }
    }

    fn p4_landed_cost(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let extra = v.get("extra_cost_paise").and_then(Value::as_i64).unwrap_or(0);
        let mut lines: Vec<LandedCostLine> = v.get("lines").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        match apply_landed_cost(extra, &mut lines) {
            Ok(()) => HttpResponse::json("200 OK", json!({ "lines": lines })),
            Err(e) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        }
    }

    fn p4_reorder(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(rules) = serde_json::from_slice::<Vec<ReorderRule>>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_RULES" }));
        };
        HttpResponse::json("200 OK", json!({ "draft_pos": generate_reorder_draft_pos(&rules) }))
    }

    fn p4_stock_reconcile(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let res = compute_stock_reconciliation(
            v.get("sku").and_then(Value::as_str).unwrap_or(""),
            v.get("book_qty_milli").and_then(Value::as_i64).unwrap_or(0),
            v.get("physical_qty_milli").and_then(Value::as_i64).unwrap_or(0),
            v.get("unit_cost_paise").and_then(Value::as_i64).unwrap_or(0),
        );
        HttpResponse::json("200 OK", json!({ "variance": res }))
    }

    fn p4_asset_depreciate(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(mut asset) = serde_json::from_slice::<FixedAsset>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_ASSET" }));
        };
        let dep = asset.apply_monthly_depreciation();
        let bv = asset.book_value_paise();
        self.phase4.assets.push(asset);
        HttpResponse::json("200 OK", json!({ "depreciation_paise": dep, "book_value_paise": bv }))
    }

    fn p4_utility_reading(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(rd) = serde_json::from_slice::<UtilityReading>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_READING" }));
        };
        match (rd.total_cost_paise(), rd.breakdown_paise()) {
            (Ok(tot), Ok(brk)) => {
                self.phase4.utilities.push(rd);
                HttpResponse::json("201 Created", json!({ "total_cost_paise": tot, "breakdown": brk }))
            }
            (Err(e), _) | (_, Err(e)) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        }
    }

    fn p4_payroll_run(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(inp) = serde_json::from_slice::<PayrollSlipInput>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_PAYROLL_INPUT" }));
        };
        HttpResponse::json("200 OK", json!({ "slip": compute_payroll_slip(&inp) }))
    }

    fn p4_gratuity(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let basic = v.get("last_drawn_basic_paise").and_then(Value::as_i64).unwrap_or(0);
        let years = v.get("completed_years").and_then(Value::as_u64).unwrap_or(0) as u32;
        let cap = v.get("cap_paise").and_then(Value::as_i64).unwrap_or(DEFAULT_GRATUITY_CAP_PAISE);
        HttpResponse::json("200 OK", json!({ "gratuity_paise": compute_gratuity_paise(basic, years, cap) }))
    }

    fn p4_appraisal(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(goals) = serde_json::from_slice::<Vec<KraGoal>>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_KRA" }));
        };
        match score_kra_appraisal(&goals) {
            Ok(sc) => HttpResponse::json("200 OK", json!({ "score_x100": sc })),
            Err(e) => HttpResponse::json("422 Unprocessable Entity", json!({ "error": e })),
        }
    }

    fn p4_boarding(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(bt) = serde_json::from_slice::<BoardingTemplate>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_BOARDING" }));
        };
        let pct = bt.progress_pct();
        let ok = bt.mandatory_complete();
        self.phase4.boarding.push(bt);
        HttpResponse::json("201 Created", json!({ "progress_pct": pct, "mandatory_complete": ok }))
    }
}
