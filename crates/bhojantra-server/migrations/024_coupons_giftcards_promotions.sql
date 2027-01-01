-- =============================================================================
-- BHOJANTRA Migration 024: Coupon Metadata, Redemptions & Happy-Hour Promotions
-- =============================================================================

CREATE TABLE IF NOT EXISTS coupon_metadata (
    code               VARCHAR(32) NOT NULL,
    coupon_type        ENUM('PROMOTIONAL','GIFT_CARD') NOT NULL DEFAULT 'PROMOTIONAL',
    outlet_id          VARCHAR(48) NOT NULL DEFAULT '',
    bound_customer_id  VARCHAR(64) NULL,
    per_customer_limit INT UNSIGNED NULL,
    PRIMARY KEY (code)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS coupon_redemptions (
    id             VARCHAR(64) NOT NULL,
    code           VARCHAR(32) NOT NULL,
    order_id       VARCHAR(64) NULL,
    customer_id    VARCHAR(64) NULL,
    outlet_id      VARCHAR(48) NOT NULL,
    order_paise    BIGINT      NOT NULL,
    discount_paise BIGINT      NOT NULL,
    actor_id       VARCHAR(64) NOT NULL,
    reverted       TINYINT(1)  NOT NULL DEFAULT 0,
    created_unix   BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_cred_code_cust (code, customer_id, reverted),
    KEY idx_cred_order (order_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS happy_hour_promotions (
    id                  VARCHAR(64)  NOT NULL,
    outlet_id           VARCHAR(48)  NOT NULL,
    name                VARCHAR(80)  NOT NULL,
    kind                ENUM('PERCENT','FLAT') NOT NULL DEFAULT 'PERCENT',
    pct_bps             INT          NOT NULL DEFAULT 1000,
    flat_discount_paise BIGINT       NOT NULL DEFAULT 0,
    max_discount_paise  BIGINT       NULL,
    days_of_week_json   JSON         NOT NULL,
    start_minute        SMALLINT UNSIGNED NOT NULL,
    end_minute          SMALLINT UNSIGNED NOT NULL,
    active              TINYINT(1)   NOT NULL DEFAULT 1,
    created_unix        BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_promo_outlet_active (outlet_id, active)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
