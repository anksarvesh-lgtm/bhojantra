-- =============================================================================
-- BHOJANTRA Migration 061: Business Profile, Settings Audit & Print Job Payloads
-- Features #65 (Business Settings), #66 (Local Print Service), #67 (KOT/Receipts)
-- =============================================================================

CREATE TABLE IF NOT EXISTS business_profile_ext (
    id             TINYINT UNSIGNED NOT NULL DEFAULT 1,
    legal_name     VARCHAR(120) NOT NULL DEFAULT '',
    address        VARCHAR(240) NOT NULL DEFAULT '',
    phone          VARCHAR(24)  NOT NULL DEFAULT '',
    email          VARCHAR(120) NOT NULL DEFAULT '',
    upi_vpa        VARCHAR(80)  NOT NULL DEFAULT '',
    sac_code       VARCHAR(12)  NOT NULL DEFAULT '996331',
    receipt_footer VARCHAR(160) NOT NULL DEFAULT '',
    timezone       VARCHAR(48)  NOT NULL DEFAULT 'Asia/Kolkata',
    version        BIGINT UNSIGNED NOT NULL DEFAULT 1,
    updated_by     VARCHAR(64)  NOT NULL DEFAULT '',
    updated_unix   BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS settings_change_history (
    version  BIGINT UNSIGNED NOT NULL,
    actor_id VARCHAR(64)  NOT NULL,
    summary  VARCHAR(240) NOT NULL,
    ts_unix  BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (version)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS print_job_payloads (
    job_id        VARCHAR(64)  NOT NULL,
    escpos_base64 MEDIUMTEXT   NOT NULL,
    last_error    VARCHAR(240) NOT NULL DEFAULT '',
    updated_unix  BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (job_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
