-- =============================================================================
-- BHOJANTRA Migration 031: Structured Order Cancellations & Void Leakage Audit
-- =============================================================================

CREATE TABLE IF NOT EXISTS order_cancellations (
    order_id            VARCHAR(64) NOT NULL,
    outlet_id           VARCHAR(48) NOT NULL,
    business_date       DATE        NOT NULL,
    kind                ENUM('cancel','void') NOT NULL,
    reason_code         VARCHAR(32) NOT NULL DEFAULT 'other',
    reason              VARCHAR(200) NOT NULL,
    actor_id            VARCHAR(64) NOT NULL,
    amount_paise        BIGINT      NOT NULL,
    reversal_journal_id VARCHAR(64) NULL,
    coupon_reverted     TINYINT(1)  NOT NULL DEFAULT 0,
    table_released      TINYINT(1)  NOT NULL DEFAULT 0,
    pickup_released     TINYINT(1)  NOT NULL DEFAULT 0,
    timestamp_unix      BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (order_id),
    KEY idx_oc_outlet_reason (outlet_id, reason_code, business_date),
    KEY idx_oc_actor (actor_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
