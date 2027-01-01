-- =============================================================================
-- BHOJANTRA Migration 052: Utility Tariff Profiles, Continuity & Journal Links
-- Feature #46 (Electricity, Gas & Water Meter Readings)
-- =============================================================================

CREATE TABLE IF NOT EXISTS utility_tariff_profiles (
    outlet_id                 VARCHAR(48) NOT NULL,
    elec_tariff_paise_per_kwh BIGINT      NOT NULL DEFAULT 0,
    gas_tariff_paise_per_kg   BIGINT      NOT NULL DEFAULT 0,
    water_tariff_paise_per_kl BIGINT      NOT NULL DEFAULT 0,
    spike_pct_bps             INT         NOT NULL DEFAULT 15000,
    updated_by                VARCHAR(64) NOT NULL,
    updated_unix              BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS utility_reading_meta (
    id                  VARCHAR(96)  NOT NULL,
    outlet_id           VARCHAR(48)  NOT NULL,
    business_date       DATE         NOT NULL,
    notes               VARCHAR(240) NOT NULL DEFAULT '',
    meter_reset         TINYINT(1)   NOT NULL DEFAULT 0,
    continuity_warnings JSON         NOT NULL,
    spike_alert         TINYINT(1)   NOT NULL DEFAULT 0,
    journal_posted      TINYINT(1)   NOT NULL DEFAULT 0,
    journal_id          VARCHAR(64)  NULL,
    recorded_by         VARCHAR(64)  NOT NULL,
    ts_unix             BIGINT UNSIGNED NOT NULL,
    updated_unix        BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    UNIQUE KEY uq_util_meta_outlet_date (outlet_id, business_date),
    KEY idx_util_meta_spike (outlet_id, spike_alert)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
