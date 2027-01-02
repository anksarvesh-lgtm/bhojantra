//! Deny-by-default RBAC permission matrix:
//! `role -> collection -> { read, create, update, delete, allowed_read_fields, allowed_write_fields, outlet_scope }`
//!
//! Enforces:
//! - Default DENY for any unlisted role, collection, operation, or field.
//! - Co-equal Founder & Owner global access across all outlets.
//! - Admin / Manager / Accountant multi-outlet (assigned only); other roles single-outlet.
//! - Chef / KDS strips prices, totals, taxes, payment methods, and customer phone numbers.
//! - `payments` and `audit_log` are strictly APPEND-ONLY (update/delete denied for ALL roles).
//! - Owner-protected setting keys (`owner_*`, `partner_*`, `royalty_*`, `max_owners_per_outlet`)
//!   restricted strictly to Founder & Owner.

use crate::types::{Collection, Role, SyncOp, VerifiedIdentity};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutletScope {
    Global,
    Assigned,
    Denied,
}

#[derive(Debug, Clone, Copy)]
pub struct CollectionPolicy {
    pub read: bool,
    pub create: bool,
    pub update: bool,
    pub delete: bool,
    /// `None` = all fields allowed; `Some(&[...])` = strict allowlist only.
    pub allowed_read_fields: Option<&'static [&'static str]>,
    /// `None` = all non-system fields allowed; `Some(&[...])` = strict allowlist only.
    pub allowed_write_fields: Option<&'static [&'static str]>,
    pub outlet_scope: OutletScope,
}

const DENY: CollectionPolicy = CollectionPolicy {
    read: false,
    create: false,
    update: false,
    delete: false,
    allowed_read_fields: Some(&[]),
    allowed_write_fields: Some(&[]),
    outlet_scope: OutletScope::Denied,
};

/// KDS privacy projection: ZERO prices, totals, taxes, payments, or phones.
pub const CHEF_ORDER_READ_FIELDS: &[&str] = &[
    "id",
    "outlet_id",
    "order_no",
    "table_id",
    "source",
    "order_type",
    "items_json",
    "acceptance_state",
    "kot_state",
    "delivery_state",
    "confirm_started",
    "note_for_chef",
    "business_date",
    "version",
    "updated_at",
    "deleted_at",
];

pub const CHEF_ORDER_WRITE_FIELDS: &[&str] = &["kot_state", "confirm_started"];

pub const KDS_FORBIDDEN_FIELDS: &[&str] = &[
    "unit_price",
    "unit_price_paise",
    "price_paise",
    "cost_paise",
    "line_subtotal_paise",
    "line_tax_paise",
    "tax_bps",
    "sub_total",
    "subtotal_paise",
    "discount_paise",
    "taxable_paise",
    "cgst_paise",
    "sgst_paise",
    "igst_paise",
    "tax_paise",
    "tax_amount",
    "charges_paise",
    "tip_paise",
    "total_paise",
    "total_amount",
    "paid_paise",
    "paid_method",
    "payment_method",
    "customer_phone",
    "guest_phone",
    "customer_email",
    "delivery_address",
];

pub const BILLER_MENU_WRITE_FIELDS: &[&str] = &["available"];

pub const ORDER_TAKER_ORDER_WRITE_FIELDS: &[&str] = &[
    "table_id",
    "order_type",
    "items_json",
    "note_for_chef",
    "customer_name",
    "customer_phone",
];

pub const SELF_ATTENDANCE_FIELDS: &[&str] = &[
    "id",
    "outlet_id",
    "staff_id",
    "business_date",
    "check_in_at",
    "check_out_at",
    "method",
    "status",
    "note",
    "version",
    "updated_at",
];

pub const OWNER_PROTECTED_SETTING_PREFIXES: &[&str] =
    &["owner_", "partner_", "royalty_", "max_owners_per_outlet"];

pub fn is_owner_protected_setting(key: &str) -> bool {
    let k = key.trim().to_ascii_lowercase();
    OWNER_PROTECTED_SETTING_PREFIXES
        .iter()
        .any(|p| k.starts_with(p))
}

/// Authoritative deny-by-default permission lookup.
pub fn policy_for(role: Role, collection: Collection) -> CollectionPolicy {
    use Collection::*;
    use OutletScope::*;
    use Role::*;

    // Global co-equal superusers (append-only tables remain non-updatable/non-deletable!).
    if matches!(role, Founder | Owner) {
        return if collection.is_append_only() {
            CollectionPolicy {
                read: true,
                create: true,
                update: false,
                delete: false,
                allowed_read_fields: None,
                allowed_write_fields: None,
                outlet_scope: Global,
            }
        } else {
            CollectionPolicy {
                read: true,
                create: true,
                update: true,
                delete: true,
                allowed_read_fields: None,
                allowed_write_fields: None,
                outlet_scope: Global,
            }
        };
    }

    match (role, collection) {
        // ── Admin (assigned outlets, blocked from owner_* settings via setting check) ──
        (Admin, Payments) | (Admin, AuditLog) => CollectionPolicy {
            read: true,
            create: true,
            update: false,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: None,
            outlet_scope: Assigned,
        },
        (Admin, _) => CollectionPolicy {
            read: true,
            create: true,
            update: true,
            delete: true,
            allowed_read_fields: None,
            allowed_write_fields: None,
            outlet_scope: Assigned,
        },

        // ── Accountant (assigned outlets, financial read-only + audit append) ──
        (Accountant, Outlets | Menu | Orders | Payments | CashEntries | Settings | AuditLog) => {
            CollectionPolicy {
                read: true,
                create: false,
                update: false,
                delete: false,
                allowed_read_fields: None,
                allowed_write_fields: Some(&[]),
                outlet_scope: Assigned,
            }
        }

        // ── Auditor (assigned outlets, strict read-only inspection) ──
        (Auditor, Outlets | Orders | CashEntries | AuditLog) => CollectionPolicy {
            read: true,
            create: false,
            update: false,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: Some(&[]),
            outlet_scope: Assigned,
        },

        // ── Manager (assigned outlets) ──
        (Manager, Outlets) => CollectionPolicy {
            read: true,
            create: false,
            update: true,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: Some(&[
                "geofence_configured",
                "geofence_mode",
                "geo_lat",
                "geo_lng",
                "geofence_radius_m",
                "geofence_polygon_json",
                "max_gps_accuracy_m",
                "attendance_radius_m",
                "attendance_max_accuracy_m",
            ]),
            outlet_scope: Assigned,
        },
        (Manager, Menu | Tables | Orders | Inventory | CashEntries | Staff | Attendance) => {
            CollectionPolicy {
                read: true,
                create: true,
                update: true,
                delete: false,
                allowed_read_fields: None,
                allowed_write_fields: None,
                outlet_scope: Assigned,
            }
        }
        (Manager, Payments) | (Manager, AuditLog) => CollectionPolicy {
            read: true,
            create: true,
            update: false,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: None,
            outlet_scope: Assigned,
        },
        (Manager, Settings) => CollectionPolicy {
            read: true,
            create: false,
            update: false,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: Some(&[]),
            outlet_scope: Assigned,
        },

        // ── Biller / Cashier (single outlet) ──
        (Biller, Outlets | Tables | Settings) => CollectionPolicy {
            read: true,
            create: false,
            update: false,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: Some(&[]),
            outlet_scope: Assigned,
        },
        (Biller, Menu) => CollectionPolicy {
            read: true,
            create: false,
            update: true,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: Some(BILLER_MENU_WRITE_FIELDS),
            outlet_scope: Assigned,
        },
        (Biller, Orders) => CollectionPolicy {
            read: true,
            create: true,
            update: true,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: None,
            outlet_scope: Assigned,
        },
        (Biller, Payments) => CollectionPolicy {
            read: true,
            create: true,
            update: false,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: None,
            outlet_scope: Assigned,
        },
        (Biller, CashEntries) => CollectionPolicy {
            read: true,
            create: true,
            update: false,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: None,
            outlet_scope: Assigned,
        },

        // ── Order Taker / Waiter (single outlet) ──
        (OrderTaker, Outlets | Menu | Tables) => CollectionPolicy {
            read: true,
            create: false,
            update: false,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: Some(&[]),
            outlet_scope: Assigned,
        },
        (OrderTaker, Orders) => CollectionPolicy {
            read: true,
            create: true,
            update: true,
            delete: false,
            allowed_read_fields: None,
            allowed_write_fields: Some(ORDER_TAKER_ORDER_WRITE_FIELDS),
            outlet_scope: Assigned,
        },

        // ── Chef / KDS (strict price/phone/payment stripping!) ──
        (Chef, Orders) => CollectionPolicy {
            read: true,
            create: false,
            update: true,
            delete: false,
            allowed_read_fields: Some(CHEF_ORDER_READ_FIELDS),
            allowed_write_fields: Some(CHEF_ORDER_WRITE_FIELDS),
            outlet_scope: Assigned,
        },
        (Chef, Menu) => CollectionPolicy {
            read: true,
            create: false,
            update: false,
            delete: false,
            allowed_read_fields: Some(&["id", "outlet_id", "sku", "name", "category", "is_veg", "is_bar_type", "available", "version", "updated_at", "deleted_at"]),
            allowed_write_fields: Some(&[]),
            outlet_scope: Assigned,
        },

        // ── Employee / Staff Portal (own attendance + outlet read) ──
        (Employee, Outlets) => CollectionPolicy {
            read: true,
            create: false,
            update: false,
            delete: false,
            allowed_read_fields: Some(&["id", "outlet_id", "code", "name", "address", "version", "updated_at", "deleted_at"]),
            allowed_write_fields: Some(&[]),
            outlet_scope: Assigned,
        },
        (Employee, Attendance) => CollectionPolicy {
            read: true,
            create: true,
            update: false,
            delete: false,
            allowed_read_fields: Some(SELF_ATTENDANCE_FIELDS),
            allowed_write_fields: Some(SELF_ATTENDANCE_FIELDS),
            outlet_scope: Assigned,
        },

        // ── Default DENY ──
        _ => DENY,
    }
}

pub fn can_access_outlet(id: &VerifiedIdentity, outlet_id: &str) -> bool {
    let Some(role) = id.role else {
        return false;
    };
    if role.is_global() {
        return true;
    }
    id.outlets.iter().any(|o| o == outlet_id)
}

pub fn can_perform(id: &VerifiedIdentity, collection: Collection, op: SyncOp, outlet_id: &str) -> bool {
    let Some(role) = id.role else {
        return false;
    };
    let pol = policy_for(role, collection);
    let op_ok = match op {
        SyncOp::Create => pol.create,
        SyncOp::Update => pol.update && !collection.is_append_only(),
        SyncOp::Delete => pol.delete && !collection.is_append_only(),
    };
    if !op_ok {
        return false;
    }
    match pol.outlet_scope {
        OutletScope::Global => true,
        OutletScope::Assigned => id.outlets.iter().any(|o| o == outlet_id),
        OutletScope::Denied => false,
    }
}

pub fn can_read(id: &VerifiedIdentity, collection: Collection, outlet_id: &str) -> bool {
    let Some(role) = id.role else {
        return false;
    };
    let pol = policy_for(role, collection);
    if !pol.read {
        return false;
    }
    match pol.outlet_scope {
        OutletScope::Global => true,
        OutletScope::Assigned => id.outlets.iter().any(|o| o == outlet_id),
        OutletScope::Denied => false,
    }
}

/// Validates every field key in a write payload against the role's write allowlist.
pub fn validate_write_fields(
    role: Role,
    collection: Collection,
    obj: &Map<String, Value>,
) -> Result<(), &'static str> {
    let pol = policy_for(role, collection);
    // Reject forbidden identity/escalation fields in all sync payloads.
    for forbidden in ["role", "role_override", "outlets_override", "customer_uid"] {
        if obj.contains_key(forbidden) && !matches!(role, Role::Founder | Role::Owner) {
            return Err("FIELD_FORBIDDEN");
        }
    }
    if let Some(allowed) = pol.allowed_write_fields {
        for key in obj.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err("FIELD_WRITE_DENIED");
            }
        }
    }
    if collection == Collection::Settings && !role.is_superuser() {
        if let Some(k) = obj.get("setting_key").and_then(Value::as_str) {
            if is_owner_protected_setting(k) {
                return Err("OWNER_PROTECTED_SETTING");
            }
        }
    }
    Ok(())
}

/// Projects a record JSON object through the role's `allowed_read_fields` (and strips KDS secrets).
pub fn project_read_record(role: Role, collection: Collection, mut obj: Map<String, Value>) -> Map<String, Value> {
    let pol = policy_for(role, collection);
    if let Some(allowed) = pol.allowed_read_fields {
        obj.retain(|k, _| allowed.contains(&k.as_str()));
    }
    if role == Role::Chef && collection == Collection::Orders {
        for k in KDS_FORBIDDEN_FIELDS {
            obj.remove(*k);
        }
        // Also strip unit_price/price_paise inside nested items_json when present.
        if let Some(Value::String(raw_items)) = obj.get("items_json").cloned() {
            if let Ok(Value::Array(mut arr)) = serde_json::from_str::<Value>(&raw_items) {
                for item in &mut arr {
                    if let Value::Object(m) = item {
                        for f in KDS_FORBIDDEN_FIELDS {
                            m.remove(*f);
                        }
                    }
                }
                if let Ok(clean) = serde_json::to_string(&arr) {
                    obj.insert("items_json".to_owned(), Value::String(clean));
                }
            }
        }
    }
    obj
}
