-- =============================================================================
-- BHOJANTRA Migration 035: External Delivery Platform / Aggregator Operations
-- =============================================================================

CREATE TABLE IF NOT EXISTS aggregator_provider_configs (
    outlet_id            VARCHAR(48)  NOT NULL,
    provider             VARCHAR(40)  NOT NULL,
    display_label        VARCHAR(60)  NOT NULL,
    store_ref            VARCHAR(64)  NOT NULL DEFAULT '',
    enabled              TINYINT(1)   NOT NULL DEFAULT 1,
    paused               TINYINT(1)   NOT NULL DEFAULT 0,
    pause_reason         VARCHAR(160) NOT NULL DEFAULT '',
    paused_until_unix    BIGINT UNSIGNED NULL,
    auto_accept          TINYINT(1)   NOT NULL DEFAULT 0,
    default_prep_minutes SMALLINT UNSIGNED NOT NULL DEFAULT 20,
    strict_menu_match    TINYINT(1)   NOT NULL DEFAULT 0,
    commission_bps       INT          NOT NULL DEFAULT 1800,
    commission_gst_bps   INT          NOT NULL DEFAULT 1800,
    tcs_bps              INT          NOT NULL DEFAULT 100,
    price_markup_bps     INT          NOT NULL DEFAULT 0,
    tax_exempt           TINYINT(1)   NOT NULL DEFAULT 0,
    make_unpaid          TINYINT(1)   NOT NULL DEFAULT 0,
    series_prefix        VARCHAR(16)  NOT NULL DEFAULT 'AGR-',
    webhook_secret_enc   VARBINARY(512) NULL,
    updated_unix         BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (outlet_id, provider)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS aggregator_menu_mappings (
    outlet_id            VARCHAR(48)  NOT NULL,
    provider             VARCHAR(40)  NOT NULL,
    external_item_id     VARCHAR(64)  NOT NULL,
    external_name        VARCHAR(120) NOT NULL DEFAULT '',
    menu_item_id         VARCHAR(64)  NOT NULL,
    platform_price_paise BIGINT       NULL,
    enabled              TINYINT(1)   NOT NULL DEFAULT 1,
    updated_unix         BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (outlet_id, provider, external_item_id),
    KEY idx_amm_menu_item (menu_item_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS aggregator_orders (
    dedup_key              VARCHAR(164) NOT NULL,
    envelope_id            BIGINT UNSIGNED NOT NULL,
    provider               VARCHAR(40)  NOT NULL,
    external_event_id      VARCHAR(120) NOT NULL,
    outlet_id              VARCHAR(48)  NOT NULL,
    server_order_id        VARCHAR(64)  NULL,
    order_type             VARCHAR(16)  NOT NULL DEFAULT 'delivery',
    payment_mode           VARCHAR(16)  NOT NULL DEFAULT 'prepaid',
    customer_name          VARCHAR(120) NOT NULL DEFAULT '',
    customer_phone_masked  VARCHAR(24)  NOT NULL DEFAULT '',
    delivery_address       VARCHAR(240) NOT NULL DEFAULT '',
    delivery_pincode       VARCHAR(12)  NOT NULL DEFAULT '',
    notes                  VARCHAR(240) NOT NULL DEFAULT '',
    status                 VARCHAR(24)  NOT NULL DEFAULT 'pending',
    acknowledged           TINYINT(1)   NOT NULL DEFAULT 0,
    acknowledged_by        VARCHAR(64)  NULL,
    acknowledged_unix      BIGINT UNSIGNED NULL,
    prep_time_minutes      SMALLINT UNSIGNED NOT NULL DEFAULT 20,
    reject_reason          VARCHAR(200) NULL,
    cancel_needs_attention TINYINT(1)   NOT NULL DEFAULT 0,
    rider_name             VARCHAR(80)  NULL,
    rider_phone_masked     VARCHAR(24)  NULL,
    rider_vehicle          VARCHAR(40)  NULL,
    eta_minutes            SMALLINT UNSIGNED NULL,
    gross_paise            BIGINT       NOT NULL DEFAULT 0,
    tax_paise              BIGINT       NOT NULL DEFAULT 0,
    commission_paise       BIGINT       NOT NULL DEFAULT 0,
    commission_gst_paise   BIGINT       NOT NULL DEFAULT 0,
    tcs_paise              BIGINT       NOT NULL DEFAULT 0,
    net_payout_paise       BIGINT       NOT NULL DEFAULT 0,
    business_date          DATE         NOT NULL,
    received_unix          BIGINT UNSIGNED NOT NULL,
    updated_unix           BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (dedup_key),
    KEY idx_ao_outlet_date (outlet_id, business_date, status),
    KEY idx_ao_event (external_event_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS aggregator_callbacks (
    id                VARCHAR(64)  NOT NULL,
    dedup_key         VARCHAR(164) NOT NULL,
    provider          VARCHAR(40)  NOT NULL,
    external_event_id VARCHAR(120) NOT NULL,
    outlet_id         VARCHAR(48)  NOT NULL,
    event_type        VARCHAR(40)  NOT NULL,
    status            VARCHAR(24)  NOT NULL,
    payload_json      JSON         NOT NULL,
    created_unix      BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_ac_key (dedup_key, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
