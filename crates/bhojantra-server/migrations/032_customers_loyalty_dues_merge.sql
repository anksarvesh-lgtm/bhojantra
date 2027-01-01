-- =============================================================================
-- BHOJANTRA Migration 032: Customer Loyalty Ledger, Credit Dues & Tags/Allergies
-- =============================================================================

CREATE TABLE IF NOT EXISTS customer_loyalty_txns (
    id             VARCHAR(64) NOT NULL,
    customer_id    VARCHAR(64) NOT NULL,
    delta_points   BIGINT      NOT NULL,
    balance_after  BIGINT      NOT NULL,
    reason         VARCHAR(120) NOT NULL,
    actor_id       VARCHAR(64) NOT NULL,
    timestamp_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_clt_customer (customer_id, timestamp_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS customer_dues_ledger (
    id             VARCHAR(64) NOT NULL,
    customer_id    VARCHAR(64) NOT NULL,
    order_id       VARCHAR(64) NULL,
    request_id     VARCHAR(64) NOT NULL DEFAULT '',
    kind           ENUM('charge','payment') NOT NULL,
    method         VARCHAR(32) NOT NULL DEFAULT 'cash',
    amount_paise   BIGINT      NOT NULL,
    note           VARCHAR(160) NOT NULL DEFAULT '',
    actor_id       VARCHAR(64) NOT NULL,
    timestamp_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_cdl_customer (customer_id, timestamp_unix),
    KEY idx_cdl_req (customer_id, request_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
