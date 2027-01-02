-- =============================================================================
-- BHOJANTRA Reusable Sync Backend — Migration 0001: Core 11 Sync Collections
-- & Essential Auth, Sync, Sequence, QR, Geofence, Unified Sign-In, Email Tables
--
-- Conventions:
--   - Every sync collection record carries: id (UUIDv7), outlet_id, version,
--     updated_at (epoch ms UTC), deleted_at (nullable epoch ms UTC).
--   - All monetary values are stored strictly as INTEGER paise (never REAL).
--   - Append-only enforcement triggers live in 0003_triggers_and_indexes.sql.
--   - Firebase Auth is the SINGLE source of truth for roles/claims/disable;
--     `user_security_cache` is a read-only mirror (NO editable role_override).
-- =============================================================================

-- ── 1. outlets ───────────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS outlets (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL,
  code TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  address TEXT NOT NULL DEFAULT '',
  phone TEXT NOT NULL DEFAULT '',
  gstin TEXT,
  gst_enabled INTEGER NOT NULL DEFAULT 1 CHECK (gst_enabled IN (0, 1)),
  gst_rate_bps INTEGER NOT NULL DEFAULT 500 CHECK (gst_rate_bps >= 0 AND gst_rate_bps <= 2800),
  gst_inclusive INTEGER NOT NULL DEFAULT 0 CHECK (gst_inclusive IN (0, 1)),
  inter_state_igst INTEGER NOT NULL DEFAULT 0 CHECK (inter_state_igst IN (0, 1)),
  geofence_configured INTEGER NOT NULL DEFAULT 0 CHECK (geofence_configured IN (0, 1)),
  geofence_mode TEXT NOT NULL DEFAULT 'circle' CHECK (geofence_mode IN ('none', 'circle', 'polygon')),
  geo_lat REAL,
  geo_lng REAL,
  geofence_radius_m REAL NOT NULL DEFAULT 500.0 CHECK (geofence_radius_m >= 50.0 AND geofence_radius_m <= 2000.0),
  geofence_polygon_json TEXT,
  max_gps_accuracy_m REAL NOT NULL DEFAULT 150.0 CHECK (max_gps_accuracy_m >= 10.0 AND max_gps_accuracy_m <= 300.0),
  geofence_updated_by TEXT,
  geofence_updated_at INTEGER,
  attendance_radius_m REAL NOT NULL DEFAULT 100.0 CHECK (attendance_radius_m >= 25.0 AND attendance_radius_m <= 500.0),
  attendance_max_accuracy_m REAL NOT NULL DEFAULT 50.0 CHECK (attendance_max_accuracy_m >= 10.0 AND attendance_max_accuracy_m <= 150.0),
  attendance_qr_old_method_enabled INTEGER NOT NULL DEFAULT 0 CHECK (attendance_qr_old_method_enabled IN (0, 1)),
  day_cutoff_minutes INTEGER NOT NULL DEFAULT 180 CHECK (day_cutoff_minutes >= 0 AND day_cutoff_minutes <= 720),
  timezone TEXT NOT NULL DEFAULT 'Asia/Kolkata',
  is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);

-- Permanent short-code reservation so retired outlet short codes are never reused (CWC 0024).
CREATE TABLE IF NOT EXISTS outlet_short_code_registry (
  short_code TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  created_at INTEGER NOT NULL
);

-- ── 2. menu ──────────────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS menu (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  sku TEXT NOT NULL,
  name TEXT NOT NULL,
  category TEXT NOT NULL DEFAULT 'General',
  description TEXT NOT NULL DEFAULT '',
  price_paise INTEGER NOT NULL CHECK (price_paise >= 0 AND price_paise <= 100000000),
  cost_paise INTEGER NOT NULL DEFAULT 0 CHECK (cost_paise >= 0),
  tax_bps INTEGER NOT NULL DEFAULT 500 CHECK (tax_bps >= 0 AND tax_bps <= 2800),
  tax_inclusive INTEGER NOT NULL DEFAULT 0 CHECK (tax_inclusive IN (0, 1)),
  is_veg INTEGER NOT NULL DEFAULT 1 CHECK (is_veg IN (0, 1)),
  is_bar_type INTEGER NOT NULL DEFAULT 0 CHECK (is_bar_type IN (0, 1)),
  available INTEGER NOT NULL DEFAULT 1 CHECK (available IN (0, 1)),
  image_r2_key TEXT,
  model_3d_r2_key TEXT,
  offer_label TEXT,
  modifiers_json TEXT NOT NULL DEFAULT '[]',
  sort_order INTEGER NOT NULL DEFAULT 0,
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);

-- ── 3. tables ────────────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS tables (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  label TEXT NOT NULL,
  area TEXT NOT NULL DEFAULT 'Main',
  kind TEXT NOT NULL DEFAULT 'dining' CHECK (kind IN ('dining', 'room', 'pickup')),
  capacity INTEGER NOT NULL DEFAULT 4 CHECK (capacity >= 1 AND capacity <= 100),
  status TEXT NOT NULL DEFAULT 'available' CHECK (status IN ('available', 'occupied', 'reserved', 'disabled')),
  seating_pin_hash TEXT,
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);

-- ── 4. orders ────────────────────────────────────────────────────────────────
-- Separate numbering:
--   `order_no`:   assigned immediately at order creation ({OUTLET}-{FY}-ORD-{SERIAL:06})
--   `invoice_no`: NULL until billed/paid ({OUTLET}-{FY}-{SERIAL:06}) — zero GST sequence gaps!
CREATE TABLE IF NOT EXISTS orders (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  order_no TEXT NOT NULL,
  invoice_no TEXT,
  temp_offline_id TEXT,
  device_id TEXT,
  table_id TEXT REFERENCES tables(id),
  source TEXT NOT NULL DEFAULT 'pos' CHECK (source IN ('pos', 'website', 'qr', 'whatsapp', 'aggregator')),
  order_type TEXT NOT NULL DEFAULT 'dining' CHECK (order_type IN ('dining', 'takeaway', 'pickup', 'delivery', 'room_service')),
  customer_uid TEXT,
  customer_name TEXT NOT NULL DEFAULT '',
  customer_email TEXT,
  customer_phone TEXT NOT NULL DEFAULT '',
  delivery_address TEXT,
  items_json TEXT NOT NULL DEFAULT '[]',
  subtotal_paise INTEGER NOT NULL DEFAULT 0 CHECK (subtotal_paise >= 0),
  discount_paise INTEGER NOT NULL DEFAULT 0 CHECK (discount_paise >= 0),
  taxable_paise INTEGER NOT NULL DEFAULT 0 CHECK (taxable_paise >= 0),
  cgst_paise INTEGER NOT NULL DEFAULT 0 CHECK (cgst_paise >= 0),
  sgst_paise INTEGER NOT NULL DEFAULT 0 CHECK (sgst_paise >= 0),
  igst_paise INTEGER NOT NULL DEFAULT 0 CHECK (igst_paise >= 0),
  tax_paise INTEGER NOT NULL DEFAULT 0 CHECK (tax_paise >= 0),
  charges_paise INTEGER NOT NULL DEFAULT 0 CHECK (charges_paise >= 0),
  tip_paise INTEGER NOT NULL DEFAULT 0 CHECK (tip_paise >= 0),
  rounding_paise INTEGER NOT NULL DEFAULT 0,
  total_paise INTEGER NOT NULL DEFAULT 0 CHECK (total_paise >= 0 AND total_paise <= 10000000000),
  paid_paise INTEGER NOT NULL DEFAULT 0 CHECK (paid_paise >= 0),
  acceptance_state TEXT NOT NULL DEFAULT 'accepted' CHECK (acceptance_state IN ('pending', 'accepted', 'cancelled')),
  kot_state TEXT NOT NULL DEFAULT 'not_sent' CHECK (kot_state IN ('not_sent', 'preparing', 'ready', 'served')),
  billing_state TEXT NOT NULL DEFAULT 'unpaid' CHECK (billing_state IN ('unpaid', 'paid', 'partially_refunded', 'refunded')),
  delivery_state TEXT NOT NULL DEFAULT 'pending' CHECK (delivery_state IN ('pending', 'out_for_delivery', 'delivered')),
  confirm_started INTEGER NOT NULL DEFAULT 0 CHECK (confirm_started IN (0, 1)),
  payment_cycle INTEGER NOT NULL DEFAULT 0 CHECK (payment_cycle >= 0),
  paid_method TEXT,
  paid_at INTEGER,
  paid_by_uid TEXT,
  delivered_at INTEGER,
  bill_id TEXT,
  bill_issued_at INTEGER,
  bill_r2_key TEXT,
  note_for_chef TEXT NOT NULL DEFAULT '',
  business_date TEXT NOT NULL,
  voided_at INTEGER,
  voided_by_uid TEXT,
  void_reason TEXT,
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER,
  UNIQUE (outlet_id, order_no)
);

-- ── 5. payments (APPEND-ONLY) ────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS payments (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  order_id TEXT NOT NULL REFERENCES orders(id),
  kind TEXT NOT NULL DEFAULT 'payment' CHECK (kind IN ('payment', 'refund', 'reversal')),
  method TEXT NOT NULL CHECK (method IN ('cash', 'upi', 'card', 'wallet', 'razorpay', 'swiggy', 'zomato', 'credit', 'other')),
  amount_paise INTEGER NOT NULL CHECK (amount_paise > 0 AND amount_paise <= 1000000000),
  external_ref TEXT,
  reverses_payment_id TEXT,
  recorded_by_uid TEXT NOT NULL,
  reason TEXT NOT NULL DEFAULT '',
  business_date TEXT NOT NULL,
  version INTEGER NOT NULL DEFAULT 1 CHECK (version = 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);

-- ── 6. inventory ─────────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS inventory (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  sku TEXT NOT NULL,
  name TEXT NOT NULL,
  unit TEXT NOT NULL DEFAULT 'g',
  qty_milli INTEGER NOT NULL DEFAULT 0,
  reorder_level_milli INTEGER NOT NULL DEFAULT 0,
  unit_cost_paise INTEGER NOT NULL DEFAULT 0 CHECK (unit_cost_paise >= 0),
  expiry_date TEXT,
  supplier_id TEXT,
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);

-- ── 7. cash_entries ──────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS cash_entries (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  business_date TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('opening_float', 'other_cash_in', 'expense', 'refund', 'bank_deposit', 'reversal')),
  category TEXT NOT NULL DEFAULT 'General',
  amount_paise INTEGER NOT NULL CHECK (amount_paise > 0 AND amount_paise <= 1000000000),
  paid_to TEXT NOT NULL DEFAULT '',
  reason TEXT NOT NULL DEFAULT '',
  receipt_r2_key TEXT,
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected', 'returned', 'void')),
  entered_by_uid TEXT NOT NULL,
  decided_by_uid TEXT,
  reverses_entry_id TEXT,
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);

-- ── 8. staff ─────────────────────────────────────────────────────────────────
-- Salary (`employee_salary_rates`) and biometric/face data stay strictly off Firebase.
CREATE TABLE IF NOT EXISTS staff (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  firebase_uid TEXT UNIQUE,
  login_id TEXT,
  full_name TEXT NOT NULL,
  email TEXT,
  phone TEXT NOT NULL DEFAULT '',
  role_code TEXT NOT NULL CHECK (role_code IN ('founder', 'owner', 'admin', 'accountant', 'auditor', 'manager', 'biller', 'order_taker', 'chef', 'employee')),
  employee_code TEXT,
  designation TEXT NOT NULL DEFAULT '',
  joining_date TEXT,
  address TEXT NOT NULL DEFAULT '',
  emergency_contact TEXT NOT NULL DEFAULT '',
  photo_r2_key TEXT,
  must_change_password INTEGER NOT NULL DEFAULT 0 CHECK (must_change_password IN (0, 1)),
  is_active INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0, 1)),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);

-- ── 9. attendance ────────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS attendance (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  staff_id TEXT NOT NULL REFERENCES staff(id),
  business_date TEXT NOT NULL,
  check_in_at INTEGER,
  check_out_at INTEGER,
  method TEXT NOT NULL DEFAULT 'qr' CHECK (method IN ('manual', 'face', 'qr')),
  check_in_distance_m REAL,
  check_in_accuracy_m REAL,
  check_in_qr_shown_by TEXT,
  check_in_device_id TEXT,
  check_out_distance_m REAL,
  check_out_accuracy_m REAL,
  check_out_qr_shown_by TEXT,
  check_out_device_id TEXT,
  status TEXT NOT NULL DEFAULT 'present' CHECK (status IN ('present', 'late', 'half_day', 'absent', 'leave')),
  note TEXT NOT NULL DEFAULT '',
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);

-- ── 10. settings ─────────────────────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS settings (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL,
  setting_key TEXT NOT NULL,
  value_json TEXT NOT NULL,
  is_owner_protected INTEGER NOT NULL DEFAULT 0 CHECK (is_owner_protected IN (0, 1)),
  updated_by_uid TEXT,
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER,
  UNIQUE (outlet_id, setting_key)
);

-- ── 11. audit_log (APPEND-ONLY) ──────────────────────────────────────────────
CREATE TABLE IF NOT EXISTS audit_log (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL,
  actor_uid TEXT NOT NULL,
  actor_role TEXT NOT NULL,
  action TEXT NOT NULL,
  entity_type TEXT NOT NULL,
  entity_id TEXT NOT NULL,
  before_json TEXT,
  after_json TEXT,
  reason TEXT NOT NULL DEFAULT '',
  version INTEGER NOT NULL DEFAULT 1 CHECK (version = 1),
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);

-- ── Server-Only Sync, Security, Sequences, QR, Email & Unified Sign-In ──────

CREATE TABLE IF NOT EXISTS sync_changelog (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  outlet_id TEXT NOT NULL,
  collection TEXT NOT NULL,
  record_id TEXT NOT NULL,
  op TEXT NOT NULL CHECK (op IN ('create', 'update', 'delete')),
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS idempotency_keys (
  scope TEXT NOT NULL,
  idem_key TEXT NOT NULL,
  request_hash TEXT NOT NULL,
  response_json TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  PRIMARY KEY (scope, idem_key)
);

CREATE TABLE IF NOT EXISTS order_sequences (
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  fy_code TEXT NOT NULL,
  last_serial INTEGER NOT NULL DEFAULT 0 CHECK (last_serial >= 0),
  PRIMARY KEY (outlet_id, fy_code)
);

CREATE TABLE IF NOT EXISTS invoice_sequences (
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  fy_code TEXT NOT NULL,
  last_serial INTEGER NOT NULL DEFAULT 0 CHECK (last_serial >= 0),
  PRIMARY KEY (outlet_id, fy_code)
);

-- Read-only mirror of Firebase Auth (SINGLE source of truth for role/outlets/disable/validSince).
-- Intentionally NO editable role_override / outlets_override columns to prevent split-brain.
CREATE TABLE IF NOT EXISTS user_security_cache (
  uid TEXT PRIMARY KEY,
  disabled INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1)),
  tokens_valid_after_unix INTEGER NOT NULL DEFAULT 0,
  claims_role TEXT NOT NULL DEFAULT '',
  claims_outlets_json TEXT NOT NULL DEFAULT '[]',
  email TEXT,
  email_verified INTEGER NOT NULL DEFAULT 0 CHECK (email_verified IN (0, 1)),
  provider TEXT NOT NULL DEFAULT '',
  synced_at_unix INTEGER NOT NULL
);

-- Hash-only 256-bit outlet & table QR tokens (CWC 0026; raw token returned once on creation).
CREATE TABLE IF NOT EXISTS outlet_qr_tokens (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  table_id TEXT REFERENCES tables(id),
  scope TEXT NOT NULL DEFAULT 'outlet' CHECK (scope IN ('outlet', 'table')),
  token_prefix TEXT NOT NULL,
  token_sha256 TEXT NOT NULL UNIQUE,
  status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'revoked')),
  expires_at INTEGER,
  created_by_uid TEXT,
  created_at INTEGER NOT NULL,
  revoked_by_uid TEXT,
  revoked_at INTEGER
);

-- Hash-only unguessable 256-bit status tracking token for website orders.
CREATE TABLE IF NOT EXISTS public_order_tokens (
  token_sha256 TEXT PRIMARY KEY,
  order_id TEXT NOT NULL UNIQUE REFERENCES orders(id),
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  expires_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL
);

-- Paid bills table (CWC 0031): created strictly once order billing_state == 'paid'.
CREATE TABLE IF NOT EXISTS bills (
  id TEXT PRIMARY KEY,
  order_id TEXT NOT NULL UNIQUE REFERENCES orders(id),
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  customer_uid TEXT,
  order_no TEXT NOT NULL,
  invoice_no TEXT NOT NULL UNIQUE,
  status TEXT NOT NULL CHECK (status IN ('paid', 'void')),
  paid_method TEXT NOT NULL,
  total_paise INTEGER NOT NULL CHECK (total_paise >= 0),
  bill_snapshot_json TEXT NOT NULL,
  bill_r2_key TEXT,
  issued_by_uid TEXT NOT NULL,
  issued_at INTEGER NOT NULL,
  voided_at INTEGER,
  void_reason TEXT
);

-- Brevo transactional email outbox (CWC 0031 + 0032 + single-auto-bill fix 6099207).
CREATE TABLE IF NOT EXISTS email_jobs (
  id TEXT PRIMARY KEY,
  idempotency_key TEXT NOT NULL UNIQUE,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  order_id TEXT NOT NULL REFERENCES orders(id),
  bill_id TEXT REFERENCES bills(id),
  customer_uid TEXT,
  to_email TEXT NOT NULL,
  email_kind TEXT NOT NULL CHECK (email_kind IN ('order_placed', 'order_paid', 'payment_reversed')),
  payment_cycle INTEGER NOT NULL DEFAULT 0,
  subject TEXT NOT NULL,
  html_body TEXT NOT NULL,
  template_params_json TEXT,
  attach_pdf_bill INTEGER NOT NULL DEFAULT 0 CHECK (attach_pdf_bill IN (0, 1)),
  status TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'processing', 'sent', 'delivered', 'bounced', 'failed')),
  attempt_count INTEGER NOT NULL DEFAULT 0,
  max_attempts INTEGER NOT NULL DEFAULT 5,
  next_attempt_at INTEGER NOT NULL,
  brevo_message_id TEXT,
  last_error TEXT,
  last_event_at INTEGER,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS email_webhook_events (
  id TEXT PRIMARY KEY,
  dedupe_key TEXT NOT NULL UNIQUE,
  brevo_message_id TEXT,
  event_type TEXT NOT NULL,
  payload_summary TEXT,
  created_at INTEGER NOT NULL
);

-- Unified cross-subdomain staff sign-in handoff (CWC 0042).
CREATE TABLE IF NOT EXISTS sessions (
  id TEXT PRIMARY KEY,
  user_uid TEXT NOT NULL,
  session_group_id TEXT,
  active_role TEXT,
  device_id TEXT,
  token_sha256 TEXT NOT NULL UNIQUE,
  mfa_verified INTEGER NOT NULL DEFAULT 0 CHECK (mfa_verified IN (0, 1)),
  expires_at INTEGER NOT NULL,
  revoked_at INTEGER,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS auth_handoff_codes (
  code_sha256 TEXT PRIMARY KEY,
  user_uid TEXT NOT NULL,
  session_group_id TEXT NOT NULL,
  target_host TEXT NOT NULL,
  selected_role TEXT NOT NULL,
  browser_bind_sha256 TEXT NOT NULL,
  mfa_verified INTEGER NOT NULL DEFAULT 0 CHECK (mfa_verified IN (0, 1)),
  expires_at INTEGER NOT NULL,
  consumed_at INTEGER,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS role_choice_tickets (
  ticket_sha256 TEXT PRIMARY KEY,
  user_uid TEXT NOT NULL,
  session_group_id TEXT NOT NULL,
  browser_bind_sha256 TEXT NOT NULL,
  allowed_roles_json TEXT NOT NULL,
  mfa_verified INTEGER NOT NULL DEFAULT 0 CHECK (mfa_verified IN (0, 1)),
  expires_at INTEGER NOT NULL,
  consumed_at INTEGER,
  created_at INTEGER NOT NULL
);

-- Short-lived single-use tickets for Durable Object WebSocket upgrade (never JWT in URL).
CREATE TABLE IF NOT EXISTS ws_tickets (
  ticket_sha256 TEXT PRIMARY KEY,
  uid TEXT NOT NULL,
  role TEXT NOT NULL,
  outlets_json TEXT NOT NULL,
  outlet_id TEXT NOT NULL,
  issued_iat INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  consumed_at INTEGER
);
