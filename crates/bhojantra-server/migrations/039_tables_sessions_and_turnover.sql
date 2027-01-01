-- =============================================================================
-- BHOJANTRA Migration 039: Table Sessions (Salted PIN) & Turnover History
-- =============================================================================

CREATE TABLE IF NOT EXISTS table_sessions (
    table_id          VARCHAR(64) NOT NULL,
    outlet_id         VARCHAR(48) NOT NULL,
    guest_count       TINYINT UNSIGNED NOT NULL DEFAULT 1,
    guest_name        VARCHAR(80) NOT NULL DEFAULT '',
    opened_by         VARCHAR(64) NOT NULL,
    opened_unix       BIGINT UNSIGNED NOT NULL,
    ttl_hours         INT UNSIGNED NOT NULL DEFAULT 4,
    pin_expires_unix  BIGINT UNSIGNED NOT NULL,
    failed_attempts   INT UNSIGNED NOT NULL DEFAULT 0,
    locked_until_unix BIGINT UNSIGNED NOT NULL DEFAULT 0,
    pin_salt          VARCHAR(64) NOT NULL,
    pin_hash_salted   CHAR(64)    NOT NULL,
    PRIMARY KEY (table_id),
    KEY idx_ts_outlet (outlet_id, opened_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS table_turnovers (
    id               BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    table_id         VARCHAR(64) NOT NULL,
    outlet_id        VARCHAR(48) NOT NULL,
    label            VARCHAR(48) NOT NULL,
    guest_count      TINYINT UNSIGNED NOT NULL DEFAULT 1,
    opened_unix      BIGINT UNSIGNED NOT NULL,
    closed_unix      BIGINT UNSIGNED NOT NULL,
    duration_minutes INT UNSIGNED NOT NULL,
    order_id         VARCHAR(64) NULL,
    forced_close     TINYINT(1)  NOT NULL DEFAULT 0,
    closed_by        VARCHAR(64) NOT NULL,
    PRIMARY KEY (id),
    KEY idx_tt_outlet_closed (outlet_id, closed_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
