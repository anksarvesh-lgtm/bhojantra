-- BHOJANTRA Migration 007: DPDP Act 2023 Consent, Requests & GST-Retaining Erasure Ledger
-- Target: MariaDB 10.11+ / MySQL 8.0+ (InnoDB, utf8mb4).
-- Erasure strips PII from customer/order contact fields while keeping invoice numbers & tax amounts intact.

CREATE TABLE IF NOT EXISTS dpdp_consents (
  customer_id VARCHAR(64) PRIMARY KEY,
  dpdp_consent TINYINT(1) NOT NULL DEFAULT 1,
  is_minor_flag TINYINT(1) NOT NULL DEFAULT 0,
  parental_consent_at BIGINT UNSIGNED NULL,
  marketing_opt_out TINYINT(1) NOT NULL DEFAULT 1,
  notice_version VARCHAR(32) NOT NULL DEFAULT 'dpdp-2023-v1',
  consent_at_unix BIGINT UNSIGNED NOT NULL,
  withdrawn_at_unix BIGINT UNSIGNED NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS dpdp_requests (
  id VARCHAR(64) PRIMARY KEY,
  customer_id VARCHAR(64) NOT NULL,
  request_type VARCHAR(32) NOT NULL, -- erasure | access | correction | withdraw_consent
  reason VARCHAR(300) NOT NULL,
  status VARCHAR(24) NOT NULL DEFAULT 'pending', -- pending | completed
  due_unix BIGINT UNSIGNED NOT NULL,
  completed_by VARCHAR(64) NULL,
  completed_unix BIGINT UNSIGNED NULL,
  created_unix BIGINT UNSIGNED NOT NULL,
  INDEX idx_dpdp_req_customer (customer_id, created_unix DESC),
  INDEX idx_dpdp_req_status (status, due_unix ASC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

-- Stores ONLY SHA-256 of erased subject id/phone — zero plaintext PII retained in log.
CREATE TABLE IF NOT EXISTS dpdp_erasure_ledger (
  id VARCHAR(64) PRIMARY KEY,
  subject_sha256 CHAR(64) NOT NULL,
  invoices_retained_count INT UNSIGNED NOT NULL DEFAULT 0,
  orders_scrubbed_count INT UNSIGNED NOT NULL DEFAULT 0,
  gst_retention_years TINYINT UNSIGNED NOT NULL DEFAULT 8,
  executed_by VARCHAR(64) NOT NULL,
  reason VARCHAR(300) NOT NULL,
  executed_unix BIGINT UNSIGNED NOT NULL,
  INDEX idx_dpdp_erasure_time (executed_unix DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
