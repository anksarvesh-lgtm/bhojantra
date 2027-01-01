-- BHOJANTRA Phase 2 Migration: Full tool parity + encrypted Face Vault + KDS URLs
-- InnoDB / utf8mb4 / exact BIGINT integer paise & milli quantities (zero FLOAT currency).

CREATE TABLE IF NOT EXISTS kds_access_urls (
    token_hash CHAR(64) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    created_by CHAR(36) NOT NULL,
    revoked TINYINT(1) NOT NULL DEFAULT 0,
    created_unix BIGINT UNSIGNED NOT NULL,
    CONSTRAINT fk_kds_url_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS face_templates (
    emp_code VARCHAR(32) PRIMARY KEY,
    version TINYINT UNSIGNED NOT NULL DEFAULT 1,
    key_id VARCHAR(32) NOT NULL,
    nonce_hex CHAR(32) NOT NULL,
    ciphertext_hex TEXT NOT NULL,
    mac_hex CHAR(64) NOT NULL,
    template_sha256 CHAR(64) NOT NULL,
    device_id VARCHAR(80) NOT NULL,
    revision BIGINT UNSIGNED NOT NULL DEFAULT 1,
    enrolled_unix BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS menu_categories (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    name VARCHAR(100) NOT NULL,
    sort_order INT NOT NULL DEFAULT 0,
    active TINYINT(1) NOT NULL DEFAULT 1,
    CONSTRAINT fk_cat_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS menu_items (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    category_id CHAR(36) NOT NULL,
    sku VARCHAR(32) NOT NULL,
    name VARCHAR(140) NOT NULL,
    hsn_sac VARCHAR(16) NOT NULL DEFAULT '996331',
    price_paise BIGINT NOT NULL,
    cost_paise BIGINT NOT NULL DEFAULT 0,
    tax_bps SMALLINT NOT NULL DEFAULT 500,
    station VARCHAR(32) NOT NULL DEFAULT 'hot',
    available TINYINT(1) NOT NULL DEFAULT 1,
    INDEX idx_menu_outlet (outlet_id, available),
    CONSTRAINT fk_item_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS modifiers (
    id CHAR(36) PRIMARY KEY,
    name VARCHAR(100) NOT NULL,
    price_paise BIGINT NOT NULL DEFAULT 0,
    active TINYINT(1) NOT NULL DEFAULT 1
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS tax_rules (
    id CHAR(36) PRIMARY KEY,
    title VARCHAR(100) NOT NULL,
    rate_bps SMALLINT NOT NULL,
    inclusive TINYINT(1) NOT NULL DEFAULT 0,
    is_inter_state_igst TINYINT(1) NOT NULL DEFAULT 0
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS coupons (
    code VARCHAR(32) PRIMARY KEY,
    pct_bps SMALLINT NOT NULL DEFAULT 0,
    max_discount_paise BIGINT NOT NULL DEFAULT 0,
    min_order_paise BIGINT NOT NULL DEFAULT 0,
    active TINYINT(1) NOT NULL DEFAULT 1
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS pickup_points (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    name VARCHAR(120) NOT NULL,
    address VARCHAR(255) NOT NULL DEFAULT '',
    phone VARCHAR(24) NOT NULL DEFAULT '',
    active TINYINT(1) NOT NULL DEFAULT 1,
    CONSTRAINT fk_pp_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS stock_lots (
    lot_id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    sku VARCHAR(40) NOT NULL,
    batch_no VARCHAR(60) NOT NULL,
    expiry_date DATE NOT NULL,
    qty_milli BIGINT NOT NULL,
    unit_cost_paise BIGINT NOT NULL,
    inspection ENUM('pending','passed','hold','rejected') NOT NULL DEFAULT 'pending',
    INDEX idx_lot_fifo (outlet_id, sku, inspection, expiry_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS stock_movements (
    id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    ingredient_id CHAR(36) NOT NULL,
    kind VARCHAR(24) NOT NULL,
    qty_delta_milli BIGINT NOT NULL,
    reason VARCHAR(255) NOT NULL DEFAULT '',
    actor_id CHAR(36) NOT NULL,
    created_unix BIGINT UNSIGNED NOT NULL,
    INDEX idx_sm_outlet (outlet_id, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS fixed_assets (
    asset_id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    name VARCHAR(120) NOT NULL,
    purchase_cost_paise BIGINT NOT NULL,
    salvage_value_paise BIGINT NOT NULL DEFAULT 0,
    useful_life_months INT UNSIGNED NOT NULL,
    accumulated_dep_paise BIGINT NOT NULL DEFAULT 0,
    next_maintenance_date DATE NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS utility_readings (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    business_date DATE NOT NULL,
    elec_cost_paise BIGINT NOT NULL DEFAULT 0,
    gas_cost_paise BIGINT NOT NULL DEFAULT 0,
    water_cost_paise BIGINT NOT NULL DEFAULT 0,
    total_cost_paise BIGINT NOT NULL DEFAULT 0,
    UNIQUE KEY uq_util (outlet_id, business_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS journal_entries (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    month_key CHAR(7) NOT NULL,
    entry_date DATE NOT NULL,
    reference VARCHAR(80) NOT NULL,
    memo VARCHAR(255) NOT NULL DEFAULT '',
    lines_json JSON NOT NULL,
    actor_id CHAR(36) NOT NULL,
    created_unix BIGINT UNSIGNED NOT NULL,
    INDEX idx_je_outlet_month (outlet_id, month_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS warnings (
    id CHAR(36) PRIMARY KEY,
    employee_id CHAR(36) NOT NULL,
    outlet_id CHAR(36) NOT NULL,
    severity VARCHAR(24) NOT NULL,
    message VARCHAR(255) NOT NULL,
    issued_by CHAR(36) NOT NULL,
    issued_unix BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS grievances (
    id CHAR(36) PRIMARY KEY,
    employee_id CHAR(36) NOT NULL,
    outlet_id CHAR(36) NOT NULL,
    subject VARCHAR(160) NOT NULL,
    status ENUM('open','investigating','resolved') NOT NULL DEFAULT 'open',
    resolution_note VARCHAR(255) NOT NULL DEFAULT ''
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS approvals (
    id CHAR(36) PRIMARY KEY,
    kind VARCHAR(32) NOT NULL,
    reference VARCHAR(80) NOT NULL,
    outlet_id CHAR(36) NOT NULL,
    requester_user_id CHAR(36) NOT NULL,
    summary VARCHAR(255) NOT NULL,
    status ENUM('pending','approved','rejected') NOT NULL DEFAULT 'pending',
    decided_by CHAR(36) NULL,
    created_unix BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS ops_tasks (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    title VARCHAR(160) NOT NULL,
    due_hhmm CHAR(5) NOT NULL DEFAULT '18:00',
    assigned_role VARCHAR(32) NOT NULL DEFAULT 'Manager',
    completed TINYINT(1) NOT NULL DEFAULT 0
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS aggregator_envelopes (
    id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
    provider VARCHAR(32) NOT NULL,
    external_event_id VARCHAR(120) NULL,
    raw_body MEDIUMTEXT NOT NULL,
    signature_valid TINYINT(1) NOT NULL,
    status ENUM('processed','deduplicated','dead_letter','signature_rejected') NOT NULL,
    attempts TINYINT UNSIGNED NOT NULL DEFAULT 1,
    last_error VARCHAR(255) NULL,
    received_unix BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS bar_bottles (
    sku VARCHAR(40) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    name VARCHAR(120) NOT NULL,
    bottle_ml INT NOT NULL,
    stock_ml BIGINT NOT NULL DEFAULT 0,
    default_pour_ml INT NOT NULL DEFAULT 30,
    reorder_ml BIGINT NOT NULL DEFAULT 1000
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS delivery_trips (
    trip_id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    rider_id CHAR(36) NOT NULL,
    stops_json JSON NOT NULL,
    created_unix BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
