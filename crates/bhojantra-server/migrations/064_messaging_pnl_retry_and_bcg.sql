-- =============================================================================
-- BHOJANTRA Migration 064: Outbox Status Discard & BCG Date Index
-- Features #74 (Nightly P&L), #75 (Retry/DLQ), #76 (Dish BCG Analysis)
-- =============================================================================

ALTER TABLE messaging_outbox
    MODIFY COLUMN status ENUM('queued','sent','failed','dead_letter','discarded') NOT NULL DEFAULT 'queued';
