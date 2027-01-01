//! Features #81 & #82 Native App Screen Manifest & Coffee/Cream Liquid Glass Theme API
//! (dispatched ahead of `dispatch_printers_pdf_qr_ext`):
//! - #81 App screens: `GET /v1/ui/manifest?platform=android|windows|macos` returns the canonical
//!   role-filtered screen registry matching all native `bhojantra-ui` views and the 5 suite app
//!   profiles (plus URL-gated Kitchen Display). Strictly excludes Desktop Messaging Gateway when
//!   `platform=android` or compiled for Android.
//! - #82 Coffee & cream glass-style design: `GET/PUT /v1/ui/theme` and `GET/PUT /v1/ui/preferences`
//!   serve & persist exact Dark Espresso (`#120404`, `#230B0B`, `#240C0C`, `#FF7852`) and Light Warm
//!   Cream (`#F7EFE7`, `#FFF7F0`, `#FFF9F3`, `#E0522A`) Liquid Glass tokens mirroring
//!   `bhojantra-ui/src/theme.rs`, 8-point spacing grid `[8, 16, 24, 32]`, 4-step type scale
//!   `[32, 20, 14, 12]`, `Times New Roman` font family, and per-user `glass_intensity_pct`.
//! Persists atomically to `bhojantra_ui_prefs.json` (DDL mirror: migration 066).

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use crate::tools::query_param;
use bhojantra_core::brand;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserUiPrefs {
    pub theme_mode: String,       // "dark" | "light"
    pub glass_intensity_pct: u8,  // 35..=100
    pub reduced_motion: bool,
    pub font_family: String,
    pub language: String,         // "en" | "hi" | "hinglish"
    pub pinned_screens: Vec<String>,
    pub updated_unix: u64,
}

impl Default for UserUiPrefs {
    fn default() -> Self {
        Self {
            theme_mode: "dark".to_owned(),
            glass_intensity_pct: 80,
            reduced_motion: false,
            font_family: "Times New Roman".to_owned(),
            language: "en".to_owned(),
            pinned_screens: vec!["dashboard".to_owned(), "pos".to_owned(), "kds".to_owned()],
            updated_unix: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiPrefsExtState {
    pub by_user: BTreeMap<String, UserUiPrefs>,
}

impl UiPrefsExtState {
    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let mut f = File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load_from(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    }
}

fn theme_tokens(mode: &str, glass_pct: u8, reduced_motion: bool, font_family: &str) -> Value {
    let is_dark = mode != "light";
    if is_dark {
        json!({
            "mode": "dark",
            "name": "Dark Espresso Liquid Glass",
            "glass_intensity_pct": glass_pct,
            "reduced_motion": reduced_motion,
            "font_family": font_family,
            "font_sizes_px": [32, 20, 14, 12],
            "font_weights_max": 2,
            "spacing_grid_px": [8, 16, 24, 32],
            "colors": {
                "paper": "#120404",
                "glass_solid": "#230B0B",
                "surface": "#240C0C",
                "surface_elev": "#2C1010",
                "surface_input": "#0E0404",
                "espresso": "#4B2E1E",
                "espresso_deep": "#321E13",
                "coral": "#FF7852",
                "coral_hover": "#FF8A68",
                "coral_ink": "#FF9A7D",
                "brand_primary": "#FFF6ED",
                "brand_accent": "#FF643B",
                "amber": "#F79D3B",
                "ink": "#FFF6ED",
                "muted": "#D5BEB6",
                "ok": "#3DBE70",
                "warn": "#F79D3B",
                "bad": "#FF8E6D",
                "info": "#82C0FF"
            },
            "atmospheric_glows": [
                "rgba(247,157,59,0.24)",
                "rgba(232,85,43,0.22)",
                "rgba(148,30,44,0.24)",
                "rgba(61,190,112,0.10)"
            ]
        })
    } else {
        json!({
            "mode": "light",
            "name": "Light Warm Cream Liquid Glass",
            "glass_intensity_pct": glass_pct,
            "reduced_motion": reduced_motion,
            "font_family": font_family,
            "font_sizes_px": [32, 20, 14, 12],
            "font_weights_max": 2,
            "spacing_grid_px": [8, 16, 24, 32],
            "colors": {
                "paper": "#F7EFE7",
                "glass_solid": "#FFF7F0",
                "surface": "#FFF9F3",
                "surface_elev": "#FFFBF6",
                "surface_input": "#FFFDFA",
                "espresso": "#4B2E1E",
                "espresso_deep": "#2B120C",
                "coral": "#E0522A",
                "coral_hover": "#C9431E",
                "coral_ink": "#B33A16",
                "brand_primary": "#2B120C",
                "brand_accent": "#DF4B22",
                "amber": "#B8650A",
                "ink": "#240B08",
                "muted": "#5E4039",
                "ok": "#167A40",
                "warn": "#9E5404",
                "bad": "#B02617",
                "info": "#1757A6"
            },
            "atmospheric_glows": [
                "rgba(247,157,59,0.20)",
                "rgba(255,120,82,0.18)",
                "rgba(148,72,44,0.10)",
                "rgba(61,190,112,0.08)"
            ]
        })
    }
}

fn clean(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == ' ')
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_owned()
}

impl ServerState {
    pub(crate) fn dispatch_ui_manifest_ext(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/v1/ui/manifest") => self.ui_manifest(req, now),
            ("GET", "/v1/ui/theme") => self.ui_get_theme(req, now),
            ("PUT", "/v1/ui/theme") | ("PATCH", "/v1/ui/theme") => self.ui_put_theme(req, now),
            ("GET", "/v1/ui/preferences") => self.ui_get_prefs(req, now),
            ("PUT", "/v1/ui/preferences") | ("PATCH", "/v1/ui/preferences") => self.ui_put_prefs(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn ui_manifest(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let platform = query_param(req, "platform")
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| {
                if cfg!(target_os = "android") { "android".to_owned() }
                else if cfg!(target_os = "windows") { "windows".to_owned() }
                else { "macos".to_owned() }
            });
        let is_android = platform == "android";
        let mgmt = sess.role.can_approve_cash();
        let fin = sess.role.can("manage_finance") || sess.role.is_global_access();
        let hr = sess.role.can("manage_hr") || sess.role.is_global_access();

        let catalog: &[(&str, &str, bool, bool)] = &[
            ("auth", "Sign In", true, false),
            ("onboarding", "Outlet Onboarding", mgmt, false),
            ("dashboard", "Dashboard", true, false),
            ("pos", "Billing / POS", true, false),
            ("orders", "Orders", true, false),
            ("kds", "Kitchen Display", true, false),
            ("kitchen_gate", "Kitchen URL Gate", true, false),
            ("tables", "Tables & Floor", true, false),
            ("catalog", "Menu & Tax", mgmt, false),
            ("inventory", "Stock & Suppliers", true, false),
            ("cashbook", "Cash Counter", true, false),
            ("finance", "Accounts & GST", fin, false),
            ("franchise", "Franchise & Royalty", fin, false),
            ("reports", "Reports & Exports", mgmt || fin, false),
            ("hr", "HR & Payroll", hr || mgmt, false),
            ("staff", "Staff Portal", true, false),
            ("attendance_app", "QR + Face Attendance", true, false),
            ("ops", "Approvals & Tasks", true, false),
            ("comms", "Desktop Messaging Gateway", mgmt, true),
            ("modules_ui", "Modules & Service Types", mgmt, false),
            ("settings", "Settings & Printers", mgmt, false),
        ];

        let screens: Vec<Value> = catalog.iter()
            .filter(|(_, _, allowed, desktop_only)| *allowed && (!*desktop_only || !is_android))
            .map(|(id, label, _, desktop_only)| json!({
                "id": id,
                "label": label,
                "desktop_only": desktop_only,
            }))
            .collect();

        HttpResponse::json("200 OK", json!({
            "brand": brand::APP_NAME,
            "display_brand": brand::APP_DISPLAY_BRAND,
            "company": brand::COMPANY_NAME,
            "support_email": brand::SUPPORT_EMAIL,
            "platform": platform,
            "messaging_gateway_enabled": !is_android,
            "native_targets": ["restr.agrigence.in", "restr.agrigence.in", "restr.agrigence.in"],
            "app_profiles": [
                "founder_admin_mobile",
                "staff_mobile",
                "attendance_qr_face_mobile",
                "management_desktop",
                "employee_desktop",
                "kitchen_url_gated"
            ],
            "count": screens.len(),
            "screens": screens,
        }))
    }

    fn ui_get_theme(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let prefs = self.ui_prefs_ext.by_user.get(&sess.user_id).cloned().unwrap_or_default();
        let mode = query_param(req, "mode").unwrap_or(&prefs.theme_mode);
        let tokens = theme_tokens(mode, prefs.glass_intensity_pct, prefs.reduced_motion, &prefs.font_family);
        HttpResponse::json("200 OK", json!({ "theme": tokens }))
    }

    fn ui_put_theme(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let entry = self.ui_prefs_ext.by_user.entry(sess.user_id.clone()).or_default();
        if let Some(m) = v.get("mode").or_else(|| v.get("theme_mode")).and_then(Value::as_str) {
            let lm = m.trim().to_ascii_lowercase();
            if lm != "dark" && lm != "light" {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_THEME_MODE" }));
            }
            entry.theme_mode = lm;
        }
        if let Some(g) = v.get("glass_intensity_pct").and_then(Value::as_u64) {
            entry.glass_intensity_pct = g.clamp(35, 100) as u8;
        }
        if let Some(rm) = v.get("reduced_motion").and_then(Value::as_bool) {
            entry.reduced_motion = rm;
        }
        if let Some(ff) = v.get("font_family").and_then(Value::as_str) {
            let trimmed = clean(ff, 48);
            if !trimmed.is_empty() { entry.font_family = trimmed; }
        }
        entry.updated_unix = now;
        let tokens = theme_tokens(&entry.theme_mode, entry.glass_intensity_pct, entry.reduced_motion, &entry.font_family);
        HttpResponse::json("200 OK", json!({ "theme": tokens }))
    }

    fn ui_get_prefs(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let prefs = self.ui_prefs_ext.by_user.get(&sess.user_id).cloned().unwrap_or_default();
        HttpResponse::json("200 OK", json!({ "preferences": prefs }))
    }

    fn ui_put_prefs(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) { Ok(v) => v, Err(r) => return r };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let entry = self.ui_prefs_ext.by_user.entry(sess.user_id.clone()).or_default();
        if let Some(m) = v.get("theme_mode").and_then(Value::as_str) {
            let lm = m.trim().to_ascii_lowercase();
            if lm != "dark" && lm != "light" {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_THEME_MODE" }));
            }
            entry.theme_mode = lm;
        }
        if let Some(lang) = v.get("language").and_then(Value::as_str) {
            let ll = lang.trim().to_ascii_lowercase();
            if !matches!(ll.as_str(), "en" | "hi" | "hinglish") {
                return HttpResponse::json("422 Unprocessable Entity", json!({ "error": "INVALID_LANGUAGE" }));
            }
            entry.language = ll;
        }
        if let Some(g) = v.get("glass_intensity_pct").and_then(Value::as_u64) {
            entry.glass_intensity_pct = g.clamp(35, 100) as u8;
        }
        if let Some(rm) = v.get("reduced_motion").and_then(Value::as_bool) {
            entry.reduced_motion = rm;
        }
        if let Some(arr) = v.get("pinned_screens").and_then(Value::as_array) {
            entry.pinned_screens = arr.iter().filter_map(Value::as_str).map(|s| clean(s, 32)).filter(|s| !s.is_empty()).take(10).collect();
        }
        entry.updated_unix = now;
        let snap = entry.clone();
        HttpResponse::json("200 OK", json!({ "preferences": snap }))
    }
}
