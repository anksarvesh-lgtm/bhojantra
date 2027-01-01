-- =============================================================================
-- BHOJANTRA Migration 041: Reservations Metadata, Deposits & Waitlist
-- =============================================================================

CREATE TABLE IF NOT EXISTS reservation_bookings (
    id                 VARCHAR(64) NOT NULL,
    outlet_id          VARCHAR(48) NOT NULL,
    table_id           VARCHAR(64) NOT NULL,
    guest_name         VARCHAR(80) NOT NULL,
    guest_phone_masked VARCHAR(24) NOT NULL DEFAULT '',
    notes              VARCHAR(200) NOT NULL DEFAULT '',
    party_size         TINYINT UNSIGNED NOT NULL,
    start_unix         BIGINT UNSIGNED NOT NULL,
    turnover_minutes   INT UNSIGNED NOT NULL DEFAULT 60,
    grace_minutes      INT UNSIGNED NOT NULL DEFAULT 15,
    status             VARCHAR(24) NOT NULL DEFAULT 'Confirmed',
    cancel_reason      VARCHAR(160) NULL,
    seated_unix        BIGINT UNSIGNED NULL,
    completed_unix     BIGINT UNSIGNED NULL,
    created_by         VARCHAR(64) NOT NULL,
    created_unix       BIGINT UNSIGNED NOT NULL,
    updated_unix       BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_rb_outlet_start (outlet_id, start_unix, status),
    KEY idx_rb_table (table_id, start_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS reservation_deposits (
    id             VARCHAR(64) NOT NULL,
    reservation_id VARCHAR(64) NOT NULL,
    kind           VARCHAR(16) NOT NULL,
    amount_paise   BIGINT NOT NULL,
    method         VARCHAR(24) NOT NULL,
    note           VARCHAR(160) NOT NULL DEFAULT '',
    actor          VARCHAR(64) NOT NULL,
    ts_unix        BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_rd_res (reservation_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS reservation_waitlist (
    id                 VARCHAR(64) NOT NULL,
    outlet_id          VARCHAR(48) NOT NULL,
    guest_name         VARCHAR(80) NOT NULL,
    guest_phone_masked VARCHAR(24) NOT NULL DEFAULT '',
    party_size         TINYINT UNSIGNED NOT NULL,
    notes              VARCHAR(160) NOT NULL DEFAULT '',
    status             VARCHAR(24) NOT NULL DEFAULT 'waiting',
    reservation_id     VARCHAR(64) NULL,
    created_unix       BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_rw_outlet_status (outlet_id, status, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
