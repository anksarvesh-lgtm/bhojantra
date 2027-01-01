-- =============================================================================
-- BHOJANTRA Migration 033: Billing Counter Shifts & Day-Close Z-Records
-- =============================================================================

CREATE TABLE IF NOT EXISTS register_shift_meta (
    register_id         VARCHAR(64) NOT NULL,
    outlet_id           VARCHAR(48) NOT NULL DEFAULT 'out-main',
    opening_float_paise BIGINT      NOT NULL DEFAULT 0,
    cashier_id          VARCHAR(64) NULL,
    opened_unix         BIGINT UNSIGNED NULL,
    closed_by           VARCHAR(64) NULL,
    closed_unix         BIGINT UNSIGNED NULL,
    closing_note        VARCHAR(160) NOT NULL DEFAULT '',
    PRIMARY KEY (register_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS day_close_records (
    id                   VARCHAR(64) NOT NULL,
    outlet_id            VARCHAR(48) NOT NULL,
    business_date        DATE        NOT NULL,
    counters_closed      INT UNSIGNED NOT NULL,
    paid_orders_count    INT UNSIGNED NOT NULL,
    paid_sales_paise     BIGINT      NOT NULL,
    total_expected_paise BIGINT      NOT NULL,
    total_counted_paise  BIGINT      NOT NULL,
    total_variance_paise BIGINT      NOT NULL,
    actor_id             VARCHAR(64) NOT NULL,
    note                 VARCHAR(160) NOT NULL DEFAULT '',
    closed_unix          BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_dcr_outlet_date (outlet_id, business_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
