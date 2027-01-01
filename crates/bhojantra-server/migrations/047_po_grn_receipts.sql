-- =============================================================================
-- BHOJANTRA Migration 047: Purchase Order Metadata & Goods Received Notes (GRN)
-- =============================================================================

CREATE TABLE IF NOT EXISTS po_metadata (
    po_id         VARCHAR(64) NOT NULL,
    notes         VARCHAR(200) NOT NULL DEFAULT '',
    approved_by   VARCHAR(64) NULL,
    approved_unix BIGINT UNSIGNED NULL,
    cancel_reason VARCHAR(160) NULL,
    PRIMARY KEY (po_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS grn_receipts (
    id                   VARCHAR(64) NOT NULL,
    po_id                VARCHAR(64) NOT NULL,
    outlet_id            VARCHAR(48) NOT NULL,
    supplier_id          VARCHAR(64) NOT NULL,
    supplier_invoice_no  VARCHAR(64) NOT NULL DEFAULT '',
    received_total_paise BIGINT      NOT NULL DEFAULT 0,
    lines_json           JSON        NOT NULL,
    actor                VARCHAR(64) NOT NULL,
    ts_unix              BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_grn_po (po_id),
    KEY idx_grn_outlet_ts (outlet_id, ts_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
