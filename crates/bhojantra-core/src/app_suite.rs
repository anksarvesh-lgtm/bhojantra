//! Role-locked native app suite profiles covering the 3 Mobile apps,
//! 2 Desktop apps, and Kitchen URL-gated app — all sharing one pure-Rust core.

use crate::models::Role;
use crate::security::{ct_eq, hex_encode, sha256};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AppProfile {
    /// Combined workspace mode for local development & regression tests.
    #[default]
    FullSuite,
    /// Mobile App 1 (Android): Founder / Admin Executive Dashboard.
    FounderAdminMobile,
    /// Mobile App 2 (Android): Staff Dashboard (attendance, shifts, leaves, payslips, tasks).
    StaffDashboardMobile,
    /// Mobile App 3 (Android): Attendance QR display + Face ID + QR attendance marking.
    AttendanceMobile,
    /// Desktop App 1 (macOS / Windows): Management (Founder, Owner, Admin, Manager ONLY).
    ManagementDesktop,
    /// Desktop App 2 (macOS / Windows): Employee (Accountant, Auditor, Biller, Order Taker, Chef, Employee).
    EmployeeDesktop,
    /// Kitchen App (Android / macOS / Windows): Existing KDS unchanged, gated behind pasted Manager/Admin URL.
    KitchenApp,
}

impl AppProfile {
    pub const SUITE: [AppProfile; 6] = [
        AppProfile::FounderAdminMobile,
        AppProfile::StaffDashboardMobile,
        AppProfile::AttendanceMobile,
        AppProfile::ManagementDesktop,
        AppProfile::EmployeeDesktop,
        AppProfile::KitchenApp,
    ];

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "full" | "suite" | "all" => Some(Self::FullSuite),
            "founder" | "admin" | "founder-admin" | "founder_admin" => Some(Self::FounderAdminMobile),
            "staff" | "staff-dashboard" | "staff_dashboard" => Some(Self::StaffDashboardMobile),
            "attendance" | "qr" | "face" => Some(Self::AttendanceMobile),
            "management" | "mgmt" | "manager" => Some(Self::ManagementDesktop),
            "employee" | "emp" | "accountant" => Some(Self::EmployeeDesktop),
            "kitchen" | "kds" => Some(Self::KitchenApp),
            _ => None,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::FullSuite => "full",
            Self::FounderAdminMobile => "founder",
            Self::StaffDashboardMobile => "staff",
            Self::AttendanceMobile => "attendance",
            Self::ManagementDesktop => "management",
            Self::EmployeeDesktop => "employee",
            Self::KitchenApp => "kitchen",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::FullSuite => "Campus wali coffee",
            Self::FounderAdminMobile => "Campus wali coffee · Founder",
            Self::StaffDashboardMobile => "Campus wali coffee · Staff",
            Self::AttendanceMobile => "Campus wali coffee · Attendance",
            Self::ManagementDesktop => "Campus wali coffee · Management",
            Self::EmployeeDesktop => "Campus wali coffee · Employee",
            Self::KitchenApp => "Campus wali coffee · Kitchen",
        }
    }

    pub fn android_app_id(self) -> &'static str {
        match self {
            Self::FounderAdminMobile => "restr.agrigence.in.founder",
            Self::StaffDashboardMobile => "restr.agrigence.in.staff",
            Self::AttendanceMobile => "restr.agrigence.in.attendance",
            Self::KitchenApp => "restr.agrigence.in.kitchen",
            _ => "restr.agrigence.in",
        }
    }

    pub fn default_role(self) -> Role {
        match self {
            Self::FullSuite | Self::FounderAdminMobile | Self::ManagementDesktop => Role::Founder,
            Self::StaffDashboardMobile | Self::AttendanceMobile => Role::Employee,
            Self::EmployeeDesktop => Role::Accountant,
            Self::KitchenApp => Role::Chef,
        }
    }

    pub fn allowed_roles(self) -> &'static [Role] {
        match self {
            Self::FullSuite => &Role::ALL,
            Self::FounderAdminMobile => &[Role::Founder, Role::Owner, Role::Admin],
            Self::ManagementDesktop => &[Role::Founder, Role::Owner, Role::Admin, Role::Manager],
            Self::EmployeeDesktop => &[
                Role::Accountant,
                Role::Auditor,
                Role::Biller,
                Role::OrderTaker,
                Role::Chef,
                Role::Employee,
            ],
            Self::StaffDashboardMobile => &[
                Role::Manager,
                Role::Accountant,
                Role::Auditor,
                Role::Biller,
                Role::OrderTaker,
                Role::Chef,
                Role::Employee,
            ],
            Self::AttendanceMobile => &Role::ALL,
            Self::KitchenApp => &[Role::Chef, Role::Manager, Role::Admin, Role::Owner, Role::Founder],
        }
    }

    pub fn allows_role(self, role: Role) -> bool {
        self.allowed_roles().contains(&role)
    }

    pub fn role_rejection_message(self, role: Role) -> Option<&'static str> {
        if self.allows_role(role) {
            return None;
        }
        Some(match self {
            Self::ManagementDesktop => {
                "Management app is only for Founder, Owner, Admin, and Manager. Open the Employee desktop app."
            }
            Self::EmployeeDesktop => {
                "Employee app is for Accountant and remaining staff. Open the Management desktop app."
            }
            Self::FounderAdminMobile => {
                "Founder/Admin Dashboard app is restricted to Founder, Owner, and Admin accounts."
            }
            Self::StaffDashboardMobile => {
                "Use the Founder/Admin Dashboard app for executive global accounts."
            }
            _ => "This account role is not permitted in this app.",
        })
    }
}

/// Extracts a Kitchen URL token from pasted Manager/Admin URLs:
/// - `https://app.bhojantra.local/kds/<token>`
/// - `http://.../kds/<token>?...`
/// - `https://.../?token=<token>`
/// - or raw token `<token>` when explicitly generated (no whitespace, safe charset).
pub fn extract_kds_token_from_url(raw_input: &str) -> Option<String> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return None;
    }
    let candidate = if let Some(pos) = trimmed.find("/kds/") {
        let rest = &trimmed[pos + 5..];
        rest.split(['?', '#', '/']).next().unwrap_or("")
    } else if let Some((_, q)) = trimmed.split_once('?') {
        q.split('&')
            .find_map(|pair| {
                let (k, v) = pair.split_once('=')?;
                (k == "token" || k == "kds_token").then_some(v)
            })
            .unwrap_or("")
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return None;
    } else {
        trimmed
    };

    if candidate.len() < 8
        || candidate.len() > 128
        || !candidate
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    Some(candidate.to_owned())
}

/// Validates a pasted Kitchen URL against a list of allowed SHA-256 token hashes.
pub fn validate_kitchen_url_against_hashes(
    raw_url: &str,
    allowed_sha256_hex: &[String],
) -> Result<String, &'static str> {
    let tok = extract_kds_token_from_url(raw_url)
        .ok_or("Paste a valid Kitchen URL generated by your Manager or Admin.")?;
    let digest = hex_encode(&sha256(tok.as_bytes()));
    let matched = allowed_sha256_hex
        .iter()
        .any(|h| ct_eq(h.to_ascii_lowercase().as_bytes(), digest.as_bytes()));
    if matched {
        Ok(tok)
    } else {
        Err("Kitchen URL is invalid or revoked. Ask your Manager or Admin for a new URL.")
    }
}

/// Builds a canonical Manager/Admin-generated Kitchen URL for a token.
pub fn format_kitchen_launch_url(base_url: &str, token: &str) -> String {
    format!("{}/kds/{token}", base_url.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_and_mobile_role_gates_match_spec() {
        // Management desktop: Founder, Owner, Admin, Manager ONLY
        assert!(AppProfile::ManagementDesktop.allows_role(Role::Founder));
        assert!(AppProfile::ManagementDesktop.allows_role(Role::Owner));
        assert!(AppProfile::ManagementDesktop.allows_role(Role::Admin));
        assert!(AppProfile::ManagementDesktop.allows_role(Role::Manager));
        assert!(!AppProfile::ManagementDesktop.allows_role(Role::Accountant));
        assert!(!AppProfile::ManagementDesktop.allows_role(Role::Employee));
        assert!(AppProfile::ManagementDesktop.role_rejection_message(Role::Accountant).is_some());

        // Employee desktop: Accountant + all remaining staff (blocks Founder/Owner/Admin/Manager)
        assert!(AppProfile::EmployeeDesktop.allows_role(Role::Accountant));
        assert!(AppProfile::EmployeeDesktop.allows_role(Role::Auditor));
        assert!(AppProfile::EmployeeDesktop.allows_role(Role::Biller));
        assert!(AppProfile::EmployeeDesktop.allows_role(Role::Chef));
        assert!(AppProfile::EmployeeDesktop.allows_role(Role::Employee));
        assert!(!AppProfile::EmployeeDesktop.allows_role(Role::Founder));
        assert!(!AppProfile::EmployeeDesktop.allows_role(Role::Admin));
        assert!(!AppProfile::EmployeeDesktop.allows_role(Role::Manager));

        // Founder/Admin mobile
        assert!(AppProfile::FounderAdminMobile.allows_role(Role::Founder));
        assert!(AppProfile::FounderAdminMobile.allows_role(Role::Admin));
        assert!(!AppProfile::FounderAdminMobile.allows_role(Role::Manager));
        assert!(!AppProfile::FounderAdminMobile.allows_role(Role::Employee));
    }

    #[test]
    fn kitchen_url_gate_extracts_and_verifies_sha256_hash() {
        let tok = "kds-live-9a4e2c";
        let hashes = vec![hex_encode(&sha256(tok.as_bytes()))];
        let url = format_kitchen_launch_url("https://app.bhojantra.local", tok);
        assert_eq!(validate_kitchen_url_against_hashes(&url, &hashes).unwrap(), tok);
        assert_eq!(
            validate_kitchen_url_against_hashes("https://app.bhojantra.local/?token=kds-live-9a4e2c", &hashes).unwrap(),
            tok
        );
        assert!(validate_kitchen_url_against_hashes("https://app.bhojantra.local/kds/wrong-token", &hashes).is_err());
        assert!(validate_kitchen_url_against_hashes("https://app.bhojantra.local/no-token", &hashes).is_err());
        assert!(validate_kitchen_url_against_hashes("", &hashes).is_err());
    }
}
