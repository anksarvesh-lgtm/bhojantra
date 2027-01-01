-- =============================================================================
-- BHOJANTRA Migration 029: Order Stage Timestamps & KOT Print Metadata
-- =============================================================================

CREATE TABLE IF NOT EXISTS order_stage_meta (
    order_id         VARCHAR(64) NOT NULL,
    accepted_unix    BIGINT UNSIGNED NULL,
    rejected_unix    BIGINT UNSIGNED NULL,
    reject_reason    VARCHAR(200) NULL,
    kot_number       VARCHAR(48) NULL,
    kot_sent_unix    BIGINT UNSIGNED NULL,
    kot_print_count  INT UNSIGNED NOT NULL DEFAULT 0,
    bill_issued_unix BIGINT UNSIGNED NULL,
    paid_unix        BIGINT UNSIGNED NULL,
    PRIMARY KEY (order_id),
    KEY idx_osm_kot (kot_number)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
