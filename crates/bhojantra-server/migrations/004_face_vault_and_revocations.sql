-- BHOJANTRA Migration 004: Encrypted Face Vault, DPDP Consent & Device Biometric Revocation Queue
-- Target: MariaDB 10.11+ / MySQL 8.0+ (InnoDB, utf8mb4).
-- Zero raw face photos and zero plaintext embeddings are ever stored.

CREATE TABLE IF NOT EXISTS face_consents (
  emp_code VARCHAR(64) PRIMARY KEY,
  outlet_id VARCHAR(64) NOT NULL,
  device_id VARCHAR(120) NOT NULL,
  consent_at_unix BIGINT UNSIGNED NOT NULL,
  recorded_by_user_id VARCHAR(64) NOT NULL,
  revoked_at_unix BIGINT UNSIGNED NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS face_encrypted_envelopes (
  emp_code VARCHAR(64) NOT NULL,
  version TINYINT UNSIGNED NOT NULL, -- 1 = 64-dim vector, 2 = opaque external SDK template
  key_id VARCHAR(64) NOT NULL,
  nonce_hex VARCHAR(64) NOT NULL,
  ciphertext_hex MEDIUMTEXT NOT NULL,
  mac_hex CHAR(64) NOT NULL,
  template_sha256 CHAR(64) NOT NULL,
  device_id VARCHAR(120) NOT NULL,
  revision BIGINT UNSIGNED NOT NULL,
  enrolled_unix BIGINT UNSIGNED NOT NULL,
  PRIMARY KEY (emp_code, version)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

CREATE TABLE IF NOT EXISTS device_biometric_revocations (
  id VARCHAR(64) PRIMARY KEY,
  outlet_id VARCHAR(64) NOT NULL,
  emp_code VARCHAR(64) NOT NULL,
  revoked_by VARCHAR(64) NOT NULL,
  reason VARCHAR(300) NOT NULL,
  revoked_at_unix BIGINT UNSIGNED NOT NULL,
  INDEX idx_bio_rev_outlet_time (outlet_id, revoked_at_unix DESC),
  INDEX idx_bio_rev_emp (emp_code, revoked_at_unix DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
