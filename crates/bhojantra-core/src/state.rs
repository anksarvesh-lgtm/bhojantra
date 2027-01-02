//! Unified reactive state container shared across Android, Windows, and macOS.
//! Implements core BHOJANTRA POS workflows and multi-outlet operational modules
//! operational modules (outlets, pickup/delivery, split bill, mode refunds,
//! immutable cash reversals, guest rooms CRUD, stock transfers, suppliers/POs,
//! accounting/P&L/budgets/AP/AR/period locks, franchise royalties, QR/geofenced
//! attendance, payroll runs, onboarding, approvals, audit logs, print queue,
//! realtime event bus, comms/Sheets, languages/RTL, and snapshot backup/restore).

use crate::export;
use crate::math::{cash_summary, is_weak_pin, order_totals, recalc_line, round2, OrderTotals};
use crate::models::*;
use crate::ops_models::*;
use crate::sample;
use crate::security::{
    compute_gst_paise, is_outlet_open_ist, issue_attendance_qr, ist_clock_now,
    verify_attendance_qr, verify_geofence, GstBreakupPaise,
};
use chrono::Utc;
use bhojantra_print::queue::{PrintJobKind, PrintQueue};
use bhojantra_print::transport::{parse_safe_lan_printer_addr, validate_os_printer_name, validate_serial_or_usb_target};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NavGroup {
    PosFloor,
    Operations,
    FinanceGrowth,
    People,
    System,
}

impl NavGroup {
    pub const ALL: [NavGroup; 5] = [
        NavGroup::PosFloor,
        NavGroup::Operations,
        NavGroup::FinanceGrowth,
        NavGroup::People,
        NavGroup::System,
    ];

    pub fn label(self) -> &'static str {
        match self {
            NavGroup::PosFloor => "POS & FLOOR",
            NavGroup::Operations => "OPERATIONS",
            NavGroup::FinanceGrowth => "FINANCE & GROWTH",
            NavGroup::People => "PEOPLE & HR",
            NavGroup::System => "SYSTEM",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NavSection {
    Dashboard,
    Pos,
    KitchenKds,
    Orders,
    TablesRooms,
    Catalog,
    Inventory,
    OpsTasks,
    Cashbook,
    Finance,
    Franchise,
    Reports,
    HrPayroll,
    StaffPortal,
    Comms,
    Settings,
}

impl NavSection {
    pub const ALL: [NavSection; 16] = [
        NavSection::Dashboard,
        NavSection::Pos,
        NavSection::KitchenKds,
        NavSection::Orders,
        NavSection::TablesRooms,
        NavSection::Catalog,
        NavSection::Inventory,
        NavSection::OpsTasks,
        NavSection::Cashbook,
        NavSection::Finance,
        NavSection::Franchise,
        NavSection::Reports,
        NavSection::HrPayroll,
        NavSection::StaffPortal,
        NavSection::Comms,
        NavSection::Settings,
    ];

    pub fn group(self) -> NavGroup {
        match self {
            NavSection::Dashboard | NavSection::Pos | NavSection::KitchenKds | NavSection::Orders | NavSection::TablesRooms => NavGroup::PosFloor,
            NavSection::Catalog | NavSection::Inventory | NavSection::OpsTasks => NavGroup::Operations,
            NavSection::Cashbook | NavSection::Finance | NavSection::Franchise | NavSection::Reports => NavGroup::FinanceGrowth,
            NavSection::HrPayroll | NavSection::StaffPortal => NavGroup::People,
            NavSection::Comms | NavSection::Settings => NavGroup::System,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            NavSection::Dashboard => "Dashboard",
            NavSection::Pos => "Point of Sale",
            NavSection::KitchenKds => "Kitchen Display",
            NavSection::Orders => "Orders",
            NavSection::TablesRooms => "Tables & Rooms",
            NavSection::Catalog => "Menu Catalog",
            NavSection::Inventory => "Inventory & Stock",
            NavSection::OpsTasks => "Ops & Approvals",
            NavSection::Cashbook => "Cash Counter",
            NavSection::Finance => "Finance & P&L",
            NavSection::Franchise => "Franchise",
            NavSection::Reports => "Reports & Alerts",
            NavSection::HrPayroll => "HR & Payroll",
            NavSection::StaffPortal => "Staff Portal",
            NavSection::Comms => "Comms & Sync",
            NavSection::Settings => "Settings",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            NavSection::Dashboard => "Home",
            NavSection::Pos => "POS",
            NavSection::KitchenKds => "KDS",
            NavSection::Orders => "Orders",
            NavSection::TablesRooms => "Tables",
            NavSection::Catalog => "Menu",
            NavSection::Inventory => "Stock",
            NavSection::OpsTasks => "Ops",
            NavSection::Cashbook => "Cash",
            NavSection::Finance => "Finance",
            NavSection::Franchise => "Franch.",
            NavSection::Reports => "Reports",
            NavSection::HrPayroll => "HR",
            NavSection::StaffPortal => "Staff",
            NavSection::Comms => "Comms",
            NavSection::Settings => "Config",
        }
    }

    pub fn visible_for(self, role: Role, settings: &AppSettings) -> bool {
        let cap = &settings.capabilities;
        let module_enabled = match self {
            NavSection::KitchenKds => cap.kds_enabled,
            NavSection::TablesRooms => {
                cap.tables_floor_plan_enabled
                    || cap.guest_rooms_enabled
                    || cap.pickup_points_enabled
                    || cap.qr_digital_menu_enabled
            }
            NavSection::Inventory => {
                cap.inventory_recipes_enabled
                    || cap.suppliers_po_enabled
                    || cap.stock_transfers_enabled
            }
            NavSection::Cashbook => cap.cashbooks_enabled && settings.cashbooks_enabled,
            NavSection::Finance => cap.finance_accounting_enabled,
            NavSection::Franchise => cap.franchise_royalties_enabled,
            NavSection::HrPayroll => {
                cap.hr_payroll_enabled
                    || cap.attendance_qr_geo_enabled
                    || cap.staff_onboarding_kyc_enabled
            }
            NavSection::Comms => {
                cap.email_sms_receipts_enabled
                    || (cap.messaging_gateway_enabled && !cfg!(target_os = "android"))
                    || cap.sheets_sync_enabled
            }
            _ => true,
        };
        if !module_enabled {
            return false;
        }
        if role.is_global_access() {
            return true;
        }
        match self {
            NavSection::Dashboard => role.can("dashboard_access"),
            NavSection::Pos => role.can("pos_portal"),
            NavSection::KitchenKds => role.can("kitchen_portal"),
            NavSection::Orders => role.can("manage_sales") || role.can("pos_portal"),
            NavSection::TablesRooms => {
                role.can("manage_service_tables")
                    || role.can("pos_portal")
                    || (cap.guest_rooms_enabled && role.can("manage_reservations"))
            }
            NavSection::Catalog => role.can("manage_food_items") || role.can("manage_food_categories"),
            NavSection::Inventory => role.can("manage_inventory") || role.can("stock_alerts"),
            NavSection::OpsTasks => role.can("manage_ops") || role.can_approve_cash(),
            NavSection::Cashbook => role.can("cashbooks_report"),
            NavSection::Finance => role.can("manage_finance") || role.can("tax_report"),
            NavSection::Franchise => role.can("manage_franchise"),
            NavSection::Reports => role.can("overall_sale_report") || role.can("stock_alerts") || role.can("tax_report"),
            NavSection::HrPayroll => role.can("manage_hr"),
            NavSection::StaffPortal => true,
            NavSection::Comms => role.can("manage_comms") || role.is_super() || role == Role::Manager,
            NavSection::Settings => role.is_super() || role == Role::Manager,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Warning,
    Error,
    Info,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub message: String,
    pub ttl_secs: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTab {
    Modules,
    General,
    Appearance,
    TaxCurrency,
    Printing,
    DigitalMenu,
    Security,
    Languages,
    MicroLlm,
    Kiosk,
    ServiceHub,
    Backups,
    HelpSupport,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 13] = [
        SettingsTab::Modules,
        SettingsTab::General,
        SettingsTab::Appearance,
        SettingsTab::TaxCurrency,
        SettingsTab::Printing,
        SettingsTab::DigitalMenu,
        SettingsTab::Security,
        SettingsTab::Languages,
        SettingsTab::MicroLlm,
        SettingsTab::Kiosk,
        SettingsTab::ServiceHub,
        SettingsTab::Backups,
        SettingsTab::HelpSupport,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::Modules => "Modules & Opt-In",
            SettingsTab::General => "General",
            SettingsTab::Appearance => "Appearance",
            SettingsTab::TaxCurrency => "Tax / GST",
            SettingsTab::Printing => "Printing",
            SettingsTab::DigitalMenu => "Digital Menu",
            SettingsTab::Security => "Security & Roles",
            SettingsTab::Languages => "Languages / RTL",
            SettingsTab::MicroLlm => "AI / Voice",
            SettingsTab::Kiosk => "Kiosk Lockdown",
            SettingsTab::ServiceHub => "Service Hub",
            SettingsTab::Backups => "Backups",
            SettingsTab::HelpSupport => "Help & Report",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthTab {
    StaffLogin,
    EmployeePin,
    TwoFactor,
    InviteSignup,
}

/// Serializable snapshot for edge backup/restore round-trips.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateSnapshot {
    pub version: u32,
    pub exported_at: String,
    pub outlets: Vec<Outlet>,
    pub orders: Vec<OrderRecord>,
    pub tables: Vec<ServiceTable>,
    pub reservations: Vec<RoomReservation>,
    pub cashbook: CashBookState,
    pub ingredients: Vec<Ingredient>,
    pub stock_transfers: Vec<StockTransfer>,
    pub audit_logs: Vec<AuditLogEntry>,
    #[serde(default)]
    pub capabilities: Option<OutletCapabilities>,
    #[serde(default)]
    pub outlet_capabilities: std::collections::BTreeMap<String, OutletCapabilities>,
}

#[derive(Debug, Clone)]
pub struct AppState {
    // Session & security
    pub app_profile: crate::app_suite::AppProfile,
    pub kitchen_url_input: String,
    pub kitchen_url_verified: bool,
    pub kitchen_url_error: Option<String>,
    pub kitchen_allowed_hashes: Vec<String>,
    pub face_emp_input: String,
    pub face_name_input: String,
    pub face_email_input: String,
    pub face_mobile_input: String,
    pub face_role_input: String,
    pub face_shift_input: String,
    pub face_consent: bool,
    pub face_cfg: crate::face_vault::FaceRecognitionConfig,
    pub face_enroll_draft: Option<crate::face_vault::FaceEnrollmentMeta>,
    pub face_last_auth: Option<crate::face_vault::FaceAuthResult>,
    pub face_show_settings: bool,
    pub face_local_vault: crate::face_vault::LocalFaceVault,
    pub face_server_store: std::collections::BTreeMap<String, crate::face_vault::EncryptedFaceEnvelope>,
    pub face_status_label: String,
    pub face_last_liveness_x1000: Option<i64>,
    pub face_last_quality_x1000: Option<i64>,
    pub face_last_similarity_x1000: Option<i64>,
    pub face_last_samples: u8,
    pub face_last_source: String,
    pub face_vault_path: Option<std::path::PathBuf>,
    pub face_revoke_confirm: bool,
    pub kiosk_cfg: crate::kiosk_lockdown::KioskPolicyConfig,
    pub kiosk_status: crate::kiosk_lockdown::KioskPlatformStatus,
    pub kiosk_pin_input: String,
    pub kiosk_new_pin_input: String,
    pub kiosk_forbidden_csv: String,
    pub service_hub_probe: Vec<(String, bool)>,
    pub authenticated: bool,
    pub screen_locked: bool,
    pub kds_unlocked: bool,
    pub kds_pin_input: String,
    pub user_name: String,
    pub user_email: String,
    pub active_role: Role,
    pub auth_tab: AuthTab,
    pub login_email: String,
    pub login_password: String,
    pub login_pin_code: String,
    pub login_emp_id: String,
    pub invite_code: String,
    pub invite_name: String,
    pub totp_code: String,
    pub lock_pin_input: String,
    pub lock_failed_attempts: u8,
    pub lock_error: Option<String>,
    pub online: bool,
    pub selected_outlet_id: String, // "all" for multi-branch roles, or specific outlet id
    /// Assigned single branch for non-multi-branch staff (Auditor, Biller, Order Taker, Chef, Employee).
    pub assigned_outlet_id: String,

    // Navigation & UI state
    pub active_section: NavSection,
    pub founder_hub: crate::founder::FounderHubState,
    pub staff_suite: crate::staff_suite::StaffSuiteState,
    pub theme: ThemeMode,
    pub settings_tab: SettingsTab,
    pub settings: AppSettings,
    pub period: PeriodFilter,
    pub report_tab: u8,
    pub catalog_search: String,
    pub tables_tab: u8,
    pub inventory_tab: u8,
    pub finance_tab: u8,
    pub franchise_tab: u8,
    pub hr_tab: u8,
    pub ops_tab: u8,
    pub comms_tab: u8,
    pub selected_table_id: Option<i64>,
    pub show_table_pin_modal: bool,
    pub show_checkout_modal: bool,
    pub show_receipt_modal: Option<OrderRecord>,
    pub show_submitted_drawer: bool,
    pub show_variant_product_id: Option<i64>,
    pub show_add_cash_entry: bool,
    pub show_split_bill: bool,
    pub split_secondary_method: PaymentMethod,
    pub split_primary_amount: String,

    // Staff portal state
    pub staff_checked_in: bool,
    pub staff_check_in_label: String,
    pub staff_lat_input: String,
    pub staff_lng_input: String,
    pub staff_qr_input: String,
    pub leave_from: String,
    pub leave_to: String,
    pub leave_reason: String,
    pub bug_summary: String,
    pub onboarding_form: OnboardingDraft,
    pub show_onboarding_wizard: bool,
    pub onboarding_step: u8,
    pub setup_tools_tab: u8,
    pub onboarding_completed: bool,
    pub selected_preset: ServiceModePreset,

    // Drafts for quick forms
    pub draft_cash_kind: CashEntryKind,
    pub draft_cash_category: String,
    pub draft_cash_amount: String,
    pub draft_cash_paid_to: String,
    pub draft_cash_reason: String,
    pub draft_res_guest: String,
    pub draft_res_phone: String,
    pub draft_res_room_idx: usize,
    pub draft_res_source_idx: usize,
    pub draft_transfer_from: String,
    pub draft_transfer_to: String,
    pub draft_transfer_item: String,
    pub draft_transfer_qty: String,
    pub draft_task_title: String,
    pub draft_task_due: String,
    pub draft_perm_input: String,
    pub draft_comms_recipient: String,
    pub draft_comms_subject: String,
    pub draft_refund_amount: String,
    pub draft_printer_target: String,
    pub draft_snapshot_json: String,

    // Offline Micro-LLM & Retro Voice Callout drafts
    pub micro_llm_dir: String,
    pub micro_llm_model_file: String,
    pub micro_llm_tok_file: String,
    pub micro_llm_prompt: String,
    pub micro_llm_steps: usize,
    pub micro_llm_temperature: f32,
    pub micro_llm_output: String,
    pub micro_llm_self_test: String,
    pub micro_llm_voice_text: String,
    pub micro_llm_voice_preset_idx: usize,
    pub micro_llm_voice_summary: String,

    // Catalog & POS draft
    pub categories: Vec<Category>,
    pub products: Vec<Product>,
    pub coupons: Vec<Coupon>,
    pub customers: Vec<Customer>,
    pub customer_memories: Vec<crate::customer_memory::CustomerMemory>,
    pub last_recalled_phone: String,
    pub pickup_points: Vec<PickupPoint>,
    pub selected_category_id: Option<i64>,
    pub selected_pickup_idx: usize,
    pub pos_search: String,
    pub order_type: OrderType,
    pub cart_table_id: Option<i64>,
    pub cart_customer_name: String,
    pub cart_customer_country_code: String,
    pub cart_customer_phone: String,
    pub pending_whatsapp_bills: Vec<OrderRecord>,
    pub cart_delivery_addr: String,
    pub cart_delivery_rider: String,
    pub cart_delivery_fee: String,
    pub cart_coupon_input: String,
    pub cart_note: String,
    pub cart_discount_input: String,
    pub cart_discount_percent: bool,
    pub cart_tip_input: String,
    pub checkout_method: PaymentMethod,
    pub cart: Vec<CartLine>,
    pub draft_bills: Vec<DraftBill>,
    pub show_drafts_modal: bool,
    pub show_online_orders_modal: bool,
    pub online_orders_filter: OnlineOrderFilter,
    pub show_order_history_modal: bool,
    pub order_history_query: String,

    // Operations datasets
    pub outlets: Vec<Outlet>,
    pub outlet_capabilities: std::collections::BTreeMap<String, OutletCapabilities>,
    pub rbac_policy: crate::rbac::RbacPolicy,
    pub tables: Vec<ServiceTable>,
    pub guest_rooms: Vec<GuestRoom>,
    pub booking_sources: Vec<BookingSource>,
    pub reservation_statuses: Vec<ReservationStatusDef>,
    pub reservations: Vec<RoomReservation>,
    pub orders: Vec<OrderRecord>,
    pub kds_filter: KdsQueueFilter,
    pub kds_compact: bool,
    pub orders_search: String,
    pub orders_pay_filter: Option<PaymentMethod>,
    pub cashbook: CashBookState,
    pub cash_closings: Vec<CashDayClosing>,
    pub expense_types: Vec<ExpenseType>,
    pub ingredients: Vec<Ingredient>,
    pub suppliers: Vec<Supplier>,
    pub stock_movements: Vec<StockMovement>,
    pub stock_transfers: Vec<StockTransfer>,
    pub purchase_orders: Vec<PurchaseOrder>,
    pub ledger: Vec<LedgerEntry>,
    pub budgets: Vec<BudgetLine>,
    pub party_invoices: Vec<PartyInvoice>,
    pub period_locks: Vec<PeriodLock>,
    pub franchise_partners: Vec<FranchisePartner>,
    pub franchise_agreements: Vec<FranchiseAgreement>,
    pub franchise_leads: Vec<FranchiseLead>,
    pub royalty_runs: Vec<RoyaltyRun>,
    pub employees: Vec<EmployeeRecord>,
    pub shift_rules: Vec<ShiftRule>,
    pub attendance_logs: Vec<AttendanceRecord>,
    pub staff_warnings: Vec<StaffWarning>,
    pub payroll_runs: Vec<PayrollRun>,
    pub onboarding_drafts: Vec<OnboardingDraft>,
    pub trusted_devices: Vec<TrustedDevice>,
    pub role_policies: Vec<RolePolicy>,
    pub task_templates: Vec<TaskTemplate>,
    pub tasks: Vec<StaffTask>,
    pub leaves: Vec<LeaveRequest>,
    pub approvals: Vec<ApprovalItem>,
    pub audit_logs: Vec<AuditLogEntry>,
    pub qr_events: Vec<QrSecurityEvent>,
    pub realtime_events: Vec<RealtimeEvent>,
    pub notifications: Vec<NotificationItem>,
    pub stock_alerts: Vec<StockAlert>,
    pub comms: CommsConfig,
    pub message_templates: Vec<MessageTemplate>,
    pub outbox: Vec<OutboxMessage>,
    pub languages: Vec<LanguagePack>,
    pub print_queue: PrintQueue,
    pub backups: Vec<BackupRecord>,

    // Internal counters
    pub next_id: u64,
    pub pin_seed: u32,
    pub toasts: Vec<Toast>,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        let prods = sample::products();
        let mut s = Self {
            app_profile: crate::app_suite::AppProfile::FullSuite,
            kitchen_url_input: String::new(),
            kitchen_url_verified: false,
            kitchen_url_error: None,
            kitchen_allowed_hashes: vec![crate::security::hex_encode(&crate::security::sha256(b"kds-live-9a4e2c"))],
            face_emp_input: String::new(),
            face_name_input: String::new(),
            face_email_input: String::new(),
            face_mobile_input: String::new(),
            face_role_input: "Barista".into(),
            face_shift_input: "Morning".into(),
            face_consent: false,
            face_cfg: crate::face_vault::FaceRecognitionConfig {
                identify_threshold_x1000: crate::face_vault::LIVE_CAMERA_MATCH_THRESHOLD_X1000,
                ..crate::face_vault::FaceRecognitionConfig::default()
            },
            face_enroll_draft: None,
            face_last_auth: None,
            face_show_settings: false,
            face_local_vault: crate::face_vault::LocalFaceVault::new("device-primary"),
            face_server_store: std::collections::BTreeMap::new(),
            face_status_label: "Not enrolled".into(),
            face_last_liveness_x1000: None,
            face_last_quality_x1000: None,
            face_last_similarity_x1000: None,
            face_last_samples: 0,
            face_last_source: "None".into(),
            face_vault_path: None,
            face_revoke_confirm: false,
            kiosk_cfg: crate::kiosk_lockdown::KioskPolicyConfig::default(),
            kiosk_status: crate::kiosk_lockdown::KioskPlatformStatus::default(),
            kiosk_pin_input: String::new(),
            kiosk_new_pin_input: String::new(),
            kiosk_forbidden_csv: "taskmgr, cmd, powershell, anydesk, teamviewer, obs, terminal".into(),
            service_hub_probe: Vec::new(),
            authenticated: false,
            screen_locked: false,
            kds_unlocked: true,
            kds_pin_input: String::new(),
            user_name: "Founder".into(),
            user_email: crate::brand::DEFAULT_OWNER_EMAIL.into(),
            active_role: Role::Founder,
            auth_tab: AuthTab::StaffLogin,
            login_email: crate::brand::DEFAULT_OWNER_EMAIL.into(),
            login_password: String::new(),
            login_pin_code: String::new(),
            login_emp_id: String::new(),
            invite_code: String::new(),
            invite_name: String::new(),
            totp_code: String::new(),
            lock_pin_input: String::new(),
            lock_failed_attempts: 0,
            lock_error: None,
            online: true,
            selected_outlet_id: "out-main".into(),
            assigned_outlet_id: "out-main".into(),

            active_section: NavSection::Dashboard,
            founder_hub: crate::founder::FounderHubState::default(),
            staff_suite: crate::staff_suite::StaffSuiteState::default(),
            theme: ThemeMode::Dark,
            settings_tab: SettingsTab::Modules,
            settings: sample::settings(),
            period: PeriodFilter::Today,
            report_tab: 0,
            catalog_search: String::new(),
            tables_tab: 0,
            inventory_tab: 0,
            finance_tab: 0,
            franchise_tab: 0,
            hr_tab: 0,
            ops_tab: 0,
            comms_tab: 0,
            selected_table_id: None,
            show_table_pin_modal: false,
            show_checkout_modal: false,
            show_receipt_modal: None,
            show_submitted_drawer: false,
            show_variant_product_id: None,
            show_add_cash_entry: false,
            show_split_bill: false,
            split_secondary_method: PaymentMethod::Cash,
            split_primary_amount: String::new(),

            staff_checked_in: false,
            staff_check_in_label: "Not checked in".into(),
            staff_lat_input: String::new(),
            staff_lng_input: String::new(),
            staff_qr_input: String::new(),
            leave_from: String::new(),
            leave_to: String::new(),
            leave_reason: String::new(),
            bug_summary: String::new(),
            onboarding_form: OnboardingDraft {
                id: 0,
                emp_code: String::new(),
                full_name: String::new(),
                phone: String::new(),
                id_type: "National ID".into(),
                id_last4: String::new(),
                bank_name: String::new(),
                bank_last4: String::new(),
                emergency_contact: String::new(),
                face_consent: false,
                policy_accepted: false,
                status: ApprovalStatus::Pending,
            },
            show_onboarding_wizard: false,
            onboarding_step: 0,
            setup_tools_tab: 0,
            onboarding_completed: false,
            selected_preset: ServiceModePreset::HotelFullSuite,

            draft_cash_kind: CashEntryKind::Expense,
            draft_cash_category: "Dairy & Fresh Produce".into(),
            draft_cash_amount: String::new(),
            draft_cash_paid_to: String::new(),
            draft_cash_reason: String::new(),
            draft_res_guest: String::new(),
            draft_res_phone: String::new(),
            draft_res_room_idx: 0,
            draft_res_source_idx: 0,
            draft_transfer_from: String::new(),
            draft_transfer_to: String::new(),
            draft_transfer_item: String::new(),
            draft_transfer_qty: String::new(),
            draft_task_title: String::new(),
            draft_task_due: "20:00".into(),
            draft_perm_input: String::new(),
            draft_comms_recipient: String::new(),
            draft_comms_subject: String::new(),
            draft_refund_amount: String::new(),
            draft_printer_target: "192.168.1.50:9100".into(),
            draft_snapshot_json: String::new(),

            micro_llm_dir: String::new(),
            micro_llm_model_file: "stories260K.bin".into(),
            micro_llm_tok_file: "tok512_stories.bin".into(),
            micro_llm_prompt: "Once upon a time".into(),
            micro_llm_steps: 48,
            micro_llm_temperature: 0.0,
            micro_llm_output: String::new(),
            micro_llm_self_test: String::new(),
            micro_llm_voice_text: "KOT 12 ready at online counter".into(),
            micro_llm_voice_preset_idx: 0,
            micro_llm_voice_summary: String::new(),

            categories: sample::categories(),
            products: prods,
            coupons: Vec::new(),
            customers: Vec::new(),
            customer_memories: crate::customer_memory::load_default(),
            last_recalled_phone: String::new(),
            pickup_points: Vec::new(),
            selected_category_id: None,
            selected_pickup_idx: 0,
            pos_search: String::new(),
            order_type: OrderType::Dining,
            cart_table_id: Some(1),
            cart_customer_name: "Walk-in Guest".into(),
            cart_customer_country_code: crate::bill_template::DEFAULT_BILL_COUNTRY_CODE.into(),
            cart_customer_phone: String::new(),
            pending_whatsapp_bills: Vec::new(),
            cart_delivery_addr: String::new(),
            cart_delivery_rider: String::new(),
            cart_delivery_fee: "0".into(),
            cart_coupon_input: String::new(),
            cart_note: String::new(),
            cart_discount_input: "0".into(),
            cart_discount_percent: true,
            cart_tip_input: "0".into(),
            checkout_method: PaymentMethod::Upi,
            cart: Vec::new(),
            draft_bills: load_default_draft_bills(),
            show_drafts_modal: false,
            show_online_orders_modal: false,
            online_orders_filter: OnlineOrderFilter::All,
            show_order_history_modal: false,
            order_history_query: String::new(),

            outlets: {
                sample::outlets()
            },
            outlet_capabilities: {
                let mut m = std::collections::BTreeMap::new();
                for o in sample::outlets() {
                    let mut cap = OutletCapabilities::default();
                    if o.code == "BJ-03" {
                        cap.apply_preset(ServiceModePreset::CloudKitchen);
                    }
                    m.insert(o.id, cap);
                }
                m
            },
            rbac_policy: crate::rbac::RbacPolicy::default(),
            tables: sample::tables(),
            guest_rooms: Vec::new(),
            booking_sources: sample::booking_sources(),
            reservation_statuses: sample::reservation_statuses(),
            reservations: Vec::new(),
            orders: Vec::new(),
            kds_filter: KdsQueueFilter::All,
            kds_compact: false,
            orders_search: String::new(),
            orders_pay_filter: None,
            cashbook: CashBookState {
                is_open: false,
                day_locked: false,
                register_code: "REG-01".into(),
                opened_at: String::new(),
                opening_float: 0.0,
                cash_sales: 0.0,
                card_sales: 0.0,
                upi_sales: 0.0,
                swiggy_sales: 0.0,
                zomato_sales: 0.0,
                wallet_sales: 0.0,
                counted_cash_input: String::new(),
                variance_note: String::new(),
                entries: Vec::new(),
            },
            cash_closings: Vec::new(),
            expense_types: sample::expense_types(),
            ingredients: Vec::new(),
            suppliers: Vec::new(),
            stock_movements: Vec::new(),
            stock_transfers: Vec::new(),
            purchase_orders: Vec::new(),
            ledger: Vec::new(),
            budgets: Vec::new(),
            party_invoices: Vec::new(),
            period_locks: Vec::new(),
            franchise_partners: Vec::new(),
            franchise_agreements: Vec::new(),
            franchise_leads: Vec::new(),
            royalty_runs: Vec::new(),
            employees: Vec::new(),
            shift_rules: sample::shift_rules(),
            attendance_logs: Vec::new(),
            staff_warnings: Vec::new(),
            payroll_runs: Vec::new(),
            onboarding_drafts: Vec::new(),
            trusted_devices: Vec::new(),
            role_policies: sample::role_policies(),
            task_templates: sample::task_templates(),
            tasks: Vec::new(),
            leaves: Vec::new(),
            approvals: Vec::new(),
            audit_logs: Vec::new(),
            qr_events: Vec::new(),
            realtime_events: Vec::new(),
            notifications: Vec::new(),
            stock_alerts: Vec::new(),
            comms: sample::comms(),
            message_templates: sample::message_templates(),
            outbox: Vec::new(),
            languages: sample::languages(),
            print_queue: PrintQueue::new(),
            backups: Vec::new(),

            next_id: 1,
            pin_seed: 482_915,
            toasts: Vec::new(),
        };
        s.staff_qr_input = s.live_attendance_qr();
        s
    }

    pub fn active_outlet(&self) -> Option<&Outlet> {
        if self.selected_outlet_id == "all" {
            self.outlets.first()
        } else {
            self.outlets.iter().find(|o| o.id == self.selected_outlet_id).or_else(|| self.outlets.first())
        }
    }

    pub fn active_outlet_is_open_ist(&self) -> (bool, String) {
        let (mins, clock) = ist_clock_now(Utc::now());
        let open = self
            .active_outlet()
            .map(|o| is_outlet_open_ist(&o.open_hhmm, &o.close_hhmm, mins))
            .unwrap_or(false);
        (open, clock)
    }

    pub fn can_manage_multiple_outlets(&self) -> bool {
        self.active_role.can_handle_multiple_outlets()
    }

    pub fn outlet_matches(&self, outlet_id: &str) -> bool {
        (self.can_manage_multiple_outlets() && self.selected_outlet_id == "all")
            || self.selected_outlet_id == outlet_id
    }

    pub fn live_attendance_qr(&self) -> String {
        let unix = Utc::now().timestamp().max(0) as u64;
        if let Some(o) = self.active_outlet() {
            issue_attendance_qr(&o.id, &o.qr_secret, unix, 60)
        } else {
            "ATT|NONE".into()
        }
    }

    pub fn log_event(&mut self, action: &str, target: &str, detail: impl Into<String>) {
        self.next_id += 1;
        let id = self.next_id;
        let detail_s = detail.into();
        let now = chrono::Local::now().format("%H:%M").to_string();
        let oid = if self.selected_outlet_id == "all" {
            "all".to_owned()
        } else {
            self.selected_outlet_id.clone()
        };
        self.audit_logs.insert(
            0,
            AuditLogEntry {
                id,
                outlet_id: oid.clone(),
                actor: self.user_name.clone(),
                role: self.active_role.short_badge().to_owned(),
                action: action.to_owned(),
                target: target.to_owned(),
                detail: detail_s.clone(),
                time: now.clone(),
            },
        );
        if self.audit_logs.len() > 250 {
            self.audit_logs.truncate(250);
        }
        let seq = self.realtime_events.first().map(|e| e.seq + 1).unwrap_or(1);
        self.realtime_events.insert(
            0,
            RealtimeEvent {
                seq,
                outlet_id: oid,
                topic: action.to_ascii_lowercase(),
                payload: format!("{target}: {detail_s}"),
                time: now,
            },
        );
        if self.realtime_events.len() > 100 {
            self.realtime_events.truncate(100);
        }
    }

    pub fn push_toast(&mut self, kind: ToastKind, msg: impl Into<String>) {
        self.next_id += 1;
        let id = self.next_id;
        self.toasts.push(Toast { id, kind, message: msg.into(), ttl_secs: 3.6 });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub fn tick_toasts(&mut self, dt: f32) {
        for t in &mut self.toasts {
            t.ttl_secs -= dt;
        }
        self.toasts.retain(|t| t.ttl_secs > 0.0);
    }

    pub fn switch_role(&mut self, role: Role) {
        self.active_role = role;
        self.user_name = match role {
            Role::Founder => "Alex Morgan".into(),
            Role::Owner => "Priya Kapoor".into(),
            Role::Admin => "Jordan Lee".into(),
            Role::Accountant => "Neha Rao".into(),
            Role::Auditor => "David Kim".into(),
            Role::Manager => "Samira Shah".into(),
            Role::Biller => "Sora Tanaka".into(),
            Role::OrderTaker => "Chris Diaz".into(),
            Role::Chef => "Marcus Bell".into(),
            Role::Employee => "Maya Lin".into(),
        };
        if !role.can_handle_multiple_outlets() {
            let locked = if self.outlets.iter().any(|o| o.id == self.assigned_outlet_id) {
                self.assigned_outlet_id.clone()
            } else {
                self.outlets.first().map(|o| o.id.clone()).unwrap_or_default()
            };
            self.selected_outlet_id = locked;
        }
        if !self.active_section.visible_for(role, &self.settings) {
            self.active_section = NavSection::ALL
                .into_iter()
                .find(|sec| sec.visible_for(role, &self.settings))
                .unwrap_or(NavSection::StaffPortal);
        }
        self.push_toast(ToastKind::Info, format!("Workspace switched to {}", role.label()));
    }

    pub fn apply_app_profile(&mut self, profile: crate::app_suite::AppProfile) {
        self.app_profile = profile;
        self.active_role = profile.default_role();
        self.lock_error = None;
        match profile {
            crate::app_suite::AppProfile::FullSuite => {}
            crate::app_suite::AppProfile::FounderAdminMobile => {
                self.active_section = NavSection::Dashboard;
            }
            crate::app_suite::AppProfile::StaffDashboardMobile => {
                self.active_section = NavSection::StaffPortal;
            }
            crate::app_suite::AppProfile::AttendanceMobile => {
                self.active_section = NavSection::StaffPortal;
            }
            crate::app_suite::AppProfile::ManagementDesktop => {
                self.authenticated = false;
                self.auth_tab = AuthTab::StaffLogin;
                self.active_section = NavSection::Dashboard;
            }
            crate::app_suite::AppProfile::EmployeeDesktop => {
                self.authenticated = false;
                self.auth_tab = AuthTab::StaffLogin;
                self.active_role = Role::Accountant;
                self.active_section = NavSection::Finance;
            }
            crate::app_suite::AppProfile::KitchenApp => {
                self.kitchen_url_verified = false;
                self.kitchen_url_error = None;
                self.active_section = NavSection::KitchenKds;
            }
        }
        // Seed one encrypted face template on server + local device for Attendance/HR demo.
        let key = "dev-face-master-key-0123456789abcdef-bhojantra";
        let tpl = crate::face_vault::FaceTemplate::from_seed("EMP-104");
        let now = Utc::now().timestamp().max(0) as u64;
        if let Ok(env) = crate::face_vault::encrypt_face_template(
            key,
            "k1",
            "EMP-104",
            "device-primary",
            1,
            now,
            &tpl,
        ) {
            self.face_server_store.insert("EMP-104".to_owned(), env.clone());
            self.face_local_vault.put_with_meta(
                env,
                crate::face_vault::FaceEnrollmentMeta {
                    emp_code: "EMP-104".to_owned(),
                    full_name: "Demo Staff (EMP-104)".to_owned(),
                    email: "emp104@campuswalicoffee.in".to_owned(),
                    mobile: "+91 90000 00104".to_owned(),
                    role: "Barista".to_owned(),
                    outlet_id: "out-main".to_owned(),
                    shift: "Morning".to_owned(),
                    source: "Demo Seed".to_owned(),
                    samples: 1,
                    quality_x1000: 1000,
                    liveness_x1000: 1000,
                    enrolled_unix: now,
                },
            );
            self.face_status_label = "Synced (Server + Device · Rev 1 · Demo Seed)".into();
            self.face_last_source = "Demo Seed".into();
        }
    }

    pub fn submit_kitchen_url(&mut self) {
        match crate::app_suite::validate_kitchen_url_against_hashes(
            &self.kitchen_url_input,
            &self.kitchen_allowed_hashes,
        ) {
            Ok(tok) => {
                self.settings.kds_url_token = tok;
                self.kitchen_url_verified = true;
                self.kitchen_url_error = None;
                self.kds_unlocked = true;
                self.authenticated = true;
                self.active_section = NavSection::KitchenKds;
                self.log_event("KDS_URL_GATE_OK", "Kitchen", "URL verified");
            }
            Err(err) => {
                self.kitchen_url_verified = false;
                self.kitchen_url_error = Some(err.to_owned());
            }
        }
    }

    /// Loads persisted encrypted face vault envelopes from app private storage.
    pub fn load_face_vault_from(&mut self, path: std::path::PathBuf) {
        if let Ok(loaded) = crate::face_vault::LocalFaceVault::load(&path) {
            if !loaded.envelopes.is_empty() {
                for (k, v) in &loaded.envelopes {
                    self.face_server_store.insert(k.clone(), v.clone());
                }
                let count = loaded.envelopes.len();
                self.face_local_vault = loaded;
                self.face_status_label = format!("Loaded {count} encrypted face template(s) from device vault");
            }
        }
        self.face_vault_path = Some(path);
    }

    fn persist_face_vault(&self) {
        if let Some(ref p) = self.face_vault_path {
            let _ = self.face_local_vault.save_atomic(p);
        }
    }

    /// Staff attendance capture, face enrollment & HR attendance management are
    /// restricted strictly to Founder, Owner, Admin, and Manager (HR role).
    pub fn can_capture_attendance(&self) -> bool {
        matches!(
            self.active_role,
            Role::Founder | Role::Owner | Role::Admin | Role::Manager
        )
    }

    /// Builds & validates the staff enrollment profile from the current form inputs.
    pub fn prepare_face_enroll_draft(&mut self) -> Result<crate::face_vault::FaceEnrollmentMeta, &'static str> {
        if !self.can_capture_attendance() {
            return Err("Only Founder, Owner, Admin, or Manager (HR) can capture or enroll staff attendance");
        }
        let emp_code = self.face_emp_input.trim().to_ascii_uppercase();
        let outlet_id = if self.selected_outlet_id == "all" {
            self.outlets
                .first()
                .map(|o| o.id.clone())
                .unwrap_or_else(|| "out-main".to_owned())
        } else {
            self.selected_outlet_id.clone()
        };
        let meta = crate::face_vault::FaceEnrollmentMeta {
            emp_code,
            full_name: self.face_name_input.trim().to_owned(),
            email: self.face_email_input.trim().to_owned(),
            mobile: self.face_mobile_input.trim().to_owned(),
            role: if self.face_role_input.trim().is_empty() {
                "Barista".to_owned()
            } else {
                self.face_role_input.trim().to_owned()
            },
            outlet_id,
            shift: if self.face_shift_input.trim().is_empty() {
                "Morning".to_owned()
            } else {
                self.face_shift_input.trim().to_owned()
            },
            source: "On-Device Camera".to_owned(),
            samples: 0,
            quality_x1000: 0,
            liveness_x1000: 0,
            enrolled_unix: 0,
        };
        crate::face_vault::validate_enrollment_profile(&meta)?;
        if !self.face_consent {
            return Err("Tick biometric consent checkbox before enrolling");
        }
        self.face_emp_input = meta.emp_code.clone();
        self.face_enroll_draft = Some(meta.clone());
        Ok(meta)
    }

    /// Loads an existing enrolled staff member's profile back into the form inputs.
    pub fn load_face_profile_into_form(&mut self, emp_code: &str) {
        let code = emp_code.trim().to_ascii_uppercase();
        self.face_emp_input = code.clone();
        if let Some(m) = self.face_local_vault.get_meta(&code).cloned() {
            if !m.full_name.is_empty() {
                self.face_name_input = m.full_name;
            }
            if !m.email.is_empty() {
                self.face_email_input = m.email;
            }
            if !m.mobile.is_empty() {
                self.face_mobile_input = m.mobile;
            }
            if !m.role.is_empty() {
                self.face_role_input = m.role;
            }
            if !m.shift.is_empty() {
                self.face_shift_input = m.shift;
            }
        }
    }

    /// Restores default face recognition settings (`front`, liveness on, level 0, 0.70/0.76, 30°).
    pub fn restore_default_face_settings(&mut self) {
        self.face_cfg = crate::face_vault::FaceRecognitionConfig {
            identify_threshold_x1000: crate::face_vault::LIVE_CAMERA_MATCH_THRESHOLD_X1000,
            ..crate::face_vault::FaceRecognitionConfig::default()
        };
        self.push_toast(ToastKind::Info, "Face recognition settings restored to defaults");
    }

    /// Clears all enrolled encrypted face templates locally and in server store (DPDP erase).
    pub fn clear_all_face_templates(&mut self) {
        if !self.can_capture_attendance() {
            self.push_toast(ToastKind::Error, "Only Founder, Owner, Admin, or Manager (HR) can manage attendance face data.");
            return;
        }
        self.face_server_store.clear();
        self.face_local_vault.clear_device();
        self.face_last_auth = None;
        self.face_last_similarity_x1000 = None;
        self.face_status_label = "All enrolled face templates cleared (DPDP wipe)".into();
        self.persist_face_vault();
        self.log_event("FACE_VAULT_CLEARED", "All", "DPDP full clear");
        self.push_toast(ToastKind::Warning, "Cleared all enrolled face templates");
    }

    /// Processes a real live camera capture returned by Android JNI (or external SDK).
    /// Supports 3 modes: `"enroll"`, `"identify"` (1:N search), and `"verify"` (1:1).
    pub fn apply_live_face_capture(&mut self, ev: crate::face_vault::FaceCaptureEvent) {
        if !self.can_capture_attendance() {
            self.face_status_label = "Restricted: only Admin / Manager (HR) / Founder can capture attendance".into();
            self.push_toast(ToastKind::Error, "Only Founder, Owner, Admin, or Manager (HR) can capture attendance.");
            return;
        }
        if let Some(err) = ev.error {
            self.face_status_label = format!("Camera capture cancelled/failed: {err}");
            self.push_toast(ToastKind::Warning, err);
            return;
        }
        let mode = if ev.mode.trim().is_empty() {
            if ev.is_verify { "verify" } else { "enroll" }
        } else {
            ev.mode.trim()
        };
        self.face_last_liveness_x1000 = Some(ev.liveness_x1000);
        self.face_last_quality_x1000 = Some(ev.quality_x1000);
        self.face_last_samples = ev.samples;
        self.face_last_source = ev.source.clone();

        let tpl = match crate::face_vault::validate_face_capture_with_cfg(
            &ev.dims,
            ev.liveness_x1000,
            ev.quality_x1000,
            ev.yaw_deg,
            ev.roll_deg,
            ev.pitch_deg,
            self.face_cfg.check_liveness,
            self.face_cfg.liveness_threshold_x1000,
            self.face_cfg.max_pose_deg,
        ) {
            Ok(t) => t,
            Err(code) => {
                self.face_last_auth = None;
                self.face_status_label = format!(
                    "Rejected ({code}) · Live {}/1000 · Qual {}/1000 · Y{:.0}/R{:.0}/P{:.0}",
                    ev.liveness_x1000, ev.quality_x1000, ev.yaw_deg, ev.roll_deg, ev.pitch_deg
                );
                self.push_toast(ToastKind::Error, format!("Face check failed: {code}"));
                return;
            }
        };

        let key = "dev-face-master-key-0123456789abcdef-bhojantra";
        let now = Utc::now().timestamp().max(0) as u64;

        if mode.eq_ignore_ascii_case("enroll") {
            let draft = self.face_enroll_draft.take();
            let emp = draft
                .as_ref()
                .map(|d| d.emp_code.clone())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    let s = ev.emp_code.trim().to_ascii_uppercase();
                    if s.is_empty() { None } else { Some(s) }
                })
                .unwrap_or_else(|| self.face_emp_input.trim().to_ascii_uppercase());
            if emp.is_empty() {
                self.push_toast(ToastKind::Error, "Employee ID number is required for enrollment");
                return;
            }
            self.face_emp_input = emp.clone();
            let rev = self
                .face_server_store
                .get(&emp)
                .or_else(|| self.face_local_vault.get(&emp))
                .map(|e| e.revision + 1)
                .unwrap_or(1);
            match crate::face_vault::encrypt_face_template(
                key,
                "k1",
                &emp,
                &self.face_local_vault.device_id,
                rev,
                now,
                &tpl,
            ) {
                Ok(env) => {
                    let mut meta = draft.unwrap_or_else(|| crate::face_vault::FaceEnrollmentMeta {
                        emp_code: emp.clone(),
                        full_name: self.face_name_input.trim().to_owned(),
                        email: self.face_email_input.trim().to_owned(),
                        mobile: self.face_mobile_input.trim().to_owned(),
                        role: self.face_role_input.trim().to_owned(),
                        outlet_id: "out-main".to_owned(),
                        shift: self.face_shift_input.trim().to_owned(),
                        ..Default::default()
                    });
                    meta.emp_code = emp.clone();
                    meta.source = ev.source.clone();
                    meta.samples = ev.samples;
                    meta.quality_x1000 = ev.quality_x1000;
                    meta.liveness_x1000 = ev.liveness_x1000;
                    meta.enrolled_unix = now;
                    let display_name = if meta.full_name.is_empty() {
                        emp.clone()
                    } else {
                        meta.full_name.clone()
                    };
                    self.face_server_store.insert(emp.clone(), env.clone());
                    self.face_local_vault.put_with_meta(env, meta);
                    self.face_last_similarity_x1000 = None;
                    self.face_last_auth = None;
                    self.persist_face_vault();
                    self.face_status_label = format!(
                        "Enrolled {display_name} ({emp}) · Rev {rev} · {} samples · Q {} · L {} · zero photos saved",
                        ev.samples, ev.quality_x1000, ev.liveness_x1000
                    );
                    self.log_event(
                        "FACE_ENROLLED_LIVE",
                        &emp,
                        &format!("name={display_name},rev={rev},q={},l={}", ev.quality_x1000, ev.liveness_x1000),
                    );
                    self.push_toast(ToastKind::Success, format!("Enrolled {display_name} ({emp}) — encrypted!"));
                }
                Err(err) => {
                    self.face_status_label = format!("Encryption failed: {err}");
                    self.push_toast(ToastKind::Error, err);
                }
            }
            return;
        }

        // IDENTIFY (1:N) or VERIFY (1:1) + rotating 60s QR
        let qr = if self.staff_qr_input.trim().is_empty() {
            self.live_attendance_qr()
        } else {
            self.staff_qr_input.trim().to_owned()
        };
        let Some(out) = self
            .outlets
            .iter()
            .find(|o| self.selected_outlet_id == "all" || o.id == self.selected_outlet_id)
            .cloned()
        else {
            self.push_toast(ToastKind::Error, "No active outlet");
            return;
        };
        if !crate::security::verify_attendance_qr(&qr, &out.id, &out.qr_secret, now, 60) {
            self.staff_checked_in = false;
            self.face_last_auth = None;
            self.face_status_label = "Check-in blocked: INVALID_OR_EXPIRED_ATTENDANCE_QR".into();
            self.push_toast(ToastKind::Error, "Invalid or expired attendance QR");
            return;
        }

        let threshold = self.face_cfg.identify_threshold_x1000;
        let (matched_emp, sim, sync_note) = if mode.eq_ignore_ascii_case("identify") {
            let mut merged = self.face_server_store.clone();
            for (k, v) in &self.face_local_vault.envelopes {
                merged.entry(k.clone()).or_insert_with(|| v.clone());
            }
            match crate::face_vault::identify_best_match(key, &tpl, threshold, &merged) {
                Ok((env, best_sim)) => {
                    let origin_label = if self.face_local_vault.get(&env.emp_code).is_some() {
                        "local encrypted vault"
                    } else {
                        self.face_local_vault.put(env.clone());
                        "auto-synced from server"
                    };
                    (env.emp_code, best_sim, origin_label)
                }
                Err(code) => {
                    self.staff_checked_in = false;
                    self.face_last_auth = None;
                    self.staff_status_reject(code, ev.liveness_x1000);
                    return;
                }
            }
        } else {
            let emp = if ev.emp_code.trim().is_empty() {
                self.face_emp_input.trim().to_ascii_uppercase()
            } else {
                ev.emp_code.trim().to_ascii_uppercase()
            };
            if emp.is_empty() {
                self.push_toast(ToastKind::Error, "Employee ID number is required for 1:1 verify");
                return;
            }
            let (env, origin) = match crate::face_vault::sync_face_for_device(
                key,
                &emp,
                &mut self.face_local_vault,
                &self.face_server_store,
            ) {
                Ok(v) => v,
                Err(e) => {
                    self.staff_checked_in = false;
                    self.face_last_auth = None;
                    self.face_status_label = format!("Not enrolled or sync failed: {e}");
                    self.push_toast(ToastKind::Error, e);
                    return;
                }
            };
            let stored = match crate::face_vault::decrypt_face_template(key, &env) {
                Ok(s) => s,
                Err(e) => {
                    self.staff_checked_in = false;
                    self.face_last_auth = None;
                    self.face_status_label = format!("Decrypt failed: {e}");
                    self.push_toast(ToastKind::Error, e);
                    return;
                }
            };
            let s = stored.cosine_similarity_x1000(&tpl);
            self.face_last_similarity_x1000 = Some(s);
            if s < threshold {
                self.staff_checked_in = false;
                self.face_last_auth = None;
                self.staff_check_in_label = format!("Face mismatch: {s}/1000 (need >= {threshold})");
                self.face_status_label = format!(
                    "REJECTED {emp} · match {s}/1000 < {threshold} · liveness {}/1000",
                    ev.liveness_x1000
                );
                self.log_event("FACE_VERIFY_REJECT", &emp, &format!("sim={s},thr={threshold}"));
                self.push_toast(ToastKind::Error, format!("Face mismatch ({s}/1000)"));
                return;
            }
            let note = match origin {
                crate::face_vault::FaceSyncOrigin::AutoDownloadedFromServer => "auto-synced from server",
                crate::face_vault::FaceSyncOrigin::LocalDeviceCache => "local encrypted vault",
            };
            (emp, s, note)
        };

        let ev_dims_len = ev.dims.len();
        let ev_inf_ms = ev.inference_ms;
        let meta = self.face_local_vault.get_meta(&matched_emp).cloned().unwrap_or_default();
        let display_name = if meta.full_name.is_empty() {
            matched_emp.clone()
        } else {
            meta.full_name.clone()
        };
        let resolved_outlet = if meta.outlet_id.is_empty() {
            out.id.clone()
        } else {
            meta.outlet_id.clone()
        };
        let resolved_shift = if meta.shift.is_empty() {
            "Morning".to_owned()
        } else {
            meta.shift.clone()
        };
        let ist_day_bucket = (now + 19_800) / 86_400; // IST (UTC+5:30) day index
        let engine_tag = if ev_dims_len == crate::face_vault::NEURAL_EMBEDDING_DIMS {
            "MobileFaceNet-192"
        } else {
            "Optical-64"
        };
        let newly_marked = self.face_local_vault.mark_attendance_once(
            crate::face_vault::AttendanceLogRecord {
                emp_code: matched_emp.clone(),
                full_name: display_name.clone(),
                email: meta.email.clone(),
                mobile: meta.mobile.clone(),
                role: meta.role.clone(),
                shift: resolved_shift.clone(),
                outlet_id: resolved_outlet.clone(),
                day_bucket: ist_day_bucket,
                timestamp_unix: now,
                similarity_x1000: sim,
                liveness_x1000: ev.liveness_x1000,
                inference_ms: ev_inf_ms,
                mode: mode.to_owned(),
                engine: engine_tag.to_owned(),
            },
        );
        self.face_emp_input = matched_emp.clone();
        self.face_last_similarity_x1000 = Some(sim);
        self.face_last_auth = Some(crate::face_vault::FaceAuthResult {
            mode: mode.to_owned(),
            emp_code: matched_emp.clone(),
            full_name: display_name.clone(),
            email: meta.email,
            mobile: meta.mobile,
            role: meta.role,
            outlet_id: resolved_outlet,
            shift: resolved_shift.clone(),
            similarity_x1000: sim,
            liveness_x1000: ev.liveness_x1000,
            quality_x1000: ev.quality_x1000,
            yaw_deg: ev.yaw_deg,
            roll_deg: ev.roll_deg,
            pitch_deg: ev.pitch_deg,
            inference_ms: ev_inf_ms,
            dims: ev_dims_len,
            duplicate_skipped: !newly_marked,
            qr_verified: true,
            sync_origin: sync_note.to_owned(),
            verified_unix: now,
        });
        self.staff_checked_in = true;
        let dup_note = if newly_marked { "marked" } else { "already marked today" };
        self.staff_check_in_label = format!(
            "{display_name} ({matched_emp}) · {sim}/1000 · {engine_tag} {ev_inf_ms}ms · {dup_note}"
        );
        self.face_status_label = self.staff_check_in_label.clone();
        self.persist_face_vault();
        self.log_event(
            if mode.eq_ignore_ascii_case("identify") { "FACE_IDENTIFY_OK" } else { "FACE_VERIFY_OK" },
            &matched_emp,
            &format!("sim={sim},l={},ms={ev_inf_ms},eng={engine_tag}", ev.liveness_x1000),
        );
        self.push_toast(
            if newly_marked { ToastKind::Success } else { ToastKind::Info },
            if newly_marked {
                format!("Marked {display_name} ({matched_emp}) · {sim}/1000 in {ev_inf_ms}ms")
            } else {
                format!("{display_name} already marked for {resolved_shift} shift today")
            },
        );
    }

    fn staff_status_reject(&mut self, code: &str, liveness: i64) {
        self.face_status_label = format!("1:N Identify failed ({code}) · liveness {liveness}/1000");
        self.log_event("FACE_IDENTIFY_REJECT", "Unknown", code);
        self.push_toast(ToastKind::Error, format!("Face not recognized: {code}"));
    }

    /// DPDP revocation: deletes enrolled encrypted template from both local device & server store.
    pub fn revoke_face_template_for_emp(&mut self, emp_code: &str) {
        if !self.can_capture_attendance() {
            self.push_toast(ToastKind::Error, "Only Founder, Owner, Admin, or Manager (HR) can manage attendance face data.");
            return;
        }
        let emp = emp_code.trim().to_ascii_uppercase();
        if emp.is_empty() {
            return;
        }
        let removed_srv = self.face_server_store.remove(&emp).is_some();
        let removed_loc = self.face_local_vault.remove(&emp);
        self.face_revoke_confirm = false;
        self.face_last_similarity_x1000 = None;
        self.persist_face_vault();
        if removed_srv || removed_loc {
            self.face_status_label = format!("Deleted encrypted face template for {emp} (DPDP revoke)");
            self.log_event("FACE_REVOKED", &emp, "DPDP erase");
            self.push_toast(ToastKind::Warning, format!("Deleted face data for {emp}"));
        } else {
            self.push_toast(ToastKind::Info, format!("No enrolled face found for {emp}"));
        }
    }

    pub fn enrol_face_template_for_emp(&mut self) {
        let key = "dev-face-master-key-0123456789abcdef-bhojantra";
        let emp = self.face_emp_input.trim().to_ascii_uppercase();
        if emp.is_empty() {
            return;
        }
        let rev = self
            .face_server_store
            .get(&emp)
            .map(|e| e.revision + 1)
            .unwrap_or(1);
        let now = Utc::now().timestamp().max(0) as u64;
        let tpl = crate::face_vault::FaceTemplate::from_seed(&emp);
        if let Ok(env) = crate::face_vault::encrypt_face_template(
            key,
            "k1",
            &emp,
            &self.face_local_vault.device_id,
            rev,
            now,
            &tpl,
        ) {
            self.face_server_store.insert(emp.clone(), env.clone());
            self.face_local_vault.put_with_meta(
                env,
                crate::face_vault::FaceEnrollmentMeta {
                    emp_code: emp.clone(),
                    full_name: if self.face_name_input.trim().is_empty() {
                        format!("Demo Staff ({emp})")
                    } else {
                        self.face_name_input.trim().to_owned()
                    },
                    email: self.face_email_input.trim().to_owned(),
                    mobile: self.face_mobile_input.trim().to_owned(),
                    role: self.face_role_input.trim().to_owned(),
                    outlet_id: "out-main".to_owned(),
                    shift: self.face_shift_input.trim().to_owned(),
                    source: "Demo Seed".to_owned(),
                    samples: 1,
                    quality_x1000: 1000,
                    liveness_x1000: 1000,
                    enrolled_unix: now,
                },
            );
            self.face_last_source = "Demo Seed".into();
            self.persist_face_vault();
            self.face_status_label = format!("{emp} demo seed staged (Server + Device · Rev {rev})");
            self.push_toast(ToastKind::Info, format!("Staged demo vector for {emp} (not live camera)"));
        }
    }

    pub fn simulate_device_switch_and_sync(&mut self) {
        let key = "dev-face-master-key-0123456789abcdef-bhojantra";
        let emp = self.face_emp_input.trim().to_ascii_uppercase();
        self.face_local_vault = crate::face_vault::LocalFaceVault::new("device-replacement");
        match crate::face_vault::sync_face_for_device(
            key,
            &emp,
            &mut self.face_local_vault,
            &self.face_server_store,
        ) {
            Ok((env, _)) => {
                self.face_status_label = format!(
                    "New device auto-downloaded {emp} (Rev {} · no re-enrolment needed)",
                    env.revision
                );
                self.push_toast(ToastKind::Success, "Face data downloaded from server automatically");
            }
            Err(e) => {
                self.face_status_label = format!("Sync failed: {e}");
                self.push_toast(ToastKind::Error, e);
            }
        }
    }

    pub fn verify_face_qr_attendance(&mut self) {
        let key = "dev-face-master-key-0123456789abcdef-bhojantra";
        let emp = self.face_emp_input.trim().to_ascii_uppercase();
        let probe = crate::face_vault::FaceTemplate::from_seed(&emp);
        let qr = if self.staff_qr_input.trim().is_empty() {
            self.live_attendance_qr()
        } else {
            self.staff_qr_input.trim().to_owned()
        };
        let outlet = self
            .outlets
            .iter()
            .find(|o| self.selected_outlet_id == "all" || o.id == self.selected_outlet_id)
            .cloned();
        let Some(out) = outlet else {
            self.push_toast(ToastKind::Error, "No active outlet");
            return;
        };
        let now = Utc::now().timestamp().max(0) as u64;
        match crate::face_vault::verify_face_and_qr_attendance(
            key,
            &emp,
            &probe,
            &qr,
            &out.id,
            &out.qr_secret,
            now,
            &mut self.face_local_vault,
            &self.face_server_store,
        ) {
            Ok(res) => {
                self.staff_checked_in = true;
                let sync_note = if res.auto_synced_from_server {
                    "auto-synced from server"
                } else {
                    "local encrypted cache"
                };
                self.staff_check_in_label = format!(
                    "Face ({}/1000) + QR verified · {sync_note}",
                    res.similarity_x1000
                );
                self.face_status_label = self.staff_check_in_label.clone();
                self.push_toast(ToastKind::Success, "Attendance marked with Face ID + QR");
            }
            Err(e) => {
                self.staff_check_in_label = format!("Check-in blocked: {e}");
                self.push_toast(ToastKind::Error, e);
            }
        }
    }

    pub fn toggle_theme(&mut self) {
        self.theme = match self.theme {
            ThemeMode::Dark => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
        };
    }

    pub fn sign_in_demo(&mut self) {
        if self.auth_tab == AuthTab::TwoFactor {
            let now = Utc::now().timestamp().max(0) as u64;
            let master_ok = crate::security::is_master_login_code(&self.totp_code);
            let ok = master_ok
                || crate::security::verify_totp_any(&self.settings.totp_secret, &self.totp_code, now)
                || (self.settings.demo_mode && self.totp_code.trim().len() == 6 && self.totp_code.bytes().all(|b| b.is_ascii_digit()));
            if !ok {
                self.lock_error = Some("Invalid 6-digit TOTP authenticator code.".into());
                return;
            }
            self.totp_code.clear();
            self.lock_error = None;
            self.authenticated = true;
            if master_ok {
                self.active_role = Role::Founder;
                self.log_event("AUTH_MASTER_CODE", &self.user_name.clone(), "Master login code verified");
                self.push_toast(ToastKind::Success, "Signed in with master login code");
            } else {
                self.log_event("AUTH_2FA_OK", &self.user_name.clone(), "TOTP verified");
                self.push_toast(ToastKind::Success, "2FA verified");
            }
            return;
        }
        if self.auth_tab == AuthTab::InviteSignup {
            if self.invite_code.trim().len() < 4 || self.invite_name.trim().len() < 2 {
                self.lock_error = Some("Enter invite code and full name.".into());
                return;
            }
            let summary = format!("Invite signup {} ({})", self.invite_name.trim(), self.invite_code.trim());
            self.queue_approval(ApprovalKind::StaffInvite, "INVITE", &summary);
            self.invite_code.clear();
            self.invite_name.clear();
            self.lock_error = None;
            self.push_toast(ToastKind::Success, "Signup request queued for Founder/Admin approval");
            return;
        }
        if self.auth_tab == AuthTab::EmployeePin {
            if crate::security::is_master_login_code(&self.login_pin_code) {
                self.login_pin_code.clear();
                self.active_role = Role::Founder;
                self.lock_error = None;
                self.authenticated = true;
                self.log_event("AUTH_MASTER_CODE", &self.user_name.clone(), "Master login code (Founder)");
                self.push_toast(ToastKind::Success, "Signed in as Founder (Master Code)");
                return;
            }
            if self.login_pin_code.trim().len() != 6 || !self.login_pin_code.bytes().all(|b| b.is_ascii_digit()) {
                self.lock_error = Some("Employee PIN must be 6 digits.".into());
                return;
            }
            if let Some(msg) = self.app_profile.role_rejection_message(Role::Employee) {
                self.lock_error = Some(msg.into());
                return;
            }
            self.login_pin_code.clear();
            self.active_role = Role::Employee;
            self.active_section = NavSection::StaffPortal;
        } else {
            if crate::security::is_master_key(&self.login_password) {
                self.login_password.clear();
                self.active_role = Role::Founder;
                self.lock_error = None;
                self.authenticated = true;
                self.log_event("AUTH_MASTER_KEY", &self.user_name.clone(), "Master key (Founder)");
                self.push_toast(ToastKind::Success, "Signed in as Founder (Master Key)");
                return;
            }
            if let Some(msg) = self.app_profile.role_rejection_message(self.active_role) {
                self.lock_error = Some(msg.into());
                return;
            }
            if self.active_role.requires_2fa() && self.settings.totp_enabled {
                self.auth_tab = AuthTab::TwoFactor;
                self.lock_error = None;
                return;
            }
        }
        self.lock_error = None;
        self.authenticated = true;
        self.log_event("AUTH_LOGIN", &self.user_name.clone(), self.active_role.label());
        self.push_toast(ToastKind::Success, format!("Signed in as {}", self.active_role.label()));
    }

    pub fn unlock_screen(&mut self) {
        let code = self.lock_pin_input.trim();
        if crate::security::is_master_login_code(code) {
            self.lock_pin_input.clear();
            self.lock_failed_attempts = 0;
            self.lock_error = None;
            self.screen_locked = false;
            self.push_toast(ToastKind::Success, "Session unlocked (Master Code)");
            return;
        }
        if self.lock_failed_attempts >= 5 {
            self.lock_error = Some("Locked after 5 failed attempts. Wait or contact Admin.".into());
            return;
        }
        if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) {
            self.lock_pin_input.clear();
            self.lock_failed_attempts = 0;
            self.lock_error = None;
            self.screen_locked = false;
            self.push_toast(ToastKind::Success, "Session unlocked");
        } else {
            self.lock_failed_attempts += 1;
            self.lock_error = Some(format!("Invalid 6-digit code ({}/5 attempts).", self.lock_failed_attempts));
        }
    }

    pub fn unlock_kds(&mut self) {
        if crate::security::is_master_login_code(&self.kds_pin_input)
            || self.kds_pin_input.trim() == self.settings.kds_pin
        {
            self.kds_unlocked = true;
            self.kds_pin_input.clear();
            self.push_toast(ToastKind::Success, "KDS station unlocked");
        } else {
            self.push_toast(ToastKind::Error, "Incorrect KDS station PIN");
        }
    }

    pub fn regenerate_kds_token(&mut self) {
        let p = self.next_pin();
        self.settings.kds_url_token = format!("kds-live-{p}");
        self.log_event("KDS_URL_ROTATE", "KDS", format!("New station token {}", self.settings.kds_url_token));
        self.push_toast(ToastKind::Info, "KDS station URL token rotated (old links revoked)");
    }

    pub fn revoke_device(&mut self, device_id: &str) {
        if let Some(d) = self.trusted_devices.iter_mut().find(|d| d.id == device_id) {
            d.revoked = true;
            let name = d.name.clone();
            self.log_event("DEVICE_REVOKE", &name, "Session revoked");
            self.push_toast(ToastKind::Warning, format!("Revoked trusted device {name}"));
        }
    }

    pub fn gst_breakup(&self, payable: f64) -> GstBreakupPaise {
        let paise = (payable * 100.0).round() as i64;
        if !self.settings.tax_enabled || self.settings.default_tax.rate <= 0.0 {
            return compute_gst_paise(paise, 0, false);
        }
        let rate_bps = (self.settings.default_tax.rate * 100.0).round() as i64;
        compute_gst_paise(paise, rate_bps, self.settings.default_tax.is_included)
    }

    pub fn set_gst_enabled(&mut self, enabled: bool) {
        self.settings.tax_enabled = enabled;
        self.settings.capabilities.gst_cgst_sgst_enabled = enabled && self.settings.gst_cgst_sgst_split;
        if self.selected_outlet_id != "all" {
            self.outlet_capabilities
                .insert(self.selected_outlet_id.clone(), self.settings.capabilities.clone());
        }
    }

    pub fn apply_gst_rate_rule(&mut self, rate_pct: f64, is_included: bool, split_cgst_sgst: bool) {
        let clamped = rate_pct.clamp(0.0, 50.0);
        let rounded = (clamped * 100.0).round() / 100.0;
        let fmt_rate = if (rounded.fract()).abs() < 0.001 {
            format!("{rounded:.0}")
        } else {
            format!("{rounded:.2}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        };
        self.settings.default_tax.rate = rounded;
        self.settings.default_tax.is_vat = true;
        self.settings.default_tax.is_fixed = false;
        self.settings.default_tax.is_included = is_included;
        self.settings.default_tax.title = if rounded <= 0.0 {
            "GST 0% (Exempt)".to_owned()
        } else if is_included {
            format!("GST {fmt_rate}% (Incl)")
        } else {
            format!("GST {fmt_rate}%")
        };
        self.settings.gst_cgst_sgst_split = split_cgst_sgst;
        self.settings.tax_enabled = rounded > 0.0;
        self.settings.capabilities.gst_cgst_sgst_enabled = rounded > 0.0 && split_cgst_sgst;
        if self.selected_outlet_id != "all" {
            self.outlet_capabilities
                .insert(self.selected_outlet_id.clone(), self.settings.capabilities.clone());
        }
    }

    pub fn cart_totals(&self) -> OrderTotals {
        let manual_disc = self.cart_discount_input.trim().parse::<f64>().unwrap_or(0.0);
        let coupon_pct = self
            .coupons
            .iter()
            .find(|c| c.active && c.code.eq_ignore_ascii_case(self.cart_coupon_input.trim()))
            .map(|c| c.pct_off)
            .unwrap_or(0.0);
        let discount_rate = if coupon_pct > 0.0 { coupon_pct } else { manual_disc };
        let discount_is_pct = if coupon_pct > 0.0 { true } else { self.cart_discount_percent };
        let tip = if self.settings.tips_enabled {
            self.cart_tip_input.trim().parse::<f64>().unwrap_or(0.0)
        } else {
            0.0
        };
        let tax = if self.settings.tax_enabled {
            &self.settings.default_tax
        } else {
            &TaxRule { id: 0, title: "No tax".into(), rate: 0.0, is_vat: false, is_fixed: false, is_included: false }
        };
        let mut t = order_totals(
            &self.cart,
            self.settings.item_based_tax && self.settings.tax_enabled,
            tax,
            discount_rate,
            discount_is_pct,
            tip,
        );
        if self.order_type == OrderType::Delivery {
            let fee = self.cart_delivery_fee.trim().parse::<f64>().unwrap_or(0.0).max(0.0);
            t.payable = round2(t.payable + fee);
            t.total_with_tip = round2(t.total_with_tip + fee);
        }
        t
    }

    pub fn add_to_cart(&mut self, product: &Product, variant: Option<&ProductVariant>) {
        if !product.available || product.in_stock <= 0 {
            self.push_toast(ToastKind::Warning, format!("{} is out of stock", product.name));
            return;
        }
        let (price, cost, sku, vname) = match variant {
            Some(v) => (v.price, v.cost, v.sku.clone(), Some(v.name.clone())),
            None => (product.price, product.cost, product.sku.clone(), None),
        };
        let display_name = match &vname {
            Some(vn) => format!("{} ({vn})", product.name),
            None => product.name.clone(),
        };
        if let Some(existing) = self.cart.iter_mut().find(|l| l.product_id == product.id && l.variant_name == vname && !l.is_ready) {
            existing.qty += 1;
            recalc_line(existing, self.settings.item_based_tax);
            return;
        }
        self.next_id += 1;
        let mut line = CartLine {
            line_id: self.next_id,
            product_id: product.id,
            variant_name: vname,
            name: display_name,
            sku,
            unit_price: price,
            unit_cost: cost,
            qty: 1,
            modifiers: product.modifiers.clone(),
            note: String::new(),
            is_ready: false,
            is_bar_type: product.is_bar_type,
            tax_rule: product.tax_rule.clone(),
            sub_total: 0.0,
            sub_total_before_tax: 0.0,
            tax_amount: 0.0,
        };
        recalc_line(&mut line, self.settings.item_based_tax);
        self.cart.push(line);
    }

    pub fn update_cart_qty(&mut self, line_id: u64, delta: i32) {
        let item_based = self.settings.item_based_tax;
        if let Some(idx) = self.cart.iter().position(|l| l.line_id == line_id) {
            let new_qty = self.cart[idx].qty + delta;
            if new_qty <= 0 {
                self.cart.remove(idx);
            } else {
                self.cart[idx].qty = new_qty;
                recalc_line(&mut self.cart[idx], item_based);
            }
        }
    }

    pub fn toggle_cart_modifier(&mut self, line_id: u64, mod_id: i64) {
        let item_based = self.settings.item_based_tax;
        if let Some(line) = self.cart.iter_mut().find(|l| l.line_id == line_id) {
            if let Some(m) = line.modifiers.iter_mut().find(|m| m.id == mod_id) {
                m.checked = !m.checked;
            }
            recalc_line(line, item_based);
        }
    }

    pub fn clear_cart(&mut self) {
        self.cart.clear();
        self.cart_note.clear();
        self.cart_customer_name.clear();
        self.cart_customer_country_code = crate::bill_template::DEFAULT_BILL_COUNTRY_CODE.into();
        self.cart_customer_phone.clear();
        self.last_recalled_phone.clear();
        self.cart_delivery_addr.clear();
        self.cart_discount_input = "0".into();
        self.cart_coupon_input.clear();
        self.cart_tip_input = "0".into();
        self.show_split_bill = false;
        self.split_primary_amount.clear();
    }

    /// Saves/upserts an order's customer details into in-memory recall list and `customers_memory.xlsx`.
    pub fn record_customer_memory(&mut self, order: &OrderRecord) {
        let now_str = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        crate::customer_memory::upsert_from_order(&mut self.customer_memories, order, &now_str);
        #[cfg(not(test))]
        if let Err(err) = crate::customer_memory::save_default(&self.customer_memories) {
            self.push_toast(ToastKind::Warning, format!("Excel memory save failed: {err}"));
        }
    }

    /// Applies a saved customer memory record into the active POS bill form.
    pub fn apply_customer_memory(&mut self, mem: &crate::customer_memory::CustomerMemory) {
        self.cart_customer_country_code = mem.country_code.clone();
        let digits = mem.digits_only();
        let cc_digits: String = mem.country_code.chars().filter(char::is_ascii_digit).collect();
        self.cart_customer_phone = digits
            .strip_prefix(&cc_digits)
            .filter(|rest| !rest.is_empty())
            .unwrap_or(&digits)
            .to_owned();
        if !mem.name.trim().is_empty() {
            self.cart_customer_name = mem.name.clone();
        }
        if !mem.address.trim().is_empty() {
            self.cart_delivery_addr = mem.address.clone();
        }
        if !mem.notes.trim().is_empty() && self.cart_note.trim().is_empty() {
            self.cart_note = mem.notes.clone();
        }
        self.last_recalled_phone = mem.mobile.clone();
    }

    /// Manually flushes the customer memory workbook (`customers_memory.xlsx`) and notifies the user.
    pub fn export_customer_memory_xlsx(&mut self) {
        match crate::customer_memory::save_default(&self.customer_memories) {
            Ok(path) => {
                self.push_toast(
                    ToastKind::Success,
                    format!("Saved {} customer(s) → {}", self.customer_memories.len(), path.display()),
                );
            }
            Err(e) => self.push_toast(ToastKind::Error, e),
        }
    }

    fn record_sale_bucket(&mut self, method: PaymentMethod, amount: f64) {
        match method {
            PaymentMethod::Cash => self.cashbook.cash_sales = round2(self.cashbook.cash_sales + amount),
            PaymentMethod::Card => self.cashbook.card_sales = round2(self.cashbook.card_sales + amount),
            PaymentMethod::Upi => self.cashbook.upi_sales = round2(self.cashbook.upi_sales + amount),
            PaymentMethod::Swiggy => self.cashbook.swiggy_sales = round2(self.cashbook.swiggy_sales + amount),
            PaymentMethod::Zomato => self.cashbook.zomato_sales = round2(self.cashbook.zomato_sales + amount),
            PaymentMethod::Wallet => self.cashbook.wallet_sales = round2(self.cashbook.wallet_sales + amount),
            PaymentMethod::Credit | PaymentMethod::Other => {}
        }
    }

    /// Validates & returns normalized E.164 mobile number (`+91` default) for the active cart.
    pub fn normalized_cart_phone(&self) -> Result<String, &'static str> {
        crate::bill_template::normalize_bill_mobile(
            &self.cart_customer_country_code,
            &self.cart_customer_phone,
        )
    }

    pub fn place_order(&mut self, paid_now: bool) {
        self.place_order_internal(paid_now, true);
    }

    /// Generates a bill immediately WITHOUT requiring customer name/mobile details.
    /// If a valid mobile number was entered, it is still saved to Excel memory and shared on WhatsApp.
    pub fn place_order_without_details(&mut self, paid_now: bool) {
        self.place_order_internal(paid_now, false);
    }

    fn place_order_internal(&mut self, paid_now: bool, require_phone: bool) {
        if self.cart.is_empty() {
            self.push_toast(ToastKind::Warning, "Cart is empty");
            return;
        }
        let customer_phone = if require_phone {
            match self.normalized_cart_phone() {
                Ok(p) => p,
                Err(_) => {
                    self.push_toast(
                        ToastKind::Error,
                        "Customer mobile number is required on every bill (+91 default, 10 digits)",
                    );
                    return;
                }
            }
        } else if self.cart_customer_phone.trim().is_empty() {
            String::new()
        } else {
            match self.normalized_cart_phone() {
                Ok(p) => p,
                Err(_) => {
                    self.push_toast(
                        ToastKind::Warning,
                        "Entered mobile is incomplete — generating bill without mobile",
                    );
                    String::new()
                }
            }
        };
        let totals = self.cart_totals();
        self.next_id += 1;
        let id = self.next_id as i64;
        let oid = self.active_outlet().map(|o| o.id.clone()).unwrap_or_else(|| "out-main".into());
        let table_label = if self.order_type == OrderType::Dining {
            self.cart_table_id.and_then(|tid| self.tables.iter().find(|t| t.id == tid).map(|t| t.title.clone()))
        } else {
            None
        };
        if self.order_type == OrderType::Dining {
            if let Some(tid) = self.cart_table_id {
                if let Some(tbl) = self.tables.iter_mut().find(|t| t.id == tid) {
                    tbl.is_booked = !paid_now;
                }
            }
        }
        let pickup = if self.order_type == OrderType::Pickup || self.order_type == OrderType::Takeaway {
            self.pickup_points.get(self.selected_pickup_idx).map(|p| p.name.clone())
        } else {
            None
        };
        let fee = if self.order_type == OrderType::Delivery {
            self.cart_delivery_fee.trim().parse::<f64>().unwrap_or(0.0).max(0.0)
        } else {
            0.0
        };
        let split_legs = if paid_now && self.show_split_bill {
            let p1 = self.split_primary_amount.trim().parse::<f64>().unwrap_or(totals.total_with_tip / 2.0).clamp(0.0, totals.total_with_tip);
            let p2 = round2((totals.total_with_tip - p1).max(0.0));
            vec![
                SplitPaymentLeg { method: self.checkout_method, amount: round2(p1), reference: format!("SPL-1-{id}"), refunded: 0.0 },
                SplitPaymentLeg { method: self.split_secondary_method, amount: p2, reference: format!("SPL-2-{id}"), refunded: 0.0 },
            ]
        } else if paid_now {
            vec![SplitPaymentLeg { method: self.checkout_method, amount: totals.total_with_tip, reference: format!("PAY-{id}"), refunded: 0.0 }]
        } else {
            vec![]
        };

        let tracking = format!("ORD-{id}");
        let kot_no = format!("K-{}", id % 100);
        let order = OrderRecord {
            id,
            uuid: crate::ledger_math::new_uuid_v7(),
            outlet_id: oid.clone(),
            tracking: tracking.clone(),
            kot_no: kot_no.clone(),
            order_type: self.order_type,
            table_id: if self.order_type == OrderType::Dining { self.cart_table_id } else { None },
            table_label,
            pickup_point: pickup,
            delivery_address: if self.order_type == OrderType::Delivery { Some(self.cart_delivery_addr.clone()) } else { None },
            delivery_rider: if self.order_type == OrderType::Delivery && !self.cart_delivery_rider.trim().is_empty() { Some(self.cart_delivery_rider.clone()) } else { None },
            delivery_fee: fee,
            coupon_code: (!self.cart_coupon_input.trim().is_empty()).then(|| self.cart_coupon_input.trim().to_uppercase()),
            customer_name: if self.cart_customer_name.trim().is_empty() { "Walk-in Guest".into() } else { self.cart_customer_name.trim().to_string() },
            customer_phone: customer_phone.clone(),
            chef_name: None,
            items: self.cart.clone(),
            discount_rate: self.cart_discount_input.trim().parse().unwrap_or(0.0),
            discount_is_percent: self.cart_discount_percent,
            tip_amount: totals.tip_amount,
            tax_rule: if self.settings.tax_enabled && self.settings.default_tax.rate > 0.0 {
                self.settings.default_tax.clone()
            } else {
                TaxRule { id: 0, title: "Non-GST".into(), rate: 0.0, is_vat: false, is_fixed: false, is_included: false }
            },
            total_amount: totals.total_with_tip,
            tax_amount: totals.tax_amount,
            refunded_amount: 0.0,
            note_for_chef: self.cart_note.clone(),
            stage: KdsStage::New,
            paid: paid_now,
            voided: false,
            payment_method: paid_now.then_some(self.checkout_method),
            split_payments: split_legs.clone(),
            razorpay_verified: paid_now && self.checkout_method == PaymentMethod::Upi && self.comms.razorpay_enabled,
            elapsed_minutes: 0,
            is_digital_menu: false,
            online_source: OnlineOrderSource::WalkIn,
            lifecycle: crate::ledger_math::OrderLifecycle {
                version: 1,
                acceptance: crate::ledger_math::AcceptanceState::Accepted,
                kot: crate::ledger_math::KotState::Sent,
                billing: if paid_now {
                    crate::ledger_math::BillingState::Paid
                } else {
                    crate::ledger_math::BillingState::Unpaid
                },
                confirm_started: false,
            },
            temp_offline_id: (!self.online).then(|| {
                let code = self.outlets.iter().find(|o| o.id == oid).map(|o| o.code.as_str()).unwrap_or("BJ01");
                crate::ledger_math::format_temp_offline_id(code, id as u64)
            }),
        };

        if paid_now {
            for leg in &split_legs {
                self.record_sale_bucket(leg.method, leg.amount);
            }
            let bytes = export::order_to_escpos_receipt(
                &order,
                &self.settings.app_name,
                self.active_outlet().map(|o| o.name.as_str()).unwrap_or("Main"),
                &self.settings.address,
                (self.settings.tax_enabled && self.settings.default_tax.rate > 0.0).then_some(self.settings.tax_id.as_str()),
                self.settings.gst_cgst_sgst_split && self.settings.tax_enabled,
                &self.settings.currency_symbol,
                42,
            );
            if self.settings.printer.auto_print {
                let jid = self.print_queue.enqueue(&oid, PrintJobKind::CustomerReceipt, &self.settings.printer.name, &tracking, bytes.len(), "Now");
                self.print_queue.mark_printed(jid);
            }
            self.show_receipt_modal = Some(order.clone());
            self.log_event("ORDER_PAID", &tracking, format!("{:.2} ({})", totals.total_with_tip, self.checkout_method.label()));
            self.push_toast(ToastKind::Success, format!("Order #{tracking} settled"));
        } else {
            let kot_bytes = export::order_to_kot_escpos(&order, "KITCHEN", 32);
            self.print_queue.enqueue(&oid, PrintJobKind::KotKitchen, &self.settings.printer.name, &kot_no, kot_bytes.len(), "Now");
            self.log_event("ORDER_KOT", &tracking, format!("Sent KOT {kot_no} to KDS"));
            self.push_toast(ToastKind::Success, format!("Order #{tracking} sent to Kitchen Display"));
        }
        // Persist customer details into Excel sheet & share on WhatsApp whenever mobile is provided.
        if !order.customer_phone.trim().is_empty() {
            self.record_customer_memory(&order);
            self.pending_whatsapp_bills.push(order.clone());
        }
        self.orders.insert(0, order);
        self.show_checkout_modal = false;
        self.clear_cart();
    }

    pub fn save_cart_as_draft(&mut self) -> Option<i64> {
        if self.cart.is_empty() {
            self.push_toast(ToastKind::Warning, "Add items before saving a draft bill");
            return None;
        }
        let totals = self.cart_totals();
        self.next_id += 1;
        let id = self.next_id as i64;
        let draft_no = format!("DRF-{}", id % 10_000);
        let table_label = if self.order_type == OrderType::Dining {
            self.cart_table_id
                .and_then(|tid| self.tables.iter().find(|t| t.id == tid).map(|t| t.title.clone()))
        } else {
            None
        };
        let draft = DraftBill {
            id,
            draft_no: draft_no.clone(),
            created_at: chrono::Local::now().format("%d %b, %H:%M").to_string(),
            order_type: self.order_type,
            table_id: if self.order_type == OrderType::Dining { self.cart_table_id } else { None },
            table_label,
            customer_name: self.cart_customer_name.trim().to_owned(),
            customer_country_code: self.cart_customer_country_code.clone(),
            customer_phone: self.cart_customer_phone.trim().to_owned(),
            delivery_addr: self.cart_delivery_addr.clone(),
            delivery_rider: self.cart_delivery_rider.clone(),
            delivery_fee: self.cart_delivery_fee.clone(),
            coupon_code: self.cart_coupon_input.clone(),
            discount_input: self.cart_discount_input.clone(),
            discount_percent: self.cart_discount_percent,
            tip_input: self.cart_tip_input.clone(),
            note: self.cart_note.clone(),
            items: self.cart.clone(),
            total_amount: totals.total_with_tip,
        };
        self.draft_bills.insert(0, draft);
        save_default_draft_bills(&self.draft_bills);
        self.show_checkout_modal = false;
        self.clear_cart();
        self.log_event("DRAFT_SAVED", &draft_no, format!("{:.2} held for later settle", totals.total_with_tip));
        self.push_toast(ToastKind::Info, format!("Saved unpaid draft {draft_no}"));
        Some(id)
    }

    pub fn resume_draft_bill(&mut self, draft_id: i64) -> bool {
        let Some(pos) = self.draft_bills.iter().position(|d| d.id == draft_id) else {
            return false;
        };
        let d = self.draft_bills.remove(pos);
        self.order_type = d.order_type;
        self.cart_table_id = d.table_id;
        self.cart_customer_name = d.customer_name;
        self.cart_customer_country_code = if d.customer_country_code.trim().is_empty() {
            crate::bill_template::DEFAULT_BILL_COUNTRY_CODE.into()
        } else {
            d.customer_country_code
        };
        self.cart_customer_phone = d.customer_phone;
        self.cart_delivery_addr = d.delivery_addr;
        self.cart_delivery_rider = d.delivery_rider;
        self.cart_delivery_fee = d.delivery_fee;
        self.cart_coupon_input = d.coupon_code;
        self.cart_discount_input = d.discount_input;
        self.cart_discount_percent = d.discount_percent;
        self.cart_tip_input = d.tip_input;
        self.cart_note = d.note;
        self.cart = d.items;
        self.show_drafts_modal = false;
        save_default_draft_bills(&self.draft_bills);
        self.push_toast(ToastKind::Success, format!("Resumed draft {}", d.draft_no));
        true
    }

    pub fn settle_draft_bill(&mut self, draft_id: i64, method: PaymentMethod) -> bool {
        let Some(pos) = self.draft_bills.iter().position(|d| d.id == draft_id) else {
            return false;
        };
        let d = self.draft_bills.remove(pos);
        // Preserve any active cart the cashier is currently building.
        let prev = (
            std::mem::take(&mut self.cart),
            self.order_type,
            self.cart_table_id,
            std::mem::take(&mut self.cart_customer_name),
            std::mem::take(&mut self.cart_customer_country_code),
            std::mem::take(&mut self.cart_customer_phone),
            std::mem::take(&mut self.cart_delivery_addr),
            std::mem::take(&mut self.cart_delivery_rider),
            std::mem::take(&mut self.cart_delivery_fee),
            std::mem::take(&mut self.cart_coupon_input),
            std::mem::take(&mut self.cart_discount_input),
            self.cart_discount_percent,
            std::mem::take(&mut self.cart_tip_input),
            std::mem::take(&mut self.cart_note),
            self.checkout_method,
        );
        self.cart = d.items;
        self.order_type = d.order_type;
        self.cart_table_id = d.table_id;
        self.cart_customer_name = d.customer_name;
        self.cart_customer_country_code = if d.customer_country_code.trim().is_empty() {
            crate::bill_template::DEFAULT_BILL_COUNTRY_CODE.into()
        } else {
            d.customer_country_code
        };
        self.cart_customer_phone = d.customer_phone;
        self.cart_delivery_addr = d.delivery_addr;
        self.cart_delivery_rider = d.delivery_rider;
        self.cart_delivery_fee = d.delivery_fee;
        self.cart_coupon_input = d.coupon_code;
        self.cart_discount_input = d.discount_input;
        self.cart_discount_percent = d.discount_percent;
        self.cart_tip_input = d.tip_input;
        self.cart_note = d.note;
        self.checkout_method = method;
        self.place_order_without_details(true);
        // Restore cashier's previous live cart untouched.
        (
            self.cart,
            self.order_type,
            self.cart_table_id,
            self.cart_customer_name,
            self.cart_customer_country_code,
            self.cart_customer_phone,
            self.cart_delivery_addr,
            self.cart_delivery_rider,
            self.cart_delivery_fee,
            self.cart_coupon_input,
            self.cart_discount_input,
            self.cart_discount_percent,
            self.cart_tip_input,
            self.cart_note,
            self.checkout_method,
        ) = prev;
        save_default_draft_bills(&self.draft_bills);
        true
    }

    pub fn delete_draft_bill(&mut self, draft_id: i64) {
        if let Some(pos) = self.draft_bills.iter().position(|d| d.id == draft_id) {
            let no = self.draft_bills.remove(pos).draft_no;
            save_default_draft_bills(&self.draft_bills);
            self.push_toast(ToastKind::Info, format!("Deleted draft {no}"));
        }
    }

    pub fn enqueue_receipt_print(&mut self, order: &OrderRecord, is_kot: bool) {
        let oid = order.outlet_id.clone();
        let bytes = if is_kot {
            export::order_to_kot_escpos(order, "KITCHEN", 32)
        } else {
            export::order_to_escpos_receipt(
                order,
                &self.settings.app_name,
                self.active_outlet().map(|o| o.name.as_str()).unwrap_or("Main"),
                &self.settings.address,
                (self.settings.tax_enabled && self.settings.default_tax.rate > 0.0).then_some(self.settings.tax_id.as_str()),
                self.settings.gst_cgst_sgst_split && self.settings.tax_enabled,
                &self.settings.currency_symbol,
                42,
            )
        };
        let kind = if is_kot { PrintJobKind::KotKitchen } else { PrintJobKind::CustomerReceipt };
        let jid = self.print_queue.enqueue(&oid, kind, &self.settings.printer.name, &order.tracking, bytes.len(), "Now");
        self.print_queue.mark_printed(jid);
        self.push_toast(ToastKind::Success, format!("Queued {} ({} B ESC/POS)", kind.label(), bytes.len()));
    }

    pub fn export_order_pdf(&mut self, order: &OrderRecord) {
        let bytes = export::order_to_pdf_bytes(
            order,
            self.active_outlet().map(|o| o.name.as_str()).unwrap_or("Main"),
            Some(&self.settings.tax_id),
            self.settings.gst_cgst_sgst_split,
            &self.settings.currency_symbol,
        );
        match export::save_export_file(&format!("invoice-{}.pdf", order.tracking), &bytes) {
            Ok(p) => self.push_toast(ToastKind::Success, format!("Saved PDF ({} B) → {}", bytes.len(), p.display())),
            Err(e) => self.push_toast(ToastKind::Error, e),
        }
    }

    pub fn advance_order(&mut self, order_id: i64) {
        let mut toast = None;
        let mut blocked_unpaid = None;
        if let Some(o) = self.orders.iter_mut().find(|o| o.id == order_id) {
            if let Some(next) = o.stage.next() {
                if next == KdsStage::Completed && !o.paid {
                    blocked_unpaid = Some(o.tracking.clone());
                } else {
                    o.stage = next;
                    if next == KdsStage::Ready || next == KdsStage::Completed {
                        for line in &mut o.items {
                            line.is_ready = true;
                        }
                    }
                    if o.chef_name.is_none() && next != KdsStage::New {
                        o.chef_name = Some(self.user_name.clone());
                    }
                    toast = Some((o.tracking.clone(), next.label()));
                }
            }
        }
        if let Some(trk) = blocked_unpaid {
            self.log_event("DELIVERY_BLOCKED_UNPAID", &trk, "Attempted KDS completion without payment");
            self.push_toast(
                ToastKind::Error,
                format!("Payment required before delivering/completing #{trk}"),
            );
        } else if let Some((trk, lbl)) = toast {
            self.log_event("KDS_ADVANCE", &trk, lbl);
            self.push_toast(ToastKind::Info, format!("Order #{trk} → {lbl}"));
        }
    }

    pub fn undo_order_stage(&mut self, order_id: i64) {
        let mut toast = None;
        if let Some(o) = self.orders.iter_mut().find(|o| o.id == order_id) {
            if let Some(prev) = o.stage.prev() {
                o.stage = prev;
                toast = Some((o.tracking.clone(), prev.label()));
            }
        }
        if let Some((trk, lbl)) = toast {
            self.push_toast(ToastKind::Info, format!("Order #{trk} reverted to {lbl}"));
        }
    }

    pub fn toggle_kds_item(&mut self, order_id: i64, line_id: u64) {
        if let Some(o) = self.orders.iter_mut().find(|o| o.id == order_id) {
            if let Some(line) = o.items.iter_mut().find(|l| l.line_id == line_id) {
                line.is_ready = !line.is_ready;
            }
        }
    }

    pub fn mark_order_paid(&mut self, order_id: i64, method: PaymentMethod) {
        let mut settled = None;
        if let Some(o) = self.orders.iter_mut().find(|o| o.id == order_id) {
            if !o.paid && !o.voided {
                o.paid = true;
                o.payment_method = Some(method);
                o.lifecycle.billing = crate::ledger_math::BillingState::Paid;
                o.lifecycle.version += 1;
                o.split_payments = vec![SplitPaymentLeg { method, amount: o.total_amount, reference: format!("PAY-{}", o.id), refunded: 0.0 }];
                settled = Some(o.clone());
            }
        }
        if let Some(o) = settled {
            self.record_sale_bucket(method, o.total_amount);
            self.log_event("ORDER_PAID", &o.tracking, method.label());
            self.push_toast(ToastKind::Success, format!("Marked #{} paid ({})", o.tracking, method.label()));
            self.show_receipt_modal = Some(o);
        }
    }

    /// Inserts an incoming QR Menu or WhatsApp online order as `Pending` acceptance.
    pub fn push_incoming_online_order(&mut self, mut order: OrderRecord) {
        if self.orders.iter().any(|o| o.uuid == order.uuid) {
            return;
        }
        if order.outlet_id.is_empty() || !self.outlets.iter().any(|out| out.id == order.outlet_id) {
            order.outlet_id = if self.selected_outlet_id == "all" {
                self.outlets.first().map(|o| o.id.clone()).unwrap_or_else(|| "out-main".into())
            } else {
                self.selected_outlet_id.clone()
            };
        }
        let trk = order.tracking.clone();
        let src = order.online_source_label();
        let total = order.total_amount;
        self.orders.insert(0, order);
        self.log_event("ONLINE_ORDER_RECEIVED", &trk, format!("{src} · {:.2}", total));
        self.push_toast(ToastKind::Info, format!("New {src} order #{trk} awaiting acceptance"));
    }

    /// All online (QR Menu, WhatsApp, Online) orders matching the active outlet.
    pub fn online_orders(&self) -> Vec<OrderRecord> {
        self.orders
            .iter()
            .filter(|o| self.outlet_matches(&o.outlet_id) && o.is_online_order())
            .cloned()
            .collect()
    }

    /// Count of online orders not yet accepted (badge shown on POS Online Orders icon).
    pub fn unaccepted_online_orders_count(&self) -> usize {
        self.orders
            .iter()
            .filter(|o| {
                self.outlet_matches(&o.outlet_id)
                    && o.is_online_order()
                    && !o.voided
                    && o.lifecycle.acceptance == crate::ledger_math::AcceptanceState::Pending
            })
            .count()
    }

    pub fn accept_online_order(&mut self, order_id: i64) -> bool {
        let mut accepted = None;
        if let Some(o) = self.orders.iter_mut().find(|o| o.id == order_id) {
            if !o.voided && o.lifecycle.acceptance == crate::ledger_math::AcceptanceState::Pending {
                o.lifecycle.acceptance = crate::ledger_math::AcceptanceState::Accepted;
                o.lifecycle.kot = crate::ledger_math::KotState::Preparing;
                o.lifecycle.confirm_started = true;
                o.lifecycle.version += 1;
                if o.stage == KdsStage::New {
                    o.stage = KdsStage::Preparing;
                }
                accepted = Some(o.clone());
            }
        }
        if let Some(ord) = accepted {
            let src = ord.online_source_label();
            let trk = ord.tracking.clone();
            // Auto-send KOT to Kitchen Display & printer queue on acceptance.
            self.enqueue_receipt_print(&ord, true);
            self.log_event("ONLINE_ACCEPTED_SENT_KDS", &trk, format!("{src} -> Kitchen Preparing"));
            self.push_toast(
                ToastKind::Success,
                format!("Accepted {src} order #{trk} — sent to Kitchen"),
            );
            return true;
        }
        false
    }

    pub fn reject_online_order(&mut self, order_id: i64) -> bool {
        let mut info = None;
        if let Some(o) = self.orders.iter_mut().find(|o| o.id == order_id) {
            if !o.voided && o.lifecycle.acceptance == crate::ledger_math::AcceptanceState::Pending {
                o.lifecycle.acceptance = crate::ledger_math::AcceptanceState::Rejected;
                o.voided = true;
                o.lifecycle.billing = crate::ledger_math::BillingState::Voided;
                o.lifecycle.version += 1;
                info = Some((o.tracking.clone(), o.online_source_label()));
            }
        }
        if let Some((trk, src)) = info {
            self.log_event("ONLINE_REJECTED", &trk, src);
            self.push_toast(ToastKind::Warning, format!("Rejected {src} order #{trk}"));
            return true;
        }
        false
    }

    pub fn mark_online_order_delivered(&mut self, order_id: i64) -> bool {
        let mut info = None;
        let mut blocked_unpaid = None;
        if let Some(o) = self.orders.iter_mut().find(|o| o.id == order_id) {
            if !o.voided && o.stage != KdsStage::Completed {
                if !o.paid {
                    blocked_unpaid = Some(o.tracking.clone());
                } else {
                    o.lifecycle.acceptance = crate::ledger_math::AcceptanceState::Accepted;
                    o.lifecycle.kot = crate::ledger_math::KotState::Served;
                    o.lifecycle.version += 1;
                    o.stage = KdsStage::Completed;
                    for line in &mut o.items {
                        line.is_ready = true;
                    }
                    info = Some((o.tracking.clone(), o.online_source_label()));
                }
            }
        }
        if let Some(trk) = blocked_unpaid {
            self.log_event("DELIVERY_BLOCKED_UNPAID", &trk, "Attempted delivery without payment");
            self.push_toast(
                ToastKind::Error,
                format!("Payment required before delivering #{trk}"),
            );
            return false;
        }
        if let Some((trk, src)) = info {
            self.log_event("ORDER_DELIVERED", &trk, src);
            self.push_toast(ToastKind::Success, format!("Marked {src} order #{trk} delivered"));
            return true;
        }
        false
    }

    /// Mode-specific refund: non-cash refunds never alter cash drawer totals.
    pub fn refund_order(&mut self, order_id: i64, amount: f64, mode: PaymentMethod) {
        if !self.active_role.can_reverse_payment() {
            self.push_toast(ToastKind::Error, "Only Founder/Owner/Admin/Manager can issue refunds.");
            return;
        }
        let amt = round2(amount.max(0.0));
        if amt <= 0.0 {
            self.push_toast(ToastKind::Warning, "Enter refund amount > 0");
            return;
        }
        let mut trk = None;
        if let Some(o) = self.orders.iter_mut().find(|o| o.id == order_id) {
            let max_r = (o.total_amount - o.refunded_amount).max(0.0);
            let actual = amt.min(max_r);
            if actual <= 0.0 {
                self.push_toast(ToastKind::Warning, "Order already fully refunded");
                return;
            }
            o.refunded_amount = round2(o.refunded_amount + actual);
            trk = Some((o.tracking.clone(), actual));
        }
        if let Some((t, actual)) = trk {
            if mode == PaymentMethod::Cash {
                self.next_id += 1;
                self.cashbook.entries.insert(
                    0,
                    CashEntry {
                        id: self.next_id as i64,
                        time: chrono::Local::now().format("%H:%M").to_string(),
                        kind: CashEntryKind::Refund,
                        category: "Order Refund".into(),
                        amount: actual,
                        paid_to: "Guest".into(),
                        reason: format!("Cash refund #{t}"),
                        entered_by: self.user_name.clone(),
                        status: ApprovalStatus::Approved,
                        reverses_entry_id: None,
                    },
                );
            }
            self.log_event("ORDER_REFUND", &t, format!("{:.2} via {}", actual, mode.label()));
            self.push_toast(ToastKind::Warning, format!("Refunded {actual:.2} via {} (non-cash spares drawer)", mode.label()));
        }
    }

    pub fn void_order(&mut self, order_id: i64) {
        if !self.active_role.can_reverse_payment() {
            let trk = self.orders.iter().find(|o| o.id == order_id).map(|o| o.tracking.clone()).unwrap_or_default();
            self.queue_approval(ApprovalKind::VoidOrder, &trk, "Requested void authorization");
            self.push_toast(ToastKind::Info, "Void request submitted for Manager/Owner approval");
            return;
        }
        let mut trk = None;
        if let Some(o) = self.orders.iter_mut().find(|o| o.id == order_id) {
            o.voided = true;
            o.paid = false;
            trk = Some(o.tracking.clone());
        }
        if let Some(t) = trk {
            self.log_event("ORDER_VOID", &t, "Voided");
            self.push_toast(ToastKind::Warning, format!("Order #{t} marked VOID"));
        }
    }

    pub fn queue_approval(&mut self, kind: ApprovalKind, reference: &str, summary: &str) {
        self.next_id += 1;
        let oid = self.active_outlet().map(|o| o.id.clone()).unwrap_or_else(|| "out-main".into());
        self.approvals.insert(
            0,
            ApprovalItem {
                id: self.next_id,
                outlet_id: oid,
                kind,
                reference: reference.to_owned(),
                requested_by: self.user_name.clone(),
                summary: summary.to_owned(),
                status: ApprovalStatus::Pending,
                decided_by: None,
                time: chrono::Local::now().format("%H:%M").to_string(),
            },
        );
    }

    pub fn decide_approval(&mut self, id: u64, approve: bool) {
        if !self.active_role.can_approve_cash() {
            self.push_toast(ToastKind::Error, "Insufficient role to decide approvals.");
            return;
        }
        let mut info = None;
        if let Some(a) = self.approvals.iter_mut().find(|a| a.id == id) {
            a.status = if approve { ApprovalStatus::Approved } else { ApprovalStatus::Rejected };
            a.decided_by = Some(self.user_name.clone());
            info = Some((a.reference.clone(), a.status.label()));
        }
        if let Some((r, st)) = info {
            self.log_event("APPROVAL_DECIDE", &r, st);
            self.push_toast(ToastKind::Success, format!("Approval {r} → {st}"));
        }
    }

    fn next_pin(&mut self) -> String {
        loop {
            self.pin_seed = self.pin_seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let candidate = format!("{:06}", self.pin_seed % 1_000_000);
            if !is_weak_pin(&candidate) {
                return candidate;
            }
        }
    }

    pub fn open_or_regenerate_table(&mut self, table_id: i64, force_regen: bool) {
        let mut msg = None;
        let new_pin = self.next_pin();
        let new_qr = format!("QR-T{}-{}", table_id, &new_pin[..4]);
        if let Some(tbl) = self.tables.iter_mut().find(|t| t.id == table_id) {
            let was_open = tbl.seating_pin.is_some();
            if !was_open || force_regen {
                tbl.seating_pin = Some(new_pin);
                tbl.qr_token = new_qr;
                tbl.started_label = Some("Just now".into());
                tbl.failed_attempts = 0;
                tbl.locked = false;
                msg = Some((tbl.title.clone(), tbl.outlet_id.clone(), was_open));
            }
        }
        self.selected_table_id = Some(table_id);
        self.show_table_pin_modal = true;
        if let Some((name, oid, was_open)) = msg {
            self.next_id += 1;
            self.qr_events.insert(0, QrSecurityEvent {
                id: self.next_id,
                outlet_id: oid,
                target: name.clone(),
                event: if was_open { "PIN & QR rotated" } else { "Table seated / PIN issued" }.into(),
                actor: self.user_name.clone(),
                time: chrono::Local::now().format("%H:%M").to_string(),
            });
            self.push_toast(ToastKind::Success, format!("{name} PIN {}", if was_open { "regenerated" } else { "issued" }));
        }
    }

    pub fn close_table(&mut self, table_id: i64) {
        if let Some(tbl) = self.tables.iter_mut().find(|t| t.id == table_id) {
            tbl.seating_pin = None;
            tbl.started_label = None;
            tbl.failed_attempts = 0;
            tbl.locked = false;
            tbl.is_booked = false;
            let name = tbl.title.clone();
            self.show_table_pin_modal = false;
            self.log_event("TABLE_CLOSE", &name, "PIN invalidated");
            self.push_toast(ToastKind::Info, format!("{name} closed; PIN invalidated"));
        }
    }

    pub fn add_room_reservation(&mut self) {
        if self.draft_res_guest.trim().len() < 2 {
            self.push_toast(ToastKind::Warning, "Enter guest name for reservation.");
            return;
        }
        let Some(room) = self.guest_rooms.get(self.draft_res_room_idx).cloned() else { return; };
        let src = self.booking_sources.get(self.draft_res_source_idx).map(|s| s.title.clone()).unwrap_or_else(|| "Walk-In".into());
        self.next_id += 1;
        let id = self.next_id as i64;
        let tracking = format!("RES-{id}");
        self.reservations.insert(0, RoomReservation {
            id,
            outlet_id: room.outlet_id,
            tracking: tracking.clone(),
            room_name: room.name,
            guest_name: self.draft_res_guest.trim().to_owned(),
            guest_phone: self.draft_res_phone.trim().to_owned(),
            slot_label: room.slots.first().cloned().unwrap_or_else(|| "18:00–21:00".into()),
            source: src,
            status: "Confirmed".into(),
            checked_in: false,
            deposit: 50.0,
            balance: (room.rate_per_slot - 50.0).max(0.0),
        });
        self.draft_res_guest.clear();
        self.draft_res_phone.clear();
        self.log_event("ROOM_BOOKED", &tracking, "Confirmed");
        self.push_toast(ToastKind::Success, format!("Room reservation {tracking} created"));
    }

    pub fn submit_cash_entry(&mut self) {
        if self.cashbook.day_locked {
            self.push_toast(ToastKind::Error, "Cash day is locked. Ask Founder/Owner to unlock.");
            return;
        }
        let amount = self.draft_cash_amount.trim().parse::<f64>().unwrap_or(0.0);
        if amount <= 0.0 || self.draft_cash_reason.trim().len() < 3 {
            self.push_toast(ToastKind::Error, "Enter a positive amount and reason (min 3 chars).");
            return;
        }
        self.next_id += 1;
        let id = self.next_id as i64;
        let auto_approve = self.active_role.is_super();
        self.cashbook.entries.insert(0, CashEntry {
            id,
            time: chrono::Local::now().format("%H:%M").to_string(),
            kind: self.draft_cash_kind,
            category: self.draft_cash_category.clone(),
            amount: round2(amount),
            paid_to: if self.draft_cash_paid_to.trim().is_empty() { "Counter".into() } else { self.draft_cash_paid_to.trim().to_string() },
            reason: self.draft_cash_reason.trim().to_string(),
            entered_by: self.user_name.clone(),
            status: if auto_approve { ApprovalStatus::Approved } else { ApprovalStatus::Pending },
            reverses_entry_id: None,
        });
        if !auto_approve {
            self.queue_approval(ApprovalKind::CashExpense, &format!("CASH-{id}"), &format!("{} {:.2}", self.draft_cash_kind.label(), amount));
        }
        self.draft_cash_amount.clear();
        self.draft_cash_paid_to.clear();
        self.draft_cash_reason.clear();
        self.show_add_cash_entry = false;
        self.push_toast(ToastKind::Success, "Cash entry recorded");
    }

    /// Immutable reversal — entries are never deleted.
    pub fn reverse_cash_entry(&mut self, entry_id: i64) {
        if !self.active_role.can_reverse_payment() {
            self.push_toast(ToastKind::Error, "Only Founder/Owner/Admin/Manager can reverse cash entries.");
            return;
        }
        let Some(orig) = self.cashbook.entries.iter().find(|e| e.id == entry_id).cloned() else { return; };
        if orig.kind == CashEntryKind::Reversal {
            return;
        }
        self.next_id += 1;
        let id = self.next_id as i64;
        self.cashbook.entries.insert(0, CashEntry {
            id,
            time: chrono::Local::now().format("%H:%M").to_string(),
            kind: CashEntryKind::Reversal,
            category: "Reversal".into(),
            amount: orig.amount,
            paid_to: orig.paid_to,
            reason: format!("Reverses #{entry_id}"),
            entered_by: self.user_name.clone(),
            status: ApprovalStatus::Approved,
            reverses_entry_id: Some(entry_id),
        });
        self.log_event("CASH_REVERSAL", &format!("CASH-{entry_id}"), format!("Immutable reversal #{id}"));
        self.push_toast(ToastKind::Info, format!("Recorded immutable reversal for entry #{entry_id}"));
    }

    pub fn decide_cash_entry(&mut self, entry_id: i64, status: ApprovalStatus) {
        if !self.active_role.can_approve_cash() {
            self.push_toast(ToastKind::Error, "Only Founder/Owner/Admin/Manager can approve cash entries.");
            return;
        }
        if let Some(e) = self.cashbook.entries.iter_mut().find(|e| e.id == entry_id) {
            if e.entered_by == self.user_name && !self.active_role.is_super() && status == ApprovalStatus::Approved {
                self.push_toast(ToastKind::Warning, "Self-approval requires Admin/Owner/Founder.");
                return;
            }
            e.status = status;
            self.push_toast(ToastKind::Info, format!("Entry #{entry_id} → {}", status.label()));
        }
    }

    pub fn lock_cash_day(&mut self) {
        let s = cash_summary(&self.cashbook);
        let counted = self.cashbook.counted_cash_input.trim().parse::<f64>().unwrap_or(s.expected_cash);
        self.cashbook.day_locked = true;
        self.next_id += 1;
        let oid = self.active_outlet().map(|o| o.id.clone()).unwrap_or_else(|| "out-main".into());
        self.cash_closings.insert(0, CashDayClosing {
            id: self.next_id,
            outlet_id: oid,
            date: chrono::Local::now().format("%Y-%m-%d").to_string(),
            opening: s.opening_cash,
            sales: s.cash_sales,
            expenses: s.approved_expenses,
            refunds: s.approved_refunds,
            deposits: s.bank_deposits,
            expected: s.expected_cash,
            counted: round2(counted),
            variance: round2(counted - s.expected_cash),
            closed_by: self.user_name.clone(),
            locked: true,
        });
        self.log_event("CASH_DAY_LOCK", "REG-01", format!("Variance {:.2}", counted - s.expected_cash));
        self.push_toast(ToastKind::Success, "Cash day closed & locked");
    }

    pub fn create_stock_transfer(&mut self) {
        let qty = self.draft_transfer_qty.trim().parse::<f64>().unwrap_or(0.0);
        if qty <= 0.0 || self.draft_transfer_from == self.draft_transfer_to {
            self.push_toast(ToastKind::Error, "Select two different outlets and qty > 0.");
            return;
        }
        self.next_id += 1;
        let code = format!("TRF-{}", self.next_id);
        self.stock_transfers.insert(0, StockTransfer {
            id: self.next_id,
            code: code.clone(),
            from_outlet: self.draft_transfer_from.clone(),
            to_outlet: self.draft_transfer_to.clone(),
            ingredient: self.draft_transfer_item.clone(),
            qty,
            unit: "kg".into(),
            status: TransferStatus::Pending,
            requested_by: self.user_name.clone(),
            updated_at: "Now".into(),
        });
        self.log_event("STOCK_TRANSFER_NEW", &code, format!("{qty} kg {}", self.draft_transfer_item));
        self.push_toast(ToastKind::Success, format!("Transfer {code} requested"));
    }

    pub fn advance_transfer(&mut self, id: u64) {
        let mut msg = None;
        if let Some(t) = self.stock_transfers.iter_mut().find(|t| t.id == id) {
            t.status = match t.status {
                TransferStatus::Pending => TransferStatus::Dispatched,
                TransferStatus::Dispatched => TransferStatus::Received,
                other => other,
            };
            t.updated_at = "Just now".into();
            msg = Some((t.code.clone(), t.status.label()));
        }
        if let Some((c, lbl)) = msg {
            self.log_event("STOCK_TRANSFER_STEP", &c, lbl);
            self.push_toast(ToastKind::Info, format!("Transfer {c} → {lbl}"));
        }
    }

    pub fn verify_and_checkin_attendance(&mut self) {
        let lat = self.staff_lat_input.trim().parse::<f64>().unwrap_or(0.0);
        let lng = self.staff_lng_input.trim().parse::<f64>().unwrap_or(0.0);
        let Some(outlet) = self.active_outlet().cloned() else { return; };
        let geo = verify_geofence(lat, lng, outlet.lat, outlet.lng, outlet.geofence_radius_m);
        if !geo.inside {
            self.push_toast(ToastKind::Error, format!("Outside geofence ({:.0}m > {:.0}m)", geo.distance_m, geo.radius_m));
            return;
        }
        let unix = Utc::now().timestamp().max(0) as u64;
        if !verify_attendance_qr(&self.staff_qr_input, &outlet.id, &outlet.qr_secret, unix, 60) {
            self.push_toast(ToastKind::Error, "Attendance QR expired or invalid for this outlet");
            return;
        }
        self.next_id += 1;
        let now = chrono::Local::now().format("%H:%M").to_string();
        self.attendance_logs.insert(0, AttendanceRecord {
            id: self.next_id,
            outlet_id: outlet.id,
            emp_code: self.login_emp_id.clone(),
            employee_name: self.user_name.clone(),
            date: chrono::Local::now().format("%Y-%m-%d").to_string(),
            check_in: now.clone(),
            check_out: None,
            method: "Outlet QR".into(),
            distance_m: geo.distance_m,
            geofence_ok: true,
            late: false,
            correction_note: None,
        });
        self.staff_checked_in = true;
        self.staff_check_in_label = format!("{now} IST • Outlet QR ({:.0}m)", geo.distance_m);
        self.log_event("ATTENDANCE_QR_IN", &self.user_name.clone(), format!("{:.0}m geofence OK", geo.distance_m));
        self.push_toast(ToastKind::Success, format!("Checked in ({:.0}m inside geofence)", geo.distance_m));
    }

    pub fn generate_payroll_run(&mut self) {
        let oid = self.active_outlet().map(|o| o.id.clone()).unwrap_or_else(|| "out-main".into());
        let lines: Vec<PayslipLine> = self
            .employees
            .iter()
            .filter(|e| e.outlet_id == oid && e.monthly_salary > 0.0)
            .map(|e| {
                let ot_hrs = 2.0;
                let ot_pay = round2(ot_hrs * e.overtime_hourly);
                let net = round2(e.monthly_salary + ot_pay);
                PayslipLine {
                    emp_code: e.emp_code.clone(),
                    employee_name: e.name.clone(),
                    days_present: 26,
                    base_pay: e.monthly_salary,
                    overtime_hours: ot_hrs,
                    overtime_pay: ot_pay,
                    leave_deduction: 0.0,
                    advance_deduction: 0.0,
                    net_pay: net,
                }
            })
            .collect();
        let total_net = round2(lines.iter().map(|l| l.net_pay).sum());
        self.next_id += 1;
        self.payroll_runs.insert(0, PayrollRun {
            id: self.next_id,
            outlet_id: oid,
            period: "2027-01".into(),
            total_net,
            status: ApprovalStatus::Pending,
            locked: false,
            lines,
        });
        let sym = &self.settings.currency_symbol;
        self.push_toast(ToastKind::Success, format!("Generated payroll run ({sym}{total_net:.2})"));
    }

    pub fn generate_royalty_run(&mut self) {
        self.next_id += 1;
        self.royalty_runs.insert(0, RoyaltyRun {
            id: self.next_id,
            period: "2027-01".into(),
            outlet_code: "BJ-02".into(),
            partner_name: "North Park Foods LLP".into(),
            gross_sales: 19250.0,
            royalty_pct: 6.0,
            royalty_due: round2(19250.0 * 0.06),
            settled: false,
        });
        self.push_toast(ToastKind::Success, "Royalty run calculated for BJ-02 (6.0%)");
    }

    pub fn lock_accounting_period(&mut self, period: &str) {
        if !self.active_role.can_lock_period() {
            self.push_toast(ToastKind::Error, "Only Founder/Owner/Accountant can lock periods.");
            return;
        }
        let oid = self.active_outlet().map(|o| o.id.clone()).unwrap_or_else(|| "out-main".into());
        self.period_locks.insert(0, PeriodLock {
            period: period.to_owned(),
            outlet_id: oid,
            locked_by: self.user_name.clone(),
            locked_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        });
        for l in &mut self.ledger {
            l.locked = true;
        }
        self.log_event("FIN_PERIOD_LOCK", period, "Ledger locked");
        self.push_toast(ToastKind::Success, format!("Period {period} locked"));
    }

    pub fn submit_leave_request(&mut self) {
        if self.leave_reason.trim().len() < 3 {
            self.push_toast(ToastKind::Warning, "Enter a leave reason.");
            return;
        }
        self.next_id += 1;
        let id = self.next_id as i64;
        let oid = self.active_outlet().map(|o| o.id.clone()).unwrap_or_else(|| "out-main".into());
        self.leaves.insert(0, LeaveRequest {
            id,
            outlet_id: oid,
            employee_name: self.user_name.clone(),
            from_date: self.leave_from.clone(),
            to_date: self.leave_to.clone(),
            days: 2,
            leave_type: "Paid".into(),
            reason: self.leave_reason.trim().to_string(),
            status: ApprovalStatus::Pending,
        });
        self.queue_approval(ApprovalKind::LeaveRequest, &format!("LV-{id}"), "2 days Paid leave");
        self.leave_reason.clear();
        self.push_toast(ToastKind::Success, "Leave request submitted");
    }

    pub fn submit_onboarding(&mut self) {
        if self.onboarding_form.full_name.trim().is_empty() || !self.onboarding_form.policy_accepted {
            self.push_toast(ToastKind::Warning, "Name & policy acceptance required.");
            return;
        }
        self.next_id += 1;
        let mut copy = self.onboarding_form.clone();
        copy.id = self.next_id;
        copy.status = ApprovalStatus::Pending;
        self.onboarding_drafts.insert(0, copy);
        self.queue_approval(ApprovalKind::Onboarding, &format!("ONB-{}", self.next_id), &self.onboarding_form.full_name.clone());
        self.push_toast(ToastKind::Success, "Onboarding submitted for HR approval");
    }

    pub fn test_print_connection(&mut self) {
        let t = self.draft_printer_target.trim().to_owned();
        let res = match self.settings.printer.transport.as_str() {
            "LAN TCP (9100)" => parse_safe_lan_printer_addr(&t, false).map(|a| a.to_string()),
            "USB Serial" | "Bluetooth Serial" => validate_serial_or_usb_target(&t),
            _ => validate_os_printer_name(&t),
        };
        match res {
            Ok(valid) => {
                self.settings.printer.connection = valid.clone();
                let oid = self.active_outlet().map(|o| o.id.clone()).unwrap_or_else(|| "out-main".into());
                let jid = self.print_queue.enqueue(&oid, PrintJobKind::TestPage, &self.settings.printer.name, "TEST", 128, "Now");
                self.print_queue.mark_printed(jid);
                self.push_toast(ToastKind::Success, format!("Validated & queued test print → {valid}"));
            }
            Err(e) => self.push_toast(ToastKind::Error, e),
        }
    }

    pub fn dispatch_test_comms(&mut self, channel: &str) {
        self.next_id += 1;
        self.outbox.insert(0, OutboxMessage {
            id: self.next_id,
            channel: channel.to_owned(),
            recipient: self.draft_comms_recipient.clone(),
            subject: self.draft_comms_subject.clone(),
            status: "Queued".into(),
            time: chrono::Local::now().format("%H:%M").to_string(),
        });
        self.push_toast(ToastKind::Success, format!("Queued {channel} message"));
    }

    pub fn export_snapshot_json(&self) -> Result<String, String> {
        let snap = StateSnapshot {
            version: 1,
            exported_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            outlets: self.outlets.clone(),
            orders: self.orders.clone(),
            tables: self.tables.clone(),
            reservations: self.reservations.clone(),
            cashbook: self.cashbook.clone(),
            ingredients: self.ingredients.clone(),
            stock_transfers: self.stock_transfers.clone(),
            audit_logs: self.audit_logs.clone(),
            capabilities: Some(self.settings.capabilities.clone()),
            outlet_capabilities: self.outlet_capabilities.clone(),
        };
        serde_json::to_string_pretty(&snap).map_err(|e| e.to_string())
    }

    pub fn restore_snapshot_json(&mut self, raw: &str) -> Result<(), String> {
        let snap: StateSnapshot = serde_json::from_str(raw).map_err(|e| format!("Invalid snapshot JSON: {e}"))?;
        if snap.version != 1 {
            return Err("Unsupported snapshot schema version".into());
        }
        self.outlets = snap.outlets;
        self.orders = snap.orders;
        self.tables = snap.tables;
        self.reservations = snap.reservations;
        self.cashbook = snap.cashbook;
        self.ingredients = snap.ingredients;
        self.stock_transfers = snap.stock_transfers;
        self.audit_logs = snap.audit_logs;
        if !snap.outlet_capabilities.is_empty() {
            self.outlet_capabilities = snap.outlet_capabilities;
        }
        if let Some(cap) = snap.capabilities {
            self.settings.capabilities = cap;
            self.sync_capabilities_state();
        }
        self.push_toast(ToastKind::Success, "Snapshot restored cleanly");
        Ok(())
    }

    /// Switches active outlet and loads its independent per-outlet opt-in matrix.
    /// Enforces multi-branch vs 1-branch staff limit.
    pub fn select_outlet(&mut self, outlet_id: String) {
        if !self.can_manage_multiple_outlets() {
            if outlet_id == "all" || outlet_id != self.assigned_outlet_id {
                self.push_toast(
                    ToastKind::Warning,
                    format!(
                        "Role '{}' is limited to 1 assigned branch/outlet.",
                        self.active_role.label()
                    ),
                );
                return;
            }
        }
        if self.selected_outlet_id != "all" {
            self.outlet_capabilities
                .insert(self.selected_outlet_id.clone(), self.settings.capabilities.clone());
        }
        self.selected_outlet_id = outlet_id.clone();
        if outlet_id != "all" {
            if let Some(cap) = self.outlet_capabilities.get(&outlet_id).cloned() {
                self.settings.capabilities = cap;
            }
        }
        self.sync_capabilities_state();
    }

    /// Synchronizes legacy convenience flags and active tabs/order types whenever
    /// any manager opt-in/opt-out option or onboarding preset changes.
    /// Founder / Owner / Admin / Manager can add, edit, price, and attach images to menu items.
    pub fn can_edit_menu_catalog(&self) -> bool {
        crate::rbac::can_edit_menu(self.active_role, &self.rbac_policy)
    }

    /// Cashier / Biller / Order Taker (plus Manager/Admin/Owner/Founder) can toggle availability anytime.
    pub fn can_toggle_menu_availability(&self) -> bool {
        self.can_edit_menu_catalog() || matches!(self.active_role, Role::Biller | Role::OrderTaker)
    }

    pub fn enabled_order_types(&self) -> Vec<OrderType> {
        OrderType::ALL
            .into_iter()
            .filter(|ot| self.settings.capabilities.is_order_type_enabled(*ot))
            .collect()
    }

    pub fn toggle_product_availability(&mut self, product_id: i64, available: bool) -> bool {
        if !self.can_toggle_menu_availability() {
            self.push_toast(ToastKind::Error, "Your role cannot change menu item availability.");
            return false;
        }
        let mut name = None;
        if let Some(p) = self.products.iter_mut().find(|pr| pr.id == product_id) {
            p.available = available;
            name = Some(p.name.clone());
        }
        if let Some(nm) = name {
            self.log_event("MENU_AVAILABILITY", &nm, if available { "Available" } else { "Sold Out" });
            self.push_toast(
                if available { ToastKind::Success } else { ToastKind::Warning },
                format!("{nm} marked {} (synced to QR & WhatsApp)", if available { "Available" } else { "Not Available" }),
            );
            return true;
        }
        false
    }

    pub fn reset_all_menu_available_today(&mut self) -> usize {
        if !self.can_toggle_menu_availability() {
            self.push_toast(ToastKind::Error, "Your role cannot reset menu availability.");
            return 0;
        }
        let mut changed = 0usize;
        for p in &mut self.products {
            if !p.available {
                p.available = true;
                changed += 1;
            }
        }
        self.log_event("MENU_DAILY_RESET", "Catalog", format!("{changed} item(s) restored"));
        self.push_toast(
            ToastKind::Success,
            format!("All menu items marked Available for today ({changed} restored)"),
        );
        changed
    }

    pub fn upsert_menu_item(&mut self, mut item: Product) -> bool {
        if !self.can_edit_menu_catalog() {
            self.push_toast(ToastKind::Error, "Only Manager, Admin, Owner, or Founder can add/edit menu items.");
            return false;
        }
        if item.name.trim().is_empty() {
            self.push_toast(ToastKind::Warning, "Item name is required.");
            return false;
        }
        item.name = item.name.trim().to_owned();
        item.description = item.description.trim().to_owned();
        item.sku = item.sku.trim().to_owned();
        item.hsn_code = item.hsn_code.trim().to_owned();
        item.image_path = item.image_path.trim().to_owned();
        item.price = item.price.max(0.0);
        item.cost = item.cost.max(0.0);
        if item.id == 0 {
            self.next_id += 1;
            item.id = self.next_id as i64;
            item.uuid = crate::ledger_math::new_uuid_v7();
            if item.sku.is_empty() {
                item.sku = format!("ITEM-{}", item.id);
            }
            let nm = item.name.clone();
            self.products.push(item);
            self.log_event("MENU_ITEM_ADDED", &nm, "Catalog updated");
            self.push_toast(ToastKind::Success, format!("Added menu item '{nm}' (synced to QR & WhatsApp)"));
            true
        } else if let Some(slot) = self.products.iter_mut().find(|p| p.id == item.id) {
            let nm = item.name.clone();
            *slot = item;
            self.log_event("MENU_ITEM_UPDATED", &nm, "Catalog updated");
            self.push_toast(ToastKind::Success, format!("Updated '{nm}' (synced to QR & WhatsApp)"));
            true
        } else {
            false
        }
    }

    pub fn orders_for_customer(&self, query: &str) -> Vec<OrderRecord> {
        let q = query.trim().to_lowercase();
        let q_digits: String = q.chars().filter(|c| c.is_ascii_digit()).collect();
        let tail10 = if q_digits.len() > 10 { &q_digits[q_digits.len() - 10..] } else { q_digits.as_str() };
        self.orders
            .iter()
            .filter(|o| {
                if q.is_empty() {
                    return true;
                }
                let o_digits: String = o.customer_phone.chars().filter(|c| c.is_ascii_digit()).collect();
                let o_tail = if o_digits.len() > 10 { &o_digits[o_digits.len() - 10..] } else { o_digits.as_str() };
                o.tracking.to_lowercase().contains(&q)
                    || o.customer_name.to_lowercase().contains(&q)
                    || (!tail10.is_empty() && o_tail.contains(tail10))
            })
            .cloned()
            .collect()
    }

    pub fn sync_capabilities_state(&mut self) {
        #[cfg(target_os = "android")]
        {
            self.settings.capabilities.messaging_gateway_enabled = false;
        }
        let c = self.settings.capabilities.clone();
        if self.selected_outlet_id != "all" {
            self.outlet_capabilities
                .insert(self.selected_outlet_id.clone(), c.clone());
        }
        self.settings.cashbooks_enabled = c.cashbooks_enabled;
        self.settings.room_reservations_enabled = c.guest_rooms_enabled && c.room_service_enabled;
        self.settings.tips_enabled = c.tips_enabled;
        self.settings.digital_menu_enabled = c.qr_digital_menu_enabled;
        self.settings.digital_menu_require_pin = c.table_seating_pin_enabled;
        self.settings.digital_menu_verify_email = c.qr_email_otp_enabled;
        self.settings.gst_cgst_sgst_split = c.gst_cgst_sgst_enabled;
        self.settings.totp_enabled = c.totp_2fa_enabled;
        self.comms.sheets_sync_enabled = c.sheets_sync_enabled;
        self.comms.whatsapp_enabled = c.messaging_gateway_enabled && !cfg!(target_os = "android");
        self.comms.razorpay_enabled = c.online_payments_enabled;

        if !c.is_order_type_enabled(self.order_type) {
            self.order_type = c.first_enabled_order_type();
        }
        if !c.is_payment_method_enabled(self.checkout_method) {
            self.checkout_method = PaymentMethod::Cash;
        }
        if !c.bar_station_enabled && self.kds_filter == KdsQueueFilter::Bar {
            self.kds_filter = KdsQueueFilter::All;
        }
        if (self.tables_tab == 0 && !c.tables_floor_plan_enabled)
            || (self.tables_tab == 1 && !c.guest_rooms_enabled)
            || (self.tables_tab == 2 && !c.pickup_points_enabled)
        {
            self.tables_tab = if c.tables_floor_plan_enabled {
                0
            } else if c.guest_rooms_enabled {
                1
            } else if c.pickup_points_enabled {
                2
            } else {
                3
            };
        }
        if !self.active_section.visible_for(self.active_role, &self.settings) {
            self.active_section = NavSection::Dashboard;
        }
    }

    pub fn apply_service_preset(&mut self, preset: ServiceModePreset) {
        self.selected_preset = preset;
        self.settings.capabilities.apply_preset(preset);
        self.sync_capabilities_state();
        self.log_event("PRESET_APPLIED", preset.label(), self.settings.capabilities.service_mode_label());
        self.push_toast(ToastKind::Success, format!("Preset applied: {}", preset.label()));
    }

    pub fn toggle_order_type_capability(&mut self, ot: OrderType, enabled: bool) {
        if !self.settings.capabilities.set_order_type_enabled(ot, enabled) {
            self.push_toast(ToastKind::Warning, "At least one order type must remain enabled.");
            return;
        }
        self.sync_capabilities_state();
    }

    pub fn is_nav_visible(&self, sec: NavSection) -> bool {
        sec.visible_for(self.active_role, &self.settings)
            && self.founder_hub.is_pos_tool_enabled(sec.label())
    }

    fn push_nav_entry(&mut self, entry: crate::founder::NavHistoryEntry) {
        if self.founder_hub.nav_history.last() != Some(&entry) {
            self.founder_hub.nav_history.push(entry);
            if self.founder_hub.nav_history.len() > 32 {
                self.founder_hub.nav_history.remove(0);
            }
        }
    }

    pub fn open_founder_tool(&mut self, tool: crate::founder::FounderTool) {
        let prev = if self.founder_hub.founder_home_open {
            crate::founder::NavHistoryEntry::FounderHome
        } else {
            crate::founder::NavHistoryEntry::FounderTool(self.founder_hub.active_tool)
        };
        if self.founder_hub.founder_home_open || self.founder_hub.active_tool != tool {
            self.push_nav_entry(prev);
        }
        self.founder_hub.active_tool = tool;
        self.founder_hub.founder_home_open = false;
    }

    pub fn open_founder_home(&mut self) {
        self.founder_hub.founder_home_open = true;
        self.founder_hub.nav_history.clear();
    }

    pub fn open_nav_section(&mut self, sec: NavSection) {
        if self.active_section != sec {
            let prev = if self.active_section == NavSection::StaffPortal {
                crate::founder::NavHistoryEntry::StaffTab(self.staff_suite.staff_tab)
            } else {
                crate::founder::NavHistoryEntry::PosSection(self.active_section)
            };
            self.push_nav_entry(prev);
            self.active_section = sec;
        }
    }

    pub fn open_staff_tab(&mut self, tab: u8) {
        if self.staff_suite.staff_tab != tab {
            self.push_nav_entry(crate::founder::NavHistoryEntry::StaffTab(self.staff_suite.staff_tab));
            self.staff_suite.staff_tab = tab;
        }
    }

    pub fn can_go_back(&self, compact_founder: bool) -> bool {
        if self.show_onboarding_wizard || self.screen_locked {
            return true;
        }
        if self.app_profile == crate::app_suite::AppProfile::KitchenApp {
            return self.kitchen_url_verified;
        }
        if self.app_profile == crate::app_suite::AppProfile::AttendanceMobile {
            return self.authenticated;
        }
        if compact_founder && !self.founder_hub.founder_home_open {
            return true;
        }
        if !self.founder_hub.nav_history.is_empty() {
            return true;
        }
        if self.active_section == NavSection::StaffPortal && self.staff_suite.staff_tab > 0 {
            return true;
        }
        !compact_founder && self.active_section != NavSection::Dashboard && !self.founder_hub.show_founder_sidebar
    }

    pub fn navigate_back(&mut self, compact_founder: bool) -> bool {
        if self.screen_locked {
            self.screen_locked = false;
            return true;
        }
        if self.show_onboarding_wizard {
            if self.onboarding_step > 0 {
                self.onboarding_step -= 1;
            } else {
                self.show_onboarding_wizard = false;
            }
            return true;
        }
        if self.app_profile == crate::app_suite::AppProfile::KitchenApp {
            if self.kitchen_url_verified {
                self.kitchen_url_verified = false;
                return true;
            }
            return false;
        }
        if self.app_profile == crate::app_suite::AppProfile::AttendanceMobile {
            if self.authenticated {
                self.authenticated = false;
                return true;
            }
            return false;
        }
        if let Some(prev) = self.founder_hub.nav_history.pop() {
            match prev {
                crate::founder::NavHistoryEntry::FounderHome => {
                    self.founder_hub.founder_home_open = true;
                }
                crate::founder::NavHistoryEntry::FounderTool(t) => {
                    self.founder_hub.active_tool = t;
                    self.founder_hub.founder_home_open = false;
                }
                crate::founder::NavHistoryEntry::PosSection(s) => {
                    self.founder_hub.show_founder_sidebar = false;
                    self.active_section = s;
                }
                crate::founder::NavHistoryEntry::StaffTab(tab) => {
                    self.active_section = NavSection::StaffPortal;
                    self.staff_suite.staff_tab = tab;
                }
            }
            return true;
        }
        if compact_founder && !self.founder_hub.founder_home_open {
            self.founder_hub.founder_home_open = true;
            return true;
        }
        if self.active_section == NavSection::StaffPortal && self.staff_suite.staff_tab > 0 {
            self.staff_suite.staff_tab = 0;
            return true;
        }
        if !compact_founder && self.active_section != NavSection::Dashboard && !self.founder_hub.show_founder_sidebar {
            self.active_section = NavSection::Dashboard;
            return true;
        }
        false
    }

    pub fn ensure_totp_secret(&mut self) {
        let valid_b32 = crate::security::base32_decode(&self.settings.totp_secret)
            .map(|b| b.len() >= 10)
            .unwrap_or(false);
        if !valid_b32 {
            self.settings.totp_secret = crate::security::generate_totp_base32_secret();
            self.settings.totp_verified = false;
        }
    }

    pub fn rotate_totp_secret(&mut self) {
        self.settings.totp_secret = crate::security::generate_totp_base32_secret();
        self.settings.totp_verified = false;
        self.log_event("TOTP_QR_ROTATED", &self.user_name.clone(), "Generated new Base32 2FA QR secret");
        self.push_toast(ToastKind::Info, "New 2FA QR secret generated — scan and verify 6-digit code");
    }

    pub fn totp_otpauth_uri(&mut self) -> String {
        self.ensure_totp_secret();
        let acct = if !self.login_email.trim().is_empty() {
            self.login_email.trim()
        } else {
            self.user_name.trim()
        };
        crate::security::build_otpauth_uri(crate::brand::APP_NAME, acct, &self.settings.totp_secret)
    }

    pub fn verify_and_activate_totp(&mut self, code: &str) -> Result<(), String> {
        self.ensure_totp_secret();
        let trimmed = code.trim();
        if trimmed.len() != 6 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Enter the 6-digit code from your authenticator app.".to_owned());
        }
        let now = Utc::now().timestamp().max(0) as u64;
        if !crate::security::verify_totp_any(&self.settings.totp_secret, trimmed, now) {
            return Err("Code did not match. Scan the latest QR and check your phone clock.".to_owned());
        }
        self.settings.totp_enabled = true;
        self.settings.totp_verified = true;
        self.settings.capabilities.totp_2fa_enabled = true;
        self.log_event("TOTP_2FA_VERIFIED", &self.user_name.clone(), self.active_role.label());
        self.push_toast(ToastKind::Success, "2FA verified and activated for this account");
        Ok(())
    }

    pub fn onboarding_requires_2fa_setup(&self) -> bool {
        self.active_role.requires_2fa()
            && self.settings.capabilities.totp_2fa_enabled
            && !self.settings.totp_verified
    }

    pub fn open_onboarding_wizard(&mut self) {
        self.ensure_totp_secret();
        self.onboarding_step = 0;
        self.setup_tools_tab = 0;
        self.show_onboarding_wizard = true;
    }

    pub fn complete_onboarding_wizard(&mut self) {
        if self.onboarding_requires_2fa_setup() {
            self.onboarding_step = 1;
            self.push_toast(
                ToastKind::Warning,
                "Complete 2FA QR setup first (not required for Waiter or Kitchen).",
            );
            return;
        }
        self.sync_capabilities_state();
        if !self.is_nav_visible(self.active_section) {
            self.active_section = NavSection::Dashboard;
        }
        if !self.founder_hub.is_founder_tool_enabled(self.founder_hub.active_tool) {
            self.founder_hub.active_tool = crate::founder::FounderTool::Overview;
        }
        self.onboarding_completed = true;
        self.show_onboarding_wizard = false;
        let (on, total) = self.settings.capabilities.enabled_count();
        let (ft_on, ft_total) = self.founder_hub.enabled_founder_tool_count();
        self.log_event(
            "ONBOARDING_COMPLETE",
            self.settings.capabilities.service_mode_label(),
            format!("{ft_on}/{ft_total} founder tools · {on}/{total} modules enabled"),
        );
        self.push_toast(
            ToastKind::Success,
            format!("Setup saved · {ft_on}/{ft_total} Founder tools · {on}/{total} modules active"),
        );
    }

    pub fn create_backup_snapshot(&mut self) {
        if !self.active_role.can_manage_backups() {
            self.push_toast(ToastKind::Error, "Only Founder/Owner/Admin can create backups.");
            return;
        }
        let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
        match self.export_snapshot_json() {
            Ok(json) => {
                self.draft_snapshot_json = json.clone();
                let _ = export::save_export_file(&format!("snapshot-{stamp}.json"), json.as_bytes());
                self.backups.insert(0, BackupRecord {
                    name: format!("snapshot-{stamp}.json"),
                    kind: "Edge Snapshot".into(),
                    size: format!("{} KB", (json.len() / 1024).max(1)),
                    created_at: "Just now".into(),
                });
                self.log_event("BACKUP_CREATE", "snapshot", format!("{} B", json.len()));
                self.push_toast(ToastKind::Success, "Backup snapshot exported");
            }
            Err(e) => self.push_toast(ToastKind::Error, e),
        }
    }

    pub fn pending_approvals_count(&self) -> usize {
        self.approvals.iter().filter(|a| a.status == ApprovalStatus::Pending).count()
            + self.cashbook.entries.iter().filter(|e| e.status == ApprovalStatus::Pending).count()
    }

    pub fn unread_notifications(&self) -> usize {
        self.notifications.iter().filter(|n| n.unread).count()
    }

    pub fn active_kds_count(&self) -> usize {
        self.orders.iter().filter(|o| o.stage != KdsStage::Completed && !o.voided).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seating_pin_lifecycle_works() {
        let mut s = AppState::new();
        s.open_or_regenerate_table(2, false);
        let pin1 = s.tables.iter().find(|t| t.id == 2).unwrap().seating_pin.clone();
        assert!(pin1.as_deref().is_some_and(|p| !is_weak_pin(p)));
        s.open_or_regenerate_table(2, true);
        let pin2 = s.tables.iter().find(|t| t.id == 2).unwrap().seating_pin.clone();
        assert_ne!(pin1, pin2);
        s.close_table(2);
        assert!(s.tables.iter().find(|t| t.id == 2).unwrap().seating_pin.is_none());
    }

    #[test]
    fn optional_gst_and_rate_rules() {
        let mut s = AppState::new();
        let prod = s.products[0].clone();
        s.cart.clear();
        s.add_to_cart(&prod, None);
        s.cart_customer_phone = "9876543210".into();

        // Turn GST off -> zero tax, Non-GST order rule, non-GST CWC template
        s.set_gst_enabled(false);
        assert_eq!(s.cart_totals().tax_amount, 0.0);
        s.place_order(true);
        assert_eq!(s.orders[0].tax_amount, 0.0);
        assert_eq!(s.orders[0].tax_rule.rate, 0.0);
        let tpl = crate::bill_template::CwcBillTemplateData::from_order_record(
            &s.orders[0],
            "Campus wali coffee",
            "Gorakhpur",
            "+919000000000",
            Some("09ABCDE1234F1Z5"),
            "31 Dec 2026",
        );
        let wa = crate::bill_template::format_cwc_whatsapp_bill(&tpl);
        assert!(!wa.contains("GSTIN:"));
        assert!(!wa.contains("CGST:"));

        // Switch to 12% GST rule split CGST+SGST exclusive
        s.apply_gst_rate_rule(12.0, false, true);
        assert!(s.settings.tax_enabled);
        let b = s.gst_breakup(100.0);
        assert_eq!(b.cgst_paise, 600);
        assert_eq!(b.sgst_paise, 600);
        assert_eq!(b.grand_total_paise, 11_200);
    }

    #[test]
    fn fresh_app_state_has_no_demo_data() {
        let s = AppState::new();
        assert!(!s.settings.demo_mode);
        assert!(!s.onboarding_completed);
        assert!(!s.authenticated);
        assert_eq!(s.outlets.len(), 3);
        assert_eq!(s.categories.len(), 4);
        assert_eq!(s.products.len(), 10);
        assert!(s.tables.iter().all(|t| !t.is_booked && t.seating_pin.is_none()));
        assert!(s.orders.is_empty());
        assert!(s.customers.is_empty());
        assert!(s.pickup_points.is_empty());
        assert!(s.guest_rooms.is_empty());
        assert!(s.reservations.is_empty());
        assert!(s.coupons.is_empty());
        assert!(!s.cashbook.is_open && s.cashbook.entries.is_empty() && s.cashbook.cash_sales == 0.0);
        assert!(s.cash_closings.is_empty());
        assert!(s.ingredients.is_empty());
        assert!(s.suppliers.is_empty());
        assert!(s.stock_movements.is_empty());
        assert!(s.stock_transfers.is_empty());
        assert!(s.purchase_orders.is_empty());
        assert!(s.ledger.is_empty());
        assert!(s.budgets.is_empty());
        assert!(s.party_invoices.is_empty());
        assert!(s.period_locks.is_empty());
        assert!(s.franchise_partners.is_empty());
        assert!(s.franchise_agreements.is_empty());
        assert!(s.franchise_leads.is_empty());
        assert!(s.royalty_runs.is_empty());
        assert!(s.employees.is_empty());
        assert!(s.attendance_logs.is_empty());
        assert!(s.staff_warnings.is_empty());
        assert!(s.payroll_runs.is_empty());
        assert!(s.onboarding_drafts.is_empty());
        assert!(s.trusted_devices.is_empty());
        assert!(s.tasks.is_empty());
        assert!(s.leaves.is_empty());
        assert!(s.approvals.is_empty());
        assert!(s.audit_logs.is_empty());
        assert!(s.qr_events.is_empty());
        assert!(s.realtime_events.is_empty());
        assert!(s.notifications.is_empty());
        assert!(s.stock_alerts.is_empty());
        assert!(s.outbox.is_empty());
        assert!(s.backups.is_empty());
        assert!(s.cart.is_empty());
        assert!(s.print_queue.jobs.is_empty());
        assert!(s.founder_hub.daily_sheets.is_empty());
        assert!(s.founder_hub.outlet_audits.is_empty());
        assert!(s.founder_hub.agreements.is_empty());
        assert!(s.founder_hub.r2_objects.is_empty());
        assert!(s.staff_suite.kds_users.is_empty());
        assert!(s.staff_suite.staff_accounts.is_empty());
        assert!(s.staff_suite.invites.is_empty());
        assert!(s.staff_suite.blind_cash_counts.is_empty());
        assert!(s.staff_suite.salary_reports.is_empty());
    }

    #[test]
    fn split_bill_and_non_cash_refund_spare_drawer() {
        let mut s = AppState::new();
        let p0 = s.products[0].clone();
        s.add_to_cart(&p0, None);
        let before_cash = s.cashbook.cash_sales;
        let before_upi = s.cashbook.upi_sales;
        s.show_split_bill = true;
        s.checkout_method = PaymentMethod::Upi;
        s.split_secondary_method = PaymentMethod::Cash;
        let total = s.cart_totals().total_with_tip;
        s.cart_customer_phone = "9876543210".into();
        s.split_primary_amount = format!("{:.2}", 10.0);
        s.place_order(true);
        assert_eq!(s.orders[0].customer_phone, "+919876543210");
        assert_eq!(s.pending_whatsapp_bills.len(), 1);
        assert!((s.cashbook.upi_sales - (before_upi + 10.0)).abs() < 0.02);
        assert!((s.cashbook.cash_sales - (before_cash + (total - 10.0))).abs() < 0.02);

        let oid = s.orders[0].id;
        let entries_before = s.cashbook.entries.len();
        s.refund_order(oid, 5.0, PaymentMethod::Upi);
        assert_eq!(s.cashbook.entries.len(), entries_before); // non-cash spares drawer
        s.refund_order(oid, 3.0, PaymentMethod::Cash);
        assert_eq!(s.cashbook.entries.len(), entries_before + 1); // cash refund logged
    }

    #[test]
    fn role_switching_and_all_10_roles() {
        assert_eq!(Role::ALL.len(), 10);
        assert!(Role::Founder.is_global_access() && Role::Owner.is_global_access());
        assert!(!Role::Admin.is_global_access());

        let mut s = AppState::new();
        s.active_section = NavSection::Settings;
        s.switch_role(Role::Chef);
        assert_eq!(s.active_section, NavSection::KitchenKds);
        s.switch_role(Role::Accountant);
        assert!(s.active_section.visible_for(Role::Accountant, &s.settings));
    }

    #[test]
    fn attendance_geofence_stock_transfer_and_snapshot_roundtrip() {
        let mut s = AppState::new();
        s.orders = sample::orders(&s.products);
        s.stock_transfers = sample::stock_transfers();
        s.staff_lat_input = "26.7486".into();
        s.staff_lng_input = "83.3806".into();
        s.staff_qr_input = s.live_attendance_qr();
        let before = s.attendance_logs.len();
        s.verify_and_checkin_attendance();
        assert_eq!(s.attendance_logs.len(), before + 1);

        // Outside geofence blocked
        s.staff_lat_input = "26.8000".into();
        s.verify_and_checkin_attendance();
        assert_eq!(s.attendance_logs.len(), before + 1);

        let tid = s.stock_transfers[0].id;
        s.advance_transfer(tid);
        assert_eq!(s.stock_transfers[0].status, TransferStatus::Dispatched);
        s.advance_transfer(tid);
        assert_eq!(s.stock_transfers[0].status, TransferStatus::Received);

        let json = s.export_snapshot_json().unwrap();
        s.orders.clear();
        s.restore_snapshot_json(&json).unwrap();
        assert!(!s.orders.is_empty());
    }

    #[test]
    fn onboarding_presets_and_opt_in_gating() {
        let mut s = AppState::new();
        // Takeaway-only hides Dining tables & rooms and switches active order type
        s.apply_service_preset(ServiceModePreset::TakeawayOnly);
        assert!(!s.settings.capabilities.dine_in_enabled);
        assert!(s.settings.capabilities.takeaway_enabled);
        assert_eq!(s.order_type, OrderType::Takeaway);
        assert!(!s.settings.room_reservations_enabled);

        // Cannot disable the very last enabled order type
        s.toggle_order_type_capability(OrderType::Pickup, false);
        assert_eq!(s.settings.capabilities.enabled_order_types_count(), 1);
        s.toggle_order_type_capability(OrderType::Takeaway, false);
        assert!(s.settings.capabilities.takeaway_enabled);

        // Dine-In + Takeaway enables both while hiding Franchise/Rooms if toggled off
        s.apply_service_preset(ServiceModePreset::DineInAndTakeaway);
        assert!(s.settings.capabilities.dine_in_enabled && s.settings.capabilities.takeaway_enabled);
        s.settings.capabilities.franchise_royalties_enabled = false;
        s.sync_capabilities_state();
        assert!(!NavSection::Franchise.visible_for(Role::Founder, &s.settings));
        assert!(NavSection::Settings.visible_for(Role::Manager, &s.settings));

        // Snapshot round-trip preserves opt-in/opt-out matrix
        let snap = s.export_snapshot_json().unwrap();
        s.apply_service_preset(ServiceModePreset::HotelFullSuite);
        assert!(s.settings.capabilities.franchise_royalties_enabled);
        s.restore_snapshot_json(&snap).unwrap();
        assert!(!s.settings.capabilities.franchise_royalties_enabled);

        // Per-outlet independence: BJ-03 defaults to Cloud Kitchen (no dine-in)
        s.select_outlet("out-west".into());
        assert!(!s.settings.capabilities.dine_in_enabled);
        assert!(s.settings.capabilities.delivery_enabled);
        // Back to BJ-01 preserves Dine-In + Takeaway
        s.select_outlet("out-main".into());
        assert!(s.settings.capabilities.dine_in_enabled);
        assert!(s.settings.capabilities.takeaway_enabled);

        // Offline order receives TMP-{CODE}-* temporary ID + UUIDv7
        s.online = false;
        let prod = s.products[0].clone();
        s.add_to_cart(&prod, None);
        // Empty mobile must be blocked on every bill
        let before_orders = s.orders.len();
        s.place_order(false);
        assert_eq!(s.orders.len(), before_orders);
        // Valid +91 default mobile succeeds and auto-queues WhatsApp share
        s.cart_customer_phone = "9876543210".into();
        s.place_order(false);
        assert_eq!(s.orders[0].customer_phone, "+919876543210");
        assert!(s.pending_whatsapp_bills.iter().any(|o| o.customer_phone == "+919876543210"));
        assert!(s.orders[0].temp_offline_id.as_deref().unwrap().starts_with("TMP-BJ01-"));
        assert_eq!(&s.orders[0].uuid[14..15], "7");

        // Shared cache key constant
        assert_eq!(crate::api_contract::menu_cache_key("out-main"), "menu:v3:out-main");

        // Polygon geofence + 150m accuracy gate
        let square = [(26.75, 83.36), (26.77, 83.36), (26.77, 83.38), (26.75, 83.38)];
        assert_eq!(crate::security::verify_polygon_geofence(26.76, 83.37, 25.0, &square), Ok(true));
        assert_eq!(crate::security::verify_polygon_geofence(26.80, 83.40, 25.0, &square), Ok(false));
        assert!(crate::security::verify_polygon_geofence(26.76, 83.37, 200.0, &square).is_err());
    }

#[test]
fn nav_history_and_back_button_across_all_apps() {
        let mut s = AppState::new();
        s.apply_app_profile(crate::app_suite::AppProfile::FounderAdminMobile);
        assert!(s.founder_hub.founder_home_open);
        assert!(!s.can_go_back(true));
        s.open_founder_tool(crate::founder::FounderTool::DailySheets);
        assert!(!s.founder_hub.founder_home_open);
        assert!(s.can_go_back(true));
        s.open_founder_tool(crate::founder::FounderTool::Agreements);
        assert!(s.navigate_back(true));
        assert_eq!(s.founder_hub.active_tool, crate::founder::FounderTool::DailySheets);
        assert!(s.navigate_back(true));
        assert!(s.founder_hub.founder_home_open);
        assert!(!s.can_go_back(true));

        s.apply_app_profile(crate::app_suite::AppProfile::StaffDashboardMobile);
        s.open_staff_tab(2);
        s.open_staff_tab(4);
        assert!(s.navigate_back(false));
        assert_eq!(s.staff_suite.staff_tab, 2);
        assert!(s.navigate_back(false));
        assert_eq!(s.staff_suite.staff_tab, 0);

        s.apply_app_profile(crate::app_suite::AppProfile::KitchenApp);
        s.kitchen_url_verified = true;
        assert!(s.can_go_back(false));
        assert!(s.navigate_back(false));
        assert!(!s.kitchen_url_verified);
    }

    #[test]
    fn quick_bill_without_details_skips_whatsapp_and_memory() {
        let mut s = AppState::new();
        let prod = s.products[0].clone();
        let before_orders = s.orders.len();
        s.cart.clear();
        s.cart_customer_phone.clear();
        s.add_to_cart(&prod, None);
        s.place_order_without_details(true);
        assert_eq!(s.orders.len(), before_orders + 1);
        assert!(s.orders[0].paid);
        assert!(s.orders[0].customer_phone.is_empty());
        assert!(s.pending_whatsapp_bills.is_empty());
        assert!(s.customer_memories.is_empty());
    }

    #[test]
    fn draft_bill_save_resume_settle_preserves_live_cart() {
        let mut s = AppState::new();
        let p0 = s.products[0].clone();
        let p1 = s.products[1].clone();
        s.cart.clear();
        s.add_to_cart(&p0, None);
        s.cart_customer_name = "Riya".into();
        s.cart_customer_phone = "9876543210".into();
        let did = s.save_cart_as_draft().expect("draft saved");
        assert!(s.cart.is_empty());
        assert_eq!(s.draft_bills.len(), 1);
        // Resume and re-save
        assert!(s.resume_draft_bill(did));
        assert_eq!(s.cart.len(), 1);
        assert_eq!(s.cart_customer_name, "Riya");
        let did2 = s.save_cart_as_draft().expect("re-saved");
        // Put another customer's item in live cart, then settle draft directly
        s.add_to_cart(&p1, None);
        let before_orders = s.orders.len();
        assert!(s.settle_draft_bill(did2, PaymentMethod::Cash));
        assert_eq!(s.orders.len(), before_orders + 1);
        assert!(s.orders[0].paid);
        assert_eq!(s.orders[0].customer_name, "Riya");
        assert!(s.draft_bills.is_empty());
        assert_eq!(s.cart.len(), 1);
        assert_eq!(s.cart[0].product_id, p1.id);
    }

    #[test]
    fn online_orders_accept_pay_deliver_and_filter() {
        let mut s = AppState::new();
        s.orders = vec![sample::orders(&s.products)[0].clone()];
        // Seeded QR order ORD-1041 starts Pending acceptance.
        assert_eq!(s.unaccepted_online_orders_count(), 1);
        let qr_id = s.online_orders()[0].id;
        let mut wa_ord = s.online_orders()[0].clone();
        wa_ord.id = 9991;
        wa_ord.uuid = "wa-test-9991".into();
        wa_ord.tracking = "WA-9991".into();
        wa_ord.is_digital_menu = false;
        wa_ord.online_source = OnlineOrderSource::WhatsApp;
        wa_ord.lifecycle.acceptance = crate::ledger_math::AcceptanceState::Pending;
        s.push_incoming_online_order(wa_ord);
        assert_eq!(s.unaccepted_online_orders_count(), 2);

        let jobs_before = s.print_queue.jobs.len();
        assert!(s.accept_online_order(qr_id));
        assert_eq!(s.unaccepted_online_orders_count(), 1);
        let accepted = s.online_orders().into_iter().find(|o| o.id == qr_id).unwrap();
        assert_eq!(accepted.stage, KdsStage::Preparing);
        assert_eq!(accepted.lifecycle.kot, crate::ledger_math::KotState::Preparing);
        assert_eq!(s.print_queue.jobs.len(), jobs_before + 1);
        s.mark_order_paid(qr_id, PaymentMethod::Upi);
        assert!(s.mark_online_order_delivered(qr_id));
        let delivered = s.online_orders().into_iter().find(|o| o.id == qr_id).unwrap();
        assert!(delivered.paid);
        assert_eq!(delivered.stage, KdsStage::Completed);
        assert_eq!(delivered.lifecycle.acceptance, crate::ledger_math::AcceptanceState::Accepted);
        assert_eq!(delivered.lifecycle.billing, crate::ledger_math::BillingState::Paid);

        assert!(s.reject_online_order(9991));
        assert_eq!(s.unaccepted_online_orders_count(), 0);
    }

    #[test]
    fn unpaid_orders_cannot_be_delivered_or_completed() {
        let mut s = AppState::new();
        s.orders = vec![sample::orders(&s.products)[0].clone()];
        let oid = s.online_orders()[0].id;
        assert!(!s.orders.iter().find(|o| o.id == oid).unwrap().paid);

        // Rule: without payment, delivery is blocked even after accepting.
        assert!(s.accept_online_order(oid));
        assert!(!s.mark_online_order_delivered(oid));
        assert_ne!(
            s.orders.iter().find(|o| o.id == oid).unwrap().stage,
            KdsStage::Completed
        );

        // KDS can advance up to Ready, but CANNOT complete/deliver while unpaid.
        if let Some(o) = s.orders.iter_mut().find(|o| o.id == oid) {
            o.stage = KdsStage::Ready;
        }
        s.advance_order(oid);
        assert_eq!(
            s.orders.iter().find(|o| o.id == oid).unwrap().stage,
            KdsStage::Ready
        );

        // Once paid, delivery succeeds cleanly.
        s.mark_order_paid(oid, PaymentMethod::Cash);
        assert!(s.mark_online_order_delivered(oid));
        assert_eq!(
            s.orders.iter().find(|o| o.id == oid).unwrap().stage,
            KdsStage::Completed
        );
    }

    #[test]
    fn attendance_capture_restricted_to_founder_admin_manager() {
        let mut s = AppState::new();
        for allowed in [Role::Founder, Role::Owner, Role::Admin, Role::Manager] {
            s.switch_role(allowed);
            assert!(s.can_capture_attendance(), "{allowed:?} should be allowed");
        }
        for denied in [Role::Accountant, Role::Auditor, Role::Biller, Role::OrderTaker, Role::Chef, Role::Employee] {
            s.switch_role(denied);
            assert!(!s.can_capture_attendance(), "{denied:?} must be blocked");
            assert!(s.prepare_face_enroll_draft().is_err());
        }
    }

    #[test]
    fn multi_branch_vs_single_branch_outlet_limits_and_permissions() {
        let mut s = AppState::new();
        // Multi-branch: Founder, Owner, Admin, Manager (HR), Accountant
        s.select_outlet("all".into());
        for multi in [Role::Founder, Role::Owner, Role::Admin, Role::Manager, Role::Accountant] {
            s.switch_role(multi);
            assert!(s.can_manage_multiple_outlets(), "{multi:?} should allow multi-branch");
            assert_eq!(s.selected_outlet_id, "all", "{multi:?} should keep multi-branch 'all' on switch");
            s.select_outlet("out-west".into());
            assert_eq!(s.selected_outlet_id, "out-west");
            s.select_outlet("all".into());
            assert_eq!(s.selected_outlet_id, "all");
            assert!(s.outlet_matches("out-north"));
        }
        // Accountant must NOT hold manage_hr
        assert!(!Role::Accountant.can("manage_hr"));
        assert!(!Role::Auditor.can("manage_ops"));

        // Single-branch limit: Auditor, Biller, OrderTaker, Chef, Employee
        s.assigned_outlet_id = "out-main".into();
        for single in [Role::Auditor, Role::Biller, Role::OrderTaker, Role::Chef, Role::Employee] {
            s.switch_role(single);
            assert!(!s.can_manage_multiple_outlets(), "{single:?} must be 1-branch limited");
            assert_eq!(s.selected_outlet_id, "out-main");
            s.select_outlet("out-west".into());
            assert_eq!(s.selected_outlet_id, "out-main");
            s.select_outlet("all".into());
            assert_eq!(s.selected_outlet_id, "out-main");
            assert!(!s.outlet_matches("out-west"));
        }
    }
}

/// Unpaid/held POS draft bill saved for later editing or settlement.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftBill {
    pub id: i64,
    pub draft_no: String,
    pub created_at: String,
    pub order_type: OrderType,
    pub table_id: Option<i64>,
    pub table_label: Option<String>,
    pub customer_name: String,
    pub customer_country_code: String,
    pub customer_phone: String,
    pub delivery_addr: String,
    pub delivery_rider: String,
    pub delivery_fee: String,
    pub coupon_code: String,
    pub discount_input: String,
    pub discount_percent: bool,
    pub tip_input: String,
    pub note: String,
    pub items: Vec<CartLine>,
    pub total_amount: f64,
}

#[cfg(not(test))]
fn default_draft_bills_path() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|h| {
            std::path::PathBuf::from(h)
                .join("Library")
                .join("Application Support")
                .join("CampusWaliCoffee")
                .join("draft_bills.json")
        })
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|d| {
            std::path::PathBuf::from(d)
                .join("CampusWaliCoffee")
                .join("draft_bills.json")
        })
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows"), not(target_os = "android")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
            .map(|d| d.join("CampusWaliCoffee").join("draft_bills.json"))
    }
    #[cfg(target_os = "android")]
    {
        None
    }
}

fn load_default_draft_bills() -> Vec<DraftBill> {
    #[cfg(test)]
    {
        Vec::new()
    }
    #[cfg(not(test))]
    {
        default_draft_bills_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Vec<DraftBill>>(&s).ok())
            .unwrap_or_default()
    }
}

fn save_default_draft_bills(drafts: &[DraftBill]) {
    #[cfg(test)]
    {
        let _ = drafts;
    }
    #[cfg(not(test))]
    {
        if let Some(path) = default_draft_bills_path() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string_pretty(drafts) {
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(tmp, path);
                }
            }
        }
    }
}
