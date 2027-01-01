//! Phase 4 Clean-Room Accounting, Stock Costing, Logistics & Asset Engines
//! (strictly clean-room pure Rust, exact `i64` paise / `i128` intermediates,
//! `qty_milli` integer quantities where `1000 = 1.000 unit`, zero floats).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn half_up_div(num: i128, den: i128) -> i128 {
    if den <= 0 {
        return 0;
    }
    if num >= 0 {
        (num + den / 2) / den
    } else {
        -((-num + den / 2) / den)
    }
}

// ── 1. Cost Center Allocation (weights sum to 10,000 bps) ────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostCenterWeight {
    pub center_id: String,
    pub weight_bps: i64, // e.g., 6000 = 60.00%
}

/// Allocates `amount_paise` across cost centers so shares sum EXACTLY to `amount_paise`.
pub fn allocate_cost_centers(
    amount_paise: i64,
    weights: &[CostCenterWeight],
) -> Result<Vec<(String, i64)>, &'static str> {
    if weights.is_empty() {
        return Err("COST_CENTERS_EMPTY");
    }
    let sum_bps: i64 = weights.iter().map(|w| w.weight_bps).sum();
    if sum_bps != 10_000 || weights.iter().any(|w| w.weight_bps < 0) {
        return Err("WEIGHTS_MUST_SUM_TO_10000_BPS");
    }
    let mut out = Vec::with_capacity(weights.len());
    let mut allocated = 0i64;
    for (i, w) in weights.iter().enumerate() {
        let share = if i + 1 == weights.len() {
            amount_paise - allocated
        } else {
            half_up_div(i128::from(amount_paise) * i128::from(w.weight_bps), 10_000) as i64
        };
        allocated += share;
        out.push((w.center_id.clone(), share));
    }
    Ok(out)
}

// ── 2. Bank Statement Import & Reconciliation ────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankTxnLine {
    pub id: String,
    pub txn_date: String,
    pub amount_paise: i64, // signed: +deposit, -withdrawal
    pub reference: String,
    pub matched_ledger_id: Option<String>,
    pub clearance_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookEntryLine {
    pub ledger_id: String,
    pub entry_date: String,
    pub amount_paise: i64,
    pub reference: String,
}

/// Auto-matches imported bank statement rows against book entries by exact paise
/// amount and case-insensitive reference overlap, recording clearance dates.
pub fn reconcile_bank_statement(
    bank: &mut [BankTxnLine],
    books: &[BookEntryLine],
) -> usize {
    let mut used = vec![false; books.len()];
    let mut matched = 0usize;
    for b in bank.iter_mut() {
        if b.matched_ledger_id.is_some() {
            continue;
        }
        let b_ref = b.reference.trim().to_ascii_lowercase();
        let found = books.iter().enumerate().find(|(i, bk)| {
            if used[*i] || bk.amount_paise != b.amount_paise {
                return false;
            }
            let r_ref = bk.reference.trim().to_ascii_lowercase();
            !b_ref.is_empty() && !r_ref.is_empty() && (b_ref.contains(&r_ref) || r_ref.contains(&b_ref))
        });
        if let Some((idx, bk)) = found {
            used[idx] = true;
            b.matched_ledger_id = Some(bk.ledger_id.clone());
            b.clearance_date = Some(b.txn_date.clone());
            matched += 1;
        }
    }
    matched
}

// ── 3. Seasonal Monthly Budget Distribution (12 weights summing 10,000 bps) ──

pub fn distribute_annual_budget(
    annual_paise: i64,
    monthly_weights_bps: [i64; 12],
) -> Result<[i64; 12], &'static str> {
    if monthly_weights_bps.iter().any(|&w| w < 0) {
        return Err("NEGATIVE_BUDGET_WEIGHT");
    }
    let total: i64 = monthly_weights_bps.iter().sum();
    if total != 10_000 {
        return Err("MONTHLY_WEIGHTS_MUST_SUM_TO_10000_BPS");
    }
    let mut out = [0i64; 12];
    let mut acc = 0i64;
    for i in 0..12 {
        out[i] = if i == 11 {
            annual_paise - acc
        } else {
            half_up_div(i128::from(annual_paise) * i128::from(monthly_weights_bps[i]), 10_000) as i64
        };
        acc += out[i];
    }
    Ok(out)
}

// ── 4. FIFO + Weighted-Average GRN Stock Costing & Quality Inspection ────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InspectionStatus {
    Pending,
    Passed,
    Hold,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockLot {
    pub lot_id: String,
    pub sku: String,
    pub batch_no: String,
    pub expiry_date: String, // YYYY-MM-DD (sortable)
    pub qty_milli: i64,      // 1000 = 1.000 unit
    pub unit_cost_paise: i64,
    pub inspection: InspectionStatus,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LotInventory {
    pub lots: Vec<StockLot>,
}

impl LotInventory {
    /// Adds a GRN lot; only `InspectionStatus::Passed` lots are consumable.
    pub fn receive_grn(&mut self, lot: StockLot) -> Result<(), &'static str> {
        if lot.qty_milli <= 0 || lot.unit_cost_paise < 0 {
            return Err("INVALID_GRN_LOT");
        }
        self.lots.push(lot);
        Ok(())
    }

    pub fn approve_inspection(&mut self, lot_id: &str, status: InspectionStatus) -> bool {
        if let Some(l) = self.lots.iter_mut().find(|x| x.lot_id == lot_id) {
            l.inspection = status;
            return true;
        }
        false
    }

    /// Weighted-average cost per whole unit across all `Passed` active lots.
    pub fn weighted_avg_cost_paise(&self, sku: &str) -> i64 {
        let mut total_qty = 0i128;
        let mut total_val = 0i128;
        for l in &self.lots {
            if l.sku == sku && l.inspection == InspectionStatus::Passed && l.qty_milli > 0 {
                total_qty += i128::from(l.qty_milli);
                total_val += i128::from(l.qty_milli) * i128::from(l.unit_cost_paise);
            }
        }
        if total_qty == 0 {
            0
        } else {
            half_up_div(total_val, total_qty) as i64
        }
    }

    /// Consumes `need_milli` strictly FIFO by earliest `expiry_date` among `Passed` lots,
    /// returning exact COGS in `i64` paise.
    pub fn consume_fifo(&mut self, sku: &str, need_milli: i64) -> Result<i64, &'static str> {
        if need_milli <= 0 {
            return Err("INVALID_CONSUME_QTY");
        }
        let mut indices: Vec<usize> = self
            .lots
            .iter()
            .enumerate()
            .filter(|(_, l)| l.sku == sku && l.inspection == InspectionStatus::Passed && l.qty_milli > 0)
            .map(|(i, _)| i)
            .collect();
        indices.sort_by(|&a, &b| self.lots[a].expiry_date.cmp(&self.lots[b].expiry_date));

        let avail: i64 = indices.iter().map(|&i| self.lots[i].qty_milli).sum();
        if avail < need_milli {
            return Err("INSUFFICIENT_PASSED_FIFO_STOCK");
        }
        let mut rem = need_milli;
        let mut cogs = 0i128;
        for i in indices {
            if rem == 0 {
                break;
            }
            let take = rem.min(self.lots[i].qty_milli);
            cogs += half_up_div(i128::from(take) * i128::from(self.lots[i].unit_cost_paise), 1_000);
            self.lots[i].qty_milli -= take;
            rem -= take;
        }
        Ok(cogs as i64)
    }

    pub fn active_qty_milli(&self, sku: &str) -> i64 {
        self.lots
            .iter()
            .filter(|l| l.sku == sku && l.inspection == InspectionStatus::Passed)
            .map(|l| l.qty_milli)
            .sum()
    }
}

// ── 5. Landed Cost Voucher ───────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedCostLine {
    pub sku: String,
    pub qty_milli: i64,
    pub base_value_paise: i64,
    pub allocated_extra_paise: i64,
    pub adjusted_unit_cost_paise: i64,
}

/// Apportions freight/handling/duty `extra_cost_paise` proportionally by line value.
pub fn apply_landed_cost(
    extra_cost_paise: i64,
    lines: &mut [LandedCostLine],
) -> Result<(), &'static str> {
    if extra_cost_paise < 0 || lines.is_empty() {
        return Err("INVALID_LANDED_COST_INPUT");
    }
    let total_val: i128 = lines.iter().map(|l| i128::from(l.base_value_paise.max(0))).sum();
    if total_val == 0 {
        return Err("ZERO_BASE_VALUE");
    }
    let mut allocated = 0i64;
    let count = lines.len();
    for (i, l) in lines.iter_mut().enumerate() {
        let share = if i + 1 == count {
            extra_cost_paise - allocated
        } else {
            half_up_div(i128::from(extra_cost_paise) * i128::from(l.base_value_paise), total_val) as i64
        };
        allocated += share;
        l.allocated_extra_paise = share;
        let new_total = i128::from(l.base_value_paise) + i128::from(share);
        l.adjusted_unit_cost_paise = if l.qty_milli > 0 {
            half_up_div(new_total * 1_000, i128::from(l.qty_milli)) as i64
        } else {
            0
        };
    }
    Ok(())
}

// ── 6. Item Reorder Levels -> Auto Draft PO ──────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReorderRule {
    pub sku: String,
    pub current_qty_milli: i64,
    pub reorder_level_milli: i64,
    pub target_qty_milli: i64,
    pub preferred_supplier: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoDraftPo {
    pub sku: String,
    pub supplier: String,
    pub order_qty_milli: i64,
}

pub fn generate_reorder_draft_pos(rules: &[ReorderRule]) -> Vec<AutoDraftPo> {
    rules
        .iter()
        .filter(|r| r.current_qty_milli <= r.reorder_level_milli && r.target_qty_milli > r.current_qty_milli)
        .map(|r| AutoDraftPo {
            sku: r.sku.clone(),
            supplier: r.preferred_supplier.clone(),
            order_qty_milli: r.target_qty_milli - r.current_qty_milli,
        })
        .collect()
}

// ── 7. Stock Reconciliation Variance ─────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockVariance {
    pub sku: String,
    pub variance_milli: i64,
    pub variance_value_paise: i64,
}

pub fn compute_stock_reconciliation(
    sku: &str,
    book_qty_milli: i64,
    physical_qty_milli: i64,
    unit_cost_paise: i64,
) -> StockVariance {
    let diff = physical_qty_milli - book_qty_milli;
    let val = half_up_div(i128::from(diff) * i128::from(unit_cost_paise), 1_000) as i64;
    StockVariance {
        sku: sku.to_owned(),
        variance_milli: diff,
        variance_value_paise: val,
    }
}

// ── 8. Delivery Trip Batching ────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryStop {
    pub order_id: String,
    pub seq: u16,
    pub address: String,
    pub cod_paise: i64,
    pub delivered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryTrip {
    pub trip_id: String,
    pub rider_id: String,
    pub stops: Vec<DeliveryStop>,
}

impl DeliveryTrip {
    pub fn total_cod_paise(&self) -> i64 {
        self.stops.iter().map(|s| s.cod_paise).sum()
    }

    pub fn pending_stops(&self) -> usize {
        self.stops.iter().filter(|s| !s.delivered).count()
    }
}

// ── 9. Fixed Asset Register, Straight-Line Depreciation & Maintenance ────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedAsset {
    pub asset_id: String,
    pub name: String,
    pub purchase_cost_paise: i64,
    pub salvage_value_paise: i64,
    pub useful_life_months: u32,
    pub accumulated_dep_paise: i64,
    pub next_maintenance_date: String, // YYYY-MM-DD
}

impl FixedAsset {
    pub fn monthly_depreciation_paise(&self) -> i64 {
        if self.useful_life_months == 0 {
            return 0;
        }
        let depreciable = (self.purchase_cost_paise - self.salvage_value_paise).max(0);
        let max_left = (depreciable - self.accumulated_dep_paise).max(0);
        let step = half_up_div(i128::from(depreciable), i128::from(self.useful_life_months)) as i64;
        step.min(max_left)
    }

    pub fn apply_monthly_depreciation(&mut self) -> i64 {
        let amt = self.monthly_depreciation_paise();
        self.accumulated_dep_paise += amt;
        amt
    }

    pub fn book_value_paise(&self) -> i64 {
        (self.purchase_cost_paise - self.accumulated_dep_paise).max(self.salvage_value_paise)
    }

    pub fn is_maintenance_due(&self, today_iso: &str) -> bool {
        !self.next_maintenance_date.is_empty() && self.next_maintenance_date.as_str() <= today_iso
    }
}

// ── 10. Daily P&L Utility Meter Readings ─────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UtilityReading {
    pub outlet_id: String,
    pub business_date: String,
    pub elec_open_kwh_x10: i64,
    pub elec_close_kwh_x10: i64,
    pub elec_tariff_paise_per_kwh: i64,
    pub gas_open_kg_x10: i64,
    pub gas_close_kg_x10: i64,
    pub gas_tariff_paise_per_kg: i64,
    pub water_open_kl_x10: i64,
    pub water_close_kl_x10: i64,
    pub water_tariff_paise_per_kl: i64,
}

impl UtilityReading {
    pub fn total_cost_paise(&self) -> Result<i64, &'static str> {
        let e = self.elec_close_kwh_x10 - self.elec_open_kwh_x10;
        let g = self.gas_close_kg_x10 - self.gas_open_kg_x10;
        let w = self.water_close_kl_x10 - self.water_open_kl_x10;
        if e < 0 || g < 0 || w < 0 {
            return Err("CLOSING_METER_BELOW_OPENING");
        }
        let ec = half_up_div(i128::from(e) * i128::from(self.elec_tariff_paise_per_kwh), 10);
        let gc = half_up_div(i128::from(g) * i128::from(self.gas_tariff_paise_per_kg), 10);
        let wc = half_up_div(i128::from(w) * i128::from(self.water_tariff_paise_per_kl), 10);
        Ok((ec + gc + wc) as i64)
    }

    pub fn breakdown_paise(&self) -> Result<BTreeMap<&'static str, i64>, &'static str> {
        let _ = self.total_cost_paise()?;
        let mut m = BTreeMap::new();
        m.insert("electricity", half_up_div(i128::from(self.elec_close_kwh_x10 - self.elec_open_kwh_x10) * i128::from(self.elec_tariff_paise_per_kwh), 10) as i64);
        m.insert("gas", half_up_div(i128::from(self.gas_close_kg_x10 - self.gas_open_kg_x10) * i128::from(self.gas_tariff_paise_per_kg), 10) as i64);
        m.insert("water", half_up_div(i128::from(self.water_close_kl_x10 - self.water_open_kl_x10) * i128::from(self.water_tariff_paise_per_kl), 10) as i64);
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_centers_bank_reconcile_and_budget_distribution() {
        let alloc = allocate_cost_centers(
            100_001,
            &[
                CostCenterWeight { center_id: "kitchen".into(), weight_bps: 5_000 },
                CostCenterWeight { center_id: "bar".into(), weight_bps: 3_000 },
                CostCenterWeight { center_id: "dining".into(), weight_bps: 2_000 },
            ],
        )
        .unwrap();
        assert_eq!(alloc.iter().map(|x| x.1).sum::<i64>(), 100_001);
        assert!(allocate_cost_centers(100, &[CostCenterWeight { center_id: "x".into(), weight_bps: 9000 }]).is_err());

        let mut bank = vec![BankTxnLine { id: "B1".into(), txn_date: "2026-12-30".into(), amount_paise: 50_000, reference: "UPI/INV-99/OK".into(), matched_ledger_id: None, clearance_date: None }];
        let books = vec![BookEntryLine { ledger_id: "L-9".into(), entry_date: "2026-12-30".into(), amount_paise: 50_000, reference: "INV-99".into() }];
        assert_eq!(reconcile_bank_statement(&mut bank, &books), 1);
        assert_eq!(bank[0].matched_ledger_id.as_deref(), Some("L-9"));

        let mut w = [833i64; 12];
        w[11] = 10_000 - (833 * 11);
        let dist = distribute_annual_budget(1_200_000, w).unwrap();
        assert_eq!(dist.iter().sum::<i64>(), 1_200_000);
    }

    #[test]
    fn fifo_grn_qc_landed_cost_reorder_and_variance() {
        let mut inv = LotInventory::default();
        inv.receive_grn(StockLot { lot_id: "L1".into(), sku: "MILK".into(), batch_no: "B1".into(), expiry_date: "2027-01-05".into(), qty_milli: 2_000, unit_cost_paise: 6_000, inspection: InspectionStatus::Pending }).unwrap();
        inv.receive_grn(StockLot { lot_id: "L2".into(), sku: "MILK".into(), batch_no: "B2".into(), expiry_date: "2027-01-12".into(), qty_milli: 3_000, unit_cost_paise: 7_000, inspection: InspectionStatus::Passed }).unwrap();
        // Only L2 is passed -> weighted avg = 7000
        assert_eq!(inv.weighted_avg_cost_paise("MILK"), 7_000);
        inv.approve_inspection("L1", InspectionStatus::Passed);
        assert_eq!(inv.weighted_avg_cost_paise("MILK"), 6_600);
        // FIFO pulls 2.000 from L1 (12,000) + 0.500 from L2 (3,500) = 15,500 paise
        assert_eq!(inv.consume_fifo("MILK", 2_500).unwrap(), 15_500);
        assert_eq!(inv.active_qty_milli("MILK"), 2_500);

        let mut lc = vec![
            LandedCostLine { sku: "COFFEE".into(), qty_milli: 1_000, base_value_paise: 100_000, allocated_extra_paise: 0, adjusted_unit_cost_paise: 0 },
            LandedCostLine { sku: "SUGAR".into(), qty_milli: 2_000, base_value_paise: 100_000, allocated_extra_paise: 0, adjusted_unit_cost_paise: 0 },
        ];
        apply_landed_cost(10_000, &mut lc).unwrap();
        assert_eq!(lc[0].adjusted_unit_cost_paise, 105_000);
        assert_eq!(lc[1].adjusted_unit_cost_paise, 52_500);

        let pos = generate_reorder_draft_pos(&[ReorderRule { sku: "COFFEE".into(), current_qty_milli: 500, reorder_level_milli: 1_000, target_qty_milli: 5_000, preferred_supplier: "Roaster A".into() }]);
        assert_eq!(pos[0].order_qty_milli, 4_500);

        let var = compute_stock_reconciliation("COFFEE", 2_000, 1_800, 100_000);
        assert_eq!(var.variance_milli, -200);
        assert_eq!(var.variance_value_paise, -20_000);
    }

    #[test]
    fn assets_depreciation_trips_and_utility_meters() {
        let mut oven = FixedAsset { asset_id: "AS-1".into(), name: "Deck Oven".into(), purchase_cost_paise: 12_000_000, salvage_value_paise: 2_000_000, useful_life_months: 100, accumulated_dep_paise: 0, next_maintenance_date: "2026-12-25".into() };
        assert_eq!(oven.apply_monthly_depreciation(), 100_000);
        assert_eq!(oven.book_value_paise(), 11_900_000);
        assert!(oven.is_maintenance_due("2026-12-30"));

        let trip = DeliveryTrip { trip_id: "TR-1".into(), rider_id: "R1".into(), stops: vec![DeliveryStop { order_id: "O1".into(), seq: 1, address: "A".into(), cod_paise: 25_000, delivered: false }] };
        assert_eq!(trip.total_cod_paise(), 25_000);
        assert_eq!(trip.pending_stops(), 1);

        let u = UtilityReading { outlet_id: "out-main".into(), business_date: "2026-12-30".into(), elec_open_kwh_x10: 1000, elec_close_kwh_x10: 1250, elec_tariff_paise_per_kwh: 900, gas_open_kg_x10: 100, gas_close_kg_x10: 145, gas_tariff_paise_per_kg: 11_000, water_open_kl_x10: 50, water_close_kl_x10: 60, water_tariff_paise_per_kl: 5_000 };
        // 25 kWh * 900 + 4.5 kg * 11000 + 1 kL * 5000 = 22500 + 49500 + 5000 = 77000
        assert_eq!(u.total_cost_paise().unwrap(), 77_000);
    }
}
