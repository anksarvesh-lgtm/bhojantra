//! Unified BHOJANTRA domain models covering core POS workflows plus all
//! operational multi-outlet features (10 roles, 5 order types, 8 payment
//! modes, immutable cash reversals, CGST/SGST paise tax, GST HSN, IST schedules,
//! DEMO_MODE, and RTL/multi-language settings).

use crate::ops_models::SplitPaymentLeg;
use serde::{Deserialize, Serialize};

/// Unified role set merging store-level operational roles and
/// multi-outlet governance (`Founder` & `Owner` are co-equal all-outlet superusers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Role {
    Founder,
    Owner,
    Admin,
    Accountant,
    Auditor,
    Manager,
    Biller,
    OrderTaker,
    Chef,
    Employee,
}

impl Role {
    pub const ALL: [Role; 10] = [
        Role::Founder,
        Role::Owner,
        Role::Admin,
        Role::Accountant,
        Role::Auditor,
        Role::Manager,
        Role::Biller,
        Role::OrderTaker,
        Role::Chef,
        Role::Employee,
    ];

    pub fn id(self) -> i64 {
        match self {
            Role::Founder => 1,
            Role::Owner => 2,
            Role::Admin => 3,
            Role::Accountant => 4,
            Role::Auditor => 5,
            Role::Manager => 6,
            Role::Biller => 7,
            Role::OrderTaker => 8,
            Role::Chef => 9,
            Role::Employee => 10,
        }
    }

    pub fn rank(self) -> u8 {
        match self {
            Role::Founder | Role::Owner => 100,
            Role::Admin => 80,
            Role::Accountant => 60,
            Role::Auditor => 55,
            Role::Manager => 50,
            Role::Biller => 35,
            Role::OrderTaker => 30,
            Role::Chef => 25,
            Role::Employee => 10,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Role::Founder => "Founder",
            Role::Owner => "Owner",
            Role::Admin => "Admin",
            Role::Accountant => "Accountant",
            Role::Auditor => "Auditor",
            Role::Manager => "Manager",
            Role::Biller => "Biller",
            Role::OrderTaker => "Order Taker",
            Role::Chef => "Chef (KDS)",
            Role::Employee => "Employee",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            Role::Founder => "FOUNDER",
            Role::Owner => "OWNER",
            Role::Admin => "ADMIN",
            Role::Accountant => "ACCT",
            Role::Auditor => "AUDIT",
            Role::Manager => "MGR",
            Role::Biller => "BILLER",
            Role::OrderTaker => "TAKER",
            Role::Chef => "KDS",
            Role::Employee => "STAFF",
        }
    }

    /// 2FA mandatory for all roles except Waiter (`OrderTaker`) and Kitchen (`Chef`).
    pub fn requires_2fa(self) -> bool {
        !matches!(self, Role::OrderTaker | Role::Chef)
    }

    /// Co-equal Founder/Owner have unrestricted all-outlet access.
    pub fn is_global_access(self) -> bool {
        matches!(self, Role::Founder | Role::Owner)
    }

    /// Only Founder, Owner, Admin, Manager (HR), and Accountant may handle
    /// one or more branches/outlets. All other staff are limited to 1 branch.
    pub fn can_handle_multiple_outlets(self) -> bool {
        matches!(
            self,
            Role::Founder | Role::Owner | Role::Admin | Role::Manager | Role::Accountant
        )
    }

    pub fn permissions(self) -> &'static [&'static str] {
        match self {
            Role::Founder | Role::Owner => &["*"],
            Role::Admin => &[
                "dashboard_access", "manage_sales", "pos_portal", "order_checkout",
                "apply_discount", "kitchen_portal", "manage_food_items", "manage_food_categories",
                "manage_service_tables", "overall_sale_report", "overall_expense_report",
                "tax_report", "expense_report", "stock_alerts", "expiry_alerts",
                "cashbooks_report", "manage_reservations", "manage_inventory",
                "manage_hr", "manage_ops", "manage_comms", "manage_backups",
            ],
            Role::Accountant => &[
                "dashboard_access", "overall_sale_report", "overall_expense_report",
                "tax_report", "expense_report", "cashbooks_report", "manage_finance",
                "manage_franchise",
            ],
            Role::Auditor => &[
                "dashboard_access", "overall_sale_report", "tax_report",
                "cashbooks_report",
            ],
            Role::Manager => &[
                "dashboard_access", "manage_sales", "pos_portal", "order_checkout",
                "apply_discount", "kitchen_portal", "manage_food_items", "manage_food_categories",
                "manage_service_tables", "overall_sale_report", "overall_expense_report",
                "tax_report", "expense_report", "stock_alerts", "expiry_alerts",
                "cashbooks_report", "manage_reservations", "manage_inventory",
                "manage_hr", "manage_ops",
            ],
            Role::Biller => &["pos_portal", "order_checkout", "cashbooks_report"],
            Role::OrderTaker => &["pos_portal", "manage_service_tables"],
            Role::Chef => &["kitchen_portal"],
            Role::Employee => &["staff_portal"],
        }
    }

    pub fn can(self, permission: &str) -> bool {
        self.is_global_access() || self.permissions().contains(&permission)
    }

    pub fn can_approve_cash(self) -> bool {
        matches!(self, Role::Founder | Role::Owner | Role::Admin | Role::Manager)
    }

    pub fn can_reverse_payment(self) -> bool {
        matches!(self, Role::Founder | Role::Owner | Role::Admin | Role::Manager)
    }

    pub fn can_lock_period(self) -> bool {
        matches!(self, Role::Founder | Role::Owner | Role::Accountant)
    }

    pub fn can_manage_backups(self) -> bool {
        matches!(self, Role::Founder | Role::Owner | Role::Admin)
    }

    pub fn is_super(self) -> bool {
        matches!(self, Role::Founder | Role::Owner | Role::Admin)
    }
}

/// All 5 unified order types. Delivery keeps legacy API key `"dilivery"` for backend parity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrderType {
    Dining,
    Takeaway,
    Pickup,
    Delivery,
    RoomService,
}

impl OrderType {
    pub const ALL: [OrderType; 5] = [
        OrderType::Dining,
        OrderType::Takeaway,
        OrderType::Pickup,
        OrderType::Delivery,
        OrderType::RoomService,
    ];

    pub fn api_key(self) -> &'static str {
        match self {
            OrderType::Dining => "dining",
            OrderType::Takeaway => "takeaway",
            OrderType::Pickup => "pickup",
            OrderType::Delivery => "dilivery",
            OrderType::RoomService => "roomservice",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            OrderType::Dining => "Dining",
            OrderType::Takeaway => "Takeaway",
            OrderType::Pickup => "Pickup",
            OrderType::Delivery => "Delivery",
            OrderType::RoomService => "Room Service",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KdsStage {
    New,
    Preparing,
    Ready,
    Completed,
}

impl KdsStage {
    pub fn label(self) -> &'static str {
        match self {
            KdsStage::New => "New",
            KdsStage::Preparing => "Preparing",
            KdsStage::Ready => "Ready",
            KdsStage::Completed => "Completed",
        }
    }

    pub fn next(self) -> Option<KdsStage> {
        match self {
            KdsStage::New => Some(KdsStage::Preparing),
            KdsStage::Preparing => Some(KdsStage::Ready),
            KdsStage::Ready => Some(KdsStage::Completed),
            KdsStage::Completed => None,
        }
    }

    pub fn prev(self) -> Option<KdsStage> {
        match self {
            KdsStage::New => None,
            KdsStage::Preparing => Some(KdsStage::New),
            KdsStage::Ready => Some(KdsStage::Preparing),
            KdsStage::Completed => Some(KdsStage::Ready),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KdsQueueFilter {
    All,
    Kitchen,
    Bar,
}

/// All 8 payment modes across both repos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PaymentMethod {
    Cash,
    Upi,
    Card,
    Wallet,
    Swiggy,
    Zomato,
    Credit,
    Other,
}

impl PaymentMethod {
    pub const ALL: [PaymentMethod; 8] = [
        PaymentMethod::Cash,
        PaymentMethod::Upi,
        PaymentMethod::Card,
        PaymentMethod::Wallet,
        PaymentMethod::Swiggy,
        PaymentMethod::Zomato,
        PaymentMethod::Credit,
        PaymentMethod::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            PaymentMethod::Cash => "Cash",
            PaymentMethod::Upi => "UPI",
            PaymentMethod::Card => "Card",
            PaymentMethod::Wallet => "Wallet",
            PaymentMethod::Swiggy => "Swiggy",
            PaymentMethod::Zomato => "Zomato",
            PaymentMethod::Credit => "Credit",
            PaymentMethod::Other => "Other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeriodFilter {
    Today,
    ThisMonth,
    ThisYear,
}

impl PeriodFilter {
    pub const ALL: [PeriodFilter; 3] = [PeriodFilter::Today, PeriodFilter::ThisMonth, PeriodFilter::ThisYear];

    pub fn label(self) -> &'static str {
        match self {
            PeriodFilter::Today => "Today",
            PeriodFilter::ThisMonth => "This Month",
            PeriodFilter::ThisYear => "This Year",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaxRule {
    pub id: i64,
    pub title: String,
    pub rate: f64,
    pub is_vat: bool,
    pub is_fixed: bool,
    pub is_included: bool,
}

impl Default for TaxRule {
    fn default() -> Self {
        Self {
            id: 1,
            title: "GST 5%".into(),
            rate: 5.0,
            is_vat: true,
            is_fixed: false,
            is_included: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModifierOption {
    pub id: i64,
    pub title: String,
    pub price: f64,
    pub cost: f64,
    pub qty: i32,
    pub checked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Category {
    pub id: i64,
    pub name: String,
    pub accent_rgb: [u8; 3],
    pub item_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProductVariant {
    pub id: i64,
    pub name: String,
    pub price: f64,
    pub cost: f64,
    pub sku: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Product {
    pub id: i64,
    pub uuid: String,
    pub sku: String,
    pub hsn_code: String,
    pub category_id: i64,
    pub name: String,
    pub description: String,
    pub price: f64,
    pub cost: f64,
    pub is_veg: bool,
    pub is_bar_type: bool,
    pub is_bestseller: bool,
    pub available: bool,
    pub in_stock: i32,
    #[serde(default)]
    pub image_path: String,
    pub tax_rule: TaxRule,
    pub variants: Vec<ProductVariant>,
    pub modifiers: Vec<ModifierOption>,
    pub tint_rgb: [u8; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CartLine {
    pub line_id: u64,
    pub product_id: i64,
    pub variant_name: Option<String>,
    pub name: String,
    pub sku: String,
    pub unit_price: f64,
    pub unit_cost: f64,
    pub qty: i32,
    pub modifiers: Vec<ModifierOption>,
    pub note: String,
    pub is_ready: bool,
    pub is_bar_type: bool,
    pub tax_rule: TaxRule,
    pub sub_total: f64,
    pub sub_total_before_tax: f64,
    pub tax_amount: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceTable {
    pub id: i64,
    pub outlet_id: String,
    pub title: String,
    pub seats: u8,
    pub active: bool,
    pub is_booked: bool,
    pub seating_pin: Option<String>,
    pub qr_token: String,
    pub started_label: Option<String>,
    pub failed_attempts: u8,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomReservation {
    pub id: i64,
    pub outlet_id: String,
    pub tracking: String,
    pub room_name: String,
    pub guest_name: String,
    pub guest_phone: String,
    pub slot_label: String,
    pub source: String,
    pub status: String,
    pub checked_in: bool,
    pub deposit: f64,
    pub balance: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderRecord {
    pub id: i64,
    pub uuid: String,
    pub outlet_id: String,
    pub tracking: String,
    pub kot_no: String,
    pub order_type: OrderType,
    pub table_id: Option<i64>,
    pub table_label: Option<String>,
    pub pickup_point: Option<String>,
    pub delivery_address: Option<String>,
    pub delivery_rider: Option<String>,
    pub delivery_fee: f64,
    pub coupon_code: Option<String>,
    pub customer_name: String,
    #[serde(default)]
    pub customer_phone: String,
    pub chef_name: Option<String>,
    pub items: Vec<CartLine>,
    pub discount_rate: f64,
    pub discount_is_percent: bool,
    pub tip_amount: f64,
    pub tax_rule: TaxRule,
    pub total_amount: f64,
    pub tax_amount: f64,
    pub refunded_amount: f64,
    pub note_for_chef: String,
    pub stage: KdsStage,
    pub paid: bool,
    pub voided: bool,
    pub payment_method: Option<PaymentMethod>,
    pub split_payments: Vec<SplitPaymentLeg>,
    pub razorpay_verified: bool,
    pub elapsed_minutes: u32,
    pub is_digital_menu: bool,
    #[serde(default)]
    pub online_source: OnlineOrderSource,
    #[serde(default)]
    pub lifecycle: crate::ledger_math::OrderLifecycle,
    #[serde(default)]
    pub temp_offline_id: Option<String>,
}

/// Origin channel for an order (backwards-compatible via `#[serde(default)]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum OnlineOrderSource {
    #[default]
    WalkIn,
    QrMenu,
    WhatsApp,
    Online,
}

impl OnlineOrderSource {
    pub fn label(self) -> &'static str {
        match self {
            OnlineOrderSource::WalkIn => "POS",
            OnlineOrderSource::QrMenu => "QR Menu",
            OnlineOrderSource::WhatsApp => "WhatsApp",
            OnlineOrderSource::Online => "Online",
        }
    }
}

/// Filter chips for the POS Online Orders section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum OnlineOrderFilter {
    #[default]
    All,
    New,
    Accepted,
    Paid,
    Delivered,
}

impl OnlineOrderFilter {
    pub const ALL: [OnlineOrderFilter; 5] = [
        OnlineOrderFilter::All,
        OnlineOrderFilter::New,
        OnlineOrderFilter::Accepted,
        OnlineOrderFilter::Paid,
        OnlineOrderFilter::Delivered,
    ];

    pub fn label(self) -> &'static str {
        match self {
            OnlineOrderFilter::All => "All",
            OnlineOrderFilter::New => "New",
            OnlineOrderFilter::Accepted => "Accepted",
            OnlineOrderFilter::Paid => "Paid",
            OnlineOrderFilter::Delivered => "Delivered",
        }
    }
}

impl OrderRecord {
    pub fn is_online_order(&self) -> bool {
        self.is_digital_menu
            || matches!(
                self.online_source,
                OnlineOrderSource::QrMenu | OnlineOrderSource::WhatsApp | OnlineOrderSource::Online
            )
    }

    pub fn online_source_label(&self) -> &'static str {
        if self.online_source != OnlineOrderSource::WalkIn {
            self.online_source.label()
        } else if self.is_digital_menu {
            "QR Menu"
        } else {
            "POS"
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CashEntryKind {
    OpeningFloat,
    OtherCashIn,
    Expense,
    Refund,
    BankDeposit,
    Reversal,
}

impl CashEntryKind {
    pub fn label(self) -> &'static str {
        match self {
            CashEntryKind::OpeningFloat => "Opening Float",
            CashEntryKind::OtherCashIn => "Other Cash In",
            CashEntryKind::Expense => "Expense",
            CashEntryKind::Refund => "Refund",
            CashEntryKind::BankDeposit => "Bank Deposit",
            CashEntryKind::Reversal => "Reversal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Rejected,
    Reversed,
}

impl ApprovalStatus {
    pub fn label(self) -> &'static str {
        match self {
            ApprovalStatus::Pending => "Pending",
            ApprovalStatus::Approved => "Approved",
            ApprovalStatus::Rejected => "Rejected",
            ApprovalStatus::Reversed => "Reversed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CashEntry {
    pub id: i64,
    pub time: String,
    pub kind: CashEntryKind,
    pub category: String,
    pub amount: f64,
    pub paid_to: String,
    pub reason: String,
    pub entered_by: String,
    pub status: ApprovalStatus,
    pub reverses_entry_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CashBookState {
    pub is_open: bool,
    pub day_locked: bool,
    pub register_code: String,
    pub opened_at: String,
    pub opening_float: f64,
    pub cash_sales: f64,
    pub card_sales: f64,
    pub upi_sales: f64,
    pub swiggy_sales: f64,
    pub zomato_sales: f64,
    pub wallet_sales: f64,
    pub counted_cash_input: String,
    pub variance_note: String,
    pub entries: Vec<CashEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffTask {
    pub id: i64,
    pub outlet_id: String,
    pub title: String,
    pub due: String,
    pub category: String,
    pub assigned_role: String,
    pub completed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeaveRequest {
    pub id: i64,
    pub outlet_id: String,
    pub employee_name: String,
    pub from_date: String,
    pub to_date: String,
    pub days: u8,
    pub leave_type: String,
    pub reason: String,
    pub status: ApprovalStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockAlert {
    pub id: i64,
    pub outlet_id: String,
    pub ingredient: String,
    pub current_qty: String,
    pub alert_qty: String,
    pub status: &'static str,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRecord {
    pub name: String,
    pub kind: String,
    pub size: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrinterProfile {
    pub name: String,
    pub transport: String,
    pub connection: String,
    pub paper_size: String,
    pub auto_print: bool,
    pub display_logo: bool,
    pub open_drawer_on_cash: bool,
    pub online: bool,
}

/// Quick business-model presets for Onboarding and Manager Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServiceModePreset {
    DineInOnly,
    TakeawayOnly,
    DineInAndTakeaway,
    CloudKitchen,
    CafeAndBar,
    HotelFullSuite,
}

impl ServiceModePreset {
    pub const ALL: [ServiceModePreset; 6] = [
        ServiceModePreset::DineInOnly,
        ServiceModePreset::TakeawayOnly,
        ServiceModePreset::DineInAndTakeaway,
        ServiceModePreset::CloudKitchen,
        ServiceModePreset::CafeAndBar,
        ServiceModePreset::HotelFullSuite,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ServiceModePreset::DineInOnly => "Dine-In Only",
            ServiceModePreset::TakeawayOnly => "Takeaway / QSR",
            ServiceModePreset::DineInAndTakeaway => "Dine-In + Takeaway",
            ServiceModePreset::CloudKitchen => "Cloud Kitchen",
            ServiceModePreset::CafeAndBar => "Cafe & Bar",
            ServiceModePreset::HotelFullSuite => "Hotel + Full Suite",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            ServiceModePreset::DineInOnly => "Tables, seating PIN, QR menu & table service only",
            ServiceModePreset::TakeawayOnly => "Fast counter billing, pickup window & no floor tables",
            ServiceModePreset::DineInAndTakeaway => "Both dining tables and quick counter takeaway",
            ServiceModePreset::CloudKitchen => "Delivery, aggregators, KDS & stock focus (no tables)",
            ServiceModePreset::CafeAndBar => "Dine-in, takeaway, bar station, QR menu & tips",
            ServiceModePreset::HotelFullSuite => "Every module ON including guest rooms & franchise",
        }
    }
}

/// Complete opt-in / opt-out capability matrix shared across Onboarding,
/// Manager Settings, and runtime UI gating on Android, Windows, and macOS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutletCapabilities {
    // 1. Service Channels & Order Types (invariant: >= 1 stays enabled)
    pub dine_in_enabled: bool,
    pub takeaway_enabled: bool,
    pub pickup_points_enabled: bool,
    pub delivery_enabled: bool,
    pub room_service_enabled: bool,

    // 2. Floor, Reservations & Self-Ordering
    pub tables_floor_plan_enabled: bool,
    pub table_seating_pin_enabled: bool,
    pub qr_digital_menu_enabled: bool,
    pub qr_email_otp_enabled: bool,
    pub guest_rooms_enabled: bool,

    // 3. Kitchen & Bar Operations
    pub kds_enabled: bool,
    pub bar_station_enabled: bool,
    pub course_fire_waiter_slip_enabled: bool,
    pub thermal_printing_enabled: bool,
    pub auto_86_valve_enabled: bool,

    // 4. Billing, Payments & Tax
    pub cashbooks_enabled: bool,
    pub split_bill_merge_enabled: bool,
    pub tips_enabled: bool,
    pub coupons_discounts_enabled: bool,
    pub online_payments_enabled: bool,
    pub aggregators_enabled: bool,
    pub gst_cgst_sgst_enabled: bool,

    // 5. Inventory, Finance & Multi-Outlet
    pub inventory_recipes_enabled: bool,
    pub suppliers_po_enabled: bool,
    pub stock_transfers_enabled: bool,
    pub finance_accounting_enabled: bool,
    pub franchise_royalties_enabled: bool,

    // 6. Staff, Security & Integrations
    pub attendance_qr_geo_enabled: bool,
    pub hr_payroll_enabled: bool,
    pub staff_onboarding_kyc_enabled: bool,
    pub totp_2fa_enabled: bool,
    pub email_sms_receipts_enabled: bool,
    /// Desktop-only messaging gateway (always excluded at runtime on Android).
    pub messaging_gateway_enabled: bool,
    pub sheets_sync_enabled: bool,
}

impl Default for OutletCapabilities {
    fn default() -> Self {
        Self {
            dine_in_enabled: true,
            takeaway_enabled: true,
            pickup_points_enabled: true,
            delivery_enabled: true,
            room_service_enabled: true,

            tables_floor_plan_enabled: true,
            table_seating_pin_enabled: true,
            qr_digital_menu_enabled: true,
            qr_email_otp_enabled: true,
            guest_rooms_enabled: true,

            kds_enabled: true,
            bar_station_enabled: true,
            course_fire_waiter_slip_enabled: true,
            thermal_printing_enabled: true,
            auto_86_valve_enabled: true,

            cashbooks_enabled: true,
            split_bill_merge_enabled: true,
            tips_enabled: true,
            coupons_discounts_enabled: true,
            // Strict Pay-at-Outlet default until opted in per outlet.
            online_payments_enabled: false,
            aggregators_enabled: true,
            gst_cgst_sgst_enabled: true,

            inventory_recipes_enabled: true,
            suppliers_po_enabled: true,
            stock_transfers_enabled: true,
            finance_accounting_enabled: true,
            franchise_royalties_enabled: true,

            attendance_qr_geo_enabled: true,
            hr_payroll_enabled: true,
            staff_onboarding_kyc_enabled: true,
            totp_2fa_enabled: true,
            email_sms_receipts_enabled: true,
            messaging_gateway_enabled: !cfg!(target_os = "android"),
            sheets_sync_enabled: true,
        }
    }
}

impl OutletCapabilities {
    pub fn apply_preset(&mut self, preset: ServiceModePreset) {
        match preset {
            ServiceModePreset::DineInOnly => {
                self.dine_in_enabled = true;
                self.takeaway_enabled = false;
                self.pickup_points_enabled = false;
                self.delivery_enabled = false;
                self.room_service_enabled = false;
                self.tables_floor_plan_enabled = true;
                self.table_seating_pin_enabled = true;
                self.qr_digital_menu_enabled = true;
                self.guest_rooms_enabled = false;
                self.kds_enabled = true;
                self.course_fire_waiter_slip_enabled = true;
                self.split_bill_merge_enabled = true;
                self.aggregators_enabled = false;
                self.franchise_royalties_enabled = false;
            }
            ServiceModePreset::TakeawayOnly => {
                self.dine_in_enabled = false;
                self.takeaway_enabled = true;
                self.pickup_points_enabled = true;
                self.delivery_enabled = false;
                self.room_service_enabled = false;
                self.tables_floor_plan_enabled = false;
                self.table_seating_pin_enabled = false;
                self.qr_digital_menu_enabled = true;
                self.guest_rooms_enabled = false;
                self.kds_enabled = true;
                self.course_fire_waiter_slip_enabled = false;
                self.split_bill_merge_enabled = false;
                self.aggregators_enabled = false;
            }
            ServiceModePreset::DineInAndTakeaway => {
                self.dine_in_enabled = true;
                self.takeaway_enabled = true;
                self.pickup_points_enabled = true;
                self.delivery_enabled = false;
                self.room_service_enabled = false;
                self.tables_floor_plan_enabled = true;
                self.table_seating_pin_enabled = true;
                self.qr_digital_menu_enabled = true;
                self.guest_rooms_enabled = false;
                self.kds_enabled = true;
                self.course_fire_waiter_slip_enabled = true;
                self.split_bill_merge_enabled = true;
                self.aggregators_enabled = false;
            }
            ServiceModePreset::CloudKitchen => {
                self.dine_in_enabled = false;
                self.takeaway_enabled = true;
                self.pickup_points_enabled = true;
                self.delivery_enabled = true;
                self.room_service_enabled = false;
                self.tables_floor_plan_enabled = false;
                self.table_seating_pin_enabled = false;
                self.qr_digital_menu_enabled = false;
                self.qr_email_otp_enabled = false;
                self.guest_rooms_enabled = false;
                self.kds_enabled = true;
                self.course_fire_waiter_slip_enabled = false;
                self.split_bill_merge_enabled = false;
                self.tips_enabled = false;
                self.aggregators_enabled = true;
                self.inventory_recipes_enabled = true;
                self.suppliers_po_enabled = true;
            }
            ServiceModePreset::CafeAndBar => {
                self.dine_in_enabled = true;
                self.takeaway_enabled = true;
                self.pickup_points_enabled = true;
                self.delivery_enabled = true;
                self.room_service_enabled = false;
                self.tables_floor_plan_enabled = true;
                self.table_seating_pin_enabled = true;
                self.qr_digital_menu_enabled = true;
                self.guest_rooms_enabled = false;
                self.kds_enabled = true;
                self.bar_station_enabled = true;
                self.tips_enabled = true;
                self.coupons_discounts_enabled = true;
                self.aggregators_enabled = true;
            }
            ServiceModePreset::HotelFullSuite => {
                *self = Self::default();
            }
        }
        #[cfg(target_os = "android")]
        {
            self.messaging_gateway_enabled = false;
        }
    }

    pub fn is_order_type_enabled(&self, ot: OrderType) -> bool {
        match ot {
            OrderType::Dining => self.dine_in_enabled,
            OrderType::Takeaway => self.takeaway_enabled,
            OrderType::Pickup => self.pickup_points_enabled,
            OrderType::Delivery => self.delivery_enabled,
            OrderType::RoomService => self.room_service_enabled && self.guest_rooms_enabled,
        }
    }

    pub fn enabled_order_types_count(&self) -> usize {
        OrderType::ALL
            .into_iter()
            .filter(|ot| self.is_order_type_enabled(*ot))
            .count()
    }

    pub fn first_enabled_order_type(&self) -> OrderType {
        OrderType::ALL
            .into_iter()
            .find(|ot| self.is_order_type_enabled(*ot))
            .unwrap_or(OrderType::Takeaway)
    }

    /// Toggles an order type while preventing the user from disabling the very last one.
    pub fn set_order_type_enabled(&mut self, ot: OrderType, enabled: bool) -> bool {
        if !enabled && self.is_order_type_enabled(ot) && self.enabled_order_types_count() <= 1 {
            return false;
        }
        match ot {
            OrderType::Dining => {
                self.dine_in_enabled = enabled;
                self.tables_floor_plan_enabled = enabled;
                if !enabled {
                    self.table_seating_pin_enabled = false;
                }
            }
            OrderType::Takeaway => self.takeaway_enabled = enabled,
            OrderType::Pickup => self.pickup_points_enabled = enabled,
            OrderType::Delivery => self.delivery_enabled = enabled,
            OrderType::RoomService => {
                self.room_service_enabled = enabled;
                self.guest_rooms_enabled = enabled;
            }
        }
        true
    }

    pub fn is_payment_method_enabled(&self, pm: PaymentMethod) -> bool {
        match pm {
            PaymentMethod::Swiggy | PaymentMethod::Zomato => self.aggregators_enabled,
            _ => true,
        }
    }

    pub fn service_mode_label(&self) -> &'static str {
        match (self.dine_in_enabled, self.takeaway_enabled, self.delivery_enabled, self.room_service_enabled) {
            (true, false, false, false) => "Dine-In Only",
            (false, true, false, false) => "Takeaway Only",
            (true, true, false, false) => "Dine-In + Takeaway",
            (false, true, true, false) => "Cloud / Takeaway + Delivery",
            (true, true, true, true) => "Full Service Suite",
            _ => "Custom Mix",
        }
    }

    pub fn enabled_count(&self) -> (usize, usize) {
        let flags = [
            self.dine_in_enabled,
            self.takeaway_enabled,
            self.pickup_points_enabled,
            self.delivery_enabled,
            self.room_service_enabled,
            self.tables_floor_plan_enabled,
            self.table_seating_pin_enabled,
            self.qr_digital_menu_enabled,
            self.qr_email_otp_enabled,
            self.guest_rooms_enabled,
            self.kds_enabled,
            self.bar_station_enabled,
            self.course_fire_waiter_slip_enabled,
            self.thermal_printing_enabled,
            self.auto_86_valve_enabled,
            self.cashbooks_enabled,
            self.split_bill_merge_enabled,
            self.tips_enabled,
            self.coupons_discounts_enabled,
            self.online_payments_enabled,
            self.aggregators_enabled,
            self.gst_cgst_sgst_enabled,
            self.inventory_recipes_enabled,
            self.suppliers_po_enabled,
            self.stock_transfers_enabled,
            self.finance_accounting_enabled,
            self.franchise_royalties_enabled,
            self.attendance_qr_geo_enabled,
            self.hr_payroll_enabled,
            self.staff_onboarding_kyc_enabled,
            self.totp_2fa_enabled,
            self.email_sms_receipts_enabled,
            self.messaging_gateway_enabled && !cfg!(target_os = "android"),
            self.sheets_sync_enabled,
        ];
        (flags.iter().filter(|&&f| f).count(), flags.len())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub app_name: String,
    pub address: String,
    pub phone: String,
    pub tax_id: String,
    pub fssai_no: String,
    pub currency_symbol: String,
    pub currency_on_left: bool,
    pub item_based_tax: bool,
    pub tax_enabled: bool,
    pub gst_cgst_sgst_split: bool,
    pub cashbooks_enabled: bool,
    pub room_reservations_enabled: bool,
    pub tips_enabled: bool,
    pub digital_menu_enabled: bool,
    pub digital_menu_require_pin: bool,
    pub digital_menu_verify_email: bool,
    pub seating_pin_max_hours: u32,
    pub kds_delay_minutes: u32,
    pub kds_sound_enabled: bool,
    pub kds_pin_enabled: bool,
    pub kds_pin: String,
    pub kds_url_token: String,
    pub totp_enabled: bool,
    pub totp_secret: String,
    #[serde(default)]
    pub totp_verified: bool,
    pub active_lang: String,
    pub rtl_enabled: bool,
    pub demo_mode: bool,
    pub reduced_motion: bool,
    pub glass_intensity: f32,
    pub default_tax: TaxRule,
    pub printer: PrinterProfile,
    #[serde(default)]
    pub capabilities: OutletCapabilities,
}
