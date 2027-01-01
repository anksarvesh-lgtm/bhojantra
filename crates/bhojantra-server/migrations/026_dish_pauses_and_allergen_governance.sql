-- =============================================================================
-- BHOJANTRA Migration 026: Dish Pause History & Allergen Governance Revisions
-- =============================================================================

CREATE TABLE IF NOT EXISTS dish_pause_history (
    id             VARCHAR(64)  NOT NULL,
    item_id        VARCHAR(64)  NOT NULL,
    outlet_id      VARCHAR(48)  NOT NULL,
    action         ENUM('pause','resume','auto_resume') NOT NULL,
    reason         VARCHAR(160) NOT NULL DEFAULT '',
    actor_id       VARCHAR(64)  NOT NULL,
    resume_at_unix BIGINT UNSIGNED NULL,
    timestamp_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_dph_outlet_ts (outlet_id, timestamp_unix),
    KEY idx_dph_item (item_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS allergen_branch_settings (
    outlet_id    VARCHAR(48)  NOT NULL,
    enabled      TINYINT(1)   NOT NULL DEFAULT 1,
    catalog_json JSON         NOT NULL,
    reference    VARCHAR(120) NOT NULL DEFAULT '',
    version      VARCHAR(64)  NOT NULL,
    updated_unix BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS allergen_revisions (
    id                 VARCHAR(64) NOT NULL,
    subject_key        VARCHAR(96) NOT NULL,
    outlet_id          VARCHAR(48) NOT NULL,
    contains_json      JSON        NOT NULL,
    may_contain_json   JSON        NOT NULL,
    status             ENUM('CONTAINS','MAY_CONTAIN','FREE_FROM','UNKNOWN') NOT NULL,
    supplier_name      VARCHAR(120) NOT NULL DEFAULT '',
    note               VARCHAR(240) NOT NULL DEFAULT '',
    author_id          VARCHAR(64) NOT NULL,
    fingerprint_sha256 CHAR(64)    NOT NULL,
    created_unix       BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_ar_subject (subject_key, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS allergen_reviews (
    id            VARCHAR(64) NOT NULL,
    revision_id   VARCHAR(64) NOT NULL,
    decision      ENUM('APPROVED','REJECTED') NOT NULL,
    note          VARCHAR(200) NOT NULL DEFAULT '',
    reviewer_id   VARCHAR(64) NOT NULL,
    reviewed_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_arev_rev (revision_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
