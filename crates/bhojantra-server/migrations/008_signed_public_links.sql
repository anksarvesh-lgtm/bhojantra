-- BHOJANTRA Migration 008: Time-Limited Signed Public Bill & Order-Tracking Links
-- Target: MariaDB 10.11+ / MySQL 8.0+ (InnoDB, utf8mb4).
-- Plaintext link tokens are NEVER stored; only SHA-256 digests are persisted.

CREATE TABLE IF NOT EXISTS signed_public_links (
  token_sha256 CHAR(64) PRIMARY KEY,
  kind VARCHAR(16) NOT NULL, -- bill | track
  resource_id VARCHAR(64) NOT NULL,
  issued_by_user_id VARCHAR(64) NOT NULL,
  expires_at_unix BIGINT UNSIGNED NOT NULL,
  max_views INT UNSIGNED NULL,
  view_count INT UNSIGNED NOT NULL DEFAULT 0,
  revoked_at_unix BIGINT UNSIGNED NULL,
  created_unix BIGINT UNSIGNED NOT NULL,
  INDEX idx_signed_links_resource (kind, resource_id, created_unix DESC),
  INDEX idx_signed_links_exp (expires_at_unix)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
