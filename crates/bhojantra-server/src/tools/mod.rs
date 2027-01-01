//! Modular full-CRUD persistent backend for EVERY tool in BHOJANTRA:
//! - `dashboard_reports`: live dashboard KPIs, sales/GST/expense reports, CWE-1236 CSV
//! - `catalog_menu`: categories, items (auto cache invalidation), modifiers, taxes, coupons, pickup points
//! - `pos_tables_orders`: orders listing/detail, multi-leg split-pay -> FY GST invoice + double-entry ledger, customers, tables & Seating PINs
//! - `inventory_suppliers`: ingredients, append-only stock movements, alerts, suppliers, PO receiving -> GRN lot + AP, inter-outlet transfers
//! - `accounting_gst_finance`: balanced double-entry ledger, period locks (`409`), live P&L, budgets + variance, AP/AR party invoices, franchise royalties
//! - `hr_staff_ops`: employees, leave `NoSelf`, warnings, grievances, payroll runs -> ledger, attendance logs, approvals, tasks, devices revoke, outlets/capabilities, settings
//!
//! All data is held in `ToolsDb` and persisted atomically (`.tmp` -> `sync_all` -> `rename`)
//! to `BHOJANTRA_DATA_DIR/bhojantra_tools_db.json` so restarts lose ZERO records.

pub mod accounting_gst_finance;
pub mod catalog_menu;
pub mod dashboard_reports;
pub mod hr_staff_ops;
pub mod inventory_suppliers;
pub mod pos_tables_orders;

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use bhojantra_core::rbac::RbacPolicy;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

pub const TOOLS_MANIFEST: [(&str, &str); 14] = [
    ("dashboard", "GET /v1/dashboard/summary"),
    ("reports", "GET /v1/reports/{sales,gst,expenses,export.csv}"),
    ("catalog", "CRUD /v1/catalog/{categories,items,modifiers,taxes,coupons,pickup-points}"),
    ("pos_orders", "GET /v1/orders, POST /v1/orders/{id}/split-pay, CRUD /v1/customers"),
    ("tables", "CRUD /v1/tables, POST /v1/tables/{id}/{open,close}"),
    ("inventory", "CRUD /v1/inventory/ingredients, GET /v1/inventory/{movements,alerts}"),
    ("suppliers_po", "CRUD /v1/suppliers, /v1/purchase-orders, POST /v1/purchase-orders/{id}/receive"),
    ("stock_transfers", "GET/POST /v1/stock-transfers, POST /v1/stock-transfers/{id}/transition"),
    ("accounting_gst", "GET/POST /v1/finance/{ledger,budgets,party-invoices,period-locks}, GET /v1/finance/{pnl,budgets/variance}"),
    ("franchise", "GET/POST /v1/franchise/partners, POST /v1/franchise/royalties/run"),
    ("hr_payroll", "CRUD /v1/hr/{employees,leaves,warnings,grievances,payroll-runs,attendance-logs}"),
    ("ops_approvals", "CRUD /v1/ops/{approvals,tasks}, GET /v1/ops/audit-logs"),
    ("devices", "GET/POST /v1/devices, POST /v1/devices/{id}/revoke"),
    ("settings_outlets", "GET/PUT /v1/outlets, /v1/outlets/{id}/capabilities, /v1/settings"),
];

// ── Catalog Models ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryRow {
    pub id: String,
    pub outlet_id: String,
    pub name: String,
    pub sort_order: i32,
    pub active: bool,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub image_url: String,
    #[serde(default)]
    pub color_hex: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub course_hint: String,
    #[serde(default)]
    pub updated_unix: u64,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MenuItemVariant {
    pub id: String,
    pub name: String,
    pub sku: String,
    pub price_paise: i64,
    pub cost_paise: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MenuItemRecipeLine {
    pub ingredient_id: String,
    pub qty_milli: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MenuItemRow {
    pub id: String,
    pub outlet_id: String,
    pub category_id: String,
    pub sku: String,
    pub name: String,
    pub hsn_sac: String,
    pub price_paise: i64,
    pub cost_paise: i64,
    pub tax_bps: i64,
    pub station: String,
    pub available: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub image_url: String,
    #[serde(default = "default_true")]
    pub is_veg: bool,
    #[serde(default)]
    pub is_bar_type: bool,
    #[serde(default)]
    pub spice_level: String,
    #[serde(default)]
    pub prep_time_minutes: u16,
    #[serde(default)]
    pub calories: u32,
    #[serde(default)]
    pub half_price_paise: Option<i64>,
    #[serde(default)]
    pub sold_by_weight: bool,
    #[serde(default)]
    pub weight_price_per_kg_paise: Option<i64>,
    #[serde(default)]
    pub is_combo: bool,
    #[serde(default)]
    pub variants: Vec<MenuItemVariant>,
    #[serde(default)]
    pub recipe: Vec<MenuItemRecipeLine>,
    #[serde(default)]
    pub modifier_group_ids: Vec<String>,
    #[serde(default)]
    pub allergens: Vec<String>,
    #[serde(default)]
    pub expiry_date: String,
    #[serde(default)]
    pub available_from: String,
    #[serde(default)]
    pub available_to: String,
    #[serde(default)]
    pub paused_until_unix: Option<u64>,
    #[serde(default)]
    pub course_hint: String,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default)]
    pub updated_unix: u64,
}

impl Default for MenuItemRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            outlet_id: "out-main".to_owned(),
            category_id: "cat-food".to_owned(),
            sku: String::new(),
            name: String::new(),
            hsn_sac: "996331".to_owned(),
            price_paise: 0,
            cost_paise: 0,
            tax_bps: 500,
            station: "kitchen".to_owned(),
            available: true,
            description: String::new(),
            image_url: String::new(),
            is_veg: true,
            is_bar_type: false,
            spice_level: "NONE".to_owned(),
            prep_time_minutes: 0,
            calories: 0,
            half_price_paise: None,
            sold_by_weight: false,
            weight_price_per_kg_paise: None,
            is_combo: false,
            variants: Vec::new(),
            recipe: Vec::new(),
            modifier_group_ids: Vec::new(),
            allergens: Vec::new(),
            expiry_date: String::new(),
            available_from: String::new(),
            available_to: String::new(),
            paused_until_unix: None,
            course_hint: String::new(),
            sort_order: 0,
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModifierRow {
    pub id: String,
    pub name: String,
    pub price_paise: i64,
    pub active: bool,
    #[serde(default)]
    pub outlet_id: String,
    #[serde(default)]
    pub category_id: Option<String>,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub cost_paise: i64,
    #[serde(default)]
    pub kitchen_note: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub sort_order: i32,
    #[serde(default)]
    pub ingredients: Vec<MenuItemRecipeLine>,
    #[serde(default)]
    pub allergens: Vec<String>,
    #[serde(default)]
    pub updated_unix: u64,
}

impl Default for ModifierRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            price_paise: 0,
            active: true,
            outlet_id: "out-main".to_owned(),
            category_id: None,
            group_id: None,
            cost_paise: 0,
            kitchen_note: String::new(),
            is_default: false,
            sort_order: 0,
            ingredients: Vec::new(),
            allergens: Vec::new(),
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaxRuleRow {
    pub id: String,
    pub title: String,
    pub rate_bps: i64,
    pub inclusive: bool,
    pub is_inter_state_igst: bool,
    #[serde(default)]
    pub is_vat: bool,
    #[serde(default)]
    pub is_fixed: bool,
    #[serde(default)]
    pub fixed_amount_paise: i64,
    #[serde(default)]
    pub tax_code: String,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub updated_unix: u64,
}

impl Default for TaxRuleRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            rate_bps: 500,
            inclusive: false,
            is_inter_state_igst: false,
            is_vat: false,
            is_fixed: false,
            fixed_amount_paise: 0,
            tax_code: String::new(),
            is_default: false,
            updated_unix: 0,
        }
    }
}

fn default_coupon_kind() -> String {
    "PERCENT".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CouponRow {
    pub code: String,
    pub pct_bps: i64,
    pub max_discount_paise: i64,
    pub min_order_paise: i64,
    pub active: bool,
    #[serde(default = "default_coupon_kind")]
    pub kind: String, // PERCENT | FLAT
    #[serde(default)]
    pub flat_discount_paise: i64,
    #[serde(default)]
    pub valid_from_unix: Option<u64>,
    #[serde(default)]
    pub valid_until_unix: Option<u64>,
    #[serde(default)]
    pub usage_limit: Option<u32>,
    #[serde(default)]
    pub used_count: u32,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub updated_unix: u64,
}

impl Default for CouponRow {
    fn default() -> Self {
        Self {
            code: String::new(),
            pct_bps: 1_000,
            max_discount_paise: 50_000,
            min_order_paise: 0,
            active: true,
            kind: "PERCENT".to_owned(),
            flat_discount_paise: 0,
            valid_from_unix: None,
            valid_until_unix: None,
            usage_limit: None,
            used_count: 0,
            description: String::new(),
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PickupPointRow {
    pub id: String,
    pub outlet_id: String,
    pub name: String,
    pub address: String,
    pub phone: String,
    pub active: bool,
    #[serde(default)]
    pub person_name: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub updated_unix: u64,
}

impl Default for PickupPointRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            outlet_id: "out-main".to_owned(),
            name: String::new(),
            address: String::new(),
            phone: String::new(),
            active: true,
            person_name: String::new(),
            instructions: String::new(),
            updated_unix: 0,
        }
    }
}

// ── POS / Table / Customer Models ────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomerRow {
    pub id: String,
    pub name: String,
    pub phone: String,
    pub email: String,
    pub gstin: String,
    pub visits: u32,
    pub total_spent_paise: i64,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub shipping_addresses: Vec<String>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub loyalty_points: i64,
    #[serde(default)]
    pub updated_unix: u64,
}

impl Default for CustomerRow {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            phone: String::new(),
            email: String::new(),
            gstin: String::new(),
            visits: 0,
            total_spent_paise: 0,
            address: String::new(),
            shipping_addresses: Vec::new(),
            notes: String::new(),
            loyalty_points: 0,
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableRow {
    pub id: String,
    pub outlet_id: String,
    pub label: String,
    pub zone: String,
    pub capacity: u8,
    pub occupied: bool,
    pub seating_pin_hash: Option<String>,
    pub pin_expires_unix: Option<u64>,
    pub active_order_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitPaymentLegRow {
    pub method: String,
    pub amount_paise: i64,
    pub reference: String,
    pub paid_unix: u64,
}

// ── Inventory / Supplier / PO / Transfer Models ──────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngredientRow {
    pub id: String,
    pub outlet_id: String,
    pub sku: String,
    pub name: String,
    pub unit: String,
    pub stock_milli: i64,
    pub alert_milli: i64,
    pub unit_cost_paise: i64,
    pub expiry_date: String,
    pub batch_no: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockMovementRow {
    pub id: u64,
    pub outlet_id: String,
    pub ingredient_id: String,
    pub kind: String, // purchase_in, waste, adjust, transfer_out, transfer_in
    pub qty_delta_milli: i64,
    pub reason: String,
    pub actor_id: String,
    pub timestamp_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupplierRow {
    pub id: String,
    pub name: String,
    pub contact: String,
    pub phone: String,
    pub email: String,
    pub gstin: String,
    pub payment_terms: String,
    pub payable_paise: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PurchaseOrderItem {
    pub ingredient_id: String,
    pub sku: String,
    pub qty_milli: i64,
    pub unit_cost_paise: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PurchaseOrderRow {
    pub id: String,
    pub outlet_id: String,
    pub supplier_id: String,
    pub status: String, // draft, approved, received, cancelled
    pub total_paise: i64,
    pub items: Vec<PurchaseOrderItem>,
    pub created_unix: u64,
    pub received_unix: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockTransferRow {
    pub id: String,
    pub from_outlet_id: String,
    pub to_outlet_id: String,
    pub ingredient_sku: String,
    pub qty_milli: i64,
    pub status: String, // pending, dispatched, received, cancelled
    pub actor_id: String,
    pub created_unix: u64,
}

// ── Accounting / GST / Budget / AP-AR / Franchise Models ─────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerLineRow {
    pub account_head: String,
    pub debit_paise: i64,
    pub credit_paise: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalEntryRow {
    pub id: String,
    pub outlet_id: String,
    pub month_key: String, // YYYY-MM
    pub entry_date: String,
    pub reference: String,
    pub memo: String,
    pub lines: Vec<LedgerLineRow>,
    pub actor_id: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetRow {
    pub id: String,
    pub outlet_id: String,
    pub month_key: String,
    pub category: String,
    pub planned_paise: i64,
    pub actual_paise: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartyInvoiceRow {
    pub id: String,
    pub outlet_id: String,
    pub kind: String, // payable | receivable
    pub party_name: String,
    pub invoice_ref: String,
    pub amount_paise: i64,
    pub paid_paise: i64,
    pub due_date: String,
    pub status: String, // open | partial | paid
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeriodLockRow {
    pub outlet_id: String,
    pub month_key: String,
    pub locked_by: String,
    pub locked_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FranchisePartnerRow {
    pub id: String,
    pub partner_name: String,
    pub outlet_id: String,
    pub email: String,
    pub royalty_bps: i64,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoyaltyRunRow {
    pub id: String,
    pub partner_id: String,
    pub outlet_id: String,
    pub month_key: String,
    pub gross_sales_paise: i64,
    pub royalty_paise: i64,
    pub gst_paise: i64,
    pub total_invoice_paise: i64,
}

// ── HR / Ops / Devices / Settings Models ─────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmployeeRow {
    pub id: String,
    pub emp_code: String,
    pub outlet_id: String,
    pub full_name: String,
    pub designation: String,
    pub role: String,
    pub monthly_ctc_paise: i64,
    pub annual_leave_cap: u32,
    pub leaves_used: u32,
    pub face_consent: bool,
    pub biometric_revoked: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeaveRequestRow {
    pub id: String,
    pub employee_id: String,
    pub requester_user_id: String,
    pub outlet_id: String,
    pub leave_type: String,
    pub days: u32,
    pub start_date: String,
    pub end_date: String,
    pub reason: String,
    pub status: String, // pending | approved | rejected
    pub decided_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WarningRow {
    pub id: String,
    pub employee_id: String,
    pub outlet_id: String,
    pub severity: String,
    pub message: String,
    pub issued_by: String,
    pub issued_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrievanceRow {
    pub id: String,
    pub employee_id: String,
    pub outlet_id: String,
    pub subject: String,
    pub status: String, // open | investigating | resolved
    pub resolution_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PayrollRunRow {
    pub id: String,
    pub outlet_id: String,
    pub month_key: String,
    pub employee_count: usize,
    pub gross_paise: i64,
    pub deductions_paise: i64,
    pub tds_paise: i64,
    pub net_paise: i64,
    pub run_by: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttendanceLogRow {
    pub id: String,
    pub emp_code: String,
    pub outlet_id: String,
    pub mode: String, // face_qr | qr_geo | manual
    pub similarity_x1000: i64,
    pub timestamp_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRow {
    pub id: String,
    pub kind: String,
    pub reference: String,
    pub outlet_id: String,
    pub requester_user_id: String,
    pub summary: String,
    pub status: String, // pending | approved | rejected
    pub decided_by: Option<String>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpsTaskRow {
    pub id: String,
    pub outlet_id: String,
    pub title: String,
    pub due_hhmm: String,
    pub assigned_role: String,
    pub completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedDeviceRow {
    pub id: String,
    pub user_id: String,
    pub label: String,
    pub fingerprint_hash: String,
    pub last_seen_unix: u64,
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceSettingsRow {
    pub business_name: String,
    pub gstin: String,
    pub fssai: String,
    pub currency_code: String,
    pub default_tax_bps: i64,
    pub inter_state_igst: bool,
    pub default_day_cutoff_minutes: u16,
    pub rbac_policy: RbacPolicy,
}

impl Default for WorkspaceSettingsRow {
    fn default() -> Self {
        Self {
            business_name: bhojantra_core::brand::APP_NAME.to_owned(),
            gstin: "09ABCDE1234F1Z5".to_owned(),
            fssai: "12724001000123".to_owned(),
            currency_code: "INR".to_owned(),
            default_tax_bps: 500,
            inter_state_igst: false,
            default_day_cutoff_minutes: 180,
            rbac_policy: RbacPolicy::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolsDb {
    pub categories: BTreeMap<String, CategoryRow>,
    pub menu_items: BTreeMap<String, MenuItemRow>,
    pub modifiers: BTreeMap<String, ModifierRow>,
    pub tax_rules: BTreeMap<String, TaxRuleRow>,
    pub coupons: BTreeMap<String, CouponRow>,
    pub pickup_points: BTreeMap<String, PickupPointRow>,
    pub customers: BTreeMap<String, CustomerRow>,
    pub tables: BTreeMap<String, TableRow>,
    pub order_payments: BTreeMap<String, Vec<SplitPaymentLegRow>>,
    pub ingredients: BTreeMap<String, IngredientRow>,
    pub stock_movements: Vec<StockMovementRow>,
    pub suppliers: BTreeMap<String, SupplierRow>,
    pub purchase_orders: BTreeMap<String, PurchaseOrderRow>,
    pub stock_transfers: BTreeMap<String, StockTransferRow>,
    pub journal: Vec<JournalEntryRow>,
    pub budgets: BTreeMap<String, BudgetRow>,
    pub party_invoices: BTreeMap<String, PartyInvoiceRow>,
    pub period_locks: BTreeMap<String, PeriodLockRow>, // key = "{outlet_id}:{month_key}"
    pub franchise_partners: BTreeMap<String, FranchisePartnerRow>,
    pub royalty_runs: Vec<RoyaltyRunRow>,
    pub employees: BTreeMap<String, EmployeeRow>,
    pub leaves: BTreeMap<String, LeaveRequestRow>,
    pub warnings: Vec<WarningRow>,
    pub grievances: BTreeMap<String, GrievanceRow>,
    pub payroll_runs: Vec<PayrollRunRow>,
    pub attendance_logs: Vec<AttendanceLogRow>,
    pub approvals: BTreeMap<String, ApprovalRow>,
    pub ops_tasks: BTreeMap<String, OpsTaskRow>,
    pub devices: BTreeMap<String, TrustedDeviceRow>,
    pub settings: WorkspaceSettingsRow,
    pub next_move_id: u64,
}

impl Default for ToolsDb {
    fn default() -> Self {
        Self::seeded()
    }
}

impl ToolsDb {
    pub fn seeded() -> Self {
        let mut categories = BTreeMap::new();
        categories.insert(
            "cat-bev".into(),
            CategoryRow {
                id: "cat-bev".into(),
                outlet_id: "out-main".into(),
                name: "Beverages".into(),
                sort_order: 1,
                active: true,
                slug: "beverages".into(),
                description: "Hot and cold brews".into(),
                icon: "Coffee".into(),
                image_url: String::new(),
                color_hex: "#6F4E37".into(),
                parent_id: None,
                course_hint: "drink".into(),
                updated_unix: 0,
            },
        );
        categories.insert(
            "cat-food".into(),
            CategoryRow {
                id: "cat-food".into(),
                outlet_id: "out-main".into(),
                name: "Kitchen Specials".into(),
                sort_order: 2,
                active: true,
                slug: "kitchen-specials".into(),
                description: "Signature fresh dishes".into(),
                icon: "UtensilsCrossed".into(),
                image_url: String::new(),
                color_hex: "#8B5A2B".into(),
                parent_id: None,
                course_hint: "main".into(),
                updated_unix: 0,
            },
        );

        let mut menu_items = BTreeMap::new();
        menu_items.insert(
            "itm-chai".into(),
            MenuItemRow {
                id: "itm-chai".into(),
                outlet_id: "out-main".into(),
                category_id: "cat-bev".into(),
                sku: "BEV-001".into(),
                name: "Masala Chai".into(),
                hsn_sac: "2101".into(),
                price_paise: 4_000,
                cost_paise: 1_200,
                tax_bps: 500,
                station: "hot".into(),
                available: true,
                sort_order: 1,
                ..MenuItemRow::default()
            },
        );
        menu_items.insert(
            "itm-paneer".into(),
            MenuItemRow {
                id: "itm-paneer".into(),
                outlet_id: "out-main".into(),
                category_id: "cat-food".into(),
                sku: "FOOD-101".into(),
                name: "Paneer Tikka Roll".into(),
                hsn_sac: "996331".into(),
                price_paise: 22_000,
                cost_paise: 8_500,
                tax_bps: 500,
                station: "grill".into(),
                available: true,
                sort_order: 2,
                ..MenuItemRow::default()
            },
        );

        let mut tax_rules = BTreeMap::new();
        tax_rules.insert(
            "gst-5".into(),
            TaxRuleRow { id: "gst-5".into(), title: "GST 5% (CGST 2.5% + SGST 2.5%)".into(), rate_bps: 500, inclusive: false, is_inter_state_igst: false, is_default: true, ..TaxRuleRow::default() },
        );
        tax_rules.insert(
            "gst-18".into(),
            TaxRuleRow { id: "gst-18".into(), title: "GST 18% (Services / IGST)".into(), rate_bps: 1_800, inclusive: false, is_inter_state_igst: true, ..TaxRuleRow::default() },
        );

        let mut tables = BTreeMap::new();
        for (id, lbl, cap) in [("tbl-1", "T-01", 4), ("tbl-2", "T-02", 4), ("tbl-3", "T-03", 6)] {
            tables.insert(
                id.into(),
                TableRow { id: id.into(), outlet_id: "out-main".into(), label: lbl.into(), zone: "Main".into(), capacity: cap, occupied: false, seating_pin_hash: None, pin_expires_unix: None, active_order_id: None },
            );
        }

        let mut ingredients = BTreeMap::new();
        ingredients.insert(
            "ing-milk".into(),
            IngredientRow { id: "ing-milk".into(), outlet_id: "out-main".into(), sku: "MILK-FULL".into(), name: "Full Cream Milk".into(), unit: "L".into(), stock_milli: 12_000, alert_milli: 5_000, unit_cost_paise: 6_200, expiry_date: "2027-01-05".into(), batch_no: "B-101".into() },
        );
        ingredients.insert(
            "ing-milk-n".into(),
            IngredientRow { id: "ing-milk-n".into(), outlet_id: "out-north".into(), sku: "MILK-FULL".into(), name: "Full Cream Milk".into(), unit: "L".into(), stock_milli: 4_000, alert_milli: 5_000, unit_cost_paise: 6_200, expiry_date: "2027-01-06".into(), batch_no: "B-102".into() },
        );

        let mut employees = BTreeMap::new();
        employees.insert(
            "emp-101".into(),
            EmployeeRow { id: "emp-101".into(), emp_code: "EMP-101".into(), outlet_id: "out-main".into(), full_name: "Alex Morgan".into(), designation: "Founder".into(), role: "Founder".into(), monthly_ctc_paise: 12_000_000, annual_leave_cap: 24, leaves_used: 2, face_consent: true, biometric_revoked: false, active: true },
        );
        employees.insert(
            "emp-104".into(),
            EmployeeRow { id: "emp-104".into(), emp_code: "EMP-104".into(), outlet_id: "out-main".into(), full_name: "Sora Tanaka".into(), designation: "Biller".into(), role: "Biller".into(), monthly_ctc_paise: 3_000_000, annual_leave_cap: 18, leaves_used: 1, face_consent: true, biometric_revoked: false, active: true },
        );

        Self {
            categories,
            menu_items,
            modifiers: BTreeMap::new(),
            tax_rules,
            coupons: BTreeMap::new(),
            pickup_points: BTreeMap::new(),
            customers: BTreeMap::new(),
            tables,
            order_payments: BTreeMap::new(),
            ingredients,
            stock_movements: Vec::new(),
            suppliers: BTreeMap::new(),
            purchase_orders: BTreeMap::new(),
            stock_transfers: BTreeMap::new(),
            journal: Vec::new(),
            budgets: BTreeMap::new(),
            party_invoices: BTreeMap::new(),
            period_locks: BTreeMap::new(),
            franchise_partners: BTreeMap::new(),
            royalty_runs: Vec::new(),
            employees,
            leaves: BTreeMap::new(),
            warnings: Vec::new(),
            grievances: BTreeMap::new(),
            payroll_runs: Vec::new(),
            attendance_logs: Vec::new(),
            approvals: BTreeMap::new(),
            ops_tasks: BTreeMap::new(),
            devices: BTreeMap::new(),
            settings: WorkspaceSettingsRow::default(),
            next_move_id: 1,
        }
    }

    pub fn is_period_locked(&self, outlet_id: &str, month_key: &str) -> bool {
        self.period_locks.contains_key(&format!("{outlet_id}:{month_key}"))
            || self.period_locks.contains_key(&format!("*:{month_key}"))
    }

    pub fn record_stock_movement(
        &mut self,
        outlet_id: &str,
        ingredient_id: &str,
        kind: &str,
        qty_delta_milli: i64,
        reason: &str,
        actor_id: &str,
        now: u64,
    ) {
        let id = self.next_move_id;
        self.next_move_id += 1;
        self.stock_movements.push(StockMovementRow {
            id,
            outlet_id: outlet_id.to_owned(),
            ingredient_id: ingredient_id.to_owned(),
            kind: kind.to_owned(),
            qty_delta_milli,
            reason: reason.to_owned(),
            actor_id: actor_id.to_owned(),
            timestamp_unix: now,
        });
    }

    /// Posts a strictly balanced double-entry journal entry (`sum(DR) == sum(CR)`)
    /// unless the target accounting period is locked.
    pub fn post_journal_entry(&mut self, entry: JournalEntryRow) -> Result<(), &'static str> {
        if self.is_period_locked(&entry.outlet_id, &entry.month_key) {
            return Err("PERIOD_LOCKED");
        }
        if entry.lines.len() < 2 {
            return Err("JOURNAL_NEEDS_AT_LEAST_2_LINES");
        }
        let dr: i128 = entry.lines.iter().map(|l| i128::from(l.debit_paise)).sum();
        let cr: i128 = entry.lines.iter().map(|l| i128::from(l.credit_paise)).sum();
        if dr <= 0 || dr != cr || entry.lines.iter().any(|l| l.debit_paise < 0 || l.credit_paise < 0) {
            return Err("UNBALANCED_DOUBLE_ENTRY");
        }
        self.journal.push(entry);
        Ok(())
    }

    /// Atomic durable save (write `.tmp` -> `sync_all` -> `rename`).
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

pub(crate) fn query_param<'a>(req: &'a HttpRequest, key: &str) -> Option<&'a str> {
    req.query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key && !v.is_empty()).then_some(v)
    })
}

pub(crate) fn month_key_from_date(date_iso: &str) -> String {
    if date_iso.len() >= 7 {
        date_iso[..7].to_owned()
    } else {
        "2026-12".to_owned()
    }
}

impl ServerState {
    pub(crate) fn dispatch_tools(&mut self, req: &HttpRequest, now: u64) -> Option<HttpResponse> {
        if req.method == "GET" && req.path == "/v1/tools/manifest" {
            let list: Vec<_> = TOOLS_MANIFEST
                .iter()
                .map(|(tool, routes)| json!({ "tool": tool, "routes": routes }))
                .collect();
            return Some(HttpResponse::json(
                "200 OK",
                json!({ "count": list.len(), "tools": list }),
            ));
        }

        if let Some(r) = self.dispatch_dashboard_reports(req, now) {
            return Some(r);
        }
        if let Some(r) = self.dispatch_catalog(req, now) {
            return Some(r);
        }
        if let Some(r) = self.dispatch_pos_tables(req, now) {
            return Some(r);
        }
        if let Some(r) = self.dispatch_inventory(req, now) {
            return Some(r);
        }
        if let Some(r) = self.dispatch_finance(req, now) {
            return Some(r);
        }
        if let Some(r) = self.dispatch_hr_ops(req, now) {
            return Some(r);
        }
        None
    }
}
