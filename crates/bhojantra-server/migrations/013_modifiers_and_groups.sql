-- =============================================================================
-- BHOJANTRA Migration 013: Modifiers (Add-ons), Groups & Item Attachments
-- Pure integer paise & milli-units, InnoDB/utf8mb4.
-- =============================================================================

CREATE TABLE IF NOT EXISTS modifiers (
    id             VARCHAR(64)  NOT NULL,
    outlet_id      VARCHAR(48)  NOT NULL,
    category_id    VARCHAR(64)  NULL,
    name           VARCHAR(80)  NOT NULL,
    price_paise    BIGINT       NOT NULL DEFAULT 0,
    cost_paise     BIGINT       NOT NULL DEFAULT 0,
    kitchen_note   VARCHAR(120) NOT NULL DEFAULT '',
    is_default     TINYINT(1)   NOT NULL DEFAULT 0,
    sort_order     INT          NOT NULL DEFAULT 0,
    allergens_json JSON         NULL,
    active         TINYINT(1)   NOT NULL DEFAULT 1,
    updated_unix   BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    KEY idx_modifiers_outlet (outlet_id, active, sort_order),
    CONSTRAINT chk_modifier_nonneg CHECK (price_paise >= 0 AND cost_paise >= 0)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS modifier_ingredients (
    modifier_id   VARCHAR(64) NOT NULL,
    ingredient_id VARCHAR(64) NOT NULL,
    qty_milli     BIGINT      NOT NULL,
    PRIMARY KEY (modifier_id, ingredient_id),
    CONSTRAINT fk_mod_ing_mod FOREIGN KEY (modifier_id) REFERENCES modifiers(id) ON DELETE CASCADE,
    CONSTRAINT chk_mod_ing_qty CHECK (qty_milli > 0)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS modifier_groups (
    id           VARCHAR(64) NOT NULL,
    outlet_id    VARCHAR(48) NOT NULL,
    name         VARCHAR(80) NOT NULL,
    is_required  TINYINT(1)  NOT NULL DEFAULT 0,
    min_select   INT UNSIGNED NOT NULL DEFAULT 0,
    max_select   INT UNSIGNED NOT NULL DEFAULT 1,
    sort_order   INT         NOT NULL DEFAULT 0,
    active       TINYINT(1)  NOT NULL DEFAULT 1,
    updated_unix BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    KEY idx_mg_outlet (outlet_id, active, sort_order),
    CONSTRAINT chk_mg_bounds CHECK (max_select >= min_select AND (is_required = 0 OR max_select >= 1))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS menu_item_modifier_groups (
    menu_item_id VARCHAR(64) NOT NULL,
    group_id     VARCHAR(64) NOT NULL,
    sort_order   INT         NOT NULL DEFAULT 0,
    PRIMARY KEY (menu_item_id, group_id),
    CONSTRAINT fk_mimg_group FOREIGN KEY (group_id) REFERENCES modifier_groups(id) ON DELETE RESTRICT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
