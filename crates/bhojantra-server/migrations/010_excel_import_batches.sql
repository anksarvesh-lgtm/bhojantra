-- =============================================================================
-- BHOJANTRA Migration 010: Excel / CSV Import Staging Batches & Row Audit Trail
-- Pure integer paise, <= 5 MB file, <= 2,000 rows, zero hard deletes.
-- =============================================================================

CREATE TABLE IF NOT EXISTS excel_import_batches (
    id                  VARCHAR(64)  NOT NULL,
    kind                ENUM('cash','menu_items','ingredients','customers','expenses') NOT NULL,
    outlet_id           VARCHAR(48)  NOT NULL,
    file_name           VARCHAR(160) NOT NULL,
    file_sha256         CHAR(64)     NOT NULL,
    file_size_bytes     INT UNSIGNED NOT NULL,
    row_count           INT UNSIGNED NOT NULL DEFAULT 0,
    valid_count         INT UNSIGNED NOT NULL DEFAULT 0,
    error_count         INT UNSIGNED NOT NULL DEFAULT 0,
    duplicate_count     INT UNSIGNED NOT NULL DEFAULT 0,
    locked_period_count INT UNSIGNED NOT NULL DEFAULT 0,
    total_amount_paise  BIGINT       NOT NULL DEFAULT 0,
    status              ENUM('previewed','imported','undone','discarded') NOT NULL DEFAULT 'previewed',
    created_by          VARCHAR(64)  NOT NULL,
    created_unix        BIGINT UNSIGNED NOT NULL,
    confirmed_unix      BIGINT UNSIGNED NULL,
    undone_by           VARCHAR(64)  NULL,
    undone_unix         BIGINT UNSIGNED NULL,
    undo_reason         VARCHAR(300) NOT NULL DEFAULT '',
    PRIMARY KEY (id),
    KEY idx_xl_batches_outlet (outlet_id, created_unix),
    CONSTRAINT chk_xl_file_size CHECK (file_size_bytes > 0 AND file_size_bytes <= 5242880),
    CONSTRAINT chk_xl_row_cap CHECK (row_count <= 2000)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS excel_import_rows (
    id               BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    batch_id         VARCHAR(64)     NOT NULL,
    row_number       INT UNSIGNED    NOT NULL,
    fields_json      JSON            NOT NULL,
    amount_paise     BIGINT          NOT NULL DEFAULT 0,
    errors_json      JSON            NOT NULL,
    is_duplicate     TINYINT(1)      NOT NULL DEFAULT 0,
    is_period_locked TINYINT(1)      NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    KEY idx_xl_rows_batch (batch_id, row_number),
    CONSTRAINT fk_xl_rows_batch FOREIGN KEY (batch_id) REFERENCES excel_import_batches(id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

DELIMITER //
CREATE TRIGGER trg_xl_batches_no_delete
BEFORE DELETE ON excel_import_batches
FOR EACH ROW
BEGIN
    SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'BHOJANTRA_HARD_DELETE_FORBIDDEN: excel_import_batches';
END//
DELIMITER ;
