//! Phase 7 Revenue Intelligence, Forecasting, Auto-86, Voice/Cart Intent,
//! Payment Terminals, Signed `/bill` & `/track` Links, GST IRP & DPDP 2023.
//! Strictly clean-room pure Rust with exact integer arithmetic (`i64` paise / `i128`).

use crate::security::{ct_eq, hex_encode, hmac_sha256, sha256};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

// ── 1. BCG Menu Engineering Matrix (Historical Price Snapshots Only) ─────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuSaleSnapshot {
    pub sku: String,
    pub name: String,
    pub qty_sold: i64,
    pub unit_price_snapshot_paise: i64,
    pub unit_cost_snapshot_paise: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BcgClass {
    Star,
    Plowhorse,
    Puzzle,
    Dog,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BcgEntry {
    pub sku: String,
    pub name: String,
    pub qty_sold: i64,
    pub unit_margin_paise: i64,
    pub total_revenue_paise: i64,
    pub class: BcgClass,
}

fn median_i64(vals: &mut [i64]) -> i64 {
    if vals.is_empty() {
        return 0;
    }
    vals.sort_unstable();
    let mid = vals.len() / 2;
    if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        (vals[mid - 1] + vals[mid]) / 2
    }
}

/// Classifies dishes using historical price/cost snapshots (immune to later menu edits).
pub fn compute_bcg_matrix(snapshots: &[MenuSaleSnapshot]) -> Vec<BcgEntry> {
    if snapshots.is_empty() {
        return Vec::new();
    }
    let mut agg: BTreeMap<String, (String, i64, i64, i64)> = BTreeMap::new();
    for s in snapshots {
        if s.qty_sold <= 0 {
            continue;
        }
        let rev = s.unit_price_snapshot_paise * s.qty_sold;
        let cost = s.unit_cost_snapshot_paise * s.qty_sold;
        agg.entry(s.sku.clone())
            .and_modify(|e| {
                e.1 += s.qty_sold;
                e.2 += rev;
                e.3 += cost;
            })
            .or_insert_with(|| (s.name.clone(), s.qty_sold, rev, cost));
    }
    let mut qtys: Vec<i64> = agg.values().map(|e| e.1).collect();
    let mut margins: Vec<i64> = agg
        .values()
        .map(|e| (e.2 - e.3) / e.1.max(1))
        .collect();
    let med_qty = median_i64(&mut qtys);
    let med_margin = median_i64(&mut margins);

    agg.into_iter()
        .map(|(sku, (name, qty, rev, cost))| {
            let unit_margin = (rev - cost) / qty.max(1);
            let high_pop = qty >= med_qty;
            let high_mar = unit_margin >= med_margin;
            let class = match (high_pop, high_mar) {
                (true, true) => BcgClass::Star,
                (true, false) => BcgClass::Plowhorse,
                (false, true) => BcgClass::Puzzle,
                (false, false) => BcgClass::Dog,
            };
            BcgEntry {
                sku,
                name,
                qty_sold: qty,
                unit_margin_paise: unit_margin,
                total_revenue_paise: rev,
                class,
            }
        })
        .collect()
}

// ── 2. Lift-Based Market-Basket Combos + Bidirectional Promo Pinning ─────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComboSuggestion {
    pub sku_a: String,
    pub sku_b: String,
    pub support_count: usize,
    pub lift_x100: i64, // 100 = 1.00x lift
    pub pinned: bool,
}

fn canonical_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_owned(), b.to_owned())
    } else {
        (b.to_owned(), a.to_owned())
    }
}

pub fn compute_lift_combos(
    baskets: &[Vec<String>],
    min_support: usize,
    min_lift_x100: i64,
    pinned_pairs: &[(String, String)],
) -> Vec<ComboSuggestion> {
    let n = baskets.len();
    if n == 0 {
        return Vec::new();
    }
    let pinned_set: BTreeSet<(String, String)> = pinned_pairs
        .iter()
        .map(|(a, b)| canonical_pair(a, b))
        .collect();

    let mut item_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut pair_counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    for b in baskets {
        let uniq: Vec<String> = b
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        for sku in &uniq {
            *item_counts.entry(sku.clone()).or_insert(0) += 1;
        }
        for i in 0..uniq.len() {
            for j in (i + 1)..uniq.len() {
                let key = canonical_pair(&uniq[i], &uniq[j]);
                *pair_counts.entry(key).or_insert(0) += 1;
            }
        }
    }

    let mut out = Vec::new();
    for ((a, b), count) in pair_counts {
        let pinned = pinned_set.contains(&(a.clone(), b.clone()));
        let ca = *item_counts.get(&a).unwrap_or(&1) as i128;
        let cb = *item_counts.get(&b).unwrap_or(&1) as i128;
        let lift_x100 = ((count as i128) * (n as i128) * 100) / (ca * cb).max(1);
        if pinned || (count >= min_support && (lift_x100 as i64) >= min_lift_x100) {
            out.push(ComboSuggestion {
                sku_a: a,
                sku_b: b,
                support_count: count,
                lift_x100: lift_x100 as i64,
                pinned,
            });
        }
    }
    // Include any pinned pair even with 0 basket occurrences yet
    for (a, b) in pinned_set {
        if !out.iter().any(|c| c.sku_a == a && c.sku_b == b) {
            out.push(ComboSuggestion {
                sku_a: a,
                sku_b: b,
                support_count: 0,
                lift_x100: 100,
                pinned: true,
            });
        }
    }
    out.sort_by(|x, y| y.pinned.cmp(&x.pinned).then(y.lift_x100.cmp(&x.lift_x100)));
    out
}

/// Suggests 1..=2 cart-aware add-ons, honoring bidirectional promo pairs.
pub fn suggest_cart_upsells(
    cart_skus: &[String],
    combos: &[ComboSuggestion],
    max_count: usize,
) -> Vec<String> {
    let cap = max_count.clamp(1, 2);
    let in_cart: BTreeSet<&str> = cart_skus.iter().map(String::as_str).collect();
    let mut picked = Vec::new();
    for c in combos {
        if picked.len() >= cap {
            break;
        }
        let candidate = if in_cart.contains(c.sku_a.as_str()) && !in_cart.contains(c.sku_b.as_str()) {
            Some(&c.sku_b)
        } else if in_cart.contains(c.sku_b.as_str()) && !in_cart.contains(c.sku_a.as_str()) {
            Some(&c.sku_a)
        } else {
            None
        };
        if let Some(sku) = candidate {
            if !picked.contains(sku) {
                picked.push(sku.clone());
            }
        }
    }
    picked
}

// ── 3. 6-Week Median Baseline Forecasting & Stockout ETA ─────────────────────

/// Computes estimated hours until stockout from up to 6 weekly usage samples (`milli` units).
pub fn stockout_eta_hours(current_qty_milli: i64, weekly_samples_milli: &[i64]) -> Option<u64> {
    if current_qty_milli <= 0 {
        return Some(0);
    }
    let mut samples: Vec<i64> = weekly_samples_milli
        .iter()
        .copied()
        .filter(|&x| x > 0)
        .take(6)
        .collect();
    if samples.is_empty() {
        return None;
    }
    let median_weekly = median_i64(&mut samples);
    if median_weekly <= 0 {
        return None;
    }
    let hours = (i128::from(current_qty_milli) * 168) / i128::from(median_weekly);
    Some(hours as u64)
}

// ── 4. Auto-86 Pressure Valve ────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Auto86Decision {
    pub pause_new_orders: bool,
    pub unavailable_skus: Vec<String>,
    pub reason: String,
}

pub fn evaluate_auto_86(
    active_kds_tickets: usize,
    max_kds_tickets: usize,
    sku_stock_milli: &[(String, i64)],
    min_stock_milli: i64,
) -> Auto86Decision {
    let pause_new_orders = active_kds_tickets >= max_kds_tickets.max(1);
    let unavailable_skus: Vec<String> = sku_stock_milli
        .iter()
        .filter(|(_, q)| *q <= min_stock_milli)
        .map(|(s, _)| s.clone())
        .collect();
    let reason = if pause_new_orders {
        format!("Kitchen load {active_kds_tickets}/{max_kds_tickets} — new digital orders throttled")
    } else if !unavailable_skus.is_empty() {
        format!("{} SKU(s) auto-86'd below safety stock", unavailable_skus.len())
    } else {
        "Normal capacity".to_owned()
    };
    Auto86Decision {
        pause_new_orders,
        unavailable_skus,
        reason,
    }
}

// ── 5. Authenticated EN / HI / Hinglish Cart-Intent Schema (Zero Client Prices)

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum VoiceIntentAction {
    AddItem { item_hint: String, qty: u8 },
    RemoveItem { item_hint: String },
    Checkout,
    AskPrice { item_hint: String },
    Unknown { raw: String },
}

fn parse_qty_token(tok: &str) -> Option<u8> {
    match tok.to_ascii_lowercase().as_str() {
        "1" | "one" | "ek" | "एक" => Some(1),
        "2" | "two" | "do" | "दो" => Some(2),
        "3" | "three" | "teen" | "तीन" => Some(3),
        "4" | "four" | "char" | "चार" => Some(4),
        "5" | "five" | "paanch" | "panch" | "पांच" => Some(5),
        other => other.parse::<u8>().ok().filter(|&n| (1..=50).contains(&n)),
    }
}

/// Deterministic EN / HI / Hinglish cart-intent parser (server ALWAYS looks up catalog prices).
pub fn parse_voice_intent(utterance: &str) -> VoiceIntentAction {
    let clean = utterance.trim();
    let lower = clean.to_lowercase();
    if lower.contains("checkout")
        || lower.contains("bill")
        || lower.contains("बिल")
        || lower.contains("pay")
    {
        return VoiceIntentAction::Checkout;
    }
    if lower.contains("price") || lower.contains("rate") || lower.contains("कितने") {
        let hint = lower
            .replace("price", "")
            .replace("rate", "")
            .replace("of", "")
            .trim()
            .to_owned();
        return VoiceIntentAction::AskPrice { item_hint: hint };
    }
    if lower.contains("remove") || lower.contains("cancel") || lower.contains("hata") || lower.contains("हटा") {
        let hint = lower
            .split_whitespace()
            .filter(|w| !matches!(*w, "remove" | "cancel" | "hata" | "hatao" | "do" | "karo" | "हटा"))
            .collect::<Vec<_>>()
            .join(" ");
        return VoiceIntentAction::RemoveItem { item_hint: hint };
    }
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    let mut qty = 1u8;
    let mut rest = Vec::new();
    for t in tokens {
        if let Some(n) = parse_qty_token(t) {
            qty = n;
        } else if !matches!(t, "add" | "order" | "karo" | "kar" | "de" | "dena" | "please" | "plz" | "aur" | "lagao" | "लगाओ") {
            rest.push(t);
        }
    }
    if !rest.is_empty() {
        VoiceIntentAction::AddItem {
            item_hint: rest.join(" "),
            qty,
        }
    } else {
        VoiceIntentAction::Unknown { raw: clean.to_owned() }
    }
}

// ── 6. Pluggable `PaymentTerminal` & Regional Adapters ───────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaymentRail {
    UpiIntent,
    Razorpay,
    Cashfree,
    Stripe,
    Square,
    Pix,
    Sepa,
    Qris,
}

pub fn build_upi_intent_uri(vpa: &str, merchant: &str, amount_paise: i64, order_ref: &str) -> String {
    let inr = format!("{}.{:02}", amount_paise / 100, amount_paise.abs() % 100);
    let m_enc = merchant.trim().replace(' ', "%20");
    format!("upi://pay?pa={}&pn={m_enc}&tr={order_ref}&am={inr}&cu=INR", vpa.trim())
}

// ── 7. Signed `/bill/[token]` & `/track/[token]` Expiring Links ──────────────

pub fn issue_signed_link_token(secret: &str, kind: &str, resource_id: &str, expires_unix: u64) -> String {
    let payload = format!("{kind}:{resource_id}:{expires_unix}");
    let sig = &hex_encode(&hmac_sha256(secret.as_bytes(), payload.as_bytes()))[..24];
    format!("{kind}.{resource_id}.{expires_unix}.{sig}")
}

pub fn verify_signed_link_token(secret: &str, token: &str, now_unix: u64) -> Result<(String, String), &'static str> {
    let mut parts = token.split('.');
    let (Some(kind), Some(res_id), Some(exp_s), Some(sig)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("MALFORMED_LINK_TOKEN");
    };
    if parts.next().is_some() {
        return Err("MALFORMED_LINK_TOKEN");
    }
    let exp = exp_s.parse::<u64>().map_err(|_| "INVALID_LINK_EXPIRY")?;
    if now_unix >= exp {
        return Err("LINK_EXPIRED");
    }
    let payload = format!("{kind}:{res_id}:{exp}");
    let expected = &hex_encode(&hmac_sha256(secret.as_bytes(), payload.as_bytes()))[..24];
    if !ct_eq(expected.as_bytes(), sig.to_ascii_lowercase().as_bytes()) {
        return Err("INVALID_LINK_SIGNATURE");
    }
    Ok((kind.to_owned(), res_id.to_owned()))
}

// ── 8. GST Rule 46 / IRP e-Invoice Payload + DPDP 2023 Erasure ───────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrpEinvoicePreview {
    pub supplier_gstin: String,
    pub invoice_no: String,
    pub fy_code: String,
    pub hsn_sac: String,
    pub taxable_paise: i64,
    pub cgst_paise: i64,
    pub sgst_paise: i64,
    pub igst_paise: i64,
    pub irn_sha256: String,
}

pub fn build_irp_einvoice_preview(
    supplier_gstin: &str,
    invoice_no: &str,
    fy_code: &str,
    hsn_sac: &str,
    taxable_paise: i64,
    cgst_paise: i64,
    sgst_paise: i64,
    igst_paise: i64,
) -> IrpEinvoicePreview {
    let irn_input = format!("{supplier_gstin}|{invoice_no}|{fy_code}|TAX");
    IrpEinvoicePreview {
        supplier_gstin: supplier_gstin.to_owned(),
        invoice_no: invoice_no.to_owned(),
        fy_code: fy_code.to_owned(),
        hsn_sac: hsn_sac.to_owned(),
        taxable_paise,
        cgst_paise,
        sgst_paise,
        igst_paise,
        irn_sha256: hex_encode(&sha256(irn_input.as_bytes())),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerTaxRecord {
    pub customer_id: String,
    pub name: String,
    pub phone: String,
    pub email: String,
    pub invoice_no: String,
    pub total_paise: i64,
    pub anonymized: bool,
}

/// DPDP Act 2023 erasure: strips customer PII while retaining legally mandated GST invoice ledger data.
pub fn apply_dpdp_erasure(rec: &mut CustomerTaxRecord) {
    rec.name = "[ERASED-DPDP]".to_owned();
    rec.phone = String::new();
    rec.email = String::new();
    rec.anonymized = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bcg_historical_snapshot_combos_upsell_and_stockout_eta() {
        let matrix = compute_bcg_matrix(&[
            MenuSaleSnapshot { sku: "chai".into(), name: "Chai".into(), qty_sold: 100, unit_price_snapshot_paise: 4000, unit_cost_snapshot_paise: 1000 },
            MenuSaleSnapshot { sku: "toast".into(), name: "Toast".into(), qty_sold: 20, unit_price_snapshot_paise: 5000, unit_cost_snapshot_paise: 4000 },
        ]);
        assert_eq!(matrix.iter().find(|e| e.sku == "chai").unwrap().class, BcgClass::Star);
        assert_eq!(matrix.iter().find(|e| e.sku == "toast").unwrap().class, BcgClass::Dog);

        let baskets = vec![
            vec!["chai".into(), "samosa".into()],
            vec!["chai".into(), "samosa".into()],
            vec!["coffee".into()],
            vec!["tea".into()],
        ];
        let combos = compute_lift_combos(&baskets, 2, 120, &[("coffee".into(), "cookie".into())]);
        assert!(combos.iter().any(|c| c.pinned && c.sku_a == "coffee" && c.sku_b == "cookie"));
        let up = suggest_cart_upsells(&["cookie".into()], &combos, 2); // reverse direction!
        assert_eq!(up, vec!["coffee".to_owned()]);

        // Median of [7000, 7000, 7000, 50000] is 7000/week -> 1000/day -> 3500 = 84 hrs
        assert_eq!(stockout_eta_hours(3_500, &[7_000, 7_000, 7_000, 50_000]), Some(84));

        let a86 = evaluate_auto_86(12, 10, &[("cake".into(), 0), ("chai".into(), 5000)], 100);
        assert!(a86.pause_new_orders);
        assert_eq!(a86.unavailable_skus, vec!["cake".to_owned()]);
    }

    #[test]
    fn voice_intent_upi_signed_links_irp_and_dpdp_erasure() {
        assert_eq!(
            parse_voice_intent("do masala chai add karo"),
            VoiceIntentAction::AddItem { item_hint: "masala chai".into(), qty: 2 }
        );
        assert_eq!(parse_voice_intent("बिल बनाओ"), VoiceIntentAction::Checkout);

        let uri = build_upi_intent_uri("pay@bhojantra", "BHOJANTRA Cafe", 12_550, "ORD-9");
        assert!(uri.contains("am=125.50") && uri.contains("cu=INR"));

        let tok = issue_signed_link_token("link-secret-0123456789", "bill", "BJ01-2627-000001", 2_000);
        assert_eq!(verify_signed_link_token("link-secret-0123456789", &tok, 1_500).unwrap(), ("bill".into(), "BJ01-2627-000001".into()));
        assert_eq!(verify_signed_link_token("link-secret-0123456789", &tok, 2_001), Err("LINK_EXPIRED"));

        let irp = build_irp_einvoice_preview("09ABCDE1234F1Z5", "BJ01-2627-000001", "2627", "996331", 10_000, 250, 250, 0);
        assert_eq!(irp.irn_sha256.len(), 64);

        let mut cust = CustomerTaxRecord {
            customer_id: "C1".into(),
            name: "Asha".into(),
            phone: "9876543210".into(),
            email: "a@b.com".into(),
            invoice_no: "BJ01-2627-000001".into(),
            total_paise: 10_500,
            anonymized: false,
        };
        apply_dpdp_erasure(&mut cust);
        assert!(cust.anonymized && cust.phone.is_empty() && cust.email.is_empty());
        assert_eq!(cust.invoice_no, "BJ01-2627-000001");
        assert_eq!(cust.total_paise, 10_500);
    }
}
