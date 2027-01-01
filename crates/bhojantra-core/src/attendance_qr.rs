//! Pure domain rules for Outlet-Displayed Rotating Attendance QR (30s):
//! - Opaque 256-bit URL-safe Base64 token payload (`BJ-ATT:{43-char token}` — zero outlet ID/name inside)
//! - Separate outlet attendance radius (default 100 m, range 25-500 m) & GPS accuracy gate (default 50 m)
//! - Optional polygon geofence support (<=50 vertices, <=150 m GPS accuracy)
//! - Mock-location & impossible-travel anomaly checks (`> 33.33 m/s` / 120 km/h over >=500 m in 30m)
//! - Midnight-crossing shift business-date resolution (attaches post-midnight check-out to open shift)
//! - Strictly higher-role hierarchy guards for registered-device changes & manual attendance entries (`NoSelf`)
//! - Offline event time-window validation (future <= +120s, max 14d age, max 24h shift)

use crate::ledger_math::business_date_ist;
use crate::models::Role;
use crate::qr::{QR_TOKEN_B64URL_LEN, QrRateLimiter};
use crate::security::{haversine_meters, parse_hhmm, verify_polygon_geofence};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const OUTLET_ATT_QR_TTL_SECS: u64 = 30;
pub const OUTLET_ATT_QR_PREFIX: &str = "BJ-ATT:";
pub const DEFAULT_ATTENDANCE_RADIUS_M: f64 = 100.0;
pub const MIN_ATTENDANCE_RADIUS_M: f64 = 25.0;
pub const MAX_ATTENDANCE_RADIUS_M: f64 = 500.0;
pub const DEFAULT_ATTENDANCE_MAX_ACCURACY_M: f64 = 50.0;
pub const MIN_ATTENDANCE_MAX_ACCURACY_M: f64 = 10.0;
pub const MAX_ATTENDANCE_MAX_ACCURACY_M: f64 = 150.0;
/// 120 km/h (`33.33 m/s`): flags physically impossible teleportation between scans.
pub const IMPOSSIBLE_TRAVEL_SPEED_MPS: f64 = 33.33;
pub const IMPOSSIBLE_TRAVEL_MIN_DIST_M: f64 = 500.0;
pub const IMPOSSIBLE_TRAVEL_WINDOW_SECS: u64 = 30 * 60;
/// Grace period after a midnight-crossing shift ends during which check-out attaches
/// to the open prior-date shift row (e.g. `18:00-02:00` checked out at `02:45` IST).
pub const MIDNIGHT_CHECKOUT_GRACE_MINS: u32 = 180;
pub const ATT_DEVICE_COOKIE_NAME: &str = "bj_att_dev";
pub const ATT_DEVICE_HEADER_NAME: &str = "x-bj-att-device";
pub const ATT_DEVICE_COOKIE_MAX_AGE_SECS: u64 = 365 * 24 * 3600;
pub const MAX_OFFLINE_EVENT_FUTURE_SECS: u64 = 120;
pub const MAX_OFFLINE_EVENT_AGE_SECS: u64 = 14 * 86_400;
pub const MAX_SHIFT_DURATION_SECS: u64 = 24 * 3_600;
const IST_OFFSET_SECS: i64 = 5 * 3600 + 30 * 60;

pub type AttendanceRateLimiter = QrRateLimiter;

/// Formats a 43-char opaque token into the QR code payload (no outlet ID or staff name).
pub fn format_outlet_qr_payload(token: &str) -> String {
    format!("{OUTLET_ATT_QR_PREFIX}{}", token.trim())
}

/// Checks exact 43-char unpadded Base64URL token syntax.
pub fn is_valid_opaque_qr_token(token: &str) -> bool {
    token.len() == QR_TOKEN_B64URL_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Extracts and validates the opaque 256-bit `Base64URL` token from scanned QR text.
pub fn parse_outlet_qr_payload(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    let tok = trimmed.strip_prefix(OUTLET_ATT_QR_PREFIX).unwrap_or(trimmed);
    if !is_valid_opaque_qr_token(tok) {
        return Err("ATT_QR_INVALID");
    }
    Ok(tok.to_owned())
}

/// Validates separate attendance radius (`25-500 m`) and max GPS accuracy (`10-150 m`).
pub fn validate_attendance_settings(
    radius_m: f64,
    max_accuracy_m: f64,
) -> Result<(f64, f64), &'static str> {
    if !radius_m.is_finite() || !(MIN_ATTENDANCE_RADIUS_M..=MAX_ATTENDANCE_RADIUS_M).contains(&radius_m) {
        return Err("Attendance radius must be between 25 m and 500 m.");
    }
    if !max_accuracy_m.is_finite()
        || !(MIN_ATTENDANCE_MAX_ACCURACY_M..=MAX_ATTENDANCE_MAX_ACCURACY_M).contains(&max_accuracy_m)
    {
        return Err("Maximum GPS accuracy must be between 10 m and 150 m.");
    }
    Ok((radius_m, max_accuracy_m))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttendanceLocationOk {
    pub distance_m: f64,
    pub accuracy_m: f64,
    pub mock_flag: bool,
    pub mode: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AttendanceLocationError {
    OutletNotConfigured,
    InvalidCoordinates,
    Inaccurate { accuracy_m: f64, limit_m: f64 },
    TooFar { distance_m: f64, limit_m: f64 },
    MockSuspected { reason: &'static str },
}

impl AttendanceLocationError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::OutletNotConfigured => "ATT_GEO_NOT_CONFIGURED",
            Self::InvalidCoordinates => "ATT_GEO_INVALID",
            Self::Inaccurate { .. } => "ATT_GEO_INACCURATE",
            Self::TooFar { .. } => "ATT_GEO_TOO_FAR",
            Self::MockSuspected { .. } => "ATT_MOCK_SUSPECTED",
        }
    }

    pub fn user_message(&self) -> String {
        match self {
            Self::OutletNotConfigured => {
                "Attendance location is not set for this outlet yet. Ask your Manager or Admin to save the outlet coordinates."
                    .to_owned()
            }
            Self::InvalidCoordinates => {
                "Unable to read a valid GPS position. Turn on Location Services and tap Retry."
                    .to_owned()
            }
            Self::Inaccurate { accuracy_m, limit_m } => format!(
                "GPS accuracy is too low (+/-{:.0} m; max allowed +/-{:.0} m). Move near the entrance or enable High Accuracy GPS and tap Retry.",
                accuracy_m.round(),
                limit_m.round()
            ),
            Self::TooFar { distance_m, limit_m } => format!(
                "You are {:.0} m from the outlet (allowed radius: {:.0} m). Move inside the outlet and tap Retry.",
                distance_m.round(),
                limit_m.round()
            ),
            Self::MockSuspected { reason } => {
                format!("Suspicious or simulated location detected ({reason}). Disable mock-location apps and tap Retry.")
            }
        }
    }
}

fn valid_coords(lat: f64, lng: f64) -> bool {
    lat.is_finite()
        && lng.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lng)
        && !(lat.abs() < 1e-7 && lng.abs() < 1e-7)
}

/// Authoritative server-side location, accuracy, polygon, and mock-anomaly verifier.
#[allow(clippy::too_many_arguments)]
pub fn verify_attendance_location(
    outlet_lat: Option<f64>,
    outlet_lng: Option<f64>,
    radius_m: f64,
    max_accuracy_m: f64,
    polygon_vertices: &[(f64, f64)],
    staff_lat: f64,
    staff_lng: f64,
    accuracy_m: f64,
    last_scan: Option<(f64, f64, u64)>,
    now_epoch: u64,
) -> Result<AttendanceLocationOk, AttendanceLocationError> {
    let (Some(olat), Some(olng)) = (outlet_lat, outlet_lng) else {
        return Err(AttendanceLocationError::OutletNotConfigured);
    };
    if !valid_coords(olat, olng) {
        return Err(AttendanceLocationError::OutletNotConfigured);
    }
    if !valid_coords(staff_lat, staff_lng) || !accuracy_m.is_finite() {
        return Err(AttendanceLocationError::InvalidCoordinates);
    }
    if accuracy_m <= 0.0 {
        return Err(AttendanceLocationError::MockSuspected {
            reason: "zero or negative GPS accuracy",
        });
    }
    let (eff_radius, eff_acc) = validate_attendance_settings(radius_m, max_accuracy_m)
        .unwrap_or((DEFAULT_ATTENDANCE_RADIUS_M, DEFAULT_ATTENDANCE_MAX_ACCURACY_M));
    if accuracy_m > eff_acc {
        return Err(AttendanceLocationError::Inaccurate {
            accuracy_m,
            limit_m: eff_acc,
        });
    }
    // Check physically impossible travel since previous scan (within 30 min)
    if let Some((prev_lat, prev_lng, prev_epoch)) = last_scan {
        let dt = now_epoch.saturating_sub(prev_epoch);
        if dt > 0 && dt <= IMPOSSIBLE_TRAVEL_WINDOW_SECS && valid_coords(prev_lat, prev_lng) {
            let moved_m = haversine_meters(prev_lat, prev_lng, staff_lat, staff_lng);
            let speed_mps = moved_m / (dt as f64);
            if moved_m >= IMPOSSIBLE_TRAVEL_MIN_DIST_M && speed_mps > IMPOSSIBLE_TRAVEL_SPEED_MPS {
                return Err(AttendanceLocationError::MockSuspected {
                    reason: "impossible travel speed between scans",
                });
            }
        }
    }
    let dist = haversine_meters(olat, olng, staff_lat, staff_lng);
    let mode = if polygon_vertices.len() >= 3 {
        match verify_polygon_geofence(staff_lat, staff_lng, accuracy_m, polygon_vertices) {
            Ok(true) => "polygon",
            Ok(false) => {
                return Err(AttendanceLocationError::TooFar {
                    distance_m: dist,
                    limit_m: eff_radius,
                });
            }
            Err(_) => {
                return Err(AttendanceLocationError::Inaccurate {
                    accuracy_m,
                    limit_m: eff_acc,
                });
            }
        }
    } else {
        if !dist.is_finite() || dist > eff_radius {
            return Err(AttendanceLocationError::TooFar {
                distance_m: dist,
                limit_m: eff_radius,
            });
        }
        "circle"
    };
    // Soft anomaly flag (never false-blocks genuine indoor GPS): exact integer coords or < 0.5 m accuracy
    let mock_flag =
        (staff_lat.fract().abs() < 1e-9 && staff_lng.fract().abs() < 1e-9) || accuracy_m < 0.5;
    Ok(AttendanceLocationOk {
        distance_m: (dist * 10.0).round() / 10.0,
        accuracy_m: (accuracy_m * 10.0).round() / 10.0,
        mock_flag,
        mode: mode.to_owned(),
    })
}

/// Resolves the IST `business_date` for attendance check-in / check-out, keeping
/// midnight-crossing shifts (e.g. `18:00` -> `02:00`) attached to the shift-start date.
/// Returns `(business_date_iso, attached_to_open_prev_shift)`.
pub fn resolve_attendance_shift_date(
    now_utc_secs: u64,
    shift_start_hhmm: &str,
    shift_end_hhmm: &str,
    open_prev_date: Option<&str>,
) -> (String, bool) {
    let dt_today = DateTime::<Utc>::from_timestamp(now_utc_secs as i64, 0).unwrap_or_else(Utc::now);
    let dt_prev =
        DateTime::<Utc>::from_timestamp(now_utc_secs.saturating_sub(86_400) as i64, 0)
            .unwrap_or_else(Utc::now);
    let today_ist = business_date_ist(dt_today, 0).to_string();
    let prev_ist = business_date_ist(dt_prev, 0).to_string();
    let ist_mins = ((now_utc_secs as i64).saturating_add(IST_OFFSET_SECS).rem_euclid(86_400) / 60) as u32;
    let start_m = parse_hhmm(shift_start_hhmm).unwrap_or(600);
    let end_m = parse_hhmm(shift_end_hhmm).unwrap_or(1080);
    let crosses_midnight = end_m <= start_m;

    if let Some(prev_open) = open_prev_date.map(str::trim) {
        if prev_open == prev_ist {
            if crosses_midnight {
                let max_checkout_min = end_m.saturating_add(MIDNIGHT_CHECKOUT_GRACE_MINS).min(start_m);
                if ist_mins < max_checkout_min {
                    return (prev_ist, true);
                }
            } else if ist_mins < 360 {
                return (prev_ist, true);
            }
        }
    }
    (today_ist, false)
}

/// Validates offline attendance event timestamps (anti-backdating & anti-future guards).
pub fn validate_offline_event_timestamp(event_unix: u64, now_unix: u64) -> Result<(), &'static str> {
    if event_unix > now_unix.saturating_add(MAX_OFFLINE_EVENT_FUTURE_SECS) {
        return Err("ATT_EVENT_IN_FUTURE");
    }
    if now_unix.saturating_sub(event_unix) > MAX_OFFLINE_EVENT_AGE_SECS {
        return Err("ATT_EVENT_TOO_OLD_14D");
    }
    Ok(())
}

fn att_role_rank(role: Role) -> u8 {
    match role {
        Role::Founder | Role::Owner => 5,
        Role::Admin => 4,
        Role::Manager => 3,
        Role::Accountant | Role::Auditor => 2,
        Role::Biller | Role::OrderTaker | Role::Chef | Role::Employee => 1,
    }
}

/// Enforces strictly higher-role approval for changing a staff member's registered phone.
/// Nobody can approve their own device change.
pub fn authorize_device_decision(
    actor_role: Role,
    actor_user_id: &str,
    target_user_id: Option<&str>,
    target_role: Option<Role>,
) -> Result<(), &'static str> {
    if target_user_id.is_some_and(|p| p == actor_user_id) {
        return Err("NO_SELF_APPROVAL");
    }
    let actor_r = att_role_rank(actor_role);
    let target_r = target_role.map_or(1, att_role_rank);
    if actor_r <= target_r {
        return Err("HIGHER_ROLE_REQUIRED");
    }
    if actor_r < att_role_rank(Role::Manager) {
        return Err("MANAGER_OR_HIGHER_REQUIRED");
    }
    Ok(())
}

/// Enforces manual/correction attendance fallback rules (`NoSelf`, Admin cannot edit Admin/Founder).
pub fn authorize_manual_attendance_entry(
    actor_role: Role,
    actor_user_id: &str,
    target_user_id: Option<&str>,
    target_is_admin_or_higher: bool,
) -> Result<(), &'static str> {
    if target_user_id.is_some_and(|p| p == actor_user_id)
        && !matches!(actor_role, Role::Founder | Role::Owner)
    {
        return Err("SELF_ATTENDANCE_EDIT_FORBIDDEN");
    }
    match actor_role {
        Role::Founder | Role::Owner => Ok(()),
        Role::Admin if !target_is_admin_or_higher => Ok(()),
        Role::Admin => Err("FOUNDER_REQUIRED_FOR_ADMIN_ATTENDANCE"),
        _ => Err("ADMIN_OR_FOUNDER_REQUIRED"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qr::token_from_32_bytes;

    fn sample_tok() -> String {
        token_from_32_bytes([0x42u8; 32])
    }

    #[test]
    fn outlet_qr_payload_roundtrip_and_rejects_bad_tokens() {
        let tok = sample_tok();
        let payload = format_outlet_qr_payload(&tok);
        assert!(payload.starts_with(OUTLET_ATT_QR_PREFIX));
        assert_eq!(parse_outlet_qr_payload(&payload), Ok(tok.clone()));
        assert_eq!(parse_outlet_qr_payload(&tok), Ok(tok));
        assert!(parse_outlet_qr_payload("BJ-ATT:short").is_err());
        assert!(parse_outlet_qr_payload("BRD-001").is_err());
    }

    #[test]
    fn attendance_location_checks_radius_polygon_accuracy_and_mock_heuristics() {
        let olat = 26.7606;
        let olng = 83.3732;
        assert!(verify_attendance_location(
            Some(olat), Some(olng), 100.0, 50.0, &[],
            26.7609, 83.3734, 18.5, None, 1_700_000_000
        ).is_ok());
        assert!(matches!(
            verify_attendance_location(Some(olat), Some(olng), 100.0, 50.0, &[], 26.7636, 83.3732, 12.0, None, 1_700_000_000),
            Err(AttendanceLocationError::TooFar { .. })
        ));
        assert!(matches!(
            verify_attendance_location(Some(olat), Some(olng), 100.0, 50.0, &[], olat, olng, 85.0, None, 1_700_000_000),
            Err(AttendanceLocationError::Inaccurate { .. })
        ));
        assert!(matches!(
            verify_attendance_location(Some(olat), Some(olng), 100.0, 50.0, &[], olat, olng, 0.0, None, 1_700_000_000),
            Err(AttendanceLocationError::MockSuspected { .. })
        ));
        // Impossible travel: ~10 km jump in 60 s
        assert!(matches!(
            verify_attendance_location(
                Some(olat), Some(olng), 100.0, 50.0, &[], olat, olng, 12.0,
                Some((26.8506, 83.3732, 1_700_000_000 - 60)), 1_700_000_000
            ),
            Err(AttendanceLocationError::MockSuspected { .. })
        ));
        assert!(matches!(
            verify_attendance_location(None, None, 100.0, 50.0, &[], olat, olng, 10.0, None, 1_700_000_000),
            Err(AttendanceLocationError::OutletNotConfigured)
        ));
        // Polygon mode
        let poly = vec![(26.7600, 83.3725), (26.7600, 83.3740), (26.7615, 83.3740), (26.7615, 83.3725)];
        let inside = verify_attendance_location(Some(olat), Some(olng), 100.0, 50.0, &poly, 26.7606, 83.3732, 15.0, None, 1_700_000_000).unwrap();
        assert_eq!(inside.mode, "polygon");
        assert!(matches!(
            verify_attendance_location(Some(olat), Some(olng), 100.0, 50.0, &poly, 26.7620, 83.3732, 15.0, None, 1_700_000_000),
            Err(AttendanceLocationError::TooFar { .. })
        ));
    }

    #[test]
    fn midnight_crossing_shift_and_offline_timestamp_guards() {
        // 2026-12-29 01:30 IST = 2026-12-28 20:00 UTC
        let epoch_0130_ist = 1_798_488_000u64;
        let (bd, prev) = resolve_attendance_shift_date(epoch_0130_ist, "18:00", "02:00", Some("2026-12-28"));
        assert!(prev && bd == "2026-12-28");
        let (bd2, prev2) = resolve_attendance_shift_date(epoch_0130_ist, "18:00", "02:00", None);
        assert!(!prev2 && bd2 == "2026-12-29");

        assert!(validate_offline_event_timestamp(1_000_000, 1_000_050).is_ok());
        assert_eq!(validate_offline_event_timestamp(1_000_200, 1_000_000), Err("ATT_EVENT_IN_FUTURE"));
        assert_eq!(validate_offline_event_timestamp(1_000_000, 1_000_000 + 15 * 86_400), Err("ATT_EVENT_TOO_OLD_14D"));
    }

    #[test]
    fn device_decision_and_manual_entry_hierarchy_guards() {
        assert!(authorize_device_decision(Role::Manager, "m1", Some("s1"), Some(Role::Employee)).is_ok());
        assert!(authorize_device_decision(Role::Manager, "m1", Some("m1"), Some(Role::Manager)).is_err());
        assert!(authorize_device_decision(Role::Manager, "m1", Some("a1"), Some(Role::Admin)).is_err());
        assert!(authorize_device_decision(Role::Admin, "a1", Some("m1"), Some(Role::Manager)).is_ok());
        assert!(authorize_device_decision(Role::Admin, "a1", Some("a2"), Some(Role::Admin)).is_err());
        assert!(authorize_device_decision(Role::Founder, "f1", Some("a1"), Some(Role::Admin)).is_ok());

        assert!(authorize_manual_attendance_entry(Role::Admin, "a1", Some("a1"), true).is_err());
        assert!(authorize_manual_attendance_entry(Role::Admin, "a1", Some("a2"), true).is_err());
        assert!(authorize_manual_attendance_entry(Role::Admin, "a1", Some("s1"), false).is_ok());
        assert!(authorize_manual_attendance_entry(Role::Founder, "f1", Some("a1"), true).is_ok());
        assert!(authorize_manual_attendance_entry(Role::Manager, "m1", Some("s1"), false).is_err());
    }
}
