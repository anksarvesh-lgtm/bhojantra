-- =============================================================================
-- BHOJANTRA Migration 023: Branch Tax Regimes & Conditional Tax Assignments
-- =============================================================================

CREATE TABLE IF NOT EXISTS branch_tax_settings (
    outlet_id          VARCHAR(48) NOT NULL,
    regime             ENUM('INDIA_GST','US_SALES_TAX','EU_VAT','ES_IVA','CUSTOM') NOT NULL DEFAULT 'INDIA_GST',
    tax_mode           ENUM('INCLUSIVE','EXCLUSIVE') NOT NULL DEFAULT 'EXCLUSIVE',
    tax_label_override VARCHAR(30) NULL,
    tax_id             VARCHAR(50) NOT NULL DEFAULT '',
    home_state         VARCHAR(48) NOT NULL DEFAULT '',
    default_tax_id     VARCHAR(64) NULL,
    updated_unix       BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (outlet_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS tax_assignment_rules (
    id             VARCHAR(64) NOT NULL,
    tax_type       ENUM('Sales','Purchase') NOT NULL DEFAULT 'Sales',
    tax_id         VARCHAR(64) NOT NULL,
    outlet_id      VARCHAR(48) NOT NULL DEFAULT '',
    billing_state  VARCHAR(48) NOT NULL DEFAULT '',
    shipping_state VARCHAR(48) NOT NULL DEFAULT '',
    customer_group VARCHAR(48) NOT NULL DEFAULT '',
    supplier_group VARCHAR(48) NOT NULL DEFAULT '',
    tax_category   VARCHAR(48) NOT NULL DEFAULT '',
    valid_from     DATE        NULL,
    valid_to       DATE        NULL,
    priority       INT         NOT NULL DEFAULT 1,
    active         TINYINT(1)  NOT NULL DEFAULT 1,
    created_unix   BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    KEY idx_tar_lookup (tax_type, active, outlet_id, priority),
    KEY idx_tar_tax (tax_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
