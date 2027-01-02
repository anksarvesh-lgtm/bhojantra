//! Server-side circle (Haversine) and polygon (ray-cast, <=50 vertices) geofence engine.
//! Mirrors `bhojantra-core::security` and CWC `0021_manager_geofence.sql` invariants.

use serde::{Deserialize, Serialize};

pub const MIN_CIRCLE_RADIUS_M: f64 = 50.0;
pub const MAX_CIRCLE_RADIUS_M: f64 = 2_000.0;
pub const MAX_POLYGON_VERTICES: usize = 50;
pub const DEFAULT_MAX_GPS_ACCURACY_M: f64 = 150.0;
const EARTH_RADIUS_M: f64 = 6_371_000.0;

#[derive(Debug, Clone, Deserialize)]
pub struct OutletGeofence {
    pub configured: bool,
    pub mode: String, // "none" | "circle" | "polygon"
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub radius_m: f64,
    pub polygon_json: Option<String>,
    pub max_accuracy_m: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeofenceOk {
    pub distance_m: f64,
    pub mode: String,
}

pub fn valid_coords(lat: f64, lng: f64) -> bool {
    lat.is_finite()
        && lng.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lng)
        && !(lat.abs() < 1e-7 && lng.abs() < 1e-7)
}

pub fn haversine_meters(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    let dlat = (lat2 - lat1).to_radians();
    let dlng = (lng2 - lng1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlng / 2.0).sin().powi(2);
    let c = 2.0 * a.sqrt().clamp(0.0, 1.0).asin();
    EARTH_RADIUS_M * c
}

/// Ray-casting point-in-polygon check (`vertices`: `[lat, lng]` pairs).
pub fn point_in_polygon(lat: f64, lng: f64, vertices: &[(f64, f64)]) -> bool {
    if vertices.len() < 3 || vertices.len() > MAX_POLYGON_VERTICES {
        return false;
    }
    let mut inside = false;
    let mut j = vertices.len() - 1;
    for i in 0..vertices.len() {
        let (yi, xi) = vertices[i];
        let (yj, xj) = vertices[j];
        let intersects = ((yi > lat) != (yj > lat))
            && (lng < (xj - xi) * (lat - yi) / ((yj - yi) + f64::EPSILON) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub fn parse_polygon_vertices(raw: &str) -> Result<Vec<(f64, f64)>, &'static str> {
    let pts: Vec<[f64; 2]> = serde_json::from_str(raw).map_err(|_| "INVALID_GEOFENCE_POLYGON")?;
    if pts.len() < 3 || pts.len() > MAX_POLYGON_VERTICES {
        return Err("INVALID_GEOFENCE_POLYGON_SIZE");
    }
    let mut out = Vec::with_capacity(pts.len());
    for p in pts {
        if !valid_coords(p[0], p[1]) {
            return Err("INVALID_GEOFENCE_POLYGON_COORDS");
        }
        out.push((p[0], p[1]));
    }
    Ok(out)
}

/// Authoritative server-side geofence verifier for customer ordering.
pub fn verify_order_geofence(
    gf: &OutletGeofence,
    cust_lat: Option<f64>,
    cust_lng: Option<f64>,
    accuracy_m: Option<f64>,
) -> Result<GeofenceOk, &'static str> {
    if gf.mode == "none" {
        return Ok(GeofenceOk {
            distance_m: 0.0,
            mode: "none".to_owned(),
        });
    }
    if !gf.configured {
        return Err("GEOFENCE_NOT_CONFIGURED");
    }
    let (Some(lat), Some(lng)) = (cust_lat, cust_lng) else {
        return Err("LOCATION_REQUIRED");
    };
    if !valid_coords(lat, lng) {
        return Err("INVALID_LOCATION_COORDS");
    }
    let acc = accuracy_m.unwrap_or(0.0);
    let max_acc = if gf.max_accuracy_m.is_finite() && gf.max_accuracy_m > 0.0 {
        gf.max_accuracy_m
    } else {
        DEFAULT_MAX_GPS_ACCURACY_M
    };
    if !acc.is_finite() || acc < 0.0 || acc > max_acc {
        return Err("LOCATION_ACCURACY_TOO_LOW");
    }

    match gf.mode.as_str() {
        "circle" => {
            let (Some(olat), Some(olng)) = (gf.lat, gf.lng) else {
                return Err("GEOFENCE_NOT_CONFIGURED");
            };
            if !valid_coords(olat, olng) {
                return Err("GEOFENCE_NOT_CONFIGURED");
            }
            let r = gf.radius_m.clamp(MIN_CIRCLE_RADIUS_M, MAX_CIRCLE_RADIUS_M);
            let dist = haversine_meters(olat, olng, lat, lng);
            if dist <= r {
                Ok(GeofenceOk {
                    distance_m: dist,
                    mode: "circle".to_owned(),
                })
            } else {
                Err("OUTSIDE_GEOFENCE")
            }
        }
        "polygon" => {
            let raw = gf.polygon_json.as_deref().ok_or("GEOFENCE_NOT_CONFIGURED")?;
            let verts = parse_polygon_vertices(raw)?;
            let dist = if let (Some(olat), Some(olng)) = (gf.lat, gf.lng) {
                haversine_meters(olat, olng, lat, lng)
            } else {
                0.0
            };
            if point_in_polygon(lat, lng, &verts) {
                Ok(GeofenceOk {
                    distance_m: dist,
                    mode: "polygon".to_owned(),
                })
            } else {
                Err("OUTSIDE_GEOFENCE")
            }
        }
        _ => Err("INVALID_GEOFENCE_MODE"),
    }
}
