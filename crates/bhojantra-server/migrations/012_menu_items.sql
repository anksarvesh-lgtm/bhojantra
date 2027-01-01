-- =============================================================================
-- BHOJANTRA Migration 012: Menu Items, Variants & Recipe Ingredient Links
-- Pure integer paise & milli-units, InnoDB/utf8mb4.
-- =============================================================================

CREATE TABLE IF NOT EXISTS menu_items (
    id                        VARCHAR(64)  NOT NULL,
    outlet_id                 VARCHAR(48)  NOT NULL,
    category_id               VARCHAR(64)  NOT NULL,
    sku                       VARCHAR(48)  NOT NULL,
    name                      VARCHAR(120) NOT NULL,
    hsn_sac                   VARCHAR(16)  NOT NULL DEFAULT '996331',
    price_paise               BIGINT       NOT NULL,
    cost_paise                BIGINT       NOT NULL DEFAULT 0,
    tax_bps                   INT          NOT NULL DEFAULT 500,
    station                   VARCHAR(32)  NOT NULL DEFAULT 'hot',
    available                 TINYINT(1)   NOT NULL DEFAULT 1,
    description               VARCHAR(300) NOT NULL DEFAULT '',
    image_url                 VARCHAR(256) NOT NULL DEFAULT '',
    is_veg                    TINYINT(1)   NOT NULL DEFAULT 1,
    is_bar_type               TINYINT(1)   NOT NULL DEFAULT 0,
    spice_level               ENUM('NONE','MILD','MEDIUM','HOT') NOT NULL DEFAULT 'NONE',
    prep_time_minutes         SMALLINT UNSIGNED NOT NULL DEFAULT 0,
    calories                  INT UNSIGNED NOT NULL DEFAULT 0,
    half_price_paise          BIGINT       NULL,
    sold_by_weight            TINYINT(1)   NOT NULL DEFAULT 0,
    weight_price_per_kg_paise BIGINT       NULL,
    is_combo                  TINYINT(1)   NOT NULL DEFAULT 0,
    allergens_json            JSON         NULL,
    modifier_group_ids_json   JSON         NULL,
    expiry_date               DATE         NULL,
    available_from            CHAR(5)      NULL,
    available_to              CHAR(5)      NULL,
    paused_until_unix         BIGINT UNSIGNED NULL,
    course_hint               VARCHAR(32)  NOT NULL DEFAULT '',
    sort_order                INT          NOT NULL DEFAULT 0,
    updated_unix              BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    UNIQUE KEY uq_menu_item_outlet_name (outlet_id, name),
    UNIQUE KEY uq_menu_item_outlet_sku (outlet_id, sku),
    KEY idx_menu_item_cat (outlet_id, category_id, sort_order),
    CONSTRAINT chk_menu_item_price CHECK (price_paise > 0 AND cost_paise >= 0),
    CONSTRAINT chk_menu_item_tax CHECK (tax_bps >= 0 AND tax_bps <= 2800)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS menu_item_variants (
    id           VARCHAR(64) NOT NULL,
    menu_item_id VARCHAR(64) NOT NULL,
    name         VARCHAR(64) NOT NULL,
    sku          VARCHAR(48) NOT NULL,
    price_paise  BIGINT      NOT NULL,
    cost_paise   BIGINT      NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    KEY idx_variant_item (menu_item_id),
    CONSTRAINT fk_variant_item FOREIGN KEY (menu_item_id) REFERENCES menu_items(id) ON DELETE CASCADE
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;

CREATE TABLE IF NOT EXISTS menu_item_recipes (
    menu_item_id  VARCHAR(64) NOT NULL,
    ingredient_id VARCHAR(64) NOT NULL,
    qty_milli     BIGINT      NOT NULL,
    PRIMARY KEY (menu_item_id, ingredient_id),
    CONSTRAINT fk_recipe_item FOREIGN KEY (menu_item_id) REFERENCES menu_items(id) ON DELETE CASCADE,
    CONSTRAINT chk_recipe_qty CHECK (qty_milli > 0)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
