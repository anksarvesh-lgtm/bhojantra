-- =============================================================================
-- BHOJANTRA Migration 063: Desktop Messaging Replay FIFO & Bill History View
-- Features #71 (Secure Gateway), #72 (Chat Handover), #73 (PDF Bill Delivery)
-- Note: Desktop-only; excluded on Android by design.
-- =============================================================================

CREATE TABLE IF NOT EXISTS messaging_processed_events (
    seq             BIGINT UNSIGNED NOT NULL AUTO_INCREMENT,
    idempotency_key VARCHAR(128)    NOT NULL,
    received_unix   BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (seq),
    UNIQUE KEY uq_msg_idem (idempotency_key)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
