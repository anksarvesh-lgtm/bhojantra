-- =============================================================================
-- BHOJANTRA Migration 056: Budget Policies, Bank Reconciliation & Party Payments
-- Features #50 (Budget vs Actual), #51 (Dept Costs & Bank Match), #52 (AP/AR)
-- =============================================================================

CREATE TABLE IF NOT EXISTS budget_policies (
    budget_key       VARCHAR(128) NOT NULL,
    action_on_exceed ENUM('warn','stop') NOT NULL DEFAULT 'warn',
    updated_by       VARCHAR(64)  NOT NULL,
    updated_unix     BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (budget_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS bank_statement_txns (
    txn_id            VARCHAR(64)  NOT NULL,
    outlet_id         VARCHAR(48)  NOT NULL,
    txn_date          DATE         NOT NULL,
    amount_paise      BIGINT       NOT NULL,
    reference         VARCHAR(120) NOT NULL DEFAULT '',
    matched_ledger_id VARCHAR(64)  NULL,
    clearance_date    DATE         NULL,
    imported_unix     BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (txn_id),
    KEY idx_bank_outlet_date (outlet_id, txn_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS party_invoice_payments (
    id           VARCHAR(64) NOT NULL,
    invoice_id   VARCHAR(64) NOT NULL,
    outlet_id    VARCHAR(48) NOT NULL,
    kind         ENUM('payable','receivable') NOT NULL,
    amount_paise BIGINT      NOT NULL,
    method       VARCHAR(24) NOT NULL,
    reference    VARCHAR(64) NOT NULL DEFAULT '',
    journal_id   VARCHAR(64) NULL,
    actor_id     VARCHAR(64) NOT NULL,
    ts_unix      BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_party_pay_inv (invoice_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
