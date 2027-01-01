-- =============================================================================
-- BHOJANTRA Migration 062: QR Rate-Limit Config & Generation Telemetry
-- Features #68 (Printers), #69 (PDF Hindi/₹ Invoices), #70 (QR Rate Limits)
-- =============================================================================

CREATE TABLE IF NOT EXISTS qr_rate_limit_config (
    id                  TINYINT UNSIGNED NOT NULL DEFAULT 1,
    qr_limit_per_window INT UNSIGNED     NOT NULL DEFAULT 60,
    qr_window_secs      BIGINT UNSIGNED  NOT NULL DEFAULT 60,
    qr_total_generated  BIGINT UNSIGNED  NOT NULL DEFAULT 0,
    qr_total_blocked    BIGINT UNSIGNED  NOT NULL DEFAULT 0,
    PRIMARY KEY (id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
