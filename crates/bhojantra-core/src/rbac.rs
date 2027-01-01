//! Unified RBAC policy resolving all 9 cross-module handoff discrepancies into one
//! single source of truth shared across client UI and `bhojantra-server`.

use crate::models::Role;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RbacPolicy {
    /// Aligns Manager menu editing capability across all client portals.
    pub manager_can_edit_menu: bool,
    /// Aligns Manager daily IST 2FA requirement across auth and staff account modules.
    pub manager_requires_2fa: bool,
    /// Enforces strictly outlet-scoped Admin access (Founder/Owner remain global).
    pub admin_is_outlet_scoped: bool,
}

impl Default for RbacPolicy {
    fn default() -> Self {
        Self {
            manager_can_edit_menu: true,
            manager_requires_2fa: true,
            admin_is_outlet_scoped: true,
        }
    }
}

/// Co-equal Founder & Owner rank 100; Admin 80; Accountant 50; Auditor 45; Manager 40.
pub fn role_rank(role: Role) -> u8 {
    match role {
        Role::Founder | Role::Owner => 100,
        Role::Admin => 80,
        Role::Accountant => 50,
        Role::Auditor => 45,
        Role::Manager => 40,
        Role::Biller | Role::OrderTaker | Role::Chef => 20,
        Role::Employee => 10,
    }
}

pub fn can_edit_menu(role: Role, policy: &RbacPolicy) -> bool {
    match role {
        Role::Founder | Role::Owner | Role::Admin => true,
        Role::Manager => policy.manager_can_edit_menu,
        _ => false,
    }
}

pub fn requires_daily_2fa(role: Role, policy: &RbacPolicy) -> bool {
    match role {
        Role::OrderTaker | Role::Chef => false,
        Role::Manager => policy.manager_requires_2fa,
        _ => true,
    }
}

pub fn can_access_outlet(
    role: Role,
    assigned_outlet_ids: &[String],
    target_outlet_id: &str,
    policy: &RbacPolicy,
) -> bool {
    if role.is_global_access() {
        return true;
    }
    if role == Role::Admin && !policy.admin_is_outlet_scoped {
        return true;
    }
    assigned_outlet_ids.iter().any(|id| id == target_outlet_id)
}

/// Enforces `NoSelf` approvals on cash, leave, and overrides for everyone except Founder/Owner.
pub fn can_approve_request(actor_role: Role, actor_id: &str, requester_id: &str) -> bool {
    if actor_role.is_global_access() {
        return true;
    }
    if matches!(actor_role, Role::Admin | Role::Manager) {
        return actor_id != requester_id;
    }
    false
}

/// KDS projection invariant: prices, phone numbers, and payments never reach KDS clients.
pub const KDS_FORBIDDEN_FIELDS: &[&str] = &[
    "unit_price",
    "sub_total",
    "total_amount",
    "tax_amount",
    "payment_method",
    "customer_phone",
    "guest_phone",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rbac_discrepancies_unified_and_noself_enforced() {
        let pol = RbacPolicy::default();
        assert_eq!(role_rank(Role::Founder), role_rank(Role::Owner));
        assert!(can_edit_menu(Role::Manager, &pol));
        assert!(requires_daily_2fa(Role::Manager, &pol));
        assert!(requires_daily_2fa(Role::Biller, &pol));
        assert!(requires_daily_2fa(Role::Auditor, &pol));
        assert!(requires_daily_2fa(Role::Employee, &pol));
        assert!(!requires_daily_2fa(Role::OrderTaker, &pol));
        assert!(!requires_daily_2fa(Role::Chef, &pol));

        // Admin strictly outlet-scoped by default
        let assigned = vec!["out-main".to_owned()];
        assert!(can_access_outlet(Role::Admin, &assigned, "out-main", &pol));
        assert!(!can_access_outlet(Role::Admin, &assigned, "out-west", &pol));
        assert!(can_access_outlet(Role::Founder, &[], "out-west", &pol));

        // NoSelf approvals for Admin/Manager; Founder/Owner may self-decide
        assert!(!can_approve_request(Role::Manager, "u1", "u1"));
        assert!(can_approve_request(Role::Manager, "u1", "u2"));
        assert!(can_approve_request(Role::Owner, "u1", "u1"));
    }
}
