-- =============================================================================
-- BHOJANTRA Migration 011: Menu Categories (Hierarchy, Ordering, Display Meta)
-- =============================================================================

CREATE TABLE IF NOT EXISTS menu_categories (
    id           VARCHAR(64)  NOT NULL,
    outlet_id    VARCHAR(48)  NOT NULL,
    name         VARCHAR(80)  NOT NULL,
    slug         VARCHAR(96)  NOT NULL,
    description  VARCHAR(240) NOT NULL DEFAULT '',
    icon         VARCHAR(48)  NOT NULL DEFAULT '',
    image_url    VARCHAR(256) NOT NULL DEFAULT '',
    color_hex    VARCHAR(7)   NOT NULL DEFAULT '',
    parent_id    VARCHAR(64)  NULL,
    course_hint  VARCHAR(32)  NOT NULL DEFAULT '',
    sort_order   INT          NOT NULL DEFAULT 0,
    active       TINYINT(1)   NOT NULL DEFAULT 1,
    updated_unix BIGINT UNSIGNED NOT NULL DEFAULT 0,
    PRIMARY KEY (id),
    UNIQUE KEY uq_menu_cat_outlet_name (outlet_id, name),
    UNIQUE KEY uq_menu_cat_outlet_slug (outlet_id, slug),
    KEY idx_menu_cat_parent (parent_id),
    KEY idx_menu_cat_sort (outlet_id, sort_order, name),
    CONSTRAINT fk_menu_cat_parent FOREIGN KEY (parent_id) REFERENCES menu_categories(id) ON DELETE SET NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_unicode_ci;
