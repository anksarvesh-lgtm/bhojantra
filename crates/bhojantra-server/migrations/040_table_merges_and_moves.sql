-- =============================================================================
-- BHOJANTRA Migration 040: Table Merge Clusters & Move/Merge/Split Audit Trail
-- =============================================================================

CREATE TABLE IF NOT EXISTS table_merge_clusters (
    anchor_table_id      VARCHAR(64) NOT NULL,
    outlet_id            VARCHAR(48) NOT NULL,
    zone                 VARCHAR(48) NOT NULL DEFAULT 'Main',
    member_table_ids_json JSON       NOT NULL,
    combined_capacity    SMALLINT UNSIGNED NOT NULL,
    active_order_id      VARCHAR(64) NULL,
    merged_by            VARCHAR(64) NOT NULL,
    merged_unix          BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (anchor_table_id),
    KEY idx_tmc_outlet (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS table_move_events (
    id            BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    kind          VARCHAR(24) NOT NULL,
    outlet_id     VARCHAR(48) NOT NULL,
    from_table_id VARCHAR(64) NOT NULL,
    to_table_id   VARCHAR(240) NOT NULL,
    order_id      VARCHAR(64) NULL,
    detail        VARCHAR(200) NOT NULL DEFAULT '',
    actor         VARCHAR(64) NOT NULL,
    ts_unix       BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_tme_outlet_ts (outlet_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
