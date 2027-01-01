-- =============================================================================
-- BHOJANTRA Migration 014: Tax Rules, Coupons, Pickup Points & Allergen DAG
-- =============================================================================

CREATE TABLE IF NOT EXISTS tax_rules (
    id                  VARCHAR(64) NOT NULL,
    title               VARCHAR(50) NOT NULL,
    rate_bps            INT         NOT NULL,
    inclusive           TINYINT(1)  NOT NULL DEFAULT 0,
    is_inter_state_igst TINYINT(1)  NOT NULL DEFAULT 0,
    is_vat              TINYINT(1)  NOT NULL DEFAULT 0,
    is_fixed            TINYINT(1)  NOT NULL DEFAULT 0,
    fixed_amount_paise  BIGINT      NOT NULL DEFAULT 0,
    tax_code            VARCHAR(32) NOT NULL DEFAULT '',
    is_default          TINYINT(1)  NOT NULL DEFAULT 0,
    updated_unix        BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    UNIQUE KEY uq_tax_title (title),
    CONSTRAINT chk_tax_bps CHECK (rate_bps >= 0 AND rate_bps <= 2800)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS discount_coupons (
    code                VARCHAR(32) NOT NULL,
    kind                ENUM('PERCENT','FLAT') NOT NULL DEFAULT 'PERCENT',
    pct_bps             INT         NOT NULL DEFAULT 0,
    flat_discount_paise BIGINT      NOT NULL DEFAULT 0,
    max_discount_paise  BIGINT      NOT NULL DEFAULT 0,
    min_order_paise     BIGINT      NOT NULL DEFAULT 0,
    valid_from_unix     BIGINT UNSIGNED NULL,
    valid_until_unix    BIGINT UNSIGNED NULL,
    usage_limit         INT UNSIGNED NULL,
    used_count          INT UNSIGNED NOT NULL DEFAULT 0,
    description         VARCHAR(160) NOT NULL DEFAULT '',
    active              TINYINT(1)  NOT NULL DEFAULT 1,
    updated_unix        BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (code)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS pickup_points (
    id           VARCHAR(64)  NOT NULL,
    outlet_id    VARCHAR(48)  NOT NULL,
    name         VARCHAR(120) NOT NULL,
    person_name  VARCHAR(120) NOT NULL DEFAULT '',
    phone        VARCHAR(24)  NOT NULL DEFAULT '',
    address      VARCHAR(240) NOT NULL DEFAULT '',
    instructions VARCHAR(200) NOT NULL DEFAULT '',
    active       TINYINT(1)   NOT NULL DEFAULT 1,
    updated_unix BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    UNIQUE KEY uq_pickup_outlet_name (outlet_id, name)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS allergen_edges (
    node_key   VARCHAR(80) NOT NULL,
    target_key VARCHAR(80) NOT NULL,
    edge_kind  ENUM('dependency','allergen') NOT NULL,
    PRIMARY KEY (node_key, target_key, edge_kind)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
