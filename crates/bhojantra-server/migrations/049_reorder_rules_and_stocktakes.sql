-- =============================================================================
-- BHOJANTRA Migration 049: Reorder Rules & Stock Mismatch Reconciliation Log
-- =============================================================================

CREATE TABLE IF NOT EXISTS stock_reorder_rules (
    ingredient_id         VARCHAR(64) NOT NULL,
    outlet_id             VARCHAR(48) NOT NULL,
    target_milli          BIGINT      NOT NULL,
    preferred_supplier_id VARCHAR(64) NOT NULL DEFAULT '',
    updated_unix          BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (ingredient_id),
    KEY idx_srr_outlet (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS stock_reconciliations (
    id                   VARCHAR(64) NOT NULL,
    outlet_id            VARCHAR(48) NOT NULL,
    ingredient_id        VARCHAR(64) NOT NULL,
    sku                  VARCHAR(48) NOT NULL,
    book_milli           BIGINT      NOT NULL,
    physical_milli       BIGINT      NOT NULL,
    variance_milli       BIGINT      NOT NULL,
    variance_bps         INT         NOT NULL,
    variance_value_paise BIGINT      NOT NULL,
    reason               VARCHAR(160) NOT NULL DEFAULT '',
    actor                VARCHAR(64) NOT NULL,
    ts_unix              BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_sr_outlet_ts (outlet_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
