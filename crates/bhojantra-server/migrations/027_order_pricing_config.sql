-- =============================================================================
-- BHOJANTRA Migration 027: Per-Outlet Order Pricing & Voluntary Service Charge
-- =============================================================================

CREATE TABLE IF NOT EXISTS order_pricing_config (
    outlet_id                   VARCHAR(48) NOT NULL,
    service_charge_enabled      TINYINT(1)  NOT NULL DEFAULT 0,
    service_charge_bps          INT         NOT NULL DEFAULT 0,
    service_charge_flat_paise   BIGINT      NOT NULL DEFAULT 0,
    default_packaging_fee_paise BIGINT      NOT NULL DEFAULT 0,
    default_delivery_fee_paise  BIGINT      NOT NULL DEFAULT 0,
    round_to_rupee              TINYINT(1)  NOT NULL DEFAULT 0,
    auto_inter_state_igst       TINYINT(1)  NOT NULL DEFAULT 1,
    max_order_discount_bps      INT         NOT NULL DEFAULT 10000,
    updated_unix                BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
