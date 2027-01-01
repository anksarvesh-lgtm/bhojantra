-- =============================================================================
-- BHOJANTRA Migration 059: Salary Advances, Slips, Appraisals & Boarding
-- Features #59 (Payroll w/ Advances & TDS), #60 (Gratuity/Review/Checklists), #61 (Attendance)
-- =============================================================================

CREATE TABLE IF NOT EXISTS hr_salary_advances (
    id              VARCHAR(64)  NOT NULL,
    employee_id     VARCHAR(64)  NOT NULL,
    outlet_id       VARCHAR(48)  NOT NULL,
    amount_paise    BIGINT       NOT NULL,
    recovered_paise BIGINT       NOT NULL DEFAULT 0,
    reason          VARCHAR(160) NOT NULL DEFAULT '',
    journal_id      VARCHAR(64)  NULL,
    issued_by       VARCHAR(64)  NOT NULL,
    created_unix    BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_adv_emp (employee_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS hr_salary_slips (
    run_id                  VARCHAR(64) NOT NULL,
    employee_id             VARCHAR(64) NOT NULL,
    outlet_id               VARCHAR(48) NOT NULL,
    month_key               CHAR(7)     NOT NULL,
    gross_paise             BIGINT      NOT NULL,
    deductions_paise        BIGINT      NOT NULL,
    advance_deducted_paise  BIGINT      NOT NULL,
    remaining_advance_paise BIGINT      NOT NULL,
    tds_paise               BIGINT      NOT NULL,
    net_pay_paise           BIGINT      NOT NULL,
    PRIMARY KEY (run_id, employee_id),
    KEY idx_slip_emp_month (employee_id, month_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS hr_appraisals (
    id           VARCHAR(64)  NOT NULL,
    employee_id  VARCHAR(64)  NOT NULL,
    outlet_id    VARCHAR(48)  NOT NULL,
    period       VARCHAR(24)  NOT NULL,
    score_x100   BIGINT       NOT NULL,
    rating       VARCHAR(24)  NOT NULL,
    goals_json   JSON         NOT NULL,
    notes        VARCHAR(300) NOT NULL DEFAULT '',
    reviewer_id  VARCHAR(64)  NOT NULL,
    created_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (id),
    KEY idx_apr_emp (employee_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS hr_boarding_checklists (
    kind            ENUM('onboarding','separation') NOT NULL,
    emp_id          VARCHAR(64) NOT NULL,
    activities_json JSON        NOT NULL,
    PRIMARY KEY (kind, emp_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
