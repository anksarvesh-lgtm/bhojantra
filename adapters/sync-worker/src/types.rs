//! Core shared types, role enum, collection enum, and sanitized API error model.

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const MAX_SYNC_BODY_BYTES: usize = 512 * 1024;
pub const MAX_PUBLIC_ORDER_BODY_BYTES: usize = 64 * 1024;
pub const MAX_UPLOAD_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_SYNC_BATCH_ITEMS: usize = 50;
pub const MAX_SYNC_PULL_LIMIT: u32 = 500;
pub const DEFAULT_REVOCATION_CACHE_TTL_SECS: i64 = 30;
pub const WS_TICKET_TTL_SECS: i64 = 30;
pub const R2_SIGNED_URL_TTL_SECS: i64 = 600;
pub const HANDOFF_CODE_TTL_SECS: i64 = 60;
pub const ROLE_CHOICE_TTL_SECS: i64 = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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
        Self::Founder,
        Self::Owner,
        Self::Admin,
        Self::Accountant,
        Self::Auditor,
        Self::Manager,
        Self::Biller,
        Self::OrderTaker,
        Self::Chef,
        Self::Employee,
    ];

    pub fn parse_claim(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "founder" => Some(Self::Founder),
            "owner" => Some(Self::Owner),
            "admin" => Some(Self::Admin),
            "accountant" => Some(Self::Accountant),
            "auditor" => Some(Self::Auditor),
            "manager" => Some(Self::Manager),
            "biller" | "cashier" => Some(Self::Biller),
            "order_taker" | "ordertaker" | "waiter" => Some(Self::OrderTaker),
            "chef" | "kitchen" | "kds" => Some(Self::Chef),
            "employee" | "staff" | "booking_user" => Some(Self::Employee),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Founder => "founder",
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::Accountant => "accountant",
            Self::Auditor => "auditor",
            Self::Manager => "manager",
            Self::Biller => "biller",
            Self::OrderTaker => "order_taker",
            Self::Chef => "chef",
            Self::Employee => "employee",
        }
    }

    /// Co-equal Founder & Owner access all outlets globally.
    pub fn is_global(self) -> bool {
        matches!(self, Self::Founder | Self::Owner)
    }

    /// Multi-outlet assignment allowed only for Founder, Owner, Admin, Accountant, Manager.
    pub fn can_have_multiple_outlets(self) -> bool {
        matches!(
            self,
            Self::Founder | Self::Owner | Self::Admin | Self::Accountant | Self::Manager
        )
    }

    pub fn is_superuser(self) -> bool {
        self.is_global()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Collection {
    Outlets,
    Menu,
    Tables,
    Orders,
    Payments,
    Inventory,
    CashEntries,
    Staff,
    Attendance,
    Settings,
    AuditLog,
}

impl Collection {
    pub const ALL: [Collection; 11] = [
        Self::Outlets,
        Self::Menu,
        Self::Tables,
        Self::Orders,
        Self::Payments,
        Self::Inventory,
        Self::CashEntries,
        Self::Staff,
        Self::Attendance,
        Self::Settings,
        Self::AuditLog,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "outlets" => Some(Self::Outlets),
            "menu" => Some(Self::Menu),
            "tables" => Some(Self::Tables),
            "orders" => Some(Self::Orders),
            "payments" => Some(Self::Payments),
            "inventory" => Some(Self::Inventory),
            "cash_entries" => Some(Self::CashEntries),
            "staff" => Some(Self::Staff),
            "attendance" => Some(Self::Attendance),
            "settings" => Some(Self::Settings),
            "audit_log" => Some(Self::AuditLog),
            _ => None,
        }
    }

    pub fn table_name(self) -> &'static str {
        match self {
            Self::Outlets => "outlets",
            Self::Menu => "menu",
            Self::Tables => "tables",
            Self::Orders => "orders",
            Self::Payments => "payments",
            Self::Inventory => "inventory",
            Self::CashEntries => "cash_entries",
            Self::Staff => "staff",
            Self::Attendance => "attendance",
            Self::Settings => "settings",
            Self::AuditLog => "audit_log",
        }
    }

    pub fn is_append_only(self) -> bool {
        matches!(self, Self::Payments | Self::AuditLog)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncOp {
    Create,
    Update,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifiedIdentity {
    pub uid: String,
    pub email: Option<String>,
    pub email_verified: bool,
    pub sign_in_provider: String,
    pub role: Option<Role>,
    pub outlets: Vec<String>,
    pub iat: i64,
    pub exp: i64,
}

impl VerifiedIdentity {
    pub fn is_google_verified(&self) -> bool {
        self.sign_in_provider == "google.com" && self.email_verified && self.email.is_some()
    }
}

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("unauthorized")]
    Unauthorized(&'static str),
    #[error("forbidden")]
    Forbidden(&'static str),
    #[error("not_found")]
    NotFound(&'static str),
    #[error("gone")]
    Gone(&'static str),
    #[error("bad_request")]
    BadRequest(&'static str),
    #[error("payload_too_large")]
    PayloadTooLarge,
    #[error("rate_limited")]
    RateLimited,
    #[error("conflict")]
    Conflict(&'static str),
    #[error("internal")]
    Internal(&'static str),
}

impl ApiError {
    pub fn status_code(&self) -> u16 {
        match self {
            Self::Unauthorized(_) => 401,
            Self::Forbidden(_) => 403,
            Self::NotFound(_) => 404,
            Self::Gone(_) => 410,
            Self::BadRequest(_) => 400,
            Self::PayloadTooLarge => 413,
            Self::RateLimited => 429,
            Self::Conflict(_) => 409,
            Self::Internal(_) => 500,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized(c)
            | Self::Forbidden(c)
            | Self::NotFound(c)
            | Self::Gone(c)
            | Self::BadRequest(c)
            | Self::Conflict(c)
            | Self::Internal(c) => c,
            Self::PayloadTooLarge => "PAYLOAD_TOO_LARGE",
            Self::RateLimited => "RATE_LIMITED",
        }
    }
}

/// Validates exact dynamic CORS origin match against configured `WEBSITE_ORIGINS`.
/// Note: CORS is browser UX only — never authentication.
pub fn match_cors_origin<'a>(origin: Option<&'a str>, allowed_csv: &str) -> Option<&'a str> {
    let req_origin = origin?.trim();
    if req_origin.is_empty() {
        return None;
    }
    allowed_csv
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .find(|allowed| *allowed == req_origin)
        .map(|_| req_origin)
}
