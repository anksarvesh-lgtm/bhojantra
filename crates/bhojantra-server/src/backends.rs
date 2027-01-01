//! Clean-room BHOJANTRA backend router covering all 17 operational modules,
//! 7 authentication methods, Pay-at-Outlet guard, UUIDv7 + CAS 409 lifecycle,
//! KDS zero-price projection, unified `menu:v3:` cache invalidation, NoSelf
//! cash approvals, geofence/QR attendance, retry outbox, and signed backups.

use crate::auth::{AuthStore, AUTH_CACHE_TTL_SECS, MFA_DAY_TTL_SECS, PBKDF2_ITERATIONS};
use crate::backup::{
    BackupEnvelope, BACKUP_CRON_IST, BACKUP_LINK_TTL_SECS, BACKUP_RETENTION_DAYS,
};
use crate::config::ServerConfig;
use crate::outbox::{
    RetryOutbox, ALERT_AFTER_FAILS, MAX_RESENDS_PER_HOUR, RESEND_COOLDOWN_SECS, RETRY_BACKOFF_SECS,
};
use bhojantra_core::api_contract::menu_cache_key;
use bhojantra_core::brand;
use bhojantra_core::ledger_math::{
    business_date_ist, compute_order_pricing_paise, format_fy_invoice_no, new_uuid_v7,
    AcceptanceState, BillingState, KotState, LifecycleError, OrderLifecycle, PricingBreakdownPaise,
    PricingInput, PricingLineInput, DEFAULT_DAY_CUTOFF_MINUTES, MAX_CASH_AMOUNT_PAISE,
    TEMP_OFFLINE_PREFIX,
};
use bhojantra_core::models::{OutletCapabilities, Role, ServiceModePreset};
use bhojantra_core::rbac::{self, RbacPolicy};
use bhojantra_core::security::{verify_attendance_qr, verify_geofence, verify_polygon_geofence};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

/// All 17 modular backend domain slices exposed by `bhojantra-server`.
pub const BACKEND_MODULES: [&str; 17] = [
    "founder",
    "owner",
    "admin",
    "manager",
    "accountant",
    "auditor",
    "accounts",
    "staff",
    "kitchen",
    "multi_outlet",
    "inventory",
    "finance",
    "franchise",
    "hr",
    "payroll_v2",
    "tasks",
    "mod",
];

/// Strict 15 cash-counter entry categories.
pub const CASH_CATEGORIES: [&str; 15] = [
    "opening_float",
    "cash_sale",
    "petty_expense",
    "vendor_payout",
    "staff_advance",
    "owner_draw",
    "bank_deposit",
    "refund_payout",
    "tip_payout",
    "delivery_cod",
    "packaging_buy",
    "utility_bill",
    "maintenance",
    "correction_in",
    "correction_out",
];

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn bearer_or_cookie_token(&self) -> Option<String> {
        if let Some(auth) = self.header("authorization") {
            if let Some(tok) = auth.strip_prefix("Bearer ").or_else(|| auth.strip_prefix("bearer ")) {
                let t = tok.trim();
                if !t.is_empty() {
                    return Some(t.to_owned());
                }
            }
        }
        if let Some(cookie) = self.header("cookie") {
            for part in cookie.split(';') {
                if let Some((k, v)) = part.trim().split_once('=') {
                    if k.starts_with("bj_") && k.ends_with("_session") && !v.trim().is_empty() {
                        return Some(v.trim().to_owned());
                    }
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: &'static str,
    pub body: String,
    pub raw_body: Option<Vec<u8>>,
    pub extra_headers: Vec<(String, String)>,
}

impl HttpResponse {
    pub fn json(status: &'static str, value: Value) -> Self {
        Self {
            status,
            body: value.to_string(),
            raw_body: None,
            extra_headers: Vec::new(),
        }
    }

    pub fn with_header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.extra_headers.push((k.into(), v.into()));
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutletRecord {
    pub id: String,
    pub code: String,
    pub name: String,
    pub day_cutoff_minutes: u16,
    pub lat: f64,
    pub lng: f64,
    pub geofence_radius_m: f64,
    pub polygon_vertices: Vec<(f64, f64)>,
    pub qr_secret: String,
    pub invoice_serial: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderLineDto {
    pub item_name: String,
    pub station: String,
    pub notes: String,
    pub unit_price_paise: i64,
    #[serde(default)]
    pub modifiers_paise: Vec<i64>,
    pub qty: i64,
    #[serde(default)]
    pub discount_bps: i64,
    #[serde(default)]
    pub discount_flat_paise: i64,
    #[serde(default = "default_gst_bps")]
    pub tax_bps: i64,
    #[serde(default)]
    pub tax_inclusive: bool,
}

fn default_gst_bps() -> i64 {
    500
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredOrder {
    pub id: String,
    pub temp_offline_id: Option<String>,
    pub outlet_id: String,
    pub outlet_code: String,
    pub business_date: String,
    pub invoice_no: Option<String>,
    pub lifecycle: OrderLifecycle,
    pub pricing: PricingBreakdownPaise,
    pub items: Vec<OrderLineDto>,
    pub customer_phone: Option<String>,
    pub payment_method: String,
    pub void_reason: Option<String>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CashEntry {
    pub id: u64,
    pub outlet_id: String,
    pub category: String,
    pub amount_paise: i64,
    pub direction: String,
    pub note: String,
    pub requester_id: String,
    pub status: String,
    pub approved_by: Option<String>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: u64,
    pub actor_id: String,
    pub action: String,
    pub target: String,
    pub outlet_id: String,
    pub timestamp_unix: u64,
    pub detail: String,
    #[serde(default)]
    pub client_ip: String,
    #[serde(default)]
    pub user_agent: String,
    #[serde(default)]
    pub prev_hash: String,
    #[serde(default)]
    pub entry_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRecord {
    pub id: String,
    pub envelope: BackupEnvelope,
    pub ciphertext_hex: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone)]
pub struct ServerState {
    pub cfg: ServerConfig,
    pub auth: AuthStore,
    pub outbox: RetryOutbox,
    pub rbac_policy: RbacPolicy,
    pub outlets: BTreeMap<String, OutletRecord>,
    pub outlet_capabilities: BTreeMap<String, OutletCapabilities>,
    pub orders: BTreeMap<String, StoredOrder>,
    pub cash_entries: Vec<CashEntry>,
    pub audit_logs: Vec<AuditLogEntry>,
    pub menu_cache: BTreeMap<String, u64>,
    pub backups: Vec<BackupRecord>,
    pub pbkdf2_iterations: u32,
    pub phase3: crate::phase3_routes::Phase3State,
    pub phase4: crate::phase4_routes::Phase4State,
    pub phase5: crate::phase5_routes::Phase5State,
    #[cfg(not(target_os = "android"))]
    pub phase6: crate::phase6_routes::Phase6State,
    #[cfg(not(target_os = "android"))]
    pub messaging_ops: crate::messaging_ops_routes::MessagingOpsState,
    pub suite_face: crate::face_and_suite_routes::SuiteAndFaceState,
    pub att_qr: crate::outlet_attendance_qr_routes::AttendanceQrState,
    pub backup_mgr: crate::backup_ops_routes::BackupManagerState,
    pub dpdp: crate::dpdp_routes::DpdpState,
    pub links: crate::signed_links_routes::SignedLinksState,
    pub dashboard_prefs: BTreeMap<String, crate::dashboard_live_routes::DashboardPrefs>,
    pub expenses: crate::expense_reports_routes::ExpenseState,
    pub excel_imports: crate::excel_io_routes::ExcelImportState,
    pub modifier_groups: crate::modifiers_routes::ModifierGroupState,
    pub kitchen_ops: crate::kitchen_floor_bar_rooms_routes::KitchenFloorOpsState,
    pub hr_ops: crate::hr_ops_routes::HrOpsExtState,
    pub print_qr: crate::print_qr_routes::PrintQrState,
    pub smart_suggestions: crate::smart_suggestions_routes::SmartSuggestionsState,
    pub tax_rules_ext: crate::tax_rules_ext_routes::TaxRulesExtState,
    pub coupons_ext: crate::coupons_promos_ext_routes::CouponsPromosExtState,
    pub pickup_ext: crate::pickup_points_ext_routes::PickupPointsExtState,
    pub pause_allergens_ext: crate::pause_allergens_ext_routes::PauseAllergensExtState,
    pub order_pricing_ext: crate::order_pricing_ext_routes::OrderPricingExtState,
    pub payment_policy_ext: crate::pay_at_outlet_policy_routes::PaymentPolicyExtState,
    pub order_stages_ext: crate::order_stages_ext_routes::OrderStagesExtState,
    pub settlement_ext: crate::settlement_ledger_ext_routes::SettlementExtState,
    pub order_cancel_ext: crate::order_cancel_ext_routes::OrderCancelExtState,
    pub customers_ext: crate::customers_ext_routes::CustomersExtState,
    pub counters_ext: crate::counters_dayclose_ext_routes::CountersDayCloseExtState,
    pub offline_sync_ext: crate::offline_sync_ext_routes::OfflineSyncExtState,
    pub aggregator_ext: crate::aggregator_ext_routes::AggregatorExtState,
    pub kds_display_ext: crate::kds_display_ext_routes::KdsDisplayExtState,
    pub kot_tickets_ext: crate::kot_tickets_ext_routes::KotTicketsExtState,
    pub course_watchdog_ext: crate::course_watchdog_ext_routes::CourseWatchdogExtState,
    pub tables_pin_ext: crate::tables_pin_ext_routes::TablesPinExtState,
    pub table_ops_ext: crate::table_ops_ext_routes::TableOpsExtState,
    pub reservations_ext: crate::reservations_ext_routes::ReservationsExtState,
    pub bar_ml_ext: crate::bar_ml_ext_routes::BarMlExtState,
    pub guest_rooms_ext: crate::guest_rooms_ext_routes::GuestRoomsExtState,
    pub qr_dining_ext: crate::qr_dining_ext_routes::QrDiningExtState,
    pub stock_alerts_ext: crate::stock_alerts_ext_routes::StockAlertsExtState,
    pub suppliers_ext: crate::suppliers_ext_routes::SuppliersExtState,
    pub po_grn_ext: crate::po_grn_ext_routes::PoGrnExtState,
    pub stock_costing_ext: crate::stock_costing_ext_routes::StockCostingExtState,
    pub reorder_reconcile_ext: crate::reorder_reconcile_ext_routes::ReorderReconcileExtState,
    pub stock_transfers_ext: crate::stock_transfers_ext_routes::StockTransfersExtState,
    pub assets_ext: crate::assets_ext_routes::AssetsExtState,
    pub utilities_ext: crate::utilities_ext_routes::UtilitiesExtState,
    pub double_entry_ext: crate::double_entry_ext_routes::DoubleEntryExtState,
    pub period_locks_ext: crate::period_locks_ext_routes::PeriodLocksExtState,
    pub pnl_ext: crate::pnl_ext_routes::PnlExtState,
    pub finance_ops_ext: crate::finance_ops_ext_routes::FinanceOpsExtState,
    pub cash_franchise_ext: crate::cash_franchise_einvoice_ext_routes::CashFranchiseExtState,
    pub hr_staff_ext: crate::hr_staff_ext_routes::HrStaffExtState,
    pub hr_lifecycle_ext: crate::hr_lifecycle_ext_routes::HrLifecycleExtState,
    pub ops_outlets_ext: crate::ops_inbox_tasks_outlets_ext_routes::OpsOutletsExtState,
    pub settings_print_ext: crate::settings_print_ext_routes::SettingsPrintExtState,
    pub print_qr_ext: crate::printers_pdf_qr_ext_routes::PrintQrExtState,
    pub ui_prefs_ext: crate::ui_manifest_ext_routes::UiPrefsExtState,
    pub ingredients_ext: crate::ingredients_ext_routes::IngredientsExtState,
    pub integrations_ext: crate::integrations_ext_routes::IntegrationsExtState,
    pub founder_ext: crate::founder_tools_ext_routes::FounderToolsExtState,
    pub staff_portals: crate::staff_portals_ext_routes::StaffPortalsExtState,
    pub micro_llm: crate::micro_llm_routes::MicroLlmState,
    pub tools: crate::tools::ToolsDb,
    pub data_path: Option<std::path::PathBuf>,
    next_cash_id: u64,
    next_audit_id: u64,
}

impl ServerState {
    pub fn seeded(cfg: ServerConfig) -> Self {
        let mut outlets = BTreeMap::new();
        outlets.insert(
            "out-main".to_owned(),
            OutletRecord {
                id: "out-main".to_owned(),
                code: "BJ-01".to_owned(),
                name: "BHOJANTRA Flagship".to_owned(),
                day_cutoff_minutes: DEFAULT_DAY_CUTOFF_MINUTES,
                lat: 26.7606,
                lng: 83.3732,
                geofence_radius_m: 150.0,
                polygon_vertices: vec![
                    (26.7600, 83.3725),
                    (26.7600, 83.3740),
                    (26.7615, 83.3740),
                    (26.7615, 83.3725),
                ],
                qr_secret: "outlet-main-qr-secret-2026".to_owned(),
                invoice_serial: 0,
            },
        );
        outlets.insert(
            "out-north".to_owned(),
            OutletRecord {
                id: "out-north".to_owned(),
                code: "BJ-02".to_owned(),
                name: "BHOJANTRA North".to_owned(),
                day_cutoff_minutes: 120,
                lat: 26.7800,
                lng: 83.3900,
                geofence_radius_m: 200.0,
                polygon_vertices: vec![],
                qr_secret: "outlet-north-qr-secret-2026".to_owned(),
                invoice_serial: 0,
            },
        );
        outlets.insert(
            "out-west".to_owned(),
            OutletRecord {
                id: "out-west".to_owned(),
                code: "BJ-03".to_owned(),
                name: "BHOJANTRA Cloud Kitchen".to_owned(),
                day_cutoff_minutes: DEFAULT_DAY_CUTOFF_MINUTES,
                lat: 26.7450,
                lng: 83.3500,
                geofence_radius_m: 100.0,
                polygon_vertices: vec![],
                qr_secret: "outlet-west-qr-secret-2026".to_owned(),
                invoice_serial: 0,
            },
        );

        let mut caps = BTreeMap::new();
        let mut main_caps = OutletCapabilities::default();
        main_caps.online_payments_enabled = false; // Strict Pay-at-Outlet default
        caps.insert("out-main".to_owned(), main_caps);

        let mut north_caps = OutletCapabilities::default();
        north_caps.apply_preset(ServiceModePreset::DineInAndTakeaway);
        north_caps.online_payments_enabled = false;
        caps.insert("out-north".to_owned(), north_caps);

        let mut west_caps = OutletCapabilities::default();
        west_caps.apply_preset(ServiceModePreset::CloudKitchen);
        west_caps.online_payments_enabled = false;
        caps.insert("out-west".to_owned(), west_caps);

        let mut menu_cache = BTreeMap::new();
        for oid in outlets.keys() {
            menu_cache.insert(menu_cache_key(oid), 1);
        }

        let production_mode = cfg.production_mode;
        let pbkdf2_iterations = if production_mode {
            PBKDF2_ITERATIONS
        } else {
            1_000
        };

        let data_path = std::env::var("BHOJANTRA_DATA_DIR")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(|d| std::path::PathBuf::from(d).join("bhojantra_tools_db.json"));
        let tools = data_path
            .as_deref()
            .and_then(|p| crate::tools::ToolsDb::load_from(p).ok())
            .unwrap_or_else(crate::tools::ToolsDb::seeded);
        let att_qr = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_attendance_qr.json"))
            .and_then(|p| crate::outlet_attendance_qr_routes::AttendanceQrState::load_from(&p).ok())
            .unwrap_or_default();
        let mut suite_face = crate::face_and_suite_routes::SuiteAndFaceState::seeded(production_mode);
        if let Some(fv_path) = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_face_vault.json"))
        {
            let _ = suite_face.load_into(&fv_path);
        }
        let audit_logs = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_audit_logs.json"))
            .and_then(|p| crate::audit_log_routes::load_audit_logs_from(&p).ok())
            .unwrap_or_default();
        let next_audit_id = audit_logs.last().map_or(1, |e| e.id + 1);
        let dpdp = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_dpdp.json"))
            .and_then(|p| crate::dpdp_routes::DpdpState::load_from(&p).ok())
            .unwrap_or_default();
        let links = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_links.json"))
            .and_then(|p| crate::signed_links_routes::SignedLinksState::load_from(&p).ok())
            .unwrap_or_default();
        let expenses = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_expenses.json"))
            .and_then(|p| crate::expense_reports_routes::ExpenseState::load_from(&p).ok())
            .unwrap_or_default();
        let excel_imports = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_excel_imports.json"))
            .and_then(|p| crate::excel_io_routes::ExcelImportState::load_from(&p).ok())
            .unwrap_or_default();
        let modifier_groups = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_modifier_groups.json"))
            .and_then(|p| crate::modifiers_routes::ModifierGroupState::load_from(&p).ok())
            .unwrap_or_default();
        let kitchen_ops = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_rooms_ops.json"))
            .and_then(|p| crate::kitchen_floor_bar_rooms_routes::KitchenFloorOpsState::load_from(&p).ok())
            .unwrap_or_default();
        let hr_ops = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_hr_ops.json"))
            .and_then(|p| crate::hr_ops_routes::HrOpsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let print_qr = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_print_qr.json"))
            .and_then(|p| crate::print_qr_routes::PrintQrState::load_from(&p).ok())
            .unwrap_or_default();
        #[cfg(not(target_os = "android"))]
        let messaging_ops = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_messaging_ops.json"))
            .and_then(|p| crate::messaging_ops_routes::MessagingOpsState::load_from(&p).ok())
            .unwrap_or_default();
        let smart_suggestions = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_smart_suggestions.json"))
            .and_then(|p| crate::smart_suggestions_routes::SmartSuggestionsState::load_from(&p).ok())
            .unwrap_or_default();
        let tax_rules_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_tax_rules.json"))
            .and_then(|p| crate::tax_rules_ext_routes::TaxRulesExtState::load_from(&p).ok())
            .unwrap_or_default();
        let coupons_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_coupons_promos.json"))
            .and_then(|p| crate::coupons_promos_ext_routes::CouponsPromosExtState::load_from(&p).ok())
            .unwrap_or_default();
        let pickup_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_pickup_points.json"))
            .and_then(|p| crate::pickup_points_ext_routes::PickupPointsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let pause_allergens_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_pauses_allergens.json"))
            .and_then(|p| crate::pause_allergens_ext_routes::PauseAllergensExtState::load_from(&p).ok())
            .unwrap_or_default();
        let order_pricing_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_order_pricing.json"))
            .and_then(|p| crate::order_pricing_ext_routes::OrderPricingExtState::load_from(&p).ok())
            .unwrap_or_default();
        let payment_policy_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_payment_policy.json"))
            .and_then(|p| crate::pay_at_outlet_policy_routes::PaymentPolicyExtState::load_from(&p).ok())
            .unwrap_or_default();
        let order_stages_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_order_stages.json"))
            .and_then(|p| crate::order_stages_ext_routes::OrderStagesExtState::load_from(&p).ok())
            .unwrap_or_default();
        let settlement_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_settlement_ext.json"))
            .and_then(|p| crate::settlement_ledger_ext_routes::SettlementExtState::load_from(&p).ok())
            .unwrap_or_default();
        let order_cancel_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_order_cancels.json"))
            .and_then(|p| crate::order_cancel_ext_routes::OrderCancelExtState::load_from(&p).ok())
            .unwrap_or_default();
        let customers_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_customers_ext.json"))
            .and_then(|p| crate::customers_ext_routes::CustomersExtState::load_from(&p).ok())
            .unwrap_or_default();
        let counters_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_day_close.json"))
            .and_then(|p| crate::counters_dayclose_ext_routes::CountersDayCloseExtState::load_from(&p).ok())
            .unwrap_or_default();
        let offline_sync_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_offline_sync.json"))
            .and_then(|p| crate::offline_sync_ext_routes::OfflineSyncExtState::load_from(&p).ok())
            .unwrap_or_default();
        let aggregator_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_aggregator_ext.json"))
            .and_then(|p| crate::aggregator_ext_routes::AggregatorExtState::load_from(&p).ok())
            .unwrap_or_default();
        let kds_display_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_kds_display.json"))
            .and_then(|p| crate::kds_display_ext_routes::KdsDisplayExtState::load_from(&p).ok())
            .unwrap_or_default();
        let kot_tickets_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_kot_tickets.json"))
            .and_then(|p| crate::kot_tickets_ext_routes::KotTicketsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let course_watchdog_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_course_watchdog.json"))
            .and_then(|p| crate::course_watchdog_ext_routes::CourseWatchdogExtState::load_from(&p).ok())
            .unwrap_or_default();
        let tables_pin_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_tables_pin.json"))
            .and_then(|p| crate::tables_pin_ext_routes::TablesPinExtState::load_from(&p).ok())
            .unwrap_or_default();
        let table_ops_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_table_ops.json"))
            .and_then(|p| crate::table_ops_ext_routes::TableOpsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let reservations_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_reservations_ext.json"))
            .and_then(|p| crate::reservations_ext_routes::ReservationsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let bar_ml_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_bar_ml.json"))
            .and_then(|p| crate::bar_ml_ext_routes::BarMlExtState::load_from(&p).ok())
            .unwrap_or_default();
        let guest_rooms_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_guest_rooms.json"))
            .and_then(|p| crate::guest_rooms_ext_routes::GuestRoomsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let qr_dining_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_qr_dining.json"))
            .and_then(|p| crate::qr_dining_ext_routes::QrDiningExtState::load_from(&p).ok())
            .unwrap_or_default();
        let stock_alerts_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_stock_alerts.json"))
            .and_then(|p| crate::stock_alerts_ext_routes::StockAlertsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let suppliers_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_suppliers_ext.json"))
            .and_then(|p| crate::suppliers_ext_routes::SuppliersExtState::load_from(&p).ok())
            .unwrap_or_default();
        let po_grn_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_po_grn.json"))
            .and_then(|p| crate::po_grn_ext_routes::PoGrnExtState::load_from(&p).ok())
            .unwrap_or_default();
        let stock_costing_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_stock_costing.json"))
            .and_then(|p| crate::stock_costing_ext_routes::StockCostingExtState::load_from(&p).ok())
            .unwrap_or_default();
        let reorder_reconcile_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_reorder_reconcile.json"))
            .and_then(|p| crate::reorder_reconcile_ext_routes::ReorderReconcileExtState::load_from(&p).ok())
            .unwrap_or_default();
        let stock_transfers_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_stock_transfers.json"))
            .and_then(|p| crate::stock_transfers_ext_routes::StockTransfersExtState::load_from(&p).ok())
            .unwrap_or_default();
        let assets_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_assets_ext.json"))
            .and_then(|p| crate::assets_ext_routes::AssetsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let utilities_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_utilities_ext.json"))
            .and_then(|p| crate::utilities_ext_routes::UtilitiesExtState::load_from(&p).ok())
            .unwrap_or_default();
        let double_entry_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_double_entry_ext.json"))
            .and_then(|p| crate::double_entry_ext_routes::DoubleEntryExtState::load_from(&p).ok())
            .unwrap_or_else(crate::double_entry_ext_routes::DoubleEntryExtState::seeded);
        let period_locks_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_period_locks_ext.json"))
            .and_then(|p| crate::period_locks_ext_routes::PeriodLocksExtState::load_from(&p).ok())
            .unwrap_or_default();
        let pnl_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_pnl_ext.json"))
            .and_then(|p| crate::pnl_ext_routes::PnlExtState::load_from(&p).ok())
            .unwrap_or_default();
        let finance_ops_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_finance_ops_ext.json"))
            .and_then(|p| crate::finance_ops_ext_routes::FinanceOpsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let cash_franchise_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_cash_franchise_ext.json"))
            .and_then(|p| crate::cash_franchise_einvoice_ext_routes::CashFranchiseExtState::load_from(&p).ok())
            .unwrap_or_default();
        let hr_staff_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_hr_staff_ext.json"))
            .and_then(|p| crate::hr_staff_ext_routes::HrStaffExtState::load_from(&p).ok())
            .unwrap_or_default();
        let hr_lifecycle_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_hr_lifecycle_ext.json"))
            .and_then(|p| crate::hr_lifecycle_ext_routes::HrLifecycleExtState::load_from(&p).ok())
            .unwrap_or_default();
        let ops_outlets_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_ops_outlets_ext.json"))
            .and_then(|p| crate::ops_inbox_tasks_outlets_ext_routes::OpsOutletsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let settings_print_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_settings_print_ext.json"))
            .and_then(|p| crate::settings_print_ext_routes::SettingsPrintExtState::load_from(&p).ok())
            .unwrap_or_default();
        let print_qr_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_print_qr_ext.json"))
            .and_then(|p| crate::printers_pdf_qr_ext_routes::PrintQrExtState::load_from(&p).ok())
            .unwrap_or_default();
        let ui_prefs_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_ui_prefs.json"))
            .and_then(|p| crate::ui_manifest_ext_routes::UiPrefsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let ingredients_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_ingredients_ext.json"))
            .and_then(|p| crate::ingredients_ext_routes::IngredientsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let integrations_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_integrations_ext.json"))
            .and_then(|p| crate::integrations_ext_routes::IntegrationsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let founder_ext = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_founder_tools_ext.json"))
            .and_then(|p| crate::founder_tools_ext_routes::FounderToolsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let staff_portals = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_staff_portals_ext.json"))
            .and_then(|p| crate::staff_portals_ext_routes::StaffPortalsExtState::load_from(&p).ok())
            .unwrap_or_default();
        let micro_llm = data_path
            .as_deref()
            .and_then(|p| p.parent())
            .map(|d| d.join("bhojantra_micro_llm_ext.json"))
            .and_then(|p| crate::micro_llm_routes::MicroLlmState::load_from(&p).ok())
            .unwrap_or_default();

        Self {
            cfg,
            auth: AuthStore::seeded_dev(),
            outbox: RetryOutbox::default(),
            rbac_policy: RbacPolicy::default(),
            outlets,
            outlet_capabilities: caps,
            orders: BTreeMap::new(),
            cash_entries: Vec::new(),
            audit_logs,
            menu_cache,
            backups: Vec::new(),
            pbkdf2_iterations,
            phase3: crate::phase3_routes::Phase3State::seeded(Self::unix_now()),
            phase4: crate::phase4_routes::Phase4State::default(),
            phase5: crate::phase5_routes::Phase5State::seeded(production_mode),
            #[cfg(not(target_os = "android"))]
            phase6: crate::phase6_routes::Phase6State::seeded(production_mode),
            #[cfg(not(target_os = "android"))]
            messaging_ops,
            suite_face,
            att_qr,
            backup_mgr: crate::backup_ops_routes::BackupManagerState::default(),
            dpdp,
            links,
            dashboard_prefs: BTreeMap::new(),
            expenses,
            excel_imports,
            modifier_groups,
            kitchen_ops,
            hr_ops,
            print_qr,
            smart_suggestions,
            tax_rules_ext,
            coupons_ext,
            pickup_ext,
            pause_allergens_ext,
            order_pricing_ext,
            payment_policy_ext,
            order_stages_ext,
            settlement_ext,
            order_cancel_ext,
            customers_ext,
            counters_ext,
            offline_sync_ext,
            aggregator_ext,
            kds_display_ext,
            kot_tickets_ext,
            course_watchdog_ext,
            tables_pin_ext,
            table_ops_ext,
            reservations_ext,
            bar_ml_ext,
            guest_rooms_ext,
            qr_dining_ext,
            stock_alerts_ext,
            suppliers_ext,
            po_grn_ext,
            stock_costing_ext,
            reorder_reconcile_ext,
            stock_transfers_ext,
            assets_ext,
            utilities_ext,
            double_entry_ext,
            period_locks_ext,
            pnl_ext,
            finance_ops_ext,
            cash_franchise_ext,
            hr_staff_ext,
            hr_lifecycle_ext,
            ops_outlets_ext,
            settings_print_ext,
            print_qr_ext,
            ui_prefs_ext,
            ingredients_ext,
            integrations_ext,
            founder_ext,
            staff_portals,
            micro_llm,
            tools,
            data_path,
            next_cash_id: 1,
            next_audit_id,
        }
    }

    pub(crate) fn alloc_cash_id(&mut self) -> u64 {
        let id = self.next_cash_id;
        self.next_cash_id += 1;
        id
    }

    pub(crate) fn log_audit(&mut self, actor: &str, action: &str, target: &str, outlet_id: &str, now: u64, detail: &str) {
        let id = self.next_audit_id;
        self.next_audit_id += 1;
        let prev_hash = self
            .audit_logs
            .last()
            .map(|e| e.entry_hash.clone())
            .unwrap_or_else(|| crate::audit_log_routes::GENESIS_AUDIT_HASH.to_owned());
        let mut entry = AuditLogEntry {
            id,
            actor_id: crate::audit_log_routes::sanitize_audit_text(actor, crate::audit_log_routes::MAX_AUDIT_FIELD_CHARS),
            action: crate::audit_log_routes::sanitize_audit_text(action, crate::audit_log_routes::MAX_AUDIT_FIELD_CHARS),
            target: crate::audit_log_routes::sanitize_audit_text(target, crate::audit_log_routes::MAX_AUDIT_FIELD_CHARS),
            outlet_id: crate::audit_log_routes::sanitize_audit_text(outlet_id, crate::audit_log_routes::MAX_AUDIT_FIELD_CHARS),
            timestamp_unix: now,
            detail: crate::audit_log_routes::sanitize_audit_text(detail, crate::audit_log_routes::MAX_AUDIT_DETAIL_CHARS),
            client_ip: String::new(),
            user_agent: String::new(),
            prev_hash,
            entry_hash: String::new(),
        };
        entry.entry_hash = crate::audit_log_routes::compute_audit_entry_hash(&entry);
        self.audit_logs.push(entry);
    }

    pub(crate) fn require_auth(&self, req: &HttpRequest, now: u64) -> Result<(String, crate::auth::SessionRecord), HttpResponse> {
        let Some(tok) = req.bearer_or_cookie_token() else {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "UNAUTHENTICATED" })));
        };
        let Some(sess) = self.auth.lookup_active_session(&tok, now) else {
            return Err(HttpResponse::json("401 Unauthorized", json!({ "error": "SESSION_INVALID_OR_REVOKED" })));
        };
        Ok((tok, sess.clone()))
    }

    pub fn unix_now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    pub fn persist_if_dirty(&self, method: &str, status: &str) {
        if matches!(method, "POST" | "PUT" | "PATCH" | "DELETE") && status.starts_with('2') {
            if let Some(ref path) = self.data_path {
                if let Err(err) = self.tools.save_atomic(path) {
                    eprintln!("bhojantra-server persist warning: {err}");
                }
                if let Some(parent) = path.parent() {
                    let aqr_path = parent.join("bhojantra_attendance_qr.json");
                    if let Err(err) = self.att_qr.save_atomic(&aqr_path) {
                        eprintln!("bhojantra-server att_qr persist warning: {err}");
                    }
                    let fv_path = parent.join("bhojantra_face_vault.json");
                    if let Err(err) = self.suite_face.save_atomic(&fv_path) {
                        eprintln!("bhojantra-server face_vault persist warning: {err}");
                    }
                    let aud_path = parent.join("bhojantra_audit_logs.json");
                    if let Err(err) = crate::audit_log_routes::save_audit_logs_atomic(&self.audit_logs, &aud_path) {
                        eprintln!("bhojantra-server audit persist warning: {err}");
                    }
                    let dpdp_path = parent.join("bhojantra_dpdp.json");
                    if let Err(err) = self.dpdp.save_atomic(&dpdp_path) {
                        eprintln!("bhojantra-server dpdp persist warning: {err}");
                    }
                    let lnk_path = parent.join("bhojantra_links.json");
                    if let Err(err) = self.links.save_atomic(&lnk_path) {
                        eprintln!("bhojantra-server links persist warning: {err}");
                    }
                    let exp_path = parent.join("bhojantra_expenses.json");
                    if let Err(err) = self.expenses.save_atomic(&exp_path) {
                        eprintln!("bhojantra-server expenses persist warning: {err}");
                    }
                    let xl_path = parent.join("bhojantra_excel_imports.json");
                    if let Err(err) = self.excel_imports.save_atomic(&xl_path) {
                        eprintln!("bhojantra-server excel_imports persist warning: {err}");
                    }
                    let mg_path = parent.join("bhojantra_modifier_groups.json");
                    if let Err(err) = self.modifier_groups.save_atomic(&mg_path) {
                        eprintln!("bhojantra-server modifier_groups persist warning: {err}");
                    }
                    let ko_path = parent.join("bhojantra_rooms_ops.json");
                    if let Err(err) = self.kitchen_ops.save_atomic(&ko_path) {
                        eprintln!("bhojantra-server kitchen_ops persist warning: {err}");
                    }
                    let hr_path = parent.join("bhojantra_hr_ops.json");
                    if let Err(err) = self.hr_ops.save_atomic(&hr_path) {
                        eprintln!("bhojantra-server hr_ops persist warning: {err}");
                    }
                    let pq_path = parent.join("bhojantra_print_qr.json");
                    if let Err(err) = self.print_qr.save_atomic(&pq_path) {
                        eprintln!("bhojantra-server print_qr persist warning: {err}");
                    }
                    #[cfg(not(target_os = "android"))]
                    {
                        let mo_path = parent.join("bhojantra_messaging_ops.json");
                        if let Err(err) = self.messaging_ops.save_atomic(&mo_path) {
                            eprintln!("bhojantra-server messaging_ops persist warning: {err}");
                        }
                    }
                    let ss_path = parent.join("bhojantra_smart_suggestions.json");
                    if let Err(err) = self.smart_suggestions.save_atomic(&ss_path) {
                        eprintln!("bhojantra-server smart_suggestions persist warning: {err}");
                    }
                    let tx_path = parent.join("bhojantra_tax_rules.json");
                    if let Err(err) = self.tax_rules_ext.save_atomic(&tx_path) {
                        eprintln!("bhojantra-server tax_rules_ext persist warning: {err}");
                    }
                    let cp_path = parent.join("bhojantra_coupons_promos.json");
                    if let Err(err) = self.coupons_ext.save_atomic(&cp_path) {
                        eprintln!("bhojantra-server coupons_ext persist warning: {err}");
                    }
                    let pp_path = parent.join("bhojantra_pickup_points.json");
                    if let Err(err) = self.pickup_ext.save_atomic(&pp_path) {
                        eprintln!("bhojantra-server pickup_ext persist warning: {err}");
                    }
                    let pa_path = parent.join("bhojantra_pauses_allergens.json");
                    if let Err(err) = self.pause_allergens_ext.save_atomic(&pa_path) {
                        eprintln!("bhojantra-server pause_allergens_ext persist warning: {err}");
                    }
                    let op_path = parent.join("bhojantra_order_pricing.json");
                    if let Err(err) = self.order_pricing_ext.save_atomic(&op_path) {
                        eprintln!("bhojantra-server order_pricing_ext persist warning: {err}");
                    }
                    let pol_path = parent.join("bhojantra_payment_policy.json");
                    if let Err(err) = self.payment_policy_ext.save_atomic(&pol_path) {
                        eprintln!("bhojantra-server payment_policy_ext persist warning: {err}");
                    }
                    let os_path = parent.join("bhojantra_order_stages.json");
                    if let Err(err) = self.order_stages_ext.save_atomic(&os_path) {
                        eprintln!("bhojantra-server order_stages_ext persist warning: {err}");
                    }
                    let se_path = parent.join("bhojantra_settlement_ext.json");
                    if let Err(err) = self.settlement_ext.save_atomic(&se_path) {
                        eprintln!("bhojantra-server settlement_ext persist warning: {err}");
                    }
                    let oc_path = parent.join("bhojantra_order_cancels.json");
                    if let Err(err) = self.order_cancel_ext.save_atomic(&oc_path) {
                        eprintln!("bhojantra-server order_cancel_ext persist warning: {err}");
                    }
                    let ce_path = parent.join("bhojantra_customers_ext.json");
                    if let Err(err) = self.customers_ext.save_atomic(&ce_path) {
                        eprintln!("bhojantra-server customers_ext persist warning: {err}");
                    }
                    let dc_path = parent.join("bhojantra_day_close.json");
                    if let Err(err) = self.counters_ext.save_atomic(&dc_path) {
                        eprintln!("bhojantra-server counters_ext persist warning: {err}");
                    }
                    let sy_path = parent.join("bhojantra_offline_sync.json");
                    if let Err(err) = self.offline_sync_ext.save_atomic(&sy_path) {
                        eprintln!("bhojantra-server offline_sync_ext persist warning: {err}");
                    }
                    let ag_path = parent.join("bhojantra_aggregator_ext.json");
                    if let Err(err) = self.aggregator_ext.save_atomic(&ag_path) {
                        eprintln!("bhojantra-server aggregator_ext persist warning: {err}");
                    }
                    let kd_path = parent.join("bhojantra_kds_display.json");
                    if let Err(err) = self.kds_display_ext.save_atomic(&kd_path) {
                        eprintln!("bhojantra-server kds_display_ext persist warning: {err}");
                    }
                    let kt_path = parent.join("bhojantra_kot_tickets.json");
                    if let Err(err) = self.kot_tickets_ext.save_atomic(&kt_path) {
                        eprintln!("bhojantra-server kot_tickets_ext persist warning: {err}");
                    }
                    let cw_path = parent.join("bhojantra_course_watchdog.json");
                    if let Err(err) = self.course_watchdog_ext.save_atomic(&cw_path) {
                        eprintln!("bhojantra-server course_watchdog_ext persist warning: {err}");
                    }
                    let tp_path = parent.join("bhojantra_tables_pin.json");
                    if let Err(err) = self.tables_pin_ext.save_atomic(&tp_path) {
                        eprintln!("bhojantra-server tables_pin_ext persist warning: {err}");
                    }
                    let to_path = parent.join("bhojantra_table_ops.json");
                    if let Err(err) = self.table_ops_ext.save_atomic(&to_path) {
                        eprintln!("bhojantra-server table_ops_ext persist warning: {err}");
                    }
                    let rx_path = parent.join("bhojantra_reservations_ext.json");
                    if let Err(err) = self.reservations_ext.save_atomic(&rx_path) {
                        eprintln!("bhojantra-server reservations_ext persist warning: {err}");
                    }
                    let bm_path = parent.join("bhojantra_bar_ml.json");
                    if let Err(err) = self.bar_ml_ext.save_atomic(&bm_path) {
                        eprintln!("bhojantra-server bar_ml_ext persist warning: {err}");
                    }
                    let gr_path = parent.join("bhojantra_guest_rooms.json");
                    if let Err(err) = self.guest_rooms_ext.save_atomic(&gr_path) {
                        eprintln!("bhojantra-server guest_rooms_ext persist warning: {err}");
                    }
                    let qd_path = parent.join("bhojantra_qr_dining.json");
                    if let Err(err) = self.qr_dining_ext.save_atomic(&qd_path) {
                        eprintln!("bhojantra-server qr_dining_ext persist warning: {err}");
                    }
                    let sa_path = parent.join("bhojantra_stock_alerts.json");
                    if let Err(err) = self.stock_alerts_ext.save_atomic(&sa_path) {
                        eprintln!("bhojantra-server stock_alerts_ext persist warning: {err}");
                    }
                    let sx_path = parent.join("bhojantra_suppliers_ext.json");
                    if let Err(err) = self.suppliers_ext.save_atomic(&sx_path) {
                        eprintln!("bhojantra-server suppliers_ext persist warning: {err}");
                    }
                    let pg_path = parent.join("bhojantra_po_grn.json");
                    if let Err(err) = self.po_grn_ext.save_atomic(&pg_path) {
                        eprintln!("bhojantra-server po_grn_ext persist warning: {err}");
                    }
                    let sc_path = parent.join("bhojantra_stock_costing.json");
                    if let Err(err) = self.stock_costing_ext.save_atomic(&sc_path) {
                        eprintln!("bhojantra-server stock_costing_ext persist warning: {err}");
                    }
                    let rr_path = parent.join("bhojantra_reorder_reconcile.json");
                    if let Err(err) = self.reorder_reconcile_ext.save_atomic(&rr_path) {
                        eprintln!("bhojantra-server reorder_reconcile_ext persist warning: {err}");
                    }
                    let st_path = parent.join("bhojantra_stock_transfers.json");
                    if let Err(err) = self.stock_transfers_ext.save_atomic(&st_path) {
                        eprintln!("bhojantra-server stock_transfers_ext persist warning: {err}");
                    }
                    let ax_path = parent.join("bhojantra_assets_ext.json");
                    if let Err(err) = self.assets_ext.save_atomic(&ax_path) {
                        eprintln!("bhojantra-server assets_ext persist warning: {err}");
                    }
                    let ux_path = parent.join("bhojantra_utilities_ext.json");
                    if let Err(err) = self.utilities_ext.save_atomic(&ux_path) {
                        eprintln!("bhojantra-server utilities_ext persist warning: {err}");
                    }
                    let de_path = parent.join("bhojantra_double_entry_ext.json");
                    if let Err(err) = self.double_entry_ext.save_atomic(&de_path) {
                        eprintln!("bhojantra-server double_entry_ext persist warning: {err}");
                    }
                    let pl_path = parent.join("bhojantra_period_locks_ext.json");
                    if let Err(err) = self.period_locks_ext.save_atomic(&pl_path) {
                        eprintln!("bhojantra-server period_locks_ext persist warning: {err}");
                    }
                    let pnl_path = parent.join("bhojantra_pnl_ext.json");
                    if let Err(err) = self.pnl_ext.save_atomic(&pnl_path) {
                        eprintln!("bhojantra-server pnl_ext persist warning: {err}");
                    }
                    let fo_path = parent.join("bhojantra_finance_ops_ext.json");
                    if let Err(err) = self.finance_ops_ext.save_atomic(&fo_path) {
                        eprintln!("bhojantra-server finance_ops_ext persist warning: {err}");
                    }
                    let cf_path = parent.join("bhojantra_cash_franchise_ext.json");
                    if let Err(err) = self.cash_franchise_ext.save_atomic(&cf_path) {
                        eprintln!("bhojantra-server cash_franchise_ext persist warning: {err}");
                    }
                    let hs_path = parent.join("bhojantra_hr_staff_ext.json");
                    if let Err(err) = self.hr_staff_ext.save_atomic(&hs_path) {
                        eprintln!("bhojantra-server hr_staff_ext persist warning: {err}");
                    }
                    let hl_path = parent.join("bhojantra_hr_lifecycle_ext.json");
                    if let Err(err) = self.hr_lifecycle_ext.save_atomic(&hl_path) {
                        eprintln!("bhojantra-server hr_lifecycle_ext persist warning: {err}");
                    }
                    let oo_path = parent.join("bhojantra_ops_outlets_ext.json");
                    if let Err(err) = self.ops_outlets_ext.save_atomic(&oo_path) {
                        eprintln!("bhojantra-server ops_outlets_ext persist warning: {err}");
                    }
                    let sp_path = parent.join("bhojantra_settings_print_ext.json");
                    if let Err(err) = self.settings_print_ext.save_atomic(&sp_path) {
                        eprintln!("bhojantra-server settings_print_ext persist warning: {err}");
                    }
                    let pqe_path = parent.join("bhojantra_print_qr_ext.json");
                    if let Err(err) = self.print_qr_ext.save_atomic(&pqe_path) {
                        eprintln!("bhojantra-server print_qr_ext persist warning: {err}");
                    }
                    let uip_path = parent.join("bhojantra_ui_prefs.json");
                    if let Err(err) = self.ui_prefs_ext.save_atomic(&uip_path) {
                        eprintln!("bhojantra-server ui_prefs_ext persist warning: {err}");
                    }
                    let ingx_path = parent.join("bhojantra_ingredients_ext.json");
                    if let Err(err) = self.ingredients_ext.save_atomic(&ingx_path) {
                        eprintln!("bhojantra-server ingredients_ext persist warning: {err}");
                    }
                    let intx_path = parent.join("bhojantra_integrations_ext.json");
                    if let Err(err) = self.integrations_ext.save_atomic(&intx_path) {
                        eprintln!("bhojantra-server integrations_ext persist warning: {err}");
                    }
                    let ftx_path = parent.join("bhojantra_founder_tools_ext.json");
                    if let Err(err) = self.founder_ext.save_atomic(&ftx_path) {
                        eprintln!("bhojantra-server founder_ext persist warning: {err}");
                    }
                    let spx_path = parent.join("bhojantra_staff_portals_ext.json");
                    if let Err(err) = self.staff_portals.save_atomic(&spx_path) {
                        eprintln!("bhojantra-server staff_portals persist warning: {err}");
                    }
                    let mlx_path = parent.join("bhojantra_micro_llm_ext.json");
                    if let Err(err) = self.micro_llm.save_atomic(&mlx_path) {
                        eprintln!("bhojantra-server micro_llm persist warning: {err}");
                    }
                }
            }
        }
    }

    pub fn dispatch(&mut self, req: &HttpRequest) -> HttpResponse {
        let resp = self.dispatch_at(req, Self::unix_now());
        self.persist_if_dirty(&req.method, resp.status);
        resp
    }

    /// Deterministic entrypoint for both live TCP serving and clock-pinned tests.
    pub fn dispatch_at(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let method = req.method.as_str();
        let path = req.path.as_str();

        // Public health & metadata routes
        match (method, path) {
            ("GET" | "HEAD", "/health" | "/api/health") => {
                return HttpResponse::json(
                    "200 OK",
                    json!({
                        "status": "ok",
                        "service": brand::APP_SLUG,
                        "name": brand::APP_NAME,
                        "version": brand::APP_VERSION,
                        "db_configured": self.cfg.db_configured,
                        "production_mode": self.cfg.production_mode,
                        "modules_count": BACKEND_MODULES.len(),
                    }),
                );
            }
            ("GET" | "HEAD", "/api/v1/brand") => {
                return HttpResponse::json(
                    "200 OK",
                    json!({
                        "name": brand::APP_NAME,
                        "outlet_app_name": brand::OUTLET_APP_NAME,
                        "display_brand": brand::APP_DISPLAY_BRAND,
                        "company": brand::COMPANY_NAME,
                        "support_email": brand::SUPPORT_EMAIL,
                        "slug": brand::APP_SLUG,
                        "tagline": brand::APP_TAGLINE,
                        "version": brand::APP_VERSION,
                        "copyright": brand::COPYRIGHT_NOTICE,
                        "env_prefix": brand::ENV_PREFIX,
                        "android_app_id": brand::APP_ID_ANDROID,
                        "macos_bundle_id": brand::BUNDLE_ID_MACOS,
                        "windows_identity": brand::WIN_ASSEMBLY_IDENTITY,
                    }),
                );
            }
            ("GET" | "HEAD", "/api/v1/app-config") => {
                return HttpResponse::json(
                    "200 OK",
                    json!({
                        "app_name": brand::APP_NAME,
                        "app_url": self.cfg.app_url,
                        "messaging_gateway_enabled": self.cfg.messaging_gateway_url.is_some(),
                        "messaging_gateway_label": brand::MESSAGING_GATEWAY_LABEL,
                        "targets": ["android", "windows", "macos"],
                        "messaging_android_enabled": false,
                        "online_payments_default": false,
                    }),
                );
            }
            ("GET" | "HEAD", "/v1/modules") => {
                return HttpResponse::json(
                    "200 OK",
                    json!({ "modules": BACKEND_MODULES, "count": BACKEND_MODULES.len() }),
                );
            }
            _ => {}
        }

        // Auth routes (all 7 methods + fixed logout revocation)
        match (method, path) {
            ("POST", "/v1/auth/login-id") => return self.handle_login_id(req, now),
            ("POST", "/v1/auth/firebase") => return self.handle_firebase_auth(req),
            ("POST", "/api/public/auth/google") => return self.handle_customer_google_auth(req),
            ("POST", "/v1/kds/verify-url") => {
                if let Ok(v) = serde_json::from_slice::<Value>(&req.body) {
                    if let Some(tok) = v.get("url_token").and_then(Value::as_str) {
                        if self.sp_kds_verify_url_match(tok) {
                            return HttpResponse::json("200 OK", json!({ "ok": true, "valid": true }));
                        }
                    }
                }
                return self.handle_kds_verify_url(req, now);
            }
            ("POST", "/v1/staff-pin/login") => {
                if let Ok(v) = serde_json::from_slice::<Value>(&req.body) {
                    if v.get("user_code").is_some() && v.get("emp_code").is_none() {
                        return self.sp_pin_login(req, now);
                    }
                }
                return self.handle_staff_pin_login(req, now);
            }
            ("POST", "/v1/auth/verify-2fa") => return self.handle_verify_2fa(req, now),
            ("POST", "/v1/auth/logout") | ("POST", "/v1/staff-portal/logout") => {
                return self.handle_logout(req, now, path == "/v1/staff-portal/logout");
            }
            ("POST", "/v1/auth/logout-all") => return self.handle_logout_all(req, now),
            ("GET", "/v1/me") => return self.handle_me(req, now),
            _ => {}
        }

        // Complete CWC GKP all-staff-roles & portals backend suite (migration 070)
        if let Some(resp) = self.dispatch_staff_portals_ext(req, now) {
            return resp;
        }
        // Offline Tiny-LLM (llama2.c v0/v2 Q8_0) & retro formant WAV callout routes
        if let Some(resp) = self.dispatch_micro_llm_ext(req, now) {
            return resp;
        }
        // Unified One-App Service Hub (OpenWA, HRMS, ERPNext, URY, OrderRestro, embedded engines)
        if let Some(resp) = self.dispatch_services_hub(req, now) {
            return resp;
        }
        // Complete Founder / Owner 27-tool backend suite (/v1/founder/*)
        if let Some(resp) = self.dispatch_founder_tools_ext(req, now) {
            return resp;
        }
        // Isolated OpenWA/HRMS/ERPNext REST bridge routes (HR/Accounting on all targets; notify desktop-only)
        if let Some(resp) = self.dispatch_integrations_ext(req, now) {
            return resp;
        }
        // Feature #38 hardened ingredient CRUD, SKU uniqueness, recipe/PO delete guards & movement history
        if let Some(resp) = self.dispatch_ingredients_ext(req, now) {
            return resp;
        }
        // Features #81-#82 app screen manifest (Android excludes desktop messaging) & Coffee/Cream theme API
        if let Some(resp) = self.dispatch_ui_manifest_ext(req, now) {
            return resp;
        }
        // Features #68-#70 hardened printers (CRUD/test/SSRF), Hindi/₹ PDF & true QR request rate limits
        if let Some(resp) = self.dispatch_printers_pdf_qr_ext(req, now) {
            return resp;
        }
        // Features #65-#67 hardened business settings, local print daemon queue & KOT/receipt printing
        if let Some(resp) = self.dispatch_settings_print_ext(req, now) {
            return resp;
        }
        // Features #62-#64 hardened unified approvals inbox, daily tasks & outlets (redacts qr_secret!)
        if let Some(resp) = self.dispatch_ops_outlets_ext(req, now) {
            return resp;
        }
        // Features #59-#61 hardened payroll (advances/TDS/slips), gratuity/appraisals/boarding & attendance
        if let Some(resp) = self.dispatch_hr_lifecycle_ext(req, now) {
            return resp;
        }
        // Features #56-#58 hardened HR employees, leaves (overlap/balance/cancel) & warnings/grievances
        if let Some(resp) = self.dispatch_hr_staff_ext(req, now) {
            return resp;
        }
        // Features #53-#55 hardened cash counter, franchise/royalty & e-invoice/UPI
        if let Some(resp) = self.dispatch_cash_franchise_einvoice_ext(req, now) {
            return resp;
        }
        // Features #50-#52 hardened budgets vs actual, dept costs, bank matching & AP/AR aging
        if let Some(resp) = self.dispatch_finance_ops_ext(req, now) {
            return resp;
        }
        // Feature #49 hardened live P&L (COGS, refunds, periodicity, compare, GL P&L & snapshots)
        if let Some(resp) = self.dispatch_pnl_ext(req, now) {
            return resp;
        }
        // Feature #48 hardened accounting period locks (preflight, global lock, history & snapshots)
        if let Some(resp) = self.dispatch_period_locks_ext(req, now) {
            return resp;
        }
        // Feature #47 hardened double-entry CoA, idempotency, reversals, running ledger & balance sheet
        if let Some(resp) = self.dispatch_double_entry_ext(req, now) {
            return resp;
        }
        // Feature #46 hardened electricity, gas & water meter readings, tariffs, continuity & spike alerts
        if let Some(resp) = self.dispatch_utilities_ext(req, now) {
            return resp;
        }
        // Feature #45 hardened fixed assets, depreciation (SL/WDV) & disposal
        if let Some(resp) = self.dispatch_assets_ext(req, now) {
            return resp;
        }
        // Feature #44 hardened inter-outlet stock transfers (transit reserve, cancel restore, shortage)
        if let Some(resp) = self.dispatch_stock_transfers_ext(req, now) {
            return resp;
        }
        // Feature #43 hardened reorder checks (open-PO aware, draft PO gen) & stock mismatch apply
        if let Some(resp) = self.dispatch_reorder_reconcile_ext(req, now) {
            return resp;
        }
        // Feature #42 hardened stock costing (FIFO, FEFO, Weighted Average & lot inspection)
        if let Some(resp) = self.dispatch_stock_costing_ext(req, now) {
            return resp;
        }
        // Feature #41 hardened purchase orders & partial/QC GRN receipts
        if let Some(resp) = self.dispatch_po_grn_ext(req, now) {
            return resp;
        }
        // Feature #40 hardened supplier records, validation, idempotent payments & statements
        if let Some(resp) = self.dispatch_suppliers_ext(req, now) {
            return resp;
        }
        // Feature #39 hardened low stock & expiry alerts (GRN lots, bar, snooze & write-off)
        if let Some(resp) = self.dispatch_stock_alerts_ext(req, now) {
            return resp;
        }
        // Feature #37 hardened QR dining, email OTP entropy/cooldown & guest order flow
        if let Some(resp) = self.dispatch_qr_dining_ext(req, now) {
            return resp;
        }
        // Feature #36 hardened guest rooms, housekeeping, GST tariff & folio
        if let Some(resp) = self.dispatch_guest_rooms_ext(req, now) {
            return resp;
        }
        // Feature #35 hardened bar bottle stock in exact integer mL, wastage & reconciliation
        if let Some(resp) = self.dispatch_bar_ml_ext(req, now) {
            return resp;
        }
        // Feature #34 hardened reservations, deposits, waitlist & no-show removal
        if let Some(resp) = self.dispatch_reservations_ext(req, now) {
            return resp;
        }
        // Feature #33 hardened table move (session migrate), merge/unmerge, combine-orders & splits
        if let Some(resp) = self.dispatch_table_ops_ext(req, now) {
            return resp;
        }
        // Feature #32 hardened tables setup, salted PIN open/verify/rotate, unpaid close guard & turnovers
        if let Some(resp) = self.dispatch_tables_pin_ext(req, now) {
            return resp;
        }
        // Feature #31 hardened course timing, pacing, fire-next & delay watchdog
        if let Some(resp) = self.dispatch_course_watchdog_ext(req, now) {
            return resp;
        }
        // Feature #30 hardened KOT tickets, station splits, waiter slips & reprint marking
        if let Some(resp) = self.dispatch_kot_tickets_ext(req, now) {
            return resp;
        }
        // Feature #29 hardened zero-price, zero-PII KDS display, SLA, bump, recall & performance
        if let Some(resp) = self.dispatch_kds_display_ext(req, now) {
            return resp;
        }
        // Feature #28 hardened external delivery platform / aggregator ops
        if let Some(resp) = self.dispatch_aggregator_ext(req, now) {
            return resp;
        }
        // Feature #27 hardened offline billing sync, conflict quarantine, mappings & status
        if let Some(resp) = self.dispatch_offline_sync_ext(req, now) {
            return resp;
        }
        // Feature #26 hardened extra billing counters (sub-POS) & day-close preflight/execute
        if let Some(resp) = self.dispatch_counters_dayclose_ext(req, now) {
            return resp;
        }
        // Phase 3 operations routes (KOT diff, courses, pauses, sub-POS, floor, bar, allergens, rooms, OTP)
        if let Some(resp) = self.dispatch_phase3(req, now) {
            return resp;
        }
        // Phase 4 clean-room ERP & HRMS routes
        if let Some(resp) = self.dispatch_phase4(req, now) {
            return resp;
        }
        // Phase 5 offline sync, trace headers, probe & aggregator DLQ routes
        if let Some(resp) = self.dispatch_phase5(req, now) {
            return resp;
        }
        // Section K desktop-only Messaging Gateway ops (#71-#75, excluded on Android)
        #[cfg(not(target_os = "android"))]
        if let Some(resp) = self.dispatch_messaging_ops(req, now) {
            return resp;
        }
        // Phase 6 desktop-only Messaging Gateway routes (excluded on Android)
        #[cfg(not(target_os = "android"))]
        if let Some(resp) = self.dispatch_phase6(req, now) {
            return resp;
        }
        // Section L Smart Suggestions (#76-#80: live BCG, combos, upsells, stockout auto-86, voice orders)
        if let Some(resp) = self.dispatch_smart_suggestions(req, now) {
            return resp;
        }
        // Phase 7 Revenue AI, Auto-86, voice intent, signed links, IRP & DPDP routes
        if let Some(resp) = self.dispatch_phase7(req, now) {
            return resp;
        }
        // App suite profiles, Kitchen URL generator/validator & encrypted face vault sync
        if let Some(resp) = self.dispatch_suite_and_face(req, now) {
            return resp;
        }
        // Rotating 30s outlet attendance QR, GPS/polygon/mock checks, 1-phone binding & offline events
        if let Some(resp) = self.dispatch_outlet_attendance_qr(req, now) {
            return resp;
        }
        // Encrypted backup schedule, 15-min user-bound download links, prune & delete
        if let Some(resp) = self.dispatch_backup_ops(req, now) {
            return resp;
        }
        // Immutable hash-chained audit logs (405 on edit/delete, verify, filters, entities, CSV)
        if let Some(resp) = self.dispatch_audit_logs(req, now) {
            return resp;
        }
        // DPDP Act 2023 consent, requests, export & live PII erasure preserving GST bills
        if let Some(resp) = self.dispatch_dpdp(req, now) {
            return resp;
        }
        // Signed time-limited /bill/{tok} & /track/{tok} links (purpose-separated keys, revoke, view limit)
        if let Some(resp) = self.dispatch_signed_links(req, now) {
            return resp;
        }
        // Live dashboard KPIs, trends, red-flags, AP/AR aging, cadence & layout prefs
        if let Some(resp) = self.dispatch_dashboard_live(req, now) {
            return resp;
        }
        // Rich sales reports (date range, categories, top items, monthly, Z-report, bill patch)
        if let Some(resp) = self.dispatch_sales_reports(req, now) {
            return resp;
        }
        // CA-ready GST reports (rate slabs, HSN/SAC, B2B/B2C, GSTR-1, GSTR-3B, monthly, CSV)
        if let Some(resp) = self.dispatch_gst_reports(req, now) {
            return resp;
        }
        // Expense types, claims workflow (idempotent, NoSelf, period lock) & expense reports
        if let Some(resp) = self.dispatch_expense_reports(req, now) {
            return resp;
        }
        // Unified CWE-1236 safe CSV export hub (18 datasets, BOM, raw download, SHA-256, audit)
        if let Some(resp) = self.dispatch_safe_csv(req, now) {
            return resp;
        }
        // Excel (.xlsx) templates, exports & staged preview/confirm/undo import hub
        if let Some(resp) = self.dispatch_excel_io(req, now) {
            return resp;
        }
        // Upgraded menu categories (hierarchy, uniqueness, reorder, safe delete, cache bump)
        if let Some(resp) = self.dispatch_menu_categories(req, now) {
            return resp;
        }
        // Feature #16 hardened tax rules, regimes, branch tax mode & conditional assignments
        // (runs before dispatch_menu_rules so /v1/catalog/taxes/* gets upgraded handlers)
        if let Some(resp) = self.dispatch_tax_rules_ext(req, now) {
            return resp;
        }
        // Feature #17 hardened coupons, gift cards, redemptions, promotions & best-of resolver
        if let Some(resp) = self.dispatch_coupons_promos_ext(req, now) {
            return resp;
        }
        // Feature #18 hardened pickup points (validation, hours, coords, POS view, capacity & delete guard)
        if let Some(resp) = self.dispatch_pickup_points_ext(req, now) {
            return resp;
        }
        // Feature #19 hardened dish pausing (bulk, indefinite, sweep, history) & allergen governance
        if let Some(resp) = self.dispatch_pause_allergens_ext(req, now) {
            return resp;
        }
        // Features #16-#19: tax rules, coupons, pickup points, dish pause sync & allergens
        // (must run before dispatch_menu_items so GET /v1/catalog/items/paused isn't treated as item id)
        if let Some(resp) = self.dispatch_menu_rules(req, now) {
            return resp;
        }
        // Feature #22 hardened order stages: accept, reject, fire-kot, issue-bill, board & strict lifecycle
        if let Some(resp) = self.dispatch_order_stages_ext(req, now) {
            return resp;
        }
        // Feature #21 strict Pay-at-Outlet policy, POS methods & 410 online tombstones
        if let Some(resp) = self.dispatch_pay_at_outlet_policy(req, now) {
            return resp;
        }
        // Feature #25 hardened customer records (lookup, merge, loyalty ledger, credit dues & delete guards)
        if let Some(resp) = self.dispatch_customers_ext(req, now) {
            return resp;
        }
        // Feature #24 hardened cancel/void with reason codes, cleanup, paid reversal & leakage summary
        if let Some(resp) = self.dispatch_order_cancel_ext(req, now) {
            return resp;
        }
        // Feature #23 hardened settlement, split pay, gap-free FY invoices, balanced journals & refunds
        if let Some(resp) = self.dispatch_settlement_ledger_ext(req, now) {
            return resp;
        }
        // Feature #20 hardened quote, outlet pricing config & verified order creation
        // (runs before dispatch_billing_orders so /v1/orders/quote gets strict coupon & catalog checks)
        if let Some(resp) = self.dispatch_order_pricing_ext(req, now) {
            return resp;
        }
        // Features #20-#28: order quote, pay-at-outlet policy, timeline, settle, voided, customers CRUD, day-close, sync batch, aggregator
        if let Some(resp) = self.dispatch_billing_orders(req, now) {
            return resp;
        }
        // Features #29-#37: station KDS, tickets, courses, tables transfer/split, reservations, bar mL, rooms bookings & QR dining
        if let Some(resp) = self.dispatch_kitchen_floor_bar_rooms(req, now) {
            return resp;
        }
        // Features #38-#46: stock alerts/expiry, supplier pay, PO/transfer cancel, FIFO valuation, auto-reorder, assets & utilities lists
        if let Some(resp) = self.dispatch_stock_suppliers(req, now) {
            return resp;
        }
        // Features #47-#55: trial balance, unlock period, live P&L/budget, dept costs, overdue AP/AR, cash summary, royalties list & UPI link
        if let Some(resp) = self.dispatch_accounts_franchise(req, now) {
            return resp;
        }
        // Features #56-#65: HR profiles, leave balance, comp-off/tenure, boarding toggle, unified approvals inbox, outlets & settings patch
        if let Some(resp) = self.dispatch_hr_ops_ext(req, now) {
            return resp;
        }
        // Features #66-#70: print jobs queue, KOT/receipt ESC/POS, printer profiles, PDF invoices & QR-H SVG
        if let Some(resp) = self.dispatch_print_qr(req, now) {
            return resp;
        }
        // Upgraded menu items (variants, recipes, weighted guards, branch matrix, cache bump)
        if let Some(resp) = self.dispatch_menu_items(req, now) {
            return resp;
        }
        // Modifiers (add-ons), modifier groups, choice validator & bulk price changes
        if let Some(resp) = self.dispatch_modifiers(req, now) {
            return resp;
        }
        // Full-CRUD persistent backend routes for every app tool (14 tool groups)
        if let Some(resp) = self.dispatch_tools(req, now) {
            return resp;
        }

        // Core operations routes
        match (method, path) {
            ("POST", "/v1/orders") => return self.handle_create_order(req, now),
            ("GET", "/v1/kds/orders") => return self.handle_kds_orders(req, now),
            ("POST", "/v1/menu/invalidate") => return self.handle_menu_invalidate(req, now),
            ("POST", "/v1/cash/entries") => return self.handle_cash_create(req, now),
            ("POST", "/v1/attendance/checkin") => return self.handle_attendance_checkin(req, now),
            ("GET", "/v1/backups") => return self.handle_backups_list(req, now),
            ("POST", "/v1/backups/create") => return self.handle_backups_create_v2(req, now),
            ("POST", "/v1/backups/restore") => return self.handle_backups_restore_v2(req, now),
            ("GET", "/v1/outbox") => return self.handle_outbox_list(req, now),
            ("POST", "/v1/outbox/resend") => return self.handle_outbox_resend(req, now),
            ("POST", "/v1/outbox/record-failure") => return self.handle_outbox_record_failure(req, now),
            _ => {}
        }

        // Parameterized order & cash routes
        if let Some(rest) = path.strip_prefix("/v1/orders/") {
            if let Some(id) = rest.strip_suffix("/lifecycle") {
                if method == "PATCH" {
                    return self.handle_order_lifecycle(req, id, now);
                }
            } else if let Some(id) = rest.strip_suffix("/mark-paid") {
                if method == "POST" {
                    return self.handle_order_mark_paid(req, id, now);
                }
            } else if let Some(id) = rest.strip_suffix("/void") {
                if method == "POST" {
                    return self.handle_order_void(req, id, now);
                }
            }
        }
        if let Some(rest) = path.strip_prefix("/v1/cash/entries/") {
            if let Some(id_s) = rest.strip_suffix("/decide") {
                if method == "POST" {
                    if let Ok(entry_id) = id_s.parse::<u64>() {
                        return self.handle_cash_decide(req, entry_id, now);
                    }
                }
            }
        }

        HttpResponse::json("404 Not Found", json!({ "error": "not_found", "path": path }))
    }

    fn handle_login_id(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        // Strict origin validation enforced on Login-ID endpoint.
        if !self.cfg.is_origin_allowed(req.header("origin")) {
            return HttpResponse::json(
                "403 Forbidden",
                json!({ "error": "ORIGIN_NOT_ALLOWED" }),
            );
        }
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let login_id = payload.get("login_id").and_then(Value::as_str).unwrap_or("");
        let password = payload.get("password").and_then(Value::as_str).unwrap_or("");
        let iterations = self.pbkdf2_iterations;
        let policy = self.rbac_policy.clone();
        match self.auth.login_with_id(login_id, password, now, &policy, iterations) {
            Ok((raw_token, sess)) => {
                let csrf = AuthStore::csrf_token(&self.cfg.csrf_secret, &sess.token_hash, &sess.portal);
                let cookie = AuthStore::build_session_cookie(&sess.portal, &raw_token, 86_400 * 30);
                let must_change_pw = self.auth.accounts.get(&sess.user_id).is_some_and(|a| a.must_change_password);
                self.log_audit(&sess.user_id, "auth.login_id", &sess.user_id, "*", now, "login ok");
                HttpResponse::json(
                    "200 OK",
                    json!({
                        "token": raw_token,
                        "csrf_token": csrf,
                        "user_id": sess.user_id,
                        "role": sess.role,
                        "must_change_password": must_change_pw,
                        "mfa_day_verified": sess.mfa_day_verified,
                        "assigned_outlets": sess.assigned_outlets,
                    }),
                )
                .with_header("Set-Cookie", cookie)
            }
            Err("ACCOUNT_LOCKED") => HttpResponse::json("423 Locked", json!({ "error": "ACCOUNT_LOCKED" })),
            Err(code) => HttpResponse::json("401 Unauthorized", json!({ "error": code })),
        }
    }

    fn handle_firebase_auth(&self, req: &HttpRequest) -> HttpResponse {
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let id_token = payload.get("id_token").and_then(Value::as_str).unwrap_or("").trim();
        if id_token.split('.').count() != 3 {
            return HttpResponse::json(
                "401 Unauthorized",
                json!({ "error": "INVALID_FIREBASE_TOKEN" }),
            );
        }
        // RS256 JWKS verification attaches in the networked deployment adapter.
        HttpResponse::json(
            "503 Service Unavailable",
            json!({ "error": "FEDERATED_JWKS_NOT_CONFIGURED" }),
        )
    }

    fn handle_customer_google_auth(&self, req: &HttpRequest) -> HttpResponse {
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let mobile = payload.get("mobile").and_then(Value::as_str).unwrap_or("");
        if !AuthStore::validate_indian_mobile(mobile) {
            return HttpResponse::json(
                "400 Bad Request",
                json!({ "error": "INVALID_INDIAN_MOBILE_10_DIGIT" }),
            );
        }
        HttpResponse::json(
            "200 OK",
            json!({ "status": "mobile_validated", "auth_provider": "google_customer" }),
        )
    }

    fn handle_kds_verify_url(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let url_token = payload.get("url_token").and_then(Value::as_str).unwrap_or("");
        let Some(outlet_id) = self.auth.verify_kds_url_token(url_token) else {
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_KDS_URL" }));
        };
        let emp_code = payload.get("emp_code").and_then(Value::as_str).unwrap_or("").trim();
        let pin = payload.get("pin").and_then(Value::as_str).unwrap_or("").trim();
        if emp_code.is_empty() || pin.is_empty() {
            // URL token alone grants ZERO access.
            return HttpResponse::json(
                "401 Unauthorized",
                json!({ "error": "KDS_CREDENTIALS_REQUIRED", "outlet_id": outlet_id }),
            );
        }
        match self.auth.login_with_employee_pin(emp_code, pin, now) {
            Ok((raw_token, sess)) => HttpResponse::json(
                "200 OK",
                json!({
                    "token": raw_token,
                    "outlet_id": outlet_id,
                    "user_id": sess.user_id,
                    "portal": "kds",
                }),
            )
            .with_header("Set-Cookie", AuthStore::build_session_cookie("kds", &raw_token, 86_400)),
            Err("ACCOUNT_LOCKED") => HttpResponse::json("423 Locked", json!({ "error": "ACCOUNT_LOCKED" })),
            Err(code) => HttpResponse::json("401 Unauthorized", json!({ "error": code })),
        }
    }

    fn handle_staff_pin_login(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let emp_code = payload.get("emp_code").and_then(Value::as_str).unwrap_or("");
        let pin = payload.get("pin").and_then(Value::as_str).unwrap_or("");
        match self.auth.login_with_employee_pin(emp_code, pin, now) {
            Ok((raw_token, sess)) => HttpResponse::json(
                "200 OK",
                json!({
                    "token": raw_token,
                    "user_id": sess.user_id,
                    "portal": sess.portal,
                    "assigned_outlets": sess.assigned_outlets,
                }),
            )
            .with_header("Set-Cookie", AuthStore::build_session_cookie("staff-portal", &raw_token, 86_400)),
            Err("ACCOUNT_LOCKED") => HttpResponse::json("423 Locked", json!({ "error": "ACCOUNT_LOCKED" })),
            Err(code) => HttpResponse::json("401 Unauthorized", json!({ "error": code })),
        }
    }

    fn handle_verify_2fa(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (raw_token, _) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let code = payload.get("code").and_then(Value::as_str).unwrap_or("");
        match self.auth.verify_2fa(&raw_token, code, now) {
            Ok(()) => HttpResponse::json("200 OK", json!({ "mfa_day_verified": true })),
            Err(err) => HttpResponse::json("401 Unauthorized", json!({ "error": err })),
        }
    }

    fn handle_logout(&mut self, req: &HttpRequest, now: u64, is_staff_portal: bool) -> HttpResponse {
        let revoked = if let Some(tok) = req.bearer_or_cookie_token() {
            self.auth.revoke_session(&tok)
        } else {
            false
        };
        let portal = if is_staff_portal { "staff-portal" } else { "management" };
        self.log_audit("session", "auth.logout", portal, "*", now, if revoked { "revoked" } else { "none" });
        HttpResponse::json(
            "200 OK",
            json!({ "logged_out": true, "session_revoked": revoked, "portal": portal }),
        )
        .with_header("Set-Cookie", AuthStore::build_session_cookie(portal, "", 0))
    }

    fn handle_logout_all(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let count = self.auth.revoke_all_user_sessions(&sess.user_id);
        self.log_audit(&sess.user_id, "auth.logout_all", &sess.user_id, "*", now, "all revoked");
        HttpResponse::json("200 OK", json!({ "revoked_count": count }))
    }

    fn handle_me(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        HttpResponse::json(
            "200 OK",
            json!({
                "user_id": sess.user_id,
                "role": sess.role,
                "role_rank": rbac::role_rank(sess.role),
                "portal": sess.portal,
                "assigned_outlets": sess.assigned_outlets,
                "mfa_day_verified": sess.mfa_day_verified,
                "mfa_day_ttl_secs": MFA_DAY_TTL_SECS,
                "auth_cache_ttl_secs": AUTH_CACHE_TTL_SECS,
                "rbac_policy": self.rbac_policy,
                "outlet_capabilities": self.outlet_capabilities,
            }),
        )
    }

    fn handle_create_order(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = payload
            .get("outlet_id")
            .and_then(Value::as_str)
            .unwrap_or("out-main");
        if !rbac::can_access_outlet(sess.role, &sess.assigned_outlets, outlet_id, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTLET_ACCESS_DENIED" }));
        }
        let Some(outlet) = self.outlets.get(outlet_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        let caps = self
            .outlet_capabilities
            .get(outlet_id)
            .cloned()
            .unwrap_or_default();

        let payment_method = payload
            .get("payment_method")
            .and_then(Value::as_str)
            .unwrap_or("cash")
            .to_ascii_lowercase();
        if matches!(payment_method.as_str(), "online" | "razorpay" | "pg") && !caps.online_payments_enabled {
            return HttpResponse::json(
                "410 Gone",
                json!({ "error": "ONLINE_PAYMENT_DISABLED" }),
            );
        }

        let temp_offline_id = payload
            .get("temp_offline_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if let Some(ref tid) = temp_offline_id {
            if !tid.starts_with(TEMP_OFFLINE_PREFIX) {
                return HttpResponse::json(
                    "400 Bad Request",
                    json!({ "error": "INVALID_TEMP_OFFLINE_ID" }),
                );
            }
            if let Some(existing) = self.orders.values().find(|o| o.temp_offline_id.as_deref() == Some(tid)) {
                return HttpResponse::json("200 OK", json!({ "reconciled": true, "order": existing }));
            }
        }

        let items: Vec<OrderLineDto> = match payload
            .get("items")
            .cloned()
            .ok_or(())
            .and_then(|v| serde_json::from_value(v).map_err(|_| ()))
        {
            Ok(v) => v,
            Err(_) => return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_ITEMS" })),
        };

        let pricing_in = PricingInput {
            lines: items
                .iter()
                .map(|l| PricingLineInput {
                    unit_price_paise: l.unit_price_paise,
                    modifiers_paise: l.modifiers_paise.clone(),
                    qty: l.qty,
                    discount_bps: l.discount_bps,
                    discount_flat_paise: l.discount_flat_paise,
                    tax_bps: l.tax_bps,
                    tax_inclusive: l.tax_inclusive,
                })
                .collect(),
            order_discount_bps: payload.get("order_discount_bps").and_then(Value::as_i64).unwrap_or(0),
            order_discount_flat_paise: payload.get("order_discount_flat_paise").and_then(Value::as_i64).unwrap_or(0),
            delivery_fee_paise: payload.get("delivery_fee_paise").and_then(Value::as_i64).unwrap_or(0),
            packaging_fee_paise: payload.get("packaging_fee_paise").and_then(Value::as_i64).unwrap_or(0),
            voluntary_service_charge_paise: payload
                .get("voluntary_service_charge_paise")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            inter_state_igst: payload.get("inter_state_igst").and_then(Value::as_bool).unwrap_or(false),
            round_to_rupee: payload.get("round_to_rupee").and_then(Value::as_bool).unwrap_or(false),
            payment_legs_paise: vec![],
        };

        let pricing = match compute_order_pricing_paise(&pricing_in) {
            Ok(p) => p,
            Err(e) => {
                return HttpResponse::json(
                    "422 Unprocessable Entity",
                    json!({ "error": "PRICING_VALIDATION_FAILED", "detail": format!("{e:?}") }),
                );
            }
        };

        let dt_utc = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let biz_date = business_date_ist(dt_utc, outlet.day_cutoff_minutes).to_string();
        let id = new_uuid_v7();
        let order = StoredOrder {
            id: id.clone(),
            temp_offline_id,
            outlet_id: outlet.id.clone(),
            outlet_code: outlet.code.clone(),
            business_date: biz_date,
            invoice_no: None, // Issued strictly upon mark-paid.
            lifecycle: OrderLifecycle::default(),
            pricing,
            items,
            customer_phone: payload.get("customer_phone").and_then(Value::as_str).map(str::to_owned),
            payment_method,
            void_reason: None,
            created_unix: now,
        };
        self.orders.insert(id.clone(), order.clone());
        self.log_audit(&sess.user_id, "order.create", &id, &outlet.id, now, "created");
        HttpResponse::json("201 Created", json!({ "order": order }))
    }

    fn handle_order_lifecycle(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let expected_version = match payload.get("expected_version").and_then(Value::as_u64) {
            Some(v) => v,
            None => return HttpResponse::json("400 Bad Request", json!({ "error": "EXPECTED_VERSION_REQUIRED" })),
        };
        let Some(order) = self.orders.get_mut(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };

        let mut res: Result<(), LifecycleError> = Ok(());
        if let Some(acc_v) = payload.get("acceptance").cloned() {
            if let Ok(next) = serde_json::from_value::<AcceptanceState>(acc_v) {
                let mgr_override = matches!(sess.role, Role::Founder | Role::Owner | Role::Admin | Role::Manager);
                res = order.lifecycle.transition_acceptance(expected_version, next, mgr_override);
            }
        } else if let Some(kot_v) = payload.get("kot").cloned() {
            if let Ok(next) = serde_json::from_value::<KotState>(kot_v) {
                res = order.lifecycle.transition_kot(expected_version, next);
            }
        } else if let Some(bill_v) = payload.get("billing").cloned() {
            if let Ok(next) = serde_json::from_value::<BillingState>(bill_v) {
                res = order.lifecycle.transition_billing(expected_version, next);
            }
        }

        match res {
            Ok(()) => {
                let snapshot = order.clone();
                self.log_audit(&sess.user_id, "order.lifecycle", order_id, &snapshot.outlet_id, now, "updated");
                HttpResponse::json("200 OK", json!({ "order": snapshot }))
            }
            Err(LifecycleError::VersionConflict { expected, actual }) => HttpResponse::json(
                "409 Conflict",
                json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual }),
            ),
            Err(LifecycleError::CancelBlockedAfterStart) => HttpResponse::json(
                "409 Conflict",
                json!({ "error": "CANCEL_BLOCKED_AFTER_START" }),
            ),
            Err(LifecycleError::BillRequiresPaidOrIssued) => HttpResponse::json(
                "409 Conflict",
                json!({ "error": "BILL_REQUIRES_PAID" }),
            ),
        }
    }

    fn handle_order_mark_paid(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let expected_version = payload.get("expected_version").and_then(Value::as_u64).unwrap_or(0);
        let outlet_id = match self.orders.get(order_id) {
            Some(o) => o.outlet_id.clone(),
            None => return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" })),
        };
        let (outlet_code, cutoff, serial) = match self.outlets.get_mut(&outlet_id) {
            Some(out) => {
                out.invoice_serial += 1;
                (out.code.clone(), out.day_cutoff_minutes, out.invoice_serial)
            }
            None => return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" })),
        };

        let order = self.orders.get_mut(order_id).expect("checked");
        if let Err(LifecycleError::VersionConflict { expected, actual }) =
            order.lifecycle.transition_billing(expected_version, BillingState::Paid)
        {
            return HttpResponse::json(
                "409 Conflict",
                json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual }),
            );
        }
        let dt_utc = DateTime::<Utc>::from_timestamp(now as i64, 0).unwrap_or_else(Utc::now);
        let biz_date = business_date_ist(dt_utc, cutoff);
        order.invoice_no = Some(format_fy_invoice_no(&outlet_code, biz_date, serial));
        let snapshot = order.clone();
        self.log_audit(
            &sess.user_id,
            "order.mark_paid",
            order_id,
            &outlet_id,
            now,
            snapshot.invoice_no.as_deref().unwrap_or(""),
        );
        HttpResponse::json("200 OK", json!({ "order": snapshot }))
    }

    fn handle_order_void(&mut self, req: &HttpRequest, order_id: &str, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_reverse_payment() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "VOID_FORBIDDEN" }));
        }
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let expected_version = payload.get("expected_version").and_then(Value::as_u64).unwrap_or(0);
        let reason = payload.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        if reason.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "VOID_REASON_REQUIRED" }));
        }
        let Some(order) = self.orders.get_mut(order_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }));
        };
        if let Err(LifecycleError::VersionConflict { expected, actual }) =
            order.lifecycle.transition_billing(expected_version, BillingState::Voided)
        {
            return HttpResponse::json(
                "409 Conflict",
                json!({ "error": "VERSION_CONFLICT", "expected": expected, "actual": actual }),
            );
        }
        order.void_reason = Some(reason.clone());
        let outlet_id = order.outlet_id.clone();
        let snapshot = order.clone();
        // Audit log + outbox notification inside same critical section.
        self.log_audit(&sess.user_id, "order.void", order_id, &outlet_id, now, &reason);
        let job_id = self.outbox.enqueue("email", "order_void_alert", "owner@bhojantra.local", order_id, now);
        HttpResponse::json(
            "200 OK",
            json!({ "order": snapshot, "outbox_job_id": job_id }),
        )
    }

    fn handle_kds_orders(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        // Optional `?outlet_id=...` query filter
        let filter_outlet = req.query.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            (k == "outlet_id" && !v.is_empty()).then_some(v)
        });
        // Strict KDS projection: omits every field listed in `rbac::KDS_FORBIDDEN_FIELDS`.
        let list: Vec<Value> = self
            .orders
            .values()
            .filter(|o| o.lifecycle.billing != BillingState::Voided)
            .filter(|o| filter_outlet.map_or(true, |oid| o.outlet_id == oid))
            .map(|o| {
                let items: Vec<Value> = o
                    .items
                    .iter()
                    .map(|l| {
                        json!({
                            "item_name": l.item_name,
                            "station": l.station,
                            "notes": l.notes,
                            "qty": l.qty,
                        })
                    })
                    .collect();
                json!({
                    "id": o.id,
                    "outlet_id": o.outlet_id,
                    "kot": o.lifecycle.kot,
                    "acceptance": o.lifecycle.acceptance,
                    "version": o.lifecycle.version,
                    "items": items,
                })
            })
            .collect();
        HttpResponse::json("200 OK", json!({ "orders": list }))
    }

    fn handle_menu_invalidate(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !rbac::can_edit_menu(sess.role, &self.rbac_policy) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MENU_EDIT_FORBIDDEN" }));
        }
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = payload.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let key = menu_cache_key(outlet_id);
        let ver = self.menu_cache.entry(key.clone()).or_insert(1);
        *ver += 1;
        let new_ver = *ver;
        self.log_audit(&sess.user_id, "menu.invalidate", &key, outlet_id, now, "cache bumped");
        HttpResponse::json("200 OK", json!({ "cache_key": key, "version": new_ver }))
    }

    fn handle_cash_create(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let amount_paise = payload.get("amount_paise").and_then(Value::as_i64).unwrap_or(-1);
        if amount_paise <= 0 || amount_paise > MAX_CASH_AMOUNT_PAISE {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "CASH_AMOUNT_OUT_OF_RANGE", "max_paise": MAX_CASH_AMOUNT_PAISE }),
            );
        }
        let category = payload.get("category").and_then(Value::as_str).unwrap_or("");
        if !CASH_CATEGORIES.contains(&category) {
            return HttpResponse::json(
                "422 Unprocessable Entity",
                json!({ "error": "INVALID_CASH_CATEGORY" }),
            );
        }
        let outlet_id = payload.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main").to_owned();
        let direction = payload.get("direction").and_then(Value::as_str).unwrap_or("in").to_owned();
        let note = payload.get("note").and_then(Value::as_str).unwrap_or("").to_owned();
        let id = self.next_cash_id;
        self.next_cash_id += 1;
        let entry = CashEntry {
            id,
            outlet_id: outlet_id.clone(),
            category: category.to_owned(),
            amount_paise,
            direction,
            note,
            requester_id: sess.user_id.clone(),
            status: "pending".to_owned(),
            approved_by: None,
            created_unix: now,
        };
        self.cash_entries.push(entry.clone());
        self.log_audit(&sess.user_id, "cash.create", &id.to_string(), &outlet_id, now, category);
        HttpResponse::json("201 Created", json!({ "entry": entry }))
    }

    fn handle_cash_decide(&mut self, req: &HttpRequest, entry_id: u64, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let approve = payload.get("approve").and_then(Value::as_bool).unwrap_or(false);
        let Some(entry) = self.cash_entries.iter_mut().find(|e| e.id == entry_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "CASH_ENTRY_NOT_FOUND" }));
        };
        if !rbac::can_approve_request(sess.role, &sess.user_id, &entry.requester_id) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "NO_SELF_APPROVAL" }));
        }
        entry.status = if approve { "approved" } else { "rejected" }.to_owned();
        entry.approved_by = Some(sess.user_id.clone());
        let snapshot = entry.clone();
        self.log_audit(&sess.user_id, "cash.decide", &entry_id.to_string(), &snapshot.outlet_id, now, &snapshot.status);
        HttpResponse::json("200 OK", json!({ "entry": snapshot }))
    }

    fn handle_attendance_checkin(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let outlet_id = payload.get("outlet_id").and_then(Value::as_str).unwrap_or("out-main");
        let Some(outlet) = self.outlets.get(outlet_id).cloned() else {
            return HttpResponse::json("404 Not Found", json!({ "error": "OUTLET_NOT_FOUND" }));
        };
        let qr_token = payload.get("qr_token").and_then(Value::as_str).unwrap_or("");
        if !verify_attendance_qr(qr_token, outlet_id, &outlet.qr_secret, now, 60) {
            return HttpResponse::json("401 Unauthorized", json!({ "error": "INVALID_OR_EXPIRED_QR" }));
        }
        let lat = payload.get("lat").and_then(Value::as_f64).unwrap_or(0.0);
        let lng = payload.get("lng").and_then(Value::as_f64).unwrap_or(0.0);
        let accuracy_m = payload.get("accuracy_m").and_then(Value::as_f64).unwrap_or(999.0);

        let inside = if !outlet.polygon_vertices.is_empty() {
            match verify_polygon_geofence(lat, lng, accuracy_m, &outlet.polygon_vertices) {
                Ok(ok) => ok,
                Err(_) => return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "GPS_ACCURACY_TOO_LOW" })),
            }
        } else {
            if accuracy_m > 150.0 {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "GPS_ACCURACY_TOO_LOW" }));
            }
            verify_geofence(lat, lng, outlet.lat, outlet.lng, outlet.geofence_radius_m).inside
        };
        if !inside {
            return HttpResponse::json("403 Forbidden", json!({ "error": "OUTSIDE_GEOFENCE" }));
        }
        self.tools.attendance_logs.push(crate::tools::AttendanceLogRow {
            id: new_uuid_v7(),
            emp_code: sess.user_id.clone(),
            outlet_id: outlet_id.to_owned(),
            mode: "qr_geo".to_owned(),
            similarity_x1000: 0,
            timestamp_unix: now,
        });
        self.log_audit(&sess.user_id, "attendance.checkin", &sess.user_id, outlet_id, now, "verified");
        HttpResponse::json("200 OK", json!({ "checked_in": true, "outlet_id": outlet_id }))
    }

    fn handle_backups_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.can_manage_backups() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "BACKUP_FORBIDDEN" }));
        }
        let list: Vec<Value> = self
            .backups
            .iter()
            .map(|b| json!({ "id": b.id, "envelope": b.envelope, "created_unix": b.created_unix }))
            .collect();
        HttpResponse::json(
            "200 OK",
            json!({
                "backups": list,
                "schedule": self.backup_mgr.schedule,
                "cron_ist": BACKUP_CRON_IST,
                "retention_days": BACKUP_RETENTION_DAYS,
                "link_ttl_secs": BACKUP_LINK_TTL_SECS,
            }),
        )
    }

    fn handle_outbox_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        HttpResponse::json(
            "200 OK",
            json!({
                "retry_backoff_secs": RETRY_BACKOFF_SECS,
                "resend_cooldown_secs": RESEND_COOLDOWN_SECS,
                "max_resends_per_hour": MAX_RESENDS_PER_HOUR,
                "alert_after_fails": ALERT_AFTER_FAILS,
                "jobs": self.outbox.jobs,
            }),
        )
    }

    fn handle_outbox_resend(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let reference = payload.get("reference").and_then(Value::as_str).unwrap_or("").trim();
        let recipient = payload.get("recipient").and_then(Value::as_str).unwrap_or("").trim();
        if reference.is_empty() || recipient.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "REFERENCE_AND_RECIPIENT_REQUIRED" }));
        }
        if let Err(code) = self.outbox.can_resend(reference, now) {
            return HttpResponse::json("429 Too Many Requests", json!({ "error": code }));
        }
        let job_id = self.outbox.enqueue("email", "manual_resend", recipient, reference, now);
        self.log_audit(&sess.user_id, "outbox.resend", reference, "*", now, recipient);
        HttpResponse::json("202 Accepted", json!({ "job_id": job_id }))
    }

    fn handle_outbox_record_failure(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !sess.role.is_super() {
            return HttpResponse::json("403 Forbidden", json!({ "error": "SUPERUSER_REQUIRED" }));
        }
        let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let Some(job_id) = payload.get("job_id").and_then(Value::as_u64) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "JOB_ID_REQUIRED" }));
        };
        let err = payload.get("error").and_then(Value::as_str).unwrap_or("delivery_failed");
        self.outbox.record_failure(job_id, err, now);
        let Some(job) = self.outbox.jobs.iter().find(|j| j.id == job_id) else {
            return HttpResponse::json("404 Not Found", json!({ "error": "JOB_NOT_FOUND" }));
        };
        HttpResponse::json("200 OK", json!({ "job": job }))
    }
}
