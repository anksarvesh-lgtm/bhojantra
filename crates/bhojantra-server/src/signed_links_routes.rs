//! Time-Limited Signed `/bill/{token}` & `/track/{token}` Public Links Backend:
//! - Purpose-separated derived HMAC keys (`bill` vs `track` vs session secrets)
//! - Default TTLs: 2h for guest bills, 12h for delivery/order tracking (max 7 days)
//! - Unauthenticated public resolvers (`GET /v1/public/bill/{tok}`, `GET /v1/public/track/{tok}`,
//!   plus `/bill/{tok}` and `/track/{tok}` aliases) with `Cache-Control: no-store`
//! - Zero-PII public projection (never leaks customer phone/email or rider phone)
//! - SHA-256 token registry with `max_views`, view counter, and instant revocation (`410 Gone`)

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use bhojantra_core::models::Role;
use bhojantra_core::revenue_phase7::{issue_signed_link_token, verify_signed_link_token};
use bhojantra_core::security::{hex_encode, hmac_sha256, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

pub const BILL_LINK_DEFAULT_TTL_SECS: u64 = 2 * 3_600;
pub const TRACK_LINK_DEFAULT_TTL_SECS: u64 = 12 * 3_600;
pub const MAX_PUBLIC_LINK_TTL_SECS: u64 = 7 * 86_400;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedLinkRecord {
    pub token_sha256: String,
    pub kind: String, // bill | track
    pub resource_id: String,
    pub issued_by_user_id: String,
    pub expires_at_unix: u64,
    pub max_views: Option<u32>,
    pub view_count: u32,
    pub revoked_at_unix: Option<u64>,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SignedLinksState {
    pub records: BTreeMap<String, SignedLinkRecord>,
}

impl SignedLinksState {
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

/// Purpose-separated derived signing key so `bill` and `track` tokens can never cross-validate.
fn derived_link_secret(master: &str, kind: &str) -> String {
    let tag = format!("bhojantra:public-link:{kind}:v1");
    hex_encode(&hmac_sha256(master.as_bytes(), tag.as_bytes()))
}

impl ServerState {
    pub(crate) fn dispatch_signed_links(
        &mut self,
        req: &HttpRequest,
        now: u64,
    ) -> Option<HttpResponse> {
        let m = req.method.as_str();
        let p = req.path.as_str();
        match (m, p) {
            ("POST", "/v1/links/sign") => return Some(self.lnk_issue(req, now)),
            ("GET", "/v1/links") => return Some(self.lnk_list(req, now)),
            ("POST", "/v1/links/revoke") => return Some(self.lnk_revoke(req, now)),
            _ => {}
        }
        if m == "GET" {
            if let Some(tok) = p
                .strip_prefix("/v1/public/bill/")
                .or_else(|| p.strip_prefix("/bill/"))
            {
                return Some(self.lnk_resolve_public("bill", tok, now));
            }
            if let Some(tok) = p
                .strip_prefix("/v1/public/track/")
                .or_else(|| p.strip_prefix("/track/"))
            {
                return Some(self.lnk_resolve_public("track", tok, now));
            }
        }
        None
    }

    fn lnk_issue(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let kind = v.get("kind").and_then(Value::as_str).unwrap_or("bill").trim();
        if !matches!(kind, "bill" | "track") {
            return HttpResponse::json("400 Bad Request", json!({ "error": "KIND_MUST_BE_BILL_OR_TRACK" }));
        }
        let rid = v.get("resource_id").and_then(Value::as_str).unwrap_or("").trim();
        if rid.is_empty() {
            return HttpResponse::json("400 Bad Request", json!({ "error": "RESOURCE_ID_REQUIRED" }));
        }
        let default_ttl = if kind == "bill" {
            BILL_LINK_DEFAULT_TTL_SECS
        } else {
            TRACK_LINK_DEFAULT_TTL_SECS
        };
        let ttl = v
            .get("ttl_secs")
            .and_then(Value::as_u64)
            .unwrap_or(default_ttl)
            .clamp(60, MAX_PUBLIC_LINK_TTL_SECS);
        let max_views = v
            .get("max_views")
            .and_then(Value::as_u64)
            .map(|n| (n as u32).clamp(1, 10_000));
        let exp = now.saturating_add(ttl);
        let secret = derived_link_secret(&self.cfg.realtime_ticket_secret, kind);
        let tok = issue_signed_link_token(&secret, kind, rid, exp);
        let hash = hex_encode(&sha256(tok.as_bytes()));
        self.links.records.insert(
            hash.clone(),
            SignedLinkRecord {
                token_sha256: hash,
                kind: kind.to_owned(),
                resource_id: rid.to_owned(),
                issued_by_user_id: sess.user_id.clone(),
                expires_at_unix: exp,
                max_views,
                view_count: 0,
                revoked_at_unix: None,
                created_unix: now,
            },
        );
        self.log_audit(&sess.user_id, "links.sign", rid, "*", now, kind);
        HttpResponse::json(
            "200 OK",
            json!({
                "kind": kind,
                "url_path": format!("/{kind}/{tok}"),
                "public_api_path": format!("/v1/public/{kind}/{tok}"),
                "token": tok,
                "expires_at_unix": exp,
                "max_views": max_views,
            }),
        )
    }

    fn lnk_list(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) {
            return r;
        }
        let list: Vec<_> = self.links.records.values().collect();
        HttpResponse::json("200 OK", json!({ "count": list.len(), "links": list }))
    }

    fn lnk_revoke(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if !matches!(
            sess.role,
            Role::Founder | Role::Owner | Role::Admin | Role::Manager
        ) {
            return HttpResponse::json("403 Forbidden", json!({ "error": "MANAGER_OR_HIGHER_REQUIRED" }));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let mut revoked = 0usize;
        if let Some(tok) = v.get("token").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let h = hex_encode(&sha256(tok.as_bytes()));
            if let Some(rec) = self.links.records.get_mut(&h) {
                if rec.revoked_at_unix.is_none() {
                    rec.revoked_at_unix = Some(now);
                    revoked += 1;
                }
            }
        } else if let Some(rid) = v.get("resource_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            for rec in self.links.records.values_mut().filter(|r| r.resource_id == rid && r.revoked_at_unix.is_none()) {
                rec.revoked_at_unix = Some(now);
                revoked += 1;
            }
        }
        self.log_audit(&sess.user_id, "links.revoke", "public_link", "*", now, &revoked.to_string());
        HttpResponse::json("200 OK", json!({ "ok": true, "revoked_count": revoked }))
    }

    fn lnk_resolve_public(&mut self, expected_kind: &str, token: &str, now: u64) -> HttpResponse {
        let secret = derived_link_secret(&self.cfg.realtime_ticket_secret, expected_kind);
        let (kind, resource_id) = match verify_signed_link_token(&secret, token, now) {
            Ok(pair) => pair,
            Err("LINK_EXPIRED") => {
                return HttpResponse::json("410 Gone", json!({ "error": "LINK_EXPIRED" }))
                    .with_header("Cache-Control", "no-store");
            }
            Err(code) => {
                return HttpResponse::json("401 Unauthorized", json!({ "error": code }))
                    .with_header("Cache-Control", "no-store");
            }
        };
        if kind != expected_kind {
            return HttpResponse::json("401 Unauthorized", json!({ "error": "LINK_PURPOSE_MISMATCH" }))
                .with_header("Cache-Control", "no-store");
        }
        let hash = hex_encode(&sha256(token.as_bytes()));
        let mut views = 1u32;
        let mut exp_unix = now;
        if let Some(rec) = self.links.records.get_mut(&hash) {
            if rec.revoked_at_unix.is_some() {
                return HttpResponse::json("410 Gone", json!({ "error": "LINK_REVOKED" }))
                    .with_header("Cache-Control", "no-store");
            }
            if rec.max_views.is_some_and(|cap| rec.view_count >= cap) {
                return HttpResponse::json("410 Gone", json!({ "error": "LINK_VIEW_LIMIT_REACHED" }))
                    .with_header("Cache-Control", "no-store");
            }
            rec.view_count += 1;
            views = rec.view_count;
            exp_unix = rec.expires_at_unix;
        }
        let order = self
            .orders
            .get(&resource_id)
            .or_else(|| self.orders.values().find(|o| o.invoice_no.as_deref() == Some(&resource_id)));
        let Some(o) = order else {
            return HttpResponse::json("404 Not Found", json!({ "error": "ORDER_NOT_FOUND" }))
                .with_header("Cache-Control", "no-store");
        };
        let outlet_name = self
            .outlets
            .get(&o.outlet_id)
            .map(|x| x.name.clone())
            .unwrap_or_default();
        let body = if expected_kind == "bill" {
            // Zero-PII guest bill projection (no customer_phone/email)
            let items: Vec<Value> = o
                .items
                .iter()
                .map(|it| json!({ "name": it.item_name, "qty": it.qty, "unit_price_paise": it.unit_price_paise }))
                .collect();
            json!({
                "kind": "bill",
                "outlet_name": outlet_name,
                "invoice_no": o.invoice_no,
                "business_date": o.business_date,
                "billing_state": o.lifecycle.billing,
                "items": items,
                "pricing": o.pricing,
                "views": views,
                "expires_at_unix": exp_unix,
            })
        } else {
            // Zero-PII live tracking projection (no prices, no customer/rider phone)
            let items: Vec<Value> = o
                .items
                .iter()
                .map(|it| json!({ "name": it.item_name, "qty": it.qty }))
                .collect();
            json!({
                "kind": "track",
                "outlet_name": outlet_name,
                "acceptance": o.lifecycle.acceptance,
                "kot": o.lifecycle.kot,
                "billing": o.lifecycle.billing,
                "items": items,
                "views": views,
                "expires_at_unix": exp_unix,
            })
        };
        HttpResponse::json("200 OK", body).with_header("Cache-Control", "no-store")
    }
}
