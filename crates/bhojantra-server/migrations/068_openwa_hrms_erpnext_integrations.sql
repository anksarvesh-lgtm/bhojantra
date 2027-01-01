-- =============================================================================
-- BHOJANTRA Migration 068: OpenWA, HRMS & ERPNext REST Integration Tables
-- Isolated loopback adapter configs, idempotency registry & sync audit log
-- =============================================================================

CREATE TABLE IF NOT EXISTS integration_configs (
    service_key       ENUM('openwa','hrms','erpnext') NOT NULL,
    enabled           TINYINT(1)   NOT NULL DEFAULT 0,
    base_url          VARCHAR(255) NOT NULL,
    company_or_sess   VARCHAR(80)  NOT NULL DEFAULT '',
    cost_center       VARCHAR(80)  NOT NULL DEFAULT '',
    api_key_env       VARCHAR(64)  NOT NULL,
    api_secret_env    VARCHAR(64)  NOT NULL DEFAULT '',
    last_sync_unix    BIGINT UNSIGNED NULL,
    PRIMARY KEY (service_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS integration_idempotency_keys (
    idempotency_key   VARCHAR(191) NOT NULL,
    remote_name       VARCHAR(191) NOT NULL,
    updated_unix      BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (idempotency_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS integration_sync_logs (
    id                VARCHAR(64)  NOT NULL,
    system_name       ENUM('openwa','hrms','erpnext') NOT NULL,
    direction         ENUM('push','pull','notify','dry_run') NOT NULL,
    doctype           VARCHAR(64)  NOT NULL,
    local_id          VARCHAR(64)  NOT NULL,
    remote_name       VARCHAR(191) NULL,
    status            ENUM('synced','skipped','failed','preview') NOT NULL,
    idempotency_key   VARCHAR(191) NOT NULL,
    error_text        TEXT         NULL,
    ts_unix           BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    INDEX idx_int_sync_sys_ts (system_name, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
