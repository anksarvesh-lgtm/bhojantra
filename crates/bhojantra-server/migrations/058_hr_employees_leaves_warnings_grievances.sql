-- =============================================================================
-- BHOJANTRA Migration 058: Employee Metadata, Warning Acks & Grievance Details
-- Features #56 (Employees), #57 (Leaves), #58 (Warnings & Grievances)
-- =============================================================================

CREATE TABLE IF NOT EXISTS hr_employee_meta (
    employee_id       VARCHAR(64)  NOT NULL,
    department        VARCHAR(48)  NOT NULL DEFAULT 'Operations',
    phone             VARCHAR(24)  NOT NULL DEFAULT '',
    email             VARCHAR(120) NOT NULL DEFAULT '',
    joining_date      DATE         NULL,
    emergency_contact VARCHAR(80)  NOT NULL DEFAULT '',
    bank_last4        CHAR(4)      NOT NULL DEFAULT '',
    updated_unix      BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (employee_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS hr_warning_acks (
    warning_id        VARCHAR(64) NOT NULL,
    acknowledged      TINYINT(1)  NOT NULL DEFAULT 1,
    acknowledged_by   VARCHAR(64) NOT NULL,
    acknowledged_unix BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (warning_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS hr_grievance_meta (
    grievance_id        VARCHAR(64)  NOT NULL,
    category            VARCHAR(40)  NOT NULL DEFAULT 'workplace',
    description         VARCHAR(600) NOT NULL DEFAULT '',
    against_employee_id VARCHAR(64)  NOT NULL DEFAULT '',
    raised_by_user_id   VARCHAR(64)  NOT NULL,
    resolved_by         VARCHAR(64)  NULL,
    resolution_date     DATE         NULL,
    updated_unix        BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (grievance_id),
    KEY idx_griev_against (against_employee_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
