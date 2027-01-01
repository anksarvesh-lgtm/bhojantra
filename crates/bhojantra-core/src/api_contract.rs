//! Typed BHOJANTRA API route constants covering:
//! 1. Core POS & back-office endpoints (`/api/v1/...`)
//! 2. Multi-outlet operational extensions (attendance QR, geofence, payroll,
//!    onboarding, stock transfers, suppliers, finance, franchise, print queue,
//!    realtime WS, payment webhook, email/SMS, messaging gateway, and sheets sync).

pub const API_PREFIX: &str = "/api/v1";
pub const XHR_HEADER: (&str, &str) = ("X-Requested-With", "XMLHttpRequest");

/// Single shared KV/cache key prefix (prevents writer/reader version drift).
pub const MENU_CACHE_PREFIX: &str = "menu:v3:";
pub const AUTH_CACHE_PREFIX: &str = "auth:v1:";
pub const MFA_DAY_CACHE_PREFIX: &str = "mfa_day:v1:";

pub fn menu_cache_key(outlet_id: &str) -> String {
    format!("{MENU_CACHE_PREFIX}{outlet_id}")
}

pub mod routes {
    pub const HEALTH: &str = "/api/health";
    pub const APP_CONFIG: &str = "/app-config";

    // Auth, unified sign-in, 2FA, PIN & device management
    pub const AUTH_LOGIN: &str = "/auth/login";
    pub const AUTH_LOGOUT: &str = "/auth/logout";
    pub const AUTH_LOGOUT_ALL: &str = "/auth/logout-all";
    pub const AUTH_USER: &str = "/auth/user";
    pub const AUTH_CHECK: &str = "/auth/check";
    pub const AUTH_RECOVER: &str = "/auth/recover";
    pub const AUTH_FIREBASE: &str = "/auth/firebase";
    pub const AUTH_TOTP_ENROLL: &str = "/auth/totp/enroll";
    pub const AUTH_TOTP_VERIFY: &str = "/auth/verify-2fa";
    pub const AUTH_DEVICES: &str = "/auth/devices";
    pub const AUTH_DEVICES_REVOKE: &str = "/auth/devices/revoke";
    pub const STAFF_PIN_LOGIN: &str = "/staff-pin/login";
    pub const STAFF_INVITE: &str = "/auth/staff-invite";
    pub const STAFF_REQUESTS: &str = "/staff-requests";

    // Dashboard & reports
    pub const DASHBOARD_STATES: &str = "/admin/dashboard-states";
    pub const REPORT_SALES: &str = "/admin/overall-sales-report";
    pub const REPORT_SALES_PDF: &str = "/sales-report/export.pdf";
    pub const REPORT_SALES_XLSX: &str = "/sales-report/export.xlsx";
    pub const REPORT_EXPENSES: &str = "/admin/overall-expenses-report";
    pub const REPORT_CATEGORIES: &str = "/admin/category-based-report";
    pub const REPORT_MOST_SOLD: &str = "/admin/most-sold-items.report";
    pub const REPORT_TAX: &str = "/admin/tax-report";
    pub const REPORT_STOCK_ALERTS: &str = "/admin/stock-alerts";
    pub const REPORT_EXPIRY_ALERTS: &str = "/admin/expiry-alerts";

    // POS, kitchen/KDS, KOT & printing
    pub const POS_CATEGORIES: &str = "/pos/categories";
    pub const POS_PRODUCTS: &str = "/pos/products";
    pub const POS_MODIFIERS: &str = "/pos/modifiers";
    pub const POS_TAXES: &str = "/pos/taxes";
    pub const POS_TABLES: &str = "/pos/avl-service-tables";
    pub const POS_PAYMENT_METHODS: &str = "/pos/payment-methods";
    pub const POS_PICKUP_POINTS: &str = "/admin/pickup-points";
    pub const POS_CUSTOMERS: &str = "/pos/customers";
    pub const POS_KITCHEN_ORDERS: &str = "/pos/kitchen-orders";
    pub const POS_SUBMITTED_ORDERS: &str = "/pos/get-submitted-orders";
    pub const POS_SUBMITTED_SALE: &str = "/pos/submited-sale";
    pub const POS_CHECK_IN: &str = "/pos/check-in-reservation";
    pub const KDS_BOARD: &str = "/kds/board";
    pub const KDS_LOGIN: &str = "/kds/login";
    pub const KDS_CHANGE_PIN: &str = "/kds/change-pin";
    pub const KDS_URL_GENERATE: &str = "/mo/kitchen/url/generate";
    pub const KDS_URL_REVOKE: &str = "/mo/kitchen/url/revoke";
    pub const MO_PRINTERS: &str = "/mo/printers";
    pub const MO_PRINT_JOBS: &str = "/mo/print-jobs";
    pub const REALTIME_TICKET: &str = "/realtime/ticket";
    pub const REALTIME_WS: &str = "/realtime/ws";

    // Seating PINs, digital menu & QR security
    pub fn table_seat(id: i64) -> String { format!("/pos/tables/{id}/seat") }
    pub fn table_pin(id: i64) -> String { format!("/pos/tables/{id}/pin") }
    pub fn table_pin_regenerate(id: i64) -> String { format!("/pos/tables/{id}/pin/regenerate") }
    pub fn table_close(id: i64) -> String { format!("/pos/tables/{id}/close") }
    pub const MO_QR_REGENERATE: &str = "/mo/qr/regenerate";
    pub const MO_QR_SECURITY_EVENTS: &str = "/mo/qr/security-events";
    pub const DIGITAL_MENU_OTP: &str = "/digital-menu/otp";

    pub fn pos_order_progress(uuid: &str) -> String { format!("/pos/order-progress/{uuid}") }
    pub fn pos_checkout(uuid: &str) -> String { format!("/pos/checkout/{uuid}") }
    pub fn pos_cancel(uuid: &str) -> String { format!("/pos/pos.cancel-orders/{uuid}") }

    // Cashbooks & Cash Counter
    pub const CASHBOOKS_CURRENT: &str = "/cashbooks";
    pub const ADMIN_CASHBOOKS: &str = "/admin/cash-books";
    pub const CASH_COUNTER_ENTRIES: &str = "/cash-counter/entries";
    pub const CASH_COUNTER_CLOSE: &str = "/cash-counter/close";
    pub const CASH_COUNTER_EXPORT_XLSX: &str = "/cash-counter/export.xlsx";
    pub const CASH_COUNTER_TEMPLATE_XLSX: &str = "/cash-counter/template.xlsx";
    pub fn cashbook_close(uuid: &str) -> String { format!("/cashbooks/{uuid}") }

    // Guest Rooms & Bookings
    pub const ADMIN_RESERVATIONS: &str = "/admin/guest-room-reservations";
    pub const ADMIN_ROOMS: &str = "/admin/guest-rooms";
    pub const ADMIN_BOOKING_SOURCES: &str = "/admin/booking-sources";
    pub const ADMIN_RESERVATION_STATUSES: &str = "/admin/reservation-statuses";

    // Inventory, Suppliers, Purchases, Inter-Outlet Transfers
    pub const ADMIN_INGREDIENTS: &str = "/admin/ingredients";
    pub const OPS_SUPPLIERS: &str = "/ops/stock/suppliers";
    pub const OPS_STOCK_BALANCES: &str = "/ops/stock/balances";
    pub const OPS_STOCK_MOVEMENTS: &str = "/ops/stock/movements";
    pub const OPS_STOCK_PURCHASES: &str = "/ops/stock/purchases";
    pub const OPS_STOCK_TRANSFERS: &str = "/ops/stock/transfers";

    // Accounting, Finance & Franchise
    pub const FINANCE_LEDGER: &str = "/accountant/ledger";
    pub const FINANCE_PNL: &str = "/founder/finance/pnl";
    pub const FINANCE_CASHFLOW: &str = "/founder/finance/cashflow";
    pub const FINANCE_BUDGETS: &str = "/founder/finance/budgets";
    pub const FINANCE_PAYABLES: &str = "/founder/finance/payables";
    pub const FINANCE_RECEIVABLES: &str = "/founder/finance/receivables";
    pub const FINANCE_PERIOD_LOCK: &str = "/founder/finance/periods/lock";
    pub const FRANCHISE_PARTNERS: &str = "/founder/franchise/partners";
    pub const FRANCHISE_AGREEMENTS: &str = "/founder/franchise/agreements";
    pub const FRANCHISE_LEADS: &str = "/founder/franchise/leads";
    pub const FRANCHISE_ROYALTIES: &str = "/founder/franchise/royalties";

    // Attendance QR, Geofence, HR, Payroll & Onboarding
    pub const ATTENDANCE_OUTLET_QR_LIVE: &str = "/mo/attendance/outlet-qr/live";
    pub const ATTENDANCE_SCAN: &str = "/mo/attendance/outlet-qr/scan";
    pub const ATTENDANCE_GEOFENCE: &str = "/mo/geofence";
    pub const ATTENDANCE_CORRECT: &str = "/payroll/attendance/correct";
    pub const HR_SHIFTS: &str = "/ops/hr/shifts";
    pub const HR_LEAVE: &str = "/ops/hr/leave";
    pub const HR_LEAVE_LIMITS: &str = "/payroll/leave-limits";
    pub const HR_WARNINGS: &str = "/ops/hr/warnings";
    pub const PAYROLL_RUNS: &str = "/founder/payroll/runs";
    pub const ONBOARDING_SUBMIT: &str = "/onboarding/submit";
    pub const ONBOARDING_PDF: &str = "/onboarding/me/pdf";

    // Ops Tasks, Approvals, Multi-Outlet, Backups & Comms
    pub const OUTLETS: &str = "/outlets";
    pub const OPS_TASKS: &str = "/ops/tasks";
    pub const OPS_TASK_TEMPLATES: &str = "/admin/task-templates";
    pub const OWNER_APPROVALS: &str = "/owner/approvals/decide";
    pub const MANAGER_VOID_REQUESTS: &str = "/manager/void-requests";
    pub const ADMIN_BACKUPS: &str = "/admin/backups";
    pub const BACKUP_SNAPSHOT: &str = "/backup/snapshot";
    pub const BACKUP_RESTORE: &str = "/backup/restore/snapshot";
    pub const ADMIN_LOGS: &str = "/admin/activity-logs";
    pub const ADMIN_LANGUAGES: &str = "/admin/languages";
    pub const ADMIN_SETTINGS_GENERAL: &str = "/admin/setting/general";
    pub const ADMIN_SETTINGS_TAX: &str = "/admin/setting/tax";
    pub const ADMIN_SETTINGS_PRINTER: &str = "/admin/setting/printer";
    pub const ADMIN_SETTINGS_ADVANCE: &str = "/admin/setting/advance-config";
}
