//! Shared interactive opt-in / opt-out capability matrix used inside BOTH
//! Manager Settings (`Settings -> Modules & Opt-In`) and the 3-step Outlet
//! Setup & Onboarding Wizard across Android, Windows, and macOS.

use crate::theme::{Palette, R_MD, R_SM};
use crate::widgets::{btn_secondary, chip_tab, glass_card, pill, PillTone};
use bhojantra_core::founder::{FounderGroup, FounderHubState, FounderTool};
use bhojantra_core::{AppState, NavGroup, NavSection, OrderType, ServiceModePreset};
use egui::{Align, CornerRadius, Frame, Margin, RichText, Stroke, Ui};

/// Renders quick service-mode choice (Dine-In / Takeaway / Both + presets).
pub fn render_service_mode_presets(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let (on, total) = state.settings.capabilities.enabled_count();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Active Service Mode:").size(13.5).strong().color(p.ink));
        pill(ui, state.settings.capabilities.service_mode_label(), PillTone::Info, p);
        pill(ui, &format!("{on} / {total} Modules ON"), PillTone::Ok, p);
    });
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        for preset in ServiceModePreset::ALL {
            let active = state.selected_preset == preset;
            if chip_tab(ui, preset.label(), active, p).clicked() {
                state.apply_service_preset(preset);
            }
        }
    });
    ui.add_space(4.0);
    ui.label(RichText::new(state.selected_preset.subtitle()).size(12.5).color(p.muted));
}

/// Renders the full selectable list of every tool in the app (27 Founder tools,
/// desktop WhatsApp / OpenWA shortcut, and 16 POS Suite tools) so users pick exactly
/// what appears in their sidebar and compact navigation strip.
pub fn render_all_tools_selector(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let pos_labels: Vec<&str> = NavSection::ALL.into_iter().map(|s| s.label()).collect();
    let (ft_on, ft_total) = state.founder_hub.enabled_founder_tool_count();
    let (pos_on, pos_total) = state.founder_hub.enabled_pos_tool_count(&pos_labels);

    glass_card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Select Visible Tools").size(15.5).strong().color(p.ink));
            pill(ui, &format!("{ft_on} / {ft_total} Founder Tools"), PillTone::Ok, p);
            pill(ui, &format!("{pos_on} / {pos_total} POS Tools"), PillTone::Info, p);
        });
        ui.add_space(3.0);
        ui.label(
            RichText::new("Turn ON only the tools you need. Unchecked tools are hidden from your sidebar and phone strip (Overview, Control center, Dashboard, and Settings stay locked ON).")
                .size(12.5)
                .color(p.muted),
        );
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if btn_secondary(ui, "Select All Tools", p, 30.0).clicked() {
                state.founder_hub.select_all_tools();
            }
            if btn_secondary(ui, "Essential Cafe Only", p, 30.0).clicked() {
                state.founder_hub.select_essential_tools();
            }
        });
    });
    ui.add_space(10.0);

    // 1. All 27 Founder Tools by group
    for grp in FounderGroup::ALL {
        let mut tools: Vec<FounderTool> = FounderTool::ALL.into_iter().filter(|t| t.group() == grp).collect();
        tools.sort_by_key(|t| t.label().to_ascii_lowercase());
        let grp_on = tools.iter().filter(|t| state.founder_hub.is_founder_tool_enabled(**t)).count();
        glass_card(ui, p, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("Founder · {}", grp.label())).size(14.5).strong().color(p.ink));
                pill(ui, &format!("{grp_on} / {} ON", tools.len()), PillTone::Neutral, p);
            });
            ui.add_space(6.0);
            for tool in tools {
                let locked = FounderHubState::is_founder_tool_locked(tool);
                let mut enabled = state.founder_hub.is_founder_tool_enabled(tool);
                if toggle_tool_row(ui, tool.label(), tool.endpoint(), &mut enabled, locked, false, p) {
                    state.founder_hub.set_founder_tool_enabled(tool, enabled);
                }
            }
        });
        ui.add_space(8.0);
    }

    // 2. Desktop WhatsApp / OpenWA integration shortcut
    let android_locked = cfg!(target_os = "android");
    glass_card(ui, p, |ui| {
        ui.label(RichText::new("Integrations").size(14.5).strong().color(p.ink));
        ui.add_space(6.0);
        let desc = if android_locked {
            "Desktop Messaging Gateway is excluded on Android by platform policy"
        } else {
            "Show WhatsApp / OpenWA account manager shortcut in Founder sidebar"
        };
        toggle_tool_row(
            ui,
            "WhatsApp / OpenWA",
            desc,
            &mut state.founder_hub.openwa_shortcut_enabled,
            false,
            android_locked,
            p,
        );
    });
    ui.add_space(8.0);

    // 3. All 16 POS Suite Tools by group
    for grp in NavGroup::ALL {
        let secs: Vec<NavSection> = NavSection::ALL.into_iter().filter(|s| s.group() == grp).collect();
        let grp_on = secs.iter().filter(|s| state.founder_hub.is_pos_tool_enabled(s.label())).count();
        glass_card(ui, p, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("POS Suite · {}", grp.label())).size(14.5).strong().color(p.ink));
                pill(ui, &format!("{grp_on} / {} ON", secs.len()), PillTone::Neutral, p);
            });
            ui.add_space(6.0);
            for sec in secs {
                let lbl = sec.label();
                let locked = FounderHubState::is_pos_tool_locked(lbl);
                let mut enabled = state.founder_hub.is_pos_tool_enabled(lbl);
                if toggle_tool_row(ui, lbl, sec.short_label(), &mut enabled, locked, false, p) {
                    state.founder_hub.set_pos_tool_enabled(lbl, enabled);
                }
            }
        });
        ui.add_space(8.0);
    }
}

fn toggle_tool_row(
    ui: &mut Ui,
    label: &str,
    desc: &str,
    value: &mut bool,
    locked_on: bool,
    locked_off: bool,
    p: &Palette,
) -> bool {
    let before = *value;
    let on = (*value || locked_on) && !locked_off;
    let border = if on {
        Stroke::new(1.0, p.coral.gamma_multiply(0.45))
    } else {
        Stroke::new(1.0, p.line)
    };
    Frame::new()
        .fill(p.surface_elev)
        .stroke(border)
        .corner_radius(CornerRadius::same(R_SM))
        .inner_margin(Margin::symmetric(12, 7))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new(label).size(13.5).strong().color(if locked_off { p.muted } else { p.ink }));
                    ui.label(RichText::new(desc).size(11.8).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if locked_off {
                        pill(ui, "DESKTOP ONLY", PillTone::Neutral, p);
                    } else if locked_on {
                        pill(ui, "REQUIRED", PillTone::Ok, p);
                    } else {
                        let btn_text = if on { "SELECTED" } else { "HIDDEN" };
                        let bg = if on { p.ok_bg } else { p.surface };
                        let fg = if on { p.ok_ink } else { p.muted };
                        let stroke = if on { p.ok } else { p.line_strong };
                        let btn = egui::Button::new(RichText::new(btn_text).size(11.8).strong().color(fg))
                            .fill(bg)
                            .stroke(Stroke::new(1.0, stroke))
                            .corner_radius(CornerRadius::same(R_MD))
                            .min_size(egui::vec2(88.0, 26.0));
                        if ui.add(btn).clicked() {
                            *value = !*value;
                        }
                    }
                });
            });
        });
    ui.add_space(4.0);
    *value != before
}

/// Renders all 34 opt-in / opt-out toggles organized across 6 domain cards.
pub fn render_full_matrix(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let mut changed = false;

    // 1. Service Channels & Order Types (invariant: >= 1 stays enabled)
    glass_card(ui, p, |ui| {
        group_header(
            ui,
            "1. Service Channels & Order Types",
            "Choose dine-in, takeaway, pickup, delivery, and room service (at least 1 stays ON).",
            p,
        );
        let mut toggle_ot: Option<(OrderType, bool)> = None;
        for (ot, desc) in [
            (OrderType::Dining, "Table service with seat/table assignment on POS tickets"),
            (OrderType::Takeaway, "Quick counter takeaway & parcel ordering"),
            (OrderType::Pickup, "Named pickup windows, kiosks, and curbside bays"),
            (OrderType::Delivery, "In-house rider dispatch, delivery fee & address capture"),
            (OrderType::RoomService, "Order directly to hotel suites / guest rooms"),
        ] {
            let cur = state.settings.capabilities.is_order_type_enabled(ot);
            let mut next = cur;
            toggle_row(ui, ot.label(), desc, &mut next, false, p);
            if next != cur {
                toggle_ot = Some((ot, next));
            }
        }
        if let Some((ot, next)) = toggle_ot {
            state.toggle_order_type_capability(ot, next);
        }
    });
    ui.add_space(10.0);

    // 2. Floor, Reservations & Self-Ordering
    glass_card(ui, p, |ui| {
        group_header(
            ui,
            "2. Floor, Reservations & Self-Ordering",
            "Control floor tables, expiring table PINs, guest rooms, and QR digital menu.",
            p,
        );
        let c = &mut state.settings.capabilities;
        changed |= toggle_row_ret(ui, "Tables & Floor Plan", "Manage dining tables, status, and table grid", &mut c.tables_floor_plan_enabled, false, p);
        changed |= toggle_row_ret(ui, "6-Digit Table Seating PIN", "Issue expiring PINs to block prank QR orders", &mut c.table_seating_pin_enabled, false, p);
        changed |= toggle_row_ret(ui, "QR Digital Menu / Self-Order", "Allow guests to browse & order via table QR", &mut c.qr_digital_menu_enabled, false, p);
        changed |= toggle_row_ret(ui, "Email OTP for Public QR", "Verify guest email before accepting public QR orders", &mut c.qr_email_otp_enabled, false, p);
        changed |= toggle_row_ret(ui, "Guest Rooms & Time-Slot Booking", "Suites, slots, booking sources & check-in", &mut c.guest_rooms_enabled, false, p);
    });
    ui.add_space(10.0);

    // 3. Kitchen & Bar Operations
    glass_card(ui, p, |ui| {
        group_header(
            ui,
            "3. Kitchen & Bar Operations",
            "Route orders to kitchen/bar stations, printing queues, and automatic 86 alerts.",
            p,
        );
        let c = &mut state.settings.capabilities;
        changed |= toggle_row_ret(ui, "Kitchen Display System (KDS)", "3-column live New / Preparing / Ready board", &mut c.kds_enabled, false, p);
        changed |= toggle_row_ret(ui, "Bar / Beverage Station", "Separate bar queue filter & drink KOT routing", &mut c.bar_station_enabled, false, p);
        changed |= toggle_row_ret(ui, "Course Fire/Hold & Waiter Slips", "Hold courses and merge KOT deltas into waiter slips", &mut c.course_fire_waiter_slip_enabled, false, p);
        changed |= toggle_row_ret(ui, "Thermal Printing & KOT Queue", "LAN/USB/BT ESC/POS receipts, drawer kick & retries", &mut c.thermal_printing_enabled, false, p);
        changed |= toggle_row_ret(ui, "Auto-86 Stock Pressure Valve", "Flag or pause items automatically when stock depletes", &mut c.auto_86_valve_enabled, false, p);
    });
    ui.add_space(10.0);

    // 4. Billing, Payments & Tax
    glass_card(ui, p, |ui| {
        group_header(
            ui,
            "4. Billing, Payments & Tax",
            "Configure cashbooks, split billing, tips, coupons, aggregators, and GST breakup.",
            p,
        );
        let c = &mut state.settings.capabilities;
        changed |= toggle_row_ret(ui, "Cash Drawer & Shift Cashbooks", "Opening float, cash expenses, variance & lock", &mut c.cashbooks_enabled, false, p);
        changed |= toggle_row_ret(ui, "Split Bill & Table Merge", "Split across 2+ payment modes or merge checks", &mut c.split_bill_merge_enabled, false, p);
        changed |= toggle_row_ret(ui, "Customer Tips", "Optional tip entry at checkout and receipt line", &mut c.tips_enabled, false, p);
        changed |= toggle_row_ret(ui, "Coupons & Discounts", "Promo codes, % or flat order discounts", &mut c.coupons_discounts_enabled, false, p);
        changed |= toggle_row_ret(ui, "Online Payment Webhooks", "UPI / online gateway HMAC-SHA256 verification", &mut c.online_payments_enabled, false, p);
        changed |= toggle_row_ret(ui, "Delivery Platform Aggregators", "Enable third-party delivery payment & order modes", &mut c.aggregators_enabled, false, p);
        changed |= toggle_row_ret(ui, "GST CGST/SGST Split (HSN/SAC)", "Exact integer-paise CGST + SGST invoice breakup", &mut c.gst_cgst_sgst_enabled, false, p);
    });
    ui.add_space(10.0);

    // 5. Inventory, Finance & Multi-Outlet
    glass_card(ui, p, |ui| {
        group_header(
            ui,
            "5. Inventory, Finance & Multi-Outlet",
            "Opt in to recipes, procurement, stock transfers, accounting, and franchise tracking.",
            p,
        );
        let c = &mut state.settings.capabilities;
        changed |= toggle_row_ret(ui, "Inventory, Recipes & Expiry", "Track raw stock, low-stock & expiry alerts", &mut c.inventory_recipes_enabled, false, p);
        changed |= toggle_row_ret(ui, "Suppliers & Purchase Orders", "Vendor directory, PO creation & GRN receiving", &mut c.suppliers_po_enabled, false, p);
        changed |= toggle_row_ret(ui, "Inter-Outlet Stock Transfers", "Move stock cleanly between outlets with approvals", &mut c.stock_transfers_enabled, false, p);
        changed |= toggle_row_ret(ui, "Accounting Ledger, P&L & Budgets", "Double-entry ledger, AP/AR, budgets & period lock", &mut c.finance_accounting_enabled, false, p);
        changed |= toggle_row_ret(ui, "Franchise & Royalty Tracking", "Partners, agreements, expiry alerts & royalty runs", &mut c.franchise_royalties_enabled, false, p);
    });
    ui.add_space(10.0);

    // 6. Staff, Security & Integrations
    glass_card(ui, p, |ui| {
        group_header(
            ui,
            "6. Staff, Security & Integrations",
            "Toggle attendance QR, payroll, KYC, 2FA, receipts, desktop messaging & Sheets sync.",
            p,
        );
        let c = &mut state.settings.capabilities;
        changed |= toggle_row_ret(ui, "Attendance QR & Geofence", "60s rotating QR + GPS radius check-in verification", &mut c.attendance_qr_geo_enabled, false, p);
        changed |= toggle_row_ret(ui, "Shifts, Leave & Payroll", "Shift rules, leave requests, warnings & payslips", &mut c.hr_payroll_enabled, false, p);
        changed |= toggle_row_ret(ui, "Staff Onboarding KYC", "ID/bank onboarding drafts & approval queue", &mut c.staff_onboarding_kyc_enabled, false, p);
        changed |= toggle_row_ret(ui, "Daily TOTP 2FA", "Enforce RFC 6238 authenticator codes on privileged roles", &mut c.totp_2fa_enabled, false, p);
        changed |= toggle_row_ret(ui, "Email & SMS Receipts / Alerts", "Send digital bills, OTPs, and order-ready notices", &mut c.email_sms_receipts_enabled, false, p);
        let android_locked = cfg!(target_os = "android");
        let msg_desc = if android_locked {
            "Excluded on Android by platform policy (Windows & macOS only)"
        } else {
            "Desktop Messaging Gateway order booking & PDF bill sidecar"
        };
        changed |= toggle_row_ret(
            ui,
            bhojantra_core::brand::MESSAGING_GATEWAY_LABEL,
            msg_desc,
            &mut c.messaging_gateway_enabled,
            android_locked,
            p,
        );
        changed |= toggle_row_ret(ui, "Google Sheets Daily Sync", "Push daily sales & closeout summaries to Sheets", &mut c.sheets_sync_enabled, false, p);
    });

    if changed {
        state.sync_capabilities_state();
    }
}

fn group_header(ui: &mut Ui, title: &str, subtitle: &str, p: &Palette) {
    ui.label(RichText::new(title).size(15.0).strong().color(p.ink));
    ui.label(RichText::new(subtitle).size(12.5).color(p.muted));
    ui.add_space(8.0);
}

fn toggle_row_ret(
    ui: &mut Ui,
    label: &str,
    desc: &str,
    value: &mut bool,
    locked_off: bool,
    p: &Palette,
) -> bool {
    let before = *value;
    toggle_row(ui, label, desc, value, locked_off, p);
    *value != before
}

fn toggle_row(
    ui: &mut Ui,
    label: &str,
    desc: &str,
    value: &mut bool,
    locked_off: bool,
    p: &Palette,
) {
    let on = *value && !locked_off;
    let border = if on {
        Stroke::new(1.0, p.coral.gamma_multiply(0.45))
    } else {
        Stroke::new(1.0, p.line)
    };
    Frame::new()
        .fill(p.surface_elev)
        .stroke(border)
        .corner_radius(CornerRadius::same(R_SM))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new(label).size(13.0).strong().color(if locked_off { p.muted } else { p.ink }));
                    ui.label(RichText::new(desc).size(12.2).color(p.muted));
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if locked_off {
                        pill(ui, "DESKTOP ONLY", PillTone::Neutral, p);
                    } else {
                        let btn_text = if on { "OPT IN · ON" } else { "OPT OUT · OFF" };
                        let bg = if on { p.ok_bg } else { p.surface };
                        let fg = if on { p.ok_ink } else { p.muted };
                        let stroke = if on { p.ok } else { p.line_strong };
                        let btn = egui::Button::new(RichText::new(btn_text).size(11.8).strong().color(fg))
                            .fill(bg)
                            .stroke(Stroke::new(1.0, stroke))
                            .corner_radius(CornerRadius::same(R_MD))
                            .min_size(egui::vec2(96.0, 28.0));
                        if ui.add(btn).clicked() {
                            *value = !*value;
                        }
                    }
                });
            });
        });
    ui.add_space(5.0);
}
