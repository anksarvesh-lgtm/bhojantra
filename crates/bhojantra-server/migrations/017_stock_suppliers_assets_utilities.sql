-- =============================================================================
-- BHOJANTRA Migration 017: Inventory Lots, Suppliers, Assets & Utility Readings
-- =============================================================================

CREATE TABLE IF NOT EXISTS stock_lots (
    lot_id          VARCHAR(64) NOT NULL,
    sku             VARCHAR(48) NOT NULL,
    batch_no        VARCHAR(48) NOT NULL,
    expiry_date     DATE        NOT NULL,
    qty_milli       BIGINT      NOT NULL,
    unit_cost_paise BIGINT      NOT NULL,
    inspection      ENUM('Pending','Passed','Rejected') NOT NULL DEFAULT 'Pending',
    PRIMARY KEY (lot_id),
    KEY idx_lots_sku_exp (sku, expiry_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS fixed_assets (
    asset_id              VARCHAR(64)  NOT NULL,
    name                  VARCHAR(120) NOT NULL,
    purchase_cost_paise   BIGINT       NOT NULL,
    salvage_value_paise   BIGINT       NOT NULL DEFAULT 0,
    useful_life_months    INT UNSIGNED NOT NULL,
    accumulated_dep_paise BIGINT       NOT NULL DEFAULT 0,
    next_maintenance_date DATE         NULL,
    PRIMARY KEY (asset_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS utility_readings (
    id                        BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    outlet_id                 VARCHAR(48) NOT NULL,
    business_date             DATE        NOT NULL,
    elec_open_kwh_x10         BIGINT      NOT NULL DEFAULT 0,
    elec_close_kwh_x10        BIGINT      NOT NULL DEFAULT 0,
    elec_tariff_paise_per_kwh BIGINT      NOT NULL DEFAULT 0,
    gas_open_kg_x10           BIGINT      NOT NULL DEFAULT 0,
    gas_close_kg_x10          BIGINT      NOT NULL DEFAULT 0,
    gas_tariff_paise_per_kg   BIGINT      NOT NULL DEFAULT 0,
    water_open_kl_x10         BIGINT      NOT NULL DEFAULT 0,
    water_close_kl_x10        BIGINT      NOT NULL DEFAULT 0,
    water_tariff_paise_per_kl BIGINT      NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    KEY idx_util_outlet_date (outlet_id, business_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
