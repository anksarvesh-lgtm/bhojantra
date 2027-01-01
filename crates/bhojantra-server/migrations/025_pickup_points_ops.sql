-- =============================================================================
-- BHOJANTRA Migration 025: Pickup Point Hours, Coordinates, Capacity & Links
-- =============================================================================

CREATE TABLE IF NOT EXISTS pickup_point_ops_meta (
    pickup_point_id       VARCHAR(64) NOT NULL,
    open_time             VARCHAR(5)  NOT NULL DEFAULT '',
    close_time            VARCHAR(5)  NOT NULL DEFAULT '',
    max_concurrent_orders INT UNSIGNED NOT NULL DEFAULT 0,
    lat                   DECIMAL(10,7) NULL,
    lng                   DECIMAL(10,7) NULL,
    is_default            TINYINT(1)  NOT NULL DEFAULT 0,
    PRIMARY KEY (pickup_point_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS pickup_point_orders (
    order_id        VARCHAR(64) NOT NULL,
    pickup_point_id VARCHAR(64) NOT NULL,
    PRIMARY KEY (order_id),
    KEY idx_ppo_point (pickup_point_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
