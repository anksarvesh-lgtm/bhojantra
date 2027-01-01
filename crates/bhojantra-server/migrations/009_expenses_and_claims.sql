-- =============================================================================
-- BHOJANTRA Migration 009: Expense Types, Expense Claims & Approval Ledger
-- Pure integer paise only, InnoDB/utf8mb4, idempotent client_request_id,
-- strict immutability once approved or rejected (use reversal entries instead).
-- =============================================================================

CREATE TABLE IF NOT EXISTS expense_types (
    id           VARCHAR(48)  NOT NULL,
    title        VARCHAR(80)  NOT NULL,
    active       TINYINT(1)   NOT NULL DEFAULT 1,
    created_unix BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    UNIQUE KEY uq_expense_types_title (title)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS expenses (
    id                      VARCHAR(48)  NOT NULL,
    outlet_id               VARCHAR(48)  NOT NULL,
    expense_type_id         VARCHAR(48)  NOT NULL,
    category                VARCHAR(64)  NOT NULL,
    title                   VARCHAR(120) NOT NULL,
    paid_to                 VARCHAR(120) NOT NULL DEFAULT '',
    description             VARCHAR(300) NOT NULL DEFAULT '',
    receipt_ref             VARCHAR(80)  NOT NULL DEFAULT '',
    expense_date            DATE         NOT NULL,
    amount_paise            BIGINT       NOT NULL,
    sanctioned_amount_paise BIGINT       NOT NULL,
    reimbursed_paise        BIGINT       NOT NULL DEFAULT 0,
    paid_from_cash          TINYINT(1)   NOT NULL DEFAULT 0,
    mode_of_payment         VARCHAR(24)  NOT NULL DEFAULT 'bank',
    employee_id             VARCHAR(48)  NULL,
    department              VARCHAR(64)  NOT NULL DEFAULT 'Operations',
    cost_center             VARCHAR(64)  NOT NULL DEFAULT '',
    client_request_id       VARCHAR(80)  NULL,
    status                  ENUM('pending','approved','rejected') NOT NULL DEFAULT 'pending',
    paid_status             ENUM('pending','unpaid','partial','paid','rejected') NOT NULL DEFAULT 'pending',
    created_by              VARCHAR(64)  NOT NULL,
    decided_by              VARCHAR(64)  NULL,
    decided_unix            BIGINT UNSIGNED NULL,
    decision_note           VARCHAR(300) NOT NULL DEFAULT '',
    is_imported             TINYINT(1)   NOT NULL DEFAULT 0,
    import_batch_id         VARCHAR(64)  NULL,
    created_unix            BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    UNIQUE KEY uq_expenses_client_req (client_request_id),
    KEY idx_expenses_outlet_date (outlet_id, expense_date, status),
    KEY idx_expenses_type (expense_type_id),
    KEY idx_expenses_creator (created_by, created_unix),
    CONSTRAINT fk_expenses_type FOREIGN KEY (expense_type_id) REFERENCES expense_types(id),
    CONSTRAINT chk_expenses_amount_pos CHECK (amount_paise > 0),
    CONSTRAINT chk_expenses_sanctioned_bounds CHECK (sanctioned_amount_paise >= 0 AND sanctioned_amount_paise <= amount_paise)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

DELIMITER //
CREATE TRIGGER trg_expenses_no_delete_decided
BEFORE DELETE ON expenses
FOR EACH ROW
BEGIN
    IF OLD.status <> 'pending' THEN
        SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'BHOJANTRA_EXPENSE_IMMUTABLE: decided expenses cannot be deleted';
    END IF;
END//

CREATE TRIGGER trg_expenses_no_edit_decided
BEFORE UPDATE ON expenses
FOR EACH ROW
BEGIN
    IF OLD.status <> 'pending' AND (
        OLD.amount_paise <> NEW.amount_paise OR
        OLD.sanctioned_amount_paise <> NEW.sanctioned_amount_paise OR
        OLD.expense_date <> NEW.expense_date OR
        OLD.outlet_id <> NEW.outlet_id OR
        OLD.expense_type_id <> NEW.expense_type_id OR
        OLD.status <> NEW.status
    ) THEN
        SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'BHOJANTRA_EXPENSE_IMMUTABLE: core fields of decided expenses cannot be modified';
    END IF;
END//
DELIMITER ;
