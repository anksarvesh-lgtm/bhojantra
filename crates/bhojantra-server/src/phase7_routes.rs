//! Phase 7 REST endpoints: BCG matrix, lift combos, upsells, stockout ETA,
//! Auto-86 pressure valve, EN/HI/Hinglish voice cart-intent, signed links,
//! GST IRP e-Invoice preview, and DPDP 2023 erasure.

use crate::backends::{HttpRequest, HttpResponse, ServerState};
use bhojantra_core::revenue_phase7::{
    apply_dpdp_erasure, build_irp_einvoice_preview, compute_bcg_matrix, compute_lift_combos,
    evaluate_auto_86, parse_voice_intent, stockout_eta_hours, suggest_cart_upsells,
    CustomerTaxRecord, MenuSaleSnapshot,
};
use serde_json::{json, Value};

impl ServerState {
    pub(crate) fn dispatch_phase7(&mut self, req: &HttpRequest, now: u64) -> Option<HttpResponse> {
        let resp = match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/v1/ai/bcg") => self.p7_bcg(req, now),
            ("POST", "/v1/ai/combos") => self.p7_combos(req, now),
            ("POST", "/v1/ai/upsell") => self.p7_upsell(req, now),
            ("POST", "/v1/ai/stockout-eta") => self.p7_stockout(req, now),
            ("POST", "/v1/ai/auto-86") => self.p7_auto86(req, now),
            ("POST", "/v1/ai/voice-intent") => self.p7_voice(req, now),
            ("POST", "/v1/gst/irp-preview") => self.p7_irp(req, now),
            ("POST", "/v1/dpdp/erase") => self.p7_dpdp_erase(req, now),
            _ => return None,
        };
        Some(resp)
    }

    fn p7_bcg(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(snaps) = serde_json::from_slice::<Vec<MenuSaleSnapshot>>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_SNAPSHOTS" }));
        };
        HttpResponse::json("200 OK", json!({ "matrix": compute_bcg_matrix(&snaps) }))
    }

    fn p7_combos(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let baskets: Vec<Vec<String>> = v.get("baskets").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        let pinned: Vec<(String, String)> = v.get("pinned_pairs").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        let min_sup = v.get("min_support").and_then(Value::as_u64).unwrap_or(2) as usize;
        let min_lift = v.get("min_lift_x100").and_then(Value::as_i64).unwrap_or(110);
        HttpResponse::json("200 OK", json!({ "combos": compute_lift_combos(&baskets, min_sup, min_lift, &pinned) }))
    }

    fn p7_upsell(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let cart: Vec<String> = v.get("cart_skus").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        let combos: Vec<bhojantra_core::revenue_phase7::ComboSuggestion> = v.get("combos").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        let max_c = v.get("max_count").and_then(Value::as_u64).unwrap_or(2) as usize;
        HttpResponse::json("200 OK", json!({ "upsells": suggest_cart_upsells(&cart, &combos, max_c) }))
    }

    fn p7_stockout(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let cur = v.get("current_qty_milli").and_then(Value::as_i64).unwrap_or(0);
        let samples: Vec<i64> = v.get("weekly_samples_milli").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        HttpResponse::json("200 OK", json!({ "eta_hours": stockout_eta_hours(cur, &samples) }))
    }

    fn p7_auto86(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let active = v.get("active_kds_tickets").and_then(Value::as_u64).unwrap_or(0) as usize;
        let max_t = v.get("max_kds_tickets").and_then(Value::as_u64).unwrap_or(15) as usize;
        let stocks: Vec<(String, i64)> = v.get("sku_stock_milli").cloned().and_then(|x| serde_json::from_value(x).ok()).unwrap_or_default();
        let min_s = v.get("min_stock_milli").and_then(Value::as_i64).unwrap_or(0);
        HttpResponse::json("200 OK", json!({ "decision": evaluate_auto_86(active, max_t, &stocks, min_s) }))
    }

    fn p7_voice(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let text = v.get("utterance").and_then(Value::as_str).unwrap_or("");
        HttpResponse::json("200 OK", json!({ "intent": parse_voice_intent(text), "pricing_source": "server_catalog_only" }))
    }

    fn p7_irp(&self, req: &HttpRequest, now: u64) -> HttpResponse {
        if let Err(r) = self.require_auth(req, now) { return r; }
        let Ok(v) = serde_json::from_slice::<Value>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_JSON" }));
        };
        let prev = build_irp_einvoice_preview(
            v.get("supplier_gstin").and_then(Value::as_str).unwrap_or(""),
            v.get("invoice_no").and_then(Value::as_str).unwrap_or(""),
            v.get("fy_code").and_then(Value::as_str).unwrap_or("2627"),
            v.get("hsn_sac").and_then(Value::as_str).unwrap_or("996331"),
            v.get("taxable_paise").and_then(Value::as_i64).unwrap_or(0),
            v.get("cgst_paise").and_then(Value::as_i64).unwrap_or(0),
            v.get("sgst_paise").and_then(Value::as_i64).unwrap_or(0),
            v.get("igst_paise").and_then(Value::as_i64).unwrap_or(0),
        );
        HttpResponse::json("200 OK", json!({ "einvoice": prev }))
    }

    fn p7_dpdp_erase(&mut self, req: &HttpRequest, now: u64) -> HttpResponse {
        let (_, sess) = match self.require_auth(req, now) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Ok(mut rec) = serde_json::from_slice::<CustomerTaxRecord>(&req.body) else {
            return HttpResponse::json("400 Bad Request", json!({ "error": "INVALID_RECORD" }));
        };
        let cid = rec.customer_id.clone();
        apply_dpdp_erasure(&mut rec);
        self.log_audit(&sess.user_id, "dpdp.erase", &cid, "*", now, "PII stripped; GST invoice retained");
        HttpResponse::json("200 OK", json!({ "record": rec }))
    }
}
