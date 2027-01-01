-- =============================================================================
-- BHOJANTRA Migration 050: Inter-Outlet Stock Transfer Transit & Shortage Meta
-- =============================================================================

CREATE TABLE IF NOT EXISTS stock_transfer_meta (
    transfer_id          VARCHAR(64) NOT NULL,
    dispatched_unix      BIGINT UNSIGNED NULL,
    received_unix        BIGINT UNSIGNED NULL,
    received_qty_milli   BIGINT NOT NULL DEFAULT 0,
    shortage_milli       BIGINT NOT NULL DEFAULT 0,
    unit_cost_paise      BIGINT NOT NULL DEFAULT 0,
    transfer_value_paise BIGINT NOT NULL DEFAULT 0,
    source_deducted      TINYINT(1) NOT NULL DEFAULT 0,
    notes                VARCHAR(160) NOT NULL DEFAULT '',
    cancel_reason        VARCHAR(160) NULL,
    updated_by           VARCHAR(64) NOT NULL DEFAULT '',
    PRIMARY KEY (transfer_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
