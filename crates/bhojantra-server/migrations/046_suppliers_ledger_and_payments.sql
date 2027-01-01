-- =============================================================================
-- BHOJANTRA Migration 046: Supplier Payment Ledger & Idempotency Registry
-- =============================================================================

CREATE TABLE IF NOT EXISTS supplier_payments (
    id              VARCHAR(64) NOT NULL,
    supplier_id     VARCHAR(64) NOT NULL,
    outlet_id       VARCHAR(48) NOT NULL,
    kind            VARCHAR(24) NOT NULL,
    amount_paise    BIGINT      NOT NULL,
    method          VARCHAR(32) NOT NULL DEFAULT 'bank_transfer',
    reference       VARCHAR(80) NOT NULL DEFAULT '',
    idempotency_key VARCHAR(80) NULL,
    note            VARCHAR(160) NOT NULL DEFAULT '',
    actor           VARCHAR(64) NOT NULL,
    ts_unix         BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    UNIQUE KEY uq_sp_idem (idempotency_key),
    KEY idx_sp_supplier_ts (supplier_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
