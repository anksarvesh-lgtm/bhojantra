-- =============================================================================
-- BHOJANTRA Migration 069: Founder 27-Tool Operations, Governance & R2 Suite
-- Tables: daily_sheets, daily_ops_logs, r2_objects, outlet_audits, agreements,
--         staff_requests, control_center_config, receipt_branding_config,
--         founder_profiles, onboarding_records
-- =============================================================================

CREATE TABLE IF NOT EXISTS founder_daily_sheets (
    id                 VARCHAR(64) NOT NULL PRIMARY KEY,
    outlet_id          VARCHAR(48) NOT NULL,
    business_date      CHAR(10)    NOT NULL,
    opening_cash_paise BIGINT      NOT NULL DEFAULT 0,
    gross_sales_paise  BIGINT      NOT NULL DEFAULT 0,
    closing_cash_paise BIGINT      NOT NULL DEFAULT 0,
    variance_paise     BIGINT      NOT NULL DEFAULT 0,
    wastage_paise      BIGINT      NOT NULL DEFAULT 0,
    staff_present      INT UNSIGNED NOT NULL DEFAULT 0,
    notes              VARCHAR(300) NOT NULL DEFAULT '',
    status             ENUM('draft','submitted','locked') NOT NULL DEFAULT 'draft',
    updated_by         VARCHAR(64) NOT NULL,
    updated_unix       BIGINT UNSIGNED NOT NULL,
    UNIQUE KEY uq_daily_sheet_outlet_date (outlet_id, business_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS founder_daily_ops_logs (
    id              VARCHAR(64) NOT NULL PRIMARY KEY,
    outlet_id       VARCHAR(48) NOT NULL,
    business_date   CHAR(10)    NOT NULL,
    shift           ENUM('opening','mid','closing') NOT NULL,
    checklist_done  INT UNSIGNED NOT NULL DEFAULT 0,
    checklist_total INT UNSIGNED NOT NULL DEFAULT 10,
    temperature_ok  TINYINT(1)  NOT NULL DEFAULT 1,
    hygiene_ok      TINYINT(1)  NOT NULL DEFAULT 1,
    r2_object_id    VARCHAR(80) NULL,
    notes           VARCHAR(300) NOT NULL DEFAULT '',
    submitted_by    VARCHAR(64) NOT NULL,
    ts_unix         BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS founder_r2_objects (
    id           VARCHAR(80)  NOT NULL PRIMARY KEY,
    bucket       VARCHAR(64)  NOT NULL,
    object_key   VARCHAR(191) NOT NULL,
    category     ENUM('daily_ops','audit','backup','receipt','agreement') NOT NULL,
    content_type VARCHAR(64)  NOT NULL,
    size_bytes   BIGINT UNSIGNED NOT NULL DEFAULT 0,
    sha256       CHAR(64)     NOT NULL,
    outlet_id    VARCHAR(48)  NOT NULL,
    storage_mode ENUM('local_staged','r2_synced') NOT NULL DEFAULT 'local_staged',
    created_by   VARCHAR(64)  NOT NULL,
    created_unix BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS founder_outlet_audits (
    id                VARCHAR(64) NOT NULL PRIMARY KEY,
    outlet_id         VARCHAR(48) NOT NULL,
    audit_date        CHAR(10)    NOT NULL,
    auditor_id        VARCHAR(64) NOT NULL,
    hygiene_score     TINYINT UNSIGNED NOT NULL,
    safety_score      TINYINT UNSIGNED NOT NULL,
    cash_score        TINYINT UNSIGNED NOT NULL,
    sop_score         TINYINT UNSIGNED NOT NULL,
    total_score       TINYINT UNSIGNED NOT NULL,
    findings          VARCHAR(400) NOT NULL DEFAULT '',
    corrective_action VARCHAR(400) NOT NULL DEFAULT '',
    status            ENUM('open','in_review','closed') NOT NULL DEFAULT 'open',
    updated_unix      BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS founder_agreements (
    id           VARCHAR(64)  NOT NULL PRIMARY KEY,
    outlet_id    VARCHAR(48)  NOT NULL,
    kind         ENUM('franchise','lease','vendor','nda') NOT NULL,
    party_name   VARCHAR(120) NOT NULL,
    reference_no VARCHAR(64)  NOT NULL,
    start_date   CHAR(10)     NOT NULL,
    end_date     CHAR(10)     NOT NULL,
    fee_paise    BIGINT       NOT NULL DEFAULT 0,
    status       ENUM('active','expiring','expired','terminated') NOT NULL DEFAULT 'active',
    r2_object_id VARCHAR(80)  NULL,
    notes        VARCHAR(300) NOT NULL DEFAULT '',
    updated_unix BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS founder_staff_requests (
    id           VARCHAR(64)  NOT NULL PRIMARY KEY,
    emp_code     VARCHAR(32)  NOT NULL,
    outlet_id    VARCHAR(48)  NOT NULL,
    kind         VARCHAR(24)  NOT NULL,
    summary      VARCHAR(240) NOT NULL,
    status       ENUM('pending','approved','rejected') NOT NULL DEFAULT 'pending',
    decided_by   VARCHAR(64)  NULL,
    created_unix BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS founder_onboarding_records (
    id           VARCHAR(64)  NOT NULL PRIMARY KEY,
    emp_code     VARCHAR(32)  NOT NULL,
    full_name    VARCHAR(120) NOT NULL,
    outlet_id    VARCHAR(48)  NOT NULL,
    role         VARCHAR(32)  NOT NULL,
    phone        VARCHAR(24)  NOT NULL DEFAULT '',
    id_type      VARCHAR(24)  NOT NULL DEFAULT 'PAN',
    id_last4     VARCHAR(4)   NOT NULL DEFAULT '',
    bank_name    VARCHAR(64)  NOT NULL DEFAULT '',
    bank_last4   VARCHAR(4)   NOT NULL DEFAULT '',
    status       ENUM('pending','approved','rejected') NOT NULL DEFAULT 'pending',
    decided_by   VARCHAR(64)  NULL,
    created_unix BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
