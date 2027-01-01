-- =============================================================================
-- BHOJANTRA Migration 030: Order Refunds & Order-to-Journal Audit Link Table
-- =============================================================================

CREATE TABLE IF NOT EXISTS order_refunds (
    id           VARCHAR(64) NOT NULL,
    order_id     VARCHAR(64) NOT NULL,
    invoice_no   VARCHAR(48) NOT NULL,
    outlet_id    VARCHAR(48) NOT NULL,
    method       VARCHAR(32) NOT NULL,
    amount_paise BIGINT      NOT NULL,
    reason       VARCHAR(200) NOT NULL,
    actor_id     VARCHAR(64) NOT NULL,
    journal_id   VARCHAR(64) NOT NULL,
    created_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_oref_order (order_id),
    KEY idx_oref_outlet_ts (outlet_id, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS order_journal_links (
    order_id   VARCHAR(64) NOT NULL,
    journal_id VARCHAR(64) NOT NULL,
    PRIMARY KEY (order_id, journal_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
