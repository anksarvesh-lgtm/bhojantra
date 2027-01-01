-- =============================================================================
-- BHOJANTRA Migration 020: Printer Profiles & Print Jobs Queue
-- =============================================================================

CREATE TABLE IF NOT EXISTS printer_profiles (
    id          VARCHAR(64) NOT NULL,
    outlet_id   VARCHAR(48) NOT NULL,
    name        VARCHAR(80) NOT NULL,
    transport   ENUM('lan','serial','usb','os_spooler') NOT NULL,
    target      VARCHAR(160) NOT NULL,
    station     VARCHAR(32) NOT NULL DEFAULT 'receipt',
    paper_chars TINYINT UNSIGNED NOT NULL DEFAULT 42,
    active      TINYINT(1)  NOT NULL DEFAULT 1,
    PRIMARY KEY (id),
    KEY idx_printers_outlet (outlet_id, station)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS print_jobs (
    id           VARCHAR(64) NOT NULL,
    outlet_id    VARCHAR(48) NOT NULL,
    printer_id   VARCHAR(64) NULL,
    kind         ENUM('kot','receipt','pdf') NOT NULL,
    reference    VARCHAR(80) NOT NULL,
    byte_len     INT UNSIGNED NOT NULL,
    duplicate    TINYINT(1)  NOT NULL DEFAULT 0,
    status       ENUM('queued','printed','failed') NOT NULL DEFAULT 'queued',
    attempts     INT UNSIGNED NOT NULL DEFAULT 1,
    created_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_pjobs_outlet_status (outlet_id, status, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
