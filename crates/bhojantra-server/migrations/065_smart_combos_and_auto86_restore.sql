-- =============================================================================
-- BHOJANTRA Migration 065: Smart Suggestions Pinned Combos & Auto-86 Audits
-- Features #77 (Combos), #78 (Billing Upsell), #79 (Stock-Out & Auto-86)
-- =============================================================================

CREATE TABLE IF NOT EXISTS ai_auto_86_restores (
    id                VARCHAR(64) NOT NULL,
    outlet_id         VARCHAR(48) NOT NULL,
    event_id          VARCHAR(64) NULL,
    restored_ids_json JSON        NOT NULL,
    actor_id          VARCHAR(64) NOT NULL,
    ts_unix           BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_a86_res_outlet (outlet_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
