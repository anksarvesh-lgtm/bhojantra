//! Extended BHOJANTRA operational models:
//! Outlets, Guest Rooms/Booking Sources/Statuses, Pickup Points, Suppliers,
//! Purchase Orders, Inter-Outlet Stock Transfers, Accounting/P&L/AP/AR/Budgets,
//! Franchise/Royalties, Shifts/Attendance QR/Geofence/Leave/Warnings/Payroll/
//! Onboarding, Trusted Devices, Ops Tasks, Approvals, Audit Log, Comms/Sheets,
//! and Multi-Language/RTL.

use crate::models::{ApprovalStatus, PaymentMethod, Role};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outlet {
    pub id: String,
    pub code: String,
    pub name: String,
    pub city: String,
    pub address: String,
    pub phone: String,
    pub gstin: String,
    pub fssai: String,
    pub open_hhmm: String,
    pub close_hhmm: String,
    #[serde(default)]
    pub day_cutoff_minutes: u16,
    pub lat: f64,
    pub lng: f64,
    pub geofence_radius_m: f64,
    pub qr_secret: String,
    pub qr_active: bool,
    pub is_franchise: bool,
    pub royalty_pct: f64,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PickupPoint {
    pub id: i64,
    pub outlet_id: String,
    pub name: String,
    pub address: String,
    pub phone: String,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuestRoom {
    pub id: i64,
    pub outlet_id: String,
    pub name: String,
    pub room_type: String,
    pub capacity: u8,
    pub rate_per_slot: f64,
    pub slots: Vec<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookingSource {
    pub id: i64,
    pub title: String,
    pub commission_pct: f64,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReservationStatusDef {
    pub id: i64,
    pub title: String,
    pub color_tone: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitPaymentLeg {
    pub method: PaymentMethod,
    pub amount: f64,
    pub reference: String,
    pub refunded: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QrSecurityEvent {
    pub id: u64,
    pub outlet_id: String,
    pub target: String,
    pub event: String,
    pub actor: String,
    pub time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Customer {
    pub id: i64,
    pub name: String,
    pub phone: String,
    pub email: String,
    pub visits: u32,
    pub total_spent: f64,
    pub credit_balance: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpenseType {
    pub id: i64,
    pub title: String,
    pub budget_monthly: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecipeLine {
    pub product_id: i64,
    pub ingredient_id: i64,
    pub qty_per_unit: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Coupon {
    pub code: String,
    pub pct_off: f64,
    pub max_discount: f64,
    pub min_order: f64,
    pub active: bool,
}

// ── Inventory, Suppliers, Purchases, Inter-Outlet Transfers ──────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ingredient {
    pub id: i64,
    pub outlet_id: String,
    pub name: String,
    pub unit: String,
    pub stock_qty: f64,
    pub alert_qty: f64,
    pub unit_cost: f64,
    pub expiry_date: String,
    pub batch_no: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Supplier {
    pub id: i64,
    pub name: String,
    pub contact: String,
    pub phone: String,
    pub email: String,
    pub gstin: String,
    pub payment_terms: String,
    pub payable_balance: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StockMoveKind {
    PurchaseIn,
    SaleConsume,
    Waste,
    Adjustment,
    TransferOut,
    TransferIn,
}

impl StockMoveKind {
    pub fn label(self) -> &'static str {
        match self {
            StockMoveKind::PurchaseIn => "Purchase In",
            StockMoveKind::SaleConsume => "Recipe Use",
            StockMoveKind::Waste => "Waste",
            StockMoveKind::Adjustment => "Adjustment",
            StockMoveKind::TransferOut => "Transfer Out",
            StockMoveKind::TransferIn => "Transfer In",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockMovement {
    pub id: u64,
    pub outlet_id: String,
    pub ingredient: String,
    pub kind: StockMoveKind,
    pub qty_delta: f64,
    pub unit: String,
    pub reason: String,
    pub actor: String,
    pub time: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferStatus {
    Pending,
    Dispatched,
    Received,
    Cancelled,
}

impl TransferStatus {
    pub fn label(self) -> &'static str {
        match self {
            TransferStatus::Pending => "Pending",
            TransferStatus::Dispatched => "Dispatched",
            TransferStatus::Received => "Received",
            TransferStatus::Cancelled => "Cancelled",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StockTransfer {
    pub id: u64,
    pub code: String,
    pub from_outlet: String,
    pub to_outlet: String,
    pub ingredient: String,
    pub qty: f64,
    pub unit: String,
    pub status: TransferStatus,
    pub requested_by: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PurchaseOrder {
    pub id: u64,
    pub po_number: String,
    pub outlet_id: String,
    pub supplier_name: String,
    pub item_summary: String,
    pub total_amount: f64,
    pub received: bool,
    pub date: String,
}

// ── Accounting, P&L, Budgets, AP/AR, Period Lock, Franchise ──────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub id: u64,
    pub outlet_id: String,
    pub date: String,
    pub account: String,
    pub description: String,
    pub debit: f64,
    pub credit: f64,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetLine {
    pub id: i64,
    pub outlet_id: String,
    pub category: String,
    pub monthly_budget: f64,
    pub actual_spent: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartyInvoice {
    pub id: u64,
    pub outlet_id: String,
    pub party_name: String,
    pub invoice_no: String,
    pub is_payable: bool, // true = AP, false = AR
    pub due_date: String,
    pub amount: f64,
    pub settled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeriodLock {
    pub period: String, // e.g. "2026-11"
    pub outlet_id: String,
    pub locked_by: String,
    pub locked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FranchisePartner {
    pub id: i64,
    pub name: String,
    pub company: String,
    pub city: String,
    pub phone: String,
    pub email: String,
    pub outlets_count: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FranchiseAgreement {
    pub id: i64,
    pub partner_name: String,
    pub outlet_code: String,
    pub royalty_pct: f64,
    pub start_date: String,
    pub end_date: String,
    pub days_until_expiry: i32,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FranchiseLead {
    pub id: i64,
    pub applicant: String,
    pub city: String,
    pub budget: String,
    pub phone: String,
    pub stage: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoyaltyRun {
    pub id: u64,
    pub period: String,
    pub outlet_code: String,
    pub partner_name: String,
    pub gross_sales: f64,
    pub royalty_pct: f64,
    pub royalty_due: f64,
    pub settled: bool,
}

// ── HR, Employees, Attendance QR, Geofence, Shifts, Payroll, Onboarding ──────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmployeeRecord {
    pub id: i64,
    pub emp_code: String,
    pub outlet_id: String,
    pub name: String,
    pub email: String,
    pub role: Role,
    pub pin: String,
    pub shift_name: String,
    pub monthly_salary: f64,
    pub overtime_hourly: f64,
    pub annual_leave_cap: u8,
    pub leaves_used: u8,
    pub active: bool,
    pub face_consent: bool,
    pub biometric_revoked: bool,
    pub onboarding_status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShiftRule {
    pub id: i64,
    pub name: String,
    pub start_hhmm: String,
    pub end_hhmm: String,
    pub grace_minutes: u16,
    pub half_day_hours: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttendanceRecord {
    pub id: u64,
    pub outlet_id: String,
    pub emp_code: String,
    pub employee_name: String,
    pub date: String,
    pub check_in: String,
    pub check_out: Option<String>,
    pub method: String, // "Outlet QR" / "Personal QR" / "Manager Fix"
    pub distance_m: f64,
    pub geofence_ok: bool,
    pub late: bool,
    pub correction_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffWarning {
    pub id: u64,
    pub outlet_id: String,
    pub employee_name: String,
    pub severity: String,
    pub reason: String,
    pub issued_by: String,
    pub date: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PayslipLine {
    pub emp_code: String,
    pub employee_name: String,
    pub days_present: u8,
    pub base_pay: f64,
    pub overtime_hours: f64,
    pub overtime_pay: f64,
    pub leave_deduction: f64,
    pub advance_deduction: f64,
    pub net_pay: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PayrollRun {
    pub id: u64,
    pub outlet_id: String,
    pub period: String,
    pub total_net: f64,
    pub status: ApprovalStatus,
    pub locked: bool,
    pub lines: Vec<PayslipLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnboardingDraft {
    pub id: u64,
    pub emp_code: String,
    pub full_name: String,
    pub phone: String,
    pub id_type: String,
    pub id_last4: String,
    pub bank_name: String,
    pub bank_last4: String,
    pub emergency_contact: String,
    pub face_consent: bool,
    pub policy_accepted: bool,
    pub status: ApprovalStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub owner_name: String,
    pub outlet_id: String,
    pub last_seen: String,
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RolePolicy {
    pub role: Role,
    pub permissions: Vec<String>,
}

// ── Ops Tasks, Approvals, Audit, Realtime Events ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalKind {
    VoidOrder,
    CashExpense,
    CashRefund,
    LeaveRequest,
    DeviceChange,
    StaffInvite,
    Onboarding,
    PriceOverride,
}

impl ApprovalKind {
    pub fn label(self) -> &'static str {
        match self {
            ApprovalKind::VoidOrder => "Void Order",
            ApprovalKind::CashExpense => "Cash Expense",
            ApprovalKind::CashRefund => "Cash Refund",
            ApprovalKind::LeaveRequest => "Leave",
            ApprovalKind::DeviceChange => "Device Reset",
            ApprovalKind::StaffInvite => "Staff Invite",
            ApprovalKind::Onboarding => "Onboarding",
            ApprovalKind::PriceOverride => "Price Override",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalItem {
    pub id: u64,
    pub outlet_id: String,
    pub kind: ApprovalKind,
    pub reference: String,
    pub requested_by: String,
    pub summary: String,
    pub status: ApprovalStatus,
    pub decided_by: Option<String>,
    pub time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskTemplate {
    pub id: i64,
    pub title: String,
    pub category: String,
    pub assigned_role: String,
    pub due_hhmm: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: u64,
    pub outlet_id: String,
    pub actor: String,
    pub role: String,
    pub action: String,
    pub target: String,
    pub detail: String,
    pub time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RealtimeEvent {
    pub seq: u64,
    pub outlet_id: String,
    pub topic: String,
    pub payload: String,
    pub time: String,
}

// ── Notifications, Integrations, Comms, Localization ─────────────────────────

fn default_openwa_url() -> String { "http://127.0.0.1:2785".into() }
fn default_openwa_session() -> String { "pos-whatsapp".into() }
fn default_openwa_mode() -> String { "dry_run".into() }
fn default_hrms_url() -> String { "http://127.0.0.1:8001".into() }
fn default_erpnext_url() -> String { "http://127.0.0.1:8002".into() }
fn default_adapter_company() -> String { "BHOJANTRA".into() }
fn default_adapter_cost_center() -> String { "Main - BJ".into() }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhatsAppAccount {
    pub id: String,
    pub session_name: String,
    pub display_label: String,
    pub phone_number: String,
    pub outlet_id: String,
    pub status: String, // pending_pair | qr_ready | pairing_code | connected | stopped | logged_out
    pub pairing_code: Option<String>,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommsConfig {
    pub email_provider: String, // "Brevo" | "SMTP" | "Mailgun"
    pub email_from: String,
    pub email_enabled: bool,
    pub sms_provider: String, // "Twilio" | "Vonage"
    pub sms_enabled: bool,
    pub whatsapp_enabled: bool,
    pub whatsapp_sender: String,
    #[serde(default = "default_openwa_url")]
    pub openwa_url: String,
    #[serde(default = "default_openwa_session")]
    pub openwa_session_id: String,
    #[serde(default = "default_openwa_mode")]
    pub openwa_mode: String, // "dry_run" | "openwa"
    #[serde(default)]
    pub openwa_accounts: Vec<WhatsAppAccount>,
    #[serde(default)]
    pub draft_wa_label: String,
    #[serde(default)]
    pub draft_wa_session: String,
    #[serde(default)]
    pub draft_wa_phone: String,
    #[serde(default)]
    pub hrms_enabled: bool,
    #[serde(default = "default_hrms_url")]
    pub hrms_url: String,
    #[serde(default = "default_adapter_company")]
    pub hrms_company: String,
    #[serde(default)]
    pub erpnext_enabled: bool,
    #[serde(default = "default_erpnext_url")]
    pub erpnext_url: String,
    #[serde(default = "default_adapter_company")]
    pub erpnext_company: String,
    #[serde(default = "default_adapter_cost_center")]
    pub erpnext_cost_center: String,
    pub razorpay_enabled: bool,
    pub razorpay_key_id: String,
    pub razorpay_webhook_configured: bool,
    pub sheets_sync_enabled: bool,
    pub sheets_target_name: String,
    pub sheets_last_sync: String,
    pub firebase_auth_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageTemplate {
    pub id: i64,
    pub key: String,
    pub channel: String,
    pub subject: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutboxMessage {
    pub id: u64,
    pub channel: String,
    pub recipient: String,
    pub subject: String,
    pub status: String,
    pub time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanguagePack {
    pub code: String,
    pub name: String,
    pub rtl: bool,
    pub entries: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationItem {
    pub id: u64,
    pub outlet_id: String,
    pub title: String,
    pub body: String,
    pub unread: bool,
    pub time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CashDayClosing {
    pub id: u64,
    pub outlet_id: String,
    pub date: String,
    pub opening: f64,
    pub sales: f64,
    pub expenses: f64,
    pub refunds: f64,
    pub deposits: f64,
    pub expected: f64,
    pub counted: f64,
    pub variance: f64,
    pub closed_by: String,
    pub locked: bool,
}
