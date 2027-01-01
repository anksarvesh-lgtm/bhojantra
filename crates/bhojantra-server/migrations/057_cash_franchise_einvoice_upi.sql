-- =============================================================================
-- BHOJANTRA Migration 057: Cash Journal Meta/Reconcile, Franchise & E-Invoice
-- Features #53 (Cash Counter), #54 (Franchise & Royalty), #55 (E-Invoice & UPI)
-- =============================================================================

CREATE TABLE IF NOT EXISTS cash_entry_meta (
    entry_id            BIGINT UNSIGNED NOT NULL,
    outlet_id           VARCHAR(48)  NOT NULL,
    business_date       DATE         NOT NULL,
    decision_note       VARCHAR(200) NOT NULL DEFAULT '',
    journal_id          VARCHAR(64)  NULL,
    voided              TINYINT(1)   NOT NULL DEFAULT 0,
    void_reason         VARCHAR(200) NOT NULL DEFAULT '',
    reversal_journal_id VARCHAR(64)  NULL,
    decided_unix        BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (entry_id),
    KEY idx_cash_meta_outlet_date (outlet_id, business_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS cash_drawer_reconciliations (
    id             VARCHAR(64)  NOT NULL,
    outlet_id      VARCHAR(48)  NOT NULL,
    business_date  DATE         NOT NULL,
    expected_paise BIGINT       NOT NULL,
    counted_paise  BIGINT       NOT NULL,
    variance_paise BIGINT       NOT NULL,
    notes          VARCHAR(200) NOT NULL DEFAULT '',
    actor_id       VARCHAR(64)  NOT NULL,
    ts_unix        BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_crec_outlet_date (outlet_id, business_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS franchise_partner_meta (
    partner_id   VARCHAR(64) NOT NULL,
    gstin        VARCHAR(16) NOT NULL DEFAULT '',
    updated_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (partner_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS franchise_royalty_meta (
    run_id                VARCHAR(64) NOT NULL,
    partner_id            VARCHAR(64) NOT NULL,
    month_key             CHAR(7)     NOT NULL,
    status                ENUM('draft','invoiced') NOT NULL DEFAULT 'draft',
    journal_id            VARCHAR(64) NULL,
    strict_month_filtered TINYINT(1)  NOT NULL DEFAULT 0,
    created_unix          BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (run_id),
    UNIQUE KEY uq_royalty_partner_month (partner_id, month_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS einvoice_preview_logs (
    id             BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    irn_sha256     CHAR(64)    NOT NULL,
    invoice_no     VARCHAR(32) NOT NULL,
    supplier_gstin CHAR(15)    NOT NULL,
    total_paise    BIGINT      NOT NULL,
    actor_id       VARCHAR(64) NOT NULL,
    ts_unix        BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_einv_invoice (invoice_no)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
