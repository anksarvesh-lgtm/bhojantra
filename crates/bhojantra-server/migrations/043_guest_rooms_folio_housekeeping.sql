-- =============================================================================
-- BHOJANTRA Migration 043: Guest Rooms Housekeeping, GST Tariff & Folio
-- =============================================================================

CREATE TABLE IF NOT EXISTS room_housekeeping (
    room_id      VARCHAR(64) NOT NULL,
    state        VARCHAR(24) NOT NULL DEFAULT 'clean',
    updated_unix BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (room_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS room_booking_meta (
    booking_id         VARCHAR(64) NOT NULL,
    guest_phone_masked VARCHAR(24) NOT NULL DEFAULT '',
    gst_bps            INT         NOT NULL DEFAULT 1200,
    room_gst_paise     BIGINT      NOT NULL DEFAULT 0,
    paid_paise         BIGINT      NOT NULL DEFAULT 0,
    payment_method     VARCHAR(24) NULL,
    checked_in_unix    BIGINT UNSIGNED NULL,
    checked_out_unix   BIGINT UNSIGNED NULL,
    cancel_reason      VARCHAR(160) NULL,
    PRIMARY KEY (booking_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS room_folio_charges (
    id           VARCHAR(64)  NOT NULL,
    booking_id   VARCHAR(64)  NOT NULL,
    description  VARCHAR(120) NOT NULL,
    amount_paise BIGINT       NOT NULL,
    order_id     VARCHAR(64)  NULL,
    actor        VARCHAR(64)  NOT NULL,
    ts_unix      BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_rfc_booking (booking_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
