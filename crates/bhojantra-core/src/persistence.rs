//! Schema-versioned, atomic app-data persistence shared across macOS, Windows,
//! Linux, and Android so **no user data is ever lost during updates or reinstalls**.
//!
//! Storage locations (strictly outside `.app` / install directories):
//! - macOS: `~/Library/Application Support/CampusWaliCoffee/app_state.json`
//! - Windows: `%APPDATA%\CampusWaliCoffee\app_state.json`
//! - Linux: `$XDG_CONFIG_HOME/CampusWaliCoffee/app_state.json`
//! - Android: host passes `context.getFilesDir()/app_state.json` via `*_at_path`
//!
//! Safety guarantees:
//! - Atomic writes (`app_state.json.tmp` -> `sync_all()` -> rotate `.bak` -> rename)
//! - Corrupt primary file automatically recovers from `app_state.json.bak`
//! - Cross-version upgrades keep an automatic pre-upgrade backup (`app_state.v<old>.bak.json`)
//! - Every field is `Option<T>` with `#[serde(default)]`, so older versions load cleanly
//!   into newer versions and new fields keep seeded defaults instead of wiping data.

use crate::brand;
use crate::customer_memory::CustomerMemory;
use crate::models::*;
use crate::ops_models::*;
use crate::rbac::RbacPolicy;
use crate::state::{AppState, DraftBill};
use bhojantra_print::PrintQueue;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const STATE_FILENAME: &str = "app_state.json";
pub const STATE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedEnvelope {
    pub schema_version: u32,
    pub app_version: String,
    pub saved_unix: u64,
    pub data: PersistedAppData,
}

/// Durable domain snapshot (excludes transient UI modals, passwords, PIN inputs, and toasts).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedAppData {
    pub settings: Option<AppSettings>,
    pub theme: Option<ThemeMode>,
    pub onboarding_completed: Option<bool>,
    pub selected_preset: Option<ServiceModePreset>,
    pub selected_outlet_id: Option<String>,
    pub user_name: Option<String>,
    pub user_email: Option<String>,
    pub active_role: Option<Role>,
    pub categories: Option<Vec<Category>>,
    pub products: Option<Vec<Product>>,
    pub coupons: Option<Vec<Coupon>>,
    pub customers: Option<Vec<Customer>>,
    pub customer_memories: Option<Vec<CustomerMemory>>,
    pub pickup_points: Option<Vec<PickupPoint>>,
    pub draft_bills: Option<Vec<DraftBill>>,
    pub outlets: Option<Vec<Outlet>>,
    pub outlet_capabilities: Option<BTreeMap<String, OutletCapabilities>>,
    pub rbac_policy: Option<RbacPolicy>,
    pub tables: Option<Vec<ServiceTable>>,
    pub guest_rooms: Option<Vec<GuestRoom>>,
    pub booking_sources: Option<Vec<BookingSource>>,
    pub reservation_statuses: Option<Vec<ReservationStatusDef>>,
    pub reservations: Option<Vec<RoomReservation>>,
    pub orders: Option<Vec<OrderRecord>>,
    pub cashbook: Option<CashBookState>,
    pub cash_closings: Option<Vec<CashDayClosing>>,
    pub expense_types: Option<Vec<ExpenseType>>,
    pub ingredients: Option<Vec<Ingredient>>,
    pub suppliers: Option<Vec<Supplier>>,
    pub stock_movements: Option<Vec<StockMovement>>,
    pub stock_transfers: Option<Vec<StockTransfer>>,
    pub purchase_orders: Option<Vec<PurchaseOrder>>,
    pub ledger: Option<Vec<LedgerEntry>>,
    pub budgets: Option<Vec<BudgetLine>>,
    pub party_invoices: Option<Vec<PartyInvoice>>,
    pub period_locks: Option<Vec<PeriodLock>>,
    pub franchise_partners: Option<Vec<FranchisePartner>>,
    pub franchise_agreements: Option<Vec<FranchiseAgreement>>,
    pub franchise_leads: Option<Vec<FranchiseLead>>,
    pub royalty_runs: Option<Vec<RoyaltyRun>>,
    pub employees: Option<Vec<EmployeeRecord>>,
    pub shift_rules: Option<Vec<ShiftRule>>,
    pub attendance_logs: Option<Vec<AttendanceRecord>>,
    pub staff_warnings: Option<Vec<StaffWarning>>,
    pub payroll_runs: Option<Vec<PayrollRun>>,
    pub onboarding_drafts: Option<Vec<OnboardingDraft>>,
    pub trusted_devices: Option<Vec<TrustedDevice>>,
    pub role_policies: Option<Vec<RolePolicy>>,
    pub task_templates: Option<Vec<TaskTemplate>>,
    pub tasks: Option<Vec<StaffTask>>,
    pub leaves: Option<Vec<LeaveRequest>>,
    pub approvals: Option<Vec<ApprovalItem>>,
    pub audit_logs: Option<Vec<AuditLogEntry>>,
    pub qr_events: Option<Vec<QrSecurityEvent>>,
    pub notifications: Option<Vec<NotificationItem>>,
    pub comms: Option<CommsConfig>,
    pub message_templates: Option<Vec<MessageTemplate>>,
    pub outbox: Option<Vec<OutboxMessage>>,
    pub languages: Option<Vec<LanguagePack>>,
    pub print_queue: Option<PrintQueue>,
    pub backups: Option<Vec<BackupRecord>>,
    pub next_id: Option<u64>,
    pub pin_seed: Option<u32>,
}

/// Platform persistent user-data folder for `app_state.json`.
pub fn default_state_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join("Library")
                .join("Application Support")
                .join("CampusWaliCoffee")
                .join(STATE_FILENAME)
        })
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|d| {
            PathBuf::from(d)
                .join("CampusWaliCoffee")
                .join(STATE_FILENAME)
        })
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows"), not(target_os = "android")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|d| d.join("CampusWaliCoffee").join(STATE_FILENAME))
    }
    #[cfg(target_os = "android")]
    {
        None
    }
}

fn sanitize_ver_tag(v: &str) -> String {
    let s: String = v
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
        .take(24)
        .collect();
    if s.is_empty() { "legacy".to_owned() } else { s }
}

impl AppState {
    pub fn snapshot_for_persistence(&self) -> PersistedEnvelope {
        PersistedEnvelope {
            schema_version: STATE_SCHEMA_VERSION,
            app_version: brand::APP_VERSION.to_owned(),
            saved_unix: Utc::now().timestamp().max(0) as u64,
            data: PersistedAppData {
                settings: Some(self.settings.clone()),
                theme: Some(self.theme),
                onboarding_completed: Some(self.onboarding_completed),
                selected_preset: Some(self.selected_preset),
                selected_outlet_id: Some(self.selected_outlet_id.clone()),
                user_name: Some(self.user_name.clone()),
                user_email: Some(self.user_email.clone()),
                active_role: Some(self.active_role),
                categories: Some(self.categories.clone()),
                products: Some(self.products.clone()),
                coupons: Some(self.coupons.clone()),
                customers: Some(self.customers.clone()),
                customer_memories: Some(self.customer_memories.clone()),
                pickup_points: Some(self.pickup_points.clone()),
                draft_bills: Some(self.draft_bills.clone()),
                outlets: Some(self.outlets.clone()),
                outlet_capabilities: Some(self.outlet_capabilities.clone()),
                rbac_policy: Some(self.rbac_policy.clone()),
                tables: Some(self.tables.clone()),
                guest_rooms: Some(self.guest_rooms.clone()),
                booking_sources: Some(self.booking_sources.clone()),
                reservation_statuses: Some(self.reservation_statuses.clone()),
                reservations: Some(self.reservations.clone()),
                orders: Some(self.orders.clone()),
                cashbook: Some(self.cashbook.clone()),
                cash_closings: Some(self.cash_closings.clone()),
                expense_types: Some(self.expense_types.clone()),
                ingredients: Some(self.ingredients.clone()),
                suppliers: Some(self.suppliers.clone()),
                stock_movements: Some(self.stock_movements.clone()),
                stock_transfers: Some(self.stock_transfers.clone()),
                purchase_orders: Some(self.purchase_orders.clone()),
                ledger: Some(self.ledger.clone()),
                budgets: Some(self.budgets.clone()),
                party_invoices: Some(self.party_invoices.clone()),
                period_locks: Some(self.period_locks.clone()),
                franchise_partners: Some(self.franchise_partners.clone()),
                franchise_agreements: Some(self.franchise_agreements.clone()),
                franchise_leads: Some(self.franchise_leads.clone()),
                royalty_runs: Some(self.royalty_runs.clone()),
                employees: Some(self.employees.clone()),
                shift_rules: Some(self.shift_rules.clone()),
                attendance_logs: Some(self.attendance_logs.clone()),
                staff_warnings: Some(self.staff_warnings.clone()),
                payroll_runs: Some(self.payroll_runs.clone()),
                onboarding_drafts: Some(self.onboarding_drafts.clone()),
                trusted_devices: Some(self.trusted_devices.clone()),
                role_policies: Some(self.role_policies.clone()),
                task_templates: Some(self.task_templates.clone()),
                tasks: Some(self.tasks.clone()),
                leaves: Some(self.leaves.clone()),
                approvals: Some(self.approvals.clone()),
                audit_logs: Some(self.audit_logs.clone()),
                qr_events: Some(self.qr_events.clone()),
                notifications: Some(self.notifications.clone()),
                comms: Some(self.comms.clone()),
                message_templates: Some(self.message_templates.clone()),
                outbox: Some(self.outbox.clone()),
                languages: Some(self.languages.clone()),
                print_queue: Some(self.print_queue.clone()),
                backups: Some(self.backups.clone()),
                next_id: Some(self.next_id),
                pin_seed: Some(self.pin_seed),
            },
        }
    }

    pub fn apply_persisted_envelope(&mut self, env: PersistedEnvelope) {
        let d = env.data;
        if let Some(v) = d.settings { self.settings = v; }
        if let Some(v) = d.theme { self.theme = v; }
        if let Some(v) = d.onboarding_completed { self.onboarding_completed = v; }
        if let Some(v) = d.selected_preset { self.selected_preset = v; }
        if let Some(v) = d.selected_outlet_id { self.selected_outlet_id = v; }
        if let Some(v) = d.user_name { self.user_name = v; }
        if let Some(v) = d.user_email { self.user_email = v; }
        if let Some(v) = d.active_role { self.active_role = v; }
        if let Some(v) = d.categories { self.categories = v; }
        if let Some(v) = d.products { self.products = v; }
        if let Some(v) = d.coupons { self.coupons = v; }
        if let Some(v) = d.customers { self.customers = v; }
        if let Some(v) = d.customer_memories { self.customer_memories = v; }
        if let Some(v) = d.pickup_points { self.pickup_points = v; }
        if let Some(v) = d.draft_bills { self.draft_bills = v; }
        if let Some(v) = d.outlets { self.outlets = v; }
        if let Some(v) = d.outlet_capabilities { self.outlet_capabilities = v; }
        if let Some(v) = d.rbac_policy { self.rbac_policy = v; }
        if let Some(v) = d.tables { self.tables = v; }
        if let Some(v) = d.guest_rooms { self.guest_rooms = v; }
        if let Some(v) = d.booking_sources { self.booking_sources = v; }
        if let Some(v) = d.reservation_statuses { self.reservation_statuses = v; }
        if let Some(v) = d.reservations { self.reservations = v; }
        if let Some(v) = d.orders { self.orders = v; }
        if let Some(v) = d.cashbook { self.cashbook = v; }
        if let Some(v) = d.cash_closings { self.cash_closings = v; }
        if let Some(v) = d.expense_types { self.expense_types = v; }
        if let Some(v) = d.ingredients { self.ingredients = v; }
        if let Some(v) = d.suppliers { self.suppliers = v; }
        if let Some(v) = d.stock_movements { self.stock_movements = v; }
        if let Some(v) = d.stock_transfers { self.stock_transfers = v; }
        if let Some(v) = d.purchase_orders { self.purchase_orders = v; }
        if let Some(v) = d.ledger { self.ledger = v; }
        if let Some(v) = d.budgets { self.budgets = v; }
        if let Some(v) = d.party_invoices { self.party_invoices = v; }
        if let Some(v) = d.period_locks { self.period_locks = v; }
        if let Some(v) = d.franchise_partners { self.franchise_partners = v; }
        if let Some(v) = d.franchise_agreements { self.franchise_agreements = v; }
        if let Some(v) = d.franchise_leads { self.franchise_leads = v; }
        if let Some(v) = d.royalty_runs { self.royalty_runs = v; }
        if let Some(v) = d.employees { self.employees = v; }
        if let Some(v) = d.shift_rules { self.shift_rules = v; }
        if let Some(v) = d.attendance_logs { self.attendance_logs = v; }
        if let Some(v) = d.staff_warnings { self.staff_warnings = v; }
        if let Some(v) = d.payroll_runs { self.payroll_runs = v; }
        if let Some(v) = d.onboarding_drafts { self.onboarding_drafts = v; }
        if let Some(v) = d.trusted_devices { self.trusted_devices = v; }
        if let Some(v) = d.role_policies { self.role_policies = v; }
        if let Some(v) = d.task_templates { self.task_templates = v; }
        if let Some(v) = d.tasks { self.tasks = v; }
        if let Some(v) = d.leaves { self.leaves = v; }
        if let Some(v) = d.approvals { self.approvals = v; }
        if let Some(v) = d.audit_logs { self.audit_logs = v; }
        if let Some(v) = d.qr_events { self.qr_events = v; }
        if let Some(v) = d.notifications { self.notifications = v; }
        if let Some(v) = d.comms { self.comms = v; }
        if let Some(v) = d.message_templates { self.message_templates = v; }
        if let Some(v) = d.outbox { self.outbox = v; }
        if let Some(v) = d.languages { self.languages = v; }
        if let Some(v) = d.print_queue { self.print_queue = v; }
        if let Some(v) = d.backups { self.backups = v; }
        if let Some(v) = d.next_id { self.next_id = v.max(self.next_id); }
        if let Some(v) = d.pin_seed { self.pin_seed = v; }
        // Guarantee a valid Base32 2FA secret exists even when migrating older snapshots.
        self.ensure_totp_secret();
    }

    /// Atomically saves state to `path` (`tmp` -> `sync_all` -> rotate `.bak` -> rename).
    pub fn save_persisted_state_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Cannot create app data dir {}: {e}", parent.display()))?;
        }
        let env = self.snapshot_for_persistence();
        let bytes = serde_json::to_vec(&env)
            .map_err(|e| format!("State serialize failed: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        let bak = path.with_extension("json.bak");
        {
            let mut f = File::create(&tmp)
                .map_err(|e| format!("Temp state write failed: {e}"))?;
            f.write_all(&bytes)
                .map_err(|e| format!("Temp state write failed: {e}"))?;
            let _ = f.sync_all();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        if path.is_file() {
            let _ = fs::copy(path, &bak);
        }
        fs::rename(&tmp, path)
            .map_err(|e| format!("Atomic state rename failed: {e}"))?;
        Ok(())
    }

    /// Loads state from `path` (automatically creating a pre-upgrade backup when
    /// `app_version` differs, and falling back to `.bak` if primary is corrupted).
    pub fn load_persisted_state_from(&mut self, path: &Path) -> Result<bool, String> {
        let bak = path.with_extension("json.bak");
        let mut parsed: Option<(PersistedEnvelope, &Path)> = None;
        if path.is_file() {
            if let Ok(b) = fs::read(path) {
                if let Ok(env) = serde_json::from_slice::<PersistedEnvelope>(&b) {
                    parsed = Some((env, path));
                }
            }
        }
        if parsed.is_none() && bak.is_file() {
            if let Ok(b) = fs::read(&bak) {
                if let Ok(env) = serde_json::from_slice::<PersistedEnvelope>(&b) {
                    parsed = Some((env, bak.as_path()));
                }
            }
        }

        let Some((env, source)) = parsed else {
            return Ok(false);
        };

        // Keep an untouched version-stamped snapshot before any upgrade overwrites state.
        if !env.app_version.is_empty() && env.app_version != brand::APP_VERSION {
            let tag = sanitize_ver_tag(&env.app_version);
            let ver_bak = path.with_file_name(format!("app_state.v{tag}.bak.json"));
            if !ver_bak.is_file() {
                let _ = fs::copy(source, &ver_bak);
            }
        }
        self.apply_persisted_envelope(env);
        Ok(true)
    }

    pub fn save_persisted_state(&self) -> Result<(), String> {
        let Some(path) = default_state_path() else {
            return Ok(());
        };
        self.save_persisted_state_to(&path)
    }

    pub fn load_persisted_state(&mut self) -> Result<bool, String> {
        let Some(path) = default_state_path() else {
            return Ok(false);
        };
        self.load_persisted_state_from(&path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_preserves_gst_2fa_onboarding_and_recovers_backup() {
        let dir = std::env::temp_dir().join(format!("bhojantra_persist_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join(STATE_FILENAME);

        let mut s = AppState::new();
        s.onboarding_completed = true;
        s.settings.tax_enabled = false;
        s.settings.totp_verified = true;
        let saved_secret = s.settings.totp_secret.clone();
        s.user_name = "Saved Owner".to_owned();
        s.save_persisted_state_to(&path).expect("first save");
        // Second save populates `.bak`.
        s.save_persisted_state_to(&path).expect("second save");

        let mut loaded = AppState::new();
        assert!(loaded.load_persisted_state_from(&path).expect("load"));
        assert!(loaded.onboarding_completed);
        assert!(!loaded.settings.tax_enabled);
        assert!(loaded.settings.totp_verified);
        assert_eq!(loaded.settings.totp_secret, saved_secret);
        assert_eq!(loaded.user_name, "Saved Owner");

        // Corrupt primary JSON -> must recover cleanly from `.bak`!
        fs::write(&path, b"{truncated-corrupt-json").unwrap();
        let mut recovered = AppState::new();
        assert!(recovered.load_persisted_state_from(&path).expect("recover from bak"));
        assert_eq!(recovered.user_name, "Saved Owner");

        // Older version JSON missing newer fields -> preserves old values + writes v0.9.0 backup!
        let old_json = br#"{"schema_version":1,"app_version":"0.9.0","saved_unix":1,"data":{"user_name":"Legacy User"}}"#;
        fs::write(&path, old_json).unwrap();
        let mut migrated = AppState::new();
        let default_prods = migrated.products.len();
        assert!(migrated.load_persisted_state_from(&path).expect("migrate legacy"));
        assert_eq!(migrated.user_name, "Legacy User");
        assert_eq!(migrated.products.len(), default_prods);
        assert!(dir.join("app_state.v0.9.0.bak.json").is_file());

        let _ = fs::remove_dir_all(&dir);
    }
}
