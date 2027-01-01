-- =============================================================================
-- BHOJANTRA Migration 066: Per-User UI Preferences & Liquid Glass Theme Tokens
-- Features #81 (App Screens) & #82 (Coffee and Cream Glass-Style Design)
-- =============================================================================

CREATE TABLE IF NOT EXISTS user_ui_preferences (
    user_id             VARCHAR(64) NOT NULL,
    theme_mode          ENUM('dark','light') NOT NULL DEFAULT 'dark',
    glass_intensity_pct TINYINT UNSIGNED NOT NULL DEFAULT 80,
    reduced_motion      TINYINT(1)  NOT NULL DEFAULT 0,
    font_family         VARCHAR(48) NOT NULL DEFAULT 'Times New Roman',
    language            ENUM('en','hi','hinglish') NOT NULL DEFAULT 'en',
    pinned_screens_json JSON        NOT NULL,
    updated_unix        BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (user_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
