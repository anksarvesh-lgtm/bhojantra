//! Shared pure-Rust domain layer for BHOJANTRA native apps
//! (Android, Windows, macOS). Provides core POS workflows plus multi-outlet
//! operational modules (HR, attendance QR, geofence, payroll, onboarding,
//! finance, franchise, inter-outlet stock transfers, thermal printing,
//! PDF invoices, TOTP 2FA, payment webhook HMAC, IST clock, and exact
//! CGST/SGST paise math).

pub mod api_contract;
pub mod app_suite;
pub mod attendance_qr;
pub mod bill_template;
pub mod brand;
pub mod cloud_sync;
pub mod customer_memory;
pub mod erp_phase4;
pub mod export;
pub mod face_vault;
pub mod founder;
pub mod hrms_phase4;
pub mod kiosk_lockdown;
pub mod ledger_math;
pub mod math;
pub mod models;
pub mod ops_models;
pub mod ops_phase3;
pub mod persistence;
pub mod qr;
pub mod rbac;
pub mod revenue_phase7;
pub mod sample;
pub mod security;
pub mod staff_suite;
pub mod state;
pub mod sync_phase5;
pub mod xlsx_io;

pub use brand::{APP_NAME, APP_SLUG, APP_TAGLINE, COPYRIGHT_NOTICE};
pub use ledger_math::{AcceptanceState, BillingState, KotState, OrderLifecycle};
pub use models::*;
pub use ops_models::*;
pub use rbac::RbacPolicy;
pub use state::{AppState, NavGroup, NavSection, Toast, ToastKind};
