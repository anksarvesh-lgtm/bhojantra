//! Pure-Rust `.xlsx` & `.csv` cash-counter import/export engine.
//! Security & integrity guarantees:
//! - Hard limits: <= 5 MB file, <= 2,000 data rows, INR 1 Cr per row
//! - Rejects macro workbooks (`.xlsm`/`.xltm`/`.xlsb`/`.xls`, `vbaProject`, `macrosheets`)
//! - Rejects encrypted ZIPs and worksheet formulas (`<f`)
//! - ZIP-bomb caps: <= 64 entries, <= 20 MB/entry, <= 40 MB total uncompressed
//! - CWE-1236 formula-injection neutralization on export (`'`, `=`, `+`, `-`, `@`, `\t`, `\r`)
//! - 15 strict cash categories, duplicate detection key, and immutable batch reversal helper

use crate::ledger_math::{MAX_CASH_AMOUNT_PAISE, MAX_EXCEL_BYTES, MAX_EXCEL_ROWS};
use miniz_oxide::inflate::decompress_to_vec;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub const MAX_ZIP_ENTRIES: usize = 64;
pub const MAX_ZIP_ENTRY_UNCOMPRESSED: usize = 20 * 1024 * 1024;
pub const MAX_ZIP_TOTAL_UNCOMPRESSED: usize = 40 * 1024 * 1024;
pub const MAX_EXPORT_XLSX_ROWS: usize = 5_000;
pub const MAX_CSV_IMPORT_COLS: usize = 100;

/// Exact 15 strict cash-counter categories shared with `bhojantra-server`.
pub const CASH_CATEGORIES: [&str; 15] = [
    "opening_float",
    "cash_sale",
    "petty_expense",
    "vendor_payout",
    "staff_advance",
    "owner_draw",
    "bank_deposit",
    "refund_payout",
    "tip_payout",
    "delivery_cod",
    "packaging_buy",
    "utility_bill",
    "maintenance",
    "correction_in",
    "correction_out",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashImportRow {
    pub row_number: usize,
    pub business_date: String,
    pub category: String,
    pub direction: String, // "in" or "out"
    pub amount_paise: i64,
    pub note: String,
}

impl CashImportRow {
    pub fn dedup_key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}",
            self.business_date.trim(),
            self.category.trim().to_ascii_lowercase(),
            self.direction.trim().to_ascii_lowercase(),
            self.amount_paise,
            self.note.trim().to_ascii_lowercase()
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CashImportResult {
    pub accepted: Vec<CashImportRow>,
    pub duplicates_skipped: usize,
}

/// Neutralizes CWE-1236 spreadsheet formula injection on CSV/XLSX export.
/// Strips NUL bytes and prefixes `'`, `=`, `+`, `-`, `@`, `\t`, `\r`, `\n` (including
/// after leading whitespace) with a single apostrophe so spreadsheets never execute text.
pub fn sanitize_spreadsheet_cell(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|&c| c != '\0').collect();
    let starts_dangerous = cleaned
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r' | '\n' | '\''));
    let trimmed_dangerous = cleaned
        .trim_start()
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@'));
    if starts_dangerous || trimmed_dangerous {
        format!("'{cleaned}")
    } else {
        cleaned
    }
}

/// Pure-integer paise to INR decimal string (zero floating-point rounding drift).
pub fn format_paise_inr_exact(paise: i64) -> String {
    let sign = if paise < 0 { "-" } else { "" };
    let abs = paise.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// Sanitizes an export download filename to safe ASCII (`[A-Za-z0-9._-]`), preventing
/// path traversal and HTTP header injection (CRLF/quotes).
pub fn safe_export_filename(base: &str, ext: &str) -> String {
    let clean_base: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    let clean_base = clean_base.trim_matches('-');
    let clean_ext: String = ext
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect::<String>()
        .to_ascii_lowercase();
    let b = if clean_base.is_empty() { "export" } else { clean_base };
    let e = if clean_ext.is_empty() { "csv" } else { clean_ext.as_str() };
    format!("{b}.{e}")
}

/// RFC 4180 CSV options controlling Excel UTF-8 BOM, line endings, delimiter, and row cap.
#[derive(Debug, Clone, Copy)]
pub struct CsvOptions {
    pub include_bom: bool,
    pub crlf: bool,
    pub delimiter: char,
    pub max_rows: usize,
}

impl Default for CsvOptions {
    fn default() -> Self {
        Self {
            include_bom: true,
            crlf: true,
            delimiter: ',',
            max_rows: 5_000,
        }
    }
}

/// Typed CSV cell so numeric/money columns stay numeric while all text cells are CWE-1236 guarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsvCell {
    Empty,
    Text(String),
    Int(i64),
    MoneyPaise(i64),
    Bool(bool),
}

/// Escapes a single text field per RFC 4180 after applying CWE-1236 formula neutralization.
pub fn csv_escape_field(raw: &str, delimiter: char) -> String {
    let safe = sanitize_spreadsheet_cell(raw);
    let needs_quote = safe.contains([delimiter, ',', ';', '"', '\r', '\n'])
        || safe.starts_with(' ')
        || safe.ends_with(' ');
    if needs_quote {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

/// Renders a complete, RFC 4180 + CWE-1236 hardened CSV document with optional UTF-8 BOM
/// (ensuring Excel opens Hindi text and the `₹` symbol properly).
pub fn build_safe_csv_document(
    headers: &[&str],
    rows: &[Vec<CsvCell>],
    options: CsvOptions,
) -> Result<String, &'static str> {
    if rows.len() > options.max_rows {
        return Err("CSV export exceeds maximum allowed row limit");
    }
    let delim = match options.delimiter {
        ',' | ';' | '\t' => options.delimiter,
        _ => ',',
    };
    let eol = if options.crlf { "\r\n" } else { "\n" };
    let mut out = String::new();
    if options.include_bom {
        out.push('\u{FEFF}');
    }
    let delim_str = delim.to_string();
    let head = headers
        .iter()
        .map(|h| csv_escape_field(h, delim))
        .collect::<Vec<_>>()
        .join(&delim_str);
    out.push_str(&head);
    out.push_str(eol);
    for row in rows {
        let line = row
            .iter()
            .map(|c| match c {
                CsvCell::Empty => String::new(),
                CsvCell::Text(t) => csv_escape_field(t, delim),
                CsvCell::Int(n) => n.to_string(),
                CsvCell::MoneyPaise(p) => format_paise_inr_exact(*p),
                CsvCell::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_owned(),
            })
            .collect::<Vec<_>>()
            .join(&delim_str);
        out.push_str(&line);
        out.push_str(eol);
    }
    Ok(out)
}

/// Produces immutable offsetting reversal rows for an imported batch (never deletes rows).
pub fn reverse_import_batch(rows: &[CashImportRow], batch_id: &str) -> Vec<CashImportRow> {
    rows.iter()
        .map(|r| CashImportRow {
            row_number: r.row_number,
            business_date: r.business_date.clone(),
            category: if r.direction == "in" {
                "correction_out".to_owned()
            } else {
                "correction_in".to_owned()
            },
            direction: if r.direction == "in" {
                "out".to_owned()
            } else {
                "in".to_owned()
            },
            amount_paise: r.amount_paise,
            note: format!("REVERSAL[{batch_id}]: {}", r.note),
        })
        .collect()
}

// ── IEEE 802.3 CRC-32 + Pure-Rust ZIP STORE Writer / Reader ──────────────────

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

pub fn zip_store_build(files: &[(&str, &[u8])]) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::with_capacity(8 * 1024);
    let mut cd = Vec::with_capacity(1024);
    let dos_time: u16 = 12 << 11;
    let dos_date: u16 = ((2026 - 1980) << 9) | (12 << 5) | 30;

    for &(name, data) in files {
        let nb = name.as_bytes();
        let off = u32::try_from(out.len()).map_err(|_| "ZIP offset overflow")?;
        let crc = crc32_ieee(data);
        let sz = u32::try_from(data.len()).map_err(|_| "ZIP entry too large")?;
        let nlen = u16::try_from(nb.len()).map_err(|_| "ZIP filename too long")?;

        out.extend_from_slice(&0x0403_4B50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&0x0800_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&dos_time.to_le_bytes());
        out.extend_from_slice(&dos_date.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&sz.to_le_bytes());
        out.extend_from_slice(&sz.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(data);

        cd.extend_from_slice(&0x0201_4B50_u32.to_le_bytes());
        cd.extend_from_slice(&20_u16.to_le_bytes());
        cd.extend_from_slice(&20_u16.to_le_bytes());
        cd.extend_from_slice(&0x0800_u16.to_le_bytes());
        cd.extend_from_slice(&0_u16.to_le_bytes());
        cd.extend_from_slice(&dos_time.to_le_bytes());
        cd.extend_from_slice(&dos_date.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&sz.to_le_bytes());
        cd.extend_from_slice(&sz.to_le_bytes());
        cd.extend_from_slice(&nlen.to_le_bytes());
        cd.extend_from_slice(&0_u16.to_le_bytes());
        cd.extend_from_slice(&0_u16.to_le_bytes());
        cd.extend_from_slice(&0_u16.to_le_bytes());
        cd.extend_from_slice(&0_u16.to_le_bytes());
        cd.extend_from_slice(&0_u32.to_le_bytes());
        cd.extend_from_slice(&off.to_le_bytes());
        cd.extend_from_slice(nb);
    }

    let cd_off = u32::try_from(out.len()).map_err(|_| "ZIP offset overflow")?;
    let cd_sz = u32::try_from(cd.len()).map_err(|_| "ZIP directory overflow")?;
    let cnt = u16::try_from(files.len()).map_err(|_| "ZIP entry count overflow")?;
    out.extend_from_slice(&cd);
    out.extend_from_slice(&0x0605_4B50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&cnt.to_le_bytes());
    out.extend_from_slice(&cnt.to_le_bytes());
    out.extend_from_slice(&cd_sz.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    Ok(out)
}

fn r16(b: &[u8], off: usize) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

fn r32(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn zip_read_entries(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>, &'static str> {
    if bytes.len() < 22 {
        return Err("File is not a valid .xlsx archive");
    }
    let start = bytes.len().saturating_sub(65_557);
    let mut eocd = None;
    let mut i = bytes.len() - 22;
    loop {
        if r32(bytes, i) == Some(0x0605_4B50) {
            eocd = Some(i);
            break;
        }
        if i == start {
            break;
        }
        i -= 1;
    }
    let eocd = eocd.ok_or("Corrupt .xlsx archive (missing EOCD)")?;
    let count = usize::from(r16(bytes, eocd + 10).ok_or("Bad ZIP entry count")?);
    if count == 0 || count > MAX_ZIP_ENTRIES {
        return Err("Workbook exceeds 64 internal ZIP entries limit");
    }
    let mut pos = r32(bytes, eocd + 16).ok_or("Bad ZIP CD offset")? as usize;
    let mut total_uncomp = 0usize;
    let mut out = BTreeMap::new();

    for _ in 0..count {
        if r32(bytes, pos) != Some(0x0201_4B50) {
            return Err("Corrupt ZIP central directory");
        }
        let flags = r16(bytes, pos + 8).ok_or("Bad ZIP flags")?;
        if (flags & 1) != 0 {
            return Err("Password-protected Excel files are rejected");
        }
        let method = r16(bytes, pos + 10).ok_or("Bad ZIP method")?;
        let comp_sz = r32(bytes, pos + 20).ok_or("Bad ZIP comp size")? as usize;
        let uncomp_sz = r32(bytes, pos + 24).ok_or("Bad ZIP uncomp size")? as usize;
        let nlen = r16(bytes, pos + 28).ok_or("Bad ZIP name length")? as usize;
        let elen = r16(bytes, pos + 30).ok_or("Bad ZIP extra length")? as usize;
        let clen = r16(bytes, pos + 32).ok_or("Bad ZIP comment length")? as usize;
        let lfh_off = r32(bytes, pos + 42).ok_or("Bad ZIP local offset")? as usize;

        if uncomp_sz > MAX_ZIP_ENTRY_UNCOMPRESSED {
            return Err("ZIP entry exceeds 20 MB uncompressed cap");
        }
        total_uncomp = total_uncomp.saturating_add(uncomp_sz);
        if total_uncomp > MAX_ZIP_TOTAL_UNCOMPRESSED {
            return Err("Workbook exceeds 40 MB total uncompressed cap");
        }
        let name = std::str::from_utf8(bytes.get(pos + 46..pos + 46 + nlen).ok_or("Bad ZIP name")?)
            .map_err(|_| "Non-UTF8 ZIP filename")?;
        let lower = name.to_ascii_lowercase();
        if lower.contains("vbaproject") || lower.contains("macrosheet") {
            return Err("Macro-enabled Excel workbooks are rejected");
        }

        if r32(bytes, lfh_off) != Some(0x0403_4B50) {
            return Err("Corrupt ZIP local header");
        }
        let l_nlen = r16(bytes, lfh_off + 26).ok_or("Bad local name len")? as usize;
        let l_elen = r16(bytes, lfh_off + 28).ok_or("Bad local extra len")? as usize;
        let data_start = lfh_off + 30 + l_nlen + l_elen;
        let data = bytes.get(data_start..data_start + comp_sz).ok_or("Truncated ZIP entry")?;

        let decoded = match method {
            0 => data.to_vec(),
            8 => decompress_to_vec(data).map_err(|_| "DEFLATE decompression failed")?,
            _ => return Err("Unsupported ZIP compression method"),
        };
        if decoded.len() > MAX_ZIP_ENTRY_UNCOMPRESSED {
            return Err("Decompressed ZIP entry exceeds 20 MB cap");
        }
        out.insert(name.to_owned(), decoded);
        pos += 46 + nlen + elen + clen;
    }
    Ok(out)
}

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            ch => o.push(ch),
        }
    }
    o
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Exports cash-counter rows into a clean, formula-safe `.xlsx` workbook (OOXML).
pub fn export_cash_xlsx(rows: &[CashImportRow]) -> Result<Vec<u8>, &'static str> {
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;
    let wb = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="CashCounter" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

    let mut sheet = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    let write_row = |buf: &mut String, idx: usize, cells: [&str; 5]| {
        buf.push_str(&format!("<row r=\"{idx}\">"));
        for (ci, col) in ['A', 'B', 'C', 'D', 'E'].into_iter().enumerate() {
            let safe = xml_escape(&sanitize_spreadsheet_cell(cells[ci]));
            buf.push_str(&format!("<c r=\"{col}{idx}\" t=\"inlineStr\"><is><t>{safe}</t></is></c>"));
        }
        buf.push_str("</row>");
    };
    write_row(&mut sheet, 1, ["business_date", "category", "direction", "amount_inr", "note"]);
    for (i, r) in rows.iter().enumerate() {
        let amt = format_paise_inr_exact(r.amount_paise);
        write_row(
            &mut sheet,
            i + 2,
            [&r.business_date, &r.category, &r.direction, &amt, &r.note],
        );
    }
    sheet.push_str("</sheetData></worksheet>");

    zip_store_build(&[
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("xl/workbook.xml", wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ])
}

/// Parses an `.xlsx` upload enforcing size, macro, formula, category, cap, and dedup rules.
pub fn parse_cash_xlsx(filename: &str, bytes: &[u8]) -> Result<CashImportResult, &'static str> {
    let lower_fn = filename.to_ascii_lowercase();
    if lower_fn.ends_with(".xlsm")
        || lower_fn.ends_with(".xltm")
        || lower_fn.ends_with(".xlsb")
        || lower_fn.ends_with(".xls")
    {
        return Err("Only macro-free .xlsx files are permitted");
    }
    if bytes.len() > MAX_EXCEL_BYTES {
        return Err("Excel upload exceeds 5 MB limit");
    }
    let entries = zip_read_entries(bytes)?;
    let sheet_bytes = entries
        .get("xl/worksheets/sheet1.xml")
        .ok_or("Missing xl/worksheets/sheet1.xml in workbook")?;
    let xml = std::str::from_utf8(sheet_bytes).map_err(|_| "Sheet XML is not valid UTF-8")?;

    // Strict formula rejection (never evaluate uploaded formulas)
    if xml.contains("<f>") || xml.contains("<f ") {
        return Err("Worksheet formulas are forbidden in cash imports");
    }

    // Parse optional sharedStrings.xml
    let mut shared_strings = Vec::new();
    if let Some(ss_bytes) = entries.get("xl/sharedStrings.xml") {
        let ss_xml = std::str::from_utf8(ss_bytes).map_err(|_| "sharedStrings not UTF-8")?;
        let mut cursor = ss_xml;
        while let Some(s) = cursor.find("<t") {
            let after_t = &cursor[s + 2..];
            let Some(gt) = after_t.find('>') else { break };
            let content = &after_t[gt + 1..];
            let Some(end) = content.find("</t>") else { break };
            shared_strings.push(xml_unescape(&content[..end]));
            cursor = &content[end + 4..];
        }
    }

    let mut seen = HashSet::new();
    let mut accepted = Vec::new();
    let mut duplicates_skipped = 0usize;
    let mut row_cursor = xml;
    let mut row_idx = 0usize;

    while let Some(rstart) = row_cursor.find("<row ") {
        let after_row = &row_cursor[rstart..];
        let Some(rend) = after_row.find("</row>") else { break };
        let row_xml = &after_row[..rend];
        row_cursor = &after_row[rend + 6..];
        row_idx += 1;
        if row_idx == 1 {
            continue; // Header row
        }
        if accepted.len() + duplicates_skipped >= MAX_EXCEL_ROWS {
            return Err("Excel import exceeds 2,000 data rows cap");
        }

        let mut cells = Vec::new();
        let mut cc = row_xml;
        while let Some(cs) = cc.find("<c ") {
            let ac = &cc[cs..];
            let Some(ce) = ac.find("</c>") else { break };
            let cell_xml = &ac[..ce];
            cc = &ac[ce + 4..];
            let val = if let Some(ts) = cell_xml.find("<t>") {
                let rest = &cell_xml[ts + 3..];
                rest.find("</t>").map(|te| xml_unescape(&rest[..te])).unwrap_or_default()
            } else if let Some(vs) = cell_xml.find("<v>") {
                let rest = &cell_xml[vs + 3..];
                let raw_v = rest.find("</v>").map(|ve| &rest[..ve]).unwrap_or("");
                if cell_xml.contains("t=\"s\"") {
                    raw_v
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| shared_strings.get(i))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    xml_unescape(raw_v)
                }
            } else {
                String::new()
            };
            cells.push(val);
        }
        if cells.len() < 4 {
            return Err("Each row must have date, category, direction, and amount_inr");
        }
        let date = cells[0].trim().trim_start_matches('\'').to_owned();
        let cat = cells[1].trim().trim_start_matches('\'').to_ascii_lowercase();
        let dir = cells[2].trim().trim_start_matches('\'').to_ascii_lowercase();
        let amt_s = cells[3].trim().trim_start_matches('\'');
        let note = cells.get(4).map(|s| s.trim().trim_start_matches('\'').to_owned()).unwrap_or_default();

        if !CASH_CATEGORIES.contains(&cat.as_str()) {
            return Err("Invalid cash category (must be one of the 15 allowed categories)");
        }
        if dir != "in" && dir != "out" {
            return Err("Direction must be 'in' or 'out'");
        }
        let amt_f: f64 = amt_s.parse().map_err(|_| "Invalid amount_inr value")?;
        let amount_paise = (amt_f * 100.0).round() as i64;
        if amount_paise <= 0 || amount_paise > MAX_CASH_AMOUNT_PAISE {
            return Err("Cash entry amount must be > 0 and <= INR 1 Cr");
        }

        let row = CashImportRow {
            row_number: row_idx,
            business_date: date,
            category: cat,
            direction: dir,
            amount_paise,
            note,
        };
        if seen.insert(row.dedup_key()) {
            accepted.push(row);
        } else {
            duplicates_skipped += 1;
        }
    }

    Ok(CashImportResult {
        accepted,
        duplicates_skipped,
    })
}

/// Generates a CWE-1236 formula-safe CSV export string.
pub fn export_cash_csv(rows: &[CashImportRow]) -> String {
    let mut out = String::from("business_date,category,direction,amount_inr,note\n");
    for r in rows {
        let csv_q = |s: &str| {
            let safe = sanitize_spreadsheet_cell(s).replace('"', "\"\"");
            format!("\"{safe}\"")
        };
        let amt = format_paise_inr_exact(r.amount_paise);
        out.push_str(&format!(
            "{},{},{},{},{}\n",
            csv_q(&r.business_date),
            csv_q(&r.category),
            csv_q(&r.direction),
            amt,
            csv_q(&r.note)
        ));
    }
    out
}

// ── Standard Base64 (for JSON-envelope `.xlsx` upload & download) ────────────

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode_base64_std(input: &[u8]) -> String {
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 { B64_TABLE[((n >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { B64_TABLE[(n & 0x3F) as usize] as char } else { '=' });
    }
    out
}

pub fn decode_base64_std(input: &str) -> Result<Vec<u8>, &'static str> {
    let mut clean = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if matches!(b, b' ' | b'\n' | b'\r' | b'\t') {
            continue;
        }
        clean.push(b);
    }
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    if clean.len() % 4 != 0 {
        return Err("Invalid base64 length");
    }
    let val = |c: u8| -> Result<u32, &'static str> {
        match c {
            b'A'..=b'Z' => Ok(u32::from(c - b'A')),
            b'a'..=b'z' => Ok(u32::from(c - b'a') + 26),
            b'0'..=b'9' => Ok(u32::from(c - b'0') + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("Invalid base64 character"),
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.chunks_exact(4) {
        let pad = usize::from(chunk[2] == b'=') + usize::from(chunk[3] == b'=');
        if chunk[0] == b'=' || chunk[1] == b'=' || (chunk[2] == b'=' && chunk[3] != b'=') {
            return Err("Invalid base64 padding");
        }
        let n = (val(chunk[0])? << 18)
            | (val(chunk[1])? << 12)
            | (if chunk[2] == b'=' { 0 } else { val(chunk[2])? } << 6)
            | (if chunk[3] == b'=' { 0 } else { val(chunk[3])? });
        out.push(((n >> 16) & 0xFF) as u8);
        if pad < 2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if pad == 0 {
            out.push((n & 0xFF) as u8);
        }
    }
    Ok(out)
}

// ── Pure-Integer Money Parser & Generic OOXML / RFC 4180 Tabular Engine ─────

/// Parses an INR string (e.g. `"125"`, `"₹1,250.75"`, `"12.5"`) into exact integer paise
/// without floating-point arithmetic. Rejects negatives and >2 decimal digits.
pub fn parse_amount_paise_exact(raw: &str) -> Result<i64, &'static str> {
    let s = raw
        .trim()
        .trim_start_matches('\'')
        .trim_start_matches('₹')
        .replace([',', ' '], "");
    if s.is_empty() {
        return Err("Amount is required");
    }
    if s.starts_with('-') {
        return Err("Negative amounts are not allowed");
    }
    let s = s.strip_prefix('+').unwrap_or(&s);
    let (whole_s, frac_s) = match s.split_once('.') {
        Some((w, f)) => {
            if f.contains('.') {
                return Err("Invalid decimal amount");
            }
            (w, f)
        }
        None => (s, ""),
    };
    if frac_s.len() > 2 || !frac_s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Amount must have at most 2 decimal places");
    }
    if whole_s.is_empty() && frac_s.is_empty() {
        return Err("Invalid amount");
    }
    if !whole_s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Invalid characters in amount");
    }
    let whole: i64 = if whole_s.is_empty() {
        0
    } else {
        whole_s.parse().map_err(|_| "Amount overflow")?
    };
    let frac: i64 = match frac_s.len() {
        0 => 0,
        1 => frac_s.parse::<i64>().map_err(|_| "Amount overflow")? * 10,
        _ => frac_s.parse::<i64>().map_err(|_| "Amount overflow")?,
    };
    whole
        .checked_mul(100)
        .and_then(|v| v.checked_add(frac))
        .ok_or("Amount overflow")
}

fn sanitize_sheet_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, ':' | '\\' | '/' | '?' | '*' | '[' | ']') && !c.is_control())
        .take(31)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Sheet1".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn col_index_to_excel(mut col: usize) -> String {
    let mut chars = Vec::new();
    loop {
        chars.push((b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = (col / 26) - 1;
    }
    chars.into_iter().rev().collect()
}

fn excel_col_ref_to_index(cell_xml: &str) -> Option<usize> {
    let pos = cell_xml.find("r=\"")?;
    let rest = &cell_xml[pos + 3..];
    let end = rest.find('"')?;
    let mut idx = 0usize;
    let mut any = false;
    for b in rest[..end].bytes() {
        if b.is_ascii_alphabetic() {
            any = true;
            let digit = usize::from(b.to_ascii_uppercase() - b'A') + 1;
            idx = idx.checked_mul(26)?.checked_add(digit)?;
        } else {
            break;
        }
    }
    any.then(|| idx.saturating_sub(1))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSheetRow {
    pub line: usize,
    pub cells: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSheet {
    pub delimiter: char,
    pub headers: Vec<String>,
    pub rows: Vec<ParsedSheetRow>,
}

/// Exports any typed table into a clean, CWE-1236 formula-safe `.xlsx` OOXML workbook.
pub fn export_table_xlsx(
    sheet_name: &str,
    headers: &[&str],
    rows: &[Vec<CsvCell>],
) -> Result<Vec<u8>, &'static str> {
    if rows.len() > MAX_EXPORT_XLSX_ROWS {
        return Err("XLSX export exceeds maximum allowed row limit");
    }
    let sname = xml_escape(&sanitize_sheet_name(sheet_name));
    let content_types = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#;
    let rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;
    let wb = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="{sname}" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#
    );
    let wb_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

    let mut sheet = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    sheet.push_str("<row r=\"1\">");
    for (ci, h) in headers.iter().enumerate() {
        let cell_ref = format!("{}1", col_index_to_excel(ci));
        let safe = xml_escape(&sanitize_spreadsheet_cell(h));
        sheet.push_str(&format!("<c r=\"{cell_ref}\" t=\"inlineStr\"><is><t>{safe}</t></is></c>"));
    }
    sheet.push_str("</row>");
    for (ri, row) in rows.iter().enumerate() {
        let rnum = ri + 2;
        sheet.push_str(&format!("<row r=\"{rnum}\">"));
        for (ci, cell) in row.iter().enumerate() {
            let cell_ref = format!("{}{rnum}", col_index_to_excel(ci));
            match cell {
                CsvCell::Empty => {}
                CsvCell::Text(t) => {
                    let safe = xml_escape(&sanitize_spreadsheet_cell(t));
                    sheet.push_str(&format!("<c r=\"{cell_ref}\" t=\"inlineStr\"><is><t>{safe}</t></is></c>"));
                }
                CsvCell::Int(n) => {
                    sheet.push_str(&format!("<c r=\"{cell_ref}\"><v>{n}</v></c>"));
                }
                CsvCell::MoneyPaise(p) => {
                    let amt = format_paise_inr_exact(*p);
                    sheet.push_str(&format!("<c r=\"{cell_ref}\"><v>{amt}</v></c>"));
                }
                CsvCell::Bool(b) => {
                    let flag = if *b { "1" } else { "0" };
                    sheet.push_str(&format!("<c r=\"{cell_ref}\" t=\"b\"><v>{flag}</v></c>"));
                }
            }
        }
        sheet.push_str("</row>");
    }
    sheet.push_str("</sheetData></worksheet>");

    zip_store_build(&[
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("xl/workbook.xml", wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ])
}

/// Builds a ready-to-fill `.xlsx` cash-counter import template with 2 sample rows.
pub fn build_cash_import_template_xlsx() -> Result<Vec<u8>, &'static str> {
    export_cash_xlsx(&[
        CashImportRow {
            row_number: 2,
            business_date: "2026-12-30".to_owned(),
            category: "opening_float".to_owned(),
            direction: "in".to_owned(),
            amount_paise: 500_000,
            note: "Morning register float".to_owned(),
        },
        CashImportRow {
            row_number: 3,
            business_date: "2026-12-30".to_owned(),
            category: "petty_expense".to_owned(),
            direction: "out".to_owned(),
            amount_paise: 25_000,
            note: "Ice & milk purchase".to_owned(),
        },
    ])
}

/// Security-hardened tabular `.xlsx` parser rejecting macros, XXE/DTD, formulas,
/// encrypted ZIPs, ZIP bombs, and supporting sparse column references (`r="C2"`).
pub fn parse_tabular_xlsx(filename: &str, bytes: &[u8]) -> Result<ParsedSheet, &'static str> {
    let lower = filename.trim().to_ascii_lowercase();
    if lower.ends_with(".xlsm")
        || lower.ends_with(".xltm")
        || lower.ends_with(".xlsb")
        || lower.ends_with(".xls")
    {
        return Err("Only macro-free .xlsx files are accepted");
    }
    if bytes.is_empty() || bytes.len() > MAX_EXCEL_BYTES {
        return Err("Excel file must be non-empty and <= 5 MB");
    }
    let entries = zip_read_entries(bytes)?;
    let sheet_bytes = entries
        .get("xl/worksheets/sheet1.xml")
        .or_else(|| entries.iter().find(|(k, _)| k.starts_with("xl/worksheets/sheet") && k.ends_with(".xml")).map(|(_, v)| v))
        .ok_or("Missing worksheet XML inside .xlsx")?;
    let xml = std::str::from_utf8(sheet_bytes).map_err(|_| "Worksheet XML is not UTF-8")?;
    let upper_head = xml[..xml.len().min(4096)].to_ascii_uppercase();
    if upper_head.contains("<!DOCTYPE") || upper_head.contains("<!ENTITY") {
        return Err("XML entities/DTD forbidden in spreadsheet imports");
    }
    if xml.contains("<f>") || xml.contains("<f ") {
        return Err("Worksheet formulas are forbidden in spreadsheet imports");
    }

    let mut shared_strings = Vec::new();
    if let Some(ss_bytes) = entries.get("xl/sharedStrings.xml") {
        let ss_xml = std::str::from_utf8(ss_bytes).map_err(|_| "sharedStrings not UTF-8")?;
        let ss_head = ss_xml[..ss_xml.len().min(4096)].to_ascii_uppercase();
        if ss_head.contains("<!DOCTYPE") || ss_head.contains("<!ENTITY") {
            return Err("XML entities/DTD forbidden in sharedStrings");
        }
        let mut cursor = ss_xml;
        while let Some(s) = cursor.find("<t") {
            let after_t = &cursor[s + 2..];
            let Some(gt) = after_t.find('>') else { break };
            let content = &after_t[gt + 1..];
            let Some(end) = content.find("</t>") else { break };
            shared_strings.push(xml_unescape(&content[..end]));
            cursor = &content[end + 4..];
        }
    }

    let mut headers: Vec<String> = Vec::new();
    let mut rows: Vec<ParsedSheetRow> = Vec::new();
    let mut row_cursor = xml;
    let mut row_idx = 0usize;

    while let Some(rstart) = row_cursor.find("<row ") {
        let after_row = &row_cursor[rstart..];
        let Some(rend) = after_row.find("</row>") else { break };
        let row_xml = &after_row[..rend];
        row_cursor = &after_row[rend + 6..];
        row_idx += 1;

        let mut cells: Vec<String> = Vec::new();
        let mut cc = row_xml;
        while let Some(cs) = cc.find("<c ") {
            let ac = &cc[cs..];
            let Some(ce) = ac.find("</c>") else { break };
            let cell_xml = &ac[..ce];
            cc = &ac[ce + 4..];
            let open_tag_end = cell_xml.find('>').unwrap_or(cell_xml.len());
            let target_col = excel_col_ref_to_index(&cell_xml[..open_tag_end]);
            if let Some(tc) = target_col {
                if tc >= MAX_CSV_IMPORT_COLS {
                    return Err("Worksheet exceeds 100 columns limit");
                }
                while cells.len() < tc {
                    cells.push(String::new());
                }
            }
            let val = if let Some(ts) = cell_xml.find("<t>") {
                let rest = &cell_xml[ts + 3..];
                rest.find("</t>").map(|te| xml_unescape(&rest[..te])).unwrap_or_default()
            } else if let Some(ts) = cell_xml.find("<t ") {
                let rest = &cell_xml[ts + 3..];
                if let Some(gt) = rest.find('>') {
                    let inner = &rest[gt + 1..];
                    inner.find("</t>").map(|te| xml_unescape(&inner[..te])).unwrap_or_default()
                } else {
                    String::new()
                }
            } else if let Some(vs) = cell_xml.find("<v>") {
                let rest = &cell_xml[vs + 3..];
                let raw_v = rest.find("</v>").map(|ve| &rest[..ve]).unwrap_or("");
                if cell_xml.contains("t=\"s\"") {
                    raw_v
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| shared_strings.get(i))
                        .cloned()
                        .unwrap_or_default()
                } else {
                    xml_unescape(raw_v)
                }
            } else {
                String::new()
            };
            let cleaned = val.trim().trim_start_matches('\'').to_owned();
            if let Some(tc) = target_col {
                if tc < cells.len() {
                    cells[tc] = cleaned;
                } else {
                    cells.push(cleaned);
                }
            } else {
                cells.push(cleaned);
            }
        }

        if row_idx == 1 {
            headers = cells.into_iter().map(|h| h.trim().to_ascii_lowercase().replace(['-', ' '], "_")).collect();
        } else {
            if rows.len() >= MAX_EXCEL_ROWS {
                return Err("Excel import exceeds 2,000 data rows cap");
            }
            if cells.iter().any(|c| !c.is_empty()) {
                cells.resize(headers.len(), String::new());
                rows.push(ParsedSheetRow { line: row_idx, cells });
            }
        }
    }
    if headers.is_empty() || headers.iter().all(String::is_empty) {
        return Err("First row must contain column headers");
    }
    Ok(ParsedSheet { delimiter: ',', headers, rows })
}

/// Strict RFC 4180 CSV parser (BOM strip, NUL reject, `,`/`;`/`\t` auto-detect,
/// quoted newlines/quotes, unterminated quote error, <=100 cols, <=2,000 data rows).
pub fn parse_csv_rfc4180(input: &str) -> Result<ParsedSheet, &'static str> {
    let text = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    if text.contains('\0') {
        return Err("File contains NUL bytes and is not valid CSV text");
    }
    let first_line = text.split(['\r', '\n']).next().unwrap_or("");
    let (mut commas, mut semis, mut tabs, mut q) = (0usize, 0usize, 0usize, false);
    for ch in first_line.chars() {
        if ch == '"' {
            q = !q;
        } else if !q {
            match ch {
                ',' => commas += 1,
                ';' => semis += 1,
                '\t' => tabs += 1,
                _ => {}
            }
        }
    }
    let delimiter = if semis > commas && semis >= tabs {
        ';'
    } else if tabs > commas && tabs > semis {
        '\t'
    } else {
        ','
    };

    let mut records: Vec<(usize, Vec<String>)> = Vec::new();
    let mut cells: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut was_quoted = false;
    let mut blank = true;
    let mut line = 1usize;
    let mut rec_line = 1usize;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if quoted {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cell.push('"');
                } else {
                    quoted = false;
                }
            } else {
                if ch == '\n' {
                    line += 1;
                }
                cell.push(ch);
            }
            continue;
        }
        if ch == '"' && blank {
            quoted = true;
            was_quoted = true;
            cell.clear();
        } else if ch == delimiter {
            cells.push(if was_quoted { cell.clone() } else { cell.trim().to_owned() });
            if cells.len() > MAX_CSV_IMPORT_COLS {
                return Err("CSV exceeds 100 columns limit");
            }
            cell.clear();
            was_quoted = false;
            blank = true;
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            cells.push(if was_quoted { cell.clone() } else { cell.trim().to_owned() });
            if !(cells.len() == 1 && cells[0].is_empty()) {
                records.push((rec_line, std::mem::take(&mut cells)));
                if records.len() > MAX_EXCEL_ROWS + 1 {
                    return Err("CSV import exceeds 2,000 data rows cap");
                }
            } else {
                cells.clear();
            }
            cell.clear();
            was_quoted = false;
            blank = true;
            line += 1;
            rec_line = line;
        } else {
            if blank && !ch.is_whitespace() {
                blank = false;
            }
            cell.push(ch);
        }
    }
    if quoted {
        return Err("Unterminated quoted value in CSV");
    }
    if !cell.is_empty() || !cells.is_empty() {
        cells.push(if was_quoted { cell } else { cell.trim().to_owned() });
        if !(cells.len() == 1 && cells[0].is_empty()) {
            records.push((rec_line, cells));
        }
    }
    if records.is_empty() {
        return Err("CSV file is empty");
    }
    let (_, head_raw) = records.remove(0);
    let headers: Vec<String> = head_raw
        .into_iter()
        .map(|h| h.trim().to_ascii_lowercase().replace(['-', ' '], "_"))
        .collect();
    if headers.iter().all(String::is_empty) {
        return Err("First row must contain column headers");
    }
    let rows = records
        .into_iter()
        .map(|(ln, mut c)| {
            c.resize(headers.len(), String::new());
            ParsedSheetRow { line: ln, cells: c }
        })
        .collect();
    Ok(ParsedSheet { delimiter, headers, rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xlsx_roundtrip_dedup_reversal_and_cwe1236() {
        let rows = vec![
            CashImportRow {
                row_number: 2,
                business_date: "2026-12-30".into(),
                category: "petty_expense".into(),
                direction: "out".into(),
                amount_paise: 45_000,
                note: "=cmd|'/C calc'!A0".into(), // malicious formula injection payload
            },
            CashImportRow {
                row_number: 3,
                business_date: "2026-12-30".into(),
                category: "petty_expense".into(),
                direction: "out".into(),
                amount_paise: 45_000,
                note: "=cmd|'/C calc'!A0".into(), // duplicate
            },
        ];
        let xlsx = export_cash_xlsx(&rows).unwrap();
        let parsed = parse_cash_xlsx("cash.xlsx", &xlsx).unwrap();
        assert_eq!(parsed.accepted.len(), 1);
        assert_eq!(parsed.duplicates_skipped, 1);
        assert_eq!(parsed.accepted[0].amount_paise, 45_000);

        // CWE-1236 neutralization check on CSV
        let csv = export_cash_csv(&rows);
        assert!(csv.contains("\"'=cmd"));

        // Immutable batch reversal flips direction & category without deletion
        let rev = reverse_import_batch(&parsed.accepted, "BATCH-7");
        assert_eq!(rev[0].direction, "in");
        assert_eq!(rev[0].category, "correction_in");
        assert!(rev[0].note.contains("REVERSAL[BATCH-7]"));
    }

    #[test]
    fn xlsx_rejects_macros_formulas_oversize_and_bad_caps() {
        assert!(parse_cash_xlsx("bad.xlsm", b"PK").is_err());
        let big = vec![0u8; MAX_EXCEL_BYTES + 1];
        assert!(parse_cash_xlsx("big.xlsx", &big).is_err());

        // Formula <f> tag rejected
        let bad_sheet = br#"<worksheet><sheetData><row r="1"></row><row r="2"><c><f>SUM(A1:A2)</f></c></row></sheetData></worksheet>"#;
        let zip_f = zip_store_build(&[("xl/worksheets/sheet1.xml", bad_sheet)]).unwrap();
        assert_eq!(parse_cash_xlsx("f.xlsx", &zip_f).unwrap_err(), "Worksheet formulas are forbidden in cash imports");

        // vbaProject macro archive rejected
        let zip_m = zip_store_build(&[("xl/vbaProject.bin", b"macro")]).unwrap();
        assert_eq!(parse_cash_xlsx("m.xlsx", &zip_m).unwrap_err(), "Macro-enabled Excel workbooks are rejected");

        // INR 1 Cr cap enforced
        let over = vec![CashImportRow {
            row_number: 2,
            business_date: "2026-12-30".into(),
            category: "cash_sale".into(),
            direction: "in".into(),
            amount_paise: MAX_CASH_AMOUNT_PAISE + 100,
            note: "too big".into(),
        }];
        let ox = export_cash_xlsx(&over).unwrap();
        assert!(parse_cash_xlsx("over.xlsx", &ox).is_err());
    }

    #[test]
    fn safe_csv_cwe1236_leading_space_bom_hindi_paise_and_filename() {
        // Leading whitespace, newline, tab, NUL, and direct formula prefixes all neutralized
        assert_eq!(sanitize_spreadsheet_cell("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(sanitize_spreadsheet_cell("  =HYPERLINK(\"x\")"), "'  =HYPERLINK(\"x\")");
        assert_eq!(sanitize_spreadsheet_cell("\t+cmd|'/C calc'"), "'\t+cmd|'/C calc'");
        assert_eq!(sanitize_spreadsheet_cell("\n@evil"), "'\n@evil");
        assert_eq!(sanitize_spreadsheet_cell("\0=1+1"), "'=1+1");
        assert_eq!(sanitize_spreadsheet_cell("Masala Chai ₹40"), "Masala Chai ₹40");

        // Pure integer paise formatting including negative values
        assert_eq!(format_paise_inr_exact(0), "0.00");
        assert_eq!(format_paise_inr_exact(12505), "125.05");
        assert_eq!(format_paise_inr_exact(-12500), "-125.00");

        // Filename traversal and CRLF header-injection stripped
        assert_eq!(
            safe_export_filename("../../etc/passwd\r\nX-Evil: 1", "CSV"),
            "etc-passwd--X-Evil--1.csv"
        );

        let doc = build_safe_csv_document(
            &["name", "qty", "amount_inr", "note"],
            &[vec![
                CsvCell::Text("चाय, \"स्पेशल\"".into()),
                CsvCell::Int(3),
                CsvCell::MoneyPaise(-12500),
                CsvCell::Text("  =1+1".into()),
            ]],
            CsvOptions::default(),
        )
        .unwrap();
        assert!(doc.starts_with('\u{FEFF}'));
        assert!(doc.contains("\"चाय, \"\"स्पेशल\"\"\",3,-125.00,'  =1+1\r\n"));

        // Max row limit enforced loudly
        let err = build_safe_csv_document(
            &["a"],
            &[vec![CsvCell::Int(1)], vec![CsvCell::Int(2)]],
            CsvOptions { max_rows: 1, ..CsvOptions::default() },
        );
        assert!(err.is_err());
    }

    #[test]
    fn tabular_xlsx_sparse_cols_xxe_base64_paise_and_csv_parser() {
        // Pure integer paise parsing (zero float rounding drift)
        assert_eq!(parse_amount_paise_exact("125").unwrap(), 12_500);
        assert_eq!(parse_amount_paise_exact("₹1,250.75").unwrap(), 125_075);
        assert_eq!(parse_amount_paise_exact("12.5").unwrap(), 1_250);
        assert!(parse_amount_paise_exact("12.345").is_err());
        assert!(parse_amount_paise_exact("-5.00").is_err());

        // Standard base64 roundtrip
        let raw = b"BHOJANTRA-\xff\x00-\xe2\x82\xb9";
        let b64 = encode_base64_std(raw);
        assert_eq!(decode_base64_std(&b64).unwrap(), raw);
        assert!(decode_base64_std("bad!b64").is_err());

        // Generic XLSX export -> parse roundtrip preserving Hindi, ₹, empty cell, exact paise, CWE-1236
        let xlsx = export_table_xlsx(
            "Menu:Items/2026*",
            &["name", "price_inr", "note", "active"],
            &[vec![
                CsvCell::Text("मसाला चाय".into()),
                CsvCell::MoneyPaise(4550),
                CsvCell::Text("=SUM(A1)".into()),
                CsvCell::Bool(true),
            ]],
        )
        .unwrap();
        let parsed = parse_tabular_xlsx("menu.xlsx", &xlsx).unwrap();
        assert_eq!(parsed.headers, vec!["name", "price_inr", "note", "active"]);
        assert_eq!(parsed.rows.len(), 1);
        assert_eq!(parsed.rows[0].cells[0], "मसाला चाय");
        assert_eq!(parsed.rows[0].cells[1], "45.50");
        assert_eq!(parsed.rows[0].cells[2], "=SUM(A1)");
        assert_eq!(parsed.rows[0].cells[3], "1");

        // Sparse cell reference (`r="C2"`) fills column B with empty string instead of shifting left
        let sparse_xml = br#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c><c r="B1" t="inlineStr"><is><t>b</t></is></c><c r="C1" t="inlineStr"><is><t>c</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>x</t></is></c><c r="C2" t="inlineStr"><is><t>z</t></is></c></row></sheetData></worksheet>"#;
        let sparse_zip = zip_store_build(&[("xl/worksheets/sheet1.xml", sparse_xml)]).unwrap();
        let sp = parse_tabular_xlsx("sparse.xlsx", &sparse_zip).unwrap();
        assert_eq!(sp.rows[0].cells, vec!["x", "", "z"]);

        // XXE / DOCTYPE rejected loudly
        let xxe_xml = br#"<!DOCTYPE foo [<!ENTITY xxe "boom">]><worksheet><sheetData/></worksheet>"#;
        let xxe_zip = zip_store_build(&[("xl/worksheets/sheet1.xml", xxe_xml)]).unwrap();
        assert!(parse_tabular_xlsx("xxe.xlsx", &xxe_zip).unwrap_err().contains("DTD"));

        // RFC 4180 CSV parser (BOM, semicolon locale, quoted commas/newlines, unterminated quote error)
        let csv = "\u{FEFF}name;note;amount\r\nChai;\"Hot; \"\"sweet\"\"\";40.50\r\n";
        let cp = parse_csv_rfc4180(csv).unwrap();
        assert_eq!(cp.delimiter, ';');
        assert_eq!(cp.rows[0].cells, vec!["Chai", "Hot; \"sweet\"", "40.50"]);
        assert!(parse_csv_rfc4180("a,b\n\"unterminated,1").is_err());

        // Template XLSX parses cleanly back through parse_cash_xlsx
        let tpl = build_cash_import_template_xlsx().unwrap();
        let tpl_parsed = parse_cash_xlsx("cash_template.xlsx", &tpl).unwrap();
        assert_eq!(tpl_parsed.accepted.len(), 2);
    }
}
