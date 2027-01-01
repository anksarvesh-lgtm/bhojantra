-- =============================================================================
-- BHOJANTRA Migration 055: Frozen Profit & Loss Snapshots
-- Feature #49 (Live Profit and Loss Statement)
-- =============================================================================

CREATE TABLE IF NOT EXISTS pnl_snapshots (
    id                             VARCHAR(64) NOT NULL,
    outlet_id                      VARCHAR(48) NOT NULL,
    from_date                      DATE        NOT NULL,
    to_date                        DATE        NOT NULL,
    label                          VARCHAR(80) NOT NULL DEFAULT '',
    revenue_paise                  BIGINT      NOT NULL DEFAULT 0,
    refunds_paise                  BIGINT      NOT NULL DEFAULT 0,
    net_revenue_paise              BIGINT      NOT NULL DEFAULT 0,
    cogs_paise                     BIGINT      NOT NULL DEFAULT 0,
    gross_profit_paise             BIGINT      NOT NULL DEFAULT 0,
    total_operating_expenses_paise BIGINT      NOT NULL DEFAULT 0,
    net_profit_paise               BIGINT      NOT NULL DEFAULT 0,
    net_margin_bps                 BIGINT      NOT NULL DEFAULT 0,
    created_by                     VARCHAR(64) NOT NULL,
    created_unix                   BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_pnl_snap_outlet_dates (outlet_id, from_date, to_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
