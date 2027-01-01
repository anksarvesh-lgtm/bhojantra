//! Menu Catalog & Branch QR Menu (strictly separated sections):
//! - `render_menu_only`: pure Menu Catalog with role-wise controls
//!   (Manager/Admin/Owner/Founder can add/edit items, details, images & prices;
//!    Cashier/Biller/Order Taker can toggle everyday availability anytime).
//! - `render_qr_only`: dedicated Branch/Outlet QR Menu generator, copy link,
//!   PNG/SVG download, localhost test server, and WhatsApp in-chat ordering link.
//! - `render`: unified 2-tab wrapper (`Menu Catalog` | `Branch QR Menu`) for mobile/shared callers.

use crate::theme::{Palette, R_MD, R_SM};
use crate::widgets::{
    btn_primary, btn_secondary, chip_tab, glass_card, modal_backdrop, pill, responsive_row,
    section_header, PillTone,
};
use bhojantra_core::math::format_money;
use bhojantra_core::qr::{encode_qr_h, render_branded_qr_svg, QR_QUIET_MODULES};
use bhojantra_core::{AppState, Product, TaxRule, ToastKind};
use egui::{
    vec2, Color32, ColorImage, CornerRadius, Frame, Margin, RichText, Stroke,
    TextureHandle, TextureOptions, Ui,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

struct QrMenuDraft {
    base_url: String,
    selected_outlet_id: String,
    selected_table_id: Option<i64>,
    last_payload: String,
    last_saved_path: String,
    tex: Option<TextureHandle>,
}

fn qr_draft() -> &'static Mutex<QrMenuDraft> {
    static CELL: OnceLock<Mutex<QrMenuDraft>> = OnceLock::new();
    CELL.get_or_init(|| {
        Mutex::new(QrMenuDraft {
            base_url: "https://campuswalicoffee.com/order".to_owned(),
            selected_outlet_id: String::new(),
            selected_table_id: None,
            last_payload: String::new(),
            last_saved_path: String::new(),
            tex: None,
        })
    })
}

struct ItemEditorDraft {
    open: bool,
    id: i64, // 0 = create new
    name: String,
    description: String,
    sku: String,
    hsn_code: String,
    category_id: i64,
    price: String,
    cost: String,
    stock: String,
    gst_rate: String,
    image_path: String,
    is_veg: bool,
    is_bar_type: bool,
    is_bestseller: bool,
    available: bool,
    tint_rgb: [u8; 3],
}

impl Default for ItemEditorDraft {
    fn default() -> Self {
        Self {
            open: false,
            id: 0,
            name: String::new(),
            description: String::new(),
            sku: String::new(),
            hsn_code: "2101".to_owned(),
            category_id: 1,
            price: "60.00".to_owned(),
            cost: "20.00".to_owned(),
            stock: "50".to_owned(),
            gst_rate: "5".to_owned(),
            image_path: String::new(),
            is_veg: true,
            is_bar_type: false,
            is_bestseller: false,
            available: true,
            tint_rgb: [198, 92, 62],
        }
    }
}

fn editor_draft() -> &'static Mutex<ItemEditorDraft> {
    static CELL: OnceLock<Mutex<ItemEditorDraft>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(ItemEditorDraft::default()))
}

fn thumb_cache() -> &'static Mutex<HashMap<String, Option<TextureHandle>>> {
    static CELL: OnceLock<Mutex<HashMap<String, Option<TextureHandle>>>> = OnceLock::new();
    CELL.get_or_init(|| Mutex::new(HashMap::new()))
}

fn load_product_thumb(ctx: &egui::Context, path: &str) -> Option<TextureHandle> {
    let key = path.trim();
    if key.is_empty() {
        return None;
    }
    let mut cache = thumb_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = cache.get(key) {
        return cached.clone();
    }
    let handle = if Path::new(key).is_file() {
        image::open(key).ok().map(|img| {
            let thumb = img.thumbnail(112, 112).to_rgba8();
            let (w, h) = (thumb.width() as usize, thumb.height() as usize);
            let ci = ColorImage::from_rgba_unmultiplied([w, h], thumb.as_raw());
            ctx.load_texture(format!("prod_thumb_{key}"), ci, TextureOptions::LINEAR)
        })
    } else {
        None
    };
    cache.insert(key.to_owned(), handle.clone());
    handle
}

#[cfg(target_os = "macos")]
fn pick_image_file_native() -> Option<String> {
    let out = std::process::Command::new("osascript")
        .args([
            "-e",
            "POSIX path of (choose file with prompt \"Select Menu Item Image\" of type {\"public.image\"})",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

#[cfg(target_os = "windows")]
fn pick_image_file_native() -> Option<String> {
    use std::os::windows::process::CommandExt;
    let ps = "Add-Type -AssemblyName System.Windows.Forms; $f=New-Object System.Windows.Forms.OpenFileDialog; $f.Filter='Images|*.png;*.jpg;*.jpeg;*.webp;*.gif'; if($f.ShowDialog() -eq 'OK'){ $f.FileName }";
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", ps])
        .creation_flags(0x0800_0000)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn pick_image_file_native() -> Option<String> {
    None
}

fn downloads_target_dir() -> PathBuf {
    #[cfg(not(target_os = "android"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            let dl = PathBuf::from(&home).join("Downloads");
            if dl.is_dir() {
                return dl;
            }
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let dl = PathBuf::from(&profile).join("Downloads");
            if dl.is_dir() {
                return dl;
            }
        }
    }
    std::env::temp_dir().join(bhojantra_core::brand::EXPORT_DIR_NAME)
}

fn save_qr_file(filename: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let safe: String = filename
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if safe.is_empty() {
        return Err("Invalid QR filename".to_owned());
    }
    let dir = downloads_target_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create folder: {e}"))?;
    let path = dir.join(safe);
    std::fs::write(&path, bytes).map_err(|e| format!("Write failed: {e}"))?;
    Ok(path)
}

fn render_qr_png_bytes(payload: &str, target_px: u32) -> Result<Vec<u8>, String> {
    let qr = encode_qr_h(payload.as_bytes()).map_err(str::to_owned)?;
    let total_modules = (qr.size + QR_QUIET_MODULES * 2) as u32;
    let scale = (target_px / total_modules).max(4);
    let img_sz = total_modules * scale;
    let mut img = image::RgbaImage::from_pixel(img_sz, img_sz, image::Rgba([255, 255, 255, 255]));
    let dark = image::Rgba([0x3A, 0x1F, 0x14, 0xFF]);
    for y in 0..qr.size {
        for x in 0..qr.size {
            if qr.get(x, y) {
                let mx = (x + QR_QUIET_MODULES) as u32 * scale;
                let my = (y + QR_QUIET_MODULES) as u32 * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        img.put_pixel(mx + dx, my + dy, dark);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(out)
}

/// Shared 2-tab wrapper (`Menu Catalog` | `Branch QR Menu`) used on Android / legacy routes.
pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let tab_id = egui::Id::unique("catalog_split_tab");
    let mut tab: u8 = ui.ctx().data(|d| {
        d.get_temp::<u8>(tab_id).unwrap_or_else(|| {
            if std::env::var("BHOJANTRA_CATALOG_TAB").as_deref() == Ok("1") {
                1
            } else {
                0
            }
        })
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        if chip_tab(ui, "Menu Catalog", tab == 0, p).clicked() {
            tab = 0;
        }
        if chip_tab(ui, "Branch QR Menu", tab == 1, p).clicked() {
            tab = 1;
        }
    });
    ui.ctx().data_mut(|d| d.insert_temp(tab_id, tab));
    ui.add_space(10.0);
    if tab == 1 {
        render_qr_only(ui, state, p);
    } else {
        render_menu_only(ui, state, p);
    }
}

/// Pure **Menu Catalog** view (strictly menu items, details, images, prices & availability — NO QR section).
pub fn render_menu_only(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let can_edit = state.can_edit_menu_catalog();
    let can_avail = state.can_toggle_menu_availability();
    let role_pill = if can_edit {
        ("Manager/Admin: Full Edit", PillTone::Ok)
    } else if can_avail {
        ("Cashier/Biller: Availability Only", PillTone::Info)
    } else {
        ("View Only", PillTone::Neutral)
    };

    responsive_row(
        ui,
        700.0,
        360.0,
        |ui| {
            section_header(
                ui,
                "Menu Catalog",
                "Manage items, details, images, prices & live availability (auto-synced to QR & WhatsApp).",
                p,
            );
        },
        |ui| {
            pill(ui, role_pill.0, role_pill.1, p);
            if can_edit && btn_primary(ui, "+ Add Item", p, 32.0).clicked() {
                let mut ed = editor_draft().lock().unwrap_or_else(|e| e.into_inner());
                *ed = ItemEditorDraft::default();
                if let Some(first_cat) = state.categories.first() {
                    ed.category_id = first_cat.id;
                }
                ed.open = true;
            }
            if can_avail && btn_secondary(ui, "All Available Today", p, 32.0).clicked() {
                state.reset_all_menu_available_today();
            }
        },
    );

    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        ui.add(
            egui::TextEdit::singleline(&mut state.catalog_search)
                .hint_text("Search item name, SKU, HSN...")
                .desired_width(220.0)
                .margin(Margin::symmetric(10, 7)),
        );
        if chip_tab(ui, "All Categories", state.selected_category_id.is_none(), p).clicked() {
            state.selected_category_id = None;
        }
        for cat in &state.categories {
            if chip_tab(ui, &cat.name, state.selected_category_id == Some(cat.id), p).clicked() {
                state.selected_category_id = Some(cat.id);
            }
        }
    });

    ui.add_space(10.0);
    let q = state.catalog_search.trim().to_lowercase();
    let mut toggle_action: Option<(i64, bool)> = None;
    let mut bestseller_toggle: Option<i64> = None;
    let mut edit_item: Option<Product> = None;

    let visible: Vec<Product> = state
        .products
        .iter()
        .filter(|pr| state.selected_category_id.map_or(true, |cid| pr.category_id == cid))
        .filter(|pr| {
            q.is_empty()
                || pr.name.to_lowercase().contains(&q)
                || pr.sku.to_lowercase().contains(&q)
                || pr.hsn_code.to_lowercase().contains(&q)
        })
        .cloned()
        .collect();

    glass_card(ui, p, |ui| {
        if visible.is_empty() {
            ui.label(RichText::new("No matching menu items.").color(p.muted));
            return;
        }
        for pr in &visible {
            let margin = if pr.price > 0.0 {
                ((pr.price - pr.cost) / pr.price * 100.0).round()
            } else {
                0.0
            };
            let cat_name = state
                .categories
                .iter()
                .find(|c| c.id == pr.category_id)
                .map(|c| c.name.as_str())
                .unwrap_or("General");
            let thumb = load_product_thumb(ui.ctx(), &pr.image_path);

            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, if pr.available { p.line } else { p.bad.gamma_multiply(0.55) }))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    responsive_row(
                        ui,
                        560.0,
                        250.0,
                        |ui| {
                            ui.horizontal(|ui| {
                                if let Some(tex) = thumb.as_ref() {
                                    Frame::new()
                                        .corner_radius(CornerRadius::same(8))
                                        .stroke(Stroke::new(0.8, p.line))
                                        .show(ui, |ui| {
                                            ui.image((tex.id(), vec2(48.0, 48.0)));
                                        });
                                } else {
                                    let tint = Color32::from_rgb(pr.tint_rgb[0], pr.tint_rgb[1], pr.tint_rgb[2]);
                                    Frame::new()
                                        .fill(tint.gamma_multiply(0.28))
                                        .stroke(Stroke::new(0.8, tint.gamma_multiply(0.65)))
                                        .corner_radius(CornerRadius::same(8))
                                        .show(ui, |ui| {
                                            let (r, _) = ui.allocate_exact_size(vec2(48.0, 48.0), egui::Sense::hover());
                                            let init = pr.name.chars().next().unwrap_or('M').to_ascii_uppercase().to_string();
                                            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, init, crate::theme::bold_font(18.0), p.ink);
                                        });
                                }
                                ui.add_space(8.0);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = vec2(5.0, 3.0);
                                        ui.label(RichText::new(&pr.name).size(14.0).strong().color(p.ink));
                                        pill(ui, cat_name, PillTone::Neutral, p);
                                        pill(ui, if pr.is_bar_type { "BAR" } else { "KITCHEN" }, PillTone::Info, p);
                                        if pr.is_bestseller {
                                            pill(ui, "TOP", PillTone::Warn, p);
                                        }
                                        if !pr.available {
                                            pill(ui, "SOLD OUT", PillTone::Bad, p);
                                        }
                                    });
                                    if !pr.description.trim().is_empty() {
                                        ui.add(egui::Label::new(RichText::new(&pr.description).size(11.6).color(p.muted)).wrap());
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "{} · HSN {} · GST {:.0}% · Stock: {} · Cost {} · Margin {:.0}%",
                                            pr.sku,
                                            pr.hsn_code,
                                            pr.tax_rule.rate,
                                            pr.in_stock,
                                            format_money(pr.cost, &state.settings),
                                            margin
                                        ))
                                        .size(11.5)
                                        .color(p.muted),
                                    );
                                });
                            });
                        },
                        |ui| {
                            if can_edit && btn_secondary(ui, "Edit", p, 28.0).clicked() {
                                edit_item = Some(pr.clone());
                            }
                            if can_avail {
                                let lbl = if pr.available { "Available" } else { "Mark Available" };
                                if chip_tab(ui, lbl, pr.available, p).clicked() {
                                    toggle_action = Some((pr.id, !pr.available));
                                }
                            }
                            if can_edit && ui.small_button(if pr.is_bestseller { "Top ON" } else { "Top" }).clicked() {
                                bestseller_toggle = Some(pr.id);
                            }
                            ui.label(RichText::new(format_money(pr.price, &state.settings)).size(15.0).strong().color(p.coral_ink));
                        },
                    );
                });
            ui.add_space(6.0);
        }
    });

    if let Some((id, av)) = toggle_action {
        state.toggle_product_availability(id, av);
    }
    if let Some(id) = bestseller_toggle {
        if let Some(pr) = state.products.iter_mut().find(|p| p.id == id) {
            pr.is_bestseller = !pr.is_bestseller;
        }
    }
    if let Some(pr) = edit_item {
        let mut ed = editor_draft().lock().unwrap_or_else(|e| e.into_inner());
        *ed = ItemEditorDraft {
            open: true,
            id: pr.id,
            name: pr.name,
            description: pr.description,
            sku: pr.sku,
            hsn_code: pr.hsn_code,
            category_id: pr.category_id,
            price: format!("{:.2}", pr.price),
            cost: format!("{:.2}", pr.cost),
            stock: pr.in_stock.to_string(),
            gst_rate: format!("{:.0}", pr.tax_rule.rate),
            image_path: pr.image_path,
            is_veg: pr.is_veg,
            is_bar_type: pr.is_bar_type,
            is_bestseller: pr.is_bestseller,
            available: pr.available,
            tint_rgb: pr.tint_rgb,
        };
    }

    render_item_editor_modal(ui.ctx(), state, p);
}

fn render_item_editor_modal(ctx: &egui::Context, state: &mut AppState, p: &Palette) {
    let is_open = editor_draft().lock().unwrap_or_else(|e| e.into_inner()).open;
    if !is_open || !state.can_edit_menu_catalog() {
        return;
    }

    let mut save_product: Option<Product> = None;
    let mut close_now = false;
    let categories = state.categories.clone();

    modal_backdrop(ctx, "catalog_item_editor_modal", 560.0, p, |ui| {
        let mut ed = editor_draft().lock().unwrap_or_else(|e| e.into_inner());
        let title = if ed.id == 0 { "Add Menu Item" } else { "Edit Menu Item" };
        responsive_row(
            ui,
            340.0,
            90.0,
            |ui| {
                ui.label(RichText::new(title).size(18.0).strong().color(p.ink));
                ui.label(RichText::new("Manager / Admin — details, image & pricing auto-sync to QR & WhatsApp.").size(11.6).color(p.muted));
            },
            |ui| {
                if btn_secondary(ui, "Close", p, 28.0).clicked() {
                    close_now = true;
                }
            },
        );
        ui.add_space(10.0);

        ui.label(RichText::new("Item Name *").size(11.5).strong().color(p.muted));
        ui.add(egui::TextEdit::singleline(&mut ed.name).hint_text("e.g. Hazelnut Cold Coffee").desired_width(f32::INFINITY).margin(Margin::symmetric(10, 6)));
        ui.add_space(5.0);

        ui.label(RichText::new("Description").size(11.5).strong().color(p.muted));
        ui.add(egui::TextEdit::multiline(&mut ed.description).desired_rows(2).desired_width(f32::INFINITY).hint_text("Ingredients, spice level, size note..."));
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            ui.vertical(|ui| {
                ui.label(RichText::new("Category").size(11.2).color(p.muted));
                let cur_cat = categories.iter().find(|c| c.id == ed.category_id).map(|c| c.name.as_str()).unwrap_or("Select");
                egui::ComboBox::from_id_salt("item_ed_cat")
                    .selected_text(cur_cat)
                    .show_ui(ui, |ui| {
                        for c in &categories {
                            ui.selectable_value(&mut ed.category_id, c.id, &c.name);
                        }
                    });
            });
            ui.vertical(|ui| {
                ui.label(RichText::new("Price (₹)").size(11.2).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut ed.price).desired_width(86.0).margin(Margin::symmetric(8, 5)));
            });
            ui.vertical(|ui| {
                ui.label(RichText::new("Cost (₹)").size(11.2).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut ed.cost).desired_width(86.0).margin(Margin::symmetric(8, 5)));
            });
            ui.vertical(|ui| {
                ui.label(RichText::new("GST %").size(11.2).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut ed.gst_rate).desired_width(58.0).margin(Margin::symmetric(8, 5)));
            });
            ui.vertical(|ui| {
                ui.label(RichText::new("Stock").size(11.2).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut ed.stock).desired_width(64.0).margin(Margin::symmetric(8, 5)));
            });
        });
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            ui.vertical(|ui| {
                ui.label(RichText::new("SKU").size(11.2).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut ed.sku).desired_width(120.0).margin(Margin::symmetric(8, 5)));
            });
            ui.vertical(|ui| {
                ui.label(RichText::new("HSN Code").size(11.2).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut ed.hsn_code).desired_width(96.0).margin(Margin::symmetric(8, 5)));
            });
        });
        ui.add_space(8.0);

        // Item Image picker + live preview
        ui.label(RichText::new("Item Image (PNG / JPG / GIF)").size(11.5).strong().color(p.muted));
        ui.horizontal(|ui| {
            if let Some(tex) = load_product_thumb(ctx, &ed.image_path) {
                ui.image((tex.id(), vec2(52.0, 52.0)));
            }
            ui.add(
                egui::TextEdit::singleline(&mut ed.image_path)
                    .hint_text("/path/to/photo.jpg")
                    .desired_width((ui.available_width() - 126.0).max(120.0))
                    .margin(Margin::symmetric(8, 5)),
            );
            if btn_secondary(ui, "Browse...", p, 28.0).clicked() {
                if let Some(path) = pick_image_file_native() {
                    ed.image_path = path;
                }
            }
        });
        ui.add_space(8.0);

        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut ed.is_veg, "Pure Veg");
            ui.checkbox(&mut ed.is_bar_type, "Bar Station");
            ui.checkbox(&mut ed.is_bestseller, "Bestseller");
            ui.checkbox(&mut ed.available, "Available Now");
        });
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            if btn_primary(ui, if ed.id == 0 { "Add Item" } else { "Save Changes" }, p, 34.0).clicked() {
                let price = ed.price.trim().parse::<f64>().unwrap_or(0.0);
                let cost = ed.cost.trim().parse::<f64>().unwrap_or(0.0);
                let stock = ed.stock.trim().parse::<i32>().unwrap_or(50);
                let rate = ed.gst_rate.trim().parse::<f64>().unwrap_or(5.0).clamp(0.0, 28.0);
                let existing = state.products.iter().find(|pr| pr.id == ed.id);
                save_product = Some(Product {
                    id: ed.id,
                    uuid: existing.map(|e| e.uuid.clone()).unwrap_or_default(),
                    sku: ed.sku.clone(),
                    hsn_code: ed.hsn_code.clone(),
                    category_id: ed.category_id,
                    name: ed.name.clone(),
                    description: ed.description.clone(),
                    price,
                    cost,
                    is_veg: ed.is_veg,
                    is_bar_type: ed.is_bar_type,
                    is_bestseller: ed.is_bestseller,
                    available: ed.available,
                    in_stock: stock,
                    image_path: ed.image_path.clone(),
                    tax_rule: TaxRule {
                        id: if rate > 0.0 { 1 } else { 0 },
                        title: if rate > 0.0 { format!("GST {rate:.0}%") } else { "Non-GST".into() },
                        rate,
                        is_vat: rate > 0.0,
                        is_fixed: false,
                        is_included: false,
                    },
                    variants: existing.map(|e| e.variants.clone()).unwrap_or_default(),
                    modifiers: existing.map(|e| e.modifiers.clone()).unwrap_or_default(),
                    tint_rgb: ed.tint_rgb,
                });
            }
            if btn_secondary(ui, "Cancel", p, 34.0).clicked() {
                close_now = true;
            }
        });
    });

    if let Some(prod) = save_product {
        if state.upsert_menu_item(prod) {
            close_now = true;
        }
    }
    if close_now {
        editor_draft().lock().unwrap_or_else(|e| e.into_inner()).open = false;
    }
}

/// Separate dedicated **Branch QR Menu** section (per-branch QR code, geofence summary, copy & PNG/SVG download).
pub fn render_qr_only(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    section_header(
        ui,
        "Branch QR Menu & WhatsApp Ordering",
        "Dedicated outlet QR generator, link copy, PNG/SVG downloads, and in-chat WhatsApp ordering.",
        p,
    );
    ui.add_space(10.0);

    let outlets = state.outlets.clone();
    let active_oid = state.active_outlet().map(|o| o.id.clone()).unwrap_or_default();
    let mut toast_to_push: Option<(ToastKind, String)> = None;

    {
        let mut d = qr_draft().lock().unwrap_or_else(|e| e.into_inner());
        if d.selected_outlet_id.is_empty() || !outlets.iter().any(|o| o.id == d.selected_outlet_id) {
            d.selected_outlet_id = active_oid;
        }
        let branch = outlets.iter().find(|o| o.id == d.selected_outlet_id).or_else(|| outlets.first());
        let outlet_code = branch.map(|o| o.code.clone()).unwrap_or_else(|| "BJ-01".to_owned());
        let outlet_name = branch.map(|o| o.name.clone()).unwrap_or_else(|| "Main Branch".to_owned());
        let outlet_geo = branch.map(|o| format!("{:.5}, {:.5} · {:.0} m range", o.lat, o.lng, o.geofence_radius_m)).unwrap_or_default();
        let tables: Vec<(i64, String)> = state
            .tables
            .iter()
            .filter(|t| branch.map_or(true, |b| t.outlet_id == b.id))
            .map(|t| (t.id, t.title.clone()))
            .collect();

        // Branch selector card (locked to assigned branch for 1-branch staff!)
        let can_multi = state.can_manage_multiple_outlets();
        if !can_multi {
            d.selected_outlet_id = state.assigned_outlet_id.clone();
        }
        glass_card(ui, p, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                ui.label(
                    RichText::new(if can_multi { "Select Branch:" } else { "Branch (1-Branch Limit):" })
                        .size(12.5)
                        .strong()
                        .color(p.muted),
                );
                for out in &outlets {
                    if !can_multi && out.id != state.assigned_outlet_id {
                        continue;
                    }
                    let lbl = format!("{} · {}", out.code, out.city);
                    if chip_tab(ui, &lbl, d.selected_outlet_id == out.id, p).clicked() && can_multi {
                        d.selected_outlet_id = out.id.clone();
                        d.selected_table_id = None;
                    }
                }
            });
            ui.add_space(4.0);
            ui.label(RichText::new(format!("{outlet_name} · GPS Geofence: {outlet_geo}")).size(11.8).color(p.muted));
        });
        ui.add_space(10.0);

        let base = d.base_url.trim().trim_end_matches('/').to_owned();
        let ordering_url = if base.starts_with("https://wa.me/") || base.starts_with("http://wa.me/") {
            base
        } else if let Some(tid) = d.selected_table_id {
            format!("{base}?o={outlet_code}&t={tid}")
        } else {
            format!("{base}?o={outlet_code}")
        };

        let encode_res = encode_qr_h(ordering_url.as_bytes());
        if d.last_payload != ordering_url || d.tex.is_none() {
            d.last_payload = ordering_url.clone();
            if let Ok(qr) = &encode_res {
                let total = qr.size + QR_QUIET_MODULES * 2;
                let px_scale = (240 / total).max(3);
                let side = total * px_scale;
                let mut pixels = vec![Color32::WHITE; side * side];
                let dark = Color32::from_rgb(0x3A, 0x1F, 0x14);
                for y in 0..qr.size {
                    for x in 0..qr.size {
                        if qr.get(x, y) {
                            let mx = (x + QR_QUIET_MODULES) * px_scale;
                            let my = (y + QR_QUIET_MODULES) * px_scale;
                            for dy in 0..px_scale {
                                for dx in 0..px_scale {
                                    pixels[(my + dy) * side + (mx + dx)] = dark;
                                }
                            }
                        }
                    }
                }
                let ci = ColorImage::new([side, side], pixels);
                d.tex = Some(ui.ctx().load_texture("menu_qr_preview", ci, TextureOptions::NEAREST));
            } else {
                d.tex = None;
            }
        }

        glass_card(ui, p, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                if let Some(tex) = d.tex.as_ref() {
                    Frame::new()
                        .fill(Color32::WHITE)
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(10))
                        .show(ui, |ui| {
                            ui.image((tex.id(), vec2(156.0, 156.0)));
                        });
                } else {
                    Frame::new()
                        .fill(p.bad_bg)
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_min_size(vec2(136.0, 136.0));
                            ui.label(RichText::new("URL too long\nfor QR Level H").size(11.5).color(p.bad));
                        });
                }

                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("QR Menu · {outlet_code}")).size(16.0).strong().color(p.ink));
                        pill(ui, "EC LEVEL H", PillTone::Ok, p);
                        pill(ui, "LIVE SYNC", PillTone::Info, p);
                    });
                    ui.label(
                        RichText::new("Menu items & availability sync automatically. WhatsApp orders run in-chat with clickable polls + location check (no external link needed).")
                            .size(12.0)
                            .color(p.muted),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Preset:").size(12.0).color(p.muted));
                        if chip_tab(ui, "Live Domain", d.base_url.starts_with("https://campuswalicoffee.com"), p).clicked() {
                            d.base_url = "https://campuswalicoffee.com/order".to_owned();
                        }
                        #[cfg(not(target_os = "android"))]
                        if chip_tab(ui, "Localhost Test", d.base_url.starts_with("http://127.0.0.1:"), p).clicked() {
                            let url = crate::local_menu_server::active_url(&outlet_code, None);
                            d.base_url = url.split('?').next().unwrap_or(&url).to_owned();
                            toast_to_push = Some((ToastKind::Info, format!("Local QR ordering server running at {url}")));
                        }
                        let wa_url = {
                            #[cfg(not(target_os = "android"))]
                            { crate::openwa_bridge::whatsapp_order_url() }
                            #[cfg(target_os = "android")]
                            { "https://wa.me/?text=MENU".to_owned() }
                        };
                        if chip_tab(ui, "WhatsApp In-Chat", d.base_url.starts_with("https://wa.me/"), p).clicked() {
                            d.base_url = wa_url;
                        }
                    });
                    ui.add_space(5.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Menu URL:").size(12.0).color(p.muted));
                        ui.add(egui::TextEdit::singleline(&mut d.base_url).desired_width(270.0));
                        if state.settings.capabilities.is_order_type_enabled(bhojantra_core::OrderType::Dining) {
                            ui.label(RichText::new("Table:").size(12.0).color(p.muted));
                            let sel_label = d
                                .selected_table_id
                                .and_then(|id| tables.iter().find(|(tid, _)| *tid == id).map(|(_, n)| n.clone()))
                                .unwrap_or_else(|| format!("All Menu ({outlet_code})"));
                            egui::ComboBox::from_id_salt("menu_qr_table_pick")
                                .selected_text(sel_label)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut d.selected_table_id, None, format!("All Menu ({outlet_code})"));
                                    for (tid, title) in &tables {
                                        ui.selectable_value(&mut d.selected_table_id, Some(*tid), title);
                                    }
                                });
                        }
                    });
                    ui.add_space(5.0);
                    ui.label(RichText::new(&ordering_url).monospace().size(11.8).color(p.coral_ink));
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        if btn_primary(ui, "Copy Ordering Link", p, 32.0).clicked() {
                            ui.ctx().copy_text(ordering_url.clone());
                            toast_to_push = Some((ToastKind::Success, format!("Copied: {ordering_url}")));
                        }
                        #[cfg(not(target_os = "android"))]
                        if btn_secondary(ui, "Open Test Page", p, 32.0).clicked() {
                            #[cfg(target_os = "macos")]
                            let _ = std::process::Command::new("open").arg(&ordering_url).spawn();
                            #[cfg(windows)]
                            {
                                use std::os::windows::process::CommandExt;
                                let _ = std::process::Command::new("cmd")
                                    .args(["/C", "start", "", &ordering_url])
                                    .creation_flags(0x0800_0000)
                                    .spawn();
                            }
                            toast_to_push = Some((ToastKind::Info, format!("Opened {ordering_url}")));
                        }
                        #[cfg(not(target_os = "android"))]
                        {
                            let bot_on = crate::openwa_bridge::whatsapp_bot_enabled();
                            let lbl = if bot_on { "WhatsApp Ordering LIVE" } else { "Enable WhatsApp Ordering" };
                            if btn_secondary(ui, lbl, p, 32.0).clicked() {
                                match crate::openwa_bridge::enable_whatsapp_ordering() {
                                    Ok(msg) => toast_to_push = Some((ToastKind::Success, msg)),
                                    Err(e) => toast_to_push = Some((ToastKind::Error, e)),
                                }
                            }
                        }
                        if btn_secondary(ui, "Download PNG", p, 32.0).clicked() {
                            let tag = d.selected_table_id.map(|id| format!("{outlet_code}-T{id}")).unwrap_or_else(|| outlet_code.clone());
                            let fname = format!("CWC-Menu-QR-{tag}.png");
                            match render_qr_png_bytes(&ordering_url, 720).and_then(|bytes| save_qr_file(&fname, &bytes)) {
                                Ok(path) => {
                                    let ps = path.display().to_string();
                                    d.last_saved_path = ps.clone();
                                    toast_to_push = Some((ToastKind::Success, format!("Saved PNG QR: {ps}")));
                                }
                                Err(e) => toast_to_push = Some((ToastKind::Error, e)),
                            }
                        }
                        if btn_secondary(ui, "Download SVG", p, 32.0).clicked() {
                            let tag = d.selected_table_id.map(|id| format!("{outlet_code}-T{id}")).unwrap_or_else(|| outlet_code.clone());
                            let fname = format!("CWC-Menu-QR-{tag}.svg");
                            match render_branded_qr_svg(&ordering_url).map_err(str::to_owned).and_then(|svg| save_qr_file(&fname, svg.as_bytes())) {
                                Ok(path) => {
                                    let ps = path.display().to_string();
                                    d.last_saved_path = ps.clone();
                                    toast_to_push = Some((ToastKind::Success, format!("Saved SVG QR: {ps}")));
                                }
                                Err(e) => toast_to_push = Some((ToastKind::Error, e)),
                            }
                        }
                    });
                    if !d.last_saved_path.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(format!("Last saved: {}", d.last_saved_path)).size(11.2).color(p.ok_ink));
                    }
                });
            });
        });

        ui.add_space(8.0);
        // Helpful honest note about the live availability count sent to QR & WhatsApp
        let live_n = state.products.iter().filter(|pr| pr.available).count();
        let off_n = state.products.len().saturating_sub(live_n);
        Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(R_SM))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(format!(
                        "Synced to {outlet_code}: {live_n} available item(s) · {off_n} sold out hidden from WhatsApp ordering · Customers must be within branch GPS range to confirm."
                    ))
                    .size(11.8)
                    .color(p.muted),
                );
            });
    }

    if let Some((kind, msg)) = toast_to_push {
        state.push_toast(kind, msg);
    }
}
