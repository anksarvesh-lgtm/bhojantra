-- =============================================================================
-- BHOJANTRA Migration 034: Offline Sync Mappings & Conflict Quarantine Queue
-- =============================================================================

CREATE TABLE IF NOT EXISTS offline_sync_mappings (
    temp_offline_id VARCHAR(64) NOT NULL,
    server_order_id VARCHAR(64) NOT NULL,
    outlet_id       VARCHAR(48) NOT NULL,
    station_id      VARCHAR(48) NOT NULL,
    business_date   DATE        NOT NULL,
    payload_sha256  CHAR(64)    NOT NULL,
    synced_unix     BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (temp_offline_id),
    KEY idx_osm_server (server_order_id),
    KEY idx_osm_outlet (outlet_id, business_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS offline_sync_conflicts (
    id              VARCHAR(64) NOT NULL,
    outlet_id       VARCHAR(48) NOT NULL,
    station_id      VARCHAR(48) NOT NULL,
    temp_offline_id VARCHAR(64) NOT NULL,
    reason          VARCHAR(80) NOT NULL,
    payload_sha256  CHAR(64)    NOT NULL,
    resolved        TINYINT(1)  NOT NULL DEFAULT 0,
    created_unix    BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_osc_open (outlet_id, resolved, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
