-- =============================================================================
-- BHOJANTRA Reusable Sync Backend — Migration 0002: CWC GKP Full Data Extensions
--
-- Brings all operational, finance, franchise, HR, onboarding, kitchen KDS,
-- printing, cash-counter, daily-sheet, geofence-log, backup, and security tables
-- from `/Users/sarvesh/Documents/CWC GKP/platform/migrations/0001..0042` into
-- the reusable multi-client D1 schema (additive `IF NOT EXISTS`).
-- =============================================================================

-- Identity & Auth extensions (non-conflicting with Firebase single role source)
CREATE TABLE IF NOT EXISTS reserved_login_ids (
  login_id TEXT PRIMARY KEY CHECK (length(trim(login_id)) >= 4 AND instr(login_id, '@') = 0),
  user_id TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS firebase_sync_jobs (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL,
  job_type TEXT NOT NULL CHECK (job_type IN ('create', 'update_claims', 'disable', 'enable', 'backfill', 'revoke_tokens')),
  target_status TEXT NOT NULL DEFAULT 'active' CHECK (target_status IN ('active', 'disabled')),
  target_role TEXT,
  target_outlets_json TEXT,
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'succeeded', 'failed')),
  attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
  max_attempts INTEGER NOT NULL DEFAULT 10,
  next_retry_epoch INTEGER NOT NULL,
  last_error TEXT,
  created_by TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS customers (
  id TEXT PRIMARY KEY,
  firebase_uid TEXT UNIQUE,
  name TEXT NOT NULL DEFAULT '',
  email TEXT,
  phone TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS customer_favorites (
  customer_id TEXT NOT NULL REFERENCES customers(id),
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  menu_item_id TEXT NOT NULL REFERENCES menu(id),
  created_at INTEGER NOT NULL,
  PRIMARY KEY (customer_id, outlet_id, menu_item_id)
);

-- Kitchen KDS & Printing (CWC 0016, 0020)
CREATE TABLE IF NOT EXISTS kitchen_access_urls (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  token_sha256 TEXT NOT NULL UNIQUE,
  label TEXT NOT NULL DEFAULT 'Main KDS',
  active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
  created_by_uid TEXT,
  created_at INTEGER NOT NULL,
  revoked_at INTEGER
);

CREATE TABLE IF NOT EXISTS kitchen_action_logs (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  order_id TEXT NOT NULL,
  actor_uid TEXT NOT NULL,
  action TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS printer_configs (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  name TEXT NOT NULL,
  transport TEXT NOT NULL CHECK (transport IN ('usb', 'lan', 'bluetooth', 'serial')),
  target TEXT NOT NULL,
  paper_width_chars INTEGER NOT NULL DEFAULT 32,
  is_default INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS print_jobs (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  order_id TEXT,
  kind TEXT NOT NULL CHECK (kind IN ('receipt', 'kot', 'report', 'test')),
  payload_r2_key TEXT,
  status TEXT NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'printing', 'done', 'failed')),
  attempts INTEGER NOT NULL DEFAULT 0,
  last_error TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

-- Geofence, Security, Sync Errors, Backups & Notifications (CWC 0006, 0018, 0019, 0021, 0022, 0029)
CREATE TABLE IF NOT EXISTS geofence_change_logs (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  changed_by_user_id TEXT NOT NULL,
  changed_by_role TEXT NOT NULL,
  old_value_json TEXT NOT NULL,
  new_value_json TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS admin_notifications (
  id TEXT PRIMARY KEY,
  outlet_id TEXT,
  target_role TEXT NOT NULL CHECK (target_role IN ('admin', 'founder', 'owner')),
  category TEXT NOT NULL,
  title TEXT NOT NULL,
  body TEXT NOT NULL,
  read_at INTEGER,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS security_events (
  id TEXT PRIMARY KEY,
  outlet_id TEXT,
  actor_uid TEXT,
  event_type TEXT NOT NULL,
  severity TEXT NOT NULL DEFAULT 'info' CHECK (severity IN ('info', 'warn', 'high', 'critical')),
  detail_json TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS invalid_qr_attempts (
  id TEXT PRIMARY KEY,
  outlet_id TEXT,
  token_prefix TEXT,
  reason TEXT NOT NULL,
  ip_hash TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_errors (
  id TEXT PRIMARY KEY,
  outlet_id TEXT,
  device_id TEXT,
  payload_summary TEXT NOT NULL,
  error_code TEXT NOT NULL,
  resolved_at INTEGER,
  resolved_by_uid TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS bug_reports (
  id TEXT PRIMARY KEY,
  outlet_id TEXT,
  reporter_uid TEXT NOT NULL,
  category TEXT NOT NULL DEFAULT 'general',
  description TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'triaged', 'resolved')),
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS backup_jobs (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('nightly', 'manual', 'export')),
  r2_key TEXT,
  status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'done', 'failed')),
  checksum_sha256 TEXT,
  size_bytes INTEGER,
  last_error TEXT,
  created_at INTEGER NOT NULL,
  finished_at INTEGER
);

CREATE TABLE IF NOT EXISTS export_jobs (
  id TEXT PRIMARY KEY,
  outlet_id TEXT,
  requested_by_uid TEXT NOT NULL,
  kind TEXT NOT NULL,
  r2_key TEXT,
  status TEXT NOT NULL CHECK (status IN ('queued', 'done', 'failed')),
  created_at INTEGER NOT NULL
);

-- Daily Operations, Cash Counter & Accountability Sheets (CWC 0002, 0007, 0013, 0014, 0035)
CREATE TABLE IF NOT EXISTS business_days (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  business_date TEXT NOT NULL,
  opened_by_uid TEXT NOT NULL,
  opened_at INTEGER NOT NULL,
  closed_at INTEGER,
  status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'locked', 'closed')),
  UNIQUE (outlet_id, business_date)
);

CREATE TABLE IF NOT EXISTS cash_closings (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  business_date TEXT NOT NULL,
  expected_cash_paise INTEGER NOT NULL,
  counted_cash_paise INTEGER NOT NULL,
  variance_paise INTEGER NOT NULL,
  explanation TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL CHECK (status IN ('draft', 'locked', 'submitted', 'approved', 'rejected')),
  needs_continuity_review INTEGER NOT NULL DEFAULT 0 CHECK (needs_continuity_review IN (0, 1)),
  submitted_by_uid TEXT,
  decided_by_uid TEXT,
  version INTEGER NOT NULL DEFAULT 1,
  updated_at INTEGER NOT NULL,
  UNIQUE (outlet_id, business_date)
);

CREATE TABLE IF NOT EXISTS daily_accountability_sheets (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  business_date TEXT NOT NULL,
  opening_cash_paise INTEGER NOT NULL DEFAULT 0,
  gross_sales_paise INTEGER NOT NULL DEFAULT 0,
  closing_cash_paise INTEGER NOT NULL DEFAULT 0,
  wastage_paise INTEGER NOT NULL DEFAULT 0,
  staff_present INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'submitted', 'approved')),
  updated_at INTEGER NOT NULL,
  UNIQUE (outlet_id, business_date)
);

CREATE TABLE IF NOT EXISTS daily_inventory_sheets (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  business_date TEXT NOT NULL,
  lines_json TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL DEFAULT 'draft' CHECK (status IN ('draft', 'submitted', 'approved')),
  updated_at INTEGER NOT NULL,
  UNIQUE (outlet_id, business_date)
);

CREATE TABLE IF NOT EXISTS cash_import_batches (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  filename TEXT NOT NULL,
  row_count INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'pending',
  uploaded_by_uid TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS approvals (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  entity_type TEXT NOT NULL,
  entity_id TEXT NOT NULL,
  requester_uid TEXT NOT NULL,
  decision TEXT NOT NULL CHECK (decision IN ('pending', 'approved', 'rejected', 'returned')),
  decided_by_uid TEXT,
  decided_role TEXT,
  reason TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  decided_at INTEGER
);

CREATE TABLE IF NOT EXISTS void_requests (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  entity_type TEXT NOT NULL,
  entity_id TEXT NOT NULL,
  requested_by_uid TEXT NOT NULL,
  reason TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
  decided_by_uid TEXT,
  created_at INTEGER NOT NULL,
  decided_at INTEGER
);

-- Inventory, Suppliers, Recipes, Purchases, Transfers & Movements (CWC 0004, 0008)
CREATE TABLE IF NOT EXISTS suppliers (
  id TEXT PRIMARY KEY,
  outlet_id TEXT,
  name TEXT NOT NULL,
  phone TEXT NOT NULL DEFAULT '',
  gstin TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS recipes (
  id TEXT PRIMARY KEY,
  menu_item_id TEXT NOT NULL REFERENCES menu(id),
  version INTEGER NOT NULL DEFAULT 1,
  lines_json TEXT NOT NULL DEFAULT '[]',
  active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS purchases (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  supplier_id TEXT NOT NULL REFERENCES suppliers(id),
  invoice_ref TEXT,
  total_paise INTEGER NOT NULL CHECK (total_paise >= 0),
  lines_json TEXT NOT NULL DEFAULT '[]',
  status TEXT NOT NULL DEFAULT 'received',
  created_by_uid TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS transfers (
  id TEXT PRIMARY KEY,
  from_outlet_id TEXT NOT NULL REFERENCES outlets(id),
  to_outlet_id TEXT NOT NULL REFERENCES outlets(id),
  status TEXT NOT NULL CHECK (status IN ('in_transit', 'received', 'cancelled')),
  lines_json TEXT NOT NULL DEFAULT '[]',
  initiated_by_uid TEXT NOT NULL,
  received_by_uid TEXT,
  created_at INTEGER NOT NULL,
  received_at INTEGER,
  CHECK (from_outlet_id <> to_outlet_id)
);

CREATE TABLE IF NOT EXISTS stock_movements (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  inventory_id TEXT NOT NULL REFERENCES inventory(id),
  kind TEXT NOT NULL CHECK (kind IN ('opening', 'purchase', 'consumption', 'wastage', 'transfer_out', 'transfer_in', 'adjustment')),
  qty_milli INTEGER NOT NULL,
  reason TEXT NOT NULL DEFAULT '',
  actor_uid TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

-- Finance, Periods & Franchise (CWC 0004, 0009)
CREATE TABLE IF NOT EXISTS accounting_periods (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  year_month TEXT NOT NULL,
  locked_at INTEGER,
  locked_by_uid TEXT,
  status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'locked')),
  UNIQUE (outlet_id, year_month)
);

CREATE TABLE IF NOT EXISTS budgets (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  year_month TEXT NOT NULL,
  category TEXT NOT NULL,
  budget_paise INTEGER NOT NULL CHECK (budget_paise >= 0),
  updated_at INTEGER NOT NULL,
  UNIQUE (outlet_id, year_month, category)
);

CREATE TABLE IF NOT EXISTS payables (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  supplier_id TEXT,
  total_paise INTEGER NOT NULL CHECK (total_paise >= 0),
  settled_paise INTEGER NOT NULL DEFAULT 0 CHECK (settled_paise >= 0),
  status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'partial', 'settled')),
  due_date TEXT,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS receivables (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  party_name TEXT NOT NULL,
  total_paise INTEGER NOT NULL CHECK (total_paise >= 0),
  settled_paise INTEGER NOT NULL DEFAULT 0 CHECK (settled_paise >= 0),
  status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'partial', 'settled')),
  due_date TEXT,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS franchise_leads (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  phone TEXT NOT NULL DEFAULT '',
  city TEXT NOT NULL DEFAULT '',
  stage TEXT NOT NULL CHECK (stage IN ('inquiry', 'qualified', 'loi', 'approved', 'rejected')),
  notes TEXT NOT NULL DEFAULT '',
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS partners (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  email TEXT,
  phone TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS agreements (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  partner_id TEXT NOT NULL REFERENCES partners(id),
  royalty_bps INTEGER NOT NULL CHECK (royalty_bps >= 0 AND royalty_bps <= 5000),
  doc_r2_key TEXT,
  starts_on TEXT NOT NULL,
  ends_on TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'active'
);

CREATE TABLE IF NOT EXISTS royalties (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  agreement_id TEXT NOT NULL REFERENCES agreements(id),
  year_month TEXT NOT NULL,
  gross_sales_paise INTEGER NOT NULL CHECK (gross_sales_paise >= 0),
  royalty_paise INTEGER NOT NULL CHECK (royalty_paise >= 0),
  status TEXT NOT NULL CHECK (status IN ('draft', 'issued', 'paid')),
  updated_at INTEGER NOT NULL,
  UNIQUE (agreement_id, year_month)
);

CREATE TABLE IF NOT EXISTS outlet_audits (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  auditor_uid TEXT NOT NULL,
  score INTEGER NOT NULL CHECK (score >= 0 AND score <= 100),
  findings_json TEXT NOT NULL DEFAULT '[]',
  photos_r2_json TEXT NOT NULL DEFAULT '[]',
  created_at INTEGER NOT NULL
);

-- HR, Payroll, Shifts, Attendance QR, Onboarding & Tasks (CWC 0004, 0015, 0028, 0033, 0037, 0038, 0040)
CREATE TABLE IF NOT EXISTS outlet_shift_rules (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  name TEXT NOT NULL,
  start_hhmm TEXT NOT NULL,
  end_hhmm TEXT NOT NULL,
  grace_mins INTEGER NOT NULL DEFAULT 15,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS employee_salary_rates (
  staff_id TEXT PRIMARY KEY REFERENCES staff(id),
  monthly_paise INTEGER NOT NULL CHECK (monthly_paise >= 0),
  effective_from TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS payroll_runs (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  year_month TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('draft', 'submitted', 'approved', 'locked')),
  total_net_paise INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL,
  UNIQUE (outlet_id, year_month)
);

CREATE TABLE IF NOT EXISTS payroll_lines (
  id TEXT PRIMARY KEY,
  payroll_run_id TEXT NOT NULL REFERENCES payroll_runs(id),
  staff_id TEXT NOT NULL REFERENCES staff(id),
  gross_paise INTEGER NOT NULL CHECK (gross_paise >= 0),
  deductions_paise INTEGER NOT NULL DEFAULT 0 CHECK (deductions_paise >= 0),
  net_paise INTEGER NOT NULL CHECK (net_paise = gross_paise - deductions_paise),
  UNIQUE (payroll_run_id, staff_id)
);

CREATE TABLE IF NOT EXISTS leave_requests (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  staff_id TEXT NOT NULL REFERENCES staff(id),
  from_date TEXT NOT NULL,
  to_date TEXT NOT NULL,
  reason TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
  decided_by_uid TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS warnings (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  staff_id TEXT NOT NULL REFERENCES staff(id),
  issued_by_uid TEXT NOT NULL,
  reason TEXT NOT NULL,
  severity TEXT NOT NULL DEFAULT 'minor' CHECK (severity IN ('minor', 'major', 'final')),
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS outlet_attendance_qr_tokens (
  token_sha256 TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  shown_by_uid TEXT NOT NULL,
  expires_at INTEGER NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS staff_registered_devices (
  id TEXT PRIMARY KEY,
  staff_id TEXT NOT NULL REFERENCES staff(id),
  device_id_hash TEXT NOT NULL UNIQUE,
  label TEXT NOT NULL DEFAULT '',
  active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
  registered_by_uid TEXT,
  created_at INTEGER NOT NULL,
  revoked_at INTEGER
);

CREATE TABLE IF NOT EXISTS staff_requests (
  id TEXT PRIMARY KEY,
  outlet_id TEXT,
  full_name TEXT NOT NULL,
  phone TEXT NOT NULL,
  email TEXT,
  requested_role TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'rejected')),
  decided_by_uid TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS staff_onboarding_forms (
  id TEXT PRIMARY KEY,
  ref_no TEXT NOT NULL UNIQUE,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  staff_id TEXT REFERENCES staff(id),
  full_name TEXT NOT NULL,
  phone TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'submitted' CHECK (status IN ('draft', 'submitted', 'verified', 'rejected')),
  form_json TEXT NOT NULL DEFAULT '{}',
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS onboarding_ref_counters (
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  fy_code TEXT NOT NULL,
  last_serial INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (outlet_id, fy_code)
);

CREATE TABLE IF NOT EXISTS staff_onboarding_files (
  id TEXT PRIMARY KEY,
  form_id TEXT NOT NULL REFERENCES staff_onboarding_forms(id),
  kind TEXT NOT NULL,
  r2_key TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS staff_onboarding_access_logs (
  id TEXT PRIMARY KEY,
  form_id TEXT NOT NULL,
  actor_uid TEXT NOT NULL,
  action TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS task_templates (
  id TEXT PRIMARY KEY,
  outlet_id TEXT,
  title TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  evidence_required INTEGER NOT NULL DEFAULT 0 CHECK (evidence_required IN (0, 1)),
  active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS tasks (
  id TEXT PRIMARY KEY,
  outlet_id TEXT NOT NULL REFERENCES outlets(id),
  template_id TEXT,
  assignee_uid TEXT,
  title TEXT NOT NULL,
  business_date TEXT NOT NULL,
  evidence_required INTEGER NOT NULL DEFAULT 0 CHECK (evidence_required IN (0, 1)),
  evidence_r2_key TEXT,
  status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'completed', 'verified')),
  completed_by_uid TEXT,
  verified_by_uid TEXT,
  updated_at INTEGER NOT NULL
);
