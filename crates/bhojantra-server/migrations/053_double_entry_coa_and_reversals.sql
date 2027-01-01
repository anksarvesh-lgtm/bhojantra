-- =============================================================================
-- BHOJANTRA Migration 053: Chart of Accounts, Journal Idempotency & Reversals
-- Feature #47 (Double-Entry Accounts)
-- =============================================================================

CREATE TABLE IF NOT EXISTS chart_of_accounts (
    code           VARCHAR(16)  NOT NULL,
    name           VARCHAR(80)  NOT NULL,
    account_type   ENUM('asset','liability','equity','income','expense') NOT NULL,
    normal_balance ENUM('debit','credit') NOT NULL,
    is_system      TINYINT(1)   NOT NULL DEFAULT 0,
    active         TINYINT(1)   NOT NULL DEFAULT 1,
    updated_unix   BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (code),
    KEY idx_coa_type_active (account_type, active)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS journal_idempotency_keys (
    scoped_key  VARCHAR(160) NOT NULL,
    journal_id  VARCHAR(64)  NOT NULL,
    PRIMARY KEY (scoped_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS journal_reversals (
    original_id VARCHAR(64)  NOT NULL,
    reversal_id VARCHAR(64)  NOT NULL,
    reason      VARCHAR(200) NOT NULL,
    actor_id    VARCHAR(64)  NOT NULL,
    ts_unix     BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (original_id),
    UNIQUE KEY uq_rev_reversal_id (reversal_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
