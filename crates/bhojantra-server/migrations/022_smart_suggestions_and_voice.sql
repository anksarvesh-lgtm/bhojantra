-- =============================================================================
-- BHOJANTRA Migration 022: Smart Suggestions, Pinned Combos & Auto-86 History
-- =============================================================================

CREATE TABLE IF NOT EXISTS pinned_combo_pairs (
    sku_a        VARCHAR(48) NOT NULL,
    sku_b        VARCHAR(48) NOT NULL,
    discount_bps INT         NOT NULL DEFAULT 1000,
    created_by   VARCHAR(64) NOT NULL,
    created_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (sku_a, sku_b)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS auto_86_events (
    id                 VARCHAR(64) NOT NULL,
    outlet_id          VARCHAR(48) NOT NULL,
    actor_id           VARCHAR(64) NOT NULL,
    pause_new_orders   TINYINT(1)  NOT NULL DEFAULT 0,
    disabled_items_json JSON       NOT NULL,
    resume_at_unix     BIGINT UNSIGNED NOT NULL,
    reason             VARCHAR(255) NOT NULL,
    created_unix       BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_a86_outlet_ts (outlet_id, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
