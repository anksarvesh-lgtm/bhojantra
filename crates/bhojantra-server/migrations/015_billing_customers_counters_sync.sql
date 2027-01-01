-- =============================================================================
-- BHOJANTRA Migration 015: Customers Extended Profile, Billing Settlement,
-- Sub-POS Day-Close Guard & Aggregator Sync Keys
-- =============================================================================

CREATE TABLE IF NOT EXISTS customers_profile (
    id                      VARCHAR(64)  NOT NULL,
    name                    VARCHAR(120) NOT NULL,
    phone                   VARCHAR(24)  NOT NULL DEFAULT '',
    email                   VARCHAR(160) NOT NULL DEFAULT '',
    gstin                   VARCHAR(15)  NOT NULL DEFAULT '',
    address                 VARCHAR(240) NOT NULL DEFAULT '',
    shipping_addresses_json JSON         NULL,
    notes                   VARCHAR(240) NOT NULL DEFAULT '',
    visits                  INT UNSIGNED NOT NULL DEFAULT 0,
    total_spent_paise       BIGINT       NOT NULL DEFAULT 0,
    loyalty_points          BIGINT       NOT NULL DEFAULT 0,
    updated_unix            BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    KEY idx_cust_phone (phone),
    KEY idx_cust_gstin (gstin)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS order_payments (
    id           BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    order_id     VARCHAR(64)     NOT NULL,
    method       VARCHAR(24)     NOT NULL,
    amount_paise BIGINT          NOT NULL,
    reference    VARCHAR(80)     NOT NULL DEFAULT '',
    paid_unix    BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_op_order (order_id),
    CONSTRAINT chk_op_amt_pos CHECK (amount_paise > 0)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS day_close_checks (
    id                       VARCHAR(64)     NOT NULL,
    outlet_id                VARCHAR(48)     NOT NULL,
    business_date            DATE            NOT NULL,
    open_sub_pos_count       INT UNSIGNED    NOT NULL DEFAULT 0,
    unpaid_orders_count      INT UNSIGNED    NOT NULL DEFAULT 0,
    pending_cash_count       INT UNSIGNED    NOT NULL DEFAULT 0,
    ready_to_close           TINYINT(1)      NOT NULL DEFAULT 0,
    checked_unix             BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_dcc_outlet_date (outlet_id, business_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
