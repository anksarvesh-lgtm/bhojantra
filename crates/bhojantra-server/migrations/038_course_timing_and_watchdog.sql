-- =============================================================================
-- BHOJANTRA Migration 038: Course Timing, Pacing Config & Delay Watchdog Alerts
-- =============================================================================

CREATE TABLE IF NOT EXISTS kds_course_pacing_configs (
    outlet_id              VARCHAR(48) NOT NULL,
    warning_secs           INT UNSIGNED NOT NULL DEFAULT 600,
    overdue_secs           INT UNSIGNED NOT NULL DEFAULT 1200,
    watchdog_interval_secs INT UNSIGNED NOT NULL DEFAULT 60,
    course_gaps_json       JSON NOT NULL,
    updated_unix           BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS kds_course_timings (
    order_id        VARCHAR(64) NOT NULL,
    course          VARCHAR(24) NOT NULL,
    outlet_id       VARCHAR(48) NOT NULL,
    state           VARCHAR(16) NOT NULL,
    held_at_unix    BIGINT UNSIGNED NULL,
    fire_after_unix BIGINT UNSIGNED NULL,
    fired_at_unix   BIGINT UNSIGNED NULL,
    ready_at_unix   BIGINT UNSIGNED NULL,
    served_at_unix  BIGINT UNSIGNED NULL,
    updated_by      VARCHAR(64) NOT NULL,
    updated_unix    BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (order_id, course),
    KEY idx_kct_outlet_state (outlet_id, state, fire_after_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS kds_watchdog_alerts (
    id           VARCHAR(64) NOT NULL,
    outlet_id    VARCHAR(48) NOT NULL,
    kind         VARCHAR(32) NOT NULL,
    target_id    VARCHAR(128) NOT NULL,
    elapsed_secs BIGINT UNSIGNED NOT NULL,
    acknowledged TINYINT(1) NOT NULL DEFAULT 0,
    ack_by       VARCHAR(64) NULL,
    created_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_kwa_open (outlet_id, acknowledged, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
