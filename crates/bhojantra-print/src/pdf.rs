//! Pure-Rust PDF 1.4 generator for GST / tax invoices and reports.
//! - Default path (`render_invoice_pdf`) uses `/Times-Roman` & `/Times-Bold`
//!   with exact `0.055` ExtGState diagonal watermark and `PAID` / `VOID` / `DUPLICATE` stamps.
//! - Unicode path (`render_invoice_pdf_unicode`) embeds runtime/OS-supplied TrueType fonts
//!   (`Type0` + `Identity-H` + `CIDFontType2` + `ToUnicode` CMap + FlateDecode) shaped
//!   via `harfrust` for accurate `₹` (`U+20B9`) and Devanagari Hindi conjunct rendering.
//! Zero proprietary font files are committed or bundled inside `native/`.

use harfrust::{shape, Buffer, Direction, Font, Language, Script, ShapeOptions, ShaperFont};
use miniz_oxide::deflate::compress_to_vec_zlib;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

/// Exact translucent diagonal watermark opacity.
pub const WATERMARK_OPACITY: f32 = 0.055;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum InvoiceStamp {
    #[default]
    None,
    Paid,
    Void,
    Duplicate,
}

impl InvoiceStamp {
    pub fn label(self) -> Option<&'static str> {
        match self {
            InvoiceStamp::None => None,
            InvoiceStamp::Paid => Some("PAID"),
            InvoiceStamp::Void => Some("VOID"),
            InvoiceStamp::Duplicate => Some("DUPLICATE"),
        }
    }

    fn colors(self) -> (&'static str, &'static str) {
        match self {
            InvoiceStamp::Paid => ("0.122 0.478 0.267", "0.910 0.965 0.933"),
            InvoiceStamp::Void => ("0.659 0.141 0.090", "0.992 0.922 0.914"),
            InvoiceStamp::Duplicate => ("0.659 0.290 0.110", "1.000 0.945 0.886"),
            InvoiceStamp::None => ("0.14 0.04 0.03", "1 1 1"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfInvoice {
    pub title: String,
    pub outlet_name: String,
    pub gstin: Option<String>,
    pub tracking: String,
    pub issued_at: String,
    pub customer: String,
    pub lines: Vec<(String, String, String)>, // (description, qty_hsn, amount)
    pub summary_rows: Vec<(String, String)>,
    pub grand_total: String,
    pub payment_summary: String,
    #[serde(default)]
    pub stamp: InvoiceStamp,
    #[serde(default)]
    pub watermark_text: Option<String>,
}

fn pdf_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '—' | '–' => out.push('-'),
            '−' => out.push('-'),
            '·' | '•' => out.push('|'),
            '×' => out.push('x'),
            c if c.is_ascii() && (c as u32) >= 32 => out.push(c),
            '₹' => out.push_str("Rs."),
            _ => out.push(' '),
        }
    }
    out
}

fn append_watermark_ascii(stream: &mut String, text: &str) {
    let wm = pdf_escape(text);
    // Exact 0.055 opacity diagonal watermark centered on A4 (595x842) / Letter box.
    let _ = writeln!(
        stream,
        "q /GSWm gs 0.17 0.07 0.05 rg 0.7071 0.7071 -0.7071 0.7071 155 240 cm BT /F2 64 Tf 0 0 Td ({wm}) Tj ET Q"
    );
}

fn append_stamp_ascii(stream: &mut String, stamp: InvoiceStamp) {
    let Some(lbl) = stamp.label() else {
        return;
    };
    let (fg, bg) = stamp.colors();
    let _ = writeln!(
        stream,
        "q {bg} rg {fg} RG 1.8 w 465 688 92 28 re B {fg} rg BT /F2 13 Tf 483 697 Td ({lbl}) Tj ET Q"
    );
}

fn assemble_pdf(objects: &[String], binary_streams: &[(usize, Vec<u8>)]) -> Vec<u8> {
    // Each binary stream replaces the object at `obj_index` (1-based).
    let mut map: BTreeMap<usize, &[u8]> = BTreeMap::new();
    for (idx, bytes) in binary_streams {
        map.insert(*idx, bytes.as_slice());
    }
    let mut pdf = Vec::with_capacity(4096);
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, obj) in objects.iter().enumerate() {
        let obj_num = i + 1;
        offsets.push(pdf.len());
        if let Some(bin) = map.get(&obj_num) {
            pdf.extend_from_slice(obj.as_bytes());
            pdf.extend_from_slice(bin);
            pdf.extend_from_slice(b"\nendstream\nendobj\n");
        } else {
            pdf.extend_from_slice(obj.as_bytes());
        }
    }
    let xref_pos = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

/// Renders a valid PDF-1.4 document with `/Times-Roman` & `/Times-Bold`,
/// optional diagonal `0.055`-opacity watermark, and `PAID`/`VOID`/`DUPLICATE` stamp.
pub fn render_invoice_pdf(inv: &PdfInvoice) -> Vec<u8> {
    let mut stream = String::with_capacity(2048);

    // Watermark layer behind invoice content
    if let Some(wm) = inv.watermark_text.as_deref().filter(|s| !s.trim().is_empty()) {
        append_watermark_ascii(&mut stream, wm);
    }

    // Top dark-espresso brand header matching CWC email template (#2b0f09 + #f08a5d accent)
    stream.push_str("0.169 0.059 0.035 rg 36 742 540 66 re f\n");
    stream.push_str("0.941 0.541 0.365 rg 36 738 540 4 re f\n");
    stream.push_str("1 0.965 0.933 rg BT /F2 17 Tf 52 778 Td (");
    stream.push_str(&pdf_escape(&inv.title));
    stream.push_str(") Tj ET\n");
    stream.push_str("0.906 0.812 0.753 rg BT /F1 9.5 Tf 52 756 Td (Bhojanantra app by Agrigence  |  ");
    stream.push_str(&pdf_escape(&inv.outlet_name));
    if let Some(g) = &inv.gstin {
        stream.push_str("  |  GSTIN: ");
        stream.push_str(&pdf_escape(g));
    }
    stream.push_str(") Tj ET\n");

    // Dashed amber order badge matching CWC email template (#fff3e6 fill + #e9a04b dashed border)
    stream.push_str("q 1.000 0.953 0.902 rg 0.914 0.627 0.294 RG 1.6 w [5 3] 0 d 36 672 540 54 re B Q\n");
    stream.push_str("0.478 0.333 0.271 rg BT /F1 9 Tf 52 710 Td (ORDER NUMBER) Tj ET\n");
    stream.push_str("0.165 0.078 0.055 rg BT /F2 17 Tf 52 686 Td (");
    stream.push_str(&pdf_escape(&inv.tracking));
    stream.push_str(") Tj ET\n");
    stream.push_str("0.165 0.078 0.055 rg BT /F1 9.5 Tf 210 708 Td (Issued: ");
    stream.push_str(&pdf_escape(&inv.issued_at));
    stream.push_str(") Tj ET\n");
    stream.push_str("BT /F1 9.5 Tf 210 688 Td (Customer: ");
    stream.push_str(&pdf_escape(&inv.customer));
    stream.push_str(") Tj ET\n");
    append_stamp_ascii(&mut stream, inv.stamp);

    // Line-item header matching #2b0f09 rule & #eadbd0 dividers
    stream.push_str("0.169 0.059 0.035 rg BT /F2 10 Tf 44 646 Td (Item) Tj ET\n");
    stream.push_str("BT /F2 10 Tf 330 646 Td (Qty / SKU) Tj ET\n");
    stream.push_str("BT /F2 10 Tf 485 646 Td (Amount) Tj ET\n");
    stream.push_str("0.169 0.059 0.035 RG 1.5 w 36 640 m 576 640 l S\n");

    let mut y = 622i32;
    for (desc, qty_hsn, amt) in inv.lines.iter().take(24) {
        stream.push_str(&format!("0.165 0.078 0.055 rg BT /F1 10 Tf 44 {y} Td ("));
        stream.push_str(&pdf_escape(desc));
        stream.push_str(&format!(") Tj ET\nBT /F1 9 Tf 330 {y} Td ("));
        stream.push_str(&pdf_escape(qty_hsn));
        stream.push_str(&format!(") Tj ET\nBT /F1 10 Tf 485 {y} Td ("));
        stream.push_str(&pdf_escape(amt));
        stream.push_str(") Tj ET\n");
        let div_y = y - 6;
        stream.push_str(&format!("0.918 0.859 0.816 RG 0.7 w 36 {div_y} m 576 {div_y} l S\n"));
        y -= 20;
    }

    y -= 6;
    stream.push_str(&format!("0.80 0.72 0.68 RG 0.8 w 36 {y} m 576 {y} l S\n"));
    y -= 18;

    for (label, val) in &inv.summary_rows {
        stream.push_str(&format!("0.35 0.25 0.22 rg BT /F1 10 Tf 350 {y} Td ("));
        stream.push_str(&pdf_escape(label));
        stream.push_str(&format!(") Tj ET\n0.165 0.078 0.055 rg BT /F1 10 Tf 485 {y} Td ("));
        stream.push_str(&pdf_escape(val));
        stream.push_str(") Tj ET\n");
        y -= 16;
    }

    y -= 4;
    stream.push_str(&format!("0.941 0.541 0.365 rg 340 {} 236 24 re f\n", y - 6));
    stream.push_str(&format!("0.169 0.059 0.035 rg BT /F2 11 Tf 350 {y} Td (TOTAL) Tj ET\n"));
    stream.push_str(&format!("0.169 0.059 0.035 rg BT /F2 11 Tf 485 {y} Td ("));
    stream.push_str(&pdf_escape(&inv.grand_total));
    stream.push_str(") Tj ET\n");

    y -= 28;
    stream.push_str(&format!("0.35 0.25 0.22 rg BT /F1 9.5 Tf 42 {y} Td (Payment: "));
    stream.push_str(&pdf_escape(&inv.payment_summary));
    stream.push_str(") Tj ET\n");

    // Dark espresso footer matching CWC email template
    stream.push_str("0.169 0.059 0.035 rg 36 24 540 36 re f\n");
    stream.push_str("0.906 0.812 0.753 rg BT /F1 8.5 Tf 155 42 Td (Campus Wali Coffee  |  Bhojanantra app by Agrigence  |  info@agrigence.in  |  campuswalicoffee.com) Tj ET\n");

    let stream_bytes = stream.as_bytes();
    let objects = vec![
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_owned(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 842] /Resources << /ExtGState << /GSWm 7 0 R >> /Font << /F1 4 0 R /F2 5 0 R >> >> /Contents 6 0 R >>\nendobj\n".to_owned(),
        "4 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>\nendobj\n".to_owned(),
        "5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Times-Bold >>\nendobj\n".to_owned(),
        format!(
            "6 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
            stream_bytes.len(),
            stream
        ),
        format!(
            "7 0 obj\n<< /Type /ExtGState /ca {WATERMARK_OPACITY:.3} /CA {WATERMARK_OPACITY:.3} >>\nendobj\n"
        ),
    ];
    assemble_pdf(&objects, &[])
}

// ── Unicode TTF Embedding (Devanagari Hindi + `₹`) via `harfrust` ────────────

/// Discovers a standalone OS Unicode `.ttf` font supporting Devanagari / `₹` at runtime.
/// Checks `BHOJANTRA_PDF_FONT_PATH` first so operators can supply SIL OFL `Hind` or
/// `NotoSansDevanagari`. Never bundles or commits proprietary TTF bytes.
pub fn load_runtime_unicode_ttf() -> Option<Vec<u8>> {
    let mut candidates = Vec::new();
    if let Ok(env_path) = std::env::var("BHOJANTRA_PDF_FONT_PATH") {
        if !env_path.trim().is_empty() {
            candidates.push(env_path);
        }
    }
    candidates.extend([
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf".to_owned(),
        "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf".to_owned(),
        "/system/fonts/NotoSansDevanagari-Regular.ttf".to_owned(),
        "/system/fonts/NotoSans-Regular.ttf".to_owned(),
        "C:\\Windows\\Fonts\\Nirmala.ttf".to_owned(),
    ]);
    for path in candidates {
        if path.to_ascii_lowercase().ends_with(".ttf") {
            if let Ok(bytes) = std::fs::read(&path) {
                if bytes.len() > 1024 {
                    return Some(bytes);
                }
            }
        }
    }
    None
}

#[derive(Default)]
struct FontUsage {
    widths_1000: BTreeMap<u16, i64>,
    to_unicode: BTreeMap<u16, String>,
    used: BTreeSet<u16>,
}

struct UnicodeShaper {
    font: Font,
    upem: i32,
    usage: FontUsage,
}

impl UnicodeShaper {
    fn new(bytes: &[u8]) -> Result<Self, String> {
        let font = Font::new(bytes.to_vec(), 0).ok_or_else(|| "Invalid TrueType font bytes".to_owned())?;
        let upem = i32::from(font.units_per_em()).max(1);
        Ok(Self {
            font,
            upem,
            usage: FontUsage::default(),
        })
    }

    fn scale_1000(&self, units: i32) -> i64 {
        (i64::from(units) * 1000 + i64::from(self.upem) / 2) / i64::from(self.upem)
    }

    fn shape_hex(&mut self, text: &str) -> String {
        let mut glyphs = Vec::new();
        let is_deva = |c: char| ('\u{0900}'..='\u{097F}').contains(&c) || matches!(c, '\u{200C}' | '\u{200D}');
        let mut run_start = 0_usize;
        let mut chars = text.char_indices().peekable();
        let mut current_deva = chars.peek().is_some_and(|&(_, c)| is_deva(c));

        for (idx, ch) in chars {
            let next_deva = is_deva(ch);
            if next_deva != current_deva {
                self.shape_run(&text[run_start..idx], current_deva, &mut glyphs);
                run_start = idx;
                current_deva = next_deva;
            }
        }
        if run_start < text.len() {
            self.shape_run(&text[run_start..], current_deva, &mut glyphs);
        }

        let mut hex = String::with_capacity(glyphs.len() * 4);
        for gid in glyphs {
            let _ = write!(hex, "{gid:04X}");
        }
        hex
    }

    fn shape_run(&mut self, seg: &str, is_deva: bool, out: &mut Vec<u16>) {
        if seg.is_empty() {
            return;
        }
        let mut buf = Buffer::new();
        buf.push_str(seg);
        buf.set_direction(Direction::LeftToRight);
        if is_deva {
            buf.set_script(Some(Script::DEVANAGARI));
            buf.set_language("hi".parse::<Language>().ok());
        } else {
            buf.guess_segment_properties();
        }
        let shaper_font = ShaperFont::new(&self.font);
        if shape(&shaper_font, &mut buf, ShapeOptions::default()).is_err() {
            return;
        }
        let infos = buf.glyph_infos();
        let positions = buf.glyph_positions();
        for (i, (info, pos)) in infos.iter().zip(positions.iter()).enumerate() {
            let Ok(gid) = u16::try_from(info.glyph_id) else {
                continue;
            };
            let start = info.cluster as usize;
            let next_cluster = infos
                .iter()
                .skip(i + 1)
                .map(|g| g.cluster as usize)
                .find(|&c| c > start)
                .unwrap_or(seg.len());
            let cluster_txt = seg.get(start..next_cluster.min(seg.len())).unwrap_or("");
            self.usage.used.insert(gid);
            let w1000 = self.scale_1000(pos.x_advance);
            self.usage.widths_1000.entry(gid).or_insert(w1000);
            if !cluster_txt.is_empty() {
                self.usage
                    .to_unicode
                    .entry(gid)
                    .or_insert_with(|| cluster_txt.to_owned());
            }
            out.push(gid);
        }
    }

    fn widths_array(&self) -> String {
        let mut s = String::from("[");
        for (&gid, &w) in &self.usage.widths_1000 {
            let _ = write!(s, " {gid} [{w}]");
        }
        s.push_str(" ]");
        s
    }

    fn build_tounicode_zlib(&self) -> Vec<u8> {
        let mut cmap = String::from(
            "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
             /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
             /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
             1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
        );
        let pairs: Vec<(u16, String)> = self
            .usage
            .to_unicode
            .iter()
            .map(|(&gid, txt)| {
                let mut utf16 = String::new();
                for ch in txt.chars() {
                    let mut tmp = [0u16; 2];
                    for &u in ch.encode_utf16(&mut tmp).iter() {
                        let _ = write!(utf16, "{u:04X}");
                    }
                }
                (gid, utf16)
            })
            .filter(|(_, h)| !h.is_empty())
            .collect();
        for chunk in pairs.chunks(100) {
            let _ = writeln!(cmap, "{} beginbfchar", chunk.len());
            for (gid, h) in chunk {
                let _ = writeln!(cmap, "<{gid:04X}> <{h}>");
            }
            cmap.push_str("endbfchar\n");
        }
        cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
        compress_to_vec_zlib(cmap.as_bytes(), 6)
    }

    fn approx_width_guard(&self) -> i64 {
        self.usage.widths_1000.values().copied().sum::<i64>().max(1)
    }
}

/// Renders a Unicode-capable PDF-1.4 invoice embedding supplied TrueType font bytes
/// (`Type0` / `Identity-H` / `CIDFontType2` / `ToUnicode` CMap + FlateDecode) with exact
/// `0.055` diagonal watermark and `PAID` / `VOID` / `DUPLICATE` stamp.
pub fn render_invoice_pdf_unicode(
    inv: &PdfInvoice,
    regular_ttf: &[u8],
    bold_ttf: &[u8],
) -> Result<Vec<u8>, String> {
    let mut reg = UnicodeShaper::new(regular_ttf)?;
    let mut bold = UnicodeShaper::new(bold_ttf)?;

    let mut stream = String::with_capacity(4096);
    if let Some(wm) = inv.watermark_text.as_deref().filter(|s| !s.trim().is_empty()) {
        let hex = bold.shape_hex(wm);
        let _ = writeln!(
            stream,
            "q /GSWm gs 0.17 0.07 0.05 rg 0.7071 0.7071 -0.7071 0.7071 155 240 cm BT /F2 60 Tf 0 0 Td <{hex}> Tj ET Q"
        );
    }

    // Header band
    stream.push_str("0.17 0.07 0.05 rg 36 742 540 66 re f\n");
    stream.push_str("0.88 0.32 0.16 rg 36 738 540 4 re f\n");
    let _ = writeln!(
        stream,
        "1 0.96 0.93 rg BT /F2 18 Tf 52 778 Td <{}> Tj ET",
        bold.shape_hex(&inv.title)
    );
    let sub = match &inv.gstin {
        Some(g) => format!("{}  |  GSTIN: {g}", inv.outlet_name),
        None => inv.outlet_name.clone(),
    };
    let _ = writeln!(
        stream,
        "0.92 0.80 0.74 rg BT /F1 10 Tf 52 756 Td <{}> Tj ET",
        reg.shape_hex(&sub)
    );

    // Metadata + Stamp
    let _ = writeln!(
        stream,
        "0.14 0.04 0.03 rg BT /F2 11 Tf 42 710 Td <{}> Tj ET",
        bold.shape_hex(&format!("Invoice: {}", inv.tracking))
    );
    let _ = writeln!(
        stream,
        "BT /F1 10 Tf 270 710 Td <{}> Tj ET",
        reg.shape_hex(&format!("Issued: {}", inv.issued_at))
    );
    let _ = writeln!(
        stream,
        "BT /F1 10 Tf 42 692 Td <{}> Tj ET",
        reg.shape_hex(&format!("Customer: {}", inv.customer))
    );
    if let Some(lbl) = inv.stamp.label() {
        let (fg, bg) = inv.stamp.colors();
        let _ = writeln!(
            stream,
            "q {bg} rg {fg} RG 1.8 w 465 688 92 28 re B {fg} rg BT /F2 13 Tf 483 697 Td <{}> Tj ET Q",
            bold.shape_hex(lbl)
        );
    }

    // Table header
    stream.push_str("0.95 0.92 0.89 rg 36 660 540 22 re f\n");
    let _ = writeln!(
        stream,
        "0.14 0.04 0.03 rg BT /F2 10 Tf 44 667 Td <{}> Tj ET",
        bold.shape_hex("Item Description")
    );
    let _ = writeln!(
        stream,
        "BT /F2 10 Tf 330 667 Td <{}> Tj ET",
        bold.shape_hex("Qty / HSN")
    );
    let _ = writeln!(
        stream,
        "BT /F2 10 Tf 475 667 Td <{}> Tj ET",
        bold.shape_hex("Amount")
    );

    let mut y = 640i32;
    for (desc, qty_hsn, amt) in inv.lines.iter().take(24) {
        let _ = writeln!(
            stream,
            "0.14 0.04 0.03 rg BT /F1 10 Tf 44 {y} Td <{}> Tj ET",
            reg.shape_hex(desc)
        );
        let _ = writeln!(
            stream,
            "BT /F1 9 Tf 330 {y} Td <{}> Tj ET",
            reg.shape_hex(qty_hsn)
        );
        let _ = writeln!(
            stream,
            "BT /F1 10 Tf 475 {y} Td <{}> Tj ET",
            reg.shape_hex(amt)
        );
        y -= 18;
    }

    y -= 6;
    let _ = writeln!(stream, "0.80 0.72 0.68 RG 0.8 w 36 {y} m 576 {y} l S");
    y -= 18;

    for (label, val) in &inv.summary_rows {
        let _ = writeln!(
            stream,
            "0.35 0.25 0.22 rg BT /F1 10 Tf 350 {y} Td <{}> Tj ET",
            reg.shape_hex(label)
        );
        let _ = writeln!(
            stream,
            "0.14 0.04 0.03 rg BT /F1 10 Tf 475 {y} Td <{}> Tj ET",
            reg.shape_hex(val)
        );
        y -= 16;
    }

    y -= 4;
    let _ = writeln!(stream, "0.88 0.32 0.16 rg 340 {} 236 24 re f", y - 6);
    let _ = writeln!(
        stream,
        "1 1 1 rg BT /F2 11 Tf 350 {y} Td <{}> Tj ET",
        bold.shape_hex("TOTAL")
    );
    let _ = writeln!(
        stream,
        "1 1 1 rg BT /F2 11 Tf 475 {y} Td <{}> Tj ET",
        bold.shape_hex(&inv.grand_total)
    );

    y -= 28;
    let _ = writeln!(
        stream,
        "0.35 0.25 0.22 rg BT /F1 9 Tf 42 {y} Td <{}> Tj ET",
        reg.shape_hex(&format!("Payment: {}", inv.payment_summary))
    );
    let _ = writeln!(
        stream,
        "0.52 0.42 0.38 rg BT /F1 8 Tf 42 42 Td <{}> Tj ET",
        reg.shape_hex("Generated by BHOJANTRA  |  All rights reserved.")
    );

    let _ = reg.approx_width_guard();
    let reg_ttf_z = compress_to_vec_zlib(regular_ttf, 6);
    let bold_ttf_z = compress_to_vec_zlib(bold_ttf, 6);
    let reg_cmap_z = reg.build_tounicode_zlib();
    let bold_cmap_z = bold.build_tounicode_zlib();
    let content_z = compress_to_vec_zlib(stream.as_bytes(), 6);

    // Object map:
    // 1 Catalog, 2 Pages, 3 Page, 4 ContentStream (bin), 5 GSWm,
    // 6 F1 Type0, 7 F1 CIDFont, 8 F1 FontDesc, 9 F1 FontFile2 (bin), 10 F1 ToUnicode (bin),
    // 11 F2 Type0, 12 F2 CIDFont, 13 F2 FontDesc, 14 F2 FontFile2 (bin), 15 F2 ToUnicode (bin)
    let objects = vec![
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_owned(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 842] /Resources << /ExtGState << /GSWm 5 0 R >> /Font << /F1 6 0 R /F2 11 0 R >> >> /Contents 4 0 R >>\nendobj\n".to_owned(),
        format!("4 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n", content_z.len()),
        format!("5 0 obj\n<< /Type /ExtGState /ca {WATERMARK_OPACITY:.3} /CA {WATERMARK_OPACITY:.3} >>\nendobj\n"),
        "6 0 obj\n<< /Type /Font /Subtype /Type0 /BaseFont /BHOJANTRA-UniReg /Encoding /Identity-H /DescendantFonts [7 0 R] /ToUnicode 10 0 R >>\nendobj\n".to_owned(),
        format!("7 0 obj\n<< /Type /Font /Subtype /CIDFontType2 /BaseFont /BHOJANTRA-UniReg /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor 8 0 R /DW 600 /W {} /CIDToGIDMap /Identity >>\nendobj\n", reg.widths_array()),
        "8 0 obj\n<< /Type /FontDescriptor /FontName /BHOJANTRA-UniReg /Flags 32 /FontBBox [-500 -300 1200 1000] /ItalicAngle 0 /Ascent 850 /Descent -250 /CapHeight 700 /StemV 80 /FontFile2 9 0 R >>\nendobj\n".to_owned(),
        format!("9 0 obj\n<< /Length {} /Length1 {} /Filter /FlateDecode >>\nstream\n", reg_ttf_z.len(), regular_ttf.len()),
        format!("10 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n", reg_cmap_z.len()),
        "11 0 obj\n<< /Type /Font /Subtype /Type0 /BaseFont /BHOJANTRA-UniBold /Encoding /Identity-H /DescendantFonts [12 0 R] /ToUnicode 15 0 R >>\nendobj\n".to_owned(),
        format!("12 0 obj\n<< /Type /Font /Subtype /CIDFontType2 /BaseFont /BHOJANTRA-UniBold /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor 13 0 R /DW 600 /W {} /CIDToGIDMap /Identity >>\nendobj\n", bold.widths_array()),
        "13 0 obj\n<< /Type /FontDescriptor /FontName /BHOJANTRA-UniBold /Flags 32 /FontBBox [-500 -300 1200 1000] /ItalicAngle 0 /Ascent 850 /Descent -250 /CapHeight 700 /StemV 120 /FontFile2 14 0 R >>\nendobj\n".to_owned(),
        format!("14 0 obj\n<< /Length {} /Length1 {} /Filter /FlateDecode >>\nstream\n", bold_ttf_z.len(), bold_ttf.len()),
        format!("15 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n", bold_cmap_z.len()),
    ];
    let bins = vec![
        (4, content_z),
        (9, reg_ttf_z),
        (10, reg_cmap_z),
        (14, bold_ttf_z),
        (15, bold_cmap_z),
    ];
    Ok(assemble_pdf(&objects, &bins))
}
