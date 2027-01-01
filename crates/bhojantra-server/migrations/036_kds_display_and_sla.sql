-- =============================================================================
-- BHOJANTRA Migration 036: KDS Display SLA Config, Ticket Meta & Bump Events
-- =============================================================================

CREATE TABLE IF NOT EXISTS kds_outlet_configs (
    outlet_id                  VARCHAR(48) NOT NULL,
    warning_minutes            SMALLINT UNSIGNED NOT NULL DEFAULT 10,
    overdue_minutes            SMALLINT UNSIGNED NOT NULL DEFAULT 20,
    audio_alert                TINYINT(1) NOT NULL DEFAULT 1,
    include_unassigned_station TINYINT(1) NOT NULL DEFAULT 1,
    max_active_tickets         SMALLINT UNSIGNED NOT NULL DEFAULT 40,
    updated_unix               BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS kds_ticket_meta (
    order_id        VARCHAR(64) NOT NULL,
    priority        TINYINT(1)  NOT NULL DEFAULT 0,
    started_unix    BIGINT UNSIGNED NULL,
    ready_unix      BIGINT UNSIGNED NULL,
    served_unix     BIGINT UNSIGNED NULL,
    bumped_by       VARCHAR(64) NULL,
    recalled_count  INT UNSIGNED NOT NULL DEFAULT 0,
    rejected_reason VARCHAR(200) NULL,
    updated_unix    BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (order_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS kds_bump_events (
    id         BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    order_id   VARCHAR(64)  NOT NULL,
    outlet_id  VARCHAR(48)  NOT NULL,
    action     VARCHAR(32)  NOT NULL,
    actor      VARCHAR(64)  NOT NULL,
    stations   JSON         NOT NULL,
    prep_secs  BIGINT UNSIGNED NULL,
    ts_unix    BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_kbe_outlet_ts (outlet_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
