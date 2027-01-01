-- =============================================================================
-- BHOJANTRA Migration 028: Outlet Pay-at-Outlet Payment Policy & Audit Metrics
-- =============================================================================

CREATE TABLE IF NOT EXISTS outlet_payment_policy (
    outlet_id            VARCHAR(48) NOT NULL,
    pay_at_outlet_only   TINYINT(1)  NOT NULL DEFAULT 1,
    pay_at_outlet_locked TINYINT(1)  NOT NULL DEFAULT 1,
    allowed_tenders_json JSON        NOT NULL,
    blocked_attempts     BIGINT UNSIGNED NOT NULL DEFAULT 0,
    updated_unix         BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
