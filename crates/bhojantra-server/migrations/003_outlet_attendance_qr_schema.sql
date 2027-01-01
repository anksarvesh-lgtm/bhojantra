-- BHOJANTRA Migration 003: Rotating Outlet Attendance QR (30s), Geofence Audit,
-- One-Registered-Phone Device Binding, Immutable Scan Log, Shift Attendance Rows,
-- Offline Idempotency Keys, and Kitchen-to-Employee Linking.
-- Target: MariaDB 10.11+ / MySQL 8.0+ (InnoDB, utf8mb4).

CREATE TABLE IF NOT EXISTS outlet_attendance_settings (
  outlet_id VARCHAR(64) PRIMARY KEY,
  attendance_radius_m DECIMAL(7,2) NOT NULL DEFAULT 100.00 CHECK (attendance_radius_m >= 25.00 AND attendance_radius_m <= 500.00),
  attendance_max_accuracy_m DECIMAL(6,2) NOT NULL DEFAULT 50.00 CHECK (attendance_max_accuracy_m >= 10.00 AND attendance_max_accuracy_m <= 150.00),
  geofence_mode VARCHAR(16) NOT NULL DEFAULT 'circle',
  geofence_polygon_json JSON NULL,
  shift_start_hhmm CHAR(5) NOT NULL DEFAULT '10:00',
  shift_end_hhmm CHAR(5) NOT NULL DEFAULT '18:00',
  old_method_enabled TINYINT(1) NOT NULL DEFAULT 1,
  updated_by VARCHAR(64) NULL,
  updated_at BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS outlet_attendance_qr_tokens (
  id VARCHAR(64) PRIMARY KEY,
  outlet_id VARCHAR(64) NOT NULL,
  token_sha256 CHAR(64) NOT NULL UNIQUE,
  shown_by_user_id VARCHAR(64) NOT NULL,
  expires_at_epoch BIGINT UNSIGNED NOT NULL,
  revoked_at BIGINT UNSIGNED NULL,
  created_at BIGINT UNSIGNED NOT NULL,
  INDEX idx_outlet_att_qr_outlet_exp (outlet_id, expires_at_epoch DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

-- Append-only scan audit log (once per employee per QR token).
CREATE TABLE IF NOT EXISTS outlet_attendance_qr_scans (
  id VARCHAR(64) PRIMARY KEY,
  token_id VARCHAR(64) NOT NULL,
  outlet_id VARCHAR(64) NOT NULL,
  emp_code VARCHAR(64) NOT NULL,
  action VARCHAR(16) NOT NULL,
  distance_m DECIMAL(9,2) NOT NULL,
  accuracy_m DECIMAL(7,2) NOT NULL,
  lat DECIMAL(10,7) NOT NULL,
  lng DECIMAL(10,7) NOT NULL,
  device_id VARCHAR(64) NOT NULL,
  mock_flag TINYINT(1) NOT NULL DEFAULT 0,
  scanned_epoch BIGINT UNSIGNED NOT NULL,
  UNIQUE KEY uq_att_scan_token_emp (token_id, emp_code),
  INDEX idx_att_scans_emp_time (emp_code, scanned_epoch DESC),
  INDEX idx_att_scans_outlet_time (outlet_id, scanned_epoch DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS staff_registered_devices (
  id VARCHAR(64) PRIMARY KEY,
  emp_code VARCHAR(64) NOT NULL,
  user_id VARCHAR(64) NULL,
  outlet_id VARCHAR(64) NOT NULL,
  device_token_sha256 CHAR(64) NOT NULL UNIQUE,
  device_label VARCHAR(120) NOT NULL,
  user_agent_hash CHAR(64) NULL,
  status VARCHAR(24) NOT NULL, -- active | pending_approval | rejected | revoked
  requested_at BIGINT UNSIGNED NOT NULL,
  decided_by VARCHAR(64) NULL,
  decided_at BIGINT UNSIGNED NULL,
  decision_note VARCHAR(255) NULL,
  INDEX idx_staff_devices_outlet_status (outlet_id, status, requested_at DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS attendance_shift_records (
  id VARCHAR(64) PRIMARY KEY,
  outlet_id VARCHAR(64) NOT NULL,
  emp_code VARCHAR(64) NOT NULL,
  business_date CHAR(10) NOT NULL,
  check_in_unix BIGINT UNSIGNED NOT NULL,
  check_out_unix BIGINT UNSIGNED NULL,
  break_minutes INT UNSIGNED NOT NULL DEFAULT 0,
  method VARCHAR(24) NOT NULL DEFAULT 'outlet_qr',
  check_in_key VARCHAR(120) NULL,
  check_out_key VARCHAR(120) NULL,
  check_in_distance_m DECIMAL(9,2) NULL,
  check_in_accuracy_m DECIMAL(7,2) NULL,
  check_in_qr_shown_by VARCHAR(64) NULL,
  check_in_device_id VARCHAR(64) NULL,
  check_out_distance_m DECIMAL(9,2) NULL,
  check_out_accuracy_m DECIMAL(7,2) NULL,
  check_out_qr_shown_by VARCHAR(64) NULL,
  check_out_device_id VARCHAR(64) NULL,
  note VARCHAR(255) NULL,
  UNIQUE KEY uq_att_emp_date (outlet_id, emp_code, business_date),
  INDEX idx_att_shift_emp_key_in (emp_code, check_in_key),
  INDEX idx_att_shift_emp_key_out (emp_code, check_out_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS geofence_change_logs (
  id VARCHAR(64) PRIMARY KEY,
  outlet_id VARCHAR(64) NOT NULL,
  changed_by_user_id VARCHAR(64) NOT NULL,
  changed_by_role VARCHAR(32) NOT NULL,
  old_value_json JSON NOT NULL,
  new_value_json JSON NOT NULL,
  created_at BIGINT UNSIGNED NOT NULL,
  INDEX idx_geo_logs_outlet (outlet_id, created_at DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS admin_notifications (
  id VARCHAR(64) PRIMARY KEY,
  outlet_id VARCHAR(64) NULL,
  target_role VARCHAR(24) NOT NULL,
  category VARCHAR(48) NOT NULL,
  title VARCHAR(160) NOT NULL,
  body TEXT NOT NULL,
  read_at BIGINT UNSIGNED NULL,
  created_at BIGINT UNSIGNED NOT NULL,
  INDEX idx_admin_notif_role_created (target_role, created_at DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS kitchen_employee_links (
  kitchen_user_id VARCHAR(64) PRIMARY KEY,
  outlet_id VARCHAR(64) NOT NULL,
  emp_code VARCHAR(64) NOT NULL UNIQUE,
  updated_by VARCHAR(64) NOT NULL,
  updated_at BIGINT UNSIGNED NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
