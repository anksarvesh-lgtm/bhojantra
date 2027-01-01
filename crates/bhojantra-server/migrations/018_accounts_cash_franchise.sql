-- =============================================================================
-- BHOJANTRA Migration 018: Journal Ledger, Period Locks, Budgets, Cash & Royalties
-- =============================================================================

CREATE TABLE IF NOT EXISTS journal_entries (
    id           VARCHAR(64)  NOT NULL,
    outlet_id    VARCHAR(48)  NOT NULL,
    month_key    CHAR(7)      NOT NULL,
    entry_date   DATE         NOT NULL,
    reference    VARCHAR(80)  NOT NULL,
    memo         VARCHAR(240) NOT NULL DEFAULT '',
    actor_id     VARCHAR(64)  NOT NULL,
    created_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_je_outlet_month (outlet_id, month_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS journal_lines (
    id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    entry_id     VARCHAR(64)  NOT NULL,
    account_head VARCHAR(120) NOT NULL,
    debit_paise  BIGINT       NOT NULL DEFAULT 0,
    credit_paise BIGINT       NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    KEY idx_jl_entry (entry_id),
    CONSTRAINT fk_jl_entry FOREIGN KEY (entry_id) REFERENCES journal_entries(id),
    CONSTRAINT chk_jl_nonneg CHECK (debit_paise >= 0 AND credit_paise >= 0)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS period_locks (
    outlet_id   VARCHAR(48) NOT NULL,
    month_key   CHAR(7)     NOT NULL,
    locked_by   VARCHAR(64) NOT NULL,
    locked_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (outlet_id, month_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS franchise_royalties (
    id                  VARCHAR(64) NOT NULL,
    partner_id          VARCHAR(64) NOT NULL,
    outlet_id           VARCHAR(48) NOT NULL,
    month_key           CHAR(7)     NOT NULL,
    gross_sales_paise   BIGINT      NOT NULL,
    royalty_paise       BIGINT      NOT NULL,
    gst_paise           BIGINT      NOT NULL,
    total_invoice_paise BIGINT      NOT NULL,
    PRIMARY KEY (id),
    KEY idx_roy_partner_month (partner_id, month_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
