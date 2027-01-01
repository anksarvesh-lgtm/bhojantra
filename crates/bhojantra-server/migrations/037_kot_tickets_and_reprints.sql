-- =============================================================================
-- BHOJANTRA Migration 037: KOT Print Policies, Tickets, Slips & Reprint Log
-- =============================================================================

CREATE TABLE IF NOT EXISTS kot_print_policies (
    outlet_id              VARCHAR(48) NOT NULL,
    enable_reprint         TINYINT(1)  NOT NULL DEFAULT 1,
    require_reprint_reason TINYINT(1)  NOT NULL DEFAULT 1,
    split_by_station       TINYINT(1)  NOT NULL DEFAULT 1,
    show_order_type        TINYINT(1)  NOT NULL DEFAULT 1,
    updated_unix           BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS kot_tickets (
    kot_id               VARCHAR(64)  NOT NULL,
    outlet_id            VARCHAR(48)  NOT NULL,
    order_id             VARCHAR(64)  NULL,
    table_label          VARCHAR(48)  NOT NULL DEFAULT 'Counter',
    order_type           VARCHAR(24)  NOT NULL DEFAULT 'dine_in',
    ticket_type          VARCHAR(24)  NOT NULL DEFAULT 'NEW',
    stamp                VARCHAR(16)  NOT NULL DEFAULT 'ORIGINAL',
    print_count          INT UNSIGNED NOT NULL DEFAULT 1,
    reprint_count        INT UNSIGNED NOT NULL DEFAULT 0,
    reprint_banner       VARCHAR(64)  NULL,
    lines_json           JSON         NOT NULL,
    diffs_json           JSON         NOT NULL,
    waiter_slip          MEDIUMTEXT   NOT NULL,
    station_tickets_json JSON         NOT NULL,
    created_by           VARCHAR(64)  NOT NULL,
    created_unix         BIGINT UNSIGNED NOT NULL,
    updated_unix         BIGINT UNSIGNED NOT NULL,
    last_reprint_reason  VARCHAR(200) NULL,
    last_reprint_by      VARCHAR(64)  NULL,
    last_reprint_unix    BIGINT UNSIGNED NULL,
    cancel_verified      TINYINT(1)   NOT NULL DEFAULT 0,
    cancel_verified_by   VARCHAR(64)  NULL,
    cancel_verified_unix BIGINT UNSIGNED NULL,
    PRIMARY KEY (kot_id),
    KEY idx_kt_outlet_type (outlet_id, ticket_type, cancel_verified)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS kot_reprint_log (
    id        BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    kot_id    VARCHAR(64)  NOT NULL,
    outlet_id VARCHAR(48)  NOT NULL,
    copy_no   INT UNSIGNED NOT NULL,
    reason    VARCHAR(200) NOT NULL,
    actor     VARCHAR(64)  NOT NULL,
    ts_unix   BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_krl_kot (kot_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
