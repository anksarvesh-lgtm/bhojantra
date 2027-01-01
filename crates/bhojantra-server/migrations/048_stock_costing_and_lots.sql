-- =============================================================================
-- BHOJANTRA Migration 048: Stock Costing Policies & COGS Consumption Ledger
-- =============================================================================

CREATE TABLE IF NOT EXISTS stock_costing_policies (
    outlet_id VARCHAR(48) NOT NULL,
    method    VARCHAR(24) NOT NULL DEFAULT 'fifo',
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS stock_cost_consumptions (
    id                        VARCHAR(64) NOT NULL,
    outlet_id                 VARCHAR(48) NOT NULL,
    sku                       VARCHAR(48) NOT NULL,
    method                    VARCHAR(24) NOT NULL,
    qty_milli                 BIGINT      NOT NULL,
    cogs_paise                BIGINT      NOT NULL,
    unit_cost_effective_paise BIGINT      NOT NULL,
    reference                 VARCHAR(80) NOT NULL DEFAULT '',
    actor                     VARCHAR(64) NOT NULL,
    ts_unix                   BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_scc_sku_ts (sku, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
