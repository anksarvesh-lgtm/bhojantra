-- =============================================================================
-- BHOJANTRA Migration 042: Bar Bottle Metadata & Exact Integer-mL Ledger
-- =============================================================================

CREATE TABLE IF NOT EXISTS bar_bottle_meta (
    sku                   VARCHAR(48) NOT NULL,
    outlet_id             VARCHAR(48) NOT NULL,
    category              VARCHAR(40) NOT NULL DEFAULT 'spirits',
    cost_per_bottle_paise BIGINT      NOT NULL DEFAULT 0,
    updated_unix          BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (sku),
    KEY idx_bbm_outlet (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS bar_ml_movements (
    id                VARCHAR(64) NOT NULL,
    sku               VARCHAR(48) NOT NULL,
    outlet_id         VARCHAR(48) NOT NULL,
    kind              VARCHAR(24) NOT NULL,
    delta_ml          BIGINT      NOT NULL,
    balance_ml        BIGINT      NOT NULL,
    cost_impact_paise BIGINT      NOT NULL DEFAULT 0,
    reason            VARCHAR(160) NOT NULL DEFAULT '',
    actor             VARCHAR(64) NOT NULL,
    ts_unix           BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_bm_sku_ts (sku, ts_unix),
    KEY idx_bm_outlet_ts (outlet_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
