-- =============================================================================
-- BHOJANTRA Migration 067: Ingredient SKU Uniqueness & Movement History Meta
-- Feature #38 (Ingredient stock and movement history)
-- =============================================================================

CREATE TABLE IF NOT EXISTS stock_movement_meta (
    movement_id         BIGINT UNSIGNED NOT NULL,
    batch_no            VARCHAR(48) NOT NULL DEFAULT '',
    reference_doc       VARCHAR(64) NOT NULL DEFAULT '',
    unit_cost_paise     BIGINT      NOT NULL DEFAULT 0,
    balance_after_milli BIGINT      NOT NULL DEFAULT 0,
    PRIMARY KEY (movement_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

-- Enforce case-insensitive unique SKU per outlet and indexed movement scans
-- (Run conditionally against external MariaDB/MySQL when provisioning):
-- ALTER TABLE ingredients ADD UNIQUE KEY uq_ingredients_outlet_sku (outlet_id, sku);
-- ALTER TABLE stock_movements ADD INDEX idx_stock_mov_outlet_ts (outlet_id, timestamp_unix);
-- ALTER TABLE stock_movements ADD INDEX idx_stock_mov_ing_kind (ingredient_id, kind);
