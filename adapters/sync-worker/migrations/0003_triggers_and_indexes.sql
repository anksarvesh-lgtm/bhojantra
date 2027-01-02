-- =============================================================================
-- BHOJANTRA Reusable Sync Backend — Migration 0003: Append-Only Triggers,
-- Unique Invariants & Query Performance Indexes
-- =============================================================================

-- ── 1. Append-only enforcement on `payments` ─────────────────────────────────
CREATE TRIGGER IF NOT EXISTS trg_payments_no_update
BEFORE UPDATE ON payments
BEGIN
  SELECT RAISE(ABORT, 'APPEND_ONLY: payments cannot be modified');
END;

CREATE TRIGGER IF NOT EXISTS trg_payments_no_delete
BEFORE DELETE ON payments
BEGIN
  SELECT RAISE(ABORT, 'APPEND_ONLY: payments cannot be deleted');
END;

-- ── 2. Append-only enforcement on `audit_log` ────────────────────────────────
CREATE TRIGGER IF NOT EXISTS trg_audit_log_no_update
BEFORE UPDATE ON audit_log
BEGIN
  SELECT RAISE(ABORT, 'APPEND_ONLY: audit_log cannot be modified');
END;

CREATE TRIGGER IF NOT EXISTS trg_audit_log_no_delete
BEFORE DELETE ON audit_log
BEGIN
  SELECT RAISE(ABORT, 'APPEND_ONLY: audit_log cannot be deleted');
END;

-- ── 3. Immutable history on `reserved_login_ids`, `firebase_sync_jobs`, `stock_movements`
CREATE TRIGGER IF NOT EXISTS trg_reserved_login_ids_no_update
BEFORE UPDATE ON reserved_login_ids
BEGIN
  SELECT RAISE(ABORT, 'IMMUTABLE: reserved_login_ids cannot be modified');
END;

CREATE TRIGGER IF NOT EXISTS trg_reserved_login_ids_no_delete
BEFORE DELETE ON reserved_login_ids
BEGIN
  SELECT RAISE(ABORT, 'IMMUTABLE: reserved_login_ids cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS trg_firebase_sync_jobs_no_delete
BEFORE DELETE ON firebase_sync_jobs
BEGIN
  SELECT RAISE(ABORT, 'IMMUTABLE: firebase_sync_jobs cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS trg_stock_movements_no_update
BEFORE UPDATE ON stock_movements
BEGIN
  SELECT RAISE(ABORT, 'APPEND_ONLY: stock_movements cannot be modified');
END;

CREATE TRIGGER IF NOT EXISTS trg_stock_movements_no_delete
BEFORE DELETE ON stock_movements
BEGIN
  SELECT RAISE(ABORT, 'APPEND_ONLY: stock_movements cannot be deleted');
END;

-- ── 4. Irreversible locked payroll runs & accounting periods ─────────────────
CREATE TRIGGER IF NOT EXISTS trg_payroll_runs_locked_immutable
BEFORE UPDATE ON payroll_runs
WHEN OLD.status = 'locked'
BEGIN
  SELECT RAISE(ABORT, 'LOCKED: payroll_run is immutable once locked');
END;

CREATE TRIGGER IF NOT EXISTS trg_accounting_periods_locked_immutable
BEFORE UPDATE ON accounting_periods
WHEN OLD.status = 'locked'
BEGIN
  SELECT RAISE(ABORT, 'LOCKED: accounting_period is immutable once locked');
END;

-- ── 5. Unique partial indexes (prevent collisions & double billing) ──────────
CREATE UNIQUE INDEX IF NOT EXISTS idx_orders_invoice_no_unique
  ON orders (outlet_id, invoice_no) WHERE invoice_no IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_orders_temp_offline_unique
  ON orders (outlet_id, temp_offline_id) WHERE temp_offline_id IS NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_outlet_qr_one_active
  ON outlet_qr_tokens (outlet_id) WHERE status = 'active' AND scope = 'outlet';

-- ── 6. Sync cursor, customer isolation, email cycle & lookup indexes ─────────
CREATE INDEX IF NOT EXISTS idx_sync_changelog_outlet_seq
  ON sync_changelog (outlet_id, seq);

CREATE INDEX IF NOT EXISTS idx_orders_customer_uid
  ON orders (customer_uid, updated_at DESC) WHERE customer_uid IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_orders_outlet_date
  ON orders (outlet_id, business_date, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_menu_outlet_available
  ON menu (outlet_id, available, sort_order) WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_payments_order
  ON payments (order_id, updated_at ASC);

CREATE INDEX IF NOT EXISTS idx_bills_customer_uid
  ON bills (customer_uid, issued_at DESC) WHERE customer_uid IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_email_jobs_due
  ON email_jobs (status, next_attempt_at ASC);

CREATE INDEX IF NOT EXISTS idx_email_jobs_order_cycle
  ON email_jobs (order_id, email_kind, payment_cycle);

CREATE INDEX IF NOT EXISTS idx_sessions_group
  ON sessions (session_group_id) WHERE session_group_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_security_cache_synced
  ON user_security_cache (synced_at_unix);
