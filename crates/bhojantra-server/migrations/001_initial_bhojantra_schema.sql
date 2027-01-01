-- BHOJANTRA clean-room initial MariaDB / MySQL schema (InnoDB, utf8mb4)
-- Primary keys: RFC 9562 time-sortable UUIDv7 CHAR(36) where externally referenced.
-- Monetary amounts: exact signed BIGINT integer paise (no FLOAT/DOUBLE currency columns).
-- Concurrency: optimistic CAS `version BIGINT UNSIGNED` on mutable order/ledger rows.

CREATE TABLE IF NOT EXISTS outlets (
    id CHAR(36) PRIMARY KEY,
    code VARCHAR(16) NOT NULL UNIQUE,
    name VARCHAR(120) NOT NULL,
    city VARCHAR(80) NOT NULL DEFAULT '',
    address TEXT NOT NULL,
    phone VARCHAR(24) NOT NULL DEFAULT '',
    gstin VARCHAR(20) NOT NULL DEFAULT '',
    fssai VARCHAR(20) NOT NULL DEFAULT '',
    open_hhmm CHAR(5) NOT NULL DEFAULT '09:00',
    close_hhmm CHAR(5) NOT NULL DEFAULT '23:00',
    day_cutoff_minutes SMALLINT UNSIGNED NOT NULL DEFAULT 180,
    lat DOUBLE NOT NULL DEFAULT 0,
    lng DOUBLE NOT NULL DEFAULT 0,
    geofence_mode ENUM('circle', 'polygon') NOT NULL DEFAULT 'circle',
    geofence_radius_m DOUBLE NOT NULL DEFAULT 150,
    geofence_polygon_json JSON NULL,
    qr_secret_enc VARCHAR(255) NOT NULL DEFAULT '',
    is_franchise TINYINT(1) NOT NULL DEFAULT 0,
    royalty_bps SMALLINT UNSIGNED NOT NULL DEFAULT 0,
    active TINYINT(1) NOT NULL DEFAULT 1,
    created_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    updated_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS outlet_capabilities (
    outlet_id CHAR(36) PRIMARY KEY,
    service_mode VARCHAR(32) NOT NULL DEFAULT 'hotel_full_suite',
    dine_in_enabled TINYINT(1) NOT NULL DEFAULT 1,
    takeaway_enabled TINYINT(1) NOT NULL DEFAULT 1,
    pickup_points_enabled TINYINT(1) NOT NULL DEFAULT 1,
    delivery_enabled TINYINT(1) NOT NULL DEFAULT 1,
    room_service_enabled TINYINT(1) NOT NULL DEFAULT 1,
    online_payments_enabled TINYINT(1) NOT NULL DEFAULT 0,
    capabilities_json JSON NOT NULL,
    updated_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3),
    CONSTRAINT fk_caps_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS users (
    id CHAR(36) PRIMARY KEY,
    login_id VARCHAR(64) NOT NULL UNIQUE,
    email VARCHAR(160) NULL UNIQUE,
    emp_code VARCHAR(32) NULL UNIQUE,
    full_name VARCHAR(120) NOT NULL,
    phone VARCHAR(20) NULL,
    role ENUM('founder','owner','admin','accountant','auditor','manager','biller','order_taker','chef','employee') NOT NULL,
    assigned_outlets_json JSON NOT NULL,
    password_salt VARCHAR(64) NOT NULL,
    password_hash CHAR(64) NOT NULL,
    pin_hash CHAR(64) NULL,
    totp_secret_enc VARCHAR(255) NULL,
    recovery_hashes_json JSON NULL,
    disabled TINYINT(1) NOT NULL DEFAULT 0,
    must_change_password TINYINT(1) NOT NULL DEFAULT 0,
    failed_attempts TINYINT UNSIGNED NOT NULL DEFAULT 0,
    locked_until BIGINT UNSIGNED NOT NULL DEFAULT 0,
    created_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS sessions (
    token_hash CHAR(64) PRIMARY KEY,
    user_id CHAR(36) NOT NULL,
    portal VARCHAR(32) NOT NULL,
    mfa_day_verified TINYINT(1) NOT NULL DEFAULT 0,
    created_unix BIGINT UNSIGNED NOT NULL,
    expires_unix BIGINT UNSIGNED NOT NULL,
    revoked TINYINT(1) NOT NULL DEFAULT 0,
    user_agent VARCHAR(255) NULL,
    ip_addr VARCHAR(64) NULL,
    INDEX idx_sessions_user (user_id, revoked),
    CONSTRAINT fk_sessions_user FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS trusted_devices (
    id CHAR(36) PRIMARY KEY,
    user_id CHAR(36) NOT NULL,
    device_label VARCHAR(120) NOT NULL,
    device_fingerprint_hash CHAR(64) NOT NULL,
    last_seen_unix BIGINT UNSIGNED NOT NULL,
    revoked TINYINT(1) NOT NULL DEFAULT 0,
    CONSTRAINT fk_devices_user FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS invoice_sequences (
    outlet_id CHAR(36) NOT NULL,
    fy_code CHAR(4) NOT NULL,
    last_serial BIGINT UNSIGNED NOT NULL DEFAULT 0,
    updated_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3),
    PRIMARY KEY (outlet_id, fy_code),
    CONSTRAINT fk_inv_seq_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS orders (
    id CHAR(36) PRIMARY KEY,
    temp_offline_id VARCHAR(48) NULL UNIQUE,
    outlet_id CHAR(36) NOT NULL,
    business_date DATE NOT NULL,
    invoice_no VARCHAR(40) NULL UNIQUE,
    order_type ENUM('dining','takeaway','pickup','dilivery','roomservice') NOT NULL,
    table_id CHAR(36) NULL,
    customer_phone VARCHAR(20) NULL,
    acceptance_state ENUM('pending','accepted','rejected','cancelled') NOT NULL DEFAULT 'accepted',
    kot_state ENUM('not_sent','sent','preparing','ready','served','reprint_requested') NOT NULL DEFAULT 'not_sent',
    billing_state ENUM('unpaid','bill_issued','paid','voided','partially_refunded','refunded') NOT NULL DEFAULT 'unpaid',
    confirm_started TINYINT(1) NOT NULL DEFAULT 0,
    version BIGINT UNSIGNED NOT NULL DEFAULT 1,
    gross_subtotal_paise BIGINT NOT NULL,
    discount_paise BIGINT NOT NULL DEFAULT 0,
    taxable_paise BIGINT NOT NULL,
    cgst_paise BIGINT NOT NULL DEFAULT 0,
    sgst_paise BIGINT NOT NULL DEFAULT 0,
    igst_paise BIGINT NOT NULL DEFAULT 0,
    charges_paise BIGINT NOT NULL DEFAULT 0,
    rounding_paise BIGINT NOT NULL DEFAULT 0,
    grand_total_paise BIGINT NOT NULL,
    void_reason VARCHAR(255) NULL,
    created_by CHAR(36) NOT NULL,
    created_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    INDEX idx_orders_outlet_date (outlet_id, business_date),
    INDEX idx_orders_kot (outlet_id, kot_state),
    CONSTRAINT fk_orders_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS order_items (
    id CHAR(36) PRIMARY KEY,
    order_id CHAR(36) NOT NULL,
    item_name VARCHAR(160) NOT NULL,
    station VARCHAR(32) NOT NULL DEFAULT 'hot',
    notes VARCHAR(255) NOT NULL DEFAULT '',
    unit_price_paise BIGINT NOT NULL,
    modifiers_json JSON NOT NULL,
    qty INT NOT NULL,
    discount_bps SMALLINT NOT NULL DEFAULT 0,
    discount_flat_paise BIGINT NOT NULL DEFAULT 0,
    tax_bps SMALLINT NOT NULL DEFAULT 500,
    tax_inclusive TINYINT(1) NOT NULL DEFAULT 0,
    CONSTRAINT fk_order_items_order FOREIGN KEY (order_id) REFERENCES orders(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS payments (
    id CHAR(36) PRIMARY KEY,
    order_id CHAR(36) NOT NULL,
    outlet_id CHAR(36) NOT NULL,
    method VARCHAR(32) NOT NULL,
    amount_paise BIGINT NOT NULL,
    reference VARCHAR(120) NOT NULL DEFAULT '',
    refunded_paise BIGINT NOT NULL DEFAULT 0,
    status ENUM('captured','voided','refunded') NOT NULL DEFAULT 'captured',
    created_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    INDEX idx_payments_order (order_id),
    CONSTRAINT fk_payments_order FOREIGN KEY (order_id) REFERENCES orders(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS cash_entries (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    business_date DATE NOT NULL,
    category VARCHAR(32) NOT NULL,
    direction ENUM('in','out') NOT NULL,
    amount_paise BIGINT NOT NULL,
    note VARCHAR(255) NOT NULL DEFAULT '',
    requester_id CHAR(36) NOT NULL,
    status ENUM('pending','approved','rejected') NOT NULL DEFAULT 'pending',
    approved_by CHAR(36) NULL,
    created_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    INDEX idx_cash_outlet_date (outlet_id, business_date),
    CONSTRAINT fk_cash_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS tables (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    label VARCHAR(32) NOT NULL,
    zone VARCHAR(40) NOT NULL DEFAULT 'Main',
    capacity TINYINT UNSIGNED NOT NULL DEFAULT 4,
    seating_pin_hash CHAR(64) NULL,
    pin_expires_unix BIGINT UNSIGNED NULL,
    occupied TINYINT(1) NOT NULL DEFAULT 0,
    CONSTRAINT fk_tables_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS guest_rooms (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    name VARCHAR(80) NOT NULL,
    room_type VARCHAR(60) NOT NULL,
    capacity TINYINT UNSIGNED NOT NULL DEFAULT 2,
    rate_per_slot_paise BIGINT NOT NULL,
    slots_json JSON NOT NULL,
    active TINYINT(1) NOT NULL DEFAULT 1,
    CONSTRAINT fk_rooms_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS reservations (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    room_id CHAR(36) NULL,
    guest_name VARCHAR(120) NOT NULL,
    guest_phone VARCHAR(20) NOT NULL,
    source_name VARCHAR(60) NOT NULL DEFAULT 'Direct',
    status VARCHAR(32) NOT NULL DEFAULT 'Confirmed',
    check_in_date DATE NOT NULL,
    check_out_date DATE NOT NULL,
    quoted_paise BIGINT NOT NULL DEFAULT 0,
    CONSTRAINT fk_res_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS ingredients (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    name VARCHAR(120) NOT NULL,
    unit VARCHAR(24) NOT NULL,
    stock_qty DECIMAL(14,3) NOT NULL DEFAULT 0,
    alert_qty DECIMAL(14,3) NOT NULL DEFAULT 0,
    unit_cost_paise BIGINT NOT NULL DEFAULT 0,
    expiry_date DATE NULL,
    batch_no VARCHAR(60) NULL,
    CONSTRAINT fk_ing_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS suppliers (
    id CHAR(36) PRIMARY KEY,
    name VARCHAR(140) NOT NULL,
    contact VARCHAR(100) NOT NULL DEFAULT '',
    phone VARCHAR(24) NOT NULL DEFAULT '',
    email VARCHAR(160) NOT NULL DEFAULT '',
    gstin VARCHAR(20) NOT NULL DEFAULT '',
    payment_terms VARCHAR(60) NOT NULL DEFAULT 'Net 15',
    payable_balance_paise BIGINT NOT NULL DEFAULT 0
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS purchase_orders (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    supplier_id CHAR(36) NOT NULL,
    status ENUM('draft','approved','received','cancelled') NOT NULL DEFAULT 'draft',
    total_paise BIGINT NOT NULL DEFAULT 0,
    items_json JSON NOT NULL,
    created_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    CONSTRAINT fk_po_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id),
    CONSTRAINT fk_po_supplier FOREIGN KEY (supplier_id) REFERENCES suppliers(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS stock_transfers (
    id CHAR(36) PRIMARY KEY,
    from_outlet_id CHAR(36) NOT NULL,
    to_outlet_id CHAR(36) NOT NULL,
    ingredient_name VARCHAR(120) NOT NULL,
    qty DECIMAL(14,3) NOT NULL,
    unit VARCHAR(24) NOT NULL,
    status ENUM('pending','dispatched','received','cancelled') NOT NULL DEFAULT 'pending',
    created_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    CONSTRAINT fk_tr_from FOREIGN KEY (from_outlet_id) REFERENCES outlets(id),
    CONSTRAINT fk_tr_to FOREIGN KEY (to_outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS ledger_entries (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    entry_date DATE NOT NULL,
    account_head VARCHAR(80) NOT NULL,
    debit_paise BIGINT NOT NULL DEFAULT 0,
    credit_paise BIGINT NOT NULL DEFAULT 0,
    reference VARCHAR(80) NOT NULL DEFAULT '',
    memo VARCHAR(255) NOT NULL DEFAULT '',
    created_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    INDEX idx_ledger_outlet_date (outlet_id, entry_date),
    CONSTRAINT fk_ledger_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS budgets (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    month_key CHAR(7) NOT NULL,
    category VARCHAR(80) NOT NULL,
    planned_paise BIGINT NOT NULL,
    actual_paise BIGINT NOT NULL DEFAULT 0,
    UNIQUE KEY uq_budget (outlet_id, month_key, category),
    CONSTRAINT fk_budget_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS party_invoices (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    kind ENUM('payable','receivable') NOT NULL,
    party_name VARCHAR(140) NOT NULL,
    invoice_ref VARCHAR(60) NOT NULL,
    amount_paise BIGINT NOT NULL,
    paid_paise BIGINT NOT NULL DEFAULT 0,
    due_date DATE NOT NULL,
    status ENUM('open','partial','paid','overdue') NOT NULL DEFAULT 'open',
    CONSTRAINT fk_party_inv_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS period_locks (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    month_key CHAR(7) NOT NULL,
    locked_by CHAR(36) NOT NULL,
    locked_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3),
    UNIQUE KEY uq_period_lock (outlet_id, month_key),
    CONSTRAINT fk_lock_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS franchise_partners (
    id CHAR(36) PRIMARY KEY,
    partner_name VARCHAR(140) NOT NULL,
    outlet_id CHAR(36) NOT NULL,
    contact_email VARCHAR(160) NOT NULL DEFAULT '',
    royalty_bps SMALLINT UNSIGNED NOT NULL DEFAULT 0,
    agreement_end DATE NULL,
    active TINYINT(1) NOT NULL DEFAULT 1,
    CONSTRAINT fk_fr_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS royalty_runs (
    id CHAR(36) PRIMARY KEY,
    partner_id CHAR(36) NOT NULL,
    month_key CHAR(7) NOT NULL,
    gross_sales_paise BIGINT NOT NULL,
    royalty_paise BIGINT NOT NULL,
    gst_paise BIGINT NOT NULL DEFAULT 0,
    status ENUM('draft','invoiced','paid') NOT NULL DEFAULT 'draft',
    CONSTRAINT fk_roy_partner FOREIGN KEY (partner_id) REFERENCES franchise_partners(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS employees (
    id CHAR(36) PRIMARY KEY,
    user_id CHAR(36) NULL,
    outlet_id CHAR(36) NOT NULL,
    emp_code VARCHAR(32) NOT NULL UNIQUE,
    full_name VARCHAR(120) NOT NULL,
    designation VARCHAR(80) NOT NULL,
    monthly_ctc_paise BIGINT NOT NULL DEFAULT 0,
    joined_date DATE NOT NULL,
    active TINYINT(1) NOT NULL DEFAULT 1,
    CONSTRAINT fk_emp_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS attendance_logs (
    id CHAR(36) PRIMARY KEY,
    employee_id CHAR(36) NOT NULL,
    outlet_id CHAR(36) NOT NULL,
    business_date DATE NOT NULL,
    punch_in_unix BIGINT UNSIGNED NOT NULL,
    punch_out_unix BIGINT UNSIGNED NULL,
    lat DOUBLE NOT NULL,
    lng DOUBLE NOT NULL,
    accuracy_m DOUBLE NOT NULL,
    qr_verified TINYINT(1) NOT NULL DEFAULT 1,
    INDEX idx_att_outlet_date (outlet_id, business_date),
    CONSTRAINT fk_att_emp FOREIGN KEY (employee_id) REFERENCES employees(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS leave_requests (
    id CHAR(36) PRIMARY KEY,
    employee_id CHAR(36) NOT NULL,
    outlet_id CHAR(36) NOT NULL,
    leave_type VARCHAR(32) NOT NULL,
    start_date DATE NOT NULL,
    end_date DATE NOT NULL,
    reason VARCHAR(255) NOT NULL DEFAULT '',
    status ENUM('pending','approved','rejected') NOT NULL DEFAULT 'pending',
    decided_by CHAR(36) NULL,
    CONSTRAINT fk_leave_emp FOREIGN KEY (employee_id) REFERENCES employees(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS payroll_runs (
    id CHAR(36) PRIMARY KEY,
    outlet_id CHAR(36) NOT NULL,
    month_key CHAR(7) NOT NULL,
    gross_paise BIGINT NOT NULL,
    deductions_paise BIGINT NOT NULL DEFAULT 0,
    net_paise BIGINT NOT NULL,
    status ENUM('draft','approved','disbursed') NOT NULL DEFAULT 'draft',
    UNIQUE KEY uq_payroll (outlet_id, month_key),
    CONSTRAINT fk_pay_outlet FOREIGN KEY (outlet_id) REFERENCES outlets(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS onboarding_drafts (
    id CHAR(36) PRIMARY KEY,
    user_id CHAR(36) NOT NULL,
    step_no TINYINT UNSIGNED NOT NULL DEFAULT 1,
    payload_json JSON NOT NULL,
    status ENUM('draft','submitted','approved','rejected') NOT NULL DEFAULT 'draft',
    updated_at TIMESTAMP(3) NOT NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS email_outbox (
    id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
    channel VARCHAR(24) NOT NULL,
    template VARCHAR(64) NOT NULL,
    recipient VARCHAR(160) NOT NULL,
    reference VARCHAR(80) NOT NULL,
    attempts TINYINT UNSIGNED NOT NULL DEFAULT 0,
    next_retry_unix BIGINT UNSIGNED NOT NULL,
    delivered TINYINT(1) NOT NULL DEFAULT 0,
    alert_triggered TINYINT(1) NOT NULL DEFAULT 0,
    last_error VARCHAR(255) NULL,
    INDEX idx_outbox_due (delivered, next_retry_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS audit_logs (
    id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
    actor_id VARCHAR(64) NOT NULL,
    action VARCHAR(64) NOT NULL,
    target VARCHAR(120) NOT NULL,
    outlet_id VARCHAR(40) NOT NULL,
    detail VARCHAR(255) NOT NULL DEFAULT '',
    created_unix BIGINT UNSIGNED NOT NULL,
    INDEX idx_audit_target (target),
    INDEX idx_audit_outlet_time (outlet_id, created_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS backups (
    id CHAR(36) PRIMARY KEY,
    created_at_ist VARCHAR(32) NOT NULL,
    retention_days SMALLINT UNSIGNED NOT NULL DEFAULT 30,
    payload_bytes BIGINT UNSIGNED NOT NULL,
    mac_hex CHAR(64) NOT NULL,
    storage_key VARCHAR(255) NOT NULL,
    created_unix BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
