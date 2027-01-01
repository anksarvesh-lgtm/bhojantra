//! Persistent Excel (`.xlsx`) customer memory store shared across macOS, Windows, and Android.
//! Reuses `crate::xlsx_io::{export_table_xlsx, parse_tabular_xlsx}` (zero new crates, CWE-1236 safe).
//! Every completed/sent bill upserts the customer's details into `customers_memory.xlsx`, and POS
//! reads this workbook back on launch as live autocomplete / auto-recall memory.

use crate::models::OrderRecord;
use crate::xlsx_io::{export_table_xlsx, format_paise_inr_exact, parse_amount_paise_exact, parse_tabular_xlsx, CsvCell};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MEMORY_FILENAME: &str = "customers_memory.xlsx";
pub const MEMORY_SHEET_NAME: &str = "Customers";
pub const MEMORY_HEADERS: &[&str] = &[
    "Mobile",
    "CountryCode",
    "Name",
    "Address",
    "OrderCount",
    "TotalSpentINR",
    "LastOrderDate",
    "LastTracking",
    "LastOrderType",
    "LastItems",
    "Notes",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerMemory {
    pub mobile: String,
    pub country_code: String,
    pub name: String,
    pub address: String,
    pub order_count: u64,
    pub total_spent_paise: i64,
    pub last_order_date: String,
    pub last_tracking: String,
    pub last_order_type: String,
    pub last_items: String,
    pub notes: String,
}

impl CustomerMemory {
    pub fn total_spent_inr(&self) -> f64 {
        self.total_spent_paise as f64 / 100.0
    }

    pub fn digits_only(&self) -> String {
        self.mobile.chars().filter(char::is_ascii_digit).collect()
    }
}

/// Platform app-data path for `customers_memory.xlsx` (`None` on Android unless provided by host).
pub fn default_xlsx_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join("Library")
                .join("Application Support")
                .join("CampusWaliCoffee")
                .join(MEMORY_FILENAME)
        })
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|d| {
            PathBuf::from(d)
                .join("CampusWaliCoffee")
                .join(MEMORY_FILENAME)
        })
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows"), not(target_os = "android")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|d| d.join("CampusWaliCoffee").join(MEMORY_FILENAME))
    }
    #[cfg(target_os = "android")]
    {
        None
    }
}

fn clean_cell_text(raw: &str) -> String {
    raw.trim().trim_start_matches('\'').trim().to_owned()
}

fn normalize_key(mobile: &str) -> String {
    let trimmed = mobile.trim();
    let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('+') {
        format!("+{digits}")
    } else if digits.len() == 10 {
        format!("+91{digits}")
    } else {
        format!("+{digits}")
    }
}

fn extract_country_code(mobile: &str) -> String {
    let digits: String = mobile.chars().filter(char::is_ascii_digit).collect();
    if mobile.starts_with("+91") || (digits.len() == 12 && digits.starts_with("91")) || digits.len() == 10 {
        "+91".to_owned()
    } else if mobile.starts_with("+971") {
        "+971".to_owned()
    } else if mobile.starts_with("+44") {
        "+44".to_owned()
    } else if mobile.starts_with("+65") {
        "+65".to_owned()
    } else if mobile.starts_with("+1") {
        "+1".to_owned()
    } else {
        "+91".to_owned()
    }
}

/// Loads saved customer memories from an `.xlsx` workbook (returns empty if missing or unreadable).
pub fn load_from_path(path: &Path) -> Vec<CustomerMemory> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    let Ok(sheet) = parse_tabular_xlsx(MEMORY_FILENAME, &bytes) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(sheet.rows.len());
    for row in sheet.rows {
        let get = |idx: usize| row.cells.get(idx).map(|s| clean_cell_text(s)).unwrap_or_default();
        let mobile = normalize_key(&get(0));
        if mobile.is_empty() {
            continue;
        }
        let cc = {
            let raw = get(1);
            if raw.is_empty() { extract_country_code(&mobile) } else { raw }
        };
        let order_count = get(4).parse::<u64>().unwrap_or(1).max(1);
        let total_spent_paise = parse_amount_paise_exact(&get(5)).unwrap_or(0);
        out.push(CustomerMemory {
            mobile,
            country_code: cc,
            name: get(2),
            address: get(3),
            order_count,
            total_spent_paise,
            last_order_date: get(6),
            last_tracking: get(7),
            last_order_type: get(8),
            last_items: get(9),
            notes: get(10),
        });
    }
    out
}

/// Atomically writes all customer memories to a spec-compliant `.xlsx` workbook.
pub fn save_to_path(path: &Path, records: &[CustomerMemory]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Create memory dir failed: {e}"))?;
    }
    let rows: Vec<Vec<CsvCell>> = records
        .iter()
        .map(|r| {
            vec![
                CsvCell::Text(r.mobile.clone()),
                CsvCell::Text(r.country_code.clone()),
                CsvCell::Text(r.name.clone()),
                CsvCell::Text(r.address.clone()),
                CsvCell::Int(r.order_count as i64),
                CsvCell::Text(format_paise_inr_exact(r.total_spent_paise)),
                CsvCell::Text(r.last_order_date.clone()),
                CsvCell::Text(r.last_tracking.clone()),
                CsvCell::Text(r.last_order_type.clone()),
                CsvCell::Text(r.last_items.clone()),
                CsvCell::Text(r.notes.clone()),
            ]
        })
        .collect();
    let bytes = export_table_xlsx(MEMORY_SHEET_NAME, MEMORY_HEADERS, &rows)
        .map_err(|e| e.to_owned())?;
    let tmp = path.with_extension("xlsx.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("Write Excel memory failed: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("Commit Excel memory failed: {e}"))?;
    Ok(())
}

pub fn load_default() -> Vec<CustomerMemory> {
    #[cfg(test)]
    {
        Vec::new()
    }
    #[cfg(not(test))]
    {
        default_xlsx_path()
            .map(|p| load_from_path(&p))
            .unwrap_or_default()
    }
}

pub fn save_default(records: &[CustomerMemory]) -> Result<PathBuf, String> {
    let path = default_xlsx_path().ok_or_else(|| "No local app-data path on this platform".to_owned())?;
    save_to_path(&path, records)?;
    Ok(path)
}

/// Upserts a customer memory record from a completed/submitted order.
/// Preserves existing real names/addresses if the new bill omitted them.
pub fn upsert_from_order(records: &mut Vec<CustomerMemory>, order: &OrderRecord, now_str: &str) {
    let mobile = normalize_key(&order.customer_phone);
    if mobile.is_empty() {
        return;
    }
    let cc = extract_country_code(&mobile);
    let clean_name = order.customer_name.trim();
    let has_real_name = !clean_name.is_empty() && !clean_name.eq_ignore_ascii_case("Walk-in Guest");
    let addr = order.delivery_address.as_deref().unwrap_or("").trim();
    let items_summary = order
        .items
        .iter()
        .take(6)
        .map(|l| format!("{}x {}", l.qty, l.name))
        .collect::<Vec<_>>()
        .join(", ");
    let order_paise = ((order.total_amount + order.tip_amount) * 100.0).round() as i64;
    let note = order.note_for_chef.trim();

    if let Some(existing) = records.iter_mut().find(|r| r.mobile == mobile) {
        existing.order_count = existing.order_count.saturating_add(1);
        existing.total_spent_paise = existing.total_spent_paise.saturating_add(order_paise.max(0));
        if has_real_name {
            existing.name = clean_name.to_owned();
        }
        if !addr.is_empty() {
            existing.address = addr.to_owned();
        }
        existing.last_order_date = now_str.to_owned();
        existing.last_tracking = order.tracking.clone();
        existing.last_order_type = order.order_type.label().to_owned();
        if !items_summary.is_empty() {
            existing.last_items = items_summary;
        }
        if !note.is_empty() {
            existing.notes = note.to_owned();
        }
        let moved = existing.clone();
        records.retain(|r| r.mobile != mobile);
        records.insert(0, moved);
    } else {
        records.insert(
            0,
            CustomerMemory {
                mobile,
                country_code: cc,
                name: if has_real_name { clean_name.to_owned() } else { String::new() },
                address: addr.to_owned(),
                order_count: 1,
                total_spent_paise: order_paise.max(0),
                last_order_date: now_str.to_owned(),
                last_tracking: order.tracking.clone(),
                last_order_type: order.order_type.label().to_owned(),
                last_items: items_summary,
                notes: note.to_owned(),
            },
        );
    }
}

pub fn find_exact<'a>(records: &'a [CustomerMemory], normalized_phone: &str) -> Option<&'a CustomerMemory> {
    let key = normalize_key(normalized_phone);
    records.iter().find(|r| r.mobile == key)
}

/// Finds up to `limit` saved customer memories matching typed phone digits or name substring.
pub fn search_matches<'a>(records: &'a [CustomerMemory], query: &str, limit: usize) -> Vec<&'a CustomerMemory> {
    let q = query.trim();
    if q.len() < 3 {
        return Vec::new();
    }
    let digits: String = q.chars().filter(char::is_ascii_digit).collect();
    let lower = q.to_ascii_lowercase();
    records
        .iter()
        .filter(|r| {
            (!digits.is_empty() && r.digits_only().contains(&digits))
                || (!r.name.is_empty() && r.name.to_ascii_lowercase().contains(&lower))
        })
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{CartLine, OrderType, PaymentMethod, TaxRule};

    fn sample_order(tracking: &str, phone: &str, name: &str, addr: Option<&str>, total: f64, note: &str) -> OrderRecord {
        OrderRecord {
            id: 10,
            uuid: "0194-test".into(),
            outlet_id: "out-main".into(),
            tracking: tracking.into(),
            kot_no: "K-10".into(),
            order_type: OrderType::Delivery,
            table_id: None,
            table_label: None,
            pickup_point: None,
            delivery_address: addr.map(str::to_owned),
            delivery_rider: None,
            delivery_fee: 0.0,
            coupon_code: None,
            customer_name: name.into(),
            customer_phone: phone.into(),
            chef_name: None,
            note_for_chef: note.into(),
            items: vec![CartLine {
                line_id: 1,
                product_id: 1,
                variant_name: None,
                name: "Cold Coffee".into(),
                sku: "CWC-201".into(),
                unit_price: total,
                unit_cost: 20.0,
                qty: 2,
                modifiers: vec![],
                note: String::new(),
                is_ready: false,
                is_bar_type: true,
                tax_rule: TaxRule::default(),
                sub_total: total,
                sub_total_before_tax: total,
                tax_amount: 0.0,
            }],
            tax_rule: TaxRule::default(),
            tax_amount: 0.0,
            discount_rate: 0.0,
            discount_is_percent: false,
            tip_amount: 0.0,
            total_amount: total,
            refunded_amount: 0.0,
            stage: crate::models::KdsStage::New,
            paid: true,
            voided: false,
            payment_method: Some(PaymentMethod::Upi),
            split_payments: vec![],
            razorpay_verified: false,
            elapsed_minutes: 0,
            is_digital_menu: false,
            online_source: crate::models::OnlineOrderSource::WalkIn,
            lifecycle: crate::ledger_math::OrderLifecycle::default(),
            temp_offline_id: None,
        }
    }

    #[test]
    fn xlsx_round_trip_and_memory_accumulation() {
        let mut records = Vec::new();
        let o1 = sample_order("ORD-1", "+919876543210", "Rahul Sharma", Some("Hostel B, Room 204"), 160.50, "Less sugar");
        let o2 = sample_order("ORD-2", "+919876543210", "Walk-in Guest", None, 99.50, "");
        upsert_from_order(&mut records, &o1, "2026-12-31 22:00");
        upsert_from_order(&mut records, &o2, "2026-12-31 23:10");

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, "Rahul Sharma", "Walk-in Guest must not overwrite real saved name");
        assert_eq!(records[0].address, "Hostel B, Room 204");
        assert_eq!(records[0].order_count, 2);
        assert_eq!(records[0].total_spent_paise, 26000);
        assert_eq!(records[0].notes, "Less sugar");

        let tmp = std::env::temp_dir().join(format!("bhojantra_mem_test_{}.xlsx", std::process::id()));
        save_to_path(&tmp, &records).expect("save xlsx");
        let loaded = load_from_path(&tmp);
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].mobile, "+919876543210");
        assert_eq!(loaded[0].name, "Rahul Sharma");
        assert_eq!(loaded[0].address, "Hostel B, Room 204");
        assert_eq!(loaded[0].order_count, 2);
        assert_eq!(loaded[0].total_spent_paise, 26000);
        assert_eq!(loaded[0].last_tracking, "ORD-2");
        assert_eq!(search_matches(&loaded, "9876", 3).len(), 1);
        assert!(find_exact(&loaded, "+919876543210").is_some());
    }
}
