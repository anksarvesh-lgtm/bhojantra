-- Migration 070: Complete CWC GKP Staff Roles, Reserved Login IDs, Invites,
-- Isolated Employee PIN Portal, KDS User Accounts, Blind Cash Counts,
-- Onboarding KYC (Encrypted + Masked + EXIF-stripped + Access Logs),
-- and Published-Only Salary Reports.

CREATE TABLE IF NOT EXISTS reserved_login_ids (
    login_id TEXT PRIMARY KEY CHECK (length(login_id) >= 4 AND instr(login_id, '@') = 0),
    user_id TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS staff_invite_tokens (
    id TEXT PRIMARY KEY,
    outlet_id TEXT NOT NULL,
    token_sha256 TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL CHECK (status IN ('active', 'revoked')),
    created_by TEXT NOT NULL,
    expires_at_epoch INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    revoked_at TEXT
);

CREATE TABLE IF NOT EXISTS employee_pin_credentials (
    employee_id TEXT PRIMARY KEY,
    outlet_id TEXT NOT NULL,
    user_code TEXT NOT NULL UNIQUE,
    pin_hash TEXT NOT NULL,
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    locked_until_epoch INTEGER NOT NULL DEFAULT 0,
    is_active INTEGER NOT NULL DEFAULT 1,
    updated_by TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS employee_pin_sessions (
    id TEXT PRIMARY KEY,
    employee_id TEXT NOT NULL,
    outlet_id TEXT NOT NULL,
    token_sha256 TEXT NOT NULL UNIQUE,
    expires_at_epoch INTEGER NOT NULL,
    revoked_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS kitchen_access_urls (
    id TEXT PRIMARY KEY,
    outlet_id TEXT NOT NULL,
    token_sha256 TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL CHECK (status IN ('active', 'revoked')),
    delay_limit_minutes INTEGER NOT NULL DEFAULT 10 CHECK (delay_limit_minutes BETWEEN 2 AND 120),
    auto_print_kot INTEGER NOT NULL DEFAULT 1,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    revoked_at TEXT
);

CREATE TABLE IF NOT EXISTS kitchen_users (
    id TEXT PRIMARY KEY,
    outlet_id TEXT NOT NULL,
    user_code TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    employee_id TEXT,
    pin_hash TEXT NOT NULL,
    must_change_pin INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL CHECK (status IN ('active', 'disabled')),
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    locked_until_epoch INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS kitchen_sessions (
    id TEXT PRIMARY KEY,
    outlet_id TEXT NOT NULL,
    kitchen_user_id TEXT NOT NULL,
    kitchen_url_id TEXT NOT NULL,
    token_sha256 TEXT NOT NULL UNIQUE,
    device_label TEXT,
    expires_at_epoch INTEGER NOT NULL,
    revoked_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS blind_cash_counts (
    id TEXT PRIMARY KEY,
    outlet_id TEXT NOT NULL,
    business_date TEXT NOT NULL,
    shift_code TEXT NOT NULL CHECK (shift_code IN ('morning', 'evening', 'full_day')),
    opening_float_paise INTEGER NOT NULL CHECK (opening_float_paise >= 0),
    counted_cash_paise INTEGER NOT NULL CHECK (counted_cash_paise >= 0),
    submitted_by TEXT NOT NULL,
    created_unix INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS staff_onboarding_forms (
    id TEXT PRIMARY KEY,
    reference_number TEXT UNIQUE,
    user_id TEXT,
    employee_id TEXT,
    outlet_id TEXT NOT NULL,
    subject_role TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'submitted', 'approved', 'sent_back')),
    full_name TEXT NOT NULL,
    dob TEXT,
    mobile_e164 TEXT,
    bank_ifsc TEXT,
    bank_last4 TEXT,
    bank_account_enc TEXT,
    upi_masked TEXT,
    upi_enc TEXT,
    id_type TEXT,
    id_masked TEXT,
    id_number_enc TEXT,
    pan_masked TEXT,
    pan_enc TEXT,
    medical_cert_pending INTEGER NOT NULL DEFAULT 0,
    decl_accuracy INTEGER NOT NULL DEFAULT 0,
    decl_privacy INTEGER NOT NULL DEFAULT 0,
    decl_hygiene INTEGER NOT NULL DEFAULT 0,
    decl_cash_handling INTEGER NOT NULL DEFAULT 0,
    decl_confidentiality INTEGER NOT NULL DEFAULT 0,
    decl_code_of_conduct INTEGER NOT NULL DEFAULT 0,
    declaration_version TEXT NOT NULL,
    review_reason TEXT,
    reviewed_by TEXT,
    submitted_at TEXT,
    reviewed_at TEXT
);

CREATE TABLE IF NOT EXISTS staff_onboarding_files (
    id TEXT PRIMARY KEY,
    form_id TEXT NOT NULL,
    slot TEXT NOT NULL CHECK (slot IN ('id_front', 'id_back', 'pan', 'photo', 'signature', 'medical_cert', 'education', 'experience')),
    original_name TEXT NOT NULL,
    content_type TEXT NOT NULL CHECK (content_type IN ('image/jpeg', 'image/png', 'application/pdf')),
    size_bytes INTEGER NOT NULL CHECK (size_bytes BETWEEN 1 AND 204800),
    sha256 TEXT NOT NULL,
    exif_stripped INTEGER NOT NULL DEFAULT 1,
    uploaded_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS staff_onboarding_edits (
    id TEXT PRIMARY KEY,
    form_id TEXT NOT NULL,
    actor_user_id TEXT NOT NULL,
    actor_role TEXT NOT NULL,
    reason TEXT NOT NULL,
    before_json TEXT NOT NULL,
    after_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS staff_onboarding_access_logs (
    id TEXT PRIMARY KEY,
    actor_user_id TEXT NOT NULL,
    actor_role TEXT NOT NULL,
    outlet_id TEXT NOT NULL,
    form_id TEXT NOT NULL,
    action TEXT NOT NULL,
    reason TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS onboarding_ref_counters (
    outlet_code TEXT PRIMARY KEY,
    next_seq INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS salary_reports (
    id TEXT PRIMARY KEY,
    outlet_id TEXT NOT NULL,
    period_month TEXT NOT NULL,
    version INTEGER NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('draft', 'published')),
    missing_checkout_count INTEGER NOT NULL DEFAULT 0,
    pending_leave_count INTEGER NOT NULL DEFAULT 0,
    generated_by TEXT NOT NULL,
    published_by TEXT,
    published_at TEXT,
    UNIQUE (outlet_id, period_month, version)
);

CREATE TABLE IF NOT EXISTS salary_report_lines (
    id TEXT PRIMARY KEY,
    report_id TEXT NOT NULL,
    employee_id TEXT NOT NULL,
    employee_code TEXT NOT NULL,
    full_name TEXT NOT NULL,
    present_days INTEGER NOT NULL,
    absent_days INTEGER NOT NULL,
    paid_leave_days INTEGER NOT NULL,
    unpaid_leave_days INTEGER NOT NULL,
    net_salary_paise INTEGER NOT NULL
);
