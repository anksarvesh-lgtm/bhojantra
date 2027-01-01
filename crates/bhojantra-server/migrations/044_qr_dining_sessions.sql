-- =============================================================================
-- BHOJANTRA Migration 044: QR Dining Sessions (Hashed Token) & Service Calls
-- =============================================================================

CREATE TABLE IF NOT EXISTS qr_dining_sessions (
    id           VARCHAR(64) NOT NULL,
    token_hash   CHAR(64)    NOT NULL,
    table_id     VARCHAR(64) NOT NULL,
    outlet_id    VARCHAR(48) NOT NULL,
    auth_method  VARCHAR(24) NOT NULL,
    email_masked VARCHAR(120) NOT NULL DEFAULT '',
    revoked      TINYINT(1)  NOT NULL DEFAULT 0,
    created_unix BIGINT UNSIGNED NOT NULL,
    expires_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    UNIQUE KEY uq_qds_hash (token_hash),
    KEY idx_qds_outlet_table (outlet_id, table_id, revoked)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS qr_service_calls (
    id           VARCHAR(64) NOT NULL,
    outlet_id    VARCHAR(48) NOT NULL,
    table_id     VARCHAR(64) NOT NULL,
    kind         VARCHAR(16) NOT NULL,
    resolved     TINYINT(1)  NOT NULL DEFAULT 0,
    created_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_qsc_outlet_open (outlet_id, resolved, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
