//! Counter POS screen: category rail, live search, Liquid Glass product grid
//! (variant picker, Kitchen/Bar badges, bestseller tag), cart panel, order type
//! selector (Dining / Pickup / Delivery / Room Service), checkout modal, and
//! printable receipt preview.

use crate::theme::{Palette, R_MD, R_SM};
use crate::widgets::{
    btn_danger, btn_primary, btn_secondary, btn_success, chip_tab, glass_card_compact,
    modal_backdrop, pill, PillTone,
};
use egui::{vec2, Align, Color32, CornerRadius, Frame, Margin, RichText, ScrollArea, Sense, Stroke, Ui};
use bhojantra_core::ledger_math::AcceptanceState;
use bhojantra_core::math::format_money;
use bhojantra_core::{AppState, KdsStage, OnlineOrderFilter, OnlineOrderSource, OrderType, PaymentMethod};

const POS_SPLIT_MIN_W: f32 = 660.0;

pub fn render(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let avail = ui.available_width();
    let avail_h = ui.available_height().max(320.0);
    let stacked = avail < POS_SPLIT_MIN_W;

    if stacked {
        ScrollArea::vertical()
            .id_salt("pos_stacked_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                render_browser(ui, state, p, avail, None);
                ui.add_space(12.0);
                render_cart_panel(ui, state, p, avail, None);
            });
    } else {
        let gap = 10.0;
        let cart_w = (avail * 0.30).clamp(284.0, 344.0);
        let grid_w = (avail - cart_w - gap).max(340.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            // Left pane: Menu grid scrolls strictly inside its own vertical ScrollArea.
            ui.allocate_ui_with_layout(
                vec2(grid_w, avail_h),
                egui::Layout::top_down(Align::LEFT),
                |ui| {
                    ui.set_min_height(avail_h);
                    ui.set_max_height(avail_h);
                    render_browser(ui, state, p, grid_w, Some(avail_h));
                },
            );
            // Right pane: Bill / Cart stays anchored and scrolls strictly independently!
            ui.allocate_ui_with_layout(
                vec2(cart_w, avail_h),
                egui::Layout::top_down(Align::LEFT),
                |ui| {
                    ui.set_min_height(avail_h);
                    ui.set_max_height(avail_h);
                    render_cart_panel(ui, state, p, cart_w, Some(avail_h));
                },
            );
        });
    }

    // Variant picker modal
    if let Some(pid) = state.show_variant_product_id {
        if let Some(product) = state.products.iter().find(|pr| pr.id == pid).cloned() {
            modal_backdrop(ui.ctx(), "pos_variant_modal", 420.0, p, |ui| {
                ui.label(RichText::new(format!("Select Variant · {}", product.name)).size(18.0).strong().color(p.ink));
                ui.label(RichText::new(&product.description).size(12.5).color(p.muted));
                ui.add_space(12.0);
                for v in &product.variants {
                    Frame::new()
                        .fill(p.surface_elev)
                        .stroke(Stroke::new(1.0, p.line))
                        .corner_radius(CornerRadius::same(R_MD))
                        .inner_margin(Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(RichText::new(&v.name).strong().color(p.ink));
                                    ui.label(RichText::new(&v.sku).size(12.2).color(p.muted));
                                });
                                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                    if btn_primary(ui, "Add", p, 34.0).clicked() {
                                        state.add_to_cart(&product, Some(v));
                                        state.show_variant_product_id = None;
                                    }
                                    ui.label(RichText::new(format_money(v.price, &state.settings)).strong().color(p.coral_ink));
                                });
                            });
                        });
                    ui.add_space(6.0);
                }
                ui.add_space(8.0);
                if btn_secondary(ui, "Cancel", p, 36.0).clicked() {
                    state.show_variant_product_id = None;
                }
            });
        }
    }

    // Checkout modal
    if state.show_checkout_modal {
        let totals = state.cart_totals();
        modal_backdrop(ui.ctx(), "pos_checkout_modal", 460.0, p, |ui| {
            ui.label(RichText::new("Checkout · Pay at Counter").size(19.0).strong().color(p.ink));
            ui.label(RichText::new(format!("{} · {} items", state.order_type.label(), totals.item_count)).size(12.5).color(p.muted));
            ui.add_space(14.0);

            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    summary_line(ui, "Subtotal", &format_money(totals.subtotal, &state.settings), p.ink);
                    if totals.discount_amount > 0.0 {
                        summary_line(ui, "Discount", &format!("-{}", format_money(totals.discount_amount, &state.settings)), p.ok_ink);
                    }
                    if !state.settings.tax_enabled || state.settings.default_tax.rate <= 0.0 {
                        summary_line(ui, "GST (Non-GST Bill)", &format_money(0.0, &state.settings), p.muted);
                    } else if state.settings.gst_cgst_sgst_split {
                        let gst = state.gst_breakup(totals.after_discount);
                        summary_line(ui, "CGST (exact paise)", &format_money(gst.cgst_paise as f64 / 100.0, &state.settings), p.muted);
                        summary_line(ui, "SGST (exact paise)", &format_money(gst.sgst_paise as f64 / 100.0, &state.settings), p.muted);
                    } else {
                        summary_line(ui, &state.settings.default_tax.title, &format_money(totals.tax_amount, &state.settings), p.muted);
                    }
                    if totals.tip_amount > 0.0 {
                        summary_line(ui, "Tip", &format_money(totals.tip_amount, &state.settings), p.muted);
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Total Due").size(16.0).strong().color(p.ink));
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(format_money(totals.total_with_tip, &state.settings)).size(22.0).strong().color(p.coral_ink));
                        });
                    });
                });

            ui.add_space(12.0);
            render_customer_mobile_field(ui, state, p, "checkout");
            ui.add_space(10.0);
            ui.label(RichText::new("PAYMENT METHOD").size(12.2).strong().color(p.muted));
            ui.horizontal_wrapped(|ui| {
                for m in PaymentMethod::ALL {
                    if !state.settings.capabilities.is_payment_method_enabled(m) {
                        continue;
                    }
                    if chip_tab(ui, m.label(), state.checkout_method == m, p).clicked() {
                        state.checkout_method = m;
                    }
                }
            });
            if state.settings.capabilities.split_bill_merge_enabled {
                ui.add_space(6.0);
                ui.checkbox(&mut state.show_split_bill, "Split bill across 2 payment modes");
                if state.show_split_bill {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Primary Amt:").size(12.0).color(p.muted));
                        ui.add(egui::TextEdit::singleline(&mut state.split_primary_amount).hint_text(format!("{:.2}", totals.total_with_tip * 0.5)).desired_width(82.0));
                        ui.label(RichText::new("2nd Mode:").size(12.0).color(p.muted));
                        egui::ComboBox::from_id_salt("split_2nd_mode")
                            .selected_text(state.split_secondary_method.label())
                            .show_ui(ui, |ui| {
                                for m in PaymentMethod::ALL {
                                    if state.settings.capabilities.is_payment_method_enabled(m) {
                                        ui.selectable_value(&mut state.split_secondary_method, m, m.label());
                                    }
                                }
                            });
                    });
                }
            }

            if state.settings.tips_enabled {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Tip Amount:").size(12.5).color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut state.cart_tip_input).desired_width(90.0));
                    for preset in ["0", "20", "50", "100"] {
                        if ui.small_button(format!("{}{preset}", state.settings.currency_symbol)).clicked() {
                            state.cart_tip_input = preset.into();
                        }
                    }
                });
            }

            ui.add_space(14.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                if btn_success(ui, "Mark Paid & Print", p, 40.0).clicked() {
                    if state.normalized_cart_phone().is_ok() {
                        state.place_order(true);
                    } else {
                        state.place_order_without_details(true);
                    }
                }
                if btn_secondary(ui, "Save Draft", p, 40.0).clicked() {
                    state.save_cart_as_draft();
                }
                if btn_secondary(ui, "Send Unpaid", p, 40.0).clicked() {
                    state.place_order_without_details(false);
                }
                if btn_secondary(ui, "Cancel", p, 40.0).clicked() {
                    state.show_checkout_modal = false;
                }
            });
        });
    }

    // Printable receipt preview modal
    if let Some(receipt) = state.show_receipt_modal.clone() {
        modal_backdrop(ui.ctx(), "pos_receipt_modal", 400.0, p, |ui| {
            Frame::new()
                .fill(Color32::from_rgb(0xFC, 0xF7, 0xF2))
                .stroke(Stroke::new(1.0, Color32::from_rgb(0xEA, 0xDB, 0xD0)))
                .corner_radius(CornerRadius::same(R_MD))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    let ink = Color32::from_rgb(0x2A, 0x14, 0x0E);
                    let muted = Color32::from_rgb(0x7A, 0x55, 0x45);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(&state.settings.app_name).size(18.0).strong().color(ink));
                        ui.label(RichText::new(&state.settings.address).size(12.2).color(muted));
                        ui.label(RichText::new(format!("Tax ID: {}", state.settings.tax_id)).size(12.2).color(muted));
                        ui.add_space(6.0);
                        ui.label(RichText::new(format!("ORDER #{}", receipt.tracking)).size(13.0).strong().color(Color32::from_rgb(0xB3, 0x3A, 0x16)));
                        if receipt.paid {
                            ui.label(RichText::new("PAID").size(12.0).strong().color(Color32::from_rgb(0x1F, 0x7A, 0x44)));
                        } else if receipt.voided {
                            ui.label(RichText::new("VOID").size(12.0).strong().color(Color32::from_rgb(0xA8, 0x24, 0x17)));
                        }
                    });
                    ui.add_space(8.0);
                    for l in &receipt.items {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("{}x {}", l.qty, l.name)).size(12.0).color(ink));
                            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(format_money(l.sub_total, &state.settings)).size(12.0).color(ink));
                            });
                        });
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Total").size(14.0).strong().color(ink));
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(format_money(receipt.total_amount, &state.settings)).size(15.0).strong().color(ink));
                        });
                    });
                    if let Some(m) = receipt.payment_method {
                        ui.label(RichText::new(format!("Paid via {}", m.label())).size(12.2).color(muted));
                    }
                    if !receipt.customer_phone.trim().is_empty() {
                        ui.label(
                            RichText::new(format!("Mobile: {} · Auto-shared on WhatsApp", receipt.customer_phone))
                                .size(12.0)
                                .color(Color32::from_rgb(0x1F, 0x7A, 0x44)),
                        );
                    }
                });
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                if btn_primary(ui, "Print ESC/POS", p, 36.0).clicked() {
                    state.enqueue_receipt_print(&receipt, false);
                    state.show_receipt_modal = None;
                }
                #[cfg(not(target_os = "android"))]
                if btn_secondary(ui, "Resend WhatsApp", p, 36.0).clicked() {
                    state.pending_whatsapp_bills.push(receipt.clone());
                    state.push_toast(bhojantra_core::ToastKind::Info, format!("Resending bill {} on WhatsApp…", receipt.tracking));
                }
                if btn_secondary(ui, "Export PDF", p, 36.0).clicked() {
                    state.export_order_pdf(&receipt);
                }
                if btn_secondary(ui, "Print KOT", p, 36.0).clicked() {
                    state.enqueue_receipt_print(&receipt, true);
                }
                if btn_secondary(ui, "Close", p, 36.0).clicked() {
                    state.show_receipt_modal = None;
                }
            });
        });
    }

    // One-time QA hook to inspect Drafts & Unpaid modal deterministically.
    if std::env::var("BHOJANTRA_OPEN_DRAFTS").as_deref() == Ok("1") {
        std::env::remove_var("BHOJANTRA_OPEN_DRAFTS");
        if state.draft_bills.is_empty() && !state.cart.is_empty() {
            state.save_cart_as_draft();
        }
        state.show_drafts_modal = true;
    }

    // Draft & Unpaid Bills modal (resume, settle Cash/UPI, delete)
    if state.show_drafts_modal {
        modal_backdrop(ui.ctx(), "pos_drafts_modal", 640.0, p, |ui| {
            crate::widgets::responsive_row(
                ui,
                420.0,
                110.0,
                |ui| {
                    ui.label(RichText::new("Draft & Unpaid Bills").size(18.0).strong().color(p.ink));
                    ui.label(RichText::new("Hold unpaid bills here and settle anytime by Cash or UPI.").size(12.0).color(p.muted));
                },
                |ui| {
                    if btn_secondary(ui, "Close", p, 32.0).clicked() {
                        state.show_drafts_modal = false;
                    }
                },
            );
            ui.add_space(10.0);
            render_drafts_list(ui, state, p);
        });
    }

    // One-time QA hook to inspect Online Orders modal deterministically.
    if std::env::var("BHOJANTRA_OPEN_ONLINE").as_deref() == Ok("1") {
        std::env::remove_var("BHOJANTRA_OPEN_ONLINE");
        state.show_online_orders_modal = true;
    }

    // Online Orders modal (QR Menu & WhatsApp orders with New / Accepted / Paid / Delivered filters)
    if state.show_online_orders_modal {
        modal_backdrop(ui.ctx(), "pos_online_orders_modal", 700.0, p, |ui| {
            crate::widgets::responsive_row(
                ui,
                420.0,
                160.0,
                |ui| {
                    ui.label(RichText::new("Online Orders").size(18.0).strong().color(p.ink));
                    ui.label(RichText::new("Accept sends to Kitchen · Pay unlocks Delivery · Delivered leaves Paid.").size(12.0).color(p.muted));
                },
                |ui| {
                    ui.horizontal(|ui| {
                        if btn_secondary(ui, "Close", p, 30.0).clicked() {
                            state.show_online_orders_modal = false;
                        }
                        if btn_secondary(ui, "History", p, 30.0).clicked() {
                            state.show_order_history_modal = true;
                        }
                    });
                },
            );
            ui.add_space(10.0);
            render_online_orders_list(ui, state, p);
        });
    }

    render_order_history_modal(ui.ctx(), state, p);
}

/// Shared Customer Order History lookup modal (works from POS, Online Orders, and Orders & Bills).
pub fn render_order_history_modal(ctx: &egui::Context, state: &mut AppState, p: &Palette) {
    if !state.show_order_history_modal {
        return;
    }
    let mut receipt_order = None;
    modal_backdrop(ctx, "customer_order_history_modal", 660.0, p, |ui| {
        crate::widgets::responsive_row(
            ui,
            400.0,
            100.0,
            |ui| {
                ui.label(RichText::new("Order History & Tracking").size(18.0).strong().color(p.ink));
                ui.label(RichText::new("Search by +91 mobile number, guest name, or order #tracking.").size(12.0).color(p.muted));
            },
            |ui| {
                if btn_secondary(ui, "Close", p, 30.0).clicked() {
                    state.show_order_history_modal = false;
                }
            },
        );
        ui.add_space(8.0);
        ui.add(
            egui::TextEdit::singleline(&mut state.order_history_query)
                .hint_text("Enter 10-digit mobile, customer name, or #ORD...")
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(10, 7)),
        );
        ui.add_space(8.0);
        let hits = state.orders_for_customer(&state.order_history_query);
        let total_spent: f64 = hits.iter().filter(|o| !o.voided).map(|o| o.total_amount).sum();
        ui.horizontal_wrapped(|ui| {
            pill(ui, &format!("{} order(s)", hits.len()), PillTone::Info, p);
            pill(ui, &format!("Total {}", format_money(total_spent, &state.settings)), PillTone::Ok, p);
        });
        ui.add_space(8.0);
        if hits.is_empty() {
            ui.label(RichText::new("No orders match this search.").size(12.2).color(p.muted));
        } else {
            for o in &hits {
                Frame::new()
                    .fill(p.surface_elev)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(R_SM))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        crate::widgets::responsive_row(
                            ui,
                            360.0,
                            96.0,
                            |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                                    ui.label(RichText::new(format!("#{}", o.tracking)).size(13.2).strong().color(p.ink));
                                    pill(ui, o.online_source_label(), PillTone::Info, p);
                                    if o.voided {
                                        pill(ui, "VOID/REJECTED", PillTone::Bad, p);
                                    } else if o.lifecycle.acceptance == AcceptanceState::Pending {
                                        pill(ui, "WAITING ACCEPT", PillTone::Warn, p);
                                    } else if o.stage == KdsStage::Completed {
                                        pill(ui, "DELIVERED", PillTone::Ok, p);
                                    } else {
                                        pill(ui, o.stage.label(), PillTone::Info, p);
                                    }
                                    if !o.voided {
                                        pill(ui, if o.paid { "PAID" } else { "UNPAID" }, if o.paid { PillTone::Ok } else { PillTone::Bad }, p);
                                    }
                                });
                            },
                            |ui| {
                                ui.label(RichText::new(format_money(o.total_amount, &state.settings)).size(13.8).strong().color(p.coral_ink));
                            },
                        );
                        let items_txt = o.items.iter().map(|l| format!("{}x {}", l.qty, l.name)).collect::<Vec<_>>().join(", ");
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("{} · {} · {}", o.customer_name, o.customer_phone, items_txt))
                                    .size(11.6)
                                    .color(p.muted),
                            )
                            .wrap(),
                        );
                        ui.add_space(4.0);
                        if btn_secondary(ui, "Receipt", p, 26.0).clicked() {
                            receipt_order = Some(o.clone());
                        }
                    });
                ui.add_space(6.0);
            }
        }
    });
    if let Some(r) = receipt_order {
        state.show_receipt_modal = Some(r);
    }
}

/// Renders the Online Orders list & filter chips (`All`, `New`, `Accepted`, `Paid`, `Delivered`).
/// Used both in the POS modal and in the `POS -> Online Orders` sidebar tab.
pub fn render_online_orders_list(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let all = state.online_orders();
    let count_for = |f: OnlineOrderFilter| -> usize {
        all.iter().filter(|o| matches_online_filter(o, f)).count()
    };

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for f in OnlineOrderFilter::ALL {
            let lbl = format!("{} ({})", f.label(), count_for(f));
            if chip_tab(ui, &lbl, state.online_orders_filter == f, p).clicked() {
                state.online_orders_filter = f;
            }
        }
    });
    ui.add_space(10.0);

    let filtered: Vec<_> = all
        .into_iter()
        .filter(|o| matches_online_filter(o, state.online_orders_filter))
        .collect();

    let mut accept_id = None;
    let mut reject_id = None;
    let mut pay_action = None;
    let mut deliver_id = None;
    let mut receipt_order = None;
    let mut toggle_prod: Option<(i64, bool)> = None;
    let mut reset_all_avail = false;
    let mut open_hist_for: Option<String> = None;

    // Collapsible quick Item Availability panel right inside Online Orders (syncs to QR & OpenWA WhatsApp!).
    if state.can_toggle_menu_availability() {
        let avail_id = egui::Id::unique("online_menu_avail_open");
        let mut open_avail: bool = ui.ctx().data(|d| d.get_temp(avail_id).unwrap_or(false));
        let live_n = state.products.iter().filter(|pr| pr.available).count();
        let total_n = state.products.len();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            if chip_tab(ui, &format!("Item Availability ({live_n}/{total_n} Live)"), open_avail, p).clicked() {
                open_avail = !open_avail;
            }
            if live_n < total_n && btn_secondary(ui, "All Available Today", p, 26.0).clicked() {
                reset_all_avail = true;
            }
        });
        if open_avail {
            ui.add_space(4.0);
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_SM))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Toggle items Sold Out / Available — syncs immediately to QR Menu & WhatsApp ordering.")
                            .size(11.0)
                            .color(p.muted),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                        for pr in &state.products {
                            let lbl = if pr.available {
                                format!("{} · ON", pr.name)
                            } else {
                                format!("{} · OUT", pr.name)
                            };
                            if chip_tab(ui, &lbl, pr.available, p).clicked() {
                                toggle_prod = Some((pr.id, !pr.available));
                            }
                        }
                    });
                });
        }
        ui.ctx().data_mut(|d| d.insert_temp(avail_id, open_avail));
        ui.add_space(8.0);
    }

    if filtered.is_empty() {
        Frame::new()
            .fill(p.surface_elev)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(R_SM))
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("No matching online orders. Incoming QR Menu and WhatsApp orders appear here automatically.")
                        .size(12.2)
                        .color(p.muted),
                );
            });
    } else {
        for o in &filtered {
            let src_tone = match o.online_source {
                OnlineOrderSource::WhatsApp => PillTone::Ok,
                OnlineOrderSource::QrMenu => PillTone::Info,
                _ if o.is_digital_menu => PillTone::Info,
                _ => PillTone::Neutral,
            };
            let is_pending = !o.voided && o.lifecycle.acceptance == AcceptanceState::Pending;
            let is_delivered = o.stage == KdsStage::Completed;
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(if is_pending { 1.4 } else { 1.0 }, if is_pending { p.warn } else { p.line }))
                .corner_radius(CornerRadius::same(R_SM))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    crate::widgets::responsive_row(
                        ui,
                        360.0,
                        100.0,
                        |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                                ui.label(RichText::new(format!("#{} ({})", o.tracking, o.kot_no)).size(13.5).strong().color(p.ink));
                                pill(ui, o.online_source_label(), src_tone, p);
                                pill(ui, o.order_type.label(), PillTone::Neutral, p);
                                if o.voided {
                                    pill(ui, "REJECTED", PillTone::Bad, p);
                                } else if is_delivered {
                                    pill(ui, "DELIVERED", PillTone::Ok, p);
                                } else if is_pending {
                                    pill(ui, "NEW", PillTone::Warn, p);
                                } else {
                                    pill(ui, "ACCEPTED", PillTone::Info, p);
                                }
                                if !o.voided {
                                    if o.paid {
                                        pill(ui, &format!("PAID · {}", o.payment_method.map_or("", |m| m.label())), PillTone::Ok, p);
                                    } else {
                                        pill(ui, "UNPAID", PillTone::Bad, p);
                                    }
                                }
                            });
                        },
                        |ui| {
                            ui.label(RichText::new(format_money(o.total_amount, &state.settings)).size(14.5).strong().color(p.coral_ink));
                        },
                    );
                    let items_txt = o.items.iter().map(|l| format!("{}x {}", l.qty, l.name)).collect::<Vec<_>>().join(", ");
                    let phone_txt = if o.customer_phone.trim().is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", o.customer_phone)
                    };
                    let place = o.table_label.as_deref().or(o.pickup_point.as_deref()).or(o.delivery_address.as_deref()).unwrap_or("Online");
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{}{} · {} · {}", o.customer_name, phone_txt, place, items_txt))
                                .size(11.8)
                                .color(p.muted),
                        )
                        .wrap(),
                    );
                    ui.add_space(4.0);
                    // Per-item live availability toggles right on every online order card!
                    if state.can_toggle_menu_availability() {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(5.0, 4.0);
                            for line in &o.items {
                                if let Some(pr) = state.products.iter().find(|p| p.id == line.product_id) {
                                    let lbl = if pr.available {
                                        format!("{} (Mark Out)", line.name)
                                    } else {
                                        format!("{} (SOLD OUT · Restore)", line.name)
                                    };
                                    if ui
                                        .small_button(RichText::new(lbl).size(10.8).color(if pr.available { p.muted } else { p.bad_ink }))
                                        .on_hover_text("Syncs immediately with QR Menu & WhatsApp ordering")
                                        .clicked()
                                    {
                                        toggle_prod = Some((pr.id, !pr.available));
                                    }
                                }
                            }
                        });
                    }
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        if is_pending {
                            // Step 1: Accept (auto-sends to Kitchen) or Reject.
                            if btn_primary(ui, "Accept", p, 28.0).clicked() { accept_id = Some(o.id); }
                            if btn_danger(ui, "Reject", p, 28.0).clicked() { reject_id = Some(o.id); }
                        } else if !o.voided && !o.paid {
                            // Step 2: Unlocked after Accept — collect payment to unlock Delivery.
                            if btn_success(ui, "Pay Cash", p, 28.0).clicked() { pay_action = Some((o.id, PaymentMethod::Cash)); }
                            if btn_primary(ui, "Pay UPI", p, 28.0).clicked() { pay_action = Some((o.id, PaymentMethod::Upi)); }
                            pill(ui, "In Kitchen · Pay to Deliver", PillTone::Warn, p);
                        } else if !o.voided && !is_delivered {
                            // Step 3: Unlocked after Paid — mark Delivered (moves out of Paid into Delivered).
                            if btn_success(ui, "Mark Delivered", p, 28.0).clicked() { deliver_id = Some(o.id); }
                        }
                        if btn_secondary(ui, "History", p, 28.0).clicked() {
                            open_hist_for = Some(if !o.customer_phone.trim().is_empty() {
                                o.customer_phone.clone()
                            } else {
                                o.customer_name.clone()
                            });
                        }
                        if !is_pending && !o.voided && btn_secondary(ui, "Announce", p, 28.0).clicked() {
                            let _ = crate::views::micro_llm_ui::play_voice_callout(
                                &format!("Order {} ready for pickup", o.tracking),
                                state.micro_llm_voice_preset_idx,
                            );
                        }
                        if btn_secondary(ui, "Receipt", p, 28.0).clicked() { receipt_order = Some(o.clone()); }
                    });
                });
            ui.add_space(6.0);
        }
    }

    if reset_all_avail { state.reset_all_menu_available_today(); }
    if let Some((pid, av)) = toggle_prod { state.toggle_product_availability(pid, av); }
    if let Some(q) = open_hist_for {
        state.order_history_query = q;
        state.show_order_history_modal = true;
    }
    if let Some(id) = accept_id { state.accept_online_order(id); }
    if let Some(id) = reject_id { state.reject_online_order(id); }
    if let Some((oid, m)) = pay_action { state.mark_order_paid(oid, m); }
    if let Some(id) = deliver_id { state.mark_online_order_delivered(id); }
    if let Some(r) = receipt_order { state.show_receipt_modal = Some(r); }
}

fn matches_online_filter(o: &bhojantra_core::models::OrderRecord, filter: OnlineOrderFilter) -> bool {
    match filter {
        OnlineOrderFilter::All => true,
        OnlineOrderFilter::New => !o.voided && o.lifecycle.acceptance == AcceptanceState::Pending,
        OnlineOrderFilter::Accepted => {
            !o.voided
                && o.lifecycle.acceptance == AcceptanceState::Accepted
                && !o.paid
                && o.stage != KdsStage::Completed
        }
        OnlineOrderFilter::Paid => !o.voided && o.paid && o.stage != KdsStage::Completed,
        OnlineOrderFilter::Delivered => !o.voided && o.paid && o.stage == KdsStage::Completed,
    }
}

/// Compact Online Orders icon button with live unaccepted count badge.
fn online_orders_icon_button(ui: &mut Ui, unaccepted: usize, active: bool, p: &Palette) -> egui::Response {
    let btn_sz = vec2(38.0, 30.0);
    let (rect, resp) = ui.allocate_exact_size(btn_sz, Sense::click());
    let fill = if active {
        p.coral.gamma_multiply(0.24)
    } else if resp.hovered() {
        p.surface_elev
    } else {
        p.surface
    };
    let border = if unaccepted > 0 || active {
        p.warn
    } else if resp.hovered() {
        p.line_strong
    } else {
        p.line
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(R_SM),
        fill,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    // Crisp vector globe icon (online QR / WhatsApp orders).
    let c = rect.center();
    let r = 7.5f32;
    let fg = if active || unaccepted > 0 { p.warn_ink } else { p.ink };
    let st = Stroke::new(1.3, fg);
    ui.painter().circle_stroke(c, r, st);
    ui.painter().line_segment([egui::pos2(c.x - r, c.y), egui::pos2(c.x + r, c.y)], Stroke::new(1.0, fg));
    ui.painter().line_segment([egui::pos2(c.x, c.y - r), egui::pos2(c.x, c.y + r)], Stroke::new(1.0, fg));
    ui.painter().add(egui::epaint::EllipseShape::stroke(c, vec2(r * 0.46, r), Stroke::new(1.0, fg)));

    if unaccepted > 0 {
        let lbl = if unaccepted > 99 { "99+".to_owned() } else { unaccepted.to_string() };
        let g = ui.painter().layout_no_wrap(lbl, crate::theme::bold_font(9.5), Color32::WHITE);
        let bh = 15.0f32;
        let bw = (g.size().x + 8.0).max(bh);
        let br = egui::Rect::from_center_size(egui::pos2(rect.right() - 2.0, rect.top() + 2.0), vec2(bw, bh));
        ui.painter().rect_filled(br, CornerRadius::same(8), Color32::from_rgb(0xFF, 0x3B, 0x30));
        ui.painter().rect_stroke(br, CornerRadius::same(8), Stroke::new(0.8, Color32::from_white_alpha(90)), egui::StrokeKind::Inside);
        ui.painter().galley(
            egui::pos2(br.center().x - g.size().x * 0.5, br.center().y - g.size().y * 0.5),
            g,
            Color32::WHITE,
        );
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(if unaccepted > 0 {
        format!("Online Orders (QR & WhatsApp) — {unaccepted} new unaccepted")
    } else {
        "Online Orders (QR & WhatsApp)".to_owned()
    })
}

/// Full-screen Draft & Unpaid Bills view (used both in the modal and POS → Draft Bills sidebar tab).
pub fn render_drafts_list(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let mut resume_id = None;
    let mut settle_draft = None;
    let mut delete_id = None;
    let mut pay_order = None;
    let mut receipt_order = None;

    ui.label(RichText::new(format!("SAVED DRAFTS ({})", state.draft_bills.len())).size(11.5).strong().color(p.muted));
    ui.add_space(4.0);
    if state.draft_bills.is_empty() {
        Frame::new()
            .fill(p.surface_elev)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(R_SM))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("No saved draft bills. Tap 'Draft' in POS to hold an unpaid bill.").size(12.2).color(p.muted));
            });
    } else {
        for d in &state.draft_bills {
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_SM))
                .inner_margin(Margin::symmetric(12, 9))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    crate::widgets::responsive_row(
                        ui,
                        360.0,
                        100.0,
                        |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                                ui.label(RichText::new(&d.draft_no).size(13.5).strong().color(p.ink));
                                pill(ui, d.table_label.as_deref().unwrap_or(d.order_type.label()), PillTone::Warn, p);
                                if !d.customer_name.trim().is_empty() && !d.customer_name.eq_ignore_ascii_case("Walk-in Guest") {
                                    pill(ui, &d.customer_name, PillTone::Info, p);
                                }
                                ui.label(RichText::new(&d.created_at).size(11.2).color(p.muted));
                            });
                        },
                        |ui| {
                            ui.label(RichText::new(format_money(d.total_amount, &state.settings)).size(14.5).strong().color(p.coral_ink));
                        },
                    );
                    let items_txt = d.items.iter().map(|l| format!("{}x {}", l.qty, l.name)).collect::<Vec<_>>().join(", ");
                    ui.add(egui::Label::new(RichText::new(items_txt).size(11.8).color(p.muted)).wrap());
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        if btn_primary(ui, "Resume", p, 28.0).clicked() { resume_id = Some(d.id); }
                        if btn_success(ui, "Settle Cash", p, 28.0).clicked() { settle_draft = Some((d.id, PaymentMethod::Cash)); }
                        if btn_secondary(ui, "Settle UPI", p, 28.0).clicked() { settle_draft = Some((d.id, PaymentMethod::Upi)); }
                        if btn_danger(ui, "Delete", p, 28.0).clicked() { delete_id = Some(d.id); }
                    });
                });
            ui.add_space(6.0);
        }
    }

    ui.add_space(10.0);
    let unpaid: Vec<_> = state
        .orders
        .iter()
        .filter(|o| state.outlet_matches(&o.outlet_id) && !o.paid && !o.voided)
        .cloned()
        .collect();
    ui.label(RichText::new(format!("UNPAID OPEN BILLS ({})", unpaid.len())).size(11.5).strong().color(p.muted));
    ui.add_space(4.0);
    if unpaid.is_empty() {
        Frame::new()
            .fill(p.surface_elev)
            .stroke(Stroke::new(1.0, p.line))
            .corner_radius(CornerRadius::same(R_SM))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("No unpaid kitchen orders.").size(12.2).color(p.muted));
            });
    } else {
        for o in &unpaid {
            Frame::new()
                .fill(p.surface_elev)
                .stroke(Stroke::new(1.0, p.line))
                .corner_radius(CornerRadius::same(R_SM))
                .inner_margin(Margin::symmetric(12, 9))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    crate::widgets::responsive_row(
                        ui,
                        360.0,
                        100.0,
                        |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                                ui.label(RichText::new(format!("#{} ({})", o.tracking, o.kot_no)).size(13.5).strong().color(p.ink));
                                pill(ui, o.table_label.as_deref().unwrap_or(o.order_type.label()), PillTone::Warn, p);
                                pill(ui, "UNPAID", PillTone::Bad, p);
                            });
                        },
                        |ui| {
                            ui.label(RichText::new(format_money(o.total_amount, &state.settings)).size(14.5).strong().color(p.coral_ink));
                        },
                    );
                    let items_txt = o.items.iter().map(|l| format!("{}x {}", l.qty, l.name)).collect::<Vec<_>>().join(", ");
                    ui.add(egui::Label::new(RichText::new(format!("{} · {}", o.customer_name, items_txt)).size(11.8).color(p.muted)).wrap());
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        if btn_success(ui, "Pay Cash", p, 28.0).clicked() { pay_order = Some((o.id, PaymentMethod::Cash)); }
                        if btn_primary(ui, "Pay UPI", p, 28.0).clicked() { pay_order = Some((o.id, PaymentMethod::Upi)); }
                        if btn_secondary(ui, "Receipt", p, 28.0).clicked() { receipt_order = Some(o.clone()); }
                    });
                });
            ui.add_space(6.0);
        }
    }

    if let Some(id) = resume_id { state.resume_draft_bill(id); }
    if let Some((id, m)) = settle_draft { state.settle_draft_bill(id, m); }
    if let Some(id) = delete_id { state.delete_draft_bill(id); }
    if let Some((oid, m)) = pay_order { state.mark_order_paid(oid, m); }
    if let Some(r) = receipt_order { state.show_receipt_modal = Some(r); }
}

fn render_browser(ui: &mut Ui, state: &mut AppState, p: &Palette, avail: f32, fixed_height: Option<f32>) {
    // Compact search, Online Orders icon (with unaccepted badge), and Drafts button
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add(
            egui::TextEdit::singleline(&mut state.pos_search)
                .hint_text("Search menu, SKU, barcode…")
                .desired_width((avail - 166.0).max(120.0))
                .margin(Margin::symmetric(10, 6)),
        );
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let open_cnt = state.orders.iter().filter(|o| !o.paid && !o.voided).count();
            let draft_cnt = state.draft_bills.len() + open_cnt;
            if btn_secondary(ui, &format!("Drafts ({draft_cnt})"), p, 30.0)
                .on_hover_text("View saved draft bills and unpaid orders to settle later")
                .clicked()
            {
                state.show_drafts_modal = true;
            }
            let unaccepted = state.unaccepted_online_orders_count();
            if online_orders_icon_button(ui, unaccepted, state.show_online_orders_modal, p).clicked() {
                state.show_online_orders_modal = true;
            }
        });
    });

    ui.add_space(5.0);

    // Compact category pill rail
    ScrollArea::horizontal().id_salt("pos_cat_rail").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            if chip_tab(ui, "All Items", state.selected_category_id.is_none(), p).clicked() {
                state.selected_category_id = None;
            }
            for cat in &state.categories {
                if chip_tab(ui, &cat.name, state.selected_category_id == Some(cat.id), p).clicked() {
                    state.selected_category_id = Some(cat.id);
                }
            }
        });
    });

    ui.add_space(7.0);

    let q = state.pos_search.trim().to_lowercase();
    let filtered: Vec<_> = state
        .products
        .iter()
        .filter(|pr| {
            state.selected_category_id.map_or(true, |cid| pr.category_id == cid)
                && (q.is_empty()
                    || pr.name.to_lowercase().contains(&q)
                    || pr.sku.to_lowercase().contains(&q))
        })
        .cloned()
        .collect();

    let cols = if avail >= 760.0 {
        4
    } else if avail >= 520.0 {
        3
    } else if avail >= 320.0 {
        2
    } else {
        1
    };
    let gap = 8.0;
    let cw = ((avail - gap * (cols - 1) as f32 - if fixed_height.is_some() { 10.0 } else { 0.0 }) / cols as f32).max(142.0);

    let draw_grid = |ui: &mut Ui, state: &mut AppState| {
        for chunk in filtered.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for pr in chunk {
                    let tint = Color32::from_rgb(pr.tint_rgb[0], pr.tint_rgb[1], pr.tint_rgb[2]);
                    let ctx = ui.ctx().clone();
                    let reduced = crate::motion::is_reduced_motion(&ctx);
                    let pid = ui.scope_id().with(("pos_prod", pr.id));
                    let hv = crate::motion::animate_spring(&ctx, pid.with("hv"), 0.0, 0.16, 1.0, reduced);
                    let card_stroke = if hv > 0.02 {
                        Stroke::new(1.0 + 0.5 * hv, crate::motion::lerp_color(p.line, tint.gamma_multiply(0.95), hv))
                    } else {
                        Stroke::new(1.0, p.line)
                    };
                    let resp = Frame::new()
                        .fill(if pr.available { p.surface } else { p.surface.gamma_multiply(0.55) })
                        .stroke(card_stroke)
                        .corner_radius(CornerRadius::same(R_SM))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(cw - 20.0);
                                ui.set_min_height(68.0);
                                ui.spacing_mut().item_spacing.y = 3.0;

                                // Sleek 3 px color accent strip instead of bulky 54 px empty banner
                                let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 3.0), Sense::hover());
                                ui.painter().rect_filled(bar, CornerRadius::same(2), tint.gamma_multiply(if p.is_dark { 0.85 } else { 0.72 }));

                                // Compact tag row: BAR/KITCHEN + TOP/SOLD OUT
                                ui.horizontal(|ui| {
                                    let tag = if pr.is_bar_type { "BAR" } else { "KITCHEN" };
                                    ui.label(RichText::new(tag).size(9.5).strong().color(tint.gamma_multiply(if p.is_dark { 1.0 } else { 0.85 })));
                                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                        if !pr.available {
                                            ui.label(RichText::new("OUT").size(9.5).strong().color(p.bad_ink));
                                        } else if pr.is_bestseller {
                                            ui.label(RichText::new("TOP").size(9.5).strong().color(p.amber));
                                        }
                                    });
                                });

                                // Crisp item name (12.6 px, wraps cleanly without clipping)
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&pr.name)
                                            .size(12.6)
                                            .strong()
                                            .color(if pr.available { p.ink } else { p.muted }),
                                    )
                                    .truncate(),
                                );

                                // Compact bottom row: Price | SKU/tag pill
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(format_money(pr.price, &state.settings)).size(13.2).strong().color(p.coral_ink));
                                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                        if !pr.variants.is_empty() {
                                            pill(ui, &format!("{} sz", pr.variants.len()), PillTone::Info, p);
                                        } else {
                                            pill(ui, if pr.is_veg { "VEG" } else { "GRILL" }, if pr.is_veg { PillTone::Ok } else { PillTone::Warn }, p);
                                        }
                                    });
                                });
                            });
                        })
                        .response
                        .interact(Sense::click());
                    let _ = crate::motion::animate_spring(&ctx, pid.with("hv"), if resp.hovered() { 1.0 } else { 0.0 }, 0.16, 1.0, reduced);
                    if resp.hovered() && pr.available {
                        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                        crate::motion::paint_hover_sheen(ui.painter(), resp.rect, R_SM, hv.max(0.35), ctx.pointer_latest_pos());
                    }
                    if resp.clicked() {
                        let origin = resp.interact_pointer_pos().unwrap_or(resp.rect.center());
                        crate::motion::trigger_ripple(&ctx, pid, origin);
                    }
                    crate::motion::paint_ripple(&ctx, ui.painter(), pid, resp.rect, tint, reduced);

                    if resp.clicked() && pr.available {
                        if !pr.variants.is_empty() {
                            state.show_variant_product_id = Some(pr.id);
                        } else {
                            state.add_to_cart(pr, None);
                        }
                    }
                }
            });
            ui.add_space(gap);
        }
    };

    if fixed_height.is_some() {
        let grid_h = ui.available_height().max(160.0);
        ScrollArea::vertical()
            .id_salt("pos_menu_grid_scroll")
            .max_height(grid_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                draw_grid(ui, state);
            });
    } else {
        draw_grid(ui, state);
    }
}

fn render_cart_panel(ui: &mut Ui, state: &mut AppState, p: &Palette, width: f32, fixed_height: Option<f32>) {
    glass_card_compact(ui, p, |ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        let card_top_y = ui.cursor().top();
        ui.set_min_width((width - 24.0).max(236.0));
        if let Some(fh) = fixed_height {
            ui.set_max_height((fh - 24.0).max(220.0));
        }

        // Two-step POS Bill flow: 0 = Single-line Items list, 1 = Customer & Order Details.
        let step_id = egui::Id::unique("pos_bill_step");
        let mut bill_step: u8 = ui.ctx().data(|d| {
            d.get_temp::<u8>(step_id).unwrap_or_else(|| {
                if std::env::var("BHOJANTRA_POS_BILL_STEP").as_deref() == Ok("1") {
                    1
                } else {
                    0
                }
            })
        });
        if state.cart.is_empty() && std::env::var("BHOJANTRA_POS_BILL_STEP").as_deref() != Ok("1") {
            bill_step = 0;
        }
        let totals = state.cart_totals();
        let total_qty: i32 = state.cart.iter().map(|l| l.qty).sum();

        // Compact fixed header: Page 1 shows pure items summary + active type badge; Page 2 holds ALL details.
        if bill_step == 0 {
            let type_badge = if state.order_type == OrderType::Dining {
                let tbl = state
                    .cart_table_id
                    .and_then(|tid| state.tables.iter().find(|t| t.id == tid).map(|t| t.title.clone()))
                    .unwrap_or_else(|| "Dining".into());
                tbl
            } else {
                state.order_type.label().to_owned()
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Bill ({total_qty})")).size(14.5).strong().color(p.ink));
                pill(ui, &type_badge, PillTone::Neutral, p);
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if !state.cart.is_empty() && btn_danger(ui, "Clear", p, 24.0).clicked() {
                        state.clear_cart();
                    }
                });
            });
        } else {
            ui.horizontal(|ui| {
                if ui.small_button(RichText::new(format!("< Items ({total_qty})")).size(11.8).strong().color(p.ink)).clicked() {
                    bill_step = 0;
                }
                pill(ui, "2/2 Details", PillTone::Ok, p);
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format_money(totals.payable, &state.settings)).size(13.5).strong().color(p.coral_ink));
                });
            });
        }

        ui.separator();

        // Step 1: pure single-line item list with qty | Step 2: full customer & order details + Excel memory
        let render_bill_middle = |ui: &mut Ui, state: &mut AppState| {
            if bill_step == 0 {
                if state.cart.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(28.0);
                        ui.label(RichText::new("Tap menu items to add").size(12.2).color(p.muted));
                        ui.add_space(28.0);
                    });
                } else {
                    let mut qty_change: Option<(u64, i32)> = None;
                    let mut mod_toggle: Option<(u64, i64)> = None;
                    for line in &state.cart {
                        let mod_open_id = egui::Id::unique(("pos_mod_open", line.line_id));
                        let mut mods_open: bool = ui.ctx().data(|d| d.get_temp(mod_open_id).unwrap_or(false));
                        let has_checked_mod = line.modifiers.iter().any(|m| m.checked);
                        Frame::new()
                            .fill(p.surface_elev)
                            .stroke(Stroke::new(1.0, p.line))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 4))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                // Strict single-line item row: Name (click to expand mods) | - qty + | subtotal
                                ui.horizontal(|ui| {
                                    let name_w = (ui.available_width() - 122.0).max(76.0);
                                    ui.allocate_ui_with_layout(
                                        vec2(name_w, 20.0),
                                        egui::Layout::left_to_right(Align::Center),
                                        |ui| {
                                            let has_mods = !line.modifiers.is_empty();
                                            let txt = RichText::new(&line.name).size(12.2).strong().color(p.ink);
                                            let resp = ui.add(egui::Label::new(txt).truncate().sense(if has_mods { Sense::click() } else { Sense::hover() }));
                                            if has_mods && resp.on_hover_text("Click to toggle add-ons").clicked() {
                                                mods_open = !mods_open;
                                                ui.ctx().data_mut(|d| d.insert_temp(mod_open_id, mods_open));
                                            }
                                        },
                                    );
                                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        ui.label(RichText::new(format_money(line.sub_total, &state.settings)).size(12.0).strong().color(p.coral_ink));
                                        if ui.small_button("+").clicked() {
                                            qty_change = Some((line.line_id, 1));
                                        }
                                        ui.label(RichText::new(line.qty.to_string()).size(11.8).strong().color(p.ink));
                                        if ui.small_button("-").clicked() {
                                            qty_change = Some((line.line_id, -1));
                                        }
                                    });
                                });
                                // Only expand modifier row when clicked or when a modifier is active.
                                if !line.modifiers.is_empty() && (mods_open || has_checked_mod) {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing = vec2(4.0, 2.0);
                                        for m in &line.modifiers {
                                            if mods_open || m.checked {
                                                let lbl = format!("{} (+{})", m.title, format_money(m.price, &state.settings));
                                                if ui.selectable_label(m.checked, RichText::new(lbl).size(10.0)).clicked() {
                                                    mod_toggle = Some((line.line_id, m.id));
                                                }
                                            }
                                        }
                                    });
                                }
                            });
                        ui.add_space(3.0);
                    }
                    if let Some((lid, d)) = qty_change {
                        state.update_cart_qty(lid, d);
                    }
                    if let Some((lid, mid)) = mod_toggle {
                        state.toggle_cart_modifier(lid, mid);
                    }
                }
            } else {
                // Step 2: ALL order & user details (Order Type, Table/Pickup/Delivery, Customer + Excel Memory, Note, Coupon & Discount)
                ui.label(RichText::new("ORDER TYPE").size(10.2).strong().color(p.muted));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                    for ot in OrderType::ALL {
                        if !state.settings.capabilities.is_order_type_enabled(ot) {
                            continue;
                        }
                        let lbl = match ot {
                            OrderType::RoomService => "Room",
                            other => other.label(),
                        };
                        if chip_tab(ui, lbl, state.order_type == ot, p).clicked() {
                            state.order_type = ot;
                        }
                    }
                });
                if state.order_type == OrderType::Dining && state.settings.capabilities.is_order_type_enabled(OrderType::Dining) {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Table:").size(11.5).color(p.muted));
                        let sel = state
                            .cart_table_id
                            .and_then(|tid| state.tables.iter().find(|t| t.id == tid).map(|t| t.title.clone()))
                            .unwrap_or_else(|| "Select".into());
                        egui::ComboBox::from_id_salt("cart_table_pick")
                            .selected_text(sel)
                            .show_ui(ui, |ui| {
                                for tbl in &state.tables {
                                    let tag = if tbl.seating_pin.is_some() {
                                        format!("{} (PIN)", tbl.title)
                                    } else {
                                        tbl.title.clone()
                                    };
                                    if ui.selectable_label(state.cart_table_id == Some(tbl.id), tag).clicked() {
                                        state.cart_table_id = Some(tbl.id);
                                    }
                                }
                            });
                    });
                }
                ui.add_space(6.0);
                render_customer_mobile_field(ui, state, p, "cart");
                ui.add_space(6.0);
                if state.order_type == OrderType::Delivery && state.settings.capabilities.is_order_type_enabled(OrderType::Delivery) {
                    ui.add(egui::TextEdit::singleline(&mut state.cart_delivery_addr).hint_text("Delivery address…").desired_width(f32::INFINITY).margin(Margin::symmetric(8, 5)));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut state.cart_delivery_rider).hint_text("Rider").desired_width(120.0).margin(Margin::symmetric(8, 5)));
                        ui.label(RichText::new("Fee:").size(11.2).color(p.muted));
                        ui.add(egui::TextEdit::singleline(&mut state.cart_delivery_fee).desired_width(58.0).margin(Margin::symmetric(6, 5)));
                    });
                    ui.add_space(4.0);
                } else if state.order_type == OrderType::RoomService && state.settings.capabilities.is_order_type_enabled(OrderType::RoomService) {
                    ui.add(egui::TextEdit::singleline(&mut state.cart_delivery_addr).hint_text("Room number / guest room…").desired_width(f32::INFINITY).margin(Margin::symmetric(8, 5)));
                    ui.add_space(4.0);
                }
                ui.add(egui::TextEdit::singleline(&mut state.cart_note).hint_text("Chef note / allergy…").desired_width(f32::INFINITY).margin(Margin::symmetric(8, 5)));
                if state.settings.capabilities.coupons_discounts_enabled {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut state.cart_coupon_input).hint_text("Coupon code").desired_width(116.0).margin(Margin::symmetric(8, 5)));
                        ui.label(RichText::new("Disc:").size(11.2).color(p.muted));
                        ui.add(egui::TextEdit::singleline(&mut state.cart_discount_input).desired_width(44.0).margin(Margin::symmetric(6, 5)));
                        if chip_tab(ui, if state.cart_discount_percent { "%" } else { &state.settings.currency_symbol }, true, p).clicked() {
                            state.cart_discount_percent = !state.cart_discount_percent;
                        }
                    });
                }
            }
        };

        if let Some(fh) = fixed_height {
            let card_inner_h = (fh - 34.0).max(220.0);
            let used_header = (ui.cursor().top() - card_top_y).max(0.0);
            let footer_h = 104.0;
            let body_h = (card_inner_h - used_header - footer_h).max(110.0);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), body_h),
                egui::Layout::top_down(Align::LEFT),
                |ui| {
                    ScrollArea::vertical()
                        .id_salt(("pos_bill_body_scroll", bill_step))
                        .max_height(body_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            render_bill_middle(ui, state);
                        });
                },
            );
        } else {
            render_bill_middle(ui, state);
        }

        // Ultra-compact pinned checkout footer matching active step
        ui.separator();
        let tax_short = if state.settings.tax_enabled && state.settings.default_tax.rate > 0.0 {
            format!("{} {}", state.settings.default_tax.title, format_money(totals.tax_amount, &state.settings))
        } else {
            "No GST".to_owned()
        };
        let disc_short = if totals.discount_amount > 0.0 {
            format!(" · -{}", format_money(totals.discount_amount, &state.settings))
        } else {
            String::new()
        };
        ui.label(
            RichText::new(format!(
                "Sub {}{disc_short} · {tax_short}",
                format_money(totals.subtotal, &state.settings)
            ))
            .size(11.0)
            .color(p.muted),
        );
        ui.horizontal(|ui| {
            ui.label(RichText::new("Payable").size(14.0).strong().color(p.ink));
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format_money(totals.payable, &state.settings)).size(18.0).strong().color(p.coral_ink));
            });
        });

        ui.add_space(3.0);
        let full_w = ui.available_width();
        if bill_step == 0 {
            let gap = 5.0;
            let rem = (full_w - gap * 3.0).max(200.0);
            let next_w = (rem * 0.36).max(80.0);
            let quick_w = (rem * 0.24).max(54.0);
            let draft_w = (rem * 0.22).max(50.0);
            let kot_w = (rem - next_w - quick_w - draft_w).max(40.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                if ui
                    .add_sized(
                        [next_w, 36.0],
                        egui::Button::new(RichText::new("Next >").size(12.2).strong().color(Color32::WHITE))
                            .fill(p.coral)
                            .stroke(Stroke::new(1.0, p.coral))
                            .corner_radius(CornerRadius::same(R_SM)),
                    )
                    .on_hover_text("Continue to user & order details")
                    .clicked()
                {
                    if state.cart.is_empty() {
                        state.push_toast(bhojantra_core::ToastKind::Warning, "Add items before continuing");
                    } else {
                        bill_step = 1;
                    }
                }
                if ui
                    .add_sized(
                        [quick_w, 36.0],
                        egui::Button::new(RichText::new("Quick").size(11.8).strong().color(p.ink))
                            .fill(p.surface_elev)
                            .stroke(Stroke::new(1.0, p.line_strong))
                            .corner_radius(CornerRadius::same(R_SM)),
                    )
                    .on_hover_text("Generate paid bill immediately without customer details")
                    .clicked()
                {
                    if state.cart.is_empty() {
                        state.push_toast(bhojantra_core::ToastKind::Warning, "Add items before billing");
                    } else {
                        state.place_order_without_details(true);
                    }
                }
                if ui
                    .add_sized(
                        [draft_w, 36.0],
                        egui::Button::new(RichText::new("Draft").size(11.8).strong().color(p.warn_ink))
                            .fill(p.warn_bg)
                            .stroke(Stroke::new(1.0, p.warn))
                            .corner_radius(CornerRadius::same(R_SM)),
                    )
                    .on_hover_text("Save unpaid draft bill to settle later")
                    .clicked()
                {
                    state.save_cart_as_draft();
                }
                if ui
                    .add_sized(
                        [kot_w, 36.0],
                        egui::Button::new(RichText::new("KOT").size(11.4).strong().color(p.muted))
                            .fill(p.surface_elev)
                            .stroke(Stroke::new(1.0, p.line))
                            .corner_radius(CornerRadius::same(R_SM)),
                    )
                    .on_hover_text("Send to Kitchen Display without details")
                    .clicked()
                {
                    if state.cart.is_empty() {
                        state.push_toast(bhojantra_core::ToastKind::Warning, "Add items first");
                    } else {
                        state.place_order_without_details(false);
                    }
                }
            });
        } else {
            let gap = 5.0;
            let rem = (full_w - gap * 2.0).max(200.0);
            let charge_w = (rem * 0.44).max(96.0);
            let draft_w = (rem * 0.28).max(60.0);
            let quick_w = (rem - charge_w - draft_w).max(60.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                if ui
                    .add_sized(
                        [charge_w, 36.0],
                        egui::Button::new(RichText::new("Charge").size(12.2).strong().color(Color32::WHITE))
                            .fill(p.coral)
                            .stroke(Stroke::new(1.0, p.coral))
                            .corner_radius(CornerRadius::same(R_SM)),
                    )
                    .clicked()
                {
                    if state.cart.is_empty() {
                        state.push_toast(bhojantra_core::ToastKind::Warning, "Add items before checkout");
                    } else if state.normalized_cart_phone().is_err() {
                        state.push_toast(
                            bhojantra_core::ToastKind::Error,
                            "Enter 10-digit mobile (+91), Save Draft, or tap Quick",
                        );
                    } else {
                        state.show_checkout_modal = true;
                    }
                }
                if ui
                    .add_sized(
                        [draft_w, 36.0],
                        egui::Button::new(RichText::new("Draft").size(11.8).strong().color(p.warn_ink))
                            .fill(p.warn_bg)
                            .stroke(Stroke::new(1.0, p.warn))
                            .corner_radius(CornerRadius::same(R_SM)),
                    )
                    .on_hover_text("Hold unpaid bill with entered details to settle later")
                    .clicked()
                {
                    if state.save_cart_as_draft().is_some() {
                        bill_step = 0;
                    }
                }
                if ui
                    .add_sized(
                        [quick_w, 36.0],
                        egui::Button::new(RichText::new("No-Detail").size(11.6).strong().color(p.ink))
                            .fill(p.surface_elev)
                            .stroke(Stroke::new(1.0, p.line_strong))
                            .corner_radius(CornerRadius::same(R_SM)),
                    )
                    .on_hover_text("Generate bill without customer details")
                    .clicked()
                {
                    if state.cart.is_empty() {
                        state.push_toast(bhojantra_core::ToastKind::Warning, "Add items first");
                    } else {
                        state.place_order_without_details(true);
                        bill_step = 0;
                    }
                }
            });
        }
        ui.ctx().data_mut(|d| d.insert_temp(step_id, bill_step));
    });
}

fn render_customer_mobile_field(ui: &mut Ui, state: &mut AppState, p: &Palette, id_prefix: &str) {
    if state.cart_customer_country_code.trim().is_empty() {
        state.cart_customer_country_code = bhojantra_core::bill_template::DEFAULT_BILL_COUNTRY_CODE.to_owned();
    }
    let valid_phone = state.normalized_cart_phone();
    // Auto-recall saved customer details from Excel memory once a valid 10-digit match hits!
    let matched_exact = valid_phone
        .as_ref()
        .ok()
        .and_then(|norm| bhojantra_core::customer_memory::find_exact(&state.customer_memories, norm).cloned());
    if let Some(ref mem) = matched_exact {
        if state.last_recalled_phone != mem.mobile {
            let can_fill_name = state.cart_customer_name.trim().is_empty()
                || state.cart_customer_name.eq_ignore_ascii_case("Walk-in Guest");
            if can_fill_name && !mem.name.trim().is_empty() {
                state.cart_customer_name = mem.name.clone();
            }
            if state.cart_delivery_addr.trim().is_empty() && !mem.address.trim().is_empty() {
                state.cart_delivery_addr = mem.address.clone();
            }
            state.last_recalled_phone = mem.mobile.clone();
        }
    }
    let partial_query = if matched_exact.is_none() {
        if state.cart_customer_phone.trim().len() >= 3 {
            state.cart_customer_phone.trim().to_owned()
        } else if state.cart_customer_name.trim().len() >= 3
            && !state.cart_customer_name.eq_ignore_ascii_case("Walk-in Guest")
        {
            state.cart_customer_name.trim().to_owned()
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    let suggestions: Vec<bhojantra_core::customer_memory::CustomerMemory> = if !partial_query.is_empty() {
        bhojantra_core::customer_memory::search_matches(&state.customer_memories, &partial_query, 3)
            .into_iter()
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let mem_count = state.customer_memories.len();

    Frame::new()
        .fill(p.surface_elev)
        .stroke(Stroke::new(1.0, if valid_phone.is_ok() { p.ok } else { p.warn }))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                ui.label(RichText::new("CUSTOMER *").size(10.5).strong().color(p.ink));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button(format!("Excel ({mem_count})"))
                        .on_hover_text("Save customers_memory.xlsx")
                        .clicked()
                    {
                        state.export_customer_memory_xlsx();
                    }
                    if let Ok(ref norm) = valid_phone {
                        ui.label(RichText::new(format!("OK {norm}")).size(10.0).color(p.ok_ink));
                    } else {
                        ui.label(RichText::new("Required").size(10.0).color(p.bad));
                    }
                });
            });
            ui.add(
                egui::TextEdit::singleline(&mut state.cart_customer_name)
                    .id_salt(format!("{id_prefix}_cust_name"))
                    .hint_text("Name (saved to Excel)")
                    .desired_width(f32::INFINITY)
                    .margin(Margin::symmetric(8, 4)),
            );
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt(format!("{id_prefix}_cust_cc"))
                    .width(62.0)
                    .selected_text(&state.cart_customer_country_code)
                    .show_ui(ui, |ui| {
                        for cc in ["+91", "+971", "+1", "+44", "+65"] {
                            ui.selectable_value(&mut state.cart_customer_country_code, cc.to_owned(), cc);
                        }
                    });
                ui.add(
                    egui::TextEdit::singleline(&mut state.cart_customer_phone)
                        .id_salt(format!("{id_prefix}_cust_phone"))
                        .hint_text("10-digit mobile")
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(8, 4)),
                );
            });
            if let Some(mem) = matched_exact {
                ui.add_space(5.0);
                Frame::new()
                    .fill(p.ok_bg)
                    .stroke(Stroke::new(0.8, p.ok))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let label = if mem.name.is_empty() { mem.mobile.as_str() } else { mem.name.as_str() };
                            ui.label(
                                RichText::new(format!(
                                    "Memory: {} · {} order{} · {}",
                                    label,
                                    mem.order_count,
                                    if mem.order_count == 1 { "" } else { "s" },
                                    format_money(mem.total_spent_inr(), &state.settings)
                                ))
                                .size(11.0)
                                .strong()
                                .color(p.ok_ink),
                            );
                            if ui.small_button("Recall All").clicked() {
                                state.apply_customer_memory(&mem);
                            }
                        });
                        if !mem.last_items.is_empty() {
                            ui.label(RichText::new(format!("Last: {}", mem.last_items)).size(10.4).color(p.muted));
                        }
                    });
            } else if !suggestions.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Saved:").size(10.4).color(p.muted));
                    for s in suggestions {
                        let lbl = if s.name.is_empty() {
                            s.mobile.clone()
                        } else {
                            format!("{} ({})", s.name, s.mobile)
                        };
                        if ui.small_button(lbl).clicked() {
                            state.apply_customer_memory(&s);
                        }
                    }
                });
            }
            ui.label(
                RichText::new("Auto-saves Excel memory & shares WhatsApp bill (+91).")
                    .size(9.8)
                    .color(p.muted),
            );
        });
}

fn summary_line(ui: &mut Ui, label: &str, val: &str, color: Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.5).color(color));
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(val).size(12.5).strong().color(color));
        });
    });
}
