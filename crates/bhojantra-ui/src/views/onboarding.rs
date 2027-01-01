//! 3-Step Outlet Setup & Onboarding Wizard modal:
//! Step 1: Outlet Profile & Service Mode (Dine-In / Takeaway / Both / Presets)
//! Step 2: Full Opt-In / Opt-Out Matrix (all 34 capabilities across 6 groups)
//! Step 3: Review Summary & Launch

use crate::theme::{Palette, R_LG, R_MD, R_SM};
use crate::views::{modules_ui, totp_qr_ui};
use crate::widgets::{btn_primary, btn_secondary, btn_success, chip_tab, pill, PillTone};
use bhojantra_core::founder::FounderTool;
use bhojantra_core::{AppState, NavSection, OrderType};
use egui::{
    pos2, vec2, Align, Area, Color32, CornerRadius, Frame, Margin, Order, RichText, ScrollArea,
    Shadow, Stroke, Ui,
};

pub fn render_onboarding_wizard(ctx: &egui::Context, state: &mut AppState, p: &Palette) {
    let screen = ctx.content_rect();
    let max_w = (screen.width() - 40.0).clamp(320.0, 920.0);
    let max_h = (screen.height() - 48.0).clamp(440.0, 740.0);
    let inner_w = (max_w - 44.0).max(260.0);
    let reduced = crate::motion::is_reduced_motion(ctx);
    let (_pr, wiz_y, wiz_alpha) = crate::motion::view_transition(ctx, "onboarding_wiz", "open", 0.24, reduced);
    let modal_pos = pos2(
        screen.center().x - max_w * 0.5,
        screen.center().y - max_h * 0.5 + wiz_y * 1.2,
    );

    // Dimmed modal scrim
    Area::new(egui::Id::unique("onboarding_scrim"))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha((155.0 * wiz_alpha).round() as u8));
        });

    Area::new(egui::Id::unique("onboarding_wizard_modal"))
        .order(Order::Foreground)
        .fixed_pos(modal_pos)
        .default_width(max_w)
        .show(ctx, |ui| {
            ui.multiply_opacity(wiz_alpha);
            ui.set_max_width(max_w);
            Frame::new()
                .fill(p.glass_solid)
                .stroke(Stroke::new(1.2, p.line_strong))
                .corner_radius(CornerRadius::same(R_LG))
                .inner_margin(Margin::same(22))
                .shadow(Shadow { offset: [0, 24], blur: 56, spread: 0, color: p.shadow_soft })
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.set_max_width(inner_w);

                    // Wizard header
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(RichText::new(format!("{} · Outlet Setup", bhojantra_core::brand::OUTLET_APP_NAME)).size(20.0).strong().color(p.ink));
                            ui.label(RichText::new(format!("{} — choose your service model and toggle modules anytime.", bhojantra_core::brand::APP_DISPLAY_BRAND)).size(12.0).color(p.muted));
                        });
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if btn_secondary(ui, "Close", p, 30.0).clicked() {
                                state.show_onboarding_wizard = false;
                            }
                        });
                    });

                    ui.add_space(10.0);
                    // Animated step progress bar (1 -> 4)
                    let target_frac = (state.onboarding_step as f32 + 1.0) / 4.0;
                    let (bar_r, _) = ui.allocate_exact_size(vec2(inner_w, 6.0), egui::Sense::hover());
                    ui.painter().rect_filled(bar_r, CornerRadius::same(3), p.line);
                    let fill_w = (bar_r.width() * target_frac).max(16.0);
                    let fill_r = egui::Rect::from_min_size(bar_r.min, vec2(fill_w, bar_r.height()));
                    ui.painter().rect_filled(fill_r, CornerRadius::same(3), p.coral);
                    if !reduced {
                        let pulse = crate::motion::pulse_phase(ctx, 2.4, reduced);
                        ui.painter().rect_filled(
                            fill_r,
                            CornerRadius::same(3),
                            Color32::from_white_alpha((32.0 * pulse) as u8),
                        );
                    }
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        for (idx, lbl) in [
                            (0u8, "1. Profile & Mode"),
                            (1u8, "2. 2FA Security (QR)"),
                            (2u8, "3. Tools & Options"),
                            (3u8, "4. Review & Launch"),
                        ] {
                            if chip_tab(ui, lbl, state.onboarding_step == idx, p).clicked() {
                                if idx > 1 && state.onboarding_requires_2fa_setup() {
                                    state.onboarding_step = 1;
                                    state.push_toast(
                                        bhojantra_core::ToastKind::Warning,
                                        "Complete 2FA QR verification first (not required for Waiter or Kitchen).",
                                    );
                                } else {
                                    state.onboarding_step = idx;
                                }
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);

                    // Scrollable step content strictly bounded to modal width
                    let body_h = (max_h - 210.0).max(200.0);
                    ScrollArea::vertical()
                        .id_salt(("onboarding_step_scroll", state.onboarding_step))
                        .max_height(body_h)
                        .max_width(inner_w)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_width(inner_w - 8.0);
                            ui.set_max_width(inner_w - 8.0);
                            match state.onboarding_step {
                                0 => render_step_profile(ui, state, p, inner_w - 8.0),
                                1 => {
                                    totp_qr_ui::render_totp_qr_panel(
                                        ui,
                                        state,
                                        p,
                                        "Two-Factor Authentication (2FA QR Setup)",
                                    );
                                    if state.onboarding_requires_2fa_setup() {
                                        ui.add_space(8.0);
                                        pill(
                                            ui,
                                            "Scan QR & verify your 6-digit code before continuing (Waiter & Kitchen are exempt).",
                                            PillTone::Warn,
                                            p,
                                        );
                                    }
                                }
                                2 => {
                                    let all_tools_n = FounderTool::ALL.len()
                                        + NavSection::ALL.len()
                                        + usize::from(!cfg!(target_os = "android"));
                                    ui.horizontal_wrapped(|ui| {
                                        if chip_tab(ui, &format!("All Tools List ({all_tools_n})"), state.setup_tools_tab == 0, p).clicked() {
                                            state.setup_tools_tab = 0;
                                        }
                                        if chip_tab(ui, "Modules & Capabilities (34)", state.setup_tools_tab == 1, p).clicked() {
                                            state.setup_tools_tab = 1;
                                        }
                                    });
                                    ui.add_space(8.0);
                                    if state.setup_tools_tab == 0 {
                                        modules_ui::render_all_tools_selector(ui, state, p);
                                    } else {
                                        modules_ui::render_service_mode_presets(ui, state, p);
                                        ui.add_space(10.0);
                                        modules_ui::render_full_matrix(ui, state, p);
                                    }
                                }
                                _ => render_step_review(ui, state, p, inner_w - 8.0),
                            }
                            ui.add_space(8.0);
                        });

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if state.onboarding_step > 0 && btn_secondary(ui, "Back", p, 36.0).clicked() {
                            state.onboarding_step -= 1;
                        }
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if state.onboarding_step < 3 {
                                if btn_primary(ui, "Continue", p, 36.0).clicked() {
                                    if state.onboarding_step == 1 && state.onboarding_requires_2fa_setup() {
                                        state.push_toast(
                                            bhojantra_core::ToastKind::Warning,
                                            "Complete 2FA QR verification first (not required for Waiter or Kitchen).",
                                        );
                                    } else {
                                        state.onboarding_step += 1;
                                    }
                                }
                            } else if btn_success(ui, "Save & Launch Outlet", p, 36.0).clicked() {
                                state.complete_onboarding_wizard();
                            }
                        });
                    });
                });
        });
}

fn render_step_profile(ui: &mut Ui, state: &mut AppState, p: &Palette, avail_w: f32) {
    let card_inner_w = (avail_w - 28.0).max(200.0);
    Frame::new()
        .fill(p.surface_elev)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(card_inner_w);
            ui.label(RichText::new("Outlet Identity").size(15.0).strong().color(p.ink));
            ui.add_space(6.0);
            ui.label(RichText::new("Display / Outlet Name").size(12.5).color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.settings.app_name).desired_width(card_inner_w.min(440.0)));
            ui.add_space(4.0);
            ui.label(RichText::new("Address").size(12.5).color(p.muted));
            ui.add(egui::TextEdit::singleline(&mut state.settings.address).desired_width(card_inner_w.min(540.0)));
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("FSSAI License").size(12.5).color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut state.settings.fssai_no).desired_width(220.0));
                });
                ui.vertical(|ui| {
                    ui.label(RichText::new("Currency").size(12.5).color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut state.settings.currency_symbol).desired_width(72.0));
                });
            });
        });

    ui.add_space(12.0);
    render_gst_rule_card(ui, state, p, card_inner_w);

    ui.add_space(12.0);
    Frame::new()
        .fill(p.surface_elev)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(card_inner_w);
            ui.label(RichText::new("How Do You Serve Guests?").size(15.0).strong().color(p.ink));
            ui.label(RichText::new("Pick Dine-In, Takeaway, Both, or any preset — then select exact visible tools and fine-tune all 34 options in Step 2.").size(12.5).color(p.muted));
            ui.add_space(8.0);
            modules_ui::render_service_mode_presets(ui, state, p);
        });
}

pub fn render_gst_rule_card(ui: &mut Ui, state: &mut AppState, p: &Palette, card_inner_w: f32) {
    Frame::new()
        .fill(p.surface_elev)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(card_inner_w);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("GST & Tax % Rule (Optional)").size(15.0).strong().color(p.ink));
                if state.settings.tax_enabled && state.settings.default_tax.rate > 0.0 {
                    pill(ui, &state.settings.default_tax.title, PillTone::Ok, p);
                } else {
                    pill(ui, "NON-GST / EXEMPT", PillTone::Neutral, p);
                }
            });
            ui.add_space(4.0);
            let mut gst_on = state.settings.tax_enabled;
            if ui.checkbox(&mut gst_on, "Enable GST on bills (uncheck for Non-GST / Bill of Supply)").changed() {
                state.set_gst_enabled(gst_on);
                if gst_on && state.settings.default_tax.rate <= 0.0 {
                    state.apply_gst_rate_rule(5.0, state.settings.default_tax.is_included, state.settings.gst_cgst_sgst_split);
                }
            }

            if !state.settings.tax_enabled {
                ui.label(
                    RichText::new("Non-GST Mode active: bills print as 'Bill of Supply' with zero tax and no GSTIN required.")
                        .size(12.0)
                        .color(p.muted),
                );
            } else {
                ui.add_space(6.0);
                ui.label(RichText::new("Select GST % Rule:").size(12.2).color(p.muted));
                ui.horizontal_wrapped(|ui| {
                    for (rate, label) in [
                        (0.0, "0% Exempt"),
                        (5.0, "5% Restaurant"),
                        (12.0, "12% Packaged"),
                        (18.0, "18% Hotel/Catering"),
                        (28.0, "28% Luxury"),
                    ] {
                        let active = (state.settings.default_tax.rate - rate).abs() < 0.01;
                        if chip_tab(ui, label, active, p).clicked() {
                            state.apply_gst_rate_rule(
                                rate,
                                state.settings.default_tax.is_included,
                                state.settings.gst_cgst_sgst_split,
                            );
                        }
                    }
                });
                ui.add_space(6.0);
                let mut custom_rate = state.settings.default_tax.rate;
                let mut inc = state.settings.default_tax.is_included;
                let mut split = state.settings.gst_cgst_sgst_split;
                let mut changed = false;
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Custom %:").size(12.2).color(p.muted));
                    if ui
                        .add(egui::DragValue::new(&mut custom_rate).range(0.0..=50.0).speed(0.5).suffix("%"))
                        .changed()
                    {
                        changed = true;
                    }
                    if ui.checkbox(&mut split, "Split CGST + SGST").changed() {
                        changed = true;
                    }
                    if ui.checkbox(&mut inc, "Tax Included in Menu Prices").changed() {
                        changed = true;
                    }
                });
                if changed {
                    state.apply_gst_rate_rule(custom_rate, inc, split);
                }

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("GSTIN (optional):").size(12.2).color(p.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.settings.tax_id)
                            .hint_text("e.g. 09ABCDE1234F1Z5")
                            .desired_width(220.0),
                    );
                });

                let preview = state.gst_breakup(100.0);
                let summary = if preview.total_tax_paise == 0 {
                    "Preview on ₹100.00: No GST charged (₹100.00 total)".to_owned()
                } else if state.settings.gst_cgst_sgst_split {
                    format!(
                        "Preview on ₹100.00: Base ₹{:.2} + CGST ₹{:.2} + SGST ₹{:.2} = ₹{:.2}",
                        preview.taxable_paise as f64 / 100.0,
                        preview.cgst_paise as f64 / 100.0,
                        preview.sgst_paise as f64 / 100.0,
                        preview.grand_total_paise as f64 / 100.0
                    )
                } else {
                    format!(
                        "Preview on ₹100.00: Base ₹{:.2} + GST ₹{:.2} = ₹{:.2}",
                        preview.taxable_paise as f64 / 100.0,
                        preview.total_tax_paise as f64 / 100.0,
                        preview.grand_total_paise as f64 / 100.0
                    )
                };
                ui.label(RichText::new(summary).size(11.8).color(p.ok_ink));
            }
        });
}

fn render_step_review(ui: &mut Ui, state: &mut AppState, p: &Palette, avail_w: f32) {
    let cap = state.settings.capabilities.clone();
    let (on, total) = cap.enabled_count();
    let (ft_on, ft_total) = state.founder_hub.enabled_founder_tool_count();
    let pos_labels: Vec<&str> = NavSection::ALL.into_iter().map(|s| s.label()).collect();
    let (pos_on, pos_total) = state.founder_hub.enabled_pos_tool_count(&pos_labels);
    let card_inner_w = (avail_w - 28.0).max(200.0);

    Frame::new()
        .fill(p.surface_elev)
        .stroke(Stroke::new(1.0, p.ok.gamma_multiply(0.5)))
        .corner_radius(CornerRadius::same(R_MD))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(card_inner_w);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&state.settings.app_name).size(16.5).strong().color(p.ink));
                pill(ui, cap.service_mode_label(), PillTone::Info, p);
                pill(ui, &format!("{ft_on}/{ft_total} Founder Tools"), PillTone::Ok, p);
                pill(ui, &format!("{pos_on}/{pos_total} POS Tools"), PillTone::Info, p);
                pill(ui, &format!("{on}/{total} Modules"), PillTone::Neutral, p);
                if state.settings.tax_enabled && state.settings.default_tax.rate > 0.0 {
                    let mode = if state.settings.gst_cgst_sgst_split { "CGST+SGST" } else { "Flat" };
                    pill(ui, &format!("{} · {mode}", state.settings.default_tax.title), PillTone::Ok, p);
                } else {
                    pill(ui, "GST: Off (Non-GST)", PillTone::Neutral, p);
                }
                if !state.active_role.requires_2fa() {
                    pill(ui, "2FA: Exempt", PillTone::Neutral, p);
                } else if state.settings.totp_verified {
                    pill(ui, "2FA: Verified", PillTone::Ok, p);
                } else {
                    pill(ui, "2FA: Pending", PillTone::Warn, p);
                }
            });
            ui.add_space(4.0);
            ui.label(RichText::new(format!("{} · {} · {}", state.settings.address, state.settings.tax_id, state.settings.fssai_no)).size(12.5).color(p.muted));
        });

    ui.add_space(12.0);
    ui.label(RichText::new("Selected Founder Tools (27)").size(13.5).strong().color(p.ink));
    ui.add_space(4.0);
    let ft_cols = if avail_w >= 680.0 { 4 } else if avail_w >= 460.0 { 3 } else { 2 };
    let ft_gap = 8.0;
    let ft_w = ((avail_w - ft_gap * (ft_cols - 1) as f32) / ft_cols as f32).max(120.0);
    let mut sorted_ft: Vec<FounderTool> = FounderTool::ALL.into_iter().collect();
    sorted_ft.sort_by_key(|t| t.label().to_ascii_lowercase());
    for row in sorted_ft.chunks(ft_cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = ft_gap;
            for t in row {
                status_tile(ui, t.label(), state.founder_hub.is_founder_tool_enabled(*t), ft_w, p);
            }
        });
        ui.add_space(6.0);
    }

    ui.add_space(8.0);
    ui.label(RichText::new("Enabled Order Channels").size(13.5).strong().color(p.ink));
    ui.add_space(4.0);
    let ot_cols = if avail_w >= 620.0 { 5 } else if avail_w >= 400.0 { 3 } else { 2 };
    let ot_gap = 8.0;
    let ot_w = ((avail_w - ot_gap * (ot_cols - 1) as f32) / ot_cols as f32).max(100.0);
    for row in OrderType::ALL.chunks(ot_cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = ot_gap;
            for ot in row {
                let active = cap.is_order_type_enabled(*ot);
                status_tile(ui, ot.label(), active, ot_w, p);
            }
        });
        ui.add_space(6.0);
    }

    ui.add_space(8.0);
    ui.label(RichText::new("Module Summary (Opted-In vs Opted-Out)").size(13.5).strong().color(p.ink));
    ui.add_space(4.0);
    let items: [(&str, bool); 29] = [
        ("Tables & Floor", cap.tables_floor_plan_enabled),
        ("Seating PIN", cap.table_seating_pin_enabled),
        ("QR Digital Menu", cap.qr_digital_menu_enabled),
        ("QR Email OTP", cap.qr_email_otp_enabled),
        ("Guest Rooms", cap.guest_rooms_enabled),
        ("Kitchen KDS", cap.kds_enabled),
        ("Bar Station", cap.bar_station_enabled),
        ("Course/Waiter Slip", cap.course_fire_waiter_slip_enabled),
        ("Thermal Print", cap.thermal_printing_enabled),
        ("Auto-86 Valve", cap.auto_86_valve_enabled),
        ("Cash Counter", cap.cashbooks_enabled),
        ("Split / Merge Bill", cap.split_bill_merge_enabled),
        ("Customer Tips", cap.tips_enabled),
        ("Coupons / Disc.", cap.coupons_discounts_enabled),
        ("Online Pay", cap.online_payments_enabled),
        ("Delivery Aggregators", cap.aggregators_enabled),
        ("GST CGST/SGST", cap.gst_cgst_sgst_enabled),
        ("Inventory", cap.inventory_recipes_enabled),
        ("Suppliers & PO", cap.suppliers_po_enabled),
        ("Stock Transfer", cap.stock_transfers_enabled),
        ("Finance P&L", cap.finance_accounting_enabled),
        ("Franchise", cap.franchise_royalties_enabled),
        ("Attendance QR", cap.attendance_qr_geo_enabled),
        ("HR & Payroll", cap.hr_payroll_enabled),
        ("Staff KYC", cap.staff_onboarding_kyc_enabled),
        ("Daily TOTP 2FA", cap.totp_2fa_enabled),
        ("Email / SMS", cap.email_sms_receipts_enabled),
        ("Desktop Gateway", cap.messaging_gateway_enabled && !cfg!(target_os = "android")),
        ("Sheets Sync", cap.sheets_sync_enabled),
    ];
    let cols = if avail_w >= 680.0 { 4 } else if avail_w >= 460.0 { 3 } else { 2 };
    let gap = 8.0;
    let tw = ((avail_w - gap * (cols - 1) as f32) / cols as f32).max(120.0);
    for row in items.chunks(cols) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (name, flag) in row {
                status_tile(ui, name, *flag, tw, p);
            }
        });
        ui.add_space(6.0);
    }

    ui.add_space(6.0);
    ui.label(RichText::new("Change any option anytime inside Manager Settings -> Modules & Opt-In.").size(12.5).color(p.muted));

    #[cfg(not(target_os = "android"))]
    {
        ui.add_space(12.0);
        crate::views::comms::render_openwa_setup_panel(ui, state, p);
    }
}

fn status_tile(ui: &mut Ui, label: &str, on: bool, width: f32, p: &Palette) {
    let (bg, fg, stroke) = if on {
        (p.ok_bg, p.ok_ink, p.ok.gamma_multiply(0.55))
    } else {
        (p.surface_elev, p.muted, p.line)
    };
    Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(R_SM))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_min_size(vec2((width - 20.0).max(60.0), 20.0));
            ui.set_max_width((width - 20.0).max(60.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).size(12.5).strong().color(if on { p.ink } else { p.muted }));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(if on { "ON" } else { "OFF" }).size(11.5).strong().color(fg));
                });
            });
        });
}
