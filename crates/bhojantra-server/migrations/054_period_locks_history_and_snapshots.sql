-- =============================================================================
-- BHOJANTRA Migration 054: Period Lock Notes & Append-Only Audit History
-- Feature #48 (Locking Closed Months)
-- =============================================================================

CREATE TABLE IF NOT EXISTS accounting_period_lock_notes (
    lock_key VARCHAR(64)  NOT NULL,
    notes    VARCHAR(240) NOT NULL DEFAULT '',
    PRIMARY KEY (lock_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS accounting_period_lock_events (
    id                   VARCHAR(64)  NOT NULL,
    outlet_id            VARCHAR(48)  NOT NULL,
    month_key            CHAR(7)      NOT NULL,
    action               ENUM('locked','unlocked') NOT NULL,
    actor_id             VARCHAR(64)  NOT NULL,
    reason               VARCHAR(240) NOT NULL DEFAULT '',
    snapshot_dr_paise    BIGINT       NOT NULL DEFAULT 0,
    snapshot_cr_paise    BIGINT       NOT NULL DEFAULT 0,
    snapshot_entry_count INT UNSIGNED NOT NULL DEFAULT 0,
    ts_unix              BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_ple_outlet_month (outlet_id, month_key, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
