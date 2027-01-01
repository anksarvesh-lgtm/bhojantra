-- =============================================================================
-- BHOJANTRA Migration 016: Dining Tables, Reservations, Bar Bottles (mL) & Rooms
-- =============================================================================

CREATE TABLE IF NOT EXISTS dining_tables (
    id               VARCHAR(64) NOT NULL,
    outlet_id        VARCHAR(48) NOT NULL,
    label            VARCHAR(48) NOT NULL,
    zone             VARCHAR(48) NOT NULL DEFAULT 'Main',
    capacity         TINYINT UNSIGNED NOT NULL DEFAULT 4,
    occupied         TINYINT(1)  NOT NULL DEFAULT 0,
    seating_pin_hash CHAR(64)    NULL,
    pin_expires_unix BIGINT UNSIGNED NULL,
    active_order_id  VARCHAR(64) NULL,
    PRIMARY KEY (id),
    KEY idx_tables_outlet (outlet_id, occupied)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS table_reservations (
    id               VARCHAR(64)  NOT NULL,
    table_id         VARCHAR(64)  NOT NULL,
    guest_name       VARCHAR(120) NOT NULL,
    party_size       TINYINT UNSIGNED NOT NULL DEFAULT 2,
    start_unix       BIGINT UNSIGNED NOT NULL,
    turnover_minutes SMALLINT UNSIGNED NOT NULL DEFAULT 60,
    grace_minutes    SMALLINT UNSIGNED NOT NULL DEFAULT 15,
    status           ENUM('Confirmed','Seated','NoShow','Cancelled','Completed') NOT NULL DEFAULT 'Confirmed',
    PRIMARY KEY (id),
    KEY idx_res_table_time (table_id, start_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS bar_bottles (
    sku             VARCHAR(48) NOT NULL,
    name            VARCHAR(80) NOT NULL,
    bottle_ml       INT         NOT NULL,
    stock_ml        INT         NOT NULL DEFAULT 0,
    default_pour_ml INT         NOT NULL DEFAULT 30,
    reorder_ml      INT         NOT NULL DEFAULT 750,
    PRIMARY KEY (sku),
    CONSTRAINT chk_bar_ml_nonneg CHECK (bottle_ml > 0 AND stock_ml >= 0)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS room_bookings (
    id             VARCHAR(64)  NOT NULL,
    room_id        VARCHAR(64)  NOT NULL,
    outlet_id      VARCHAR(48)  NOT NULL,
    guest_name     VARCHAR(120) NOT NULL,
    check_in_unix  BIGINT UNSIGNED NOT NULL,
    check_out_unix BIGINT UNSIGNED NOT NULL,
    nights         INT UNSIGNED NOT NULL,
    total_paise    BIGINT       NOT NULL,
    status         ENUM('confirmed','checked_in','checked_out','cancelled') NOT NULL DEFAULT 'confirmed',
    created_unix   BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_rb_room_dates (room_id, check_in_unix, check_out_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
