-- =============================================================================
-- BHOJANTRA Migration 051: Fixed Assets Metadata, Depreciation & Maintenance
-- =============================================================================

CREATE TABLE IF NOT EXISTS fixed_asset_meta (
    asset_id                 VARCHAR(48) NOT NULL,
    outlet_id                VARCHAR(48) NOT NULL,
    category                 VARCHAR(40) NOT NULL DEFAULT 'equipment',
    method                   VARCHAR(24) NOT NULL DEFAULT 'straight_line',
    wdv_annual_bps           INT         NOT NULL DEFAULT 1500,
    disposed                 TINYINT(1)  NOT NULL DEFAULT 0,
    disposal_proceeds_paise  BIGINT      NOT NULL DEFAULT 0,
    disposal_gain_loss_paise BIGINT      NOT NULL DEFAULT 0,
    updated_unix             BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (asset_id),
    KEY idx_fam_outlet (outlet_id, disposed)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS fixed_asset_dep_runs (
    id                     BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    asset_id               VARCHAR(48) NOT NULL,
    month_key              CHAR(7)     NOT NULL,
    method                 VARCHAR(24) NOT NULL,
    amount_paise           BIGINT      NOT NULL,
    book_value_after_paise BIGINT      NOT NULL,
    actor                  VARCHAR(64) NOT NULL,
    ts_unix                BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    UNIQUE KEY uq_fadr_month (asset_id, month_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS fixed_asset_maintenance_logs (
    id                    VARCHAR(64) NOT NULL,
    asset_id              VARCHAR(48) NOT NULL,
    outlet_id             VARCHAR(48) NOT NULL,
    cost_paise            BIGINT      NOT NULL DEFAULT 0,
    notes                 VARCHAR(200) NOT NULL DEFAULT '',
    next_maintenance_date VARCHAR(16) NOT NULL DEFAULT '',
    actor                 VARCHAR(64) NOT NULL,
    ts_unix               BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_faml_asset (asset_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
