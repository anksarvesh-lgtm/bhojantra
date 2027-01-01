-- =============================================================================
-- BHOJANTRA Migration 060: Task Metadata & Saved Outlet Service Presets
-- Features #62 (Unified Approvals), #63 (Daily Tasks), #64 (Outlets & Presets)
-- =============================================================================

CREATE TABLE IF NOT EXISTS ops_task_meta (
    task_id        VARCHAR(64)  NOT NULL,
    priority       ENUM('low','normal','high') NOT NULL DEFAULT 'normal',
    notes          VARCHAR(240) NOT NULL DEFAULT '',
    completed_by   VARCHAR(64)  NULL,
    completed_unix BIGINT UNSIGNED NULL,
    updated_unix   BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (task_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS outlet_service_presets (
    outlet_id         VARCHAR(48) NOT NULL,
    preset_label      VARCHAR(64) NOT NULL,
    capabilities_json JSON        NOT NULL,
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
