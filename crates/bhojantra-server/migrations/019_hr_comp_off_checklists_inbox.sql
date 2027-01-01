-- =============================================================================
-- BHOJANTRA Migration 019: HR Comp-Off Ledger, Boarding Checklists & Outlets
-- =============================================================================

CREATE TABLE IF NOT EXISTS hr_comp_off_ledger (
    id           VARCHAR(64)  NOT NULL,
    employee_id  VARCHAR(64)  NOT NULL,
    outlet_id    VARCHAR(48)  NOT NULL,
    days_delta   INT          NOT NULL,
    reason       VARCHAR(160) NOT NULL DEFAULT '',
    expiry_date  DATE         NOT NULL,
    actor_id     VARCHAR(64)  NOT NULL,
    created_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_comp_off_emp (employee_id, expiry_date)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS hr_boarding_checklists (
    id          BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    emp_id      VARCHAR(64)  NOT NULL,
    kind        ENUM('onboarding','separation') NOT NULL,
    title       VARCHAR(120) NOT NULL,
    mandatory   TINYINT(1)   NOT NULL DEFAULT 1,
    completed   TINYINT(1)   NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    KEY idx_boarding_emp (emp_id, kind)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
