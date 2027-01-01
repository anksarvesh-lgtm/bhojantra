-- BHOJANTRA Migration 005: Backup Jobs, User-Bound 15m Download Links & Calendar Schedule
-- Target: MariaDB 10.11+ / MySQL 8.0+ (InnoDB, utf8mb4).

CREATE TABLE IF NOT EXISTS backup_jobs (
  id VARCHAR(64) PRIMARY KEY,
  scope VARCHAR(16) NOT NULL, -- global | outlet | pre_restore
  outlet_id VARCHAR(64) NULL,
  file_name VARCHAR(200) NOT NULL UNIQUE,
  cipher VARCHAR(32) NOT NULL DEFAULT 'AES-256-GCM',
  size_bytes BIGINT UNSIGNED NOT NULL,
  sha256_hex CHAR(64) NOT NULL,
  requested_by VARCHAR(64) NOT NULL,
  requested_role VARCHAR(32) NOT NULL,
  status VARCHAR(16) NOT NULL DEFAULT 'ready', -- queued | ready | failed
  download_count INT UNSIGNED NOT NULL DEFAULT 0,
  last_downloaded_unix BIGINT UNSIGNED NULL,
  created_unix BIGINT UNSIGNED NOT NULL,
  INDEX idx_backup_jobs_scope_time (scope, created_unix DESC),
  INDEX idx_backup_jobs_outlet_time (outlet_id, created_unix DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS backup_download_tokens (
  token_sha256 CHAR(64) PRIMARY KEY,
  backup_id VARCHAR(64) NOT NULL,
  bound_user_id VARCHAR(64) NOT NULL,
  expires_at_unix BIGINT UNSIGNED NOT NULL,
  used_count INT UNSIGNED NOT NULL DEFAULT 0,
  created_unix BIGINT UNSIGNED NOT NULL,
  INDEX idx_backup_dl_exp (expires_at_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS backup_schedule_state (
  id VARCHAR(32) PRIMARY KEY DEFAULT 'singleton',
  enabled TINYINT(1) NOT NULL DEFAULT 1,
  cron_ist VARCHAR(32) NOT NULL DEFAULT '03:00 IST',
  retention_days INT UNSIGNED NOT NULL DEFAULT 30,
  keep_pre_restore INT UNSIGNED NOT NULL DEFAULT 5,
  next_scheduled_unix BIGINT UNSIGNED NULL,
  last_run_unix BIGINT UNSIGNED NULL,
  updated_by VARCHAR(64) NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
