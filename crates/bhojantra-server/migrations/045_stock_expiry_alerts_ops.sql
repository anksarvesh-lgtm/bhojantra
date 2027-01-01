-- =============================================================================
-- BHOJANTRA Migration 045: Stock & Expiry Alerts Config, Snooze & Write-offs
-- =============================================================================

CREATE TABLE IF NOT EXISTS inventory_alert_configs (
    outlet_id VARCHAR(48) NOT NULL,
    warn_days INT         NOT NULL DEFAULT 7,
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS inventory_alert_acks (
    alert_key         VARCHAR(96) NOT NULL,
    outlet_id         VARCHAR(48) NOT NULL,
    ack_by            VARCHAR(64) NOT NULL,
    snooze_until_unix BIGINT UNSIGNED NOT NULL,
    note              VARCHAR(160) NOT NULL DEFAULT '',
    ts_unix           BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (alert_key),
    KEY idx_iaa_outlet (outlet_id, snooze_until_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS inventory_expiry_writeoffs (
    id            VARCHAR(64) NOT NULL,
    outlet_id     VARCHAR(48) NOT NULL,
    ingredient_id VARCHAR(64) NOT NULL,
    sku           VARCHAR(48) NOT NULL,
    qty_milli     BIGINT      NOT NULL,
    loss_paise    BIGINT      NOT NULL,
    expiry_date   DATE        NOT NULL,
    actor         VARCHAR(64) NOT NULL,
    ts_unix       BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_iew_outlet_ts (outlet_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
