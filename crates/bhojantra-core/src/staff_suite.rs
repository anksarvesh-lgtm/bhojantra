//! Complete CWC GKP Staff Role Hierarchy, Login ID/Password/PIN Validation,
//! Invite Rules, Indian KYC Masking, EXIF/GPS Metadata Stripper, Blind Cash Counts,
//! KDS User Accounts, Onboarding Declarations (`v1-2026-12`), and Published Payroll Reports.

use crate::models::Role;
use crate::rbac;
use serde::{Deserialize, Serialize};

pub const DECLARATION_VERSION: &str = "v1-2026-12";
pub const UNIFORM_LOGIN_ERROR: &str = "Invalid Login ID or password.";
pub const MAX_LOGIN_ID_ATTEMPTS: u32 = 5;
pub const LOGIN_ID_LOCKOUT_SECS: u64 = 900; // 15 minutes
pub const STAFF_INVITE_TTL_SECS: u64 = 7 * 86_400; // 7 days
pub const MAX_RAW_UPLOAD_BYTES: usize = 2 * 1024 * 1024; // 2 MB

pub const BILINGUAL_DECLARATIONS: [(&str, &str); 6] = [
    (
        "Accuracy / सही जानकारी",
        "I confirm all details and documents submitted are true and accurate. / मैं पुष्टि करता/करती हूँ कि दी गई सभी जानकारी और दस्तावेज़ सत्य हैं।",
    ),
    (
        "Privacy / गोपनीयता",
        "I consent to secure encrypted storage of my KYC and payroll records. / मैं अपने KYC और वेतन रिकॉर्ड के सुरक्षित एन्क्रिप्टेड भंडारण के लिए सहमत हूँ।",
    ),
    (
        "Food Hygiene / स्वच्छता",
        "I will follow FSSAI food-safety, handwashing, and outlet hygiene rules. / मैं FSSAI खाद्य सुरक्षा और आउटलेट स्वच्छता नियमों का पालन करूँगा/करूँगी।",
    ),
    (
        "Cash Handling / नकद प्रबंधन",
        "I will record every cash/UPI sale honestly and never take unauthorized cash. / मैं हर नकद/UPI बिक्री ईमानदारी से दर्ज करूँगा/करूँगी।",
    ),
    (
        "Confidentiality / गोपनीयता वचन",
        "I will not share outlet recipes, customer phones, PINs, or KDS links. / मैं रेसिपी, ग्राहक नंबर, PIN या KDS लिंक किसी के साथ साझा नहीं करूँगा/करूँगी।",
    ),
    (
        "Code of Conduct / आचार संहिता",
        "I accept the Campus wali coffee staff handbook and disciplinary policy. / मैं स्टाफ हैंडबुक और अनुशासन नीति स्वीकार करता/करती हूँ।",
    ),
];

// ── Role Hierarchy & Authorization Helpers ───────────────────────────────────

/// Creatable staff roles strictly bounded by actor authority rank.
/// Founder/Owner can never be created via staff sign-up or staff management.
pub fn creatable_roles_for_actor(actor: Role) -> Vec<Role> {
    let r = rbac::role_rank(actor);
    if r >= 100 {
        vec![
            Role::Admin,
            Role::Accountant,
            Role::Auditor,
            Role::Manager,
            Role::Biller,
            Role::OrderTaker,
            Role::Chef,
            Role::Employee,
        ]
    } else if r >= 80 {
        vec![
            Role::Manager,
            Role::Biller,
            Role::OrderTaker,
            Role::Chef,
            Role::Employee,
        ]
    } else if r >= 40 {
        vec![Role::Biller, Role::OrderTaker, Role::Chef, Role::Employee]
    } else {
        Vec::new()
    }
}

pub fn can_assign_staff_role(
    actor: Role,
    actor_id: &str,
    target_id: &str,
    target_current: Role,
    desired: Role,
) -> Result<(), &'static str> {
    if actor_id == target_id {
        return Err("NO_SELF_ROLE_CHANGE");
    }
    if desired.is_global_access() {
        return Err("CANNOT_ASSIGN_FOUNDER_OWNER");
    }
    let a_rank = rbac::role_rank(actor);
    if a_rank < 40 {
        return Err("MANAGER_OR_HIGHER_REQUIRED");
    }
    if !actor.is_global_access() && rbac::role_rank(target_current) >= a_rank {
        return Err("INSUFFICIENT_RANK_FOR_TARGET");
    }
    if !creatable_roles_for_actor(actor).contains(&desired) {
        return Err("ROLE_NOT_CREATABLE_BY_ACTOR");
    }
    Ok(())
}

pub fn can_disable_or_reject_staff(
    actor: Role,
    actor_id: &str,
    target_id: &str,
    target_role: Role,
) -> Result<(), &'static str> {
    if actor_id == target_id {
        return Err("NO_SELF_DISABLE");
    }
    let a_rank = rbac::role_rank(actor);
    if a_rank < 80 {
        return Err("ADMIN_OR_HIGHER_REQUIRED");
    }
    if rbac::role_rank(target_role) >= a_rank && !actor.is_global_access() {
        return Err("INSUFFICIENT_RANK_FOR_TARGET");
    }
    if target_role.is_global_access() && !actor.is_global_access() {
        return Err("CANNOT_DISABLE_FOUNDER_OWNER");
    }
    Ok(())
}

pub fn can_reset_password_or_unlock(
    actor: Role,
    actor_id: &str,
    target_id: &str,
    target_role: Role,
) -> Result<(), &'static str> {
    if actor_id == target_id {
        return Err("NO_SELF_RESET");
    }
    let a_rank = rbac::role_rank(actor);
    if a_rank < 40 {
        return Err("MANAGER_OR_HIGHER_REQUIRED");
    }
    if rbac::role_rank(target_role) >= a_rank && !actor.is_global_access() {
        return Err("INSUFFICIENT_RANK_FOR_TARGET");
    }
    Ok(())
}

pub fn can_reveal_onboarding(actor: Role, target_role: Role) -> bool {
    if actor.is_global_access() {
        return true;
    }
    actor == Role::Admin && rbac::role_rank(target_role) < 80
}

pub fn is_food_handling_role(role: Role) -> bool {
    matches!(
        role,
        Role::Chef | Role::Biller | Role::OrderTaker | Role::Employee | Role::Manager
    )
}

/// Resolves highest-ranked primary role when a user holds multiple grants (fixes CWC ordering bug).
pub fn primary_role_highest(roles: &[Role]) -> Role {
    roles
        .iter()
        .copied()
        .max_by_key(|r| rbac::role_rank(*r))
        .unwrap_or(Role::Employee)
}

// ── Login ID, Password & PIN Validation ──────────────────────────────────────

pub fn normalize_login_id(raw: &str) -> Result<String, &'static str> {
    let s = raw.trim().to_ascii_uppercase();
    if s.contains('@') {
        return Err("LOGIN_ID_MUST_NOT_CONTAIN_AT");
    }
    if !(4..=24).contains(&s.len()) {
        return Err("LOGIN_ID_LENGTH_4_TO_24");
    }
    let bytes = s.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return Err("LOGIN_ID_MUST_START_ALNUM");
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        return Err("LOGIN_ID_INVALID_CHARS");
    }
    Ok(s)
}

pub fn generate_login_id(outlet_code: &str, seed_bytes: &[u8]) -> String {
    const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let code: String = outlet_code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(5)
        .collect::<String>()
        .to_ascii_uppercase();
    let prefix = if code.is_empty() { "MAIN" } else { code.as_str() };
    let mut suffix = String::with_capacity(5);
    for i in 0..5 {
        let b = seed_bytes.get(i).copied().unwrap_or((i as u8).wrapping_mul(37).wrapping_add(13));
        suffix.push(CROCKFORD[(b as usize) % 32] as char);
    }
    format!("CWC-{prefix}-{suffix}")
}

pub fn generate_temp_password(seed_bytes: &[u8]) -> String {
    const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
    const DIGIT: &[u8] = b"23456789";
    const SYM: &[u8] = b"!@#$%^&*-_=+";
    const ALL: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$%^&*-_=+";
    let mut out = String::with_capacity(14);
    let pick = |alphabet: &[u8], idx: usize| {
        alphabet[seed_bytes.get(idx).copied().unwrap_or((idx as u8).wrapping_mul(53)) as usize % alphabet.len()] as char
    };
    out.push(pick(UPPER, 0));
    out.push(pick(LOWER, 1));
    out.push(pick(DIGIT, 2));
    out.push(pick(SYM, 3));
    for i in 4..14 {
        out.push(pick(ALL, i));
    }
    out
}

pub fn validate_new_password(password: &str, login_id: &str) -> Result<(), &'static str> {
    if !(10..=128).contains(&password.len()) {
        return Err("PASSWORD_LENGTH_10_TO_128");
    }
    if password.chars().any(char::is_whitespace) {
        return Err("PASSWORD_NO_WHITESPACE");
    }
    let has_upper = password.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = password.bytes().any(|b| b.is_ascii_lowercase());
    let has_digit = password.bytes().any(|b| b.is_ascii_digit());
    let has_sym = password.bytes().any(|b| !b.is_ascii_alphanumeric());
    if !(has_upper && has_lower && has_digit && has_sym) {
        return Err("PASSWORD_COMPLEXITY_REQUIRED");
    }
    let lid = login_id.trim();
    if lid.len() >= 4 && password.to_ascii_uppercase().contains(&lid.to_ascii_uppercase()) {
        return Err("PASSWORD_CONTAINS_LOGIN_ID");
    }
    Ok(())
}

pub fn validate_6_digit_pin(pin: &str, reject_trivial: bool) -> Result<(), &'static str> {
    let p = pin.trim();
    if p.len() != 6 || !p.bytes().all(|b| b.is_ascii_digit()) {
        return Err("PIN_MUST_BE_6_DIGITS");
    }
    if reject_trivial {
        let all_same = p.bytes().all(|b| b == p.as_bytes()[0]);
        if all_same || matches!(p, "123456" | "654321" | "012345" | "543210") {
            return Err("PIN_TOO_TRIVIAL");
        }
    }
    Ok(())
}

// ── Indian KYC Validation & Masking (Zero Full Aadhaar Allowed) ──────────────

pub fn contains_full_aadhaar(text: &str) -> bool {
    let mut run = 0usize;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            run += 1;
            if run >= 12 {
                return true;
            }
        } else if ch == ' ' || ch == '-' {
            continue;
        } else {
            run = 0;
        }
    }
    false
}

pub fn normalize_indian_mobile_10(raw: &str) -> Result<String, &'static str> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    let ten = if digits.len() == 12 && digits.starts_with("91") {
        &digits[2..]
    } else if digits.len() == 11 && digits.starts_with('0') {
        &digits[1..]
    } else if digits.len() == 10 {
        &digits[..]
    } else {
        return Err("INVALID_INDIAN_MOBILE");
    };
    let first = ten.as_bytes()[0];
    if !(b'6'..=b'9').contains(&first) {
        return Err("INVALID_INDIAN_MOBILE");
    }
    Ok(format!("+91{ten}"))
}

pub fn validate_ifsc(raw: &str) -> Result<String, &'static str> {
    let s = raw.trim().to_ascii_uppercase();
    let b = s.as_bytes();
    if b.len() != 11
        || !b[0..4].iter().all(|c| c.is_ascii_uppercase())
        || b[4] != b'0'
        || !b[5..11].iter().all(|c| c.is_ascii_alphanumeric())
    {
        return Err("INVALID_IFSC");
    }
    Ok(s)
}

pub fn validate_pan_and_mask(raw: &str) -> Result<(String, String), &'static str> {
    let s = raw.trim().to_ascii_uppercase();
    let b = s.as_bytes();
    if b.len() != 10
        || !b[0..5].iter().all(|c| c.is_ascii_uppercase())
        || !b[5..9].iter().all(|c| c.is_ascii_digit())
        || !b[9].is_ascii_uppercase()
    {
        return Err("INVALID_PAN");
    }
    let masked = format!("{}••••••{}", &s[0..2], &s[8..10]);
    Ok((s, masked))
}

pub fn validate_upi_and_mask(raw: &str) -> Result<(String, String), &'static str> {
    let s = raw.trim().to_ascii_lowercase();
    let Some((user, handle)) = s.split_once('@') else {
        return Err("INVALID_UPI");
    };
    if user.len() < 2
        || handle.len() < 2
        || handle.contains('@')
        || !user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        || !handle.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
    {
        return Err("INVALID_UPI");
    }
    let masked = format!("{}•••@{handle}", &user[0..2]);
    Ok((s, masked))
}

pub fn mask_id_value(id_type: &str, raw: &str) -> Result<(String, String), &'static str> {
    let trimmed = raw.trim();
    if id_type == "aadhaar_masked" {
        let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() != 4 {
            return Err("AADHAAR_LAST4_ONLY");
        }
        return Ok((digits.clone(), format!("XXXX-XXXX-{digits}")));
    }
    if contains_full_aadhaar(trimmed) {
        return Err("FULL_AADHAAR_REJECTED");
    }
    if !(4..=24).contains(&trimmed.len())
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("INVALID_ID_NUMBER");
    }
    let last4 = &trimmed[trimmed.len() - 4..];
    Ok((trimmed.to_owned(), format!("••••{last4}")))
}

pub fn mask_bank_last4(raw: &str) -> Result<String, &'static str> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if !(6..=20).contains(&digits.len()) {
        return Err("INVALID_BANK_ACCOUNT");
    }
    Ok(digits[digits.len() - 4..].to_owned())
}

pub fn validate_dob_18_to_100(dob: &str, today_year: i32) -> Result<(), &'static str> {
    let s = dob.trim();
    let d = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| "INVALID_DOB")?;
    let age = today_year - chrono::Datelike::year(&d);
    if !(18..=100).contains(&age) {
        return Err("AGE_MUST_BE_18_TO_100");
    }
    Ok(())
}

// ── Document Slot Limits & Pure-Rust EXIF/GPS Stripper ───────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OnboardingDocSlot {
    IdFront,
    IdBack,
    Pan,
    Photo,
    Signature,
    MedicalCert,
    Education,
    Experience,
}

impl OnboardingDocSlot {
    pub fn from_code(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "id_front" => Some(Self::IdFront),
            "id_back" => Some(Self::IdBack),
            "pan" => Some(Self::Pan),
            "photo" => Some(Self::Photo),
            "signature" => Some(Self::Signature),
            "medical_cert" => Some(Self::MedicalCert),
            "education" => Some(Self::Education),
            "experience" => Some(Self::Experience),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::IdFront => "id_front",
            Self::IdBack => "id_back",
            Self::Pan => "pan",
            Self::Photo => "photo",
            Self::Signature => "signature",
            Self::MedicalCert => "medical_cert",
            Self::Education => "education",
            Self::Experience => "experience",
        }
    }

    pub fn max_bytes(self) -> usize {
        match self {
            Self::IdFront | Self::IdBack | Self::Pan => 204_800, // 200 KB
            Self::Photo => 51_200,                               // 50 KB
            Self::Signature => 25_600,                           // 25 KB
            Self::MedicalCert | Self::Education | Self::Experience => 153_600, // 150 KB
        }
    }

    pub fn allows_pdf(self) -> bool {
        !matches!(self, Self::Photo | Self::Signature)
    }
}

pub fn detect_magic_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        Some("image/jpeg")
    } else if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        Some("image/png")
    } else if bytes.len() >= 4 && &bytes[0..4] == b"%PDF" {
        Some("application/pdf")
    } else {
        None
    }
}

/// Strips JPEG `APP1..=APP15` (EXIF/GPS/XMP) and `COM` comment markers.
pub fn strip_jpeg_metadata(data: &[u8]) -> Vec<u8> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[0..2]);
    let mut i = 2usize;
    while i + 1 < data.len() {
        if data[i] != 0xFF {
            out.extend_from_slice(&data[i..]);
            break;
        }
        let marker = data[i + 1];
        if marker == 0xDA || marker == 0xD9 {
            out.extend_from_slice(&data[i..]);
            break;
        }
        if (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            out.extend_from_slice(&data[i..i + 2]);
            i += 2;
            continue;
        }
        if i + 3 >= data.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
        if seg_len < 2 || i + 2 + seg_len > data.len() {
            break;
        }
        let is_meta = (0xE1..=0xEF).contains(&marker) || marker == 0xFE;
        if !is_meta {
            out.extend_from_slice(&data[i..i + 2 + seg_len]);
        }
        i += 2 + seg_len;
    }
    out
}

/// Strips PNG metadata chunks (`eXIf`, `tEXt`, `iTXt`, `zTXt`).
pub fn strip_png_metadata(data: &[u8]) -> Vec<u8> {
    if data.len() < 8 || &data[0..8] != b"\x89PNG\r\n\x1a\n" {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[0..8]);
    let mut i = 8usize;
    while i + 8 <= data.len() {
        let len = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
        let ctype = &data[i + 4..i + 8];
        let total = 12usize.saturating_add(len);
        if i + total > data.len() {
            break;
        }
        let is_meta = matches!(ctype, b"eXIf" | b"tEXt" | b"iTXt" | b"zTXt");
        if !is_meta {
            out.extend_from_slice(&data[i..i + total]);
        }
        i += total;
        if ctype == b"IEND" {
            break;
        }
    }
    out
}

// ── Shared Client-Side Staff Suite State (`AppState.staff_suite`) ────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlindCashCountDraft {
    pub id: String,
    pub outlet_id: String,
    pub business_date: String,
    pub shift_code: String,
    pub opening_float_inr: f64,
    pub counted_cash_inr: f64,
    pub submitted_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffInviteDraft {
    pub outlet_id: String,
    pub url_preview: String,
    pub expires_in_days: u32,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KdsUserAccountDraft {
    pub id: String,
    pub user_code: String,
    pub display_name: String,
    pub linked_emp_code: Option<String>,
    pub must_change_pin: bool,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishedSalaryReportDraft {
    pub id: String,
    pub outlet_id: String,
    pub period_month: String,
    pub version: u32,
    pub status: String, // draft | published
    pub missing_checkouts: u32,
    pub pending_leaves: u32,
    pub employee_count: u32,
    pub total_net_inr: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffAccountDraft {
    pub id: String,
    pub login_id: String,
    pub full_name: String,
    pub phone_e164: String,
    pub role: Role,
    pub outlet_id: String,
    pub must_change_password: bool,
    pub active: bool,
    pub locked: bool,
    pub pin_portal_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffSuiteState {
    pub staff_tab: u8,
    pub kds_url_prefix_masked: String,
    pub kds_delay_limit_min: u32,
    pub kds_auto_print: bool,
    pub kds_users: Vec<KdsUserAccountDraft>,
    pub staff_accounts: Vec<StaffAccountDraft>,
    pub invites: Vec<StaffInviteDraft>,
    pub blind_cash_counts: Vec<BlindCashCountDraft>,
    pub salary_reports: Vec<PublishedSalaryReportDraft>,
    pub draft_blind_shift: String,
    pub draft_blind_float: String,
    pub draft_blind_counted: String,
    pub draft_new_login_name: String,
    pub draft_new_login_phone: String,
    pub draft_new_login_role: Role,
    pub draft_kds_code: String,
    pub draft_kds_name: String,
    pub draft_kds_temp_pin: String,
    pub draft_pin_code: String,
    pub draft_pin_new: String,
    pub draft_bug_severity: String,
    pub draft_onb_dob: String,
    pub draft_onb_ifsc: String,
    pub draft_onb_pan: String,
    pub draft_onb_upi: String,
    pub draft_onb_id_type: String,
    pub draft_onb_id_raw: String,
    pub draft_onb_medical_pending: bool,
    pub draft_onb_decls: [bool; 6],
    pub draft_onb_edit_reason: String,
    pub draft_leave_type: String,
    pub owner_paid_leave_limit: u8,
    pub onb_rollout_date: String,
    pub last_temp_password_preview: Option<String>,
    pub revealed_onboarding_id: Option<String>,
}

impl Default for StaffSuiteState {
    fn default() -> Self {
        Self {
            staff_tab: 0,
            kds_url_prefix_masked: "kds-cwc-••••a9f2".into(),
            kds_delay_limit_min: 10,
            kds_auto_print: true,
            kds_users: vec![KdsUserAccountDraft {
                id: "kds-1".into(),
                user_code: "KDS-MAIN-01".into(),
                display_name: "Espresso & Bar Line".into(),
                linked_emp_code: Some("EMP-104".into()),
                must_change_pin: false,
                active: true,
            }],
            staff_accounts: vec![
                StaffAccountDraft {
                    id: "usr-mgr".into(),
                    login_id: "CWC-MAIN-MGR01".into(),
                    full_name: "Aarav Sharma".into(),
                    phone_e164: "+919876500201".into(),
                    role: Role::Manager,
                    outlet_id: "out-main".into(),
                    must_change_password: false,
                    active: true,
                    locked: false,
                    pin_portal_code: Some("EMP-102".into()),
                },
                StaffAccountDraft {
                    id: "usr-biller".into(),
                    login_id: "CWC-MAIN-BLR01".into(),
                    full_name: "Neha Gupta".into(),
                    phone_e164: "+919876500302".into(),
                    role: Role::Biller,
                    outlet_id: "out-main".into(),
                    must_change_password: true,
                    active: true,
                    locked: false,
                    pin_portal_code: Some("EMP-103".into()),
                },
            ],
            invites: vec![StaffInviteDraft {
                outlet_id: "out-main".into(),
                url_preview: "https://staff.campuswalicoffee.local/signup?invite=••••••".into(),
                expires_in_days: 7,
                active: true,
            }],
            blind_cash_counts: vec![BlindCashCountDraft {
                id: "BCC-101".into(),
                outlet_id: "out-main".into(),
                business_date: "2026-12-31".into(),
                shift_code: "morning".into(),
                opening_float_inr: 2500.0,
                counted_cash_inr: 4915.0,
                submitted_by: "Neha Gupta".into(),
            }],
            salary_reports: vec![PublishedSalaryReportDraft {
                id: "SAL-202612-V1".into(),
                outlet_id: "out-main".into(),
                period_month: "2026-12".into(),
                version: 1,
                status: "published".into(),
                missing_checkouts: 0,
                pending_leaves: 0,
                employee_count: 6,
                total_net_inr: 118_500.0,
            }],
            draft_blind_shift: "morning".into(),
            draft_blind_float: "2500".into(),
            draft_blind_counted: String::new(),
            draft_new_login_name: String::new(),
            draft_new_login_phone: String::new(),
            draft_new_login_role: Role::Biller,
            draft_kds_code: "KDS-MAIN-02".into(),
            draft_kds_name: "Kitchen Hot Line".into(),
            draft_kds_temp_pin: "482910".into(),
            draft_pin_code: "EMP-103".into(),
            draft_pin_new: String::new(),
            draft_bug_severity: "medium".into(),
            draft_onb_dob: "2001-05-14".into(),
            draft_onb_ifsc: "SBIN0001234".into(),
            draft_onb_pan: String::new(),
            draft_onb_upi: String::new(),
            draft_onb_id_type: "aadhaar_masked".into(),
            draft_onb_id_raw: String::new(),
            draft_onb_medical_pending: true,
            draft_onb_decls: [true; 6],
            draft_onb_edit_reason: String::new(),
            draft_leave_type: "paid".into(),
            owner_paid_leave_limit: 2,
            onb_rollout_date: "2026-12-01".into(),
            last_temp_password_preview: None,
            revealed_onboarding_id: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cwc_staff_validation_masking_exif_and_hierarchy() {
        // Role hierarchy
        assert_eq!(primary_role_highest(&[Role::Admin, Role::Owner]), Role::Owner);
        assert_eq!(primary_role_highest(&[Role::Manager, Role::Accountant]), Role::Accountant);
        assert!(!creatable_roles_for_actor(Role::Manager).contains(&Role::Admin));
        assert!(can_assign_staff_role(Role::Manager, "u1", "u2", Role::Employee, Role::Chef).is_ok());
        assert!(can_assign_staff_role(Role::Admin, "u1", "u2", Role::Employee, Role::Owner).is_err());
        assert!(can_disable_or_reject_staff(Role::Manager, "u1", "u2", Role::Employee).is_err());
        assert!(can_reveal_onboarding(Role::Admin, Role::Manager));
        assert!(!can_reveal_onboarding(Role::Manager, Role::Employee));

        // Login ID / password / PIN
        assert_eq!(normalize_login_id("cwc-main-ab12").unwrap(), "CWC-MAIN-AB12");
        assert!(normalize_login_id("a@b.com").is_err());
        let lid = generate_login_id("BJ01", &[1, 2, 3, 4, 5]);
        assert!(lid.starts_with("CWC-BJ01-"));
        let tp = generate_temp_password(&[7, 13, 21, 3, 9, 11, 2, 4, 5, 6, 8, 10, 12, 14]);
        assert!(validate_new_password(&tp, &lid).is_ok());
        assert!(validate_new_password("weakpass", &lid).is_err());
        assert!(validate_6_digit_pin("123456", true).is_err());
        assert!(validate_6_digit_pin("741852", true).is_ok());

        // Indian KYC & Aadhaar protection
        assert!(contains_full_aadhaar("1234-5678-9012"));
        assert!(!contains_full_aadhaar("XXXX-XXXX-9012"));
        assert_eq!(normalize_indian_mobile_10("9876543210").unwrap(), "+919876543210");
        assert_eq!(validate_ifsc("sbin0001234").unwrap(), "SBIN0001234");
        assert_eq!(validate_pan_and_mask("abcde1234f").unwrap().1, "AB••••••4F");
        assert_eq!(validate_upi_and_mask("sarvesh@okaxis").unwrap().1, "sa•••@okaxis");
        assert_eq!(mask_id_value("aadhaar_masked", "9012").unwrap().1, "XXXX-XXXX-9012");
        assert!(mask_id_value("voter_id", "1234 5678 9012").is_err());
        assert_eq!(mask_bank_last4("123456789012").unwrap(), "9012");
        assert!(validate_dob_18_to_100("2001-05-14", 2026).is_ok());
        assert!(validate_dob_18_to_100("2015-05-14", 2026).is_err());

        // Slot limits & EXIF/PNG stripper
        assert_eq!(OnboardingDocSlot::Photo.max_bytes(), 51_200);
        assert_eq!(OnboardingDocSlot::Signature.max_bytes(), 25_600);
        assert!(!OnboardingDocSlot::Photo.allows_pdf());
        let mut fake_jpg = vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x06, b'E', b'x', b'i', b'f', 0xFF, 0xDA, 0x00, 0x02];
        let stripped_jpg = strip_jpeg_metadata(&fake_jpg);
        assert!(!stripped_jpg.windows(4).any(|w| w == b"Exif"));
        assert_eq!(detect_magic_mime(&stripped_jpg), Some("image/jpeg"));
        fake_jpg.clear();

        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&4u32.to_be_bytes());
        png.extend_from_slice(b"tEXtGPS1");
        png.extend_from_slice(&[0u8; 4]);
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&[0u8; 4]);
        let stripped_png = strip_png_metadata(&png);
        assert!(!stripped_png.windows(4).any(|w| w == b"tEXt"));
        assert!(stripped_png.windows(4).any(|w| w == b"IEND"));
    }
}
