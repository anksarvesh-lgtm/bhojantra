//! BHOJANTRA Reusable Pure-Rust Cloudflare Sync Backend (`workers-rs`).
//! Zero `unsafe` code; pure-Rust domain modules test natively via `cargo test`,
//! while `wasm32-unknown-unknown` compiles the deployable Worker + `SyncHubDO`.

#![forbid(unsafe_code)]

pub mod crypto;
pub mod email;
pub mod firebase_claims;
pub mod geofence;
pub mod permissions;
pub mod pricing;
pub mod types;

#[cfg(target_arch = "wasm32")]
pub mod firebase_wasm;
#[cfg(target_arch = "wasm32")]
pub mod turnstile;
#[cfg(target_arch = "wasm32")]
pub mod worker_app;
#[cfg(target_arch = "wasm32")]
pub mod ws_hub;

#[cfg(target_arch = "wasm32")]
pub use ws_hub::SyncHubDO;

#[cfg(test)]
mod tests {
    use super::*;
    use data_encoding::BASE64URL_NOPAD;
    use serde_json::json;

    fn make_unsigned_like_jwt(header: serde_json::Value, claims: serde_json::Value) -> String {
        format!(
            "{}.{}.{}",
            BASE64URL_NOPAD.encode(header.to_string().as_bytes()),
            BASE64URL_NOPAD.encode(claims.to_string().as_bytes()),
            BASE64URL_NOPAD.encode(b"dummy-sig-bytes-for-claim-test")
        )
    }

    #[test]
    fn firebase_claims_and_fast_revocation_enforced() {
        let now = 1_767_330_000i64;
        let hdr = json!({ "alg": "RS256", "kid": "k1" });
        let good = json!({
            "iss": "https://securetoken.google.com/cwc-test",
            "aud": "cwc-test",
            "sub": "uid-123",
            "iat": now - 10,
            "exp": now + 3500,
            "email": "staff@example.com",
            "email_verified": true,
            "role": "manager",
            "outlets": ["out-1", "out-2"],
            "firebase": { "sign_in_provider": "google.com" }
        });
        let parsed = firebase_claims::parse_and_validate_claims(
            &make_unsigned_like_jwt(hdr.clone(), good.clone()),
            "cwc-test",
            now,
        )
        .expect("valid claims");
        assert_eq!(parsed.identity.role, Some(types::Role::Manager));
        assert!(parsed.identity.is_google_verified());

        // Reject wrong aud, wrong iss, expired, bad alg
        assert!(firebase_claims::parse_and_validate_claims(&make_unsigned_like_jwt(hdr.clone(), good.clone()), "other-proj", now).is_err());
        let bad_alg = json!({ "alg": "HS256", "kid": "k1" });
        assert!(firebase_claims::parse_and_validate_claims(&make_unsigned_like_jwt(bad_alg, good.clone()), "cwc-test", now).is_err());
        let expired = json!({
            "iss": "https://securetoken.google.com/cwc-test",
            "aud": "cwc-test",
            "sub": "uid-123",
            "iat": now - 4000,
            "exp": now - 10,
        });
        assert!(firebase_claims::parse_and_validate_claims(&make_unsigned_like_jwt(hdr, expired), "cwc-test", now).is_err());

        // Fast revocation checks
        let outs = vec!["out-1".to_owned(), "out-2".to_owned()];
        assert!(firebase_claims::enforce_security_cache(&parsed.identity, false, now - 100, "manager", &outs).is_ok());
        assert!(firebase_claims::enforce_security_cache(&parsed.identity, true, now - 100, "manager", &outs).is_err());
        assert!(firebase_claims::enforce_security_cache(&parsed.identity, false, now, "manager", &outs).is_err());
        assert!(firebase_claims::enforce_security_cache(&parsed.identity, false, now - 100, "biller", &outs).is_err());
        assert!(firebase_claims::enforce_security_cache(&parsed.identity, false, now - 100, "manager", &["out-1".to_owned()]).is_err());

        // Staging account allowlist
        assert!(firebase_claims::check_staging_allowlist("staging", "a@b.com", Some("x@b.com")).is_err());
        assert!(firebase_claims::check_staging_allowlist("staging", "a@b.com", Some("a@b.com")).is_ok());
        assert!(firebase_claims::check_staging_allowlist("production", "a@b.com", Some("x@b.com")).is_ok());
    }

    #[test]
    fn rbac_isolation_append_only_and_kds_field_stripping() {
        use types::{Collection, Role, SyncOp, VerifiedIdentity};
        let mk = |role: Role, outlets: Vec<&str>| VerifiedIdentity {
            uid: "u".into(),
            email: Some("u@example.com".into()),
            email_verified: true,
            sign_in_provider: "google.com".into(),
            role: Some(role),
            outlets: outlets.into_iter().map(str::to_owned).collect(),
            iat: 1,
            exp: 9999999,
        };

        let chef = mk(Role::Chef, vec!["out-1"]);
        // Cross-outlet blocked
        assert!(permissions::can_read(&chef, Collection::Orders, "out-1"));
        assert!(!permissions::can_read(&chef, Collection::Orders, "out-2"));
        // Chef blocked from payments/staff/settings/cash_entries
        assert!(!permissions::can_read(&chef, Collection::Payments, "out-1"));
        assert!(!permissions::can_read(&chef, Collection::Staff, "out-1"));
        assert!(!permissions::can_read(&chef, Collection::CashEntries, "out-1"));

        // KDS field stripping on nested items_json & top-level
        let raw = json!({
            "id": "o1", "outlet_id": "out-1", "order_no": "BJ01-2627-ORD-000001",
            "total_paise": 9900, "customer_phone": "+919876543210",
            "kot_state": "preparing",
            "items_json": r#"[{"name":"Cold Coffee","qty":2,"unit_price_paise":4500,"price_paise":4500}]"#
        });
        let proj = permissions::project_read_record(Role::Chef, Collection::Orders, raw.as_object().unwrap().clone());
        assert!(!proj.contains_key("total_paise"));
        assert!(!proj.contains_key("customer_phone"));
        assert!(proj.contains_key("kot_state"));
        assert!(!proj.get("items_json").unwrap().as_str().unwrap().contains("price_paise"));

        // Append-only even for Founder/Owner
        let founder = mk(Role::Founder, vec![]);
        assert!(permissions::can_perform(&founder, Collection::Payments, SyncOp::Create, "out-99"));
        assert!(!permissions::can_perform(&founder, Collection::Payments, SyncOp::Update, "out-99"));
        assert!(!permissions::can_perform(&founder, Collection::Payments, SyncOp::Delete, "out-99"));
        assert!(!permissions::can_perform(&founder, Collection::AuditLog, SyncOp::Update, "out-99"));
        assert!(!permissions::can_perform(&founder, Collection::AuditLog, SyncOp::Delete, "out-99"));

        // Owner-protected settings blocked for Admin
        let admin_obj = json!({ "setting_key": "royalty_bps", "value_json": "500" });
        assert_eq!(
            permissions::validate_write_fields(Role::Admin, Collection::Settings, admin_obj.as_object().unwrap()),
            Err("OWNER_PROTECTED_SETTING")
        );
        // Role escalation blocked for Biller
        let esc = json!({ "role": "founder" });
        assert!(permissions::validate_write_fields(Role::Biller, Collection::Orders, esc.as_object().unwrap()).is_err());
    }

    #[test]
    fn geofence_circle_and_polygon_and_pricing_rules() {
        let circle = geofence::OutletGeofence {
            configured: true,
            mode: "circle".into(),
            lat: Some(26.7488),
            lng: Some(83.3812),
            radius_m: 300.0,
            polygon_json: None,
            max_accuracy_m: 100.0,
        };
        assert!(geofence::verify_order_geofence(&circle, Some(26.7490), Some(83.3815), Some(20.0)).is_ok());
        assert_eq!(
            geofence::verify_order_geofence(&circle, Some(26.7600), Some(83.3900), Some(20.0)),
            Err("OUTSIDE_GEOFENCE")
        );
        assert_eq!(
            geofence::verify_order_geofence(&circle, Some(0.0), Some(0.0), Some(10.0)),
            Err("INVALID_LOCATION_COORDS")
        );
        assert_eq!(
            geofence::verify_order_geofence(&circle, Some(26.7490), Some(83.3815), Some(250.0)),
            Err("LOCATION_ACCURACY_TOO_LOW")
        );

        let poly = geofence::OutletGeofence {
            configured: true,
            mode: "polygon".into(),
            lat: None,
            lng: None,
            radius_m: 500.0,
            polygon_json: Some("[[26.74,83.37],[26.74,83.39],[26.76,83.39],[26.76,83.37]]".into()),
            max_accuracy_m: 150.0,
        };
        assert!(geofence::verify_order_geofence(&poly, Some(26.75), Some(83.38), Some(30.0)).is_ok());
        assert_eq!(
            geofence::verify_order_geofence(&poly, Some(26.80), Some(83.40), Some(30.0)),
            Err("OUTSIDE_GEOFENCE")
        );

        // Integer-paise authoritative recalculation (ignores untrusted client prices)
        let q = pricing::quote_lines_paise(
            &[("m1".into(), "SKU".into(), "Coffee".into(), 2, 10_000, 500, false)],
            true,
            false,
        )
        .unwrap();
        assert_eq!(q.subtotal_paise, 20_000);
        assert_eq!(q.cgst_paise, 500);
        assert_eq!(q.sgst_paise, 500);
        assert_eq!(q.total_paise, 21_000);

        assert_eq!(pricing::normalize_indian_mobile_10("9876543210").unwrap(), "+919876543210");
        assert!(pricing::normalize_indian_mobile_10("1234567890").is_err());
        assert!(pricing::is_valid_temp_offline_id("TMP-BJ01-POS02-000007"));
        assert!(!pricing::is_valid_temp_offline_id("TMP-BJ01-000007")); // missing device ID!
        assert_eq!(pricing::format_order_no("bj-01", "2627", 5), "BJ01-2627-ORD-000005");
        assert_eq!(pricing::format_gst_invoice_no("bj-01", "2627", 5), "BJ01-2627-000005");
    }

    #[test]
    fn email_gate_r2_security_and_cors_allowlist() {
        assert!(!email::should_enqueue_auto_bill_email("paid", "pending", Some("a@b.com")));
        assert!(!email::should_enqueue_auto_bill_email("unpaid", "delivered", Some("a@b.com")));
        assert!(email::should_enqueue_auto_bill_email("paid", "delivered", Some("a@b.com")));
        assert_eq!(email::auto_thank_you_idempotency_key("o1", 0), "thank_you:o1:paid_delivered:0");

        assert!(crypto::validate_r2_key("../secret").is_err());
        assert!(crypto::validate_r2_key("out-1/receipts/a.pdf").is_ok());
        let sk = "0123456789abcdef0123456789abcdef";
        let sig = crypto::sign_r2_download(sk, "out-1/a.pdf", 2000).unwrap();
        assert!(crypto::verify_r2_download(sk, "out-1/a.pdf", 2000, 1500, &sig));
        assert!(!crypto::verify_r2_download(sk, "out-1/a.pdf", 2000, 2500, &sig));

        assert_eq!(
            types::match_cors_origin(Some("https://order.example.com"), "https://order.example.com,https://app.example.com"),
            Some("https://order.example.com")
        );
        assert_eq!(
            types::match_cors_origin(Some("https://evil.example.com"), "https://order.example.com"),
            None
        );
    }
}
