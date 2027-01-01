-- =============================================================================
-- BHOJANTRA Migration 021: Desktop Messaging Gateway, Conversations & Outbox DLQ
-- (Desktop targets only: Windows & macOS; Android excluded by design.)
-- =============================================================================

CREATE TABLE IF NOT EXISTS messaging_gateway_config (
    id                      TINYINT UNSIGNED NOT NULL DEFAULT 1,
    sidecar_url             VARCHAR(160) NULL,
    enforce_allowlist       TINYINT(1)   NOT NULL DEFAULT 0,
    allowlist_json          JSON         NULL,
    quiet_hours_enabled     TINYINT(1)   NOT NULL DEFAULT 1,
    quiet_hours_start_ist   TINYINT UNSIGNED NOT NULL DEFAULT 23,
    quiet_hours_end_ist     TINYINT UNSIGNED NOT NULL DEFAULT 7,
    nightly_pnl_recipient   VARCHAR(64)  NULL,
    last_nightly_pnl_date   DATE         NULL,
    last_nightly_pnl_unix   BIGINT UNSIGNED NULL,
    PRIMARY KEY (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS messaging_processed_events (
    idempotency_key VARCHAR(128) NOT NULL,
    processed_unix  BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (idempotency_key),
    KEY idx_mpe_ts (processed_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS messaging_conversations (
    sender            VARCHAR(64)  NOT NULL,
    mode              ENUM('bot','human') NOT NULL DEFAULT 'bot',
    assigned_to       VARCHAR(64)  NULL,
    handoff_ticket_id BIGINT UNSIGNED NULL,
    last_message      VARCHAR(280) NOT NULL DEFAULT '',
    messages_json     JSON         NULL,
    updated_unix      BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (sender),
    KEY idx_mc_mode_updated (mode, updated_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS messaging_outbox (
    id                  VARCHAR(64)  NOT NULL,
    idempotency_key     VARCHAR(160) NOT NULL,
    kind                ENUM('text','reply','pdf_bill','nightly_pnl') NOT NULL,
    outlet_id           VARCHAR(48)  NOT NULL DEFAULT '*',
    recipient           VARCHAR(64)  NOT NULL,
    reference           VARCHAR(80)  NOT NULL,
    payload_text        TEXT         NOT NULL,
    order_id            VARCHAR(64)  NULL,
    duplicate_stamp     TINYINT(1)   NOT NULL DEFAULT 0,
    status              ENUM('queued','sent','failed','dead_letter') NOT NULL DEFAULT 'queued',
    attempts            INT UNSIGNED NOT NULL DEFAULT 1,
    max_attempts        INT UNSIGNED NOT NULL DEFAULT 5,
    next_retry_unix     BIGINT UNSIGNED NOT NULL,
    last_attempt_unix   BIGINT UNSIGNED NULL,
    alert_triggered     TINYINT(1)   NOT NULL DEFAULT 0,
    last_error          VARCHAR(255) NULL,
    provider_message_id VARCHAR(96)  NULL,
    payload_sha256      CHAR(64)     NOT NULL,
    created_unix        BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_mo_status_retry (status, next_retry_unix),
    KEY idx_mo_idem (idempotency_key),
    KEY idx_mo_alert (alert_triggered, status)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
