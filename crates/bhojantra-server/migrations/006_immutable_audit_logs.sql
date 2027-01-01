-- BHOJANTRA Migration 006: Tamper-Evident, Append-Only Immutable Audit Logs
-- Target: MariaDB 10.11+ / MySQL 8.0+ (InnoDB, utf8mb4).
-- Both UPDATE and DELETE are blocked unconditionally at the database engine level.

CREATE TABLE IF NOT EXISTS audit_logs_immutable (
  id BIGINT UNSIGNED PRIMARY KEY,
  outlet_id VARCHAR(64) NOT NULL,
  actor_id VARCHAR(64) NOT NULL,
  action VARCHAR(120) NOT NULL,
  target VARCHAR(191) NOT NULL,
  detail VARCHAR(1000) NOT NULL,
  client_ip VARCHAR(64) NULL,
  user_agent VARCHAR(255) NULL,
  timestamp_unix BIGINT UNSIGNED NOT NULL,
  prev_hash CHAR(64) NOT NULL,
  entry_hash CHAR(64) NOT NULL,
  INDEX idx_audit_imm_outlet_time (outlet_id, timestamp_unix DESC),
  INDEX idx_audit_imm_actor_time (actor_id, timestamp_unix DESC),
  INDEX idx_audit_imm_action (action, timestamp_unix DESC),
  INDEX idx_audit_imm_target (target, timestamp_unix DESC)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

DELIMITER $$

DROP TRIGGER IF EXISTS trg_audit_logs_immutable_no_update$$
CREATE TRIGGER trg_audit_logs_immutable_no_update
BEFORE UPDATE ON audit_logs_immutable
FOR EACH ROW
BEGIN
  SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'BHOJANTRA_APPEND_ONLY: audit logs cannot be edited';
END$$

DROP TRIGGER IF EXISTS trg_audit_logs_immutable_no_delete$$
CREATE TRIGGER trg_audit_logs_immutable_no_delete
BEFORE DELETE ON audit_logs_immutable
FOR EACH ROW
BEGIN
  SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'BHOJANTRA_APPEND_ONLY: audit logs cannot be deleted';
END$$

DELIMITER ;
